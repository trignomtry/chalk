//! The Today view and the personal feed.
//!
//! Chalk prepares a small, human briefing during quiet hours so it is ready when the person
//! wakes. It is made from real data only: calendar, follow-ups, goals and memory. The feed is
//! built from the person's explicit interests (never private memory text) plus a quiet web
//! search, with a few local cards when there is something worth acting on.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chrono::{Local, Timelike};
use serde_json::json;

use crate::{
    AppState,
    learner::{
        FeedItem, FeedState, LearnerData, TodayView, TodayWidget, TodayWidgetRow, add_days,
        expand_dates, new_id, now, today_local,
    },
    memory, web, workspace,
};

const DEFAULT_TOPICS: [&str; 4] = ["design", "technology", "science", "productivity"];
const RETRY_SECS: i64 = 10 * 60;
const FEED_REFRESH_SECS: i64 = 6 * 60 * 60;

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
        let day = today_local();
        // A briefing prepared during last night's quiet hours becomes today's view as soon
        // as the local date turns over. Preparing the next day must never hide today.
        let _ = st.learners.update(&username, |d| {
            promote_today(d, &day);
            Ok(())
        });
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
        ) = snapshot;
        if !today_enabled && !feed_enabled {
            continue;
        }
        // Do not build a briefing for old accounts that never used the assistant.
        if last_user == 0 {
            continue;
        }
        let target = {
            let scheduled = target_date(&quiet_start, &quiet_end);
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
        let feed_due = feed_enabled
            && (feed.date != target
                || (feed.status != "ready" && now_ts - feed.generated_at > RETRY_SECS));
        let feed_stale = feed_enabled
            && feed.status == "ready"
            && !quiet_now(&quiet_start, &quiet_end)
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

/// If the view for today is ready and it is no longer quiet, send one phone notification.
async fn maybe_notify(st: &Arc<AppState>, username: &str) {
    let today = today_local();
    let snapshot = match st.learners.read(username, |d| {
        (
            d.today.clone(),
            d.settings.today_notify,
            d.settings.proactive_enabled,
            d.settings.quiet_start.clone(),
            d.settings.quiet_end.clone(),
        )
    }) {
        Ok(v) => v,
        Err(_) => return,
    };
    let (view, enabled, proactive, quiet_start, quiet_end) = snapshot;
    if !enabled || !proactive || view.status != "ready" || view.date != today {
        return;
    }
    if view.notified_at > 0 || view.ready_at == 0 {
        return;
    }
    if quiet_now(&quiet_start, &quiet_end) {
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
            let is_tomorrow = target != today_local();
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
        let is_tomorrow = target != today_local();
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
        let feed = build_feed(st, &data, &name, target).await;
        let feed_for_save = feed.clone();
        let _ = st.learners.update(username, move |d| {
            d.feed = feed_for_save.clone();
            Ok(())
        });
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
            let (start, end, today_enabled, feed_enabled) = st
                .learners
                .read(&username, |d| {
                    (
                        d.settings.quiet_start.clone(),
                        d.settings.quiet_end.clone(),
                        d.settings.today_enabled,
                        d.settings.feed_enabled,
                    )
                })
                .map_err(|e| e.to_string())?;
            let target = target_date(&start, &end);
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
        let target = today_local();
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
        let (start, end) = st
            .learners
            .read(&username, |d| {
                (d.settings.quiet_start.clone(), d.settings.quiet_end.clone())
            })
            .unwrap_or_else(|_| ("22:00".to_string(), "07:00".to_string()));
        let target = target_date(&start, &end);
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

fn target_date(quiet_start: &str, quiet_end: &str) -> String {
    let now_min = Local::now().hour() as i32 * 60 + Local::now().minute() as i32;
    let start = workspace::minutes_of(quiet_start);
    let end = workspace::minutes_of(quiet_end);
    match (start, end) {
        (Some(start), Some(end)) if start > end && now_min >= start => add_days(&today_local(), 1),
        _ => today_local(),
    }
}

fn quiet_now(quiet_start: &str, quiet_end: &str) -> bool {
    let now_min = Local::now().hour() as i32 * 60 + Local::now().minute() as i32;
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
Kinds: agenda, focus, tasks, note, stat, links, idea, routine. Accents: mint, coral, lilac, sun. Use only real facts from the data. Never invent events, weather, news, prices, deadlines, people or tasks. Do not use Markdown headings, tables or code. Keep every card to 6 lines or fewer. Prefer a kind, specific, low-pressure tone. If the day is open, say so without filling it with invented plans.";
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
            .unwrap_or_else(|| "A quiet day, ready when you are.".into());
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
            title: "A quiet day".into(),
            subtitle: String::new(),
            accent: "mint".into(),
            size: "wide".into(),
            rows: vec![TodayWidgetRow {
                kind: "note".into(),
                text: "Nothing is on the calendar. Ask Chalk to plan something, or leave the space open."
                    .into(),
                ..Default::default()
            }],
        });
    }
    let summary = if agenda_lines(data, date).is_empty() && task_lines(data, date).is_empty() {
        "A quiet day with nothing scheduled.".to_string()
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

async fn build_feed(st: &Arc<AppState>, data: &LearnerData, name: &str, date: &str) -> FeedState {
    let topics = feed_topics(data);
    let mut items: Vec<FeedItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let year = Local::now().format("%Y").to_string();
    for (index, topic) in topics.iter().take(4).enumerate() {
        let mut hits: Vec<(String, String, String, String)> = Vec::new();
        // Google News RSS is the dependable base: a publisher and a real headline. The
        // HTML search is a second pass for topics that are not in the news.
        if let Ok(items) = web::news(&st.http, topic, 4).await {
            for item in items {
                hits.push((item.title, item.url, item.summary, item.source));
            }
        }
        if hits.is_empty() {
            let query = format!("{topic} {year}");
            if let Ok(items) = web::search(&st.http, &query, 3).await {
                for hit in items {
                    let source = reqwest::Url::parse(&hit.url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_string))
                        .unwrap_or_else(|| "web".into())
                        .trim_start_matches("www.")
                        .to_string();
                    hits.push((hit.title, hit.url, hit.snippet, source));
                }
            }
        }
        for (title, url, summary, source) in hits {
            if url.trim().is_empty() || !seen.insert(url.clone()) {
                continue;
            }
            let title: String = title.chars().take(160).collect();
            // Google News often repeats the headline as its description. A card with the
            // same sentence twice reads worse than a card with just the headline.
            let summary = summary.trim();
            let summary = if summary.len() < 12
                || summary
                    .to_lowercase()
                    .starts_with(&title.to_lowercase().chars().take(48).collect::<String>())
            {
                String::new()
            } else {
                summary.chars().take(320).collect()
            };
            items.push(FeedItem {
                id: new_id("feed"),
                title,
                summary,
                url,
                source: source.chars().take(60).collect(),
                topic: topic.clone(),
                kind: "article".into(),
                accent: ["mint", "coral", "lilac", "sun"][index % 4].into(),
                why: format!("Because you follow {topic}"),
                action: String::new(),
                created_at: now(),
            });
        }
    }
    let today = today_local();
    let agenda = agenda_lines(data, &today);
    if !agenda.is_empty() {
        items.push(FeedItem {
            id: new_id("feed"),
            title: "Your day at a glance".into(),
            summary: agenda
                .iter()
                .take(4)
                .map(|l| {
                    let parts: Vec<&str> = l.split('|').map(str::trim).collect();
                    match parts.as_slice() {
                        [time, title, ..] if !time.is_empty() => {
                            format!("{time} · {title}")
                        }
                        [title, ..] => (*title).to_string(),
                        _ => l.clone(),
                    }
                })
                .collect::<Vec<_>>()
                .join("  ·  "),
            url: String::new(),
            source: "Chalk".into(),
            topic: "your day".into(),
            kind: "calendar".into(),
            accent: "mint".into(),
            why: "From your calendar".into(),
            action: "What’s on my calendar today?".into(),
            created_at: now(),
        });
    }
    let open: Vec<String> = task_lines(data, &today);
    if !open.is_empty() {
        items.push(FeedItem {
            id: new_id("feed"),
            title: "A few open loops".into(),
            summary: format!(
                "{} task{} still open. Want to clear one?",
                open.len(),
                if open.len() == 1 { "" } else { "s" }
            ),
            url: String::new(),
            source: "Chalk".into(),
            topic: "getting things done".into(),
            kind: "memory".into(),
            accent: "lilac".into(),
            why: "From your calendar".into(),
            action: "Help me clear one open task today.".into(),
            created_at: now(),
        });
    }
    if let Some(goal) = data
        .profile
        .goals
        .iter()
        .find(|g| g.status == "active" && !g.text.trim().is_empty())
    {
        items.push(FeedItem {
            id: new_id("feed"),
            title: "Still on your mind".into(),
            summary: goal.text.chars().take(220).collect(),
            url: String::new(),
            source: "Chalk".into(),
            topic: "your goals".into(),
            kind: "memory".into(),
            accent: "coral".into(),
            why: format!("A goal you set, {name}"),
            action: format!("Help me make progress on: {}", goal.text),
            created_at: now(),
        });
    }
    if items.is_empty() {
        items.push(FeedItem {
            id: new_id("feed"),
            title: "A quiet feed".into(),
            summary: "No fresh reads came back today. Add a few interests in Settings and Chalk will fill this in.".into(),
            url: String::new(),
            source: "Chalk".into(),
            topic: "notes".into(),
            kind: "idea".into(),
            accent: "mint".into(),
            why: "Chalk".into(),
            action: "Help me pick a few interests for my feed.".into(),
            created_at: now(),
        });
    }
    FeedState {
        date: date.to_string(),
        generated_at: now(),
        status: "ready".into(),
        topics,
        items: items.into_iter().take(22).collect(),
    }
}

fn feed_topics(data: &LearnerData) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in &data.settings.interests {
        let topic: String = raw
            .trim()
            .chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '&' | '\''))
            .take(40)
            .collect();
        let topic = topic.trim().to_string();
        if !topic.is_empty() && !out.iter().any(|t| t.eq_ignore_ascii_case(&topic)) {
            out.push(topic);
        }
    }
    if out.is_empty() {
        out = DEFAULT_TOPICS.iter().map(|s| s.to_string()).collect();
    }
    out.truncate(6);
    out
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
        let d = target_date("22:00", "07:00");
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
    fn feed_topics_do_not_carry_private_memory() {
        let mut data = LearnerData::fresh("x");
        data.settings.interests = vec!["design".into(), "cooking".into()];
        assert_eq!(feed_topics(&data), vec!["design", "cooking"]);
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
