//! Optional HTTP endpoints for inspecting and driving a person's isolated browser.
//! The app UI no longer has a browser panel; these stay for headless debugging and
//! integrations. Browser sub-agents use `src/browser.rs` directly.
//!
//! The Rust server is the only trusted caller of the Playwright bridge. These handlers always
//! derive the profile and the task list from the signed-in user, so one person can never open or
//! address another person's browser.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{AppState, auth, browser};

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn unauthorized() -> Response {
    error(StatusCode::UNAUTHORIZED, "Please log in.")
}

fn current(st: &Arc<AppState>, headers: &HeaderMap) -> Result<String, Response> {
    auth::current_user(st, headers)
        .map(|(_, user)| user.username)
        .filter(|username| browser::valid_username(username))
        .ok_or_else(unauthorized)
}

#[derive(Deserialize)]
pub struct StateQuery {
    #[serde(default)]
    page: Option<u8>,
}

/// GET /api/browser/state?page=1 — session, tasks, recent history and optionally a fresh page.
pub async fn state(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<StateQuery>,
) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut tasks = st.browsers.tasks_view(&username);
    tasks.retain(|task| matches!(task["status"].as_str(), Some("running" | "cancelling")));
    let history = st
        .learners
        .read(&username, |d| browser::history(d, 12))
        .unwrap_or_default();
    let active = tasks.first().cloned();
    match st.browsers.session_state(&username).await {
        Ok(session) => {
            let want_page = query.page.unwrap_or(1) != 0;
            let (page, page_error) = if want_page && session["running"].as_bool().unwrap_or(false) {
                match st.browsers.snapshot(&username).await {
                    Ok(page) => (page, None),
                    Err(e) => (Value::Null, Some(e)),
                }
            } else {
                (Value::Null, None)
            };
            Json(json!({
                "session": session,
                "tasks": tasks,
                "history": history,
                "activeTask": active,
                "page": page,
                "pageError": page_error,
            }))
            .into_response()
        }
        Err(e) => Json(json!({
            "session": { "running": false, "takeover": false, "error": e },
            "tasks": tasks,
            "history": history,
            "activeTask": active,
            "page": Value::Null,
            "pageError": Value::Null,
        }))
        .into_response(),
    }
}

/// POST /api/browser/start — open this user's isolated browser and return the first page.
pub async fn start(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match st.browsers.start_session(&username).await {
        Ok(session) => {
            let page = match st.browsers.snapshot(&username).await {
                Ok(page) => page,
                Err(e) => return error(StatusCode::BAD_GATEWAY, e),
            };
            Json(json!({ "session": session, "page": page })).into_response()
        }
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

#[derive(Deserialize)]
pub struct BrowserAction {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, rename = "ref")]
    element: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    direction: String,
    #[serde(default)]
    ms: Option<i64>,
}

impl BrowserAction {
    fn to_action(&self) -> Result<Value, String> {
        let kind = self.kind.trim().to_ascii_lowercase();
        let action = match kind.as_str() {
            "goto" => {
                let mut url = self.url.trim().to_string();
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    if url.contains("://") {
                        return Err("Only http and https addresses can be opened.".into());
                    }
                    url = format!("https://{url}");
                }
                json!({ "type": "goto", "url": url })
            }
            "click" => {
                if !browser_ref(&self.element) {
                    return Err("A valid element ref is required.".into());
                }
                json!({ "type": "click", "ref": self.element.trim() })
            }
            "fill" | "type" => {
                if !browser_ref(&self.element) {
                    return Err("A valid element ref is required.".into());
                }
                if self.text.chars().count() > 4000 {
                    return Err("That text is too long.".into());
                }
                json!({ "type": "fill", "ref": self.element.trim(), "text": self.text })
            }
            "press" => {
                let key = self.key.trim();
                if !matches!(
                    key,
                    "Enter"
                        | "Tab"
                        | "Escape"
                        | "PageDown"
                        | "PageUp"
                        | "Home"
                        | "End"
                        | "ArrowDown"
                        | "ArrowUp"
                ) {
                    return Err("That key is not allowed.".into());
                }
                json!({ "type": "press", "key": key })
            }
            "back" => json!({ "type": "back" }),
            "forward" => json!({ "type": "forward" }),
            "reload" => json!({ "type": "reload" }),
            "scroll" => {
                let direction = match self.direction.trim() {
                    "up" | "down" | "top" | "bottom" => self.direction.trim(),
                    _ => "down",
                };
                json!({ "type": "scroll", "direction": direction })
            }
            "wait" => json!({ "type": "wait", "ms": self.ms.unwrap_or(1000).clamp(100, 5000) }),
            _ => return Err("Unknown browser action.".into()),
        };
        Ok(action)
    }
}

fn browser_ref(value: &str) -> bool {
    let value = value.trim();
    let rest = value.strip_prefix('e').unwrap_or("");
    !rest.is_empty() && rest.len() <= 4 && rest.chars().all(|c| c.is_ascii_digit())
}

/// POST /api/browser/action — a person driving their own browser. Any user action turns on
/// takeover and cancels an in-flight agent, so the two never fight over the page.
pub async fn action(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<BrowserAction>,
) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let action = match body.to_action() {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    st.browsers.cancel_user_tasks(&username).await;
    let _ = st.browsers.takeover(&username, true).await;
    match st.browsers.action(&username, action, "user").await {
        Ok(page) => Json(json!({ "page": page })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

#[derive(Deserialize)]
pub struct Takeover {
    #[serde(default)]
    active: bool,
}

/// POST /api/browser/takeover — pause agent actions or hand the browser back.
pub async fn takeover(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Takeover>,
) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if body.active {
        st.browsers.cancel_user_tasks(&username).await;
    }
    match st.browsers.takeover(&username, body.active).await {
        Ok(session) => Json(json!({ "session": session })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

/// POST /api/browser/close — close this user's browser and release its process.
pub async fn close(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    st.browsers.cancel_user_tasks(&username).await;
    match st.browsers.close_session(&username).await {
        Ok(session) => Json(json!({ "session": session })).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}

/// POST /api/browser/tasks/{id}/stop — stop a browser sub-agent.
pub async fn stop_task(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let username = match current(&st, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match st.browsers.stop_task(&username, &id).await {
        Ok(task) => Json(json!({ "task": task })).into_response(),
        Err(e) => error(StatusCode::NOT_FOUND, e),
    }
}
