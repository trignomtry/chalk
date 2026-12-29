//! The conversation as the engine keeps it: messages, the person's own requests, and how big it is.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub(crate) enum Message {
    System { content: String },
    User { content: String },
    Assistant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
    },
    Tool { tool_call_id: String, content: String },
}

/// Bytes `s` takes inside a JSON document (escapes included, quotes not).
pub(crate) fn json_len(s: &str) -> usize {
    s.bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0x00..=0x1f => 6,
            _ => 1,
        })
        .sum()
}

impl Message {
    pub(crate) fn to_openai(&self) -> Value {
        match self {
            Message::System { content } => json!({ "role": "system", "content": content }),
            Message::User { content } => json!({ "role": "user", "content": content }),
            Message::Assistant { content, tool_calls, reasoning_content } => {
                let mut obj = serde_json::Map::new();
                obj.insert("role".into(), "assistant".into());
                obj.insert("content".into(), content.clone().map(Value::String).unwrap_or(Value::Null));
                if !tool_calls.is_empty() {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } }))
                        .collect();
                    obj.insert("tool_calls".into(), Value::Array(calls));
                }
                if let Some(r) = reasoning_content {
                    obj.insert("reasoning_content".into(), Value::String(r.clone()));
                }
                Value::Object(obj)
            }
            Message::Tool { tool_call_id, content } => json!({ "role": "tool", "tool_call_id": tool_call_id, "content": content }),
        }
    }

    /// Bytes this message adds to a request.
    pub(crate) fn wire_len(&self) -> usize {
        match self {
            Message::System { content } | Message::User { content } => 40 + json_len(content),
            Message::Tool { content, tool_call_id } => 60 + tool_call_id.len() + json_len(content),
            Message::Assistant { content, tool_calls, reasoning_content } => {
                60 + content.as_deref().map(json_len).unwrap_or(4)
                    + reasoning_content.as_deref().map(|r| json_len(r) + 24).unwrap_or(0)
                    + tool_calls.iter().map(|c| 80 + c.id.len() + c.name.len() + json_len(&c.arguments)).sum::<usize>()
            }
        }
    }
}

/// One conversation: the main agent's, or a helper's.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Conversation {
    pub messages: Vec<Message>,
    /// What the person (or, for a helper, the main agent) asked for, word for word. Compaction
    /// never summarizes these away.
    #[serde(default)]
    pub requests: Vec<String>,
    /// Prompt tokens of the latest answered request, and how many wire bytes that request had.
    #[serde(skip)]
    pub measured: Option<(u64, usize)>,
}

impl Conversation {
    pub(crate) fn new(system: String) -> Self {
        Conversation { messages: vec![Message::System { content: system }], requests: Vec::new(), measured: None }
    }

    /// Something the person asked for.
    pub(crate) fn push_request(&mut self, text: String, original: String) {
        self.requests.push(original);
        self.messages.push(Message::User { content: text });
    }

    /// Something the harness wants the model to know.
    pub(crate) fn push_update(&mut self, text: &str) {
        self.messages.push(Message::User { content: format!("<system-update>\n{text}\n</system-update>") });
    }

    pub(crate) fn wire_len(&self) -> usize {
        self.messages.iter().map(|m| m.wire_len() + 1).sum()
    }

    pub(crate) fn set_tool_result(&mut self, call_id: &str, text: String) {
        for m in self.messages.iter_mut().rev() {
            if let Message::Tool { tool_call_id, content } = m
                && tool_call_id == call_id
            {
                *content = text;
                return;
            }
        }
    }

    pub(crate) fn call_ids(&self) -> std::collections::HashSet<String> {
        self.messages
            .iter()
            .flat_map(|m| match m {
                Message::Assistant { tool_calls, .. } => tool_calls.iter().map(|c| c.id.clone()).collect(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// Make a loaded conversation valid again: every tool call has exactly one result right after
    /// it, no result stands alone, and no assistant message is empty. A model service refuses
    /// anything else, which would make the session impossible to continue.
    pub(crate) fn repair(&mut self) {
        let old = std::mem::take(&mut self.messages);
        let mut results: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for m in &old {
            if let Message::Tool { tool_call_id, content } = m {
                results.insert(tool_call_id.clone(), content.clone());
            }
        }
        for m in old {
            match m {
                Message::Tool { .. } => {}
                Message::Assistant { content, tool_calls, reasoning_content } => {
                    if tool_calls.is_empty() && content.as_deref().unwrap_or("").trim().is_empty() {
                        continue;
                    }
                    let ids: Vec<String> = tool_calls.iter().map(|c| c.id.clone()).collect();
                    self.messages.push(Message::Assistant { content, tool_calls, reasoning_content });
                    for id in ids {
                        let content = results.remove(&id).unwrap_or_else(|| INTERRUPTED_RESULT.to_string());
                        self.messages.push(Message::Tool { tool_call_id: id, content });
                    }
                }
                other => self.messages.push(other),
            }
        }
    }
}

pub(crate) const INTERRUPTED_RESULT: &str = "Tool call did not finish (the task was interrupted).";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_length_matches_the_serialized_message() {
        let messages = [
            Message::User { content: "a \"quoted\" line\nand \t a tab \u{1} é".into() },
            Message::Tool { tool_call_id: "call_1".into(), content: "x\\y".into() },
            Message::Assistant {
                content: Some("hi".into()),
                tool_calls: vec![ToolCall { id: "c".into(), name: "read".into(), arguments: "{\"path\":\"a\"}".into() }],
                reasoning_content: Some("because".into()),
            },
        ];
        for m in messages {
            let real = m.to_openai().to_string().len();
            assert!(m.wire_len() >= real - 5 && m.wire_len() <= real + 60, "{} vs {real}", m.wire_len());
        }
    }

    #[test]
    fn repair_pairs_every_call_with_one_result() {
        let call = |id: &str| ToolCall { id: id.into(), name: "read".into(), arguments: "{}".into() };
        let mut c = Conversation::new("s".into());
        c.messages.extend([
            Message::Tool { tool_call_id: "orphan".into(), content: "?".into() },
            Message::Assistant { content: None, tool_calls: vec![call("a"), call("b")], reasoning_content: None },
            Message::Tool { tool_call_id: "a".into(), content: "A".into() },
            Message::Assistant { content: None, tool_calls: vec![], reasoning_content: Some("x".into()) },
            Message::User { content: "go".into() },
        ]);
        c.repair();
        assert_eq!(c.messages.len(), 5);
        assert!(matches!(&c.messages[2], Message::Tool { tool_call_id, content } if tool_call_id == "a" && content == "A"));
        assert!(matches!(&c.messages[3], Message::Tool { tool_call_id, content } if tool_call_id == "b" && content == INTERRUPTED_RESULT));
    }
}
