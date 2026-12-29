//! Live chat turns that outlive the browser connection.
//!
//! The agent writes every NDJSON event into a turn's replay buffer. The HTTP
//! response is only a subscriber: if the tab reloads (or the network drops),
//! the run keeps going and the student can attach again with
//! `/api/chat/turn/{id}` to replay what they missed and continue live.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

use crate::learner::{new_id, now};

/// How long a finished turn stays available for a late re-attach.
pub const KEEP_FINISHED: Duration = Duration::from_secs(120);

/// The part of a turn that is worth showing in the header while it runs. It lives on the
/// server, so reloading or opening a second tab shows the same "Thinking"/"Searching" state
/// without the browser having to reconstruct anything.
#[derive(Clone, Debug)]
pub struct Activity {
    pub phase: String,
    pub label: String,
    pub updated_at: i64,
}

pub struct Turn {
    pub id: String,
    pub username: String,
    pub thread_key: String,
    pub started: i64,
    state: Mutex<State>,
    activity: Mutex<Activity>,
    changed: watch::Sender<usize>,
    cancelled: AtomicBool,
    cancel: Notify,
}

struct State {
    events: Vec<Value>,
    finished_at: Option<Instant>,
}

impl Turn {
    fn new(id: String, username: String, thread_key: String) -> Arc<Self> {
        let (changed, _) = watch::channel(0);
        Arc::new(Self {
            id,
            username,
            thread_key,
            started: now(),
            state: Mutex::new(State {
                events: Vec::new(),
                finished_at: None,
            }),
            activity: Mutex::new(Activity {
                phase: "thinking".into(),
                label: "Thinking".into(),
                updated_at: now(),
            }),
            changed,
            cancelled: AtomicBool::new(false),
            cancel: Notify::new(),
        })
    }

    /// Update the server-owned activity label shown in the app header and activity row.
    pub fn set_activity(&self, phase: &str, label: impl Into<String>) {
        let mut activity = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        activity.phase = phase.to_string();
        activity.label = label.into();
        activity.updated_at = now();
    }

    pub fn activity_json(&self) -> Value {
        let activity = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "phase": activity.phase,
            "label": activity.label,
            "updatedAt": activity.updated_at,
        })
    }

    /// Append one event to the replay buffer. `false` means the student stopped the turn.
    pub fn emit(&self, mut event: Value) -> bool {
        if self.is_cancelled() {
            return false;
        }
        // A refusal by the usage meter arrives as plain text; give the stream's `error` event
        // its `code`, `metric`, `limit` and `resetsAt` back.
        crate::usage::annotate_error(&self.username, &mut event);
        let len = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.events.push(event);
            state.events.len()
        };
        self.changed.send_replace(len);
        true
    }

    pub fn finish(&self) {
        self.set_activity("idle", "");
        let len = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.finished_at.is_none() {
                state.finished_at = Some(Instant::now());
            }
            state.events.len()
        };
        self.changed.send_replace(len);
    }

    pub fn is_done(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finished_at
            .is_some()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel.notify_one();
    }

    /// Resolves once the student presses Stop (or immediately if they already did).
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.cancel.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    fn snapshot(&self, offset: usize) -> (Vec<Value>, bool) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let offset = offset.min(state.events.len());
        (state.events[offset..].to_vec(), state.finished_at.is_some())
    }

    /// An NDJSON response that replays from `offset`, then follows the turn live.
    pub fn response(self: &Arc<Self>, offset: usize) -> Response {
        let turn = self.clone();
        let (tx, rx) = mpsc::channel::<Result<axum::body::Bytes, Infallible>>(256);
        tokio::spawn(async move {
            let mut offset = offset;
            let mut changed = turn.changed.subscribe();
            let mut resumed = false;
            loop {
                let (events, done) = turn.snapshot(offset);
                offset += events.len();
                for event in events {
                    let mut line = event.to_string();
                    line.push('\n');
                    if tx.send(Ok(axum::body::Bytes::from(line))).await.is_err() {
                        return;
                    }
                }
                if done {
                    return;
                }
                if !resumed {
                    // Everything above was buffered; from here on it is live.
                    if tx
                        .send(Ok(axum::body::Bytes::from_static(
                            b"{\"type\":\"resume\"}\n",
                        )))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    resumed = true;
                }
                if changed.changed().await.is_err() {
                    return;
                }
            }
        });
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/x-ndjson")
            .header(header::CACHE_CONTROL, "no-cache")
            .header("x-chalk-turn", self.id.clone())
            .body(Body::from_stream(ReceiverStream::new(rx)))
            .expect("valid response")
    }
}

/// In-flight turns, one per student thread at a time.
#[derive(Default)]
pub struct Turns {
    map: Mutex<HashMap<String, Arc<Turn>>>,
}

impl Turns {
    /// Drop finished turns whose replay window has passed.
    pub fn sweep(&self) {
        purge_finished(&mut self.map.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Start a turn, or return the id of the running turn already using this thread.
    pub fn start(
        &self,
        username: &str,
        thread_key: &str,
        requested: Option<&str>,
    ) -> Result<Arc<Turn>, String> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        purge_finished(&mut map);
        if let Some(running) = map
            .values()
            .find(|t| t.username == username && t.thread_key == thread_key && !t.is_done())
        {
            return Err(running.id.clone());
        }
        let id = match requested {
            Some(id) if valid_id(id) && !map.contains_key(id) => id.to_string(),
            _ => new_id("turn"),
        };
        let turn = Turn::new(id.clone(), username.to_string(), thread_key.to_string());
        map.insert(id, turn.clone());
        Ok(turn)
    }

    /// The running turn for a thread, if any.
    pub fn active(&self, username: &str, thread_key: &str) -> Option<Arc<Turn>> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        purge_finished(&mut map);
        map.values()
            .find(|t| t.username == username && t.thread_key == thread_key && !t.is_done())
            .cloned()
    }

    /// A turn by id, scoped to its owner.
    pub fn get(&self, username: &str, id: &str) -> Option<Arc<Turn>> {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        purge_finished(&mut map);
        map.get(id).filter(|t| t.username == username).cloned()
    }
}

fn purge_finished(map: &mut HashMap<String, Arc<Turn>>) {
    map.retain(|_, turn| {
        let state = turn.state.lock().unwrap_or_else(|e| e.into_inner());
        match state.finished_at {
            Some(at) => at.elapsed() <= KEEP_FINISHED,
            None => true,
        }
    });
}

fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn one_live_turn_per_thread() {
        let turns = Turns::default();
        let first = turns.start("u", "general", None).unwrap();
        assert!(turns.start("u", "general", None).is_err());
        assert!(turns.start("u", "subject:x", None).is_ok());
        first.finish();
        assert!(turns.start("u", "general", None).is_ok());
    }

    #[test]
    fn events_replay_and_cancel_stops_emitting() {
        let turns = Turns::default();
        let turn = turns.start("u", "general", Some("turn_test_1234")).unwrap();
        assert_eq!(turn.id, "turn_test_1234");
        assert!(turn.emit(json!({ "type": "content", "text": "hi" })));
        let (events, done) = turn.snapshot(0);
        assert_eq!(events.len(), 1);
        assert!(!done);
        turn.cancel();
        assert!(turn.is_cancelled());
        assert!(!turn.emit(json!({ "type": "content", "text": "more" })));
        turn.finish();
        let (events, done) = turn.snapshot(1);
        assert!(events.is_empty());
        assert!(done);
    }

    #[tokio::test]
    async fn attach_replays_then_follows_live() {
        let turns = Turns::default();
        let turn = turns
            .start("u", "general", Some("turn_attach_1234"))
            .unwrap();
        turn.emit(json!({ "type": "content", "text": "first" }));
        let response = turn.response(0);
        let sender = turn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            sender.emit(json!({ "type": "content", "text": "second" }));
            sender.finish();
        });
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains("first"));
        assert_eq!(lines[1], "{\"type\":\"resume\"}");
        assert!(lines[2].contains("second"));
    }
}
