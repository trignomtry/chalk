//! Keeping a long conversation inside the model's (and the web server's) limits without losing the
//! thread.
//!
//! Two steps, cheapest first, as in OpenCode:
//!
//! 1. **Prune**: old tool output is cleared; the calls stay, so the model knows what it looked at.
//! 2. **Summarize**: a separate model call writes a structured checkpoint. The conversation then
//!    continues from: system prompt, the person's requests word for word, the checkpoint, and the
//!    most recent steps untouched. If the summary can't be written, a plain record of the steps is
//!    used instead, so compaction itself never ends a task.
//!
//! The summary template is adapted from OpenCode (MIT License, Copyright (c) 2025 opencode).

use super::Inner;
use super::message::{Conversation, Message, json_len};
use super::model::{self, Effort, Request};
use super::util::{clip_middle, floor_boundary, truncate_chars};
use std::sync::{Arc, Mutex};

const CLEARED: &str = "[Old tool output cleared to save space. Run the tool again if you need it.]";
pub(crate) const CHECKPOINT_OPEN: &str = "<conversation-checkpoint>";

const SUMMARY_SYSTEM: &str = "You write checkpoints of coding sessions so that another agent can continue the work exactly where it stopped. You never continue the task yourself and never call tools.";

const SUMMARY_PROMPT: &str = "Summarize the session above into a checkpoint for the agent that continues it. If the session begins with an earlier checkpoint, merge it: newer history wins, finished work moves to Completed, and answered questions disappear.

Use exactly this format and leave out sections that don't apply:

## Objective
- [what the user is trying to accomplish, in one or two sentences]

## Requirements
- [constraints, preferences and scope stated by the user]

## Decisions
- [decisions already made, and why]

## Work State
### Completed
- [what is done, with file paths]

### Active
- [what was being worked on at the end, and how far it got]

### Blocked
- [what blocks progress, and why]

## Next Move
1. [ordered next actions]

## Relevant Files
- `path`: [why it matters] (at most 15, most important first)

## Important Context
- [facts the next agent needs and could not easily find again: exact error messages, commands that work, findings]

Rules:
- Terse single-line bullets. Preserve exact file paths, symbols, commands, error strings and identifiers.
- Say which changes are already in the files, and which builds or tests were run with what result.
- Leave out repository conventions and environment details; the next agent gets those separately.
- Return only the checkpoint.";

/// How much room a conversation has, in request bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget {
    /// Compact when the request would be larger than this.
    pub trigger: usize,
}

/// `overhead` is what the tool definitions add to every request.
pub(crate) fn budget(inner: &Inner, conv: &Conversation, overhead: usize) -> Budget {
    // Bytes per token as measured on this very conversation, else a careful guess.
    let per_token = match conv.measured {
        Some((tokens, bytes)) if tokens > 2_000 => (bytes as f64 / tokens as f64).clamp(1.5, 6.0),
        _ => 3.5,
    };
    // Room for the answer plus 15%, as OpenCode keeps free.
    let window = inner.context_window;
    let usable_tokens = window.saturating_sub((window / 4).clamp(1_024, 32_000)).min(window * 85 / 100);
    let by_tokens = (usable_tokens as f64 * per_token) as usize;
    let by_bytes = inner.opts.max_request_bytes * 90 / 100;
    Budget { trigger: by_tokens.min(by_bytes).saturating_sub(overhead).max(4_000) }
}

/// Compact if needed. `limit` is lowered by the caller after the service refused a request as too
/// long, because the estimate was evidently too generous.
pub(crate) async fn compact_if_needed(inner: &Arc<Inner>, conv: &Arc<Mutex<Conversation>>, limit: Budget, force: bool) {
    let mut work = lock(conv).clone();
    let before = work.wire_len();
    if !force && before <= limit.trigger {
        return;
    }
    clip_unseen(&mut work, limit.trigger);
    prune(&mut work, limit.trigger);
    let pruned = work.wire_len();
    // Pruning alone is enough only when it buys real room; otherwise the next step is back here.
    if pruned > limit.trigger * 7 / 10 {
        summarize(inner, &mut work, limit.trigger).await;
    }
    work.measured = None;
    let after = work.wire_len();
    inner.log(&format!("compacted the conversation: {before} bytes, {pruned} after pruning, {after} at the end"));
    *lock(conv) = work;
}

pub(crate) fn lock(conv: &Mutex<Conversation>) -> std::sync::MutexGuard<'_, Conversation> {
    conv.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the newest step begins: the last assistant message, whose tool results the model has not
/// seen yet.
fn newest_step(messages: &[Message]) -> usize {
    messages.iter().rposition(|m| matches!(m, Message::Assistant { .. })).unwrap_or(messages.len())
}

/// The newest results must reach the model at least once, so they are shortened rather than cleared,
/// and only when they alone would take more than half the room.
fn clip_unseen(conv: &mut Conversation, trigger: usize) {
    let from = newest_step(&conv.messages);
    let results: Vec<usize> = (from..conv.messages.len()).filter(|i| matches!(conv.messages[*i], Message::Tool { .. })).collect();
    let total: usize = results.iter().map(|i| conv.messages[*i].wire_len()).sum();
    if results.is_empty() || total <= trigger / 2 {
        return;
    }
    let each = (trigger / 2 / results.len()).max(400);
    for i in results {
        if let Message::Tool { content, .. } = &mut conv.messages[i]
            && json_len(content) > each
        {
            *content = clip_middle(content, each * 3 / 4);
        }
    }
}

fn prune(conv: &mut Conversation, trigger: usize) {
    let protect = (trigger * 3 / 10).min(160_000);
    let newest = newest_step(&conv.messages);
    let mut kept = 0usize;
    for i in (0..newest).rev() {
        if let Message::Tool { content, .. } = &mut conv.messages[i] {
            let len = json_len(content);
            if kept + len > protect && len > 400 {
                *content = CLEARED.to_string();
            } else {
                kept += len;
            }
        }
    }
}

/// The newest messages worth keeping word for word: whole steps, at most `keep` bytes, but always the
/// newest step.
fn tail_start(messages: &[Message], keep: usize) -> usize {
    let newest = newest_step(messages).max(1);
    let mut start = newest;
    let mut size: usize = messages[newest.min(messages.len())..].iter().map(Message::wire_len).sum();
    let mut i = newest;
    while i > 1 {
        i -= 1;
        size += messages[i].wire_len();
        if size > keep {
            break;
        }
        // A tail can't begin with a tool result: its call would be missing.
        if !matches!(messages[i], Message::Tool { .. }) {
            start = i;
        }
    }
    start
}

async fn summarize(inner: &Arc<Inner>, conv: &mut Conversation, trigger: usize) {
    let start = tail_start(&conv.messages, (trigger / 6).min(80_000));
    if start <= 1 {
        return;
    }
    let old = &conv.messages[1..start];
    if old.len() == 1 && matches!(&old[0], Message::User { content } if content.starts_with(CHECKPOINT_OPEN)) {
        return;
    }
    inner.note("Summarizing the earlier part of the conversation").await;
    let transcript = transcript(old, (trigger * 6 / 10).min(500_000));
    let messages = [
        Message::System { content: SUMMARY_SYSTEM.into() },
        Message::User { content: format!("<session>\n{transcript}\n</session>\n\n{SUMMARY_PROMPT}") },
    ];
    let request = Request { messages: &messages, tools: None, stream_text: false, effort: Effort::High };
    let summary = match model::complete(inner, request).await {
        Ok(c) => c.content.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
        Err(e) => {
            inner.log(&format!("the summary could not be written: {}", e.message()));
            None
        }
    };
    let summary = summary.map(|s| clip_middle(&s, 40_000)).unwrap_or_else(|| {
        // No summary: keep a plain record of the latest steps instead.
        let from = floor_boundary(&transcript, transcript.len().saturating_sub((trigger / 8).min(24_000)));
        format!("(No summary could be written. These are the latest steps before this point.)\n{}", &transcript[from..])
    });
    let mut text = format!(
        "{CHECKPOINT_OPEN}\nThe earlier part of this conversation was condensed to save space. Continue the work from here; do not start over, and do not redo what is completed. Files on disk are the source of truth: read a file again before you change it.\n\n<user-requests>\n"
    );
    text.push_str(&requests(&conv.requests, (trigger / 8).min(60_000)));
    text.push_str("</user-requests>\n\n<summary>\n");
    text.push_str(&summary);
    text.push_str("\n</summary>\n</conversation-checkpoint>");
    let tail = conv.messages.split_off(start);
    conv.messages.truncate(1);
    conv.messages.push(Message::User { content: text });
    conv.messages.extend(tail);
}

/// The person's own words: the first and the newest requests first when they don't all fit.
fn requests(all: &[String], max: usize) -> String {
    let each = (max / 2).max(500);
    let clipped: Vec<String> = all.iter().map(|r| clip_middle(r.trim(), each)).collect();
    let mut keep = vec![false; clipped.len()];
    let mut used = 0usize;
    let order = (0..clipped.len().min(1)).chain((1..clipped.len()).rev());
    for i in order {
        if used + clipped[i].len() <= max || used == 0 {
            used += clipped[i].len();
            keep[i] = true;
        }
    }
    let mut out = String::new();
    for (i, text) in clipped.iter().enumerate() {
        if keep[i] {
            out.push_str(&format!("{}. {text}\n", i + 1));
        }
    }
    out
}

/// The conversation as text for the summary, each part shortened, the oldest steps dropped first.
fn transcript(messages: &[Message], max: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    for m in messages {
        let part = match m {
            Message::System { .. } => continue,
            Message::User { content } if content.starts_with(CHECKPOINT_OPEN) => content.clone(),
            Message::User { content } => format!("[User]\n{}", clip_middle(content, 8_000)),
            Message::Assistant { content, tool_calls, .. } => {
                let mut s = String::from("[Assistant]");
                if let Some(c) = content {
                    s.push('\n');
                    s.push_str(&clip_middle(c, 4_000));
                }
                for c in tool_calls {
                    s.push_str(&format!("\n→ {} {}", c.name, clip_middle(&c.arguments, 1_500)));
                }
                s
            }
            Message::Tool { content, .. } if content == CLEARED => continue,
            Message::Tool { content, .. } => format!("[Result]\n{}", clip_middle(content, 1_500)),
        };
        parts.push(part);
    }
    let mut size: usize = parts.iter().map(|p| json_len(p) + 4).sum();
    // An earlier checkpoint comes first and stays; the steps right after it go.
    let first = usize::from(parts.first().is_some_and(|p| p.starts_with(CHECKPOINT_OPEN)));
    let mut dropped = 0usize;
    while size > max && parts.len() > first + 1 {
        size -= json_len(&parts.remove(first)) + 4;
        dropped += 1;
    }
    if dropped > 0 {
        parts.insert(first, format!("[{dropped} earlier message(s) left out]"));
    }
    let text = parts.join("\n\n");
    if text.len() > max { clip_middle(&text, max) } else { text }
}

/// One line about a conversation, for the log.
pub(crate) fn describe(conv: &Conversation) -> String {
    let last = conv.requests.last().map(|r| truncate_chars(r.trim(), 80)).unwrap_or_default();
    format!("{} messages, {} bytes, last request: {last:?}", conv.messages.len(), conv.wire_len())
}

#[cfg(test)]
mod tests {
    use super::super::message::ToolCall;
    use super::*;

    fn step(id: usize, size: usize) -> [Message; 2] {
        let cid = format!("c{id}");
        [
            Message::Assistant {
                content: None,
                tool_calls: vec![ToolCall { id: cid.clone(), name: "read".into(), arguments: "{}".into() }],
                reasoning_content: None,
            },
            Message::Tool { tool_call_id: cid, content: format!("{id}:{}", "x".repeat(size)) },
        ]
    }

    fn conversation(steps: usize, size: usize) -> Conversation {
        let mut c = Conversation::new("system".into());
        c.push_request("do it".into(), "do it".into());
        for i in 0..steps {
            c.messages.extend(step(i, size));
        }
        c
    }

    #[test]
    fn pruning_clears_old_output_and_never_the_unseen_step() {
        let mut c = conversation(20, 5_000);
        prune(&mut c, 50_000);
        let cleared = c.messages.iter().filter(|m| matches!(m, Message::Tool { content, .. } if content == CLEARED)).count();
        assert!(cleared >= 15, "{cleared}");
        assert!(matches!(c.messages.last(), Some(Message::Tool { content, .. }) if content.starts_with("19:")));
    }

    #[test]
    fn a_huge_new_result_is_shortened_not_dropped() {
        let mut c = conversation(1, 100_000);
        clip_unseen(&mut c, 20_000);
        let Some(Message::Tool { content, .. }) = c.messages.last() else { panic!() };
        assert!(content.starts_with("0:") && content.len() < 12_000, "{}", content.len());
    }

    #[test]
    fn the_tail_starts_at_a_whole_step() {
        let c = conversation(10, 1_000);
        for keep in [0, 1_500, 3_000, 100_000] {
            let i = tail_start(&c.messages, keep);
            assert!(!matches!(c.messages[i], Message::Tool { .. }), "keep {keep} starts at {i}");
            assert!(i <= newest_step(&c.messages));
        }
    }

    #[test]
    fn the_first_and_newest_requests_survive() {
        let all: Vec<String> = (0..50).map(|i| format!("request {i} {}", "y".repeat(300))).collect();
        let text = requests(&all, 2_000);
        assert!(text.contains("request 0 ") && text.contains("request 49 ") && !text.contains("request 10 "));
    }
}
