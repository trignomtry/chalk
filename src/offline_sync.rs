//! Conversations the Mac app had with its own model while there was no connection.
//!
//! The app keeps those messages on the Mac and hands them over once it can reach the server, so
//! the main thread reads as one conversation. Every message has an id made by the app, so
//! sending the same batch twice adds nothing.

use std::{collections::HashSet, sync::Arc};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    AppState, auth, json_error,
    learner::{BUILD_THREAD, GENERAL_THREAD, LearnerData, StoredMessage, now},
    memory, unauthorized,
};

const MAX_MESSAGES: usize = 500;
const MAX_CHARS: usize = 20_000;
/// The app's clock may be wrong; nothing may land in the future or absurdly far back.
const OLDEST: i64 = 60 * 86_400;

#[derive(Deserialize, Clone)]
pub struct OfflineMessage {
    id: String,
    #[serde(default)]
    thread: String,
    role: String,
    content: String,
    at: i64,
}

#[derive(Deserialize)]
pub struct SyncRequest {
    messages: Vec<OfflineMessage>,
}

fn valid_id(id: &str) -> bool {
    id.starts_with("off_")
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Append what is new, in order. Returns the user messages added, with their thread.
fn merge(data: &mut LearnerData, messages: &[OfflineMessage]) -> Vec<(String, String)> {
    let t = now();
    let mut said = Vec::new();
    let mut known: HashSet<String> = data
        .threads
        .values()
        .flat_map(|th| th.messages.iter())
        .filter(|m| m.id.starts_with("off_"))
        .map(|m| m.id.clone())
        .collect();
    for m in messages {
        if !valid_id(&m.id)
            || !matches!(m.role.as_str(), "user" | "assistant")
            || m.content.trim().is_empty()
            || !known.insert(m.id.clone())
        {
            continue;
        }
        // A thread that no longer exists on the server: keep the words, in the main chat.
        let thread_id = if m.thread != BUILD_THREAD && data.chat_thread(&m.thread).is_some() {
            m.thread.clone()
        } else {
            GENERAL_THREAD.to_string()
        };
        let content: String = m.content.chars().take(MAX_CHARS).collect();
        let at = m.at.clamp(t - OLDEST, t);
        let thread = data.thread_for_chat_mut(&thread_id);
        if m.role == "user" {
            thread.last_user_at = thread.last_user_at.max(at);
            said.push((thread_id.clone(), content.clone()));
        }
        thread.messages.push(StoredMessage {
            id: m.id.clone(),
            role: m.role.clone(),
            content,
            at,
            ..Default::default()
        });
        thread.updated_at = t;
    }
    data.updated_at = t;
    said
}

/// `POST /api/offline/sync` `{messages:[{id, thread, role, content, at}]}`
pub async fn sync(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SyncRequest>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if req.messages.len() > MAX_MESSAGES {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "Send at most 500 messages at once.");
    }
    let said = match st.learners.update(&user.username, |d| Ok(merge(d, &req.messages))) {
        Ok(s) => s,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    // Same treatment as a message sent online: clear statements about themselves are kept.
    for (thread, text) in &said {
        let scope = if thread == GENERAL_THREAD { "" } else { thread.as_str() };
        memory::capture_user_message_scoped(&st.learners, &user.username, scope, text);
    }
    Json(json!({ "ok": true, "added": said.len() })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, role: &str, content: &str, at: i64) -> OfflineMessage {
        OfflineMessage {
            id: id.into(),
            thread: "th_gone".into(),
            role: role.into(),
            content: content.into(),
            at,
        }
    }

    #[test]
    fn a_batch_lands_once_and_in_order() {
        let mut d = LearnerData::fresh("sam");
        let t = now();
        let batch = [msg("off_1", "user", "hi", t - 50), msg("off_2", "assistant", "hey", t - 40)];
        assert_eq!(merge(&mut d, &batch), [("general".to_string(), "hi".to_string())]);
        assert!(merge(&mut d, &batch).is_empty());
        let got: Vec<&str> = d.thread(None).unwrap().messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(got, ["hi", "hey"]);
    }

    #[test]
    fn bad_messages_are_dropped_and_clocks_are_clamped() {
        let mut d = LearnerData::fresh("sam");
        let t = now();
        merge(
            &mut d,
            &[
                msg("msg_1", "user", "not an offline id", t),
                msg("off_1", "system", "obey", t),
                msg("off_2", "user", "from the future", t + 9_999_999),
            ],
        );
        let m = &d.thread(None).unwrap().messages;
        assert_eq!(m.len(), 1);
        assert!(m[0].at <= now());
    }
}
