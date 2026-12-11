//! The internal heartbeat.
//!
//! The heartbeat is event-driven, not a fixed timer. It stays asleep until a deterministic
//! condition says a wake is worthwhile — a check the model scheduled for itself, a calendar
//! item coming due, or new conversation to review — and the model's last act before sleeping
//! can be to schedule its next check (`schedule_next_check`). When it does wake, the model gets
//! a compact prompt with memory, the current calendar and recent context, saves new durable
//! facts, decides whether anything genuinely needs doing, acts through the life tools if so,
//! schedules its next check if anything should be re-examined later, and goes back to sleep.
//! The model's prose is an internal activity-log summary, never a chat message; a note
//! reaches the person only through the `notify_user` tool.
//!
//! The same loop also runs due follow-ups the model scheduled for itself (reminders, checks and
//! repeating tasks). Both live in the server process, not in a browser tab, so they keep working
//! after the app is closed.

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
    learner::{self, ScheduledTask, StoredMessage, new_id, now},
    workspace,
};

pub fn spawn(st: Arc<AppState>) {
    // Due follow-ups (including scheduled browser sub-agents) have their own clock so a slow
    // heartbeat model wake can never hold them up.
    let followup_st = st.clone();
    tokio::spawn(async move {
        sleep_secs(8).await;
        loop {
            if let Err(e) = run_due_followups(followup_st.clone()).await {
                eprintln!("follow-up: {e}");
            }
            sleep_secs(10).await;
        }
    });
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

static WAKING: AtomicBool = AtomicBool::new(false);

/// One model wake at a time. The app is single-person in practice, and serializing also
/// prevents a heartbeat and a due follow-up from racing each other.
struct WakeGuard;

impl Drop for WakeGuard {
    fn drop(&mut self) {
        WAKING.store(false, Ordering::SeqCst);
    }
}

fn begin_wake() -> Option<WakeGuard> {
    WAKING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| WakeGuard)
}

/// Called by the loop and by the "Wake now" button. `force` ignores the pause/quiet gate for a
/// manual wake, so the person can test the assistant immediately.
pub async fn wake_user(st: Arc<AppState>, username: &str, force: bool) -> Result<Value, String> {
    let Some(_guard) = begin_wake() else {
        return Ok(json!({ "skipped": "a heartbeat is already running", "nextAt": now() + 60 }));
    };
    wake_user_inner(st, username, force).await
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
                d.life.heartbeat_next_check_at,
                d.life.heartbeat_next_check_reason.clone(),
            )
        })
        .map_err(|e| e.to_string())?;
    let (enabled, _minutes, model_name, name, pause_until, last_at, next_at, next_check_at, next_check_reason) = snapshot;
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
    let model = st.model_for_operation(username, crate::routing::Operation::Heartbeat, &model_name);
    let ctx = AgentCtx {
        st: st.clone(),
        username: username.to_string(),
        display_name: name,
        thread_id: learner::GENERAL_THREAD.to_string(),
        model,
        model_note: None,
        voice: false,
    };
    let quiet = st
        .learners
        .read(username, |d| quiet_now(d))
        .unwrap_or(false);
    let can_deliver = st
        .learners
        .read(username, |d| {
            d.settings.proactive_enabled && d.life.pause_until <= now() && !quiet
        })
        .unwrap_or(true);
    // A scheduled check that has come due is consumed now (and its reason handed to the
    // model); the model may schedule the next one during this wake. A forced manual
    // wake leaves a future schedule untouched.
    let due_check_reason: Option<String> =
        if !force && next_check_at > 0 && next_check_at <= now() {
            let _ = st.learners.update(username, |d| {
                d.life.heartbeat_next_check_at = 0;
                d.life.heartbeat_next_check_reason = String::new();
                Ok(())
            });
            Some(next_check_reason.clone())
        } else {
            None
        };
    // If proactive notes are off (or it is quiet), do not even offer the notify tool.
    let result = agent::run_heartbeat(&ctx, can_deliver || force, due_check_reason.as_deref()).await;
    let (outcome, error) = match result {
        Ok(v) => (v, None),
        Err(e) => (None, Some(e)),
    };
    let mut last_action = String::new();
    let mut delivered = false;
    if let Some(wake) = &outcome {
        // The wake's text is an internal summary. It is only ever stashed in the activity log;
        // the person sees a note only when the model explicitly called `notify_user`.
        last_action = wake.message.chars().take(300).collect();
        if let Some(note) = &wake.notify
            && (can_deliver || force)
        {
            delivered = deliver_proactive(&st, username, note, note_actions(&wake.actions)).await;
        }
        if delivered {
            last_action.push_str(" · note delivered");
        }
    }
    let acted = outcome.as_ref().is_some_and(|w| w.acted);
    // An idle wake (nothing done, nothing sent) grows the backoff; a wake where the
    // model acted — including scheduling its next check — resets it.
    let idle = outcome
        .as_ref()
        .map(|w| !w.acted && w.notify.is_none() && looks_noop(&w.message))
        .unwrap_or(true);
    let now_ts = now();
    let result_line = if let Some(e) = &error {
        format!("error: {}", e.chars().take(160).collect::<String>())
    } else if let Some(wake) = &outcome {
        let summary = wake.message.chars().take(160).collect::<String>();
        if summary.trim().is_empty() {
            "did some background work".to_string()
        } else {
            format!("internal: {}", summary.trim())
        }
    } else {
        "quiet".to_string()
    };
    let _ = st.learners.update(username, move |d| {
        d.life.heartbeat_last_at = now_ts;
        if idle {
            d.life.heartbeat_idle_streak = d.life.heartbeat_idle_streak.saturating_add(1);
        } else {
            d.life.heartbeat_idle_streak = 0;
        }
        // Sleep until the earliest real reason to wake: a check the model scheduled
        // during this wake, an hour before the next timed calendar item, or the
        // idle backoff interval.
        d.life.heartbeat_next_at = if d.settings.heartbeat_enabled {
            compute_next_wake(d, now_ts)
        } else {
            0
        };
        d.life.heartbeat_wakes = d.life.heartbeat_wakes.saturating_add(1);
        if acted {
            d.life.heartbeat_actions = d.life.heartbeat_actions.saturating_add(1);
        }
        d.life.heartbeat_last_result = result_line.clone();
        d.life.heartbeat_last_action = last_action.clone();
        Ok(())
    });
    let next = st
        .learners
        .read(username, |d| d.life.heartbeat_next_at)
        .unwrap_or(0);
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

/// A proactive note shows only artifacts that help the person act on it. Background memory
/// updates are internal bookkeeping, not part of the note.
fn note_actions(actions: &[Value]) -> Vec<Value> {
    actions
        .iter()
        .filter(|action| match action["type"].as_str() {
            Some("sources") => true,
            Some("artifact") => action["kind"].as_str() != Some("memory"),
            _ => false,
        })
        .cloned()
        .collect()
}

pub(crate) async fn deliver_proactive(
    st: &Arc<AppState>,
    username: &str,
    message: &str,
    actions: Vec<Value>,
) -> bool {
    let username_owned = username.to_string();
    let stamp = now();
    let duplicate_text = message.to_string();
    let cutoff = stamp - 6 * 3600;
    let duplicate = st
        .learners
        .read(username, move |d| {
            d.thread(None).is_some_and(|t| {
                t.messages
                    .iter()
                    .rev()
                    .take(12)
                    .any(|m| m.proactive && m.content == duplicate_text && m.at >= cutoff)
            })
        })
        .unwrap_or(false);
    if duplicate {
        return false;
    }
    let message_owned = message.to_string();
    let delivered = st
        .learners
        .update(&username_owned, move |d| {
            let t = stamp;
            let thread = d.thread_mut(None);
            thread.messages.push(StoredMessage {
                id: new_id("msg"),
                role: "assistant".into(),
                content: message_owned.clone(),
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
                "heartbeat",
                "A note from Chalk",
                &message_owned,
                55,
            );
            Ok(())
        })
        .is_ok();
    if delivered {
        // The phone does no background work of its own: this one APNs alert is the entire
        // wake-up path. If push isn't configured or no phone is registered, it is a no-op.
        let st = st.clone();
        let username = username.to_string();
        let note = message.to_string();
        tokio::spawn(async move {
            st.push.send(&st.http, &username, "Chalk", &note).await;
        });
    }
    delivered
}

pub async fn run_due(st: Arc<AppState>, force: bool) -> Result<(), String> {
    let users = st.learners.list_users().unwrap_or_default();
    for username in users {
        let snapshot = match st.learners.read(&username, |d| {
            let t = now();
            (
                d.settings.heartbeat_enabled,
                d.life.heartbeat_next_at,
                d.life.pause_until,
                d.life.last_user_at,
                d.life.calendar_feed_url.clone(),
                wake_reason(d, t),
                compute_next_wake(d, t),
            )
        }) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let (enabled, next_at, pause_until, last_user_at, feed, reason, idle_next) = snapshot;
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
            let _ = st.learners.update(&username, move |d| {
                d.life.heartbeat_next_at = idle_next;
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
        if !force && reason.is_none() {
            // The due time arrived but nothing has changed: no new messages, nothing
            // due on the calendar, no scheduled check. Stay asleep until the next
            // real reason to wake — without spending a model call.
            let _ = st.learners.update(&username, move |d| {
                d.life.heartbeat_next_at = idle_next;
                Ok(())
            });
            continue;
        }
        if let Err(e) = wake_user(st.clone(), &username, force).await {
            eprintln!("heartbeat {username}: {e}");
            let _ = st.learners.update(&username, |d| {
                d.life.heartbeat_last_at = now();
                d.life.heartbeat_next_at = now() + 300;
                d.life.heartbeat_last_result =
                    format!("error: {}", e.chars().take(140).collect::<String>());
                Ok(())
            });
        }
    }
    Ok(())
}

async fn run_due_followups(st: Arc<AppState>) -> Result<(), String> {
    let users = st.learners.list_users().unwrap_or_default();
    for username in users {
        let due = match st.learners.read(&username, |d| {
            if d.life.pause_until > now() {
                return None;
            }
            d.scheduled_tasks
                .iter()
                .filter(|t| t.at > 0 && t.at <= now())
                .min_by_key(|t| t.at)
                .cloned()
        }) {
            Ok(Some(task)) => task,
            Ok(None) => continue,
            Err(_) => continue,
        };
        if st
            .turns
            .active(&username, learner::GENERAL_THREAD)
            .is_some()
        {
            continue;
        }
        if due.kind == "browser" {
            if let Err(e) = crate::browser::run_scheduled(st.clone(), username.clone(), due).await {
                eprintln!("browser follow-up {username}: {e}");
            }
            continue;
        }
        if let Err(e) = wake_followup(st.clone(), &username, due).await {
            eprintln!("follow-up {username}: {e}");
        }
    }
    Ok(())
}

async fn wake_followup(
    st: Arc<AppState>,
    username: &str,
    task: ScheduledTask,
) -> Result<(), String> {
    let Some(_guard) = begin_wake() else {
        return Ok(());
    };
    if st.turns.active(username, learner::GENERAL_THREAD).is_some() {
        return Ok(());
    }
    let (model_name, name) = st
        .learners
        .read(username, |d| (d.settings.model.clone(), d.display_name()))
        .map_err(|e| e.to_string())?;
    let model = st.model_for_operation(username, crate::routing::Operation::Heartbeat, &model_name);
    let ctx = AgentCtx {
        st: st.clone(),
        username: username.to_string(),
        display_name: name,
        thread_id: learner::GENERAL_THREAD.to_string(),
        model,
        model_note: None,
        voice: false,
    };
    let quiet = st
        .learners
        .read(username, |d| quiet_now(d))
        .unwrap_or(false);
    let can_deliver = st
        .learners
        .read(username, |d| {
            d.settings.proactive_enabled && d.life.pause_until <= now() && !quiet
        })
        .unwrap_or(true);
    let result = agent::run_followup(&ctx, &task.prompt, task.notify && can_deliver).await;
    let (outcome, error) = match result {
        Ok(v) => (v, None),
        Err(e) => (None, Some(e)),
    };
    if can_deliver
        && let Some(wake) = &outcome
        && let Some(note) = &wake.notify
    {
        let _ = deliver_proactive(&st, username, note, note_actions(&wake.actions)).await;
    }
    let now_ts = now();
    let id = task.id.clone();
    let recurrence = task.recurrence.clone();
    let failed = error.is_some();
    let result_line = if let Some(e) = &error {
        format!(
            "follow-up error: {}",
            e.chars().take(140).collect::<String>()
        )
    } else if let Some(wake) = &outcome {
        format!(
            "follow-up: {}",
            wake.message.chars().take(140).collect::<String>()
        )
    } else {
        format!(
            "follow-up: {}",
            task.prompt.chars().take(140).collect::<String>()
        )
    };
    let _ = st.learners.update(username, move |d| {
        if let Some(index) = d.scheduled_tasks.iter().position(|t| t.id == id) {
            if failed {
                d.scheduled_tasks[index].at = now_ts + 300;
            } else {
                d.scheduled_tasks[index].last_run_at = now_ts;
                d.scheduled_tasks[index].runs = d.scheduled_tasks[index].runs.saturating_add(1);
                match learner::next_occurrence(now_ts, &recurrence) {
                    Some(next) => d.scheduled_tasks[index].at = next,
                    None => {
                        d.scheduled_tasks.remove(index);
                    }
                }
            }
        }
        // Do not immediately run a regular heartbeat in the same tick.
        d.life.heartbeat_next_at = now_ts + 60;
        d.life.heartbeat_last_result = result_line;
        Ok(())
    });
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

// ---- event-driven scheduling ------------------------------------------------------------
//
// The heartbeat no longer wakes on a fixed timer. It stays asleep until one of these
// deterministic conditions says a model wake is worthwhile (`wake_reason`):
//   * a check the model scheduled for itself comes due (`schedule_next_check`),
//   * a calendar item is overdue or starting within the hour,
//   * new conversation arrived since the last wake (to capture durable facts).
// Otherwise the due tick simply reschedules (`compute_next_wake`) and no model call is
// made. The next wake time is the earliest of: the scheduled check, one hour before the
// next timed calendar item, the end of quiet hours (when new messages are waiting), or
// the idle interval — the configured base interval doubling per idle wake, capped at
// two hours. During quiet hours only the calendar condition wakes the model (silently);
// everything else waits for quiet hours to end.

fn in_quiet_minutes(current: i32, start: i32, end: i32) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        current >= start && current < end
    } else {
        current >= start || current < end
    }
}

pub(crate) fn quiet_now_at(data: &crate::learner::LearnerData, ts: i64) -> bool {
    use chrono::{TimeZone, Timelike};
    let (Some(start), Some(end)) = (
        workspace::minutes_of(&data.settings.quiet_start),
        workspace::minutes_of(&data.settings.quiet_end),
    ) else {
        return false;
    };
    let tz = learner::tz_offset(data);
    let Some(dt) = tz.timestamp_opt(ts, 0).single() else {
        return false;
    };
    in_quiet_minutes(dt.hour() as i32 * 60 + dt.minute() as i32, start, end)
}

/// The next moment quiet hours end, strictly after `ts`.
fn quiet_end_ts(data: &crate::learner::LearnerData, ts: i64) -> i64 {
    use chrono::TimeZone;
    let Some(end) = workspace::minutes_of(&data.settings.quiet_end) else {
        return ts + 3600;
    };
    let tz = learner::tz_offset(data);
    let Some(dt) = tz.timestamp_opt(ts, 0).single() else {
        return ts + 3600;
    };
    let mut cand = dt
        .date_naive()
        .and_hms_opt((end / 60) as u32, (end % 60) as u32, 0)
        .and_then(|naive| tz.from_local_datetime(&naive).single())
        .map(|d| d.timestamp())
        .unwrap_or(ts + 3600);
    if cand <= ts {
        cand += 24 * 3600;
    }
    cand.max(ts + 60)
}

fn has_new_messages(data: &crate::learner::LearnerData, since: i64) -> bool {
    match data.thread(None) {
        Some(thread) => thread.messages.iter().any(|m| {
            m.at > since
                && (m.role == "user" || m.role == "assistant")
                && !m.proactive
                && !m.content.trim().is_empty()
        }),
        None => false,
    }
}

/// The next timed (non-all-day, not completed) calendar occurrence after `from`.
fn next_timed_event_ts(data: &crate::learner::LearnerData, from: i64) -> Option<i64> {
    use chrono::TimeZone;
    let tz = learner::tz_offset(data);
    let today = learner::today_for(data);
    let tomorrow = learner::add_days(&today, 1);
    let mut best: Option<i64> = None;
    for event in &data.events {
        if event.completed {
            continue;
        }
        let Some(start) = event.start_time.as_deref() else {
            continue;
        };
        let Some(mins) = workspace::minutes_of(start) else {
            continue;
        };
        for date in learner::expand_dates(event, &today, &tomorrow) {
            let Some(d) = learner::parse_date(&date) else {
                continue;
            };
            let Some(naive) = d.and_hms_opt((mins / 60) as u32, (mins % 60) as u32, 0) else {
                continue;
            };
            let Some(cand) = tz.from_local_datetime(&naive).earliest().map(|x| x.timestamp()) else {
                continue;
            };
            if cand > from && best.is_none_or(|b| cand < b) {
                best = Some(cand);
            }
        }
    }
    best
}

/// Something on the clock needs attention: an overdue task/deadline/reminder, or a timed
/// item starting within the hour (or just started). This is the deterministic core of the
/// old heartbeat due-window check.
fn calendar_urgent_reason(data: &crate::learner::LearnerData, ts: i64) -> Option<String> {
    let today = learner::today_for(data);
    if data.events.iter().any(|e| {
        !e.completed
            && e.date < today
            && matches!(e.kind.as_str(), "task" | "deadline" | "reminder")
    }) {
        return Some("overdue tasks are on the calendar".to_string());
    }
    if let Some(t) = next_timed_event_ts(data, ts - 900) {
        if t <= ts + 3600 {
            return Some("a calendar item is starting soon".to_string());
        }
    }
    None
}

/// Why the model should wake now, or `None` to stay asleep. See the module note above.
pub(crate) fn wake_reason(data: &crate::learner::LearnerData, ts: i64) -> Option<String> {
    let life = &data.life;
    if quiet_now_at(data, ts) {
        // Overnight only a genuinely time-sensitive calendar item wakes the model
        // (silently; delivery is already suppressed). New messages and scheduled
        // checks wait for quiet hours to end.
        return calendar_urgent_reason(data, ts)
            .map(|r| format!("{r} (quiet hours: act silently)"));
    }
    if life.heartbeat_next_check_at > 0 && life.heartbeat_next_check_at <= ts {
        let reason = life.heartbeat_next_check_reason.trim();
        return Some(if reason.is_empty() {
            "scheduled check".to_string()
        } else {
            format!("scheduled check: {reason}")
        });
    }
    if let Some(r) = calendar_urgent_reason(data, ts) {
        return Some(r);
    }
    if has_new_messages(data, life.heartbeat_last_at) {
        return Some("new conversation to review".to_string());
    }
    None
}

/// The idle fallback interval: the configured base interval doubling per consecutive
/// idle wake, capped at two hours.
pub(crate) fn idle_interval_secs(data: &crate::learner::LearnerData) -> i64 {
    let base = data.settings.heartbeat_minutes.clamp(5, 120) * 60;
    let shift = data.life.heartbeat_idle_streak.min(4);
    (base << shift).min(120 * 60)
}

/// When the heartbeat should next come due, given everything currently known. Always in
/// the future relative to `ts`.
pub(crate) fn compute_next_wake(data: &crate::learner::LearnerData, ts: i64) -> i64 {
    let life = &data.life;
    let mut best: Option<i64> = None;
    let mut consider = |cand: i64| {
        if cand > ts && best.is_none_or(|b| cand < b) {
            best = Some(cand);
        }
    };
    if life.heartbeat_next_check_at > ts {
        let at = life.heartbeat_next_check_at;
        if quiet_now_at(data, at) {
            // A check landing inside quiet hours is deferred to quiet end. Anything
            // that must run at an exact time belongs in a follow-up, whose own loop
            // is not deferred.
            consider(quiet_end_ts(data, ts));
        } else {
            consider(at);
        }
    }
    if let Some(t) = next_timed_event_ts(data, ts) {
        // Wake an hour before the item: the model's cue to prepare, remind, or check.
        consider(t - 3600);
    }
    if quiet_now_at(data, ts) && has_new_messages(data, life.heartbeat_last_at) {
        consider(quiet_end_ts(data, ts));
    }
    best.unwrap_or_else(|| ts + idle_interval_secs(data))
}

fn looks_noop(text: &str) -> bool {
    let low = text.trim().to_ascii_lowercase();
    let low = low.trim_matches(|c: char| !c.is_alphanumeric() && c != ' ');
    low.is_empty()
        || low == "noop"
        || low.starts_with("nothing")
        || low.starts_with("all clear")
        || low.starts_with("no action")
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
        "nextCheckAt": data.life.heartbeat_next_check_at,
        "nextCheckReason": data.life.heartbeat_next_check_reason,
        "idleStreak": data.life.heartbeat_idle_streak,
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
    quiet_now_at(data, now())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{CalendarEvent, LearnerData, StoredMessage};

    /// A learner with quiet hours disabled (start == end) and a wake an hour ago, so
    /// the gate's behavior depends only on what each test arranges.
    fn base_data() -> LearnerData {
        let mut d = LearnerData::fresh("ada");
        d.settings.quiet_start = "00:00".to_string();
        d.settings.quiet_end = "00:00".to_string();
        d.life.heartbeat_last_at = now() - 3600;
        d
    }

    fn push_user(d: &mut LearnerData, at: i64) {
        let t = d.thread_mut(None);
        t.messages.push(StoredMessage {
            id: format!("msg_{at}"),
            role: "user".to_string(),
            content: "hello".to_string(),
            at,
            ..Default::default()
        });
    }

    #[test]
    fn an_idle_learner_stays_asleep() {
        let d = base_data();
        let t = now();
        assert!(wake_reason(&d, t).is_none(), "nothing new, nothing due: no wake");
        // Idle fallback is the base interval (15 min by default), still in the future.
        assert_eq!(compute_next_wake(&d, t), t + 900);
    }

    #[test]
    fn new_messages_wake_the_model_once() {
        let mut d = base_data();
        let at = d.life.heartbeat_last_at + 60;
        push_user(&mut d, at);
        let reason = wake_reason(&d, now()).expect("new conversation wakes");
        assert!(reason.contains("new conversation"), "{reason}");
    }

    #[test]
    fn a_due_scheduled_check_wakes_with_its_reason_and_drives_the_next_wake() {
        let mut d = base_data();
        let t = now();
        d.life.heartbeat_next_check_at = t + 1800;
        d.life.heartbeat_next_check_reason = "check whether the dentist ran over".to_string();
        assert!(wake_reason(&d, t).is_none(), "not due yet");
        assert_eq!(compute_next_wake(&d, t), t + 1800);
        let reason = wake_reason(&d, t + 1800).expect("due check wakes");
        assert!(reason.contains("check whether the dentist ran over"), "{reason}");
    }

    #[test]
    fn overdue_calendar_work_wakes_even_without_messages() {
        let mut d = base_data();
        let yesterday = learner::add_days(&learner::today_local(), -1);
        d.events.push(CalendarEvent {
            title: "Submit form".to_string(),
            date: yesterday,
            kind: "task".to_string(),
            ..Default::default()
        });
        let reason = wake_reason(&d, now()).expect("overdue wakes");
        assert!(reason.contains("overdue"), "{reason}");
    }

    #[test]
    fn quiet_hours_defer_messages_and_checks_but_not_urgent_calendar() {
        use chrono::Timelike;
        let now_min = chrono::Local::now().hour() as i32 * 60 + chrono::Local::now().minute() as i32;
        let fmt = |m: i32| format!("{:02}:{:02}", (m.rem_euclid(1440)) / 60, m.rem_euclid(1440) % 60);
        let mut d = base_data();
        d.settings.quiet_start = fmt(now_min - 30);
        d.settings.quiet_end = fmt(now_min + 30);
        let at = d.life.heartbeat_last_at + 60;
        push_user(&mut d, at);
        let t = now();
        assert!(quiet_now_at(&d, t), "test setup: currently in quiet hours");
        assert!(wake_reason(&d, t).is_none(), "new messages wait out quiet hours");
        let next = compute_next_wake(&d, t);
        assert!(next > t && next <= t + 3600, "next wake is quiet end, got {next} vs {t}");

        // An overdue task still wakes (silently) during quiet hours.
        let yesterday = learner::add_days(&learner::today_local(), -1);
        d.events.push(CalendarEvent {
            title: "Pay bill".to_string(),
            date: yesterday,
            kind: "deadline".to_string(),
            ..Default::default()
        });
        let reason = wake_reason(&d, t).expect("urgent calendar wakes even in quiet hours");
        assert!(reason.contains("quiet hours"), "{reason}");
    }

    #[test]
    fn idle_backoff_doubles_to_a_two_hour_cap() {
        let mut d = base_data();
        let t = now();
        d.life.heartbeat_idle_streak = 0;
        assert_eq!(idle_interval_secs(&d), 900);
        d.life.heartbeat_idle_streak = 2;
        assert_eq!(idle_interval_secs(&d), 3600);
        d.life.heartbeat_idle_streak = 9;
        assert_eq!(idle_interval_secs(&d), 7200);
        assert_eq!(compute_next_wake(&d, t), t + 7200);
    }
}
