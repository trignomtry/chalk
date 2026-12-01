//! "Log in with Vortice".
//!
//! Vortice isn't OAuth/OIDC. Its flow is:
//!   1. Send the browser to  {VORTICE_URL}/dash/wv/vortice.html?key=<public key>&callback=<our callback URL>
//!   2. The user logs in / approves on Vortice, which redirects the browser to our
//!      callback with `?key=<app key>` appended.
//!   3. We verify the key server-to-server with  GET {VORTICE_URL}/api/apps/<app key>/userdata
//!      which returns { username, display_username, status }.
//!
//! The app key is a long-lived bearer credential, so we only ever hold it in memory
//! for the duration of the callback request: we don't store it, don't log it, and
//! answer the callback with a redirect so it doesn't stay in the address bar/history.
//!
//! Vortice has no `state` parameter, so we add our own CSRF value: a random nonce
//! kept in a short-lived cookie and echoed back inside the callback URL as `?s=`.

use std::{env, sync::Arc, time::Duration};

use axum::{
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::Value;

use crate::{AppState, store};

pub const SESSION_COOKIE: &str = "chalk_session";
const STATE_COOKIE: &str = "chalk_login";
const STATE_TTL_SECS: i64 = 600;

pub struct Vortice {
    /// Where Vortice lives, e.g. `http://localhost:8081` or `https://www.vortice.app`.
    pub url: String,
    /// The app's public key from Vortice's /dash/app/new/ page.
    pub public_key: String,
    /// Where *Chalk* is reachable from the browser, e.g. `http://localhost:8087`.
    /// Its host:port must match what was registered with Vortice.
    pub public_url: Url,
    http: Client,
}

pub struct VorticeUser {
    pub username: String,
    pub display_name: String,
}

impl Vortice {
    /// Returns `None` (login disabled) unless `VORTICE_PUBLIC_KEY` is set.
    ///
    /// Defaults match the deployed setup: Vortice at https://www.vortice.app and Chalk
    /// served at https://chalk.vortice.app (the address registered with Vortice). For local
    /// development set `VORTICE_URL=http://localhost:8081` and `PUBLIC_URL=http://localhost:8087`
    /// (and register that host:port with your local Vortice).
    pub fn from_env() -> Option<Self> {
        let public_key = env::var("VORTICE_PUBLIC_KEY").ok()?.trim().to_string();
        if public_key.is_empty() {
            return None;
        }
        let url = env::var("VORTICE_URL").unwrap_or_else(|_| "https://www.vortice.app".into());
        let url = url.trim().trim_end_matches('/').to_string();
        let public_url = env::var("PUBLIC_URL").unwrap_or_else(|_| "https://chalk.vortice.app".into());
        let public_url = Url::parse(public_url.trim().trim_end_matches('/'))
            .unwrap_or_else(|e| panic!("PUBLIC_URL is not a valid URL: {e}"));
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("chalk")
            .build()
            .expect("failed to build HTTP client");
        Some(Self { url, public_key, public_url, http })
    }

    fn secure_cookies(&self) -> bool {
        self.public_url.scheme() == "https"
    }

    /// True when Chalk is configured to be reached on this machine (localhost / 127.0.0.1 / ::1).
    fn public_is_loopback(&self) -> bool {
        matches!(self.public_url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    }

    /// `host[:port]` Vortice must have on its allowlist for our callback.
    pub fn callback_host(&self) -> String {
        match (self.public_url.host_str(), self.public_url.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        }
    }

    fn login_url(&self, nonce: &str) -> Option<String> {
        let mut callback = self.public_url.join("/auth/vortice/callback").ok()?;
        callback.query_pairs_mut().append_pair("s", nonce);
        let mut url = Url::parse(&format!("{}/dash/wv/vortice.html", self.url)).ok()?;
        url.query_pairs_mut().append_pair("key", &self.public_key).append_pair("callback", callback.as_str());
        Some(url.into())
    }

    /// Server-to-server identity check for an app key.
    async fn userdata(&self, app_key: &str) -> Result<VorticeUser, String> {
        let url = format!("{}/api/apps/{}/userdata", self.url, app_key);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("Couldn't reach Vortice at {} ({}).", self.url, e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("Vortice returned an error ({}).", resp.status()));
        }
        // Vortice reports most failures as HTTP 200 with {"error": "..."}.
        let v: Value = resp.json().await.map_err(|_| "Vortice sent a reply Chalk couldn't read.".to_string())?;
        if let Some(err) = v["error"].as_str() {
            return Err(format!("Vortice said: {err}"));
        }
        // `userdata` doesn't enforce account status itself.
        match v["status"].as_str() {
            Some("normal") => {}
            Some(other) => return Err(format!("This Vortice account can't log in right now (status: {other}).")),
            None => return Err("Vortice didn't report the account status.".into()),
        }
        let username = v["username"].as_str().unwrap_or("").to_ascii_lowercase();
        let valid = (3..=20).contains(&username.len())
            && username.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && username.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if !valid {
            return Err("Vortice returned an unexpected username.".into());
        }
        let display = v["display_username"]
            .as_str()
            .filter(|d| d.eq_ignore_ascii_case(&username))
            .unwrap_or(&username)
            .to_string();
        Ok(VorticeUser { username, display_name: display })
    }
}

// ---- cookies -------------------------------------------------------------------------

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

fn set_cookie(name: &str, value: &str, max_age: i64, path: &str, secure: bool) -> HeaderValue {
    let mut c = format!("{name}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax");
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c).expect("cookie is ASCII")
}

/// The logged-in user for this request, if any.
pub fn current_user(st: &AppState, headers: &HeaderMap) -> Option<(String, store::User)> {
    let sid = cookie_value(headers, SESSION_COOKIE)?;
    let user = st.store.session_user(&sid)?;
    Some((sid, user))
}

// ---- pages ---------------------------------------------------------------------------

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn error_page(status: StatusCode, title: &str, detail: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
         <title>Chalk · login</title>\
         <body style=\"font:16px/1.5 -apple-system,sans-serif;max-width:34rem;margin:15vh auto;padding:0 1rem\">\
         <h2>{}</h2><p>{}</p><p><a href=\"/\">Back to Chalk</a></p></body>",
        escape(title),
        escape(detail)
    );
    let mut resp = (status, Html(body)).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

// ---- handlers ------------------------------------------------------------------------

/// GET /auth/login → bounce to Vortice's hosted login page.
pub async fn login(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some(v) = &st.vortice else {
        return error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            "Vortice login isn't set up",
            "Set VORTICE_PUBLIC_KEY (and VORTICE_URL / PUBLIC_URL if needed) and restart Chalk. See the README.",
        );
    };

    // Local dev only: the login-state cookie is bound to the host, so if Chalk is meant to be
    // opened at localhost, don't let the login start from 127.0.0.1 (Vortice would send the
    // browser back to localhost, without the cookie). Never do this for a real public address:
    // behind a reverse proxy the Host header may be rewritten, which would cause a redirect loop.
    let wanted = v.callback_host();
    let actual = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if v.public_is_loopback() && !actual.eq_ignore_ascii_case(&wanted) {
        let target = v.public_url.join("/auth/login").map(String::from).unwrap_or_else(|_| "/".into());
        return (StatusCode::SEE_OTHER, [(header::LOCATION, target)]).into_response();
    }

    let nonce = store::random_token();
    let Some(target) = v.login_url(&nonce) else {
        return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Bad Vortice configuration", "VORTICE_URL / PUBLIC_URL aren't valid URLs.");
    };
    let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, target)]).into_response();
    resp.headers_mut()
        .append(header::SET_COOKIE, set_cookie(STATE_COOKIE, &nonce, STATE_TTL_SECS, "/auth", v.secure_cookies()));
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    key: Option<String>,
    s: Option<String>,
}

/// GET /auth/vortice/callback?key=<app key>&s=<our nonce>
pub async fn callback(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<CallbackQuery>) -> Response {
    let Some(v) = &st.vortice else {
        return error_page(StatusCode::SERVICE_UNAVAILABLE, "Vortice login isn't set up", "Set VORTICE_PUBLIC_KEY and restart Chalk.");
    };
    let secure = v.secure_cookies();
    let clear_state = set_cookie(STATE_COOKIE, "", 0, "/auth", secure);

    let fail = |status: StatusCode, detail: &str| {
        let mut r = error_page(status, "Couldn't log you in", detail);
        r.headers_mut().append(header::SET_COOKIE, clear_state.clone());
        r
    };

    // 1. CSRF: the nonce we put in the callback URL must match the cookie we set.
    let cookie_nonce = cookie_value(&headers, STATE_COOKIE).unwrap_or_default();
    let nonce_ok = !cookie_nonce.is_empty() && q.s.as_deref() == Some(cookie_nonce.as_str());
    if !nonce_ok {
        return fail(StatusCode::BAD_REQUEST, "That login attempt expired or didn't start here. Please try again.");
    }

    // 2. The app key goes into a URL path, so only accept the shape Vortice issues.
    let key = q.key.unwrap_or_default();
    if key.len() < 6 || key.len() > 64 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return fail(StatusCode::BAD_REQUEST, "Vortice didn't send a valid login key.");
    }

    // 3. Ask Vortice who this is.
    let user = match v.userdata(&key).await {
        Ok(u) => u,
        Err(e) => return fail(StatusCode::UNAUTHORIZED, &e),
    };

    // 4. Our own session. The Vortice app key is dropped here, never stored.
    let sid = match st.store.login(&user.username, &user.display_name) {
        Ok(sid) => sid,
        Err(e) => {
            eprintln!("could not save login: {e}");
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "Chalk couldn't save your session. Check the server log.");
        }
    };

    let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
    let h = resp.headers_mut();
    h.append(header::SET_COOKIE, set_cookie(SESSION_COOKIE, &sid, store::SESSION_TTL_SECS, "/", secure));
    h.append(header::SET_COOKIE, clear_state);
    // Don't leak the callback URL (it carries the app key) via Referer, and don't cache it.
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// POST /auth/logout → ends Chalk's session. (Vortice's own session is left alone.)
pub async fn logout(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(sid) = cookie_value(&headers, SESSION_COOKIE) {
        st.store.end_session(&sid);
    }
    let secure = st.vortice.as_ref().is_some_and(|v| v.secure_cookies());
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().append(header::SET_COOKIE, set_cookie(SESSION_COOKIE, "", 0, "/", secure));
    resp
}
