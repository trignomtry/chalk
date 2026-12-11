//! Sign in with Vortice.
//!
//! Chalk has no passwords of its own. The only way in is an OAuth 2.0
//! authorization-code flow with PKCE against Vortice (`https://www.vortice.app`).
//!
//! The browser gets a short-lived authorization code; the server exchanges it
//! for a 15-minute access token, reads the profile once, maps the stable
//! Vortice `sub` to a local account, and then starts Chalk's own 30-day
//! server-side session. The Vortice access token is never stored: Chalk only
//! needs the profile.
//!
//! The first login links an existing local account with the same username, so
//! the original `trignomtry` data (memory, calendar, Messages allowlist) stays
//! put. Later logins use the Vortice `sub`, so a renamed Vortice account still
//! reaches the same Chalk data.

use std::{
    collections::HashMap,
    env,
    net::{IpAddr, SocketAddr},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{AppState, store};

pub const SESSION_COOKIE: &str = "chalk_session";

const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_MAX_PER_IP: usize = 30;
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);
const PENDING_MAX: usize = 512;

/// Where Vortice's OAuth endpoints live. This must be the `www` host: the bare `vortice.app`
/// only answers with a redirect, which the server-side token request deliberately doesn't follow.
const DEFAULT_ISSUER: &str = "https://www.vortice.app";

// ---- config ----------------------------------------------------------------------------

/// Settings read once at startup.
pub struct AuthConfig {
    /// Always mark cookies `Secure` (set `COOKIE_SECURE=1`). Otherwise they're
    /// marked `Secure` when Chalk is served over HTTPS.
    pub force_secure_cookies: bool,
    /// `None` when the Vortice client id/secret aren't configured. The server
    /// still starts, and the sign-in screen explains what is missing.
    pub vortice: Option<Vortice>,
}

pub struct Vortice {
    /// Origin only, no trailing slash, e.g. `https://www.vortice.app`.
    pub issuer: String,
    pub client_id: String,
    client_secret: String,
    /// Exact origin Chalk is reached on, no trailing slash.
    pub public_url: String,
    http: reqwest::Client,
}

impl AuthConfig {
    pub fn from_env() -> Self {
        let on = |k: &str| env::var(k).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        Self {
            force_secure_cookies: on("COOKIE_SECURE"),
            vortice: Vortice::from_env(),
        }
    }
}

impl Vortice {
    fn from_env() -> Option<Self> {
        let client_id = env::var("VORTICE_CLIENT_ID")
            .unwrap_or_default()
            .trim()
            .to_string();
        let client_secret = env::var("VORTICE_CLIENT_SECRET")
            .unwrap_or_default()
            .trim()
            .to_string();
        if client_id.is_empty() || client_secret.is_empty() {
            if !client_id.is_empty() || !client_secret.is_empty() {
                eprintln!(
                    "chalk: set both VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET (Vortice sign-in disabled)"
                );
            }
            return None;
        }

        let issuer = match env::var("VORTICE_ISSUER") {
            Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_string(),
            _ => DEFAULT_ISSUER.to_string(),
        };
        if !is_origin(&issuer) {
            eprintln!(
                "chalk: VORTICE_ISSUER must be an http(s) origin with no path (Vortice sign-in disabled)"
            );
            return None;
        }

        let public_url = env::var("PUBLIC_URL")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "https://chalk.vortice.app".to_string());
        if !is_origin(&public_url) {
            eprintln!(
                "chalk: PUBLIC_URL must be an http(s) origin with no path (Vortice sign-in disabled)"
            );
            return None;
        }

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("chalk/0.1")
            .build()
            .ok()?;

        Some(Self {
            issuer,
            client_id,
            client_secret,
            public_url,
            http,
        })
    }

    pub fn redirect_uri(&self) -> String {
        format!("{}/auth/vortice/callback", self.public_url)
    }

    fn authorize_url(&self, state: &str, challenge: &str) -> String {
        let mut url = reqwest::Url::parse(&format!("{}/oauth/authorize", self.issuer))
            .expect("issuer was validated at startup");
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri())
            .append_pair("response_type", "code")
            .append_pair("scope", "profile email")
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
        url.to_string()
    }

    /// Exchange a one-time code, then read the profile. The access token lives
    /// only in this function's stack.
    async fn profile(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<Profile, String> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.client_secret.as_str()),
            ("code_verifier", verifier),
        ];
        let resp = self
            .http
            .post(format!("{}/oauth/token", self.issuer))
            .form(&form)
            .send()
            .await
            .map_err(|e| {
                eprintln!("vortice token request failed: {}", e.without_url());
                "Could not reach Vortice. Check your connection and try again.".to_string()
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if !status.is_success() {
            let error = value["error"].as_str().unwrap_or("unknown");
            eprintln!("vortice token error status={status} error={error}");
            return Err(match error {
                "invalid_client" => "Chalk's Vortice client credentials are wrong. Check VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET in .env.".to_string(),
                "invalid_grant" => "That sign-in attempt expired or was already used. Try again.".to_string(),
                "invalid_scope" => "The Vortice app isn't allowed to request the profile and email scopes. Add both scopes in the Vortice developer dashboard.".to_string(),
                "invalid_request" => "Vortice rejected the sign-in request. Check the redirect URI on the Vortice app.".to_string(),
                _ => "Vortice couldn't complete the sign-in. Try again.".to_string(),
            });
        }
        let access_token = value["access_token"].as_str().unwrap_or("").trim();
        let token_type = value["token_type"].as_str().unwrap_or("");
        if access_token.is_empty() || !token_type.eq_ignore_ascii_case("bearer") {
            eprintln!("vortice token response was missing a Bearer access token");
            return Err("Vortice sent an unexpected token response. Try again.".to_string());
        }

        let resp = self
            .http
            .get(format!("{}/oauth/userinfo", self.issuer))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| {
                eprintln!("vortice userinfo request failed: {}", e.without_url());
                "Could not reach Vortice. Check your connection and try again.".to_string()
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            eprintln!("vortice userinfo error status={status}");
            return Err("Vortice rejected the sign-in token. Try again.".to_string());
        }
        let value: Value = serde_json::from_str(&body)
            .map_err(|_| "Vortice sent a profile Chalk couldn't read.".to_string())?;

        let sub = value["sub"].as_str().unwrap_or("").trim().to_string();
        let username = value["username"].as_str().unwrap_or("").trim().to_string();
        let display_name = value["display_username"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        if sub.is_empty() || sub.len() > 128 {
            return Err("Vortice didn't return a usable account id.".to_string());
        }
        if username.is_empty() {
            return Err("Vortice didn't return a username.".to_string());
        }
        // A full Vortice account always has a verified email. Guests don't, so
        // requiring one keeps expiring guest accounts out of Chalk.
        if value["email"].as_str().unwrap_or("").trim().is_empty() {
            return Err(
                "Vortice didn't return a verified email. Verify your email on Vortice — guest accounts can't sign in to Chalk."
                    .to_string(),
            );
        }

        Ok(Profile {
            sub,
            username,
            display_name,
        })
    }
}

/// Accepts only an http(s) origin: no path, query, fragment or userinfo.
fn is_origin(value: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(value) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.path() == "/"
        && parsed.query().is_none()
        && parsed.fragment().is_none()
}

#[derive(Debug)]
struct Profile {
    sub: String,
    username: String,
    display_name: String,
}

// ---- pending logins ---------------------------------------------------------------------

/// Short-lived, in-memory state for authorize redirects. The state value is the
/// key, so a callback can only be completed once and only with a value this
/// server issued. The PKCE verifier never reaches the browser.
#[derive(Default)]
pub struct PendingLogins {
    inner: Mutex<HashMap<String, PendingLogin>>,
}

struct PendingLogin {
    verifier: String,
    redirect_uri: String,
    /// `ios` or `mac` when the sign-in came from a native client. The callback then hands
    /// back a one-time Chalk session code through the app's own URL scheme.
    app: Option<String>,
    created: Instant,
}

impl PendingLogins {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, PendingLogin>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert(&self, verifier: String, redirect_uri: String, app: Option<String>) -> String {
        let state = store::random_token();
        let mut map = self.lock();
        map.retain(|_, pending| pending.created.elapsed() < PENDING_TTL);
        if map.len() >= PENDING_MAX {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, pending)| pending.created)
                .map(|(state, _)| state.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            state.clone(),
            PendingLogin {
                verifier,
                redirect_uri,
                app,
                created: Instant::now(),
            },
        );
        state
    }

    fn take(&self, state: &str) -> Option<(String, String, Option<String>)> {
        let mut map = self.lock();
        let pending = map.remove(state)?;
        (pending.created.elapsed() < PENDING_TTL).then_some((
            pending.verifier,
            pending.redirect_uri,
            pending.app,
        ))
    }
}

fn app_callback(app: &str, query: &str) -> String {
    let scheme = if app == "mac" { "chalkmac" } else { "chalk" };
    format!("{scheme}://auth?{query}")
}

// ---- rate limiting ----------------------------------------------------------------------

/// In-memory sliding-window counter. Resets when Chalk restarts, which is fine here.
#[derive(Default)]
pub struct Limiter {
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Limiter {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Vec<Instant>>> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// If `key` already has `max` hits inside `window`, how long until it may try again.
    pub(crate) fn blocked(&self, key: &str, max: usize, window: Duration) -> Option<Duration> {
        let mut map = self.lock();
        let now = Instant::now();
        let v = map.get_mut(key)?;
        v.retain(|t| now.duration_since(*t) < window);
        if v.len() >= max {
            v.first()
                .map(|oldest| window.saturating_sub(now.duration_since(*oldest)))
        } else {
            None
        }
    }

    pub(crate) fn hit(&self, key: &str) {
        let mut map = self.lock();
        let now = Instant::now();
        if map.len() > 10_000 {
            // Keep memory bounded if someone sprays unique keys.
            map.retain(|_, v| {
                v.last()
                    .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(3600))
            });
        }
        map.entry(key.to_string()).or_default().push(now);
    }
}

/// Who is calling, for rate limiting. When Chalk sits behind a reverse proxy on the same
/// machine (the connection comes from loopback), trust the address the proxy appended to
/// `X-Forwarded-For` (the last entry); otherwise use the connection's own address.
pub(crate) fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
    if peer.ip().is_loopback() {
        let forwarded = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .and_then(|v| v.parse::<IpAddr>().ok());
        if let Some(ip) = forwarded {
            return ip.to_string();
        }
    }
    peer.ip().to_string()
}

fn too_many(wait: Duration) -> Response {
    let mins = wait.as_secs().div_ceil(60).max(1);
    auth_error_page(
        StatusCode::TOO_MANY_REQUESTS,
        "Too many attempts",
        &format!(
            "Try again in {mins} minute{}.",
            if mins == 1 { "" } else { "s" }
        ),
    )
}

// ---- cookies ----------------------------------------------------------------------------

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

fn use_secure(st: &AppState, headers: &HeaderMap) -> bool {
    st.auth.force_secure_cookies
        || st
            .auth
            .vortice
            .as_ref()
            .is_some_and(|v| v.public_url.starts_with("https://"))
        || headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

fn session_cookie(value: &str, max_age: i64, secure: bool) -> HeaderValue {
    let mut c =
        format!("{SESSION_COOKIE}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax");
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c).expect("cookie is ASCII")
}

/// The logged-in user for this request, if any. Browsers use the session cookie; native
/// Minutes east of UTC, reported by the person's device on every request. Kept small and
/// validated so a bad header cannot shift the clock absurdly.
pub fn client_tz_offset(headers: &HeaderMap) -> Option<i32> {
    headers
        .get("x-chalk-tz-offset")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i32>().ok())
        .filter(|m| (-14 * 60..=14 * 60).contains(m))
}

/// clients send the same server-side session id as `Authorization: Bearer …`.
pub fn current_user(st: &AppState, headers: &HeaderMap) -> Option<(String, store::User)> {
    let sid = cookie_value(headers, SESSION_COOKIE).or_else(|| {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    })?;
    let user = st.store.session_user(&sid)?;
    Some((sid, user))
}

/// What the sign-in screen should show when nobody is logged in.
pub fn sign_in_json(st: &AppState) -> Value {
    match &st.auth.vortice {
        Some(v) => json!({
            "provider": "vortice",
            "enabled": true,
            "issuer": v.issuer,
            "redirect_uri": v.redirect_uri(),
        }),
        None => json!({
            "provider": "vortice",
            "enabled": false,
        }),
    }
}

/// Starts Chalk's own session and sends the browser home.
fn signed_in(st: &AppState, headers: &HeaderMap, username: &str) -> Response {
    let sid = match st.store.start_session(username) {
        Ok(sid) => sid,
        Err(e) => {
            eprintln!("could not start session for {username}: {e}");
            return auth_error_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't save your session",
                "Check the Chalk server log and try again.",
            );
        }
    };
    let mut resp = StatusCode::SEE_OTHER.into_response();
    let h = resp.headers_mut();
    h.insert(header::LOCATION, HeaderValue::from_static("/"));
    h.append(
        header::SET_COOKIE,
        session_cookie(&sid, store::SESSION_TTL_SECS, use_secure(st, headers)),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

// ---- handlers ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct StartQuery {
    #[serde(default)]
    app: Option<String>,
}

/// GET /auth/vortice: create state + PKCE and bounce to Vortice.
pub async fn start(
    State(st): State<std::sync::Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<StartQuery>,
) -> Response {
    let Some(vortice) = &st.auth.vortice else {
        return auth_error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Vortice sign-in isn't set up",
            "Add VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET to .env, then restart Chalk. The README has the Vortice dashboard steps.",
        );
    };
    let ip_key = format!("auth-start:{}", client_ip(&headers, peer));
    if let Some(wait) = st.limiter.blocked(&ip_key, LOGIN_MAX_PER_IP, LOGIN_WINDOW) {
        return too_many(wait);
    }
    st.limiter.hit(&ip_key);

    let verifier = store::random_token();
    let challenge = pkce_challenge(&verifier);
    let app = query
        .app
        .as_deref()
        .map(str::trim)
        .filter(|a| matches!(*a, "ios" | "mac"))
        .map(str::to_string);
    let state = st.logins.insert(verifier, vortice.redirect_uri(), app);
    Redirect::to(&vortice.authorize_url(&state, &challenge)).into_response()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// GET /auth/vortice/callback: verify state, exchange the code, link the account.
pub async fn callback(
    State(st): State<std::sync::Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Some(vortice) = &st.auth.vortice else {
        return auth_error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Vortice sign-in isn't set up",
            "Add VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET to .env, then restart Chalk.",
        );
    };
    let ip_key = format!("auth-callback:{}", client_ip(&headers, peer));
    if let Some(wait) = st.limiter.blocked(&ip_key, LOGIN_MAX_PER_IP, LOGIN_WINDOW) {
        return too_many(wait);
    }
    st.limiter.hit(&ip_key);

    if let Some(error) = query.error.as_deref() {
        let reason = if error == "access_denied" {
            "denied"
        } else {
            eprintln!("vortice authorize returned error={error}");
            "failed"
        };
        if let Some(state) = query.state.as_deref()
            && let Some((_, _, Some(app))) = st.logins.take(state)
        {
            return native_return_page(&app, &format!("error={reason}"), false);
        }
        return Redirect::to(&format!("/?login_error={reason}")).into_response();
    }

    let code = query.code.as_deref().filter(|s| !s.is_empty());
    let state = query.state.as_deref().filter(|s| !s.is_empty());
    let (Some(code), Some(state)) = (code, state) else {
        return auth_error_page(
            StatusCode::BAD_REQUEST,
            "Sign-in didn't finish",
            "Vortice didn't send an authorization code. Try again.",
        );
    };
    let Some((verifier, redirect_uri, app)) = st.logins.take(state) else {
        return Redirect::to("/?login_error=expired").into_response();
    };

    let profile = match vortice.profile(code, &verifier, &redirect_uri).await {
        Ok(profile) => profile,
        Err(message) => {
            return auth_error_page(
                StatusCode::BAD_GATEWAY,
                "Couldn't sign in with Vortice",
                &message,
            );
        }
    };
    let (username, display_name) = match clean_profile(&profile) {
        Ok(pair) => pair,
        Err(message) => {
            return auth_error_page(StatusCode::BAD_REQUEST, "Unusable Vortice account", message);
        }
    };

    match st
        .store
        .link_vortice_user(&profile.sub, &username, &display_name)
    {
        Ok(user) => {
            println!("vortice sign-in: {}", user.username);
            if let Some(app) = app {
                // Native clients never type a code. The browser sheet finishes the
                // Vortice flow, then a page hands the app a one-time code through its own scheme.
                let (code, _) = st.pairing.start(&user.username);
                return native_return_page(&app, &format!("code={code}"), true);
            }
            signed_in(&st, &headers, &user.username)
        }
        Err(store::LinkError::UsernameLinked) => auth_error_page(
            StatusCode::CONFLICT,
            "That username is already linked",
            "The matching Chalk account is linked to a different Vortice account. Sign in with that Vortice account, or rename it on Vortice.",
        ),
        Err(store::LinkError::Io(e)) => {
            eprintln!("could not link Vortice account {username}: {e}");
            auth_error_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't save the account",
                "Check the Chalk server log and try again.",
            )
        }
    }
}

/// POST /api/logout: ends this browser's Chalk session.
pub async fn logout(State(st): State<std::sync::Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(sid) = cookie_value(&headers, SESSION_COOKIE) {
        st.store.end_session(&sid);
    }
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        session_cookie("", 0, use_secure(&st, &headers)),
    );
    resp
}

// ---- helpers ----------------------------------------------------------------------------

/// Maps a Vortice profile onto Chalk's username rules. The lowercase form is
/// the storage key; the display form keeps the casing the person chose.
fn clean_profile(profile: &Profile) -> Result<(String, String), &'static str> {
    let (key, _) = clean_username(&profile.username)
        .map_err(|_| "Vortice returned a username Chalk can't use.")?;
    let display = clean_username(&profile.display_name)
        .ok()
        .filter(|(candidate, _)| *candidate == key)
        .map(|(_, display)| display)
        .unwrap_or_else(|| key.clone());
    Ok((key, display))
}

/// Returns (lowercase id, display name).
pub(crate) fn clean_username(raw: &str) -> Result<(String, String), &'static str> {
    let name = raw.trim();
    if !(3..=20).contains(&name.chars().count()) {
        return Err("Username must be 3 to 20 characters.");
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Username can only use letters, numbers and underscores.");
    }
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Err("Username must start with a letter.");
    }
    Ok((name.to_ascii_lowercase(), name.to_string()))
}

/// RFC 7636 S256: BASE64URL(SHA-256(verifier)) without padding.
fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url(digest.as_slice())
}

/// Base64url without padding. Small enough to keep a dependency out of the build.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 63) as usize] as char);
        }
    }
    out
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

const PAGE_CSS: &str = r#"
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100dvh; display: grid; place-items: center; padding: 24px;
    background: #0b0c0d; color: #ece9e4;
    font: 15px/1.6 ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  }
  main {
    width: min(460px, 100%); padding: 28px; border: 1px solid #2a2c2f;
    border-radius: 20px; background: #141618; box-shadow: 0 20px 60px rgba(0,0,0,.35);
  }
  h1 { margin: 0 0 8px; font-size: 22px; letter-spacing: -.02em; }
  p { margin: 0 0 20px; color: #a7a49f; }
  a {
    display: inline-flex; align-items: center; justify-content: center;
    padding: 9px 14px; border-radius: 10px; border: 1px solid #3a3d41;
    background: #1d2023; color: #ece9e4; font-weight: 600; text-decoration: none;
  }
  a:hover { background: #24282c; }
"#;

/// The one page shell Chalk's sign-in screens share. `title` and `body` are already escaped.
fn page_shell(title: &str, head_extra: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark">
<title>{title} · Chalk</title>
{head_extra}
<style>{PAGE_CSS}</style>
</head>
<body>
<main>
{body}
</main>
</body>
</html>"#
    )
}

fn auth_error_page(status: StatusCode, title: &str, message: &str) -> Response {
    let title = escape_html(title);
    let message = escape_html(message);
    let html = page_shell(
        &title,
        "",
        &format!("<h1>{title}</h1>\n<p>{message}</p>\n<a href=\"/\">Back to Chalk</a>"),
    );
    (status, [(header::CACHE_CONTROL, "no-store")], Html(html)).into_response()
}

/// The last hop of a native sign-in: hands the one-time code (or the error) back to the app's
/// URL scheme.
///
/// This is a page, not a redirect. Vortice's consent page submits a form under a CSP
/// `form-action` that names only Chalk's origin, and browsers that enforce that across the
/// redirect chain (every Chromium-based default browser) silently drop a redirect that goes
/// on to `chalkmac://` or `chalk://`. Loading a normal page first ends the form's navigation,
/// and the script/meta navigation that follows isn't subject to it. The button is the
/// fallback for browsers that only open an app from a tap.
fn native_return_page(app: &str, query: &str, signed_in: bool) -> Response {
    let target = app_callback(app, query);
    let href = escape_html(&target);
    // `<` is never in a callback URL, but this string goes into a script, so keep it inert anyway.
    let js_target = serde_json::to_string(&target)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c");
    let (title, message, button) = if signed_in {
        (
            "You're signed in",
            "Returning you to the Chalk app. If nothing happens, tap the button.",
            "Open Chalk",
        )
    } else {
        (
            "Sign-in didn't finish",
            "Returning you to the Chalk app. If nothing happens, tap the button.",
            "Open Chalk",
        )
    };
    let head = format!(
        r#"<meta http-equiv="refresh" content="0;url={href}">
<script>setTimeout(function () {{ location.replace({js_target}); }}, 0);</script>"#
    );
    let body = format!(
        "<h1>{title}</h1>\n<p>{message}</p>\n<a id=\"open-chalk\" href=\"{href}\">{button}</a>"
    );
    (
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(page_shell(title, &head, &body)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_app_callbacks_use_their_own_scheme() {
        assert_eq!(app_callback("mac", "code=abc"), "chalkmac://auth?code=abc");
        assert_eq!(app_callback("ios", "code=abc"), "chalk://auth?code=abc");
    }

    #[tokio::test]
    async fn native_return_is_a_page_not_a_redirect() {
        // A redirect to a custom scheme is dropped when it follows Vortice's form POST in a
        // Chromium-based browser, so the hand-back has to be a page with its own navigation.
        for (app, scheme) in [("mac", "chalkmac"), ("ios", "chalk")] {
            let resp = native_return_page(app, "code=123456", true);
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(resp.headers().get(header::LOCATION).is_none());
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let html = String::from_utf8(bytes.to_vec()).unwrap();
            let url = format!("{scheme}://auth?code=123456");
            assert!(html.contains(&format!("href=\"{url}\"")), "{html}");
            assert!(html.contains(&format!("content=\"0;url={url}\"")), "{html}");
            assert!(html.contains(&format!("location.replace(\"{url}\")")), "{html}");
        }
        let denied = native_return_page("mac", "error=denied", false);
        let bytes = axum::body::to_bytes(denied.into_body(), 64 * 1024)
            .await
            .unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("chalkmac://auth?error=denied"));
    }

    #[test]
    fn authorize_url_has_exact_redirect_and_pkce() {
        let vortice = Vortice {
            issuer: DEFAULT_ISSUER.into(),
            client_id: "vc_test".into(),
            client_secret: "secret".into(),
            public_url: "http://127.0.0.1:8087".into(),
            http: reqwest::Client::new(),
        };
        let url = reqwest::Url::parse(&vortice.authorize_url("state-1", "challenge-1")).unwrap();
        assert_eq!(url.origin().ascii_serialization(), "https://www.vortice.app");
        assert_eq!(url.path(), "/oauth/authorize");
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            params.get("redirect_uri").map(String::as_str),
            Some("http://127.0.0.1:8087/auth/vortice/callback")
        );
        assert_eq!(
            params.get("scope").map(String::as_str),
            Some("profile email")
        );
        assert_eq!(
            params.get("response_type").map(String::as_str),
            Some("code")
        );
        assert_eq!(params.get("state").map(String::as_str), Some("state-1"));
        assert_eq!(
            params.get("code_challenge").map(String::as_str),
            Some("challenge-1")
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
    }

    #[tokio::test]
    async fn token_exchange_reads_the_profile() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };

        let seen = std::sync::Arc::new(Mutex::new(String::new()));
        let token_seen = seen.clone();
        let app = Router::new()
            .route(
                "/oauth/token",
                post(move |body: String| {
                    let token_seen = token_seen.clone();
                    async move {
                        *token_seen.lock().unwrap() = body;
                        Json(json!({
                            "access_token": "tok",
                            "token_type": "Bearer",
                            "expires_in": 900
                        }))
                    }
                }),
            )
            .route(
                "/oauth/userinfo",
                get(|| async {
                    Json(json!({
                        "sub": "sub-1",
                        "username": "trignomtry",
                        "display_username": "Trignomtry",
                        "email": "t@example.com"
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let vortice = Vortice {
            issuer: format!("http://{addr}"),
            client_id: "vc_test".into(),
            client_secret: "secret".into(),
            public_url: "http://127.0.0.1:8087".into(),
            http: reqwest::Client::new(),
        };
        let profile = vortice
            .profile(
                "the-code",
                "the-verifier",
                "http://127.0.0.1:8087/auth/vortice/callback",
            )
            .await
            .unwrap();
        assert_eq!(profile.sub, "sub-1");
        assert_eq!(profile.username, "trignomtry");
        assert_eq!(profile.display_name, "Trignomtry");

        let body = seen.lock().unwrap().clone();
        assert!(body.contains("grant_type=authorization_code"));
        assert!(body.contains("code=the-code"));
        assert!(body.contains("code_verifier=the-verifier"));
        assert!(body.contains("client_id=vc_test"));
        server.abort();
    }

    #[tokio::test]
    async fn token_errors_are_mapped_to_a_useful_message() {
        use axum::{Json, Router, http::StatusCode, routing::post};

        let app = Router::new().route(
            "/oauth/token",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "invalid_client"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let vortice = Vortice {
            issuer: format!("http://{addr}"),
            client_id: "vc_test".into(),
            client_secret: "wrong".into(),
            public_url: "http://127.0.0.1:8087".into(),
            http: reqwest::Client::new(),
        };
        let error = vortice
            .profile("code", "verifier", "http://127.0.0.1/cb")
            .await
            .unwrap_err();
        assert!(error.contains("client credentials"), "{error}");
        server.abort();
    }

    #[tokio::test]
    async fn guest_profiles_without_an_email_are_rejected() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };

        let app = Router::new()
            .route(
                "/oauth/token",
                post(|| async { Json(json!({"access_token": "tok", "token_type": "Bearer"})) }),
            )
            .route(
                "/oauth/userinfo",
                get(|| async {
                    Json(json!({
                        "sub": "guest-1",
                        "username": "guest",
                        "display_username": "Guest"
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let vortice = Vortice {
            issuer: format!("http://{addr}"),
            client_id: "vc_test".into(),
            client_secret: "secret".into(),
            public_url: "http://127.0.0.1:8087".into(),
            http: reqwest::Client::new(),
        };
        let error = vortice
            .profile("code", "verifier", "http://127.0.0.1/cb")
            .await
            .unwrap_err();
        assert!(error.contains("verified email"), "{error}");
        server.abort();
    }

    #[test]
    fn pkce_matches_the_rfc_vector() {
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn base64url_has_no_padding() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn usernames_are_safe_and_case_preserving() {
        assert_eq!(
            clean_username("  Trig_N ").unwrap(),
            ("trig_n".to_string(), "Trig_N".to_string())
        );
        assert!(clean_username("ab").is_err());
        assert!(clean_username("a".repeat(21).as_str()).is_err());
        assert!(clean_username("9lives").is_err());
        assert!(clean_username("_lead").is_err());
        assert!(clean_username("sp ace").is_err());
        assert!(clean_username("émile").is_err());
        assert!(clean_username("../etc").is_err());
    }

    #[test]
    fn profile_display_falls_back_to_the_canonical_username() {
        let profile = Profile {
            sub: "abc".into(),
            username: "trignomtry".into(),
            display_name: "Trignomtry".into(),
        };
        assert_eq!(
            clean_profile(&profile).unwrap(),
            ("trignomtry".to_string(), "Trignomtry".to_string())
        );

        let mismatched = Profile {
            sub: "abc".into(),
            username: "trignomtry".into(),
            display_name: "someone_else".into(),
        };
        assert_eq!(
            clean_profile(&mismatched).unwrap(),
            ("trignomtry".to_string(), "trignomtry".to_string())
        );
    }

    #[test]
    fn pending_logins_are_single_use() {
        let pending = PendingLogins::default();
        let state = pending.insert(
            "verifier".into(),
            "http://127.0.0.1:8087/cb".into(),
            Some("ios".into()),
        );
        assert_eq!(
            pending.take(&state),
            Some((
                "verifier".to_string(),
                "http://127.0.0.1:8087/cb".to_string(),
                Some("ios".to_string())
            ))
        );
        assert!(pending.take(&state).is_none());
        assert!(pending.take("not-a-state").is_none());
    }

    #[test]
    fn origins_are_strict() {
        assert!(is_origin("https://vortice.app"));
        assert!(is_origin("http://127.0.0.1:8087"));
        assert!(is_origin("https://vortice.app/"));
        assert!(!is_origin("https://vortice.app/path"));
        assert!(!is_origin("https://vortice.app?x=1"));
        assert!(!is_origin("ftp://vortice.app"));
        assert!(!is_origin("not a url"));
    }

    #[test]
    fn limiter_blocks_then_clears() {
        let l = Limiter::default();
        let w = Duration::from_secs(60);
        for _ in 0..3 {
            assert!(l.blocked("k", 3, w).is_none());
            l.hit("k");
        }
        assert!(l.blocked("k", 3, w).is_some());
        assert!(l.blocked("other", 3, w).is_none());
    }

    #[test]
    fn client_ip_trusts_proxy_only_from_loopback() {
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("6.6.6.6, 203.0.113.9"),
        );
        let loopback: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let remote: SocketAddr = "198.51.100.7:5555".parse().unwrap();
        assert_eq!(client_ip(&h, loopback), "203.0.113.9");
        assert_eq!(client_ip(&h, remote), "198.51.100.7");
        assert_eq!(client_ip(&HeaderMap::new(), loopback), "127.0.0.1");
    }

    #[test]
    fn session_cookie_is_locked_down() {
        let cookie = session_cookie("abc", 60, true);
        let cookie = cookie.to_str().unwrap();
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Lax"));
        assert!(cookie.contains("Secure"));
        assert!(cookie.contains("Max-Age=60"));
    }
}
