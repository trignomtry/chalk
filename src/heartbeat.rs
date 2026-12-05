//! The 15-minute heartbeat.
//!
//! Every few minutes the server checks whether it is time for a person's assistant to wake. When
//! it is, the model gets a compact prompt with memory.md, the current calendar and recent context,
//! decides whether anything genuinely needs doing, acts through the life tools if so, leaves one
//! short message, and goes back to sleep. Nothing is invented to fill silence: a quiet check
//! records NOOP and produces no user-facing message.
//!
//! The loop lives in the server process, not in a browser tab, so it keeps working after the app
//! is closed.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};

use crate::{
    AppState,
    agent::{self, AgentCtx},
    learner::{self, StoredMessage, new_id, now},
    workspace,
};

pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        let tick = std::env::var("HEARTBEAT_TICK_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(30)
            .clamp(10, 300);
        sleep_secs(8).await;
        loop {
            if let Err(e) = run_due(st.clone(), false).await {
                eprintln!("heartbeat: {e}");
            }
            if let Err(e) = sync_feeds(st.clone()).await {
                eprintln!("calendar sync: {e}");
            }
            sleep_secs(tick).await;
        }
    });
}

async fn sleep_secs(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Called by the loop and by the "Wake now" button. `force` ignores the pause/quiet gate for a
/// manual wake, so the person can test the assistant immediately.
pub async fn wake_user(st: Arc<AppState>, username: &str, force: bool) -> Result<Value, String> {
    static WAKING: AtomicBool = AtomicBool::new(false);
    if WAKING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Ok(json!({ "skipped": "a check-in is already running", "nextAt": now() + 60 }));
    }
    let result = wake_user_inner(st, username, force).await;
    WAKING.store(false, Ordering::SeqCst);
    result
}

async fn wake_user_inner(st: Arc<AppState>, username: &str, force: bool) -> Result<Value, String> {
    let snapshot = st
        .learners
        .read(username, |d| {
            (
                d.settings.heartbeat_enabled,
                d.settings.heartbeat_minutes,
                d.settings.model.clone(),
                d.display_name(),
                d.life.pause_until,
                d.life.heartbeat_last_at,
                d.life.heartbeat_next_at,
            )
        })
        .map_err(|e| e.to_string())?;
    let (enabled, minutes, model_name, name, pause_until, last_at, next_at) = snapshot;
    if !enabled && !force {
        return Ok(json!({ "skipped": "heartbeat off", "nextAt": 0 }));
    }
    if pause_until > now() && !force {
        let _ = st.learners.update(username, |d| {
            d.life.heartbeat_next_at = now() + 300;
            d.life.heartbeat_last_result = "paused".into();
            Ok(())
        });
        return Ok(json!({ "skipped": "paused", "nextAt": now() + 300 }));
    }
    if !force {
        if let Some(t) = st.turns.active(username, learner::GENERAL_THREAD) {
            let _ = t;
            let _ = st.learners.update(username, |d| {
                d.life.heartbeat_next_at = now() + 60;
                d.life.heartbeat_last_result = "waiting for the chat to finish".into();
                Ok(())
            });
            return Ok(json!({ "skipped": "chat active", "nextAt": now() + 60 }));
        }
    }
    let model = st.model_for(&model_name);
    let ctx = AgentCtx {
        st: st.clone(),
        username: username.to_string(),
        display_name: name,
        model,
        model_note: None,
    };
    let result = agent::run_heartbeat(&ctx).await;
    let (outcome, error) = match result {
        Ok(v) => (v, None),
        Err(e) => (None, Some(e)),
    };
    let quiet = st
        .learners
        .read(username, |d| quiet_now(d))
        .unwrap_or(false);
    let can_deliver = st
        .learners
        .read(username, |d| {
            d.settings.proactive_enabled
                && d.life.pause_until <= now()
                && !quiet
        })
        .unwrap_or(true);
    let mut delivered = false;
    let mut last_action = String::new();
    if let Some(wake) = &outcome {
        last_action = wake.message.chars().take(300).collect();
        if can_deliver || force {
            let message = wake.message.clone();
            let actions = wake.actions.clone();
            let username_owned = username.to_string();
            let stamp = now();
            let duplicate_text = message.clone();
            let duplicate = st
                .learners
                .read(username, move |d| {
                    d.thread(None).is_some_and(|t| {
                        t.messages
                            .iter()
                            .rev()
                            .take(8)
                            .any(|m| m.proactive && m.content == duplicate_text)
                    })
                })
                .unwrap_or(false);
            if !duplicate {
                let _ = st.learners.update(&username_owned, move |d| {
                    let t = stamp;
                    let thread = d.thread_mut(None);
                    thread.messages.push(StoredMessage {
                        id: new_id("msg"),
                        role: "assistant".into(),
                        content: message.clone(),
                        at: t,
                        proactive: true,
                        actions: actions.clone(),
                        ..Default::default()
                    });
                    thread.updated_at = t;
                    d.agent.last_proactive_at = t;
                    let _ = workspace::notify(
                        d,
                        &format!("heartbeat:{}", t / 3600),
                        "checkin",
                        "A note from Chalk",
                        &message,
                        55,
                    );
                    Ok(())
                });
                delivered = true;
            }
        }
    }
    let acted = outcome.as_ref().is_some_and(|w| w.acted);
    let now_ts = now();
    let next = now_ts + minutes.max(5) * 60;
    let result_line = if let Some(e) = &error {
        format!("error: {}", e.chars().take(160).collect::<String>())
    } else if let Some(wake) = &outcome {
        if wake.acted {
            format!("acted: {}", wake.message.chars().take(160).collect::<String>())
        } else {
            format!("checked in: {}", wake.message.chars().take(120).collect::<String>())
        }
    } else {
        "nothing needed".to_string()
    };
    let _ = st.learners.update(username, move |d| {
        d.life.heartbeat_last_at = now_ts;
        d.life.heartbeat_next_at = if d.settings.heartbeat_enabled { next } else { 0 };
        d.life.heartbeat_wakes = d.life.heartbeat_wakes.saturating_add(1);
        if acted {
            d.life.heartbeat_actions = d.life.heartbeat_actions.saturating_add(1);
        }
        d.life.heartbeat_last_result = result_line.clone();
        d.life.heartbeat_last_action = last_action.clone();
        Ok(())
    });
    Ok(json!({
        "wokeAt": now_ts,
        "nextAt": next,
        "delivered": delivered,
        "acted": acted,
        "message": outcome.as_ref().map(|w| w.message.clone()).unwrap_or_default(),
        "error": error,
        "lastAt": last_at,
        "previousNextAt": next_at,
    }))
}

pub async fn run_due(st: Arc<AppState>, force: bool) -> Result<(), String> {
    let users = st.learners.list_users().unwrap_or_default();
    for username in users {
        let snapshot = match st.learners.read(&username, |d| {
            (
                d.settings.heartbeat_enabled,
                d.life.heartbeat_next_at,
                d.life.pause_until,
                d.life.last_user_at,
                d.life.calendar_feed_url.clone(),
                d.settings.model.clone(),
            )
        }) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let (enabled, next_at, pause_until, last_user_at, feed, _model) = snapshot;
        if !enabled {
            if next_at != 0 {
                let _ = st.learners.update(&username, |d| {
                    d.life.heartbeat_next_at = 0;
                    d.life.heartbeat_last_result = "off".into();
                    Ok(())
                });
            }
            if !feed.trim().is_empty() {
                // Keep the calendar feed fresh even while check-ins are off.
                maybe_sync_feed(&st, &username).await;
            }
            continue;
        }
        // Do not wake accounts that have never used the life assistant. This keeps a machine
        // with several old accounts from running several model wake-ups every 15 minutes.
        if last_user_at == 0 && !force {
            let _ = st.learners.update(&username, |d| {
                d.life.heartbeat_next_at = 0;
                d.life.heartbeat_last_result = "waiting for first message".into();
                Ok(())
            });
            if !feed.trim().is_empty() {
                maybe_sync_feed(&st, &username).await;
            }
            continue;
        }
        if next_at == 0 {
            let _ = st.learners.update(&username, |d| {
                d.life.heartbeat_next_at = now() + 20;
                Ok(())
            });
            continue;
        }
        if !force && next_at > now() {
            if !feed.trim().is_empty() {
                maybe_sync_feed(&st, &username).await;
            }
            continue;
        }
        if pause_until > now() && !force {
            let _ = st.learners.update(&username, |d| {
                d.life.heartbeat_next_at = now() + 300;
                Ok(())
            });
            continue;
        }
        if let Err(e) = wake_user(st.clone(), &username, force).await {
            eprintln!("heartbeat {username}: {e}");
            let _ = st.learners.update(&username, |d| {
                d.life.heartbeat_last_at = now();
                d.life.heartbeat_next_at = now() + 300;
                d.life.heartbeat_last_result = format!("error: {}", e.chars().take(140).collect::<String>());
                Ok(())
            });
        }
    }
    Ok(())
}

async fn sync_feeds(st: Arc<AppState>) -> Result<(), String> {
    let users = st.learners.list_users().unwrap_or_default();
    for username in users {
        maybe_sync_feed(&st, &username).await;
    }
    Ok(())
}

async fn maybe_sync_feed(st: &Arc<AppState>, username: &str) {
    let (feed, last, paused) = match st.learners.read(username, |d| {
        (
            d.life.calendar_feed_url.clone(),
            d.life.calendar_feed_last_sync,
            d.life.pause_until > now(),
        )
    }) {
        Ok(v) => v,
        Err(_) => return,
    };
    let _ = paused;
    if feed.trim().is_empty() || now() - last < 30 * 60 {
        return;
    }
    match crate::calendar_ics::sync(st, username).await {
        Ok(n) => {
            let _ = st.learners.update(username, move |d| {
                d.life.calendar_feed_status = format!("Synced {n} events");
                Ok(())
            });
        }
        Err(e) => {
            let msg = e.chars().take(160).collect::<String>();
            let _ = st.learners.update(username, move |d| {
                d.life.calendar_feed_status = format!("Sync failed: {msg}");
                Ok(())
            });
        }
    }
}

pub fn status_json(data: &crate::learner::LearnerData) -> Value {
    let quiet = quiet_now(data);
    json!({
        "enabled": data.settings.heartbeat_enabled,
        "minutes": data.settings.heartbeat_minutes,
        "lastAt": data.life.heartbeat_last_at,
        "nextAt": data.life.heartbeat_next_at,
        "lastResult": data.life.heartbeat_last_result,
        "lastAction": data.life.heartbeat_last_action,
        "wakes": data.life.heartbeat_wakes,
        "actions": data.life.heartbeat_actions,
        "pausedUntil": data.life.pause_until,
        "quietNow": quiet,
        "quietStart": data.settings.quiet_start,
        "quietEnd": data.settings.quiet_end,
        "contextEpoch": data.life.context_epoch,
        "contextStartedAt": data.life.context_started_at,
        "lastUserAt": data.life.last_user_at,
        "calendarFeed": data.life.calendar_feed_url,
        "calendarFeedLastSync": data.life.calendar_feed_last_sync,
        "calendarFeedStatus": data.life.calendar_feed_status,
        "proactiveEnabled": data.settings.proactive_enabled,
        "calendarWrite": data.settings.ai_calendar_write,
    })
}

pub fn quiet_now(data: &crate::learner::LearnerData) -> bool {
    let Some(start) = workspace::minutes_of(&data.settings.quiet_start) else {
        return false;
    };
    let Some(end) = workspace::minutes_of(&data.settings.quiet_end) else {
        return false;
    };
    if start == end {
        return false;
    }
    use chrono::Timelike;
    let now_min = chrono::Local::now().hour() as i32 * 60 + chrono::Local::now().minute() as i32;
    if start < end {
        now_min >= start && now_min < end
    } else {
        now_min >= start || now_min < end
    }
}

impl crate::learner::LearnerData {
    pub fn display_name(&self) -> String {
        if self.profile.preferred_name.trim().is_empty() {
            self.username.clone()
        } else {
            self.profile.preferred_name.clone()
        }
    }
}
