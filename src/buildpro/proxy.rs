//! The metered model proxy: the only way a desktop agent reaches a model.
//!
//! The agent holds a **task token** (`ctt.<task>.<secret>`), never a provider key. A request is
//! served only while the token's task is live, unexpired and its owner is still an active Chalk
//! Pro person; the concrete model, the output cap and the quota weight all come from the central
//! routing config, and the provider key is added here and goes nowhere else.
//!
//! What crosses the proxy, in each direction:
//!
//! * **Request**: a whitelist of OpenAI-compatible fields. `model` is replaced with the concrete
//!   model, `max_tokens` is clamped to the route's cap, `stream_options.include_usage` is forced on
//!   for streamed calls, everything else is dropped. Bodies over 4 MB and non-JSON are refused.
//! * **Response**: a success is passed through byte for byte (streams too), with only the content
//!   type kept. A failure is never passed through: provider status codes and bodies can name
//!   internal addresses, accounts or keys, so errors are mapped to a short generic message.
//! * **Metering**: tokens come from the provider's `usage` block when there is one, else an
//!   estimate of four characters per token, times the route's `tokenWeight`, recorded under
//!   `BuildProModelTokens`. A call that would start over quota is refused first.
//!
//! Nothing here logs a key, a header or any message content.

use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::{ALIAS, ProState, agent_api::bearer, pro_denied_for_agent, pro_state};
use crate::{
    AppState,
    usage::{Metric, estimate_tokens},
};

/// Largest request body accepted.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Model calls of one task that may run at the same time.
pub const MAX_INFLIGHT: usize = 4;
/// Longest a whole model call may take (slow thinking models).
const OVERALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Longest a streamed answer may be silent.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How often a running stream re-checks that its task is still allowed to run.
const RECHECK: Duration = Duration::from_secs(1);
/// Largest upstream answer buffered for a non-streamed call.
const MAX_REPLY: usize = 32 * 1024 * 1024;
const MAX_MESSAGES: usize = 4_000;

/// The fields of a chat-completions request that are forwarded. Everything else is dropped.
const ALLOWED: &[&str] = &[
    "messages",
    "tools",
    "tool_choice",
    "temperature",
    "top_p",
    "max_tokens",
    "max_completion_tokens",
    "stop",
    "stream",
    "stream_options",
    "response_format",
    "parallel_tool_calls",
    "reasoning_effort",
    "thinking",
    "frequency_penalty",
    "presence_penalty",
    "seed",
];

/// OpenAI-compatible error body that also carries Chalk's `code`.
fn proxy_error(status: StatusCode, code: &str, message: &str) -> Response {
    let kind = if status.is_server_error() { "server_error" } else { "invalid_request_error" };
    (
        status,
        Json(json!({
            "error": { "message": message, "type": kind, "code": code },
            "code": code,
            "message": message,
        })),
    )
        .into_response()
}

/// What a valid task token stands for.
struct Caller {
    task_id: String,
    user: String,
}

/// Task token → live task → owner still on Chalk Pro. A device token or a session never works here.
fn authorize(st: &Arc<AppState>, headers: &HeaderMap) -> Result<Caller, Response> {
    let Some(token) = bearer(headers) else {
        return Err(proxy_error(StatusCode::UNAUTHORIZED, "invalid_token", "Send the task's token as a Bearer token."));
    };
    let found = st.buildpro.read(|c, now| c.task_for_token(token, now).map(|t| (t.id.clone(), t.username.clone())));
    let Some((task_id, user)) = found else {
        return Err(proxy_error(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "This task's token is not valid. It stops working when the task ends.",
        ));
    };
    match pro_state(&st.entitlements, &user) {
        ProState::Active => Ok(Caller { task_id, user }),
        other => Err(pro_denied_for_agent(other)),
    }
}

/// Is `caller`'s task still allowed to run? Checked while a stream is open.
fn still_allowed(st: &Arc<AppState>, c: &Caller) -> bool {
    st.buildpro.read(|core, now| {
        core.task_of(&c.user, &c.task_id).is_some_and(|t| t.is_live() && t.token_expires_at > now && t.state != chalk_protocol::TaskState::Cancelling)
    }) && pro_state(&st.entitlements, &c.user) == ProState::Active
}

/// The whitelisted, rewritten body for the provider.
fn build_upstream_body(req: &Map<String, Value>, model: &str, cap: u32) -> Result<(Value, bool), &'static str> {
    let messages = req.get("messages").and_then(Value::as_array).ok_or("`messages` is required")?;
    if messages.is_empty() || messages.len() > MAX_MESSAGES {
        return Err("`messages` must hold between 1 and 4000 messages");
    }
    let mut out = Map::new();
    for key in ALLOWED {
        if let Some(v) = req.get(*key) {
            out.insert((*key).to_string(), v.clone());
        }
    }
    out.insert("model".into(), json!(model));
    // The cap applies whichever spelling the caller used; with neither, the cap is the limit.
    let mut capped = false;
    for key in ["max_tokens", "max_completion_tokens"] {
        if let Some(v) = out.get(key) {
            let asked = v.as_u64().unwrap_or(u64::from(cap));
            out.insert(key.into(), json!(asked.clamp(1, u64::from(cap))));
            capped = true;
        }
    }
    if !capped {
        out.insert("max_tokens".into(), json!(cap));
    }
    if let Some(e) = out.get("reasoning_effort") {
        if !e.as_str().is_some_and(|s| matches!(s, "none" | "minimal" | "low" | "medium" | "high" | "max")) {
            out.remove("reasoning_effort");
        }
    }
    if let Some(t) = out.get("thinking") {
        let ok = t.get("type").and_then(Value::as_str).is_some_and(|s| matches!(s, "enabled" | "disabled" | "adaptive"));
        if !ok {
            out.remove("thinking");
        }
    }
    let stream = out.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if stream {
        out.insert("stream".into(), json!(true));
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    } else {
        out.remove("stream");
        out.remove("stream_options");
    }
    Ok((Value::Object(out), stream))
}

/// Characters of the request that cost tokens (messages and tool definitions).
fn prompt_chars(req: &Map<String, Value>) -> usize {
    ["messages", "tools"].iter().filter_map(|k| req.get(*k)).map(|v| v.to_string().len()).sum()
}

fn weighted(tokens: u64, weight: f64) -> u64 {
    if (weight - 1.0).abs() < f64::EPSILON { tokens } else { (tokens as f64 * weight).ceil() as u64 }
}

/// Tokens a `usage` block accounts for, if it has one.
fn usage_tokens(usage: &Value) -> Option<u64> {
    let n = |k: &str| usage.get(k).and_then(Value::as_u64);
    match (n("prompt_tokens"), n("completion_tokens")) {
        (Some(p), Some(c)) => Some(p + c),
        _ => n("total_tokens"),
    }
}

/// Text the model produced in one chat-completion JSON (a whole reply or one stream chunk), for
/// the fallback estimate.
fn produced_chars(v: &Value) -> usize {
    let mut n = 0;
    let Some(choices) = v.get("choices").and_then(Value::as_array) else { return 0 };
    for c in choices {
        for holder in [c.get("delta"), c.get("message")].into_iter().flatten() {
            for key in ["content", "reasoning_content", "reasoning"] {
                n += holder.get(key).and_then(Value::as_str).map_or(0, |s| s.chars().count());
            }
            if let Some(calls) = holder.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    n += call.pointer("/function/arguments").and_then(Value::as_str).map_or(0, |s| s.chars().count());
                    n += call.pointer("/function/name").and_then(Value::as_str).map_or(0, |s| s.chars().count());
                }
            }
        }
    }
    n
}

/// What a provider failure becomes for the agent. Never the provider's own words.
fn map_upstream_failure(status: Option<StatusCode>) -> Response {
    match status {
        Some(StatusCode::TOO_MANY_REQUESTS) => {
            proxy_error(StatusCode::TOO_MANY_REQUESTS, "upstream_busy", "The model service is busy right now. Try again in a moment.")
        }
        Some(s) if s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN || s == StatusCode::PAYMENT_REQUIRED => {
            proxy_error(StatusCode::BAD_GATEWAY, "upstream_refused", "Chalk couldn't reach its model service. This isn't a problem with your computer; try again later.")
        }
        Some(s) if s.is_client_error() => {
            proxy_error(StatusCode::BAD_REQUEST, "upstream_rejected", "The model service could not accept this request. If it is very long, start a smaller task.")
        }
        Some(_) => proxy_error(StatusCode::BAD_GATEWAY, "upstream_error", "The model service had a problem. Try again in a moment."),
        None => proxy_error(StatusCode::BAD_GATEWAY, "upstream_unavailable", "Chalk couldn't reach its model service. Try again in a moment."),
    }
}

/// `POST /api/agent/llm/v1/chat/completions`
pub async fn chat_completions(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Result<Bytes, BytesRejection>) -> Response {
    let caller = match authorize(&st, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let body = match body {
        Ok(b) => b,
        Err(_) => return proxy_error(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "That request is larger than 4 MB."),
    };
    if body.len() > MAX_BODY {
        return proxy_error(StatusCode::PAYLOAD_TOO_LARGE, "body_too_large", "That request is larger than 4 MB.");
    }
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
    if !json_type {
        return proxy_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type", "Send the request as application/json.");
    }
    let Ok(Value::Object(req)) = serde_json::from_slice::<Value>(&body) else {
        return proxy_error(StatusCode::BAD_REQUEST, "bad_request", "The request body must be a JSON object.");
    };
    // The task model is the default; the agent's small permission safety reviewer asks for the
    // dedicated review alias, which routes to the low-budget safety model with thinking off.
    let requested_model = req.get("model").and_then(Value::as_str).unwrap_or(ALIAS);
    let review = matches!(requested_model, "chalk-safety" | "chalk-review");
    let alias = if review { "chalk-safety" } else { ALIAS };
    // The route decides the model, the output cap and the quota weight.
    let Some((_, client)) = st.model_for_alias(&caller.user, alias) else {
        return proxy_error(StatusCode::SERVICE_UNAVAILABLE, "model_unavailable", "Build Pro's model isn't available right now.");
    };
    if client.provider == crate::model::Provider::MistralRs {
        return proxy_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "provider_unsupported",
            "Build Pro can't use the model that runs inside this Chalk server. Ask the Chalk owner to route Build Pro to a hosted model.",
        );
    }
    let (mut upstream_body, stream) = match build_upstream_body(&req, &client.model, client.max_tokens) {
        Ok(x) => x,
        Err(why) => return proxy_error(StatusCode::BAD_REQUEST, "bad_request", why),
    };
    if review && let Some(obj) = upstream_body.as_object_mut() {
        if let Some(n) = obj.get("max_tokens").and_then(Value::as_u64) {
            obj.insert("max_tokens".into(), json!(n.min(512)));
        }
        obj.remove("reasoning_effort");
        obj.remove("thinking");
        if client.provider == crate::model::Provider::OpenCode {
            obj.insert("thinking".into(), json!({ "type": "disabled" }));
        }
    }
    let weight = client.meter.as_ref().map_or(1.0, |m| m.weight);
    let prompt_tokens = estimate_tokens(prompt_chars(&req));
    // Refuse a call that starts over quota (or outside the plan) before spending anything.
    if let Err(hit) = st.usage.check(&caller.user, Metric::BuildProModelTokens, weighted(prompt_tokens, weight)) {
        return crate::limit_response(&hit);
    }
    let Some(guard) = st.buildpro.enter_inflight(&caller.task_id, MAX_INFLIGHT) else {
        return proxy_error(StatusCode::TOO_MANY_REQUESTS, "too_many_requests", "Too many model calls are running for this task at once.");
    };
    let request = client
        .authorize_forward(client.http.post(client.chat_completions_url()))
        .timeout(OVERALL_TIMEOUT)
        .json(&upstream_body);
    let resp = match request.send().await {
        Ok(r) => r,
        Err(_) => return map_upstream_failure(None),
    };
    if !resp.status().is_success() {
        return map_upstream_failure(Some(resp.status()));
    }
    let is_sse = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    let meter = Metering { st: st.clone(), user: caller.user.clone(), weight, prompt_tokens };
    if stream && is_sse {
        stream_reply(st, caller, resp, meter, guard)
    } else {
        buffered_reply(resp, meter, guard).await
    }
}

/// What it takes to count a call once it is over.
struct Metering {
    st: Arc<AppState>,
    user: String,
    weight: f64,
    prompt_tokens: u64,
}

impl Metering {
    /// Records the call: the provider's usage block when it sent one, else the estimate.
    fn record(&self, usage: Option<u64>, produced_chars: usize) {
        let tokens = usage.unwrap_or_else(|| self.prompt_tokens + estimate_tokens(produced_chars));
        self.st.usage.record(&self.user, Metric::BuildProModelTokens, weighted(tokens, self.weight));
    }
}

/// A non-streamed answer: read it whole (bounded), meter it, pass it on.
async fn buffered_reply(mut resp: reqwest::Response, meter: Metering, _guard: super::InflightGuard) -> Response {
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        match tokio::time::timeout(IDLE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if bytes.len() + chunk.len() > MAX_REPLY {
                    return map_upstream_failure(Some(StatusCode::INTERNAL_SERVER_ERROR));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            _ => return map_upstream_failure(None),
        }
    }
    let parsed = serde_json::from_slice::<Value>(&bytes).ok();
    let usage = parsed.as_ref().and_then(|v| v.get("usage")).and_then(usage_tokens);
    let produced = parsed.as_ref().map_or(0, produced_chars);
    meter.record(usage, produced);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| map_upstream_failure(None))
}

/// A streamed answer: pass every chunk through as it arrives while reading the `usage` block and
/// counting what was produced. Meters once, when the stream ends for any reason.
fn stream_reply(st: Arc<AppState>, caller: Caller, mut resp: reqwest::Response, meter: Metering, guard: super::InflightGuard) -> Response {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::convert::Infallible>>(64);
    tokio::spawn(async move {
        let _guard = guard;
        let mut pending: Vec<u8> = Vec::new();
        let mut usage: Option<u64> = None;
        let mut produced = 0usize;
        let mut last_check = tokio::time::Instant::now();
        let mut last_chunk = tokio::time::Instant::now();
        loop {
            // Wake every `RECHECK` even when the provider says nothing, so a stalled stream is cut
            // within a second of the task losing its right to run (and only a silence of
            // `IDLE_TIMEOUT` ends it otherwise).
            let chunk = match tokio::time::timeout(RECHECK, resp.chunk()).await {
                Ok(Ok(Some(c))) => c,
                Ok(_) => break,
                Err(_) => {
                    if last_chunk.elapsed() >= IDLE_TIMEOUT || !still_allowed(&st, &caller) {
                        break;
                    }
                    continue;
                }
            };
            last_chunk = tokio::time::Instant::now();
            // Look at complete lines only; what is forwarded is exactly what arrived.
            pending.extend_from_slice(&chunk);
            while let Some(i) = pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = pending.drain(..=i).collect();
                let text = String::from_utf8_lossy(&line);
                if let Some(data) = text.trim().strip_prefix("data:") {
                    let data = data.trim();
                    if data != "[DONE]" {
                        if let Ok(v) = serde_json::from_str::<Value>(data) {
                            if let Some(u) = v.get("usage").and_then(usage_tokens) {
                                usage = Some(u);
                            }
                            produced += produced_chars(&v);
                        }
                    }
                }
            }
            if pending.len() > 1024 * 1024 {
                pending.clear();
            }
            if tx.send(Ok(chunk)).await.is_err() {
                break; // the agent hung up
            }
            if last_check.elapsed() >= RECHECK {
                last_check = tokio::time::Instant::now();
                if !still_allowed(&st, &caller) {
                    break; // cut off while streaming: stop at once, count what was produced
                }
            }
        }
        meter.record(usage, produced);
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap_or_else(|_| map_upstream_failure(None))
}

/// `GET /api/agent/llm/v1/models`: the one alias an agent may ask for.
pub async fn models(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    Json(json!({
        "object": "list",
        "data": [{ "id": ALIAS, "object": "model", "created": 0, "owned_by": "chalk" }],
    }))
    .into_response()
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    fn req(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn only_whitelisted_fields_are_forwarded_and_the_model_is_rewritten() {
        let r = req(json!({
            "model": "gpt-9000", "messages": [{"role":"user","content":"hi"}], "temperature": 0.2,
            "user": "someone", "logit_bias": {"1": 100}, "store": true, "metadata": {"a": 1}, "n": 8,
            "api_key": "sk-evil", "base_url": "http://169.254.169.254/"
        }));
        let (body, stream) = build_upstream_body(&r, "real-model", 4096).unwrap();
        assert!(!stream);
        let o = body.as_object().unwrap();
        assert_eq!(o["model"], "real-model");
        assert_eq!(o["temperature"], 0.2);
        for dropped in ["user", "logit_bias", "store", "metadata", "n", "api_key", "base_url", "stream_options"] {
            assert!(!o.contains_key(dropped), "{dropped} must not be forwarded");
        }
        assert_eq!(o["max_tokens"], 4096, "no cap asked for means the route's cap");
    }

    #[test]
    fn max_tokens_is_clamped_and_usage_is_forced_on_for_streams() {
        let r = req(json!({"messages":[{"role":"user","content":"x"}], "max_tokens": 999999, "stream": true, "stream_options": {"include_usage": false, "x": 1}}));
        let (body, stream) = build_upstream_body(&r, "m", 8000).unwrap();
        assert!(stream);
        assert_eq!(body["max_tokens"], 8000);
        assert_eq!(body["stream_options"], json!({"include_usage": true}));
        let r = req(json!({"messages":[{"role":"user","content":"x"}], "max_completion_tokens": 10}));
        let (body, _) = build_upstream_body(&r, "m", 8000).unwrap();
        assert_eq!(body["max_completion_tokens"], 10);
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn max_reasoning_fields_are_forwarded_and_validated() {
        let r = req(json!({
            "messages": [{"role": "user", "content": "x"}],
            "reasoning_effort": "max",
            "thinking": {"type": "enabled"}
        }));
        let (body, _) = build_upstream_body(&r, "m", 4096).unwrap();
        assert_eq!(body["reasoning_effort"], "max");
        assert_eq!(body["thinking"], json!({"type": "enabled"}));
        let bad = req(json!({
            "messages": [{"role": "user", "content": "x"}],
            "reasoning_effort": "extreme",
            "thinking": {"type": "always"}
        }));
        let (body, _) = build_upstream_body(&bad, "m", 4096).unwrap();
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn bad_requests_are_refused() {
        assert!(build_upstream_body(&req(json!({"messages": []})), "m", 100).is_err());
        assert!(build_upstream_body(&req(json!({"prompt": "x"})), "m", 100).is_err());
        assert!(build_upstream_body(&req(json!({"messages": "x"})), "m", 100).is_err());
    }

    #[test]
    fn usage_prefers_the_providers_numbers() {
        assert_eq!(usage_tokens(&json!({"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 99})), Some(15));
        assert_eq!(usage_tokens(&json!({"total_tokens": 7})), Some(7));
        assert_eq!(usage_tokens(&json!({})), None);
        assert_eq!(weighted(10, 2.0), 20);
        assert_eq!(weighted(10, 1.0), 10);
    }
}
