//! The live layer of Today.
//!
//! The model writes the briefing once a day. Everything that must stay true while the day
//! moves (the agenda, open tasks, the one thing, what is next and how long until it, memory
//! that matters, a suggested adjustment) is derived from the person's real data on every
//! request, so completing a task or moving an event is reflected at once, with no model call.
//!
//! `compose` rewrites the briefing's agenda, focus, tasks and memory cards from live data and
//! returns the `live` object clients use for the next-up header, the focus timer and the
//! status line.

use std::sync::Arc;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{Local, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState, auth, json_error,
    learner::{
        CalendarEvent, LearnerData, TodayView, TodayWidget, TodayWidgetRow, add_days, expand_dates, new_id, now,
        today_local,
    },
    memstore::cues::{Cue, Probe},
    unauthorized,
};

/// A task, event or goal the person chose as the one thing.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OnePin {
    /// task, event or goal.
    pub kind: String,
    pub id: String,
    pub pinned_at: i64,
}

/// Accent colours carry one meaning each, on every client:
/// mint = time and readiness, coral = what matters most, lilac = memory, sun = open loops.
pub fn accent_for(kind: &str) -> &'static str {
    match kind {
        "agenda" | "routine" => "mint",
        "focus" => "coral",
        "memory" | "note" => "lilac",
        _ => "sun",
    }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "agenda" => 0,
        "focus" => 1,
        "tasks" => 2,
        "memory" => 3,
        _ => 4,
    }
}

pub fn is_task(e: &CalendarEvent) -> bool {
    matches!(e.kind.as_str(), "task" | "reminder" | "deadline" | "assignment")
}

fn local_epoch(date: &str, hhmm: &str) -> Option<i64> {
    let d = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let t = NaiveTime::parse_from_str(hhmm, "%H:%M").ok()?;
    Local.from_local_datetime(&d.and_time(t)).earliest().map(|x| x.timestamp())
}

/// `15:00` becomes `3:00 PM`.
pub fn clock12(hhmm: &str) -> String {
    let Some((h, m)) = hhmm.split_once(':') else {
        return hhmm.to_string();
    };
    let (Ok(h), Ok(m)) = (h.parse::<u32>(), m.parse::<u32>()) else {
        return hhmm.to_string();
    };
    format!("{}:{:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, m, if h < 12 { "AM" } else { "PM" })
}

fn first_line(s: &str, max: usize) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(max).collect()
}

// ---- the pieces -------------------------------------------------------------------------

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskItem {
    pub id: String,
    pub title: String,
    pub date: String,
    pub start_time: Option<String>,
    pub done: bool,
    pub overdue: bool,
    pub kind: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Prep {
    /// reminder, location, note, subtask, memory.
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub done: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NextUp {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub starts_at: i64,
    pub ends_at: Option<i64>,
    pub start_time: String,
    pub end_time: Option<String>,
    pub location: String,
    pub in_progress: bool,
    pub prep: Vec<Prep>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub id: String,
    /// conflict, focus_overrun or changed.
    pub kind: String,
    pub text: String,
    pub action_label: String,
    /// `{type: ask|refresh|shortenFocus, prompt?, blockId?, plannedMinutes?}`
    pub action: Value,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct One {
    /// task, event, goal.
    pub source: String,
    pub id: String,
    pub title: String,
    pub why: String,
    pub pinned: bool,
    pub progress: Option<f32>,
    pub progress_label: String,
    pub focused_minutes: i64,
}

/// Today's events, timed ones in order and all-day ones first.
pub fn events_on<'a>(data: &'a LearnerData, day: &str) -> Vec<&'a CalendarEvent> {
    let mut v: Vec<&CalendarEvent> =
        data.events.iter().filter(|e| expand_dates(e, day, day).iter().any(|d| d == day)).collect();
    v.sort_by(|a, b| {
        a.start_time.clone().unwrap_or_default().cmp(&b.start_time.clone().unwrap_or_default()).then(a.title.cmp(&b.title))
    });
    v
}

fn bounds(e: &CalendarEvent, day: &str) -> Option<(i64, i64)> {
    let start = local_epoch(day, e.start_time.as_deref()?)?;
    let end = e.end_time.as_deref().and_then(|t| local_epoch(day, t)).unwrap_or(start + 30 * 60);
    Some((start, end))
}

pub fn tasks(data: &LearnerData, day: &str, at: i64) -> Vec<TaskItem> {
    let horizon = add_days(day, 3);
    let mut open = Vec::new();
    let mut done = Vec::new();
    for e in data.events.iter().filter(|e| is_task(e)) {
        let recurring = !matches!(e.recurrence.as_str(), "" | "none");
        let date = if recurring && expand_dates(e, day, day).iter().any(|d| d == day) { day.to_string() } else { e.date.clone() };
        let item = |overdue| TaskItem {
            id: e.id.clone(),
            title: e.title.clone(),
            date: date.clone(),
            start_time: e.start_time.clone(),
            done: e.completed,
            overdue,
            kind: e.kind.clone(),
        };
        if e.completed {
            // Finished today: keep it visible so the list shows progress.
            let finished_today = chrono::DateTime::from_timestamp(e.updated_at, 0)
                .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string() == day)
                .unwrap_or(false);
            if finished_today && e.updated_at <= at {
                done.push(item(false));
            }
        } else if date.as_str() <= horizon.as_str() {
            open.push(item(date.as_str() < day));
        }
    }
    open.sort_by(|a, b| (!a.overdue, &a.date, &a.start_time, &a.title).cmp(&(!b.overdue, &b.date, &b.start_time, &b.title)));
    open.truncate(8);
    done.truncate(3);
    open.extend(done);
    open
}

fn weekday_label(date: &str) -> String {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").map(|d| d.format("%A").to_string()).unwrap_or_else(|_| date.to_string())
}

fn due_phrase(t: &TaskItem, day: &str) -> String {
    if t.overdue {
        format!("Overdue since {}", NaiveDate::parse_from_str(&t.date, "%Y-%m-%d").map(|d| d.format("%b %-d").to_string()).unwrap_or(t.date.clone()))
    } else if t.date == day {
        match &t.start_time {
            Some(s) => format!("Due today at {}", clock12(s)),
            None => "Due today".into(),
        }
    } else {
        format!("Due {}", weekday_label(&t.date))
    }
}

fn subtask_progress(e: &CalendarEvent) -> (Option<f32>, String) {
    if e.subtasks.is_empty() {
        return (None, String::new());
    }
    let done = e.subtasks.iter().filter(|s| s.done).count();
    (Some(done as f32 / e.subtasks.len() as f32), format!("{done} of {} steps", e.subtasks.len()))
}

/// The one thing, in order: what is being focused on, what the person pinned, the most
/// pressing task, then the first active goal.
pub fn pick_one(data: &LearnerData, tasks: &[TaskItem], day: &str, at: i64) -> Option<One> {
    let from_event = |id: &str, why: String, pinned: bool| -> Option<One> {
        let e = data.events.iter().find(|e| e.id == id)?;
        let (progress, progress_label) = subtask_progress(e);
        Some(One {
            source: if is_task(e) { "task".into() } else { "event".into() },
            id: e.id.clone(),
            title: e.title.clone(),
            why,
            pinned,
            progress,
            progress_label,
            focused_minutes: data.focus.minutes_on(day, &e.id, at),
        })
    };
    let from_goal = |id: &str, why: String, pinned: bool| -> Option<One> {
        let g = data.goal(id).filter(|g| g.status == "active")?;
        Some(One {
            source: "goal".into(),
            id: g.id.clone(),
            title: g.text.clone(),
            why,
            pinned,
            progress: None,
            progress_label: String::new(),
            focused_minutes: data.focus.minutes_on(day, &g.id, at),
        })
    };
    if let Some(b) = &data.focus.active {
        let one = match b.source.as_str() {
            "task" | "event" => from_event(&b.source_id, "In focus right now".into(), false)
                .filter(|o| !data.events.iter().any(|e| e.id == o.id && e.completed)),
            "goal" => from_goal(&b.source_id, "In focus right now".into(), false),
            _ => None,
        };
        return Some(one.unwrap_or(One {
            source: "free".into(),
            id: String::new(),
            title: b.title.clone(),
            why: "In focus right now".into(),
            pinned: false,
            progress: None,
            progress_label: String::new(),
            focused_minutes: 0,
        }));
    }
    if let Some(pin) = &data.one_thing {
        let found = match pin.kind.as_str() {
            "goal" => from_goal(&pin.id, "You chose this".into(), true),
            _ => data.events.iter().find(|e| e.id == pin.id && !e.completed).and_then(|_| from_event(&pin.id, "You chose this".into(), true)),
        };
        if found.is_some() {
            return found;
        }
    }
    let open: Vec<&TaskItem> = tasks.iter().filter(|t| !t.done).collect();
    let rank = |t: &&TaskItem| -> (u8, u8, String, String) {
        let tier = if t.overdue { 0 } else if t.date == day { 1 } else { 2 };
        let kind = match t.kind.as_str() { "deadline" => 0, "assignment" => 1, "task" => 2, _ => 3 };
        (tier, kind, t.date.clone(), t.start_time.clone().unwrap_or_else(|| "99:99".into()))
    };
    if let Some(t) = open.iter().copied().min_by_key(|t| rank(&t)) {
        return from_event(&t.id, due_phrase(t, day), false);
    }
    let g = data.profile.goals.iter().find(|g| g.status == "active" && !g.text.trim().is_empty())?;
    from_goal(&g.id, "A goal worth a little time today".into(), false)
}

fn next_up(data: &LearnerData, events: &[&CalendarEvent], day: &str, at: i64) -> Option<(NextUp, String)> {
    let mut best: Option<(&CalendarEvent, i64, i64)> = None;
    for e in events.iter().filter(|e| !e.completed) {
        let Some((s, en)) = bounds(e, day) else { continue };
        if en > at {
            best = Some((e, s, en));
            break;
        }
    }
    let (e, s, en) = best?;
    let mut prep = Vec::new();
    if let Some(m) = e.reminder_minutes {
        prep.push(Prep { kind: "reminder".into(), text: format!("Reminder {} before", mins_phrase(m as i64)), id: String::new(), done: false });
    }
    if !e.location.trim().is_empty() {
        prep.push(Prep { kind: "location".into(), text: first_line(&e.location, 120), id: String::new(), done: false });
    }
    let note = first_line(&e.notes, 140);
    if !note.is_empty() {
        prep.push(Prep { kind: "note".into(), text: note, id: String::new(), done: false });
    }
    for sub in e.subtasks.iter().filter(|s| !s.done).take(3) {
        prep.push(Prep { kind: "subtask".into(), text: sub.text.clone(), id: sub.id.clone(), done: sub.done });
    }
    let _ = data;
    Some((
        NextUp {
            id: e.id.clone(),
            title: e.title.clone(),
            kind: e.kind.clone(),
            starts_at: s,
            ends_at: Some(en),
            start_time: e.start_time.clone().unwrap_or_default(),
            end_time: e.end_time.clone(),
            location: e.location.clone(),
            in_progress: s <= at,
            prep,
        },
        e.id.clone(),
    ))
}

fn mins_phrase(m: i64) -> String {
    if m >= 60 && m % 60 == 0 {
        format!("{} hr", m / 60)
    } else if m >= 60 {
        format!("{} hr {} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

fn suggestion(data: &LearnerData, events: &[&CalendarEvent], next: Option<&NextUp>, view: &TodayView, day: &str, at: i64) -> Option<Suggestion> {
    // 1. Two things overlap later today.
    let timed: Vec<(&CalendarEvent, i64, i64)> =
        events.iter().filter(|e| !e.completed).filter_map(|e| bounds(e, day).map(|(s, en)| (*e, s, en))).filter(|(_, _, en)| *en > at).collect();
    for i in 0..timed.len() {
        for j in i + 1..timed.len() {
            let (a, b) = (timed[i], timed[j]);
            if a.1 < b.2 && b.1 < a.2 && a.0.end_time.is_some() | b.0.end_time.is_some() | (a.1 == b.1) {
                let at_time = clock12(b.0.start_time.as_deref().unwrap_or(""));
                return Some(Suggestion {
                    id: format!("conflict:{}:{}", a.0.id, b.0.id),
                    kind: "conflict".into(),
                    text: format!("“{}” and “{}” overlap around {at_time}.", a.0.title, b.0.title),
                    action_label: "Sort it out with Chalk".into(),
                    action: json!({ "type": "ask", "prompt": format!("“{}” and “{}” overlap today. Help me decide what to move.", a.0.title, b.0.title) }),
                });
            }
        }
    }
    // 2. A running focus block would spill into the next event.
    if let (Some(b), Some(n)) = (data.focus.active.as_ref().filter(|b| b.running()), next) {
        if !n.in_progress {
            let ends = at + b.remaining_secs(at).max(0);
            if ends > n.starts_at {
                let fit_min = ((n.starts_at - at) / 60).max(0);
                let planned = ((b.elapsed_secs(at) / 60) + fit_min).max(crate::focus::MIN_MINUTES as i64);
                let over = (ends - n.starts_at + 59) / 60;
                return Some(Suggestion {
                    id: format!("overrun:{}", b.id),
                    kind: "focus_overrun".into(),
                    text: format!("Your focus block runs {over} min into “{}”.", n.title),
                    action_label: "Wrap up before it".into(),
                    action: json!({ "type": "shortenFocus", "blockId": b.id, "plannedMinutes": planned }),
                });
            }
        }
    }
    // 3. The calendar changed after the briefing was written.
    if view.generated_at > 0 {
        let changed: Vec<&&CalendarEvent> = events.iter().filter(|e| !is_task(e) && e.updated_at > view.generated_at && e.created_at <= view.generated_at).collect();
        if let Some(e) = changed.first() {
            let text = if changed.len() == 1 {
                format!("“{}” changed after this briefing was written.", e.title)
            } else {
                format!("{} events changed after this briefing was written.", changed.len())
            };
            return Some(Suggestion {
                id: format!("changed:{}", e.id),
                kind: "changed".into(),
                text,
                action_label: "Rewrite the briefing".into(),
                action: json!({ "type": "refresh" }),
            });
        }
    }
    None
}

fn probes(events: &[&CalendarEvent], tasks: &[TaskItem], one: Option<&One>, data: &LearnerData, day: &str, at: i64) -> Vec<Probe> {
    let mut v = Vec::new();
    for e in events.iter().filter(|e| !e.completed && bounds(e, day).is_none_or(|(_, en)| en > at)).take(4) {
        let q = format!("{} {}", e.title, e.location);
        v.push(Probe { label: e.title.clone(), query: q, key: e.id.clone() });
    }
    for t in tasks.iter().filter(|t| !t.done).take(3) {
        v.push(Probe { label: t.title.clone(), query: t.title.clone(), key: t.id.clone() });
    }
    if let Some(o) = one {
        v.push(Probe { label: o.title.clone(), query: o.title.clone(), key: o.id.clone() });
    }
    for g in data.profile.goals.iter().filter(|g| g.status == "active").take(2) {
        v.push(Probe { label: g.text.chars().take(60).collect(), query: g.text.clone(), key: g.id.clone() });
    }
    v
}

// ---- overlay ----------------------------------------------------------------------------

fn event_detail(e: &CalendarEvent) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !e.location.trim().is_empty() {
        parts.push(first_line(&e.location, 80));
    } else {
        let n = first_line(&e.notes, 80);
        if !n.is_empty() {
            parts.push(n);
        }
    }
    parts.join(" · ")
}

fn widget(kind: &str, title: &str, subtitle: String, rows: Vec<TodayWidgetRow>, size: &str) -> TodayWidget {
    TodayWidget {
        id: new_id("tw"),
        kind: kind.into(),
        title: title.into(),
        subtitle,
        accent: accent_for(kind).into(),
        size: size.into(),
        rows,
    }
}

fn overlay(
    view: &mut TodayView,
    data: &LearnerData,
    events: &[&CalendarEvent],
    tasks: &[TaskItem],
    one: Option<&One>,
    cues: &[Cue],
    day: &str,
) {
    // The model's text rows on a card survive (its closing note on the agenda); data rows do not.
    let keep_notes = |w: &TodayWidget| -> Vec<TodayWidgetRow> {
        w.rows.iter().filter(|r| r.kind == "note" || r.kind == "heading").cloned().collect()
    };
    let take = |ws: &mut Vec<TodayWidget>, pred: &dyn Fn(&TodayWidget) -> bool| -> Option<TodayWidget> {
        ws.iter().position(pred).map(|i| ws.remove(i))
    };
    let mut ws = std::mem::take(&mut view.widgets);

    // Agenda
    let old = take(&mut ws, &|w| w.kind == "agenda");
    let rows: Vec<TodayWidgetRow> = events
        .iter()
        .filter(|e| !(is_task(e) && e.start_time.is_none()))
        .map(|e| TodayWidgetRow {
            kind: "agenda".into(),
            value: e.start_time.clone().unwrap_or_default(),
            text: e.title.clone(),
            detail: event_detail(e),
            done: e.completed,
            id: e.id.clone(),
            ref_kind: "event".into(),
            ..Default::default()
        })
        .collect();
    if !rows.is_empty() {
        let (title, subtitle, notes) = match &old {
            Some(o) => (if o.title.is_empty() { "Your day".to_string() } else { o.title.clone() }, o.subtitle.clone(), keep_notes(o)),
            None => ("Your day".to_string(), String::new(), vec![]),
        };
        let mut all = rows;
        all.extend(notes);
        ws.push(widget("agenda", &title, subtitle, all, "wide"));
    }

    // The one thing
    let old = take(&mut ws, &|w| w.kind == "focus");
    if let Some(o) = one {
        let mut rows = Vec::new();
        if let Some(p) = o.progress {
            rows.push(TodayWidgetRow { kind: "progress".into(), text: o.progress_label.clone(), progress: p, ..Default::default() });
        }
        rows.push(TodayWidgetRow { kind: "note".into(), text: o.why.clone(), ..Default::default() });
        if o.focused_minutes > 0 {
            rows.push(TodayWidgetRow { kind: "stat".into(), text: "Focused today".into(), value: format!("{} min", o.focused_minutes), ..Default::default() });
        }
        rows.push(TodayWidgetRow {
            kind: "action".into(),
            text: if data.focus.active.is_some() { "Focus is running".into() } else { "Start a focus block".into() },
            action: format!("Help me make progress on: {}", o.title),
            id: o.id.clone(),
            ref_kind: "focus".into(),
            ..Default::default()
        });
        let _ = old;
        ws.push(widget("focus", "The one thing", o.title.clone(), rows, ""));
    }

    // Tasks
    let old = take(&mut ws, &|w| w.kind == "tasks");
    if !tasks.is_empty() {
        let rows: Vec<TodayWidgetRow> = tasks
            .iter()
            .map(|t| TodayWidgetRow {
                kind: "check".into(),
                text: t.title.clone(),
                detail: if t.overdue { "Overdue".into() } else { String::new() },
                done: t.done,
                id: t.id.clone(),
                ref_kind: "task".into(),
                ..Default::default()
            })
            .collect();
        let (title, subtitle) = match &old {
            Some(o) if !o.title.is_empty() => (o.title.clone(), o.subtitle.clone()),
            _ => ("Loose ends".to_string(), "Small, finishable things.".to_string()),
        };
        ws.push(widget("tasks", &title, subtitle, rows, ""));
    }

    // Memory in context
    let old = take(&mut ws, &|w| w.kind == "memory" || w.title.to_lowercase().contains("keep in mind"));
    if !cues.is_empty() {
        let rows = cues
            .iter()
            .map(|c| TodayWidgetRow {
                kind: "note".into(),
                text: c.text.clone(),
                detail: c.why.clone(),
                learned: c.learned.clone(),
                id: c.memory_id.clone(),
                ref_kind: "memory".into(),
                ..Default::default()
            })
            .collect();
        ws.push(widget("memory", "Keep in mind", "From what you've told me".into(), rows, ""));
    } else if let Some(mut o) = old {
        o.kind = "memory".into();
        ws.push(o);
    }

    for w in &mut ws {
        if w.kind == "note" {
            w.kind = "memory".into();
        }
        w.accent = accent_for(&w.kind).into();
    }
    ws.sort_by_key(|w| kind_rank(&w.kind));
    let _ = day;
    view.widgets = ws;
}

/// Rewrite `view` from live data and return the `live` object for clients.
pub fn compose(
    data: &LearnerData,
    view: &mut TodayView,
    day: &str,
    at: i64,
    cues_for: impl FnOnce(&[Probe]) -> Vec<Cue>,
) -> Value {
    let events = events_on(data, day);
    let tasks = tasks(data, day, at);
    let one = pick_one(data, &tasks, day, at);
    let probes = probes(&events, &tasks, one.as_ref(), data, day, at);
    let cues = cues_for(&probes);
    let mut next = next_up(data, &events, day, at).map(|(n, _)| n);
    if let Some(n) = next.as_mut() {
        for c in cues.iter().filter(|c| c.key == n.id).take(2) {
            n.prep.push(Prep { kind: "memory".into(), text: c.text.clone(), id: c.memory_id.clone(), done: false });
        }
    }
    let suggestion = suggestion(data, &events, next.as_ref(), view, day, at);
    overlay(view, data, &events, &tasks, one.as_ref(), &cues, day);
    let briefing_at = if view.status == "ready" { view.ready_at.max(view.generated_at) } else { 0 };
    let synced = data.life.calendar_feed_last_sync;
    let (minutes, blocks) = data.focus.today(day, at);
    json!({
        "serverNow": at,
        "next": next,
        "suggestion": suggestion,
        "one": one,
        "tasks": tasks,
        "cues": cues,
        "briefingAt": briefing_at,
        "calendarSyncedAt": if synced > 0 { json!(synced) } else { Value::Null },
        "refreshedAt": briefing_at.max(synced),
        "focus": {
            "active": data.focus.active.as_ref().map(|b| b.to_json(at)),
            "todayMinutes": minutes,
            "blocksToday": blocks,
        },
    })
}

/// The agenda list in `GET /api/today`, with everything an editor needs.
pub fn agenda_json(events: &[&CalendarEvent]) -> Vec<Value> {
    events
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "title": e.title,
                "date": e.date,
                "startTime": e.start_time,
                "endTime": e.end_time,
                "kind": e.kind,
                "location": e.location,
                "notes": e.notes,
                "completed": e.completed,
                "recurrence": e.recurrence,
                "reminderMinutes": e.reminder_minutes,
                "subtasks": e.subtasks,
            })
        })
        .collect()
}

// ---- pinning the one thing ---------------------------------------------------------------

#[derive(Deserialize)]
pub struct PinInput {
    pub kind: String,
    pub id: String,
}

pub async fn pin_route(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<PinInput>) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if !matches!(body.kind.as_str(), "task" | "event" | "goal") {
        return json_error(StatusCode::BAD_REQUEST, "Pick a task, event or goal.");
    }
    let r = st.learners.update(&user.username, |d| {
        let exists = if body.kind == "goal" { d.goal(&body.id).is_some() } else { d.events.iter().any(|e| e.id == body.id) };
        if !exists {
            return Err("Nothing with that id.".to_string());
        }
        d.one_thing = Some(OnePin { kind: body.kind.clone(), id: body.id.clone(), pinned_at: now() });
        Ok(())
    });
    match r {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => {
            eprintln!("pin: {e}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save that.")
        }
    }
}

pub async fn unpin_route(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.learners.update(&user.username, |d| {
        d.one_thing = None;
        Ok(())
    }) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => {
            eprintln!("unpin: {e}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save that.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Subtask;

    fn ev(id: &str, title: &str, kind: &str, day: &str, start: Option<&str>, end: Option<&str>) -> CalendarEvent {
        CalendarEvent {
            id: id.into(),
            title: title.into(),
            date: day.into(),
            kind: kind.into(),
            start_time: start.map(Into::into),
            end_time: end.map(Into::into),
            recurrence: "none".into(),
            ..Default::default()
        }
    }

    fn day() -> String {
        today_local()
    }

    fn at(hhmm: &str) -> i64 {
        local_epoch(&day(), hhmm).unwrap()
    }

    #[test]
    fn next_up_skips_finished_events_and_counts_down() {
        let mut d = LearnerData::fresh("t");
        d.events.push(ev("a", "Standup", "event", &day(), Some("09:00"), Some("09:30")));
        d.events.push(ev("b", "Dentist", "appointment", &day(), Some("15:00"), Some("16:00")));
        d.events[1].location = "Market Street".into();
        d.events[1].reminder_minutes = Some(30);
        let events = events_on(&d, &day());
        let (n, _) = next_up(&d, &events, &day(), at("11:00")).unwrap();
        assert_eq!(n.title, "Dentist");
        assert_eq!(n.starts_at - at("11:00"), 4 * 3600);
        assert!(!n.in_progress);
        assert!(n.prep.iter().any(|p| p.kind == "location"));
        assert!(n.prep.iter().any(|p| p.text.contains("30 min")));
        let (n, _) = next_up(&d, &events, &day(), at("09:10")).unwrap();
        assert!(n.in_progress && n.title == "Standup");
    }

    #[test]
    fn one_thing_follows_completion_and_the_pin() {
        let mut d = LearnerData::fresh("t");
        d.events.push(ev("t1", "Print form", "task", &day(), None, None));
        d.events.push(ev("t2", "Ship draft", "deadline", &day(), None, None));
        let t = tasks(&d, &day(), at("10:00"));
        assert_eq!(pick_one(&d, &t, &day(), at("10:00")).unwrap().id, "t2", "a deadline beats a task");
        d.events[1].completed = true;
        d.events[1].updated_at = at("10:00");
        let t = tasks(&d, &day(), at("10:01"));
        assert_eq!(pick_one(&d, &t, &day(), at("10:01")).unwrap().id, "t1", "completing moves on");
        d.one_thing = Some(OnePin { kind: "task".into(), id: "t1".into(), pinned_at: 1 });
        d.events.push(ev("t3", "Overdue thing", "task", &add_days(&day(), -1), None, None));
        let t = tasks(&d, &day(), at("10:01"));
        let one = pick_one(&d, &t, &day(), at("10:01")).unwrap();
        assert!(one.pinned && one.id == "t1", "a pin outranks urgency");
        d.one_thing = None;
        assert_eq!(pick_one(&d, &t, &day(), at("10:01")).unwrap().id, "t3", "overdue comes first unpinned");
    }

    #[test]
    fn progress_comes_from_subtasks() {
        let mut d = LearnerData::fresh("t");
        let mut e = ev("t1", "Draft", "task", &day(), None, None);
        e.subtasks = vec![
            Subtask { id: "a".into(), text: "x".into(), done: true, ..Default::default() },
            Subtask { id: "b".into(), text: "y".into(), ..Default::default() },
        ];
        d.events.push(e);
        let t = tasks(&d, &day(), at("10:00"));
        let one = pick_one(&d, &t, &day(), at("10:00")).unwrap();
        assert_eq!(one.progress, Some(0.5));
        assert_eq!(one.progress_label, "1 of 2 steps");
    }

    #[test]
    fn overlap_and_overrun_suggest_an_adjustment() {
        let mut d = LearnerData::fresh("t");
        d.events.push(ev("a", "Call", "event", &day(), Some("15:00"), Some("16:00")));
        d.events.push(ev("b", "Dentist", "appointment", &day(), Some("15:30"), Some("16:30")));
        let events = events_on(&d, &day());
        let view = TodayView::default();
        let s = suggestion(&d, &events, None, &view, &day(), at("12:00")).unwrap();
        assert_eq!(s.kind, "conflict");

        let mut d = LearnerData::fresh("t");
        d.events.push(ev("b", "Dentist", "appointment", &day(), Some("15:00"), Some("16:00")));
        crate::focus::start(
            &mut d,
            crate::focus::StartInput { title: Some("Write".into()), minutes: Some(60), ..Default::default() },
            at("14:30"),
        )
        .unwrap();
        let events = events_on(&d, &day());
        let (n, _) = next_up(&d, &events, &day(), at("14:30")).unwrap();
        let s = suggestion(&d, &events, Some(&n), &view, &day(), at("14:30")).unwrap();
        assert_eq!(s.kind, "focus_overrun");
        assert_eq!(s.action["plannedMinutes"], 30);
    }

    #[test]
    fn compose_rewrites_cards_from_live_data_in_a_stable_order() {
        let mut d = LearnerData::fresh("t");
        d.events.push(ev("a", "Dentist", "appointment", &day(), Some("15:00"), Some("16:00")));
        d.events.push(ev("t1", "Print form", "task", &day(), None, None));
        let mut view = TodayView {
            status: "ready".into(),
            generated_at: 10,
            ready_at: 10,
            widgets: vec![
                TodayWidget { kind: "links".into(), title: "Worth a glance".into(), accent: "coral".into(), rows: vec![TodayWidgetRow { kind: "link".into(), ..Default::default() }], ..Default::default() },
                TodayWidget { kind: "note".into(), title: "Keep in mind".into(), rows: vec![TodayWidgetRow { kind: "note".into(), text: "model prose".into(), ..Default::default() }], ..Default::default() },
            ],
            ..Default::default()
        };
        let live = compose(&d, &mut view, &day(), at("10:00"), |_| Vec::new());
        let kinds: Vec<&str> = view.widgets.iter().map(|w| w.kind.as_str()).collect();
        assert_eq!(kinds, ["agenda", "focus", "tasks", "memory", "links"]);
        assert_eq!(view.widgets[0].accent, "mint");
        assert_eq!(view.widgets[1].accent, "coral");
        assert_eq!(view.widgets[4].accent, "sun", "accents follow meaning, not the model's pick");
        assert_eq!(view.widgets[0].rows[0].id, "a");
        assert_eq!(view.widgets[2].rows[0].ref_kind, "task");
        assert_eq!(live["next"]["title"], "Dentist");
        assert_eq!(live["one"]["id"], "t1");
    }
}
