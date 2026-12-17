use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::{native, DebugInfo, Inner};

pub const DEFAULT_SERVER: &str = "https://chalk.vortice.app";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthResult {
    pub ok: bool,
    pub error: Option<String>,
}

pub fn session_path(app: &AppHandle) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let home = app
            .path()
            .home_dir()
            .unwrap_or_else(|_| PathBuf::from("."));
        home.join("Library/Application Support/Chalk/session")
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("session")
    }
}

pub fn load_session(path: &PathBuf) -> Option<String> {
    let value = fs::read_to_string(path).ok()?;
    let trimmed = value.trim().to_string();
    if trimmed.is_empty() { None } else { Some(trimmed) }
}

pub fn save_session(path: &PathBuf, token: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Couldn't save your session: {e}"))?;
        #[cfg(target_os = "macos")]
        {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension(format!(
        "tmp-{}",
        std::process::id()
    ));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("Couldn't save your session: {e}"))?;
    file.write_all(token.as_bytes())
        .map_err(|e| format!("Couldn't save your session: {e}"))?;
    drop(file);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("Couldn't save your session: {e}"))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

pub fn delete_session(path: &PathBuf) {
    let _ = fs::remove_file(path);
}

pub fn init_server() -> String {
    let mut server = DEFAULT_SERVER.to_string();
    if cfg!(debug_assertions) {
        if let Ok(value) = std::env::var("CHALK_DEV_SERVER") {
            let trimmed = value.trim().trim_end_matches('/').to_string();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                server = trimmed;
            }
        }
    }
    server
}

pub fn init_debug_info() -> (DebugInfo, Option<String>) {
    let mut info = DebugInfo {
        start_tab: None,
        start_thread: None,
        settings_section: None,
        dev_send: None,
        skip_notifications: false,
        debug_build: cfg!(debug_assertions),
    };
    let mut dev_session = None;
    if cfg!(debug_assertions) {
        let env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
        info.start_tab = env("CHALK_START_TAB");
        info.start_thread = env("CHALK_START_THREAD");
        info.settings_section = env("CHALK_SETTINGS_SECTION");
        info.dev_send = env("CHALK_DEV_SEND");
        info.skip_notifications = env("CHALK_SKIP_NOTIFICATIONS").as_deref() == Some("1");
        if std::env::var("CHALK_DEV_SERVER").is_ok() {
            dev_session = env("CHALK_DEV_SESSION");
        }
    }
    (info, dev_session)
}

pub fn callback_scheme(platform: &str) -> &'static str {
    if platform == "mac" { "chalkmac" } else { "chalk" }
}

pub fn publish_auth(inner: &Arc<Inner>, result: AuthResult) {
    if let Ok(mut slot) = inner.auth_result.lock() {
        *slot = Some(result.clone());
    }
    let _ = inner.app.emit("auth-done", &result);
}

pub fn publish_push_token(inner: &Arc<Inner>, token: String) {
    if let Ok(mut slot) = inner.push_token.lock() {
        *slot = Some(token.clone());
    }
    let _ = inner.app.emit("push-token", serde_json::json!({ "token": token }));
}

pub fn publish_push_failed(inner: &Arc<Inner>, error: String) {
    if let Ok(mut slot) = inner.push_error.lock() {
        *slot = Some(error.clone());
    }
    let _ = inner.app.emit("push-failed", serde_json::json!({ "error": error }));
}

/// Handle a `chalk://auth?code=…` / `chalkmac://auth?code=…` link: exchange the one-time
/// code for a session, save it, and let the web UI know.
pub async fn handle_deep_link(inner: Arc<Inner>, raw: String) {
    let Ok(url) = url::Url::parse(raw.trim()) else { return };
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != callback_scheme(inner.platform) {
        return;
    }
    if inner.session().is_some() {
        return;
    }
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let value = |name: &str| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());

    if let Some(error) = value("error") {
        let message = match error.as_str() {
            "denied" => "Vortice sign-in was cancelled.",
            "cancelled" => "Sign-in was cancelled.",
            "expired" => "That sign-in link expired. Try again.",
            _ => "Vortice couldn't finish the sign-in. Try once more.",
        };
        publish_auth(
            &inner,
            AuthResult { ok: false, error: Some(message.to_string()) },
        );
        return;
    }
    let Some(code) = value("code").filter(|c| !c.is_empty()) else {
        publish_auth(
            &inner,
            AuthResult {
                ok: false,
                error: Some("Sign-in didn't come back with a code. Try once more.".into()),
            },
        );
        return;
    };

    if inner.claiming.swap(true, Ordering::SeqCst) {
        return;
    }
    let result = claim_code(&inner, &code).await;
    inner.claiming.store(false, Ordering::SeqCst);
    match result {
        Ok(session) => {
            if let Err(err) = save_session(&inner.session_path, &session) {
                publish_auth(&inner, AuthResult { ok: false, error: Some(err) });
                return;
            }
            if let Ok(mut slot) = inner.session.lock() {
                *slot = Some(session);
            }
            publish_auth(&inner, AuthResult { ok: true, error: None });
        }
        Err(message) => {
            let message = if message.is_empty() {
                "Couldn't finish signing in. Try again.".to_string()
            } else {
                format!("Couldn't finish signing in. {message}")
            };
            publish_auth(&inner, AuthResult { ok: false, error: Some(message) });
        }
    }
}

async fn claim_code(inner: &Arc<Inner>, code: &str) -> Result<String, String> {
    let url = format!("{}/api/auth/app/claim", inner.server);
    let resp = inner
        .http
        .post(&url)
        .json(&serde_json::json!({ "code": code, "deviceName": inner.device_name }))
        .send()
        .await
        .map_err(|_| "Can't reach Chalk right now. Check your connection and try again.".to_string())?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(&text).ok();
    if status.is_success() {
        if let Some(session) = parsed
            .as_ref()
            .and_then(|v| v.get("session"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(session.to_string());
        }
        return Err("Chalk did not return a session. Try signing in again.".into());
    }
    let message = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if message.is_empty() {
        if status.as_u16() == 401 {
            Err("Chalk couldn't verify that sign-in. Try again.".into())
        } else {
            Err(format!("Chalk returned HTTP {}.", status.as_u16()))
        }
    } else {
        Err(message)
    }
}

// ───────────────────────── commands ─────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushState {
    pub token: Option<String>,
    pub error: Option<String>,
}

#[tauri::command]
pub fn auth_start(state: tauri::State<'_, crate::AppState>) -> Result<String, String> {
    let inner = &state.inner;
    let url = format!(
        "{}/auth/vortice?app={}",
        inner.server,
        if inner.platform == "mac" { "mac" } else { "ios" }
    );
    native::start_web_auth(&url);
    Ok(url)
}

#[tauri::command]
pub fn auth_take_result(state: tauri::State<'_, crate::AppState>) -> Option<AuthResult> {
    state.inner.auth_result.lock().ok().and_then(|mut slot| slot.take())
}

#[tauri::command]
pub fn clear_session(state: tauri::State<'_, crate::AppState>) {
    if !state.inner.dev_session {
        delete_session(&state.inner.session_path);
    }
    if let Ok(mut slot) = state.inner.session.lock() {
        *slot = None;
    }
}

#[tauri::command]
pub fn open_external(url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|_| "That link isn't valid.".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {
            native::open_url(&url);
            Ok(())
        }
        _ => Err("That link isn't valid.".into()),
    }
}



#[tauri::command]
pub fn push_request(state: tauri::State<'_, crate::AppState>) {
    let _ = &state.inner;
    native::request_push();
}

#[tauri::command]
pub fn push_state(state: tauri::State<'_, crate::AppState>) -> PushState {
    PushState {
        token: state.inner.push_token.lock().ok().and_then(|mut v| v.take()),
        error: state.inner.push_error.lock().ok().and_then(|mut v| v.take()),
    }
}

#[tauri::command]
pub fn push_forget(state: tauri::State<'_, crate::AppState>) {
    if let Ok(mut v) = state.inner.push_token.lock() {
        *v = None;
    }
    if let Ok(mut v) = state.inner.push_error.lock() {
        *v = None;
    }
}

// ───────────────────────── save / share exports ─────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveResult {
    pub name: String,
    pub location: String,
    pub shared: bool,
}

fn unique_path(dir: &std::path::Path, filename: &str) -> PathBuf {
    let safe: String = filename
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._- ()".contains(c) { c } else { '_' })
        .collect();
    let safe = if safe.trim().is_empty() { "chalk-export".to_string() } else { safe };
    let mut candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let path = std::path::Path::new(&safe);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("chalk-export");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 2..999 {
        let name = if ext.is_empty() {
            format!("{stem}-{i}")
        } else {
            format!("{stem}-{i}.{ext}")
        };
        candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-new"))
}

#[tauri::command]
pub async fn save_export(
    state: tauri::State<'_, crate::AppState>,
    path: String,
    filename: String,
) -> Result<SaveResult, String> {
    crate::api::validate_path(&path)?;
    let inner = state.inner.clone();
    let url = format!("{}{}", inner.server, path);
    let mut rb = inner.http.get(&url);
    if let Some(s) = inner.session() {
        rb = rb.bearer_auth(s);
    }
    let resp = rb
        .send()
        .await
        .map_err(|_| "Can't reach Chalk right now. Check your connection and try again.".to_string())?;
    let status = resp.status();
    let bytes = resp.bytes().await.unwrap_or_default();
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        return Err(if text.is_empty() {
            format!("Chalk returned HTTP {}.", status.as_u16())
        } else {
            text.chars().take(200).collect()
        });
    }
    let target_dir = inner
        .app
        .path()
        .download_dir()
        .or_else(|_| inner.app.path().home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|_| std::env::temp_dir());
    let target = unique_path(&target_dir, &filename);
    fs::write(&target, &bytes).map_err(|e| format!("Couldn't save that file: {e}"))?;
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("export").to_string();
    let location = target.to_string_lossy().into_owned();
    #[cfg(target_os = "ios")]
    {
        native::share_file(&location);
        Ok(SaveResult { name, location, shared: true })
    }
    #[cfg(not(target_os = "ios"))]
    {
        Ok(SaveResult { name, location, shared: false })
    }
}

/// Shared session accessors.
impl Inner {
    pub fn session(&self) -> Option<String> {
        self.session.lock().ok().and_then(|s| s.clone())
    }
}
