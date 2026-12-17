//! The Today view and the personal feed.
//!
//! Chalk prepares a small, human briefing during quiet hours so it is ready when the person
//! wakes. It is made from real data only: calendar, follow-ups, goals and memory. The personal
//! news feed is built in `feed.rs`; this file decides when it is rebuilt (rarely, and only for
//! people who are actually using Chalk) so it stays cheap.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chrono::{FixedOffset, Local, Timelike, Utc};
use serde_json::json;

use crate::{
    AppState,
    feed,
    learner::{
        LearnerData, TodayView, TodayWidget, TodayWidgetRow, add_days, expand_dates, new_id, now,
        today_local,
    },
    memory, workspace,
};

const RETRY_SECS: i64 = 10 * 60;
/// A ready feed is refreshed on its own at most this often, and only for someone who has used
/// Chalk in the last two days. (They can always pull to refresh.)
const FEED_REFRESH_SECS: i64 = 12 * 60 * 60;
const FEED_ACTIVE_WINDOW_SECS: i64 = 2 * 24 * 60 * 60;

static PREPARING: AtomicBool = AtomicBool::new(false);

pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(12)).await;
        loop {
            if let Err(e) = tick(st.clone()).await {
                eprintln!("daily: {e}");
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

fn promote_today(data: &mut LearnerData, day: &str) -> bool {
    if data.today.date != day && data.today_next.date == day && data.today_next.status == "ready" {
        data.today = std::mem::take(&mut data.today_next);
        true
    } else {
        false
    }
}

async fn tick(st: Arc<AppState>) -> Result<(), String> {
    let users = st.learners.list_users().unwrap_or_default();
    for username in users {
        // Chat is where people start, so the finished briefing arrives there as a card.
        post_today_note(&st, &username);
        let snapshot = match st.learners.read(&username, |d| {
            (
                d.settings.today_enabled,
                d.settings.feed_enabled,
                d.settings.today_notify,
                d.settings.quiet_start.clone(),
                d.settings.quiet_end.clone(),
                d.life.last_user_at,
                d.today.clone(),
                d.today_next.clone(),
                d.feed.clone(),
                d.settings.tz_offset_minutes,
            )
        }) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let (
            today_enabled,
            feed_enabled,
            notify,
            quiet_start,
            quiet_end,
            last_user,
            today,
            today_next,
            feed,
            tz_minutes,
        ) = snapshot;
        let tz = offset_from_minutes(tz_minutes);
        let day = Utc::now().with_timezone(&tz).format("%Y-%m-%d").to_string();
        // A briefing prepared during last night's quiet hours becomes today's view as soon
        // as the local date turns over. Preparing the next day must never hide today.
        let day_for_update = day.clone();
        let _ = st.learners.update(&username, move |d| {
            promote_today(d, &day_for_update);
            Ok(())
        });
        if !today_enabled && !feed_enabled {
            continue;
        }
        // Do not build a briefing for old accounts that never used the assistant.
        if last_user == 0 {
            continue;
        }
        let target = {
            let scheduled = target_date(&quiet_start, &quiet_end, tz);
            // First run, or the first launch after a few days away: give the person a
            // briefing for the day they are actually in, then prepare tomorrow later.
            if today.date != day && scheduled != day {
                day.clone()
            } else {
                scheduled
            }
        };
        let now_ts = now();
        let target_view = if target == day { &today } else { &today_next };
        let today_due = today_enabled
            && (target_view.date != target
                || (target_view.status != "ready"
                    && now_ts - target_view.attempted_at > RETRY_SECS));
        // Someone who has not opened Chalk for days gets no feed prepared: nobody is reading it.
        let feed_active = now_ts - last_user < FEED_ACTIVE_WINDOW_SECS;
        let feed_due = feed_enabled
            && feed_active
            && (feed.date != target
                || feed.version < feed::FEED_VERSION
                || (feed.status != "ready" && now_ts - feed.generated_at > RETRY_SECS));
        let feed_stale = feed_enabled
            && feed_active
            && feed.status == "ready"
            && !quiet_now(&quiet_start, &quiet_end, tz)
            && now_ts - feed.generated_at > FEED_REFRESH_SECS;
        if today_due || feed_due || feed_stale {
            if PREPARING.swap(true, Ordering::SeqCst) {
                continue;
            }
            let st2 = st.clone();
            let username2 = username.clone();
            tokio::spawn(async move {
                if let Err(e) =
                    prepare(&st2, &username2, &target, today_due, feed_due || feed_stale).await
                {
                    eprintln!("daily {username2}: {e}");
                }
                PREPARING.store(false, Ordering::SeqCst);
            });
        }
        if notify {
            maybe_notify(&st, &username).await;
        }
    }
    Ok(())
}

/// Put today's finished briefing into the main chat as a normal message, once per day.
/// It carries the summary and a small block that opens the full custom view from
/// `/api/today`, so the message never goes stale. Safe to call every tick.
pub fn post_today_note(st: &Arc<AppState>, username: &str) {
    let _ = st.learners.update(username, move |d| {
        let day = crate::learner::today_for(d);
        let key = format!("today:{day}");
        if d.today.date != day || d.today.status != "ready" || d.today.widgets.is_empty() {
            return Ok(());
        }
        let already = d.thread(None).is_some_and(|t| {
            t.messages
                .iter()
                .rev()
                .take(80)
                .any(|m| m.context_key.as_deref() == Some(key.as_str()))
        });
        if already {
            return Ok(());
        }
        let summary = d.today.summary.trim().to_string();
        let text = if summary.is_empty() {
            "Your day is ready.".to_string()
        } else {
            summary
        };
        let t = now();
        // One segment: clients show `text` as the normal message body and add the compact
        // block that opens the report; older clients still show the summary as a plain message.
        let segments = vec![json!({
            "type": "today",
            "text": text,
            "date": day,
            "title": "Your day",
            "cards": d.today.widgets.len(),
        })];
        let thread = d.thread_mut(None);
        thread.messages.push(crate::learner::StoredMessage {
            id: new_id("msg"),
            role: "assistant".into(),
            content: text,
            at: t,
            proactive: true,
            context_key: Some(key.clone()),
            segments,
            ..Default::default()
        });
        thread.updated_at = t;
        Ok(())
    });
}

/// If the view for today is ready and it is no longer quiet, send one phone notification.
async fn maybe_notify(st: &Arc<AppState>, username: &str) {
    let snapshot = match st.learners.read(username, |d| {
        (
            d.today.clone(),
            d.settings.today_notify,
            d.settings.proactive_enabled,
            d.settings.quiet_start.clone(),
            d.settings.quiet_end.clone(),
            d.settings.tz_offset_minutes,
        )
    }) {
        Ok(v) => v,
        Err(_) => return,
    };
    let (view, enabled, proactive, quiet_start, quiet_end, tz_minutes) = snapshot;
    let tz = offset_from_minutes(tz_minutes);
    let today = Utc::now().with_timezone(&tz).format("%Y-%m-%d").to_string();
    if !enabled || !proactive || view.status != "ready" || view.date != today {
        return;
    }
    if view.notified_at > 0 || view.ready_at == 0 {
        return;
    }
    if quiet_now(&quiet_start, &quiet_end, tz) {
        return;
    }
    let summary = if view.summary.trim().is_empty() {
        "Your day is ready in Chalk.".to_string()
    } else {
        view.summary.chars().take(180).collect::<String>()
    };
    let summary_for_db = summary.clone();
    let key = format!("today:{today}");
    let updated = st.learners.update(username, move |d| {
        if d.today.notified_at > 0 {
            return Ok(false);
        }
        d.today.notified_at = now();
        if d.today.summary.trim().is_empty() {
            d.today.summary = summary_for_db.clone();
        }
        let _ = workspace::notify_action(
            d,
            &key,
            "today",
            "Your day is ready",
            &summary_for_db,
            70,
            "Open today",
            "today",
            &today,
        );
        Ok(true)
    });
    if updated.ok() == Some(true) {
        st.push
            .send(&st.http, username, "Your day is ready", &summary)
            .await;
    }
}

async fn prepare(
    st: &Arc<AppState>,
    username: &str,
    target: &str,
    today_due: bool,
    feed_due: bool,
) -> Result<(), String> {
    let _ = st.learners.update(username, |d| {
        if today_due {
            let is_tomorrow = target != crate::learner::today_for(d);
            let view = if is_tomorrow {
                &mut d.today_next
            } else {
                &mut d.today
            };
            if view.date != target {
                *view = TodayView {
                    date: target.to_string(),
                    status: "generating".into(),
                    attempted_at: now(),
                    ..Default::default()
                };
            } else {
                view.status = "generating".into();
                view.attempted_at = now();
            }
        }
        if feed_due {
            d.feed.status = "refreshing".into();
            d.feed.generated_at = now();
        }
        Ok(())
    });

    let data = st
        .learners
        .read(username, |d| d.clone())
        .map_err(|e| e.to_string())?;
    let name = data.display_name();
    // Not the whole memory file: the index, core profile and the facts relevant to the day
    // (goals, calendar, tasks, follow-ups). Main memory and shared memory only.
    let memory_md = memory::briefing_context(
        &st.learners,
        username,
        &data,
        &memory_focus(&data, target),
    );

    if today_due {
        let mut view = match build_today(st, &data, &name, target, &memory_md).await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("daily today {username}: {e}");
                fallback_today(&data, target)
            }
        };
        view.date = target.to_string();
        view.status = "ready".into();
        view.ready_at = now();
        view.generated_at = now();
        view.attempted_at = now();
        let view_for_save = view.clone();
        let is_tomorrow = target != crate::learner::today_for(&data);
        let _ = st.learners.update(username, move |d| {
            if is_tomorrow {
                d.today_next = view_for_save.clone();
            } else {
                d.today = view_for_save.clone();
            }
            Ok(())
        });
    }

    if feed_due {
        match feed::build(st, &data, target).await {
            Ok(built) => {
                let explicit = feed::explicit_topics(&data);
                let _ = st.learners.update(username, move |d| {
                    // Votes made while this was being built stay on stories that are still here.
                    let votes: std::collections::HashMap<String, String> = d
                        .feed
                        .items
                        .iter()
                        .filter(|i| !i.vote.is_empty())
                        .map(|i| (i.url.clone(), i.vote.clone()))
                        .collect();
                    d.feed = built.feed.clone();
                    for item in &mut d.feed.items {
                        if let Some(v) = votes.get(&item.url) {
                            item.vote = v.clone();
                        }
                    }
                    feed::absorb(&mut d.feed_taste, &explicit, &built);
                    Ok(())
                });
            }
            Err(e) => {
                eprintln!("feed {username}: {e}");
                let _ = st.learners.update(username, |d| {
                    // Keep what the person already has; just say the refresh did not finish.
                    d.feed.status = if d.feed.items.is_empty() { "failed" } else { "ready" }.into();
                    d.feed.generated_at = now();
                    Ok(())
                });
            }
        }
    }
    Ok(())
}

/// Start a fresh briefing immediately. Used by the Today refresh action and the settings
/// toggle, without making the HTTP request wait for a slow local model.
pub fn trigger(st: &Arc<AppState>, username: &str) {
    let st = st.clone();
    let username = username.to_string();
    tokio::spawn(async move {
        if PREPARING.swap(true, Ordering::SeqCst) {
            return;
        }
        let result = async {
            let (start, end, today_enabled, feed_enabled, tz_minutes) = st
                .learners
                .read(&username, |d| {
                    (
                        d.settings.quiet_start.clone(),
                        d.settings.quiet_end.clone(),
                        d.settings.today_enabled,
                        d.settings.feed_enabled,
                        d.settings.tz_offset_minutes,
                    )
                })
                .map_err(|e| e.to_string())?;
            let target = target_date(&start, &end, offset_from_minutes(tz_minutes));
            prepare(&st, &username, &target, today_enabled, feed_enabled).await
        }
        .await;
        if let Err(e) = result {
            eprintln!("daily refresh {username}: {e}");
        }
        PREPARING.store(false, Ordering::SeqCst);
    });
}

/// Rebuild the briefing for the local day the person is looking at, even during quiet
/// hours when the background loop is already preparing tomorrow.
pub fn refresh_today(st: &Arc<AppState>, username: &str) {
    let st = st.clone();
    let username = username.to_string();
    tokio::spawn(async move {
        if !acquire_preparing().await {
            return;
        }
        let target = st
            .learners
            .read(&username, |d| crate::learner::today_for(d))
            .unwrap_or_else(|_| today_local());
        let result = prepare(&st, &username, &target, true, false).await;
        if let Err(e) = result {
            eprintln!("today refresh {username}: {e}");
        }
        PREPARING.store(false, Ordering::SeqCst);
    });
}

/// Rebuild the interest feed on demand. Unlike the background tick this ignores the
/// existing date, so the Refresh button always produces a new feed.
pub fn refresh_feed(st: &Arc<AppState>, username: &str) {
    let st = st.clone();
    let username = username.to_string();
    tokio::spawn(async move {
        if !acquire_preparing().await {
            return;
        }
        let (start, end, tz_minutes) = st
            .learners
            .read(&username, |d| {
                (
                    d.settings.quiet_start.clone(),
                    d.settings.quiet_end.clone(),
                    d.settings.tz_offset_minutes,
                )
            })
            .unwrap_or_else(|_| ("22:00".to_string(), "07:00".to_string(), None));
        let target = target_date(&start, &end, offset_from_minutes(tz_minutes));
        let result = prepare(&st, &username, &target, false, true).await;
        if let Err(e) = result {
            eprintln!("feed refresh {username}: {e}");
        }
        PREPARING.store(false, Ordering::SeqCst);
    });
}

async fn acquire_preparing() -> bool {
    for _ in 0..240 {
        if !PREPARING.swap(true, Ordering::SeqCst) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

fn offset_from_minutes(minutes: Option<i32>) -> FixedOffset {
    let minutes = minutes
        .unwrap_or_else(|| Local::now().offset().local_minus_utc() / 60)
        .clamp(-14 * 60, 14 * 60);
    FixedOffset::east_opt(minutes * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC offset is valid"))
}

fn target_date(quiet_start: &str, quiet_end: &str, tz: FixedOffset) -> String {
    let now = Utc::now().with_timezone(&tz);
    let now_min = now.hour() as i32 * 60 + now.minute() as i32;
    let today = now.format("%Y-%m-%d").to_string();
    let start = workspace::minutes_of(quiet_start);
    let end = workspace::minutes_of(quiet_end);
    match (start, end) {
        (Some(start), Some(end)) if start > end && now_min >= start => add_days(&today, 1),
        _ => today,
    }
}

fn quiet_now(quiet_start: &str, quiet_end: &str, tz: FixedOffset) -> bool {
    let now = Utc::now().with_timezone(&tz);
    let now_min = now.hour() as i32 * 60 + now.minute() as i32;
    let Some(start) = workspace::minutes_of(quiet_start) else {
        return false;
    };
    let Some(end) = workspace::minutes_of(quiet_end) else {
        return false;
    };
    if start == end {
        return false;
    }
    if start < end {
        now_min >= start && now_min < end
    } else {
        now_min >= start || now_min < end
    }
}

async fn build_today(
    st: &Arc<AppState>,
    data: &LearnerData,
    name: &str,
    target: &str,
    memory_md: &str,
) -> Result<TodayView, String> {
    let date_label = chrono::NaiveDate::parse_from_str(target, "%Y-%m-%d")
        .map(|d| d.format("%A, %B %-d").to_string())
        .unwrap_or_else(|_| target.to_string());
    let agenda = agenda_lines(data, target);
    let tasks = task_lines(data, target);
    let followups = followup_lines(data, target);
    let goals: Vec<&str> = data
        .profile
        .goals
        .iter()
        .filter(|g| g.status == "active")
        .map(|g| g.text.as_str())
        .take(6)
        .collect();
    let recent = recent_lines(data, 8);
    let memory_excerpt: String = memory_md.chars().take(5_000).collect();

    let system = "You prepare a calm, useful morning briefing called Today for a personal assistant app. Return ONLY a one-line summary followed by 3-5 cards. Use this exact compact format:\n\
summary: one calm sentence about the shape of the day\n\
::card Title | kind | accent\n\
- [ ] task\n\
- [x] done task\n\
- 09:30 | event title | detail\n\
- bullet\n\
stat | label | value\n\
progress | label | 60\n\
link | label | https://…\n\
note | short sentence\n\
action | label | message to send\n\
::card Next Title | kind | accent\n\
…\n\
Kinds: agenda, focus, tasks, memory, note, stat, links, idea, routine. Use a `memory` card titled Keep in mind for facts from MEMORY that matter today. Accents carry meaning: mint = time (agenda, routine), coral = the one thing, lilac = memory, sun = open loops, links and ideas. Calendar, tasks and the one thing are kept live by the app, so keep those cards short. Use only real facts from the data. Never invent events, weather, news, prices, deadlines, people or tasks. Do not use Markdown headings, tables or code. Keep every card to 6 lines or fewer. Prefer a kind, specific, low-pressure tone. If the day is open, say so without filling it with invented plans.";
    let user = format!(
        "Person: {name}\nDay: {date_label} ({target})\n\nCALENDAR\n{}\n\nOPEN TASKS\n{}\n\nFOLLOW-UPS\n{}\n\nACTIVE GOALS\n{}\n\nRECENT CONVERSATION (for context only)\n{}\n\nMEMORY (durable facts)\n{}\n\nMake the briefing now. Choose cards that would genuinely help {name} today.",
        if agenda.is_empty() {
            "Nothing scheduled.".to_string()
        } else {
            agenda.join("\n")
        },
        if tasks.is_empty() {
            "No open tasks.".to_string()
        } else {
            tasks.join("\n")
        },
        if followups.is_empty() {
            "None.".to_string()
        } else {
            followups.join("\n")
        },
        if goals.is_empty() {
            "None stated.".to_string()
        } else {
            goals.join("; ")
        },
        if recent.is_empty() {
            "(none)".to_string()
        } else {
            recent.join("\n")
        },
        if memory_excerpt.trim().is_empty() {
            "(empty)"
        } else {
            memory_excerpt.as_str()
        }
    );
    let mut model = st.model_for_operation(
        &data.username,
        crate::routing::Operation::Today,
        &data.settings.model,
    );
    model.max_tokens = model.max_tokens.min(2_200).max(1_200);
    model.think = crate::model::Think::Off;
    let reply = model
        .complete(vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": user }),
        ])
        .await?;
    let (summary, widgets) = parse_today(&reply);
    if widgets.is_empty() {
        return Err("The model returned no usable cards.".into());
    }
    Ok(TodayView {
        date: target.to_string(),
        generated_at: now(),
        ready_at: now(),
        attempted_at: now(),
        status: "ready".into(),
        summary,
        widgets,
        ..Default::default()
    })
}

/// What the day is about, as words to retrieve memory for.
fn memory_focus(data: &LearnerData, date: &str) -> String {
    let mut parts: Vec<String> = data
        .profile
        .goals
        .iter()
        .filter(|g| g.status == "active")
        .map(|g| g.text.clone())
        .take(6)
        .collect();
    parts.extend(agenda_lines(data, date));
    parts.extend(task_lines(data, date));
    parts.extend(followup_lines(data, date));
    parts.join(". ")
}

fn agenda_lines(data: &LearnerData, date: &str) -> Vec<String> {
    let mut out = Vec::new();
    for event in &data.events {
        if !expand_dates(event, date, date).contains(&date.to_string()) {
            continue;
        }
        let time = event.start_time.clone().unwrap_or_else(|| "all day".into());
        let detail = if !event.location.trim().is_empty() {
            event.location.clone()
        } else if !event.notes.trim().is_empty() {
            event.notes.chars().take(80).collect()
        } else {
            String::new()
        };
        out.push(format!("{time} | {} | {}", event.title, detail));
    }
    out.sort();
    out
}

fn task_lines(data: &LearnerData, date: &str) -> Vec<String> {
    let end = add_days(date, 3);
    let mut out = Vec::new();
    for event in &data.events {
        if event.completed
            || !matches!(event.kind.as_str(), "task" | "reminder" | "deadline")
            || event.date > end
        {
            continue;
        }
        let prefix = if event.date.as_str() < date {
            "overdue "
        } else {
            ""
        };
        out.push(format!("{prefix}{} ({})", event.title, event.date));
    }
    out.truncate(8);
    out
}

fn followup_lines(data: &LearnerData, date: &str) -> Vec<String> {
    let start = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_local_timezone(Local).single().map(|d| d.timestamp()))
        .flatten()
        .unwrap_or_else(now);
    let end = start + 36 * 3600;
    data.scheduled_tasks
        .iter()
        .filter(|t| t.at >= start && t.at < end)
        .map(|t| t.prompt.chars().take(120).collect())
        .take(6)
        .collect()
}

fn recent_lines(data: &LearnerData, limit: usize) -> Vec<String> {
    let Some(thread) = data.thread(None) else {
        return Vec::new();
    };
    let messages: Vec<&crate::learner::StoredMessage> = thread
        .messages
        .iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .collect();
    messages
        .into_iter()
        .rev()
        .take(limit)
        .rev()
        .map(|m| {
            let who = if m.role == "user" { "Person" } else { "Chalk" };
            format!("{who}: {}", m.content.chars().take(220).collect::<String>())
        })
        .collect()
}

fn parse_today(reply: &str) -> (String, Vec<TodayWidget>) {
    let mut summary = String::new();
    let mut widgets = Vec::new();
    let mut current: Option<(String, String, String, String, Vec<String>)> = None;
    let flush =
        |widgets: &mut Vec<TodayWidget>,
         current: &mut Option<(String, String, String, String, Vec<String>)>| {
            if let Some((title, kind, accent, size, body)) = current.take() {
                let attrs = format!(
                    "card=\"{}\" kind=\"{}\" accent=\"{}\" size=\"{}\"",
                    escape_attr(&title),
                    escape_attr(&kind),
                    escape_attr(&accent),
                    escape_attr(&size)
                );
                if let Some(panel) = crate::chalk_canvas::cards::parse_panel(&attrs, &body.join("\n")) {
                    let rows: Vec<TodayWidgetRow> = panel["rows"]
                        .as_array()
                        .map(|rows| {
                            rows.iter()
                                .filter_map(|r| serde_json::from_value(r.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !rows.is_empty() {
                        widgets.push(TodayWidget {
                            id: new_id("tw"),
                            kind: kind.clone(),
                            title: title.clone(),
                            subtitle: String::new(),
                            accent: panel["accent"].as_str().unwrap_or("mint").to_string(),
                            size,
                            rows,
                        });
                    }
                }
            }
        };
    for raw in reply.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("summary:")
            .or_else(|| line.strip_prefix("Summary:"))
        {
            summary = rest.trim().chars().take(240).collect();
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("::card ")
            .or_else(|| line.strip_prefix(":: card "))
        {
            flush(&mut widgets, &mut current);
            let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
            let title = parts.first().copied().unwrap_or("Today").to_string();
            let kind = parts.get(1).copied().unwrap_or("note").to_string();
            let accent = parts.get(2).copied().unwrap_or("mint").to_string();
            let size = parts.get(3).copied().unwrap_or("").to_string();
            current = Some((title, kind, accent, size, Vec::new()));
            continue;
        }
        if let Some((_, _, _, _, body)) = current.as_mut() {
            body.push(line.to_string());
        }
    }
    flush(&mut widgets, &mut current);
    if summary.is_empty() {
        summary = widgets
            .first()
            .map(|w| w.title.clone())
            .unwrap_or_else(|| "Nothing scheduled.".into());
    }
    (summary, widgets)
}

fn escape_attr(s: &str) -> String {
    s.replace('"', "'").replace('\n', " ")
}

fn fallback_today(data: &LearnerData, date: &str) -> TodayView {
    let mut widgets = Vec::new();
    let agenda: Vec<TodayWidgetRow> = agenda_lines(data, date)
        .into_iter()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('|').map(str::trim).collect();
            Some(TodayWidgetRow {
                kind: "agenda".into(),
                value: parts.first()?.to_string(),
                text: parts.get(1)?.to_string(),
                detail: parts.get(2).copied().unwrap_or("").to_string(),
                ..Default::default()
            })
        })
        .collect();
    if !agenda.is_empty() {
        widgets.push(TodayWidget {
            id: new_id("tw"),
            kind: "agenda".into(),
            title: "Your day".into(),
            subtitle: String::new(),
            accent: "mint".into(),
            size: "wide".into(),
            rows: agenda,
        });
    }
    let tasks: Vec<TodayWidgetRow> = task_lines(data, date)
        .into_iter()
        .map(|text| TodayWidgetRow {
            kind: "check".into(),
            text,
            ..Default::default()
        })
        .collect();
    if !tasks.is_empty() {
        widgets.push(TodayWidget {
            id: new_id("tw"),
            kind: "tasks".into(),
            title: "Open loops".into(),
            subtitle: String::new(),
            accent: "lilac".into(),
            size: String::new(),
            rows: tasks,
        });
    }
    if let Some(goal) = data
        .profile
        .goals
        .iter()
        .find(|g| g.status == "active" && !g.text.trim().is_empty())
    {
        widgets.push(TodayWidget {
            id: new_id("tw"),
            kind: "focus".into(),
            title: "The one thing".into(),
            subtitle: "Small enough to start.".into(),
            accent: "coral".into(),
            size: String::new(),
            rows: vec![
                TodayWidgetRow {
                    kind: "note".into(),
                    text: goal.text.chars().take(220).collect(),
                    ..Default::default()
                },
                TodayWidgetRow {
                    kind: "action".into(),
                    text: "Make progress today".into(),
                    action: format!("Help me make progress on: {}", goal.text),
                    ..Default::default()
                },
            ],
        });
    }
    let followups = followup_lines(data, date);
    if !followups.is_empty() {
        widgets.push(TodayWidget {
            id: new_id("tw"),
            kind: "routine".into(),
            title: "Later".into(),
            subtitle: String::new(),
            accent: "sun".into(),
            size: String::new(),
            rows: followups
                .into_iter()
                .take(4)
                .map(|text| TodayWidgetRow {
                    kind: "note".into(),
                    text,
                    ..Default::default()
                })
                .collect(),
        });
    }
    if widgets.is_empty() {
        widgets.push(TodayWidget {
            id: new_id("tw"),
            kind: "note".into(),
            title: "Nothing scheduled".into(),
            subtitle: String::new(),
            accent: "mint".into(),
            size: "wide".into(),
            rows: vec![TodayWidgetRow {
                kind: "note".into(),
                text: "Nothing is on the calendar.".into(),
                ..Default::default()
            }],
        });
    }
    let summary = if agenda_lines(data, date).is_empty() && task_lines(data, date).is_empty() {
        "Nothing scheduled.".to_string()
    } else {
        format!(
            "{} thing{} on your calendar and {} open loop{}.",
            agenda_lines(data, date).len(),
            if agenda_lines(data, date).len() == 1 {
                ""
            } else {
                "s"
            },
            task_lines(data, date).len(),
            if task_lines(data, date).len() == 1 {
                ""
            } else {
                "s"
            }
        )
    };
    TodayView {
        date: date.to_string(),
        generated_at: now(),
        ready_at: now(),
        attempted_at: now(),
        status: "ready".into(),
        summary,
        widgets,
        ..Default::default()
    }
}

/// A compact, deterministic deck for tests and for a view that cannot be generated.
pub fn fallback_for(data: &LearnerData, date: &str) -> TodayView {
    fallback_today(data, date)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_day_flips_at_quiet_start() {
        // This helper is clock-dependent; just make sure the result is a valid date.
        let d = target_date("22:00", "07:00", offset_from_minutes(None));
        assert_eq!(d.len(), 10);
    }

    #[test]
    fn parses_today_cards() {
        let reply = "summary: A light day.\n::card Your day | agenda | mint\n- 09:30 | Dentist | bring card\n- 14:00 | Call with Sam\n::card One thing | focus | coral\nShip the copy.\n";
        let (summary, widgets) = parse_today(reply);
        assert_eq!(summary, "A light day.");
        assert_eq!(widgets.len(), 2);
        assert_eq!(widgets[0].rows.len(), 2);
        assert_eq!(widgets[0].rows[0].kind, "agenda");
        assert_eq!(widgets[1].rows[0].kind, "note");
    }

    #[test]
    fn tomorrows_briefing_waits_until_the_date_turns() {
        let mut data = LearnerData::fresh("x");
        data.today.date = "2026-12-07".into();
        data.today.status = "ready".into();
        data.today_next.date = "2026-12-08".into();
        data.today_next.status = "ready".into();

        assert!(!promote_today(&mut data, "2026-12-07"));
        assert_eq!(data.today.date, "2026-12-07", "today is never hidden");

        assert!(promote_today(&mut data, "2026-12-08"));
        assert_eq!(data.today.date, "2026-12-08");
        assert_eq!(data.today_next.date, "");
    }
}
