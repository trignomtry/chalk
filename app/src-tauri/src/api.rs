use std::collections::HashMap;
use std::sync::atomic::Ordering;

use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;

use crate::AppState;

const ENGINE: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiRequest {
    #[serde(default = "default_method")]
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub body_text: Option<String>,
    pub body_b64: Option<String>,
}

fn default_method() -> String {
    "GET".to_string()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiResponse {
    pub status: u16,
    pub content_type: String,
    pub body_text: Option<String>,
    pub body_b64: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStarted {
    pub id: u64,
    pub status: u16,
    pub content_type: String,
    pub body_text: Option<String>,
}

pub fn validate_path(path: &str) -> Result<(), String> {
    if !path.starts_with("/api/")
        || path.contains("//")
        || path.contains('\n')
        || path.contains('\r')
        || path.chars().any(|c| c.is_control())
    {
        return Err("Unsupported request path.".into());
    }
    Ok(())
}

pub fn net_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "Chalk is taking longer than usual. Try again in a moment.".into()
    } else if error.is_connect() {
        "Can't reach Chalk right now. Check your connection and try again.".into()
    } else if error.is_request() {
        "Chalk didn't answer. Try again in a moment.".into()
    } else {
        "Can't reach Chalk right now. Check your connection and try again.".into()
    }
}

fn apply_headers(
    mut rb: reqwest::RequestBuilder,
    headers: &HashMap<String, String>,
    state: &crate::AppState,
) -> reqwest::RequestBuilder {
    for (key, value) in headers {
        let lower = key.to_ascii_lowercase();
        let allowed = matches!(
            lower.as_str(),
            "content-type" | "x-file-name" | "x-chalk-tz-offset" | "accept"
        );
        if !allowed {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(key.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            rb = rb.header(name, val);
        }
    }
    if let Some(session) = state.inner.session() {
        rb = rb.bearer_auth(session);
    }
    rb
}

fn clear_stale_session(state: &crate::AppState) {
    if state.inner.session().is_some() {
        crate::auth::delete_session(&state.inner.session_path);
        if let Ok(mut slot) = state.inner.session.lock() {
            *slot = None;
        }
    }
}

fn is_text_content(content_type: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("javascript")
        || ct.contains("xml")
        || ct.contains("ndjson")
}

#[tauri::command]
pub async fn api_request(
    state: tauri::State<'_, AppState>,
    req: ApiRequest,
) -> Result<ApiResponse, String> {
    validate_path(&req.path)?;
    let inner = state.inner.clone();
    let url = format!("{}{}", inner.server, req.path);
    let method = reqwest::Method::from_bytes(req.method.to_ascii_uppercase().as_bytes())
        .map_err(|_| "Unsupported request method.".to_string())?;
    let mut rb = inner.http.request(method, &url);
    rb = apply_headers(rb, &req.headers, &state);
    if let Some(text) = req.body_text {
        rb = rb.body(text);
    } else if let Some(b64) = req.body_b64 {
        let bytes = ENGINE.decode(b64).map_err(|_| "That upload was interrupted.".to_string())?;
        rb = rb.body(bytes);
    }
    let resp = rb.send().await.map_err(net_error)?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    if status == 401 && inner.session().is_some() {
        clear_stale_session(&state);
    }
    let bytes = resp.bytes().await.map_err(net_error)?;
    if is_text_content(&content_type) {
        Ok(ApiResponse {
            status,
            content_type,
            body_text: Some(String::from_utf8_lossy(&bytes).into_owned()),
            body_b64: None,
        })
    } else {
        Ok(ApiResponse {
            status,
            content_type,
            body_text: None,
            body_b64: Some(ENGINE.encode(&bytes)),
        })
    }
}

#[tauri::command]
pub async fn stream_open(
    state: tauri::State<'_, AppState>,
    path: String,
    headers: HashMap<String, String>,
    on_line: Channel<String>,
) -> Result<StreamStarted, String> {
    validate_path(&path)?;
    let inner = state.inner.clone();
    let url = format!("{}{}", inner.server, path);
    let mut rb = inner.http.get(&url);
    rb = apply_headers(rb, &headers, &state);
    let resp = rb.send().await.map_err(net_error)?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/x-ndjson")
        .to_string();
    if !(200..300).contains(&status) {
        if status == 401 {
            clear_stale_session(&state);
        }
        let bytes = resp.bytes().await.unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).chars().take(8192).collect::<String>();
        return Ok(StreamStarted {
            id: 0,
            status,
            content_type,
            body_text: Some(text),
        });
    }
    let id = inner.next_stream.fetch_add(1, Ordering::Relaxed);
    let inner_for_task = inner.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        'outer: loop {
            match stream.next().await {
                Some(Ok(chunk)) => {
                    buf.extend_from_slice(&chunk);
                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let mut line: Vec<u8> = buf.drain(..=pos).collect();
                        line.pop();
                        if line.last() == Some(&b'\r') {
                            line.pop();
                        }
                        let text = String::from_utf8_lossy(&line).into_owned();
                        if on_line.send(text).is_err() {
                            break 'outer;
                        }
                    }
                }
                Some(Err(error)) => {
                    let _ = on_line.send(format!("\0error:{}", net_error(error)));
                    let _ = on_line.send("\0end".to_string());
                    break;
                }
                None => {
                    if !buf.is_empty() {
                        let text = String::from_utf8_lossy(&buf).into_owned();
                        let _ = on_line.send(text);
                    }
                    let _ = on_line.send("\0end".to_string());
                    break;
                }
            }
        }
        if let Ok(mut streams) = inner_for_task.streams.lock() {
            streams.remove(&id);
        }
    });
    if let Ok(mut streams) = inner.streams.lock() {
        streams.insert(id, handle);
    }
    Ok(StreamStarted {
        id,
        status,
        content_type,
        body_text: None,
    })
}

#[tauri::command]
pub fn stream_close(state: tauri::State<'_, AppState>, id: u64) {
    if id == 0 {
        return;
    }
    if let Ok(mut streams) = state.inner.streams.lock() {
        if let Some(handle) = streams.remove(&id) {
            handle.abort();
        }
    }
}
