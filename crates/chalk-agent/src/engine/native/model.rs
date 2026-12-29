//! Direct, streaming OpenAI-compatible chat-completions client for the native engine.
//!
//! One shared HTTP/2 keep-alive client per session, one streaming request per model step, SSE
//! parsed in place. There is no local server, no SSE reconnect protocol and no polling: the stream
//! is the source of truth, and a stall timeout bounds silence. Transient failures (429, 408, 5xx,
//! connection errors) retry with a short capped backoff; auth and malformed-request failures fail
//! fast with a plain-language message that never includes the task token.

use super::util::{first_line, truncate_chars};
use super::{EngineEvent, Inner, Message, ToolCall};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone)]
pub(crate) struct Completion {
    pub content: Option<String>,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug)]
enum CallError {
    Fatal(String),
    /// The request itself was refused (HTTP 400/422). The caller may retry once without optional
    /// reasoning parameters when a plain OpenAI-compatible server rejects them.
    BadRequest(String),
    Retryable(String, Option<Duration>),
}

#[derive(Default)]
struct Accum {
    id: String,
    name: String,
    arguments: String,
}

pub(crate) async fn complete(inner: &std::sync::Arc<Inner>, messages: &[Message], emit_text: bool) -> Result<Completion, String> {
    complete_with_tools(inner, messages, emit_text, super::tools::tool_definitions()).await
}

pub(crate) async fn complete_with_tools(
    inner: &std::sync::Arc<Inner>,
    messages: &[Message],
    emit_text: bool,
    tools: Value,
) -> Result<Completion, String> {
    inner.touch();
    // Run at maximum reasoning, matching Chalk's chat model and the OpenCode desktop default
    // (`reasoning_effort: max`). A server that rejects the optional reasoning fields gets one
    // plain retry so the tool loop never breaks because of a compatibility quirk.
    let mut with_reasoning = true;
    let mut attempt: u32 = 0;
    loop {
        let request = build_request(inner, messages, &tools, with_reasoning);
        let input_estimate = (serde_json::to_string(&request.get("messages").cloned().unwrap_or(Value::Null)).map(|s| s.len()).unwrap_or(0)
            + serde_json::to_string(&request.get("tools").cloned().unwrap_or(Value::Null)).map(|s| s.len()).unwrap_or(0))
            / 4;
        attempt += 1;
        match call_once(inner, &request, emit_text).await {
            Ok((completion, usage)) => {
                let output_chars = completion.content.as_deref().map(|s| s.len()).unwrap_or(0)
                    + completion.tool_calls.iter().map(|t| t.name.len() + t.arguments.len()).sum::<usize>()
                    + completion.reasoning.as_deref().map(|s| s.len()).unwrap_or(0);
                let (input, output) = match usage {
                    Some((i, o)) if i > 0 || o > 0 => (i, o),
                    _ => ((input_estimate as u64).max(1), ((output_chars / 4) as u64).max(1)),
                };
                let (cum_in, cum_out) = inner.add_usage(input, output);
                let _ = inner.emit(EngineEvent::Usage { input_tokens: cum_in, output_tokens: cum_out }).await;
                return Ok(completion);
            }
            Err(CallError::BadRequest(message)) if with_reasoning => {
                inner.log("model rejected reasoning parameters; retrying with the plain request");
                with_reasoning = false;
                let _ = message;
            }
            Err(CallError::BadRequest(message)) | Err(CallError::Fatal(message)) => return Err(message),
            Err(CallError::Retryable(message, retry_after)) => {
                if attempt > inner.opts.max_model_retries {
                    return Err(message);
                }
                let wait = retry_delay(attempt, retry_after);
                inner.log(&format!("model call retry {attempt} after {}ms: {}", wait.as_millis(), truncate_chars(&message, 160)));
                let _ = inner
                    .emit(EngineEvent::Retry {
                        attempt,
                        max_attempts: inner.opts.max_model_retries,
                        reason: message.clone(),
                        wait_secs: wait.as_secs(),
                    })
                    .await;
                tokio::time::sleep(wait).await;
                inner.touch();
            }
        }
    }
}

/// Exponential backoff with a little jitter, capped at 15 seconds. A server's `Retry-After` is
/// honoured up to a minute so a transient outage does not turn into a tight retry loop.
fn retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    let base = 250u64.saturating_mul(1u64 << shift).min(15_000);
    let jitter = {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        base / 4 * (nanos % 1_000_000) / 1_000_000
    };
    let mut wait = Duration::from_millis(base.saturating_add(jitter));
    if let Some(ra) = retry_after {
        wait = wait.max(ra.min(Duration::from_secs(60)));
    }
    wait
}

fn build_request(inner: &Inner, messages: &[Message], tools: &Value, max_reasoning: bool) -> Value {
    let output_cap = (inner.context_window / 4).clamp(1_024, 32_000);
    let msgs: Vec<Value> = messages.iter().map(Message::to_openai).collect();
    let mut request = json!({
        "model": inner.llm.model,
        "messages": msgs,
        "tools": tools,
        "tool_choice": "auto",
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": output_cap,
    });
    if max_reasoning {
        request["reasoning_effort"] = json!("max");
        // DeepSeek through OpenCode Go uses this native toggle. Servers that don't know the
        // fields reject the request with 400 and complete() retries once without them.
        request["thinking"] = json!({ "type": "enabled" });
    }
    request
}

fn stall_message(inner: &Inner) -> String {
    let minutes = (inner.opts.stall_timeout.as_secs() / 60).max(1);
    format!("The coding assistant made no progress for {minutes} minute(s) and was stopped.")
}

async fn call_once(inner: &std::sync::Arc<Inner>, request: &Value, emit_text: bool) -> Result<(Completion, Option<(u64, u64)>), CallError> {
    let url = format!("{}/chat/completions", inner.llm.base_url.trim_end_matches('/'));
    let send = inner
        .client
        .post(&url)
        .bearer_auth(inner.llm.api_key.trim())
        .header("accept", "text/event-stream")
        .header("content-type", "application/json")
        .json(request)
        .send();
    let deadline = inner.activity_deadline();
    let resp = match tokio::time::timeout_at(deadline, send).await {
        Err(_) => return Err(CallError::Fatal(stall_message(inner))),
        Ok(Err(_e)) => {
            return Err(CallError::Retryable("The model service could not be reached. Check the computer's connection and try again.".into(), None));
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
        let body = read_bounded(resp, 64 * 1024).await.unwrap_or_default();
        return Err(map_status_error(status.as_u16(), &body, retry_after));
    }
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("text/event-stream") {
        // A server/proxy that answered with a whole JSON completion instead of SSE.
        let body = match read_bounded(resp, 16 * 1024 * 1024).await {
            Ok(b) => b,
            Err(e) => return Err(CallError::Retryable(format!("The model service's answer could not be read: {e}"), None)),
        };
        let value: Value = serde_json::from_str(&body)
            .map_err(|e| CallError::Fatal(format!("The model service sent an unreadable answer ({e}).")))?;
        let completion = completion_from_json(&value);
        if emit_text && let Some(text) = completion.content.clone().filter(|t| !t.is_empty()) {
            let ok = inner.emit(EngineEvent::Text { text }).await;
            if !ok {
                return Err(CallError::Fatal("The task is no longer running.".into()));
            }
        }
        let usage = usage_from(&value);
        return Ok((completion, usage));
    }

    // Streaming SSE.
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tools: BTreeMap<i64, Accum> = BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<(u64, u64)> = None;
    let mut done = false;
    let mut saw_any = false;

    while !done {
        let deadline = inner.activity_deadline();
        let next = tokio::time::timeout_at(deadline, stream.next()).await;
        let chunk = match next {
            Err(_) => return Err(CallError::Fatal(stall_message(inner))),
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                // Text is emitted only after a call completes, so a retried stream cannot show
                // duplicate or half-written answers.
                let msg = format!("The connection to the model service was interrupted ({}).", truncate_chars(&e.to_string(), 160));
                return Err(CallError::Retryable(msg, None));
            }
            Ok(Some(Ok(bytes))) => bytes,
        };
        inner.touch();
        buf.extend_from_slice(&chunk);
        while let Some(block) = take_sse_block(&mut buf) {
            for line in block.lines() {
                let line = line.trim_end_matches('\r');
                let Some(rest) = line.strip_prefix("data:") else { continue };
                let payload = rest.strip_prefix(' ').unwrap_or(rest).trim();
                if payload.is_empty() {
                    continue;
                }
                if payload == "[DONE]" {
                    done = true;
                    break;
                }
                let Ok(value) = serde_json::from_str::<Value>(payload) else { continue };
                if let Some((i, o)) = usage_from(&value) {
                    usage = Some((i, o));
                }
                let Some(choices) = value.get("choices").and_then(Value::as_array) else { continue };
                for choice in choices {
                    let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
                    if let Some(reason) = delta.get("reasoning_content").or_else(|| delta.get("reasoning")).and_then(Value::as_str)
                        && !reason.is_empty()
                    {
                        reasoning.push_str(reason);
                    }
                    if let Some(text) = content_delta(&delta) {
                        content.push_str(&text);
                        if !text.is_empty() {
                            saw_any = true;
                        }
                    }
                    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                        for (pos, call) in calls.iter().enumerate() {
                            let index = call.get("index").and_then(Value::as_i64).unwrap_or(pos as i64);
                            let entry = tools.entry(index).or_default();
                            if let Some(id) = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                entry.id = id.to_string();
                            }
                            let func = call.get("function").cloned().unwrap_or(Value::Null);
                            if let Some(name) = func.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                if entry.name.is_empty() {
                                    entry.name = name.to_string();
                                } else if name == entry.name {
                                    // Some providers repeat the full name on every chunk.
                                } else if name.starts_with(&entry.name) {
                                    entry.name = name.to_string();
                                } else {
                                    entry.name.push_str(name);
                                }
                            }
                            match func.get("arguments") {
                                Some(Value::String(a)) => entry.arguments.push_str(a),
                                Some(Value::Null) | None => {}
                                Some(other) => entry.arguments.push_str(&other.to_string()),
                            }
                            saw_any = true;
                        }
                    }
                    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                        && !reason.is_empty()
                    {
                        finish_reason = Some(reason.to_string());
                    }
                }
            }
            if done {
                break;
            }
        }
    }

    // Process any last block left in the buffer without a trailing blank line.
    if !done && !buf.is_empty() {
        let tail = String::from_utf8_lossy(&buf);
        for line in tail.lines() {
            let Some(rest) = line.trim_end_matches('\r').strip_prefix("data:") else { continue };
            let payload = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if payload == "[DONE]" || payload.is_empty() {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(payload) {
                if let Some((i, o)) = usage_from(&value) {
                    usage = Some((i, o));
                }
                if let Some(choices) = value.get("choices").and_then(Value::as_array) {
                    for choice in choices {
                        let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
                        if let Some(reason) = delta.get("reasoning_content").or_else(|| delta.get("reasoning")).and_then(Value::as_str)
                            && !reason.is_empty()
                        {
                            reasoning.push_str(reason);
                        }
                        if let Some(text) = content_delta(&delta) {
                            content.push_str(&text);
                            if !text.is_empty() {
                                saw_any = true;
                            }
                        }
                        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                            for (pos, call) in calls.iter().enumerate() {
                                let index = call.get("index").and_then(Value::as_i64).unwrap_or(pos as i64);
                                let entry = tools.entry(index).or_default();
                                if let Some(id) = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    entry.id = id.to_string();
                                }
                                let func = call.get("function").cloned().unwrap_or(Value::Null);
                                if let Some(name) = func.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                    if entry.name.is_empty() {
                                        entry.name = name.to_string();
                                    } else if name == entry.name {
                                    } else if name.starts_with(&entry.name) {
                                        entry.name = name.to_string();
                                    } else {
                                        entry.name.push_str(name);
                                    }
                                }
                                match func.get("arguments") {
                                    Some(Value::String(a)) => entry.arguments.push_str(a),
                                    Some(Value::Null) | None => {}
                                    Some(other) => entry.arguments.push_str(&other.to_string()),
                                }
                                saw_any = true;
                            }
                        }
                        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                            && !reason.is_empty()
                        {
                            finish_reason = Some(reason.to_string());
                        }
                    }
                }
            }
        }
    }

    let tool_calls: Vec<ToolCall> = tools
        .into_values()
        .enumerate()
        .filter(|(_, a)| !a.name.is_empty() || !a.arguments.is_empty())
        .map(|(i, a)| ToolCall {
            id: if a.id.is_empty() { format!("call_{}", i + 1) } else { a.id },
            name: if a.name.is_empty() { "unknown".into() } else { a.name },
            arguments: if a.arguments.trim().is_empty() { "{}".into() } else { a.arguments },
        })
        .collect();

    if content.is_empty() && tool_calls.is_empty() && finish_reason.is_none() && !saw_any {
        // An empty 200 stream is suspicious enough to retry; the caller decides how often.
        return Err(CallError::Retryable("The model service returned an empty answer.".into(), None));
    }
    if emit_text && !content.is_empty() {
        if !inner.emit(EngineEvent::Text { text: content.clone() }).await {
            return Err(CallError::Fatal("The task is no longer running.".into()));
        }
    }

    Ok((
        Completion {
            content: if content.is_empty() { None } else { Some(content) },
            reasoning: if reasoning.is_empty() { None } else { Some(reasoning) },
            tool_calls,
        },
        usage,
    ))
}

fn take_sse_block(buf: &mut Vec<u8>) -> Option<String> {
    let find = |needle: &[u8]| buf.windows(needle.len()).position(|w| w == needle);
    let (pos, sep) = match (find(b"\n\n"), find(b"\r\n\r\n")) {
        (Some(a), Some(b)) if b < a => (b, 4),
        (Some(a), _) => (a, 2),
        (None, Some(b)) => (b, 4),
        (None, None) => return None,
    };
    let block: Vec<u8> = buf.drain(..pos + sep).collect();
    Some(String::from_utf8_lossy(&block[..pos]).to_string())
}

fn content_delta(delta: &Value) -> Option<String> {
    match delta.get("content") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                if let Some(s) = part.get("text").and_then(Value::as_str) {
                    out.push_str(s);
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn usage_from(value: &Value) -> Option<(u64, u64)> {
    let usage = value.get("usage")?;
    let num = |k: &str| usage.get(k).and_then(Value::as_u64);
    match (num("prompt_tokens"), num("completion_tokens")) {
        (Some(p), Some(c)) => Some((p, c)),
        _ => num("total_tokens").map(|t| (t, 0)),
    }
}

fn completion_from_json(value: &Value) -> Completion {
    let message = value.pointer("/choices/0/message").cloned().unwrap_or(Value::Null);
    let content = match message.get("content") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Array(parts)) => {
            let text: String = parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect();
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    };
    let reasoning = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let tool_calls = message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    let name = c.pointer("/function/name").and_then(Value::as_str)?;
                    let args = match c.pointer("/function/arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Null) | None => "{}".into(),
                        Some(v) => v.to_string(),
                    };
                    let id = c
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", i + 1));
                    Some(ToolCall { id, name: name.to_string(), arguments: args })
                })
                .collect()
        })
        .unwrap_or_default();
    Completion { content, reasoning, tool_calls }
}

async fn read_bounded(mut resp: reqwest::Response, max: usize) -> Result<String, String> {
    let mut out: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len() >= max {
            break;
        }
        let take = (max - out.len()).min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).to_string())
}

fn map_status_error(status: u16, body: &str, retry_after: Option<Duration>) -> CallError {
    let err = serde_json::from_str::<Value>(body).ok();
    let ty = err.as_ref().and_then(|v| v.pointer("/error/type")).or_else(|| err.as_ref().and_then(|v| v.get("type"))).and_then(Value::as_str).unwrap_or("");
    let msg = err
        .as_ref()
        .and_then(|v| v.pointer("/error/message").or_else(|| v.get("message")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let detail = if msg.is_empty() { String::new() } else { format!(" ({})", truncate_chars(first_line(msg), 200)) };
    if status == 401 || status == 403 || ty == "provider.auth" {
        return CallError::Fatal(
            "The model service rejected this task's credentials. The task token may have expired or been revoked; start the task again."
                .to_string(),
        );
    }
    if status == 402 {
        return CallError::Fatal("The model service says this account has no allowance left for this task.".to_string());
    }
    if ty == "provider.rate-limit" || status == 429 || status == 408 {
        return CallError::Retryable(
            format!("The model service is rate limiting this task or its usage allowance has run out. Try again later.{detail}"),
            retry_after,
        );
    }
    if status >= 500 || ty == "provider.internal" {
        return CallError::Retryable(format!("The model service is not responding properly. Try again in a few minutes.{detail}"), retry_after);
    }
    if status == 503 {
        return CallError::Retryable("The model service is temporarily unavailable. Try again in a moment.".into(), retry_after);
    }
    if status == 400 || status == 422 {
        return CallError::BadRequest(format!("The model service could not accept this request.{detail}"));
    }
    CallError::Fatal(format!("The model service could not accept this request.{detail}"))
}
