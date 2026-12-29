//! Streaming OpenAI-compatible chat-completions client.
//!
//! One streaming request per model step over a shared keep-alive client. The client's job is to
//! return a **complete** answer or say exactly why there is none:
//!
//! * text is passed on while it streams;
//! * a stream that ends without the service saying it was finished is an interrupted answer, not a
//!   short one, and is asked for again;
//! * an answer that ran into the output limit is reported as [`Finish::Length`], so the caller can
//!   continue it instead of taking half an answer for the whole;
//! * a request that is too big is reported as [`ModelError::TooLong`], so the caller can compact.

use super::message::{Message, ToolCall};
use super::util::{first_line, truncate_chars};
use super::{EngineEvent, Inner};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    /// The model was done (with or without tool calls).
    Complete,
    /// The answer was cut off by the output limit.
    Length,
}

#[derive(Debug, Clone)]
pub(crate) struct Completion {
    pub content: Option<String>,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish: Finish,
    /// Prompt tokens as counted by the service, when it said.
    pub prompt_tokens: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) enum ModelError {
    /// The conversation does not fit: compact it and try again.
    TooLong(String),
    /// The service refused the request without a usable reason. Often an oversized or odd history.
    Rejected(String),
    Fatal(String),
}

impl ModelError {
    pub(crate) fn message(&self) -> &str {
        match self {
            ModelError::TooLong(m) | ModelError::Rejected(m) | ModelError::Fatal(m) => m,
        }
    }
}

/// How much the model should think. `max` matches Chalk's chat model and OpenCode; a lower level is
/// used after an answer whose whole output allowance went into thinking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effort {
    Max,
    High,
    Low,
}

impl Effort {
    fn name(self) -> &'static str {
        match self {
            Effort::Max => "max",
            Effort::High => "high",
            Effort::Low => "low",
        }
    }
    pub(crate) fn lower(self) -> Effort {
        match self {
            Effort::Max => Effort::High,
            _ => Effort::Low,
        }
    }
}

pub(crate) struct Request<'a> {
    pub messages: &'a [Message],
    /// Tool definitions; `None` for plain writing (summaries).
    pub tools: Option<&'a Value>,
    /// Pass the text on to the person while it streams.
    pub stream_text: bool,
    pub effort: Effort,
}

enum CallError {
    Fatal(String),
    TooLong(String),
    BadRequest(String),
    Retryable(String, Option<Duration>),
    /// Nothing arrived for the whole stall time.
    Stalled,
}

fn body(inner: &Inner, req: &Request<'_>, with_reasoning: bool) -> Value {
    let output_cap = (inner.context_window / 4).clamp(1_024, 32_000);
    let messages: Vec<Value> = req.messages.iter().map(Message::to_openai).collect();
    let mut out = json!({
        "model": inner.llm.model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": output_cap,
    });
    if let Some(tools) = req.tools {
        out["tools"] = tools.clone();
        out["tool_choice"] = json!("auto");
    }
    if with_reasoning {
        out["reasoning_effort"] = json!(req.effort.name());
        // DeepSeek's own switch. A server that knows neither field answers 400 and gets one plain
        // request instead.
        out["thinking"] = json!({ "type": "enabled" });
    }
    out
}

/// Ask the model once, retrying whatever a retry can fix.
pub(crate) async fn complete(inner: &Arc<Inner>, req: Request<'_>) -> Result<Completion, ModelError> {
    // The proxy allows four calls per task at once; one is left for the safety reviewer.
    let _slot = inner.model_slots.acquire().await.map_err(|_| ModelError::Fatal("The task is stopping.".into()))?;
    let mut with_reasoning = !inner.plain_requests.load(std::sync::atomic::Ordering::Relaxed);
    let mut attempt: u32 = 0;
    let mut stalls: u32 = 0;
    loop {
        let request = body(inner, &req, with_reasoning);
        let bytes = serde_json::to_vec(&request).map_err(|e| ModelError::Fatal(format!("The request could not be prepared: {e}")))?;
        drop(request);
        let size = bytes.len();
        if size > inner.opts.max_request_bytes {
            return Err(ModelError::TooLong("The conversation is larger than the model service accepts.".into()));
        }
        let (reason, retry_after) = match call_once(inner, bytes, req.stream_text).await {
            Ok((completion, usage)) => {
                let written = completion.content.as_deref().map(str::len).unwrap_or(0)
                    + completion.reasoning.as_deref().map(str::len).unwrap_or(0)
                    + completion.tool_calls.iter().map(|t| t.name.len() + t.arguments.len()).sum::<usize>();
                let (input, output) = usage.unwrap_or((size as u64 / 4, (written as u64 / 4).max(1)));
                let (input_tokens, output_tokens) = inner.add_usage(input, output);
                inner.emit(EngineEvent::Usage { input_tokens, output_tokens }).await;
                return Ok(completion);
            }
            Err(CallError::BadRequest(message)) if with_reasoning => {
                inner.log(&format!("request refused with reasoning settings; trying without them: {message}"));
                match call_plain(inner, &req).await {
                    Some(true) => {
                        inner.plain_requests.store(true, std::sync::atomic::Ordering::Relaxed);
                        with_reasoning = false;
                        continue;
                    }
                    _ => return Err(ModelError::Rejected(message)),
                }
            }
            Err(CallError::BadRequest(message)) => return Err(ModelError::Rejected(message)),
            Err(CallError::TooLong(message)) => return Err(ModelError::TooLong(message)),
            Err(CallError::Fatal(message)) => return Err(ModelError::Fatal(message)),
            Err(CallError::Stalled) => {
                stalls += 1;
                let minutes = (inner.opts.stall_timeout.as_secs() / 60).max(1);
                let message = format!("The model made no progress for {minutes} minute(s).");
                if stalls > inner.opts.max_stall_retries {
                    return Err(ModelError::Fatal(message));
                }
                (message, None)
            }
            Err(CallError::Retryable(message, after)) => (message, after),
        };
        attempt += 1;
        if attempt > inner.opts.max_model_retries {
            return Err(ModelError::Fatal(reason));
        }
        let wait = retry_delay(attempt, retry_after);
        inner.log(&format!("model call retry {attempt} after {}ms: {}", wait.as_millis(), truncate_chars(&reason, 300)));
        let running = inner
            .emit(EngineEvent::Retry { attempt, max_attempts: inner.opts.max_model_retries, reason, wait_secs: wait.as_secs() })
            .await;
        if !running {
            return Err(ModelError::Fatal("The task is no longer running.".into()));
        }
        tokio::time::sleep(wait).await;
    }
}

/// A 400 can mean "I don't know those reasoning fields" or "this conversation is not acceptable".
/// A one-word request without the fields tells them apart, so a refused conversation is reported as
/// such instead of permanently switching thinking off.
async fn call_plain(inner: &Arc<Inner>, req: &Request<'_>) -> Option<bool> {
    let probe_messages = [Message::User { content: "Reply with OK.".into() }];
    let probe = Request { messages: &probe_messages, tools: req.tools, stream_text: false, effort: req.effort };
    let send = |with_reasoning: bool| {
        let request = body(inner, &probe, with_reasoning);
        let bytes = serde_json::to_vec(&request).unwrap_or_default();
        async move { call_once(inner, bytes, false).await }
    };
    match send(true).await {
        // The fields are fine: the conversation itself was refused.
        Ok(_) => Some(false),
        Err(CallError::BadRequest(_)) => Some(send(false).await.is_ok()),
        Err(_) => None,
    }
}

/// Exponential backoff with a little jitter, capped at 15 seconds. `Retry-After` is honoured up to a
/// minute.
fn retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    let base = 250u64.saturating_mul(1u64 << attempt.saturating_sub(1).min(6)).min(15_000);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
    let wait = Duration::from_millis(base + base / 4 * (nanos % 1_000_000) / 1_000_000);
    match retry_after {
        Some(after) => wait.max(after.min(Duration::from_secs(60))),
        None => wait,
    }
}

type Usage = (u64, u64);

async fn call_once(inner: &Arc<Inner>, bytes: Vec<u8>, stream_text: bool) -> Result<(Completion, Option<Usage>), CallError> {
    let url = format!("{}/chat/completions", inner.llm.base_url.trim_end_matches('/'));
    let send = inner
        .client
        .post(&url)
        .bearer_auth(inner.llm.api_key.trim())
        .header("accept", "text/event-stream")
        .header("content-type", "application/json")
        .body(bytes)
        .send();
    let resp = match tokio::time::timeout(inner.opts.stall_timeout, send).await {
        Err(_) => return Err(CallError::Stalled),
        Ok(Err(e)) => {
            inner.log(&format!("model service unreachable: {}", e.without_url()));
            return Err(CallError::Retryable("The model service could not be reached. Check the computer's connection.".into(), None));
        }
        Ok(Ok(r)) => r,
    };
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let text = tokio::time::timeout(Duration::from_secs(30), read_bounded(resp, 64 * 1024)).await.ok().and_then(Result::ok).unwrap_or_default();
        inner.log(&format!("model service answered HTTP {status}: {}", truncate_chars(&text, 600)));
        return Err(map_status_error(status.as_u16(), &text, retry_after));
    }
    let is_stream =
        resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.to_ascii_lowercase().contains("text/event-stream"));
    let mut answer = Answer::default();
    if !is_stream {
        // A server that answered with one JSON document instead of a stream.
        let text = match tokio::time::timeout(inner.opts.stall_timeout, read_bounded(resp, 16 * 1024 * 1024)).await {
            Err(_) => return Err(CallError::Stalled),
            Ok(Err(e)) => return Err(CallError::Retryable(format!("The model service's answer could not be read: {e}"), None)),
            Ok(Ok(t)) => t,
        };
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| CallError::Retryable(format!("The model service sent an unreadable answer ({e})."), None))?;
        if let Some(e) = stream_error(&value) {
            return Err(e);
        }
        answer.apply(&value);
        if stream_text && !answer.content.is_empty() {
            inner.emit(EngineEvent::Text { text: answer.content.clone() }).await;
        }
        return answer.finish();
    }

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut shown = 0usize;
    let mut ended = false;
    let mut broken: Option<String> = None;
    while !ended && !answer.done {
        match tokio::time::timeout(inner.opts.stall_timeout, stream.next()).await {
            Err(_) => return Err(CallError::Stalled),
            Ok(None) => {
                ended = true;
                buf.extend_from_slice(b"\n\n");
            }
            Ok(Some(Err(e))) => {
                broken = Some(truncate_chars(&e.without_url().to_string(), 160));
                break;
            }
            Ok(Some(Ok(chunk))) => buf.extend_from_slice(&chunk),
        }
        while let Some(line) = take_line(&mut buf) {
            let Some(payload) = line.strip_prefix("data:").map(str::trim) else { continue };
            if payload == "[DONE]" {
                answer.done = true;
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(payload) else { continue };
            if let Some(e) = stream_error(&value) {
                return Err(e);
            }
            answer.apply(&value);
        }
        if stream_text && answer.content.len() > shown {
            let text = answer.content[shown..].to_string();
            shown = answer.content.len();
            if !inner.emit(EngineEvent::Text { text }).await {
                return Err(CallError::Fatal("The task is no longer running.".into()));
            }
        }
    }
    let result = match broken {
        // Everything had arrived; only the closing of the connection failed.
        Some(_) if answer.finish_reason.is_some() => answer.finish(),
        Some(e) => Err(CallError::Retryable(format!("The connection to the model service was interrupted ({e})."), None)),
        None => answer.finish(),
    };
    if result.is_err() && shown > 0 {
        // What was shown will be written again; keep the two apart.
        inner.emit(EngineEvent::Text { text: "\n\n".into() }).await;
    }
    result
}

/// One line of the stream, without its line ending.
fn take_line(buf: &mut Vec<u8>) -> Option<String> {
    let end = buf.iter().position(|b| *b == b'\n')?;
    let line: Vec<u8> = buf.drain(..=end).collect();
    Some(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string())
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

/// An answer as it accumulates, from stream chunks or from one whole document.
#[derive(Default)]
struct Answer {
    content: String,
    reasoning: String,
    calls: BTreeMap<i64, PartialCall>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
    done: bool,
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect(),
        _ => String::new(),
    }
}

impl Answer {
    fn apply(&mut self, value: &Value) {
        if let Some(u) = usage_from(value) {
            self.usage = Some(u);
        }
        // Only the first choice was asked for.
        let Some(choice) = value.pointer("/choices/0") else { return };
        if let Some(part) = choice.get("delta").or_else(|| choice.get("message")) {
            self.reasoning.push_str(&text_of(part.get("reasoning_content").filter(|v| !v.is_null()).or_else(|| part.get("reasoning"))));
            self.content.push_str(&text_of(part.get("content")));
            for (pos, call) in part.get("tool_calls").and_then(Value::as_array).into_iter().flatten().enumerate() {
                self.apply_call(pos, call);
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            self.finish_reason = Some(reason.to_string());
        }
    }

    fn apply_call(&mut self, pos: usize, call: &Value) {
        let index = call.get("index").and_then(Value::as_i64).unwrap_or(pos as i64);
        let entry = self.calls.entry(index).or_default();
        if let Some(id) = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            entry.id = id.to_string();
        }
        if let Some(name) = call.pointer("/function/name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            // Some services repeat the whole name in every chunk, some send it in pieces.
            if entry.name.is_empty() || name.starts_with(&entry.name) {
                entry.name = name.to_string();
            } else if entry.name != name {
                entry.name.push_str(name);
            }
        }
        match call.pointer("/function/arguments") {
            Some(Value::String(a)) => entry.arguments.push_str(a),
            Some(Value::Null) | None => {}
            Some(other) => entry.arguments.push_str(&other.to_string()),
        }
    }

    fn finish(self) -> Result<(Completion, Option<Usage>), CallError> {
        let finish = match self.finish_reason.as_deref() {
            Some("length" | "max_tokens") => Finish::Length,
            Some("content_filter") => {
                return Err(CallError::Fatal("The model service declined to answer this request (content filter).".into()));
            }
            Some(_) => Finish::Complete,
            None if self.done && !(self.content.is_empty() && self.calls.is_empty()) => Finish::Complete,
            None if self.content.is_empty() && self.calls.is_empty() && self.reasoning.is_empty() => {
                return Err(CallError::Retryable("The model service returned an empty answer.".into(), None));
            }
            None => {
                return Err(CallError::Retryable("The connection to the model service was interrupted (the answer was cut off).".into(), None));
            }
        };
        let some = |s: String| (!s.trim().is_empty()).then_some(s);
        let tool_calls = self
            .calls
            .into_values()
            .filter(|c| !c.name.is_empty() || !c.arguments.trim().is_empty())
            .map(|c| ToolCall {
                id: c.id,
                name: c.name,
                arguments: if c.arguments.trim().is_empty() { "{}".into() } else { c.arguments },
            })
            .collect();
        let completion = Completion {
            content: some(self.content),
            reasoning: some(self.reasoning),
            tool_calls,
            finish,
            prompt_tokens: self.usage.map(|u| u.0).filter(|p| *p > 0),
        };
        Ok((completion, self.usage))
    }
}

fn usage_from(value: &Value) -> Option<Usage> {
    let usage = value.get("usage")?;
    let num = |k: &str| usage.get(k).and_then(Value::as_u64);
    match (num("prompt_tokens"), num("completion_tokens")) {
        (Some(p), Some(c)) if p + c > 0 => Some((p, c)),
        _ => None,
    }
}

/// An error sent inside a stream that had already started with HTTP 200.
fn stream_error(value: &Value) -> Option<CallError> {
    let error = value.get("error").filter(|e| !e.is_null())?;
    let message = error.get("message").and_then(Value::as_str).or_else(|| error.as_str()).unwrap_or("");
    if is_too_long(message) {
        return Some(CallError::TooLong("The conversation is longer than the model can take.".into()));
    }
    Some(CallError::Retryable(format!("The model service is not responding properly{}.", bracketed(message)), None))
}

fn bracketed(message: &str) -> String {
    let line = first_line(message).trim();
    if line.is_empty() { String::new() } else { format!(" ({})", truncate_chars(line, 240)) }
}

/// The wordings providers use when a request exceeds the context window.
fn is_too_long(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "maximum context",
        "too many tokens",
        "prompt is too long",
        "input is too long",
        "too large",
        "larger than",
        "exceeds the limit",
        "reduce the length",
        "token limit",
    ]
    .iter()
    .any(|n| m.contains(n))
}

async fn read_bounded(mut resp: reqwest::Response, max: usize) -> Result<String, String> {
    let mut out: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        let take = (max - out.len()).min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= max {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).to_string())
}

fn map_status_error(status: u16, body: &str, retry_after: Option<Duration>) -> CallError {
    let json = serde_json::from_str::<Value>(body).ok();
    let field = |k: &str| json.as_ref().and_then(|v| v.pointer(&format!("/error/{k}")).or_else(|| v.get(k))).and_then(Value::as_str);
    // Only a JSON error is worth quoting; a web server's HTML error page is not.
    let detail = field("message").map(bracketed).unwrap_or_default();
    match status {
        401 | 403 => CallError::Fatal(
            "The model service rejected this task's credentials. The task token may have expired or been revoked; send the message again to continue."
                .into(),
        ),
        402 => CallError::Fatal(format!("The model service says this account has no allowance left for this task{detail}.")),
        413 => CallError::TooLong("The conversation is larger than the model service accepts.".into()),
        429 => CallError::Retryable(format!("The model service is rate limiting this task or its usage allowance has run out{detail}."), retry_after),
        400 | 422 if field("message").is_some_and(is_too_long) && field("code") != Some("upstream_rejected") => {
            CallError::TooLong(format!("The conversation is longer than the model can take{detail}."))
        }
        400 | 422 => CallError::BadRequest(format!("The model service could not accept this request{detail}.")),
        408 | 425 | 500.. => CallError::Retryable(format!("The model service is not responding properly{detail}."), retry_after),
        _ => CallError::Fatal(format!("The model service could not accept this request (HTTP {status}){detail}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(chunks: &[Value], done: bool) -> Result<(Completion, Option<Usage>), CallError> {
        let mut a = Answer::default();
        for c in chunks {
            a.apply(c);
        }
        a.done = done;
        a.finish()
    }

    #[test]
    fn a_stream_cut_mid_answer_is_not_a_finished_answer() {
        let part = json!({"choices":[{"delta":{"content":"Let me"}}]});
        assert!(matches!(feed(&[part.clone()], false), Err(CallError::Retryable(..))));
        // `[DONE]` or a finish reason both count as the service's word that it was finished.
        assert!(feed(&[part.clone()], true).is_ok());
        let (c, _) = feed(&[part, json!({"choices":[{"delta":{},"finish_reason":"length"}]})], false).ok().unwrap();
        assert_eq!(c.finish, Finish::Length);
    }

    #[test]
    fn split_tool_calls_are_joined() {
        let (c, usage) = feed(
            &[
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{\"pa"}}]}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"read","arguments":"th\":\"x\"}"}},{"index":1,"id":"b","function":{"name":"glob"}}]}}]}),
                json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":5,"completion_tokens":2}}),
            ],
            true,
        )
        .ok()
        .unwrap();
        assert_eq!(c.tool_calls[0].arguments, "{\"path\":\"x\"}");
        assert_eq!(c.tool_calls[0].name, "read");
        assert_eq!(c.tool_calls[1].arguments, "{}");
        assert_eq!(usage, Some((5, 2)));
    }

    #[test]
    fn oversized_requests_ask_for_compaction_whatever_refused_them() {
        let html = "<html><head><title>413 Request Entity Too Large</title></head></html>";
        assert!(matches!(map_status_error(413, html, None), CallError::TooLong(_)));
        let e = json!({"error":{"message":"This model's maximum context length is 65536 tokens"}}).to_string();
        assert!(matches!(map_status_error(400, &e, None), CallError::TooLong(_)));
        assert!(matches!(map_status_error(400, "{}", None), CallError::BadRequest(_)));
        assert!(matches!(map_status_error(503, "", None), CallError::Retryable(..)));
        assert!(matches!(map_status_error(401, "", None), CallError::Fatal(_)));
    }
}
