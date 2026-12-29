//! A tiny OpenAI-compatible model server for tests, with scripted assistant turns that include
//! **tool calls** (so a real coding engine performs a real `write`/`edit`/`shell` tool call), a
//! record of every request (headers, body), and switchable errors.
//!
//! * `POST /v1/chat/completions`, streaming (`stream: true`, SSE, with a usage chunk when
//!   `stream_options.include_usage` is set) and non-streaming.
//! * `GET /v1/models`.
//! * Requests that carry no tools (an engine's title/summary helpers) are answered with a fixed text
//!   and do **not** consume the script; tool-bearing requests pop one [`Turn`] each (an empty script
//!   answers `"Done."`).
#![allow(dead_code)]

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_stream::StreamExt;

/// One scripted assistant turn.
#[derive(Debug, Clone)]
pub enum Turn {
    /// Plain assistant text; ends the engine's loop.
    Text(String),
    /// One or more tool calls (`name`, JSON arguments).
    Tools(Vec<(String, Value)>),
    /// An HTTP error instead of a completion.
    Error { status: u16, body: String },
    /// Send some text, then stall for a long time (a model call that never finishes).
    Hang(String),
    /// The inner turn, cut off by the output limit: half the text, or half the last call's arguments.
    CutOff(Box<Turn>),
    /// Send some text, then the connection ends without the answer being complete.
    Dropped(String),
    /// Wait before answering with the inner turn.
    Slow(Duration, Box<Turn>),
}

impl Turn {
    pub fn text(t: &str) -> Turn {
        Turn::Text(t.into())
    }
    pub fn tool(name: &str, args: Value) -> Turn {
        Turn::Tools(vec![(name.into(), args)])
    }
    /// The native engine's `write` tool: `{path, content}`.
    pub fn write(path: &str, content: &str) -> Turn {
        Turn::tool("write", json!({ "path": path, "content": content }))
    }
    /// The native engine's `edit` tool: `{path, oldString, newString}`.
    pub fn edit(path: &str, old: &str, new: &str) -> Turn {
        Turn::tool("edit", json!({ "path": path, "oldString": old, "newString": new }))
    }
    pub fn read(path: &str) -> Turn {
        Turn::tool("read", json!({ "path": path }))
    }
    pub fn shell(command: &str) -> Turn {
        Turn::tool("shell", json!({ "command": command }))
    }
    pub fn error(status: u16, message: &str) -> Turn {
        Turn::Error { status, body: json!({ "error": { "message": message, "type": "mock_error" } }).to_string() }
    }
}

/// A request the server saw.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    /// Header names lower-cased.
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

impl Recorded {
    /// The bearer token, without the `Bearer ` prefix.
    pub fn bearer(&self) -> Option<String> {
        self.headers.get("authorization").map(|v| v.trim_start_matches("Bearer ").to_string())
    }
    pub fn model(&self) -> Option<String> {
        self.body.get("model").and_then(Value::as_str).map(str::to_string)
    }
    pub fn tool_names(&self) -> Vec<String> {
        self.body
            .get("tools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|t| t.pointer("/function/name").and_then(Value::as_str).map(str::to_string)).collect())
            .unwrap_or_default()
    }
    pub fn has_tools(&self) -> bool {
        !self.tool_names().is_empty()
    }
    /// Text of every `tool` message (what the engine reported back to the model).
    pub fn tool_results(&self) -> Vec<String> {
        self.body
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                    .map(|m| m.get("content").map(|c| c.as_str().map(str::to_string).unwrap_or_else(|| c.to_string())).unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default()
    }
    /// All message text (system and user) joined, for "did the model see X" assertions.
    pub fn prompt_text(&self) -> String {
        self.body
            .get("messages")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|m| m.get("content").map(|c| c.to_string()).unwrap_or_default()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct Inner {
    script: Mutex<VecDeque<Turn>>,
    requests: Mutex<Vec<Recorded>>,
    error: Mutex<Option<(u16, String)>>,
    review_reply: Mutex<Option<String>>,
    calls: AtomicU64,
    /// Larger request bodies are refused with 413, like a reverse proxy does.
    max_body: AtomicU64,
}

pub struct MockModel {
    pub addr: SocketAddr,
    /// `http://127.0.0.1:PORT/v1`: what `LlmEndpoint::base_url` should be.
    pub base_url: String,
    inner: Arc<Inner>,
    _stop: oneshot::Sender<()>,
}

impl MockModel {
    pub async fn start() -> MockModel {
        let inner = Arc::new(Inner::default());
        let app = Router::new()
            .route("/v1/chat/completions", post(completions))
            .route("/v1/models", get(models))
            .layer(axum::extract::DefaultBodyLimit::disable())
            .with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the mock model");
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
        });
        MockModel { addr, base_url: format!("http://{addr}/v1"), inner, _stop: stop }
    }

    /// Replace the script.
    pub fn script(&self, turns: Vec<Turn>) {
        *self.inner.script.lock().unwrap() = turns.into();
    }
    pub fn push(&self, turn: Turn) {
        self.inner.script.lock().unwrap().push_back(turn);
    }
    /// Answer every request (also tool-less ones) with this error until cleared.
    pub fn fail_all(&self, status: u16, message: &str) {
        *self.inner.error.lock().unwrap() = Some((status, json!({ "error": { "message": message, "type": "mock_error" } }).to_string()));
    }
    pub fn clear_failure(&self) {
        *self.inner.error.lock().unwrap() = None;
    }
    /// Answer the runner's permission safety reviewer requests with this JSON text.
    pub fn set_review_reply(&self, reply: &str) {
        *self.inner.review_reply.lock().unwrap() = Some(reply.to_string());
    }
    pub fn clear_review_reply(&self) {
        *self.inner.review_reply.lock().unwrap() = None;
    }
    /// Refuse request bodies over this many bytes with 413 (0: no limit).
    pub fn limit_body(&self, bytes: u64) {
        self.inner.max_body.store(bytes, Ordering::SeqCst);
    }
    pub fn requests(&self) -> Vec<Recorded> {
        self.inner.requests.lock().unwrap().clone()
    }
    /// Requests made by the runner's permission safety reviewer (no tools, reviewer prompt).
    pub fn review_requests(&self) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.path.ends_with("/chat/completions") && !r.has_tools() && r.prompt_text().contains("permission reviewer"))
            .collect()
    }
    /// Completion requests that carried tools (the engine's real turns).
    pub fn turn_requests(&self) -> Vec<Recorded> {
        self.requests().into_iter().filter(|r| r.path.ends_with("/chat/completions") && r.has_tools()).collect()
    }
    /// Every distinct `Authorization` bearer the server received.
    pub fn bearers(&self) -> BTreeSet<String> {
        self.requests().iter().filter_map(Recorded::bearer).collect()
    }
    pub fn models_seen(&self) -> BTreeSet<String> {
        self.requests().iter().filter_map(Recorded::model).collect()
    }
    /// Text of every tool result the engine reported to the model, in order.
    pub fn tool_results(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.turn_requests() {
            for t in r.tool_results() {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }
    pub async fn wait_for_turn_requests(&self, n: usize, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.turn_requests().len() >= n {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.turn_requests().len() >= n
    }
}

async fn models() -> impl IntoResponse {
    axum::Json(json!({ "object": "list", "data": [{ "id": "mock", "object": "model" }] }))
}

fn chunk(model: &str, delta: Value, finish: Option<&str>) -> Value {
    json!({
        "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model,
        "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
    })
}

async fn completions(State(inner): State<Arc<Inner>>, headers: HeaderMap, body: Bytes) -> Response {
    let limit = inner.max_body.load(Ordering::SeqCst);
    if limit > 0 && body.len() as u64 > limit {
        return (StatusCode::PAYLOAD_TOO_LARGE, "<html><head><title>413 Request Entity Too Large</title></head></html>").into_response();
    }
    let body_json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut hdrs = BTreeMap::new();
    for (k, v) in headers.iter() {
        hdrs.insert(k.as_str().to_lowercase(), v.to_str().unwrap_or("").to_string());
    }
    let rec = Recorded { path: "/v1/chat/completions".into(), headers: hdrs, body: body_json.clone() };
    let has_tools = rec.has_tools();
    inner.requests.lock().unwrap().push(rec);

    if let Some((status, text)) = inner.error.lock().unwrap().clone() {
        return error_response(status, &text);
    }
    let is_review = !has_tools
        && body_json
            .get("messages")
            .map(|m| m.to_string().contains("permission reviewer"))
            .unwrap_or(false);
    let turn = if has_tools {
        inner.script.lock().unwrap().pop_front().unwrap_or_else(|| Turn::text("Done."))
    } else if is_review {
        let reply = inner.review_reply.lock().unwrap().clone();
        Turn::text(reply.as_deref().unwrap_or("Chalk task"))
    } else {
        Turn::text("Chalk task")
    };
    let model = body_json.get("model").and_then(Value::as_str).unwrap_or("mock").to_string();
    let stream = body_json.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let include_usage = body_json.pointer("/stream_options/include_usage").and_then(Value::as_bool).unwrap_or(false);
    respond(&inner, turn, &model, stream, include_usage).await
}

fn error_response(status: u16, text: &str) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), [(header::CONTENT_TYPE, "application/json")], text.to_string())
        .into_response()
}

async fn respond(inner: &Arc<Inner>, turn: Turn, model: &str, stream: bool, include_usage: bool) -> Response {
    let mut turn = turn;
    let (mut hang, mut cut_off, mut dropped) = (false, false, false);
    while let Turn::Slow(d, inner_turn) = turn {
        tokio::time::sleep(d).await;
        turn = *inner_turn;
    }
    if let Turn::CutOff(inner_turn) = turn {
        cut_off = true;
        turn = *inner_turn;
    }
    let (mut delta, mut finish): (Value, &str) = match &turn {
        Turn::Error { status, body } => return error_response(*status, body),
        Turn::Text(t) => (json!({ "content": t }), "stop"),
        Turn::Hang(t) => {
            hang = true;
            (json!({ "content": t }), "stop")
        }
        Turn::Tools(calls) => {
            let tcs: Vec<Value> = calls
                .iter()
                .enumerate()
                .map(|(i, (name, args))| {
                    let n = inner.calls.fetch_add(1, Ordering::SeqCst) + 1;
                    json!({ "index": i, "id": format!("call_mock_{n}"), "type": "function",
                            "function": { "name": name, "arguments": args.to_string() } })
                })
                .collect();
            (json!({ "tool_calls": tcs }), "tool_calls")
        }
        Turn::Dropped(t) => {
            dropped = true;
            (json!({ "content": t }), "stop")
        }
        Turn::Slow(..) | Turn::CutOff(..) => unreachable!(),
    };
    if cut_off {
        finish = "length";
        let half = |v: &Value| Value::String(v.as_str().map(|s| s.chars().take(s.chars().count() / 2).collect()).unwrap_or_default());
        if let Some(call) = delta.get_mut("tool_calls").and_then(Value::as_array_mut).and_then(|a| a.last_mut()) {
            call["function"]["arguments"] = half(&call["function"]["arguments"]);
        } else {
            delta["content"] = half(&delta["content"]);
        }
    }
    let usage = json!({ "prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18 });

    if !stream {
        let message = if let Some(tcs) = delta.get("tool_calls") {
            let calls: Vec<Value> = tcs
                .as_array()
                .unwrap()
                .iter()
                .map(|c| json!({ "id": c["id"], "type": "function", "function": c["function"] }))
                .collect();
            json!({ "role": "assistant", "content": Value::Null, "tool_calls": calls })
        } else {
            json!({ "role": "assistant", "content": delta["content"] })
        };
        let out = json!({
            "id": "chatcmpl-mock", "object": "chat.completion", "created": 1, "model": model,
            "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
            "usage": usage,
        });
        return axum::Json(out).into_response();
    }

    let mut events: Vec<Result<Event, Infallible>> = vec![Ok(Event::default().data(chunk(model, json!({ "role": "assistant" }), None).to_string()))];
    events.push(Ok(Event::default().data(chunk(model, delta, None).to_string())));
    if hang {
        // Never finish: the engine is stuck in a model call.
        let head = tokio_stream::iter(events);
        let tail = tokio_stream::pending::<Result<Event, Infallible>>();
        return Sse::new(head.chain(tail)).into_response();
    }
    if dropped {
        return Sse::new(tokio_stream::iter(events)).into_response();
    }
    events.push(Ok(Event::default().data(chunk(model, json!({}), Some(finish)).to_string())));
    if include_usage {
        events.push(Ok(Event::default().data(
            json!({ "id": "chatcmpl-mock", "object": "chat.completion.chunk", "created": 1, "model": model, "choices": [], "usage": usage })
                .to_string(),
        )));
    }
    events.push(Ok(Event::default().data("[DONE]")));
    Sse::new(tokio_stream::iter(events)).into_response()
}
