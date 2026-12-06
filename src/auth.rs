//! Accounts: sign up / log in with a username and password.
//!
//! - Passwords are hashed with Argon2id (random salt, PHC string stored in the data
//!   file). Hashing runs on the blocking thread pool so it can't stall chat streams.
//! - A successful signup or login starts a server-side session; the browser only
//!   gets an opaque random id in an HttpOnly, SameSite=Lax cookie.
//! - Failed logins are rate limited per username and per client address, and a login
//!   for an unknown username still does a full hash check so response time doesn't
//!   reveal which usernames exist.

use std::{
    collections::HashMap,
    env,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    AppState, json_error, me_json,
    store::{self, CreateError},
};

pub const SESSION_COOKIE: &str = "chalk_session";

const MIN_PASSWORD: usize = 8;
/// Keeps a huge "password" from turning into a CPU/memory attack on the hasher.
const MAX_PASSWORD_BYTES: usize = 128;

const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_MAX_PER_USER: usize = 5;
const LOGIN_MAX_PER_IP: usize = 20;
const SIGNUP_WINDOW: Duration = Duration::from_secs(60 * 60);
const SIGNUP_MAX_PER_IP: usize = 10;

// ---- config ----------------------------------------------------------------------------

/// Settings read once at startup.
pub struct AuthConfig {
    /// Always mark cookies `Secure` (set `COOKIE_SECURE=1`). Otherwise they're marked
    /// `Secure` whenever a request arrives with `X-Forwarded-Proto: https`.
    pub force_secure_cookies: bool,
}

impl AuthConfig {
    pub fn from_env() -> Self {
        let on = |k: &str| env::var(k).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
        Self {
            force_secure_cookies: on("COOKIE_SECURE"),
        }
    }
}

// ---- rate limiting ----------------------------------------------------------------------

/// In-memory sliding-window counter. Resets when Chalk restarts, which is fine here.
#[derive(Default)]
pub struct Limiter {
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl Limiter {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Instant>>> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// If `key` already has `max` hits inside `window`, how long until it may try again.
    fn blocked(&self, key: &str, max: usize, window: Duration) -> Option<Duration> {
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

    fn hit(&self, key: &str) {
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

    fn clear(&self, key: &str) {
        self.lock().remove(key);
    }
}

/// Who is calling, for rate limiting. When Chalk sits behind a reverse proxy on the same
/// machine (the connection comes from loopback), trust the address the proxy appended to
/// `X-Forwarded-For` (the last entry); otherwise use the connection's own address.
fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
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
    json_error(
        StatusCode::TOO_MANY_REQUESTS,
        format!(
            "Too many attempts. Try again in {mins} minute{}.",
            if mins == 1 { "" } else { "s" }
        ),
    )
}

// ---- passwords --------------------------------------------------------------------------

fn hash_password(password: &str) -> Result<String, String> {
    let mut raw = [0u8; 16];
    rand::fill(&mut raw);
    let salt = SaltString::encode_b64(&raw).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// A real hash of a throwaway password, verified against when the username doesn't exist
/// so "no such user" and "wrong password" take the same time.
fn dummy_hash() -> &'static str {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(|| hash_password("not-a-real-password").expect("argon2 works"))
}

/// Call once at startup so the first login doesn't pay for building the dummy hash.
pub fn warm_up() {
    let _ = dummy_hash();
}

async fn hash_blocking(password: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| e.to_string())?
}

/// `true` only if `stored` is a real hash and `password` matches it.
async fn verify_blocking(stored: Option<String>, password: String) -> bool {
    tokio::task::spawn_blocking(move || {
        let real = stored.is_some();
        let hash = stored.unwrap_or_else(|| dummy_hash().to_string());
        let Ok(parsed) = PasswordHash::new(&hash) else {
            return false;
        };
        let ok = Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
        ok && real
    })
    .await
    .unwrap_or(false)
}

// ---- validation -------------------------------------------------------------------------

/// Returns (lowercase id, display name).
fn clean_username(raw: &str) -> Result<(String, String), &'static str> {
    let name = raw.trim();
    if !(3..=20).contains(&name.len()) {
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

fn check_password(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(format!(
            "Password must be at least {MIN_PASSWORD} characters."
        ));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(format!(
            "Password is too long (at most {MAX_PASSWORD_BYTES} bytes)."
        ));
    }
    Ok(())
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

/// The logged-in user for this request, if any.
pub fn current_user(st: &AppState, headers: &HeaderMap) -> Option<(String, store::User)> {
    let sid = cookie_value(headers, SESSION_COOKIE)?;
    let user = st.store.session_user(&sid)?;
    Some((sid, user))
}

/// 200 with the user's profile JSON and a fresh session cookie.
fn logged_in(st: &AppState, headers: &HeaderMap, username: &str) -> Response {
    let sid = match st.store.start_session(username) {
        Ok(sid) => sid,
        Err(e) => {
            eprintln!("could not start session: {e}");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't save your session. Check the Chalk server log.",
            );
        }
    };
    let Some(user) = st.store.session_user(&sid) else {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Couldn't start your session.",
        );
    };
    let mut resp = Json(me_json(&user)).into_response();
    let h = resp.headers_mut();
    h.append(
        header::SET_COOKIE,
        session_cookie(&sid, store::SESSION_TTL_SECS, use_secure(st, headers)),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

// ---- handlers ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Credentials {
    username: String,
    password: String,
}

/// POST /api/signup {username, password}: creates the account and logs you in.
pub async fn signup(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Credentials>,
) -> Response {
    let (id, display) = match clean_username(&body.username) {
        Ok(v) => v,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = check_password(&body.password) {
        return json_error(StatusCode::BAD_REQUEST, e);
    }

    // Hashing is the expensive part, so it's what we limit.
    let ip_key = format!("signup-ip:{}", client_ip(&headers, peer));
    if let Some(wait) = st
        .limiter
        .blocked(&ip_key, SIGNUP_MAX_PER_IP, SIGNUP_WINDOW)
    {
        return too_many(wait);
    }
    st.limiter.hit(&ip_key);

    let hash = match hash_blocking(body.password).await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("password hashing failed: {e}");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't create the account. Check the Chalk server log.",
            );
        }
    };
    match st.store.create_user(&id, &display, &hash) {
        Ok(()) => logged_in(&st, &headers, &id),
        Err(CreateError::Taken) => json_error(StatusCode::CONFLICT, "That username is taken."),
        Err(CreateError::Io(e)) => {
            eprintln!("could not save new account: {e}");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't save the account. Check the Chalk server log.",
            )
        }
    }
}

/// POST /api/login {username, password}
pub async fn login(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Credentials>,
) -> Response {
    let wrong = || json_error(StatusCode::UNAUTHORIZED, "Wrong username or password.");

    // A name that couldn't be a valid username can't exist; still go through the motions.
    let id = clean_username(&body.username)
        .map(|(id, _)| id)
        .unwrap_or_default();
    if body.password.len() > MAX_PASSWORD_BYTES {
        return wrong();
    }

    let user_key = format!("login-user:{id}");
    let ip_key = format!("login-ip:{}", client_ip(&headers, peer));
    let wait = st
        .limiter
        .blocked(&user_key, LOGIN_MAX_PER_USER, LOGIN_WINDOW)
        .or_else(|| st.limiter.blocked(&ip_key, LOGIN_MAX_PER_IP, LOGIN_WINDOW));
    if let Some(wait) = wait {
        return too_many(wait);
    }

    let stored = if id.is_empty() {
        None
    } else {
        st.store.password_hash(&id)
    };
    if !verify_blocking(stored, body.password).await {
        st.limiter.hit(&user_key);
        st.limiter.hit(&ip_key);
        return wrong();
    }
    st.limiter.clear(&user_key);
    logged_in(&st, &headers, &id)
}

/// POST /api/logout: ends this browser's session.
pub async fn logout(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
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
    fn passwords() {
        assert!(check_password("short").is_err());
        assert!(check_password("longenough").is_ok());
        assert!(check_password(&"x".repeat(129)).is_err());
    }

    #[tokio::test]
    async fn hash_and_verify() {
        let h = hash_blocking("correct horse".into()).await.unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_blocking(Some(h.clone()), "correct horse".into()).await);
        assert!(!verify_blocking(Some(h), "wrong horse".into()).await);
        // No such account: never succeeds, even with the "right" dummy password.
        assert!(!verify_blocking(None, "not-a-real-password".into()).await);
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
        l.clear("k");
        assert!(l.blocked("k", 3, w).is_none());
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
        // behind our own proxy: the last entry is the one the proxy saw
        assert_eq!(client_ip(&h, loopback), "203.0.113.9");
        // direct connection: ignore a header the client could have forged
        assert_eq!(client_ip(&h, remote), "198.51.100.7");
        assert_eq!(client_ip(&HeaderMap::new(), loopback), "127.0.0.1");
    }
}
