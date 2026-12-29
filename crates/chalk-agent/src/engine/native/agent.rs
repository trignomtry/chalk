//! The agent loop: ask the model, run the tools it called, repeat until it is really finished.
//!
//! The main agent and helpers share this loop; only their conversation, tools and prompt differ.
//! The loop trusts an ending only when it is one. An answer cut off by the output limit is
//! continued, an empty one is asked for again, and a final message while the agent's own to-do list
//! still has open items is questioned once.

use super::compaction::{self, budget, compact_if_needed, lock};
use super::message::{Conversation, INTERRUPTED_RESULT, Message, ToolCall};
use super::model::{self, Completion, Effort, Finish, ModelError, Request};
use super::tools::{self, ToolScope};
use super::Inner;
use chalk_protocol::PlanStatus;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

pub(crate) enum End {
    Finished(String),
    Failed(String),
    Stopped,
}

/// A backstop against a run that never ends; real tasks stay far below it.
const MAX_STEPS: u32 = 2_000;
/// Continuations of an answer that keeps running into the output limit.
const MAX_CONTINUES: u32 = 6;
const MAX_EMPTY: u32 = 3;
/// Identical calls in a row before the model is told, and before the run is stopped.
const REPEAT_WARN: u32 = 3;
const REPEAT_STOP: u32 = 12;

struct Turn<'a> {
    inner: &'a Arc<Inner>,
    conv: &'a Arc<Mutex<Conversation>>,
    scope: ToolScope,
    effort: Effort,
    continues: u32,
    empties: u32,
    /// Text of an answer that was cut off and is being continued.
    partial: String,
    /// A complete final message that was questioned; used if nothing better follows.
    candidate: Option<String>,
    questioned_todos: bool,
    questioned_intent: bool,
    last_call: String,
    repeats: u32,
    steps: u32,
}

/// Work on `conv` until the model is finished.
pub(crate) async fn run(inner: &Arc<Inner>, conv: &Arc<Mutex<Conversation>>, scope: ToolScope) -> End {
    let definitions = tools::definitions(inner, scope);
    let overhead = definitions.to_string().len() + 400;
    let mut turn = Turn {
        inner,
        conv,
        scope,
        effort: Effort::Max,
        continues: 0,
        empties: 0,
        partial: String::new(),
        candidate: None,
        questioned_todos: false,
        questioned_intent: false,
        last_call: String::new(),
        repeats: 0,
        steps: 0,
    };
    loop {
        if inner.stopping() {
            return End::Stopped;
        }
        if scope.is_main() {
            turn.deliver_messages();
        }
        let completion = match turn.ask(&definitions, overhead).await {
            Ok(c) => c,
            Err(End::Failed(e)) => return End::Failed(e),
            Err(end) => return end,
        };
        turn.steps += 1;
        if turn.steps > MAX_STEPS {
            return End::Failed(format!("The coding assistant needed more than {MAX_STEPS} steps and was stopped."));
        }
        let end = if completion.tool_calls.is_empty() { turn.on_text(completion).await } else { turn.on_calls(completion).await };
        if scope.is_main() {
            inner.persist();
        }
        if let Some(end) = end {
            return end;
        }
    }
}

impl Turn<'_> {
    fn update(&self, text: &str) {
        lock(self.conv).push_update(text);
    }

    /// Messages from the person and results of background commands, before the next model call.
    /// Returns whether there were any.
    fn deliver_messages(&self) -> bool {
        let notices = self.inner.take_notices();
        let steering = self.inner.take_steering();
        let any = !notices.is_empty() || !steering.is_empty();
        let mut conv = lock(self.conv);
        for text in notices {
            conv.messages.push(Message::User { content: text });
        }
        for text in steering {
            conv.push_request(text.clone(), text);
        }
        any
    }

    /// One model step, compacting as often as it takes for the request to be accepted.
    async fn ask(&mut self, definitions: &Value, overhead: usize) -> Result<Completion, End> {
        let mut shrink = 1.0f64;
        let mut rejected = false;
        loop {
            let mut limit = budget(self.inner, &lock(self.conv), overhead);
            limit.trigger = (limit.trigger as f64 * shrink) as usize;
            compact_if_needed(self.inner, self.conv, limit, false).await;
            let messages = lock(self.conv).messages.clone();
            let request = Request { messages: &messages, tools: Some(definitions), stream_text: self.scope.is_main(), effort: self.effort };
            let error = match model::complete(self.inner, request).await {
                Ok(c) => {
                    let mut conv = lock(self.conv);
                    conv.measured = c.prompt_tokens.map(|t| (t, messages.iter().map(|m| m.wire_len() + 1).sum::<usize>() + overhead));
                    return Ok(c);
                }
                Err(e) => e,
            };
            if self.inner.stopping() {
                return Err(End::Stopped);
            }
            let size = messages.iter().map(Message::wire_len).sum::<usize>();
            self.inner.log(&format!("model call failed: {} ({})", error.message(), compaction::describe(&lock(self.conv))));
            match error {
                ModelError::TooLong(_) if shrink > 0.1 && size > 8_000 => {
                    // The estimate was too generous: aim well below what was just refused.
                    let target = size as f64 * 0.6;
                    shrink = (target / limit.trigger as f64 * shrink).min(shrink * 0.7);
                }
                ModelError::Rejected(_) if !rejected && size > 100_000 => {
                    // Services often report an oversized or malformed history only as "bad request".
                    rejected = true;
                    compact_if_needed(self.inner, self.conv, limit, true).await;
                    shrink = shrink.min(size as f64 * 0.4 / limit.trigger as f64);
                }
                other => return Err(End::Failed(self.inner.redact(other.message()))),
            }
        }
    }

    async fn on_text(&mut self, c: Completion) -> Option<End> {
        let content = c.content.unwrap_or_default();
        let empty = content.trim().is_empty();
        if c.finish == Finish::Length && self.continues < MAX_CONTINUES {
            self.continues += 1;
            if empty {
                // The whole allowance went into thinking.
                self.effort = self.effort.lower();
                self.update("Your last response reached the output limit while you were still thinking, so nothing of it was received. Think less and act in small steps: make the next tool call now, or give your answer.");
            } else {
                self.partial.push_str(&content);
                lock(self.conv).messages.push(Message::Assistant { content: Some(content), tool_calls: Vec::new(), reasoning_content: c.reasoning });
                self.update("Your last response was cut off by the output limit. Continue exactly where it stopped, without repeating anything.");
            }
            return None;
        }
        if empty && self.partial.is_empty() {
            if self.empties < MAX_EMPTY {
                self.empties += 1;
                self.update("Your last response was empty. If the work is not finished, continue with the next tool call. If it is, write the final message for the user: what you changed, what you checked, and anything left open.");
                return None;
            }
            return match self.candidate.take() {
                Some(text) => Some(End::Finished(text)),
                None => Some(End::Failed("The model returned an empty answer several times in a row. Send a message to continue.".into())),
            };
        }
        if !empty {
            lock(self.conv).messages.push(Message::Assistant { content: Some(content.clone()), tool_calls: Vec::new(), reasoning_content: c.reasoning });
        }
        let answer = format!("{}{content}", std::mem::take(&mut self.partial));
        if !self.scope.is_main() {
            return Some(End::Finished(answer));
        }

        // A message that arrived while the model was writing still gets handled, and so does the
        // result of a command the model is waiting for.
        if self.deliver_messages() || (self.inner.wait_for_promoted_jobs().await && self.deliver_messages()) {
            return None;
        }
        if !self.questioned_intent && announces_a_step(&answer) {
            self.questioned_intent = true;
            self.candidate = Some(answer);
            self.update("You ended your response by announcing a next step, but made no tool call. Do that step now. If everything is finished, write the final message for the user.");
            return None;
        }
        let open = self.inner.open_todos();
        if !open.is_empty() && !self.questioned_todos {
            self.questioned_todos = true;
            let list = open.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n");
            self.candidate = Some(answer);
            self.update(&format!(
                "Your to-do list still has open items:\n{list}\nIf they are not done, continue working on them now. If they are done or no longer needed, update the list with todowrite and then repeat your complete final message for the user."
            ));
            return None;
        }
        // The questioned message was the full report if what follows is only a short confirmation.
        let answer = match self.candidate.take() {
            Some(earlier) if earlier.trim().len() > answer.trim().len() * 2 && !announces_a_step(&earlier) => earlier,
            _ => answer,
        };
        Some(End::Finished(answer))
    }

    async fn on_calls(&mut self, c: Completion) -> Option<End> {
        self.empties = 0;
        let cut_off = c.finish == Finish::Length;
        let mut used = lock(self.conv).call_ids();
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut invalid: Vec<(usize, String)> = Vec::new();
        let mut lost = 0usize;
        for mut call in c.tool_calls {
            match parse_arguments(&call.arguments) {
                Ok(value) => call.arguments = value.to_string(),
                // The last call of an answer that ran out of room is only half there.
                Err(_) if cut_off => {
                    lost += 1;
                    continue;
                }
                Err(why) => {
                    invalid.push((calls.len(), why));
                    // The history has to stay valid JSON for the model service.
                    call.arguments = json!({ "invalid_json": super::util::truncate_chars(&call.arguments, 400) }).to_string();
                }
            }
            unique_id(&mut call, &mut used, self.steps);
            calls.push(call);
        }
        if calls.is_empty() {
            self.continues += 1;
            if self.continues > MAX_CONTINUES {
                return Some(End::Failed("The model's tool calls were cut off by the output limit several times in a row.".into()));
            }
            self.effort = self.effort.lower();
            self.update(CUT_OFF_CALL);
            return None;
        }
        // Real work after a questioned answer: that answer is out of date.
        if calls.iter().any(|c| c.name != "todowrite") {
            self.candidate = None;
        }
        self.partial.clear();
        {
            let mut conv = lock(self.conv);
            conv.messages.push(Message::Assistant { content: c.content, tool_calls: calls.clone(), reasoning_content: c.reasoning });
            for call in &calls {
                conv.messages.push(Message::Tool { tool_call_id: call.id.clone(), content: INTERRUPTED_RESULT.into() });
            }
        }
        if self.scope.is_main() {
            self.inner.persist();
        }

        // Each result is stored as soon as it is there, so an interruption loses as little as
        // possible.
        let (inner, conv, scope) = (self.inner, self.conv, self.scope);
        join_all(calls.iter().enumerate().map(|(i, call)| {
            let bad = invalid.iter().find(|(at, _)| *at == i).map(|(_, why)| why.clone());
            async move {
                let result = match bad {
                    Some(why) => tools::refuse(inner, call, &format!("The arguments were not valid JSON ({why}). Send the call again with valid JSON.")).await,
                    None => Box::pin(tools::run(inner, call, scope)).await,
                };
                lock(conv).set_tool_result(&call.id, result);
            }
        }))
        .await;
        if self.inner.stopping() {
            return Some(End::Stopped);
        }
        if lost > 0 {
            self.update(CUT_OFF_CALL);
        }
        self.check_repeats(&calls)
    }

    /// The same call again and again means the model is stuck.
    fn check_repeats(&mut self, calls: &[ToolCall]) -> Option<End> {
        let signature = calls.iter().map(|c| format!("{} {}", c.name, c.arguments)).collect::<Vec<_>>().join("\n");
        if signature == self.last_call {
            self.repeats += 1;
        } else {
            self.last_call = signature;
            self.repeats = 1;
        }
        if self.repeats >= REPEAT_STOP {
            return Some(End::Failed(format!("The coding assistant repeated the same step {REPEAT_STOP} times without getting further, so it was stopped.")));
        }
        if self.repeats >= REPEAT_WARN {
            self.update(&format!(
                "You have made exactly this call {} times in a row. Repeating it will not change the result. Try a different approach, or finish and explain what is in the way.",
                self.repeats
            ));
        }
        None
    }
}

const CUT_OFF_CALL: &str = "Your last response reached the output limit in the middle of a tool call, so that call was not run. Make smaller calls: create a large file with its first part, then add the rest with edit calls.";

/// Does this message end by saying what comes next instead of having done it? ("Now I'll update the
/// tests:")
fn announces_a_step(text: &str) -> bool {
    let last = text.trim_end().lines().last().unwrap_or("").trim();
    if last.is_empty() || last.chars().count() > 300 {
        return false;
    }
    if last.ends_with(':') {
        return true;
    }
    let lower = last.to_lowercase().replace('’', "'");
    let sentence = lower.trim_end_matches(['.', '…', '!']).rsplit(". ").next().unwrap_or("").trim().to_string();
    ["let me ", "now let me ", "now i'll ", "i'll now ", "next, i'll ", "next i'll ", "i will now ", "now i will "].iter().any(|p| {
        sentence.starts_with(p) && !sentence.starts_with("let me know")
    })
}

fn unique_id(call: &mut ToolCall, used: &mut HashSet<String>, step: u32) {
    // Services that number calls afresh in every answer would otherwise mix up results.
    if call.id.trim().is_empty() || used.contains(&call.id) {
        let mut n = used.len();
        call.id = loop {
            let id = format!("call_{step}_{n}");
            if !used.contains(&id) {
                break id;
            }
            n += 1;
        };
    }
    used.insert(call.id.clone());
}

/// The arguments as a JSON object. Models sometimes wrap them in a code fence, encode them twice or
/// put raw line breaks in strings; those are understood.
fn parse_arguments(raw: &str) -> Result<Value, String> {
    let text = raw.trim();
    let text = text.strip_prefix("```json").or_else(|| text.strip_prefix("```")).map(|t| t.trim_end_matches("```").trim()).unwrap_or(text);
    if text.is_empty() {
        return Ok(json!({}));
    }
    let first = match serde_json::from_str::<Value>(text) {
        Ok(v) => Ok(v),
        Err(e) => serde_json::from_str::<Value>(&escape_controls(text)).map_err(|_| e.to_string()),
    }?;
    match first {
        Value::Object(_) => Ok(first),
        Value::Null => Ok(json!({})),
        Value::String(inner) => match serde_json::from_str::<Value>(&inner) {
            Ok(v @ Value::Object(_)) => Ok(v),
            _ => Err("expected an object".into()),
        },
        _ => Err("expected an object".into()),
    }
}

fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let (mut in_string, mut escaped) = (false, false);
    for c in text.chars() {
        if in_string && !escaped && (c as u32) < 0x20 {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c => out.push_str(&format!("\\u{:04x}", c as u32)),
            }
            continue;
        }
        if c == '"' && !escaped {
            in_string = !in_string;
        }
        escaped = in_string && c == '\\' && !escaped;
        out.push(c);
    }
    out
}

impl Inner {
    /// Titles of to-dos written in this turn that are neither done nor dropped.
    fn open_todos(&self) -> Vec<String> {
        if !self.plan_touched.load(std::sync::atomic::Ordering::SeqCst) {
            return Vec::new();
        }
        self.plan
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|s| matches!(s.status, PlanStatus::Pending | PlanStatus::InProgress))
            .map(|s| s.title.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcing_is_not_finishing() {
        for t in ["Found it. Now let me fix the handler.", "Here is the plan:", "I’ll now run the tests.", "Done with step one.\n\nLet me update the CSS…"] {
            assert!(announces_a_step(t), "{t}");
        }
        for t in ["I fixed the handler and the tests pass.", "Let me know if you want anything else.", "Done. Let me know how it goes!", ""] {
            assert!(!announces_a_step(t), "{t}");
        }
    }

    #[test]
    fn slightly_wrong_arguments_are_understood() {
        assert_eq!(parse_arguments("```json\n{\"a\":1}\n```").unwrap(), json!({"a":1}));
        assert_eq!(parse_arguments("{\"a\":\"x\ny\\\"z\"}").unwrap(), json!({"a":"x\ny\"z"}));
        assert_eq!(parse_arguments("\"{\\\"a\\\":1}\"").unwrap(), json!({"a":1}));
        assert_eq!(parse_arguments("").unwrap(), json!({}));
        assert!(parse_arguments("{\"a\":").is_err());
        assert!(parse_arguments("[1]").is_err());
    }
}
