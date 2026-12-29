mod api;
mod auth;
mod call;
mod computer;
mod native;
mod offline;
mod voice;
#[cfg(target_os = "macos")]
mod local_agent;
#[cfg(not(target_os = "macos"))]
mod local_agent_stub {
    use serde::Serialize;

    #[derive(Serialize, Clone, Debug, Default)]
    #[serde(rename_all = "camelCase")]
    pub struct LocalAgentStatus {
        pub available: bool,
        pub paired_here: bool,
        pub device_id: Option<String>,
        pub service_installed: bool,
        pub helpers_current: bool,
        pub has_git: bool,
        pub apple_silicon: bool,
        pub install_dir: String,
    }

    #[tauri::command]
    pub fn local_agent_status() -> LocalAgentStatus {
        LocalAgentStatus::default()
    }
    #[tauri::command]
    pub async fn local_agent_install() -> Result<LocalAgentStatus, String> {
        Ok(LocalAgentStatus::default())
    }
    #[tauri::command]
    pub async fn local_agent_pick_folder() -> Result<Option<String>, String> {
        Ok(None)
    }
    #[tauri::command]
    pub async fn local_agent_pair() -> Result<LocalAgentStatus, String> {
        Err("Build Pro setup is only available on the Mac app.".into())
    }
    #[tauri::command]
    pub async fn local_agent_add_folder() -> Result<(), String> {
        Err("Build Pro setup is only available on the Mac app.".into())
    }
    #[tauri::command]
    pub async fn local_agent_install_service() -> Result<(), String> {
        Err("Build Pro setup is only available on the Mac app.".into())
    }
    #[tauri::command]
    pub async fn local_agent_restart_service() -> Result<(), String> {
        Err("Build Pro setup is only available on the Mac app.".into())
    }
    #[tauri::command]
    pub async fn local_agent_refresh_if_needed() -> Result<bool, String> {
        Ok(false)
    }
    #[tauri::command]
    pub async fn local_agent_install_dev_tools() -> Result<(), String> {
        Err("Build Pro setup is only available on the Mac app.".into())
    }
}
#[cfg(not(target_os = "macos"))]
use local_agent_stub as local_agent;

use std::collections::HashMap;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, RunEvent};

pub struct AppState {
    pub inner: Arc<Inner>,
}

pub struct Inner {
    pub app: AppHandle,
    pub http: reqwest::Client,
    pub server: String,
    pub platform: &'static str,
    pub device_name: String,
    pub session_path: PathBuf,
    pub session: Mutex<Option<String>>,
    pub dev_session: bool,
    pub streams: Mutex<HashMap<u64, tauri::async_runtime::JoinHandle<()>>>,
    pub next_stream: AtomicU64,
    pub auth_result: Mutex<Option<auth::AuthResult>>,
    pub claiming: std::sync::atomic::AtomicBool,
    pub push_token: Mutex<Option<String>>,
    pub push_error: Mutex<Option<String>>,
    pub debug: DebugInfo,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugInfo {
    pub start_tab: Option<String>,
    pub start_thread: Option<String>,
    pub settings_section: Option<String>,
    pub dev_send: Option<String>,
    pub skip_notifications: bool,
    pub debug_build: bool,
}

static GLOBAL: OnceLock<Arc<Inner>> = OnceLock::new();

fn platform_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "mac"
    }
    #[cfg(target_os = "ios")]
    {
        "ios"
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        "desktop"
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeInfo {
    pub platform: String,
    pub server: String,
    pub device_name: String,
    pub version: String,
    pub debug: bool,
    pub debug_build: bool,
    pub start_tab: Option<String>,
    pub start_thread: Option<String>,
    pub settings_section: Option<String>,
    pub dev_send: Option<String>,
    pub skip_notifications: bool,
    pub push_supported: bool,
    pub local_agent: Option<local_agent::LocalAgentStatus>,
}

#[tauri::command]
fn native_info(state: tauri::State<'_, AppState>) -> NativeInfo {
    let inner = &state.inner;
    let local_agent = if inner.platform == "mac" {
        Some(local_agent_status_for(&inner.app))
    } else {
        None
    };
    NativeInfo {
        platform: inner.platform.to_string(),
        server: inner.server.clone(),
        device_name: inner.device_name.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        debug: cfg!(debug_assertions),
        debug_build: inner.debug.debug_build,
        start_tab: inner.debug.start_tab.clone(),
        start_thread: inner.debug.start_thread.clone(),
        settings_section: inner.debug.settings_section.clone(),
        dev_send: inner.debug.dev_send.clone(),
        skip_notifications: inner.debug.skip_notifications,
        push_supported: inner.platform == "ios",
        local_agent,
    }
}

fn local_agent_status_for(app: &AppHandle) -> local_agent::LocalAgentStatus {
    #[cfg(target_os = "macos")]
    {
        local_agent::local_agent_status(app.clone())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        local_agent::LocalAgentStatus::default()
    }
}

// Callbacks invoked by the iOS Objective-C++ shim.
#[no_mangle]
pub extern "C" fn chalk_rust_on_url(url: *const c_char) {
    if url.is_null() {
        return;
    }
    let value = unsafe { CStr::from_ptr(url) }.to_string_lossy().into_owned();
    if let Some(inner) = GLOBAL.get() {
        let inner = inner.clone();
        tauri::async_runtime::spawn(async move {
            auth::handle_deep_link(inner, value).await;
        });
    }
}

#[no_mangle]
pub extern "C" fn chalk_rust_on_push_token(token: *const c_char) {
    if token.is_null() {
        return;
    }
    let value = unsafe { CStr::from_ptr(token) }.to_string_lossy().into_owned();
    if let Some(inner) = GLOBAL.get() {
        auth::publish_push_token(inner, value);
    }
}

#[no_mangle]
pub extern "C" fn chalk_rust_on_push_failed(error: *const c_char) {
    if error.is_null() {
        return;
    }
    let value = unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned();
    if let Some(inner) = GLOBAL.get() {
        auth::publish_push_failed(inner, value);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    builder
        .invoke_handler(tauri::generate_handler![
            native_info,
            api::api_request,
            api::stream_open,
            api::stream_close,
            auth::auth_start,
            auth::auth_take_result,
            auth::clear_session,
            auth::open_external,
            auth::push_request,
            auth::push_state,
            auth::push_forget,
            auth::save_export,
            call::open_call_window,
            call::call_window_set_expanded,
            call::close_call_window,
            voice::voice_available,
            voice::voice_prepare,
            voice::voice_listen,
            voice::voice_speak,
            voice::voice_hang_up,
            local_agent::local_agent_status,
            local_agent::local_agent_install,
            local_agent::local_agent_pick_folder,
            local_agent::local_agent_pair,
            local_agent::local_agent_add_folder,
            local_agent::local_agent_install_service,
            local_agent::local_agent_restart_service,
            local_agent::local_agent_refresh_if_needed,
            local_agent::local_agent_install_dev_tools,
            offline::offline_status,
            offline::offline_select,
            offline::offline_pick,
            offline::offline_start,
            offline::offline_stop,
            offline::offline_cancel,
            offline::offline_chat,
        ])
        .on_window_event(|window, event| {
            if window.label() == "call" && matches!(event, tauri::WindowEvent::Destroyed) {
                let _ = window.app_handle().emit_to("main", "call-window-closed", ());
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let server = auth::init_server();
            let (debug, dev_session_value) = auth::init_debug_info();
            let session_path = auth::session_path(&handle);
            let dev_session = dev_session_value.is_some();
            let session = match dev_session_value {
                Some(s) => Some(s),
                None => auth::load_session(&session_path),
            };
            let http = reqwest::Client::builder()
                .user_agent(format!("Chalk-Tauri/{}", env!("CARGO_PKG_VERSION")))
                .connect_timeout(std::time::Duration::from_secs(12))
                .pool_idle_timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("http client");
            let inner = Arc::new(Inner {
                app: handle.clone(),
                http,
                server,
                platform: platform_name(),
                device_name: native::device_name(),
                session_path,
                session: Mutex::new(session),
                dev_session,
                streams: Mutex::new(HashMap::new()),
                next_stream: AtomicU64::new(1),
                auth_result: Mutex::new(None),
                claiming: std::sync::atomic::AtomicBool::new(false),
                push_token: Mutex::new(None),
                push_error: Mutex::new(None),
                debug,
            });
            let _ = GLOBAL.set(inner.clone());
            let computer_inner = inner.clone();
            app.manage(AppState { inner });
            app.manage(voice::VoiceState::default());
            app.manage(offline::OfflineState::default());
            offline::watch_idle(app.handle().clone());
            native::install_push();
            computer::spawn(computer_inner);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Chalk")
        .run(|app_handle, event| {
            if matches!(event, RunEvent::Exit) {
                offline::stop(app_handle, &app_handle.state::<offline::OfflineState>());
            }
            #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
            if let RunEvent::Opened { urls } = event {
                if let Ok(inner) = {
                    let state: tauri::State<'_, AppState> = app_handle.state();
                    Ok::<_, ()>(state.inner.clone())
                } {
                    for url in urls {
                        let inner = inner.clone();
                        tauri::async_runtime::spawn(async move {
                            auth::handle_deep_link(inner, url.to_string()).await;
                        });
                    }
                }
            }
            #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
            let _ = (app_handle, event);
        });
}
