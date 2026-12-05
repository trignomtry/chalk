//! The life-assistant toolbox.
//!
//! These are the only tools the model is offered. Study, Canvas and research tools still exist
//! in the codebase (see `tools.rs`, `resources.rs`, `canvas_tools.rs`) but are intentionally not
//! listed here: they are dormant, invisible to both the model and the person.
//!
//! Every write tool has a real effect on the person's own data. Calendar writes respect the
//! calendar permission, detect conflicts and produce a visible artifact.

use std::sync::Arc;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{Value, json};

use crate::{
    AppState,
    learner::{
        self, CalendarEvent, CalendarProposal, LearnerData, add_days, days_between, new_id, now,
        parse_date, today_local,
    },
    memory, web,
};

#[derive(Clone)]
pub struct ToolCtx {
    pub st: Arc<AppState>,
    pub username: String,
}

pub struct Outcome {
    pub ok: bool,
    pub summary: String,
    pub model: String,
    pub ui: Vec<Value>,
    pub ask: Option<Value>,
}

impl Outcome {
    pub fn ok(summary: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            model: model.into(),
            ui: Vec::new(),
            ask: None,
        }
    }

    pub fn err(model: impl Into<String>) -> Self {
        let model = model.into();
        let first = model.lines().next().unwrap_or("Couldn't do that").trim();
        let summary = if first.chars().count() > 150 {
            format!("{}…", first.chars().take(149).collect::<String>())
        } else {
            first.to_string()
        };
        Self {
            ok: false,
            summary,
            model,
            ui: Vec::new(),
            ask: None,
        }
    }

    pub fn ui(mut self, event: Value) -> Self {
        self.ui.push(event);
        self
    }

    pub fn event_card(mut self, event: &CalendarEvent, subtitle: &str) -> Self {
        self.ui.push(json!({
            "type": "artifact", "kind": "event", "id": event.id, "title": event.title,
            "subtitle": subtitle, "date": event.date
        }));
        self.ui.push(json!({ "type": "refresh", "target": "calendar" }));
        self
    }

    pub fn memory_card(mut self, text: &str) -> Self {
        let short: String = text.chars().take(90).collect();
        self.ui.push(json!({
            "type": "artifact", "kind": "memory", "id": "memory",
            "title": "Updated memory.md", "subtitle": short
        }));
        self.ui.push(json!({ "type": "refresh", "target": "memory" }));
        self
    }
}

pub fn tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": { "name": name, "description": description, "parameters": parameters }
    })
}

/// Only life tools. Keep this list small enough for a 2B local model.
pub fn definitions(_ctx: &ToolCtx) -> Vec<Value> {
    vec![
        tool(
            "list_calendar",
            "Read calendar events, tasks and reminders in a date range. Use this before answering questions about the schedule.",
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "YYYY-MM-DD, default today" },
                    "to": { "type": "string", "description": "YYYY-MM-DD, default 14 days out" }
                }
            }),
        ),
        tool(
            "create_calendar_event",
            "Add a real event, appointment, task, reminder or deadline to the calendar. Use immediately when the person asks to schedule, remind or plan something.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "date": { "type": "string", "description": "YYYY-MM-DD. Also accepts today, tomorrow, or a weekday name." },
                    "start_time": { "type": "string", "description": "HH:MM. Omit for all-day." },
                    "end_time": { "type": "string", "description": "HH:MM. Optional." },
                    "kind": { "type": "string", "enum": ["event", "appointment", "task", "reminder", "deadline", "travel", "focus", "personal", "other"] },
                    "notes": { "type": "string" },
                    "location": { "type": "string", "description": "Address, room, link or phone number." },
                    "reminder_minutes": { "type": "integer", "description": "Minutes before it to nudge. Default 15 for timed events." },
                    "recurrence": { "type": "string", "enum": ["none", "daily", "weekly", "monthly", "weekdays"] },
                    "force": { "type": "boolean", "description": "Only after the person accepts an overlap." }
                },
                "required": ["title", "date"]
            }),
        ),
        tool(
            "update_calendar_event",
            "Move, rename, reschedule or complete an existing calendar item.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string", "description": "New title, or a title fragment if id is unknown." },
                    "date": { "type": "string" },
                    "start_time": { "type": "string" },
                    "end_time": { "type": "string" },
                    "kind": { "type": "string" },
                    "notes": { "type": "string" },
                    "location": { "type": "string" },
                    "recurrence": { "type": "string" },
                    "completed": { "type": "boolean" },
                    "force": { "type": "boolean" }
                }
            }),
        ),
        tool(
            "delete_calendar_event",
            "Remove a calendar item the person no longer wants. Match by id or a distinctive title fragment.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "date": { "type": "string" }
                }
            }),
        ),
        tool(
            "get_today",
            "Read the current date and time, today's agenda, overdue tasks and the next week in one call.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "remember",
            "Save a durable fact about the person in memory.md: a preference, relationship, goal, date, commitment or useful detail. Do not save small talk.",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "The fact, stated plainly." },
                    "section": { "type": "string", "enum": ["about", "preferences", "people", "goals", "dates", "notes"] }
                },
                "required": ["text"]
            }),
        ),
        tool(
            "forget_memory",
            "Remove a fact from memory.md when the person says it is wrong or asks Chalk to forget it.",
            json!({
                "type": "object",
                "properties": { "text": { "type": "string", "description": "A distinctive phrase from the memory." } },
                "required": ["text"]
            }),
        ),
        tool(
            "search_memory",
            "Search memory.md before asking the person to repeat something they may already have told Chalk.",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
        ),
        tool(
            "search_conversation",
            "Search older messages in the long conversation for a detail, commitment or decision that is no longer in the current context window.",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
        ),
        tool(
            "web_search",
            "Search the public web for current information. Returns titles, URLs and snippets. Cite the source titles and links in the answer.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 8 }
                },
                "required": ["query"]
            }),
        ),
        tool(
            "open_website",
            "Open a public web page and read its text. Use after web_search when a snippet is not enough.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"]
            }),
        ),
        tool(
            "set_heartbeat",
            "Turn the periodic self-check on or off, or change how often Chalk wakes up.",
            json!({
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" },
                    "minutes": { "type": "integer", "minimum": 5, "maximum": 120 }
                }
            }),
        ),
        tool(
            "pause_assistant",
            "Stop proactive messages and automatic wake-ups for a while. Chat still works. Use when the person says stop, not now, or be quiet.",
            json!({
                "type": "object",
                "properties": { "hours": { "type": "integer", "minimum": 1, "maximum": 168 } }
            }),
        ),
        tool(
            "resume_assistant",
            "Undo a pause and let Chalk check in again.",
            json!({ "type": "object", "properties": {} }),
        ),
    ]
}

pub async fn execute(ctx: &ToolCtx, name: &str, args: &Value) -> Outcome {
    match name {
        "list_calendar" => list_calendar(ctx, args),
        "create_calendar_event" => create_event(ctx, args).await,
        "update_calendar_event" => update_event(ctx, args),
        "delete_calendar_event" => delete_event(ctx, args),
        "get_today" => get_today(ctx),
        "remember" => remember(ctx, args),
        "forget_memory" => forget(ctx, args),
        "search_memory" => search_memory(ctx, args),
        "search_conversation" => search_conversation(ctx, args),
        "web_search" => web_search(ctx, args).await,
        "open_website" => open_website(ctx, args).await,
        "set_heartbeat" => set_heartbeat(ctx, args),
        "pause_assistant" => pause(ctx, args),
        "resume_assistant" => resume(ctx),
        other => Outcome::err(format!("Unknown tool: {other}")),
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn int_arg(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

const KINDS: [&str; 9] = [
    "event",
    "appointment",
    "task",
    "reminder",
    "deadline",
    "travel",
    "focus",
    "personal",
    "other",
];

fn normalize_kind(kind: &str) -> String {
    let kind = kind.trim().to_lowercase();
    if KINDS.contains(&kind.as_str()) {
        kind
    } else {
        match kind.as_str() {
            "meeting" | "call" | "calendar" | "birthday" | "date" => "appointment",
            "todo" | "chore" => "task",
            "due" | "assignment" => "deadline",
            "flight" | "train" | "trip" => "travel",
            "work" | "deep work" => "focus",
            "reminder" | "nudge" => "reminder",
            _ => "other",
        }
        .to_string()
    }
}

fn normalize_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if parse_date(raw).is_some() {
        return Some(raw.to_string());
    }
    let lower = raw.to_lowercase();
    let today = Local::now().date_naive();
    let offset = match lower.as_str() {
        "today" | "now" => 0,
        "tomorrow" | "tmrw" => 1,
        "yesterday" => -1,
        _ => {
            let weekday = match lower.trim_end_matches('s') {
                "monday" | "mon" => Some(chrono::Weekday::Mon),
                "tuesday" | "tue" | "tues" => Some(chrono::Weekday::Tue),
                "wednesday" | "wed" => Some(chrono::Weekday::Wed),
                "thursday" | "thu" | "thur" | "thurs" => Some(chrono::Weekday::Thu),
                "friday" | "fri" => Some(chrono::Weekday::Fri),
                "saturday" | "sat" => Some(chrono::Weekday::Sat),
                "sunday" | "sun" => Some(chrono::Weekday::Sun),
                _ => None,
            };
            weekday.map(|w| {
                let mut delta = (w.num_days_from_monday() as i64
                    - today.weekday().num_days_from_monday() as i64)
                    % 7;
                if delta <= 0 {
                    delta += 7;
                }
                delta
            })?
        }
    };
    Some((today + Duration::days(offset)).format("%Y-%m-%d").to_string())
}

fn normalize_time(raw: &str) -> Option<String> {
    let raw = raw.trim().to_lowercase().replace(' ', "");
    if raw.is_empty() {
        return None;
    }
    if let Ok(t) = NaiveTime::parse_from_str(&raw, "%H:%M") {
        return Some(t.format("%H:%M").to_string());
    }
    let (time, pm) = if let Some(t) = raw.strip_suffix("pm") {
        (t, true)
    } else if let Some(t) = raw.strip_suffix("am") {
        (t, false)
    } else {
        (raw.as_str(), false)
    };
    let (h, m) = time.split_once(':').unwrap_or((time, "0"));
    let mut hour: u32 = h.parse().ok()?;
    let minute: u32 = m.parse().ok()?;
    if minute > 59 || hour > 23 {
        return None;
    }
    if pm && hour < 12 {
        hour += 12;
    }
    if !pm && hour == 12 && raw.ends_with("am") {
        hour = 0;
    }
    Some(format!("{hour:02}:{minute:02}"))
}

fn event_when(e: &CalendarEvent) -> String {
    let day = day_label(&e.date);
    match &e.start_time {
        Some(t) => match &e.end_time {
            Some(end) => format!("{day} {t}–{end}"),
            None => format!("{day} at {t}"),
        },
        None => format!("{day} (all day)"),
    }
}

fn event_line(e: &CalendarEvent) -> String {
    let mut s = format!(
        "- [{}] {} · {} · {}{}{}",
        e.id,
        event_when(e),
        e.kind,
        e.title,
        if e.location.trim().is_empty() {
            String::new()
        } else {
            format!(" @ {}", e.location.trim())
        },
        if e.completed { " · done" } else { "" }
    );
    if !e.notes.trim().is_empty() {
        s.push_str(&format!(" — {}", e.notes.trim().chars().take(160).collect::<String>()));
    }
    s
}

fn find_event<'a>(data: &'a LearnerData, args: &Value) -> Result<&'a CalendarEvent, String> {
    if let Some(id) = args.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return data
            .events
            .iter()
            .find(|e| e.id == id.trim())
            .ok_or_else(|| "No calendar item has that id. Use list_calendar to find it.".to_string());
    }
    let needle = str_arg(args, "title").to_lowercase();
    if needle.is_empty() {
        return Err("Give the id or enough of the title to find the item.".into());
    }
    let date = str_arg(args, "date");
    let mut matches: Vec<&CalendarEvent> = data
        .events
        .iter()
        .filter(|e| e.title.to_lowercase().contains(&needle))
        .filter(|e| date.is_empty() || e.date == date)
        .collect();
    matches.sort_by(|a, b| b.date.cmp(&a.date));
    match matches.first() {
        Some(e) => Ok(e),
        None => Err(format!("I couldn't find a calendar item matching “{needle}”.")),
    }
}

fn list_calendar(ctx: &ToolCtx, args: &Value) -> Outcome {
    let Ok(data) = ctx.st.learners.read(&ctx.username, |d| d.clone()) else {
        return Outcome::err("Could not read the calendar.");
    };
    let from = normalize_date(str_arg(args, "from")).unwrap_or_else(today_local);
    let to = normalize_date(str_arg(args, "to")).unwrap_or_else(|| add_days(&from, 14));
    let mut lines = Vec::new();
    let mut occurrences: Vec<(String, &CalendarEvent)> = Vec::new();
    for event in &data.events {
        for date in learner::expand_dates(event, &from, &to) {
            occurrences.push((date, event));
        }
    }
    occurrences.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.start_time.cmp(&b.1.start_time))
    });
    for (date, event) in occurrences {
        let mut copy = event.clone();
        copy.date = date;
        lines.push(event_line(&copy));
    }
    let text = if lines.is_empty() {
        "Nothing on the calendar in that range.".to_string()
    } else {
        lines.join("\n")
    };
    Outcome::ok(
        format!(
            "{} item{} from {} to {}",
            lines.len(),
            if lines.len() == 1 { "" } else { "s" },
            from,
            to
        ),
        format!("Calendar {from} → {to}:\n{text}"),
    )
}

async fn create_event(ctx: &ToolCtx, args: &Value) -> Outcome {
    let title = str_arg(args, "title");
    if title.is_empty() {
        return Outcome::err("An event needs a title.");
    }
    let Some(date) = normalize_date(str_arg(args, "date")) else {
        return Outcome::err("I need a real date (YYYY-MM-DD, today, tomorrow, or a weekday).");
    };
    let start_time = normalize_time(str_arg(args, "start_time"));
    if !str_arg(args, "start_time").is_empty() && start_time.is_none() {
        return Outcome::err("Start time must be something like 15:30 or 3:30pm.");
    }
    let end_time = normalize_time(str_arg(args, "end_time"));
    if start_time.is_some() && end_time.is_some() && end_time <= start_time {
        return Outcome::err("End time must be after start time.");
    }
    let kind = normalize_kind(str_arg(args, "kind"));
    let reminder = int_arg(args, "reminder_minutes")
        .map(|m| m.clamp(0, 10_080) as i32)
        .or_else(|| start_time.as_ref().map(|_| 15));
    let t = now();
    let event = CalendarEvent {
        id: new_id("ev"),
        title: title.chars().take(180).collect(),
        date,
        start_time,
        end_time,
        kind,
        subject_id: None,
        notes: str_arg(args, "notes").chars().take(1000).collect(),
        source: "ai".into(),
        updated_by: Some("ai".into()),
        confirmed: true,
        recurrence: match str_arg(args, "recurrence") {
            "daily" => "daily",
            "weekly" => "weekly",
            "monthly" => "monthly",
            "weekdays" => "weekdays",
            _ => "none",
        }
        .into(),
        recurrence_until: None,
        reminder_minutes: reminder,
        completed: false,
        external_id: None,
        subtasks: Vec::new(),
        document_ids: Vec::new(),
        location: str_arg(args, "location").chars().take(300).collect(),
        created_at: t,
        updated_at: t,
    };

    let data = ctx.st.learners.read(&ctx.username, |d| d.clone()).unwrap_or_default();
    if !data.settings.ai_calendar_write {
        let mut draft = event.clone();
        draft.id = new_id("ev");
        draft.source = "ai".into();
        let reason = str_arg(args, "notes");
        let proposal = CalendarProposal {
            id: new_id("prop"),
            action: "create".into(),
            event_id: None,
            event: Some(draft),
            reason: if reason.is_empty() {
                "Add this to your calendar?".into()
            } else {
                reason.to_string()
            },
            status: "pending".into(),
            created_at: t,
            resolved_at: None,
            result: String::new(),
        };
        let title = event.title.clone();
        let when = event_when(&event);
        let _ = ctx.st.learners.update(&ctx.username, move |d| {
            d.proposals.push(proposal);
            Ok(())
        });
        return Outcome::ok(
            format!("Proposed “{title}” for {when}"),
            "Calendar editing is off, so I made a proposal. Tell the person to approve it in the calendar panel.".to_string(),
        )
        .ui(json!({ "type": "refresh", "target": "calendar" }));
    }
    let conflicts = if event.start_time.is_some() {
        learner::conflicts_for(&data, &event, None)
    } else {
        Vec::new()
    };
    if !conflicts.is_empty() && !bool_arg(args, "force").unwrap_or(false) {
        let names = conflicts
            .iter()
            .take(3)
            .map(|c| format!("{} ({})", c.title, c.date))
            .collect::<Vec<_>>()
            .join(", ");
        return Outcome::err(format!(
            "That overlaps with {names}. Choose another time, or ask the person whether to keep both."
        ));
    }
    let saved = event.clone();
    let when = event_when(&saved);
    let title = saved.title.clone();
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        d.events.push(saved.clone());
        d.updated_at = now();
        Ok(())
    });
    match result {
        Ok(()) => {
            let _ = memory::append(
                &ctx.st.learners,
                &ctx.username,
                "notes",
                &format!("Scheduled “{title}” — {when}"),
            );
            Outcome::ok(
                format!("Added “{title}” — {when}"),
                format!("Created: {title} · {when}. Calendar artifact shown."),
            )
            .event_card(&event, &when)
        }
        Err(e) => Outcome::err(format!("Couldn't save the event: {e}")),
    }
}

fn update_event(ctx: &ToolCtx, args: &Value) -> Outcome {
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(_) => return Outcome::err("Could not read the calendar."),
    };
    if !data.settings.ai_calendar_write {
        return Outcome::err(
            "Calendar editing is off in Settings, so I can't change the event directly. Ask the person to turn it on, or approve the change from the calendar panel.",
        );
    }
    let found = match find_event(&data, args) {
        Ok(e) => e.clone(),
        Err(e) => return Outcome::err(e),
    };
    let mut event = found.clone();
    if let Some(title) = args.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
        // If the title was only used to find the item, don't rename it accidentally.
        let searching_by_title = args.get("id").and_then(Value::as_str).is_none();
        if !searching_by_title || !event.title.to_lowercase().contains(&title.to_lowercase()) {
            event.title = title.trim().chars().take(180).collect();
        }
    }
    if let Some(date) = args.get("date").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
        match normalize_date(date) {
            Some(d) => event.date = d,
            None => return Outcome::err("That date isn't valid."),
        }
    }
    if args.get("start_time").is_some() {
        let raw = str_arg(args, "start_time");
        if raw.is_empty() {
            event.start_time = None;
        } else {
            match normalize_time(raw) {
                Some(t) => event.start_time = Some(t),
                None => return Outcome::err("Start time must be HH:MM."),
            }
        }
    }
    if args.get("end_time").is_some() {
        let raw = str_arg(args, "end_time");
        if raw.is_empty() {
            event.end_time = None;
        } else {
            match normalize_time(raw) {
                Some(t) => event.end_time = Some(t),
                None => return Outcome::err("End time must be HH:MM."),
            }
        }
    }
    if let Some(kind) = args.get("kind").and_then(Value::as_str) {
        event.kind = normalize_kind(kind);
    }
    if let Some(notes) = args.get("notes").and_then(Value::as_str) {
        event.notes = notes.chars().take(1000).collect();
    }
    if let Some(location) = args.get("location").and_then(Value::as_str) {
        event.location = location.chars().take(300).collect();
    }
    if let Some(rec) = args.get("recurrence").and_then(Value::as_str) {
        event.recurrence = match rec {
            "daily" | "weekly" | "monthly" | "weekdays" => rec,
            _ => "none",
        }
        .into();
    }
    if let Some(done) = bool_arg(args, "completed") {
        event.completed = done;
    }
    event.confirmed = true;
    event.updated_by = Some("ai".into());
    event.updated_at = now();
    let conflicts = if event.start_time.is_some() {
        learner::conflicts_for(&data, &event, Some(&event.id))
    } else {
        Vec::new()
    };
    if !conflicts.is_empty() && !bool_arg(args, "force").unwrap_or(false) {
        return Outcome::err(format!(
            "That new time overlaps with {}.",
            conflicts
                .iter()
                .take(2)
                .map(|c| c.title.clone())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let saved = event.clone();
    let when = event_when(&saved);
    let title = saved.title.clone();
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        if let Some(existing) = d.events.iter_mut().find(|e| e.id == saved.id) {
            *existing = saved.clone();
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            let _ = memory::append(
                &ctx.st.learners,
                &ctx.username,
                "notes",
                &format!("Updated “{title}” — {when}"),
            );
            Outcome::ok(
                format!("Updated “{title}” — {when}"),
                format!("Updated: {title} · {when}."),
            )
            .event_card(&event, &when)
        }
        Err(e) => Outcome::err(format!("Couldn't update it: {e}")),
    }
}

fn delete_event(ctx: &ToolCtx, args: &Value) -> Outcome {
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(_) => return Outcome::err("Could not read the calendar."),
    };
    if !data.settings.ai_calendar_write {
        return Outcome::err(
            "Calendar editing is off in Settings, so I can't remove the event directly.",
        );
    }
    let event = match find_event(&data, args) {
        Ok(e) => e.clone(),
        Err(e) => return Outcome::err(e),
    };
    let title = event.title.clone();
    let id = event.id.clone();
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        d.events.retain(|e| e.id != id);
        Ok(())
    });
    match result {
        Ok(()) => {
            let _ = memory::append(
                &ctx.st.learners,
                &ctx.username,
                "notes",
                &format!("Removed from the calendar: “{title}”"),
            );
            Outcome::ok(
                format!("Removed “{title}”"),
                format!("Deleted “{title}” from the calendar."),
            )
            .ui(json!({ "type": "refresh", "target": "calendar" }))
        }
        Err(e) => Outcome::err(format!("Couldn't delete it: {e}")),
    }
}

fn get_today(ctx: &ToolCtx) -> Outcome {
    let Ok(data) = ctx.st.learners.read(&ctx.username, |d| d.clone()) else {
        return Outcome::err("Could not read your day.");
    };
    let now_local = Local::now();
    let today = today_local();
    let week_end = add_days(&today, 7);
    let mut today_lines: Vec<(String, String)> = Vec::new();
    let mut later: Vec<(String, String)> = Vec::new();
    for event in &data.events {
        for date in learner::expand_dates(event, &today, &week_end) {
            let mut copy = event.clone();
            copy.date = date.clone();
            let line = event_line(&copy);
            let key = format!("{date} {}", copy.start_time.clone().unwrap_or_default());
            if date == today {
                today_lines.push((key, line));
            } else {
                later.push((key, line));
            }
        }
    }
    today_lines.sort_by(|a, b| a.0.cmp(&b.0));
    later.sort_by(|a, b| a.0.cmp(&b.0));
    let today_text = today_lines.into_iter().map(|(_, l)| l).collect::<Vec<_>>();
    let later_text = later.into_iter().map(|(_, l)| l).collect::<Vec<_>>();
    let overdue: Vec<String> = data
        .events
        .iter()
        .filter(|e| !e.completed && e.date < today && (e.kind == "task" || e.kind == "deadline"))
        .map(event_line)
        .collect();
    let text = format!(
        "Now: {} {} {}\n\nTODAY\n{}\n\nOVERDUE\n{}\n\nNEXT 7 DAYS\n{}",
        now_local.format("%A"),
        now_local.format("%Y-%m-%d"),
        now_local.format("%H:%M"),
        if today_text.is_empty() {
            "Nothing scheduled.".to_string()
        } else {
            today_text.join("\n")
        },
        if overdue.is_empty() {
            "None.".to_string()
        } else {
            overdue.join("\n")
        },
        if later_text.is_empty() {
            "Nothing scheduled.".to_string()
        } else {
            later_text.join("\n")
        }
    );
    Outcome::ok(
        format!(
            "{} thing{} today",
            today_text.len(),
            if today_text.len() == 1 { "" } else { "s" }
        ),
        text,
    )
}

fn remember(ctx: &ToolCtx, args: &Value) -> Outcome {
    let text = str_arg(args, "text");
    if text.is_empty() {
        return Outcome::err("There's nothing to remember.");
    }
    let section = match str_arg(args, "section") {
        "about" => "about",
        "preferences" => "preferences",
        "people" => "people",
        "goals" => "goals",
        "dates" => "dates",
        _ => "notes",
    };
    match memory::append(&ctx.st.learners, &ctx.username, section, text) {
        Ok(()) => Outcome::ok(
            "Saved to memory.md",
            format!("Saved to memory.md under {section}: {text}"),
        )
        .memory_card(text),
        Err(e) => Outcome::err(format!("Couldn't update memory.md: {e}")),
    }
}

fn forget(ctx: &ToolCtx, args: &Value) -> Outcome {
    let needle = str_arg(args, "text");
    if needle.is_empty() {
        return Outcome::err("Tell me which memory to remove.");
    }
    match memory::forget(&ctx.st.learners, &ctx.username, needle) {
        Ok(0) => Outcome::err(format!("I couldn't find “{needle}” in memory.md.")),
        Ok(n) => Outcome::ok(
            format!("Removed {n} memory line(s)"),
            format!("Removed {n} matching line(s) from memory.md."),
        )
        .memory_card("Removed an outdated detail"),
        Err(e) => Outcome::err(format!("Couldn't update memory.md: {e}")),
    }
}

fn search_memory(ctx: &ToolCtx, args: &Value) -> Outcome {
    let query = str_arg(args, "query");
    let text = ctx.st.learners.read_memory(&ctx.username).unwrap_or_default();
    let hits = memory::search(&text, query, 12);
    if hits.is_empty() {
        return Outcome::ok(
            "No matching memory",
            "Nothing in memory.md matches that. Ask the person instead of guessing.".to_string(),
        );
    }
    Outcome::ok(
        format!("{} memory match{}", hits.len(), if hits.len() == 1 { "" } else { "es" }),
        format!("Memory matches for “{query}”:\n{}", hits.join("\n")),
    )
}

fn search_conversation(ctx: &ToolCtx, args: &Value) -> Outcome {
    let query = str_arg(args, "query").to_lowercase();
    if query.is_empty() {
        return Outcome::err("What should I look for?");
    }
    let words: Vec<&str> = query.split_whitespace().filter(|w| w.chars().count() > 2).collect();
    let Ok(data) = ctx.st.learners.read(&ctx.username, |d| d.clone()) else {
        return Outcome::err("Could not search the conversation.");
    };
    let mut hits: Vec<(usize, i64, String)> = Vec::new();
    if let Some(thread) = data.thread(None) {
        for message in &thread.messages {
            let low = message.content.to_lowercase();
            let score = words.iter().filter(|w| low.contains(**w)).count();
            if score == 0 {
                continue;
            }
            let snippet: String = message.content.chars().take(480).collect();
            let who = if message.role == "user" { "You" } else { "Chalk" };
            hits.push((score, message.at, format!("[{who}] {snippet}")));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    if hits.is_empty() {
        return Outcome::ok(
            "No matching messages",
            "Nothing in the stored conversation matches that.".to_string(),
        );
    }
    let lines: Vec<String> = hits.into_iter().take(6).map(|(_, _, line)| line).collect();
    Outcome::ok(
        format!("Found {} conversation match(es)", lines.len()),
        format!("Conversation matches for “{query}”:\n{}", lines.join("\n---\n")),
    )
}

async fn web_search(ctx: &ToolCtx, args: &Value) -> Outcome {
    let query = str_arg(args, "query");
    if query.is_empty() {
        return Outcome::err("A web search needs a query.");
    }
    let limit = int_arg(args, "limit").unwrap_or(5).clamp(1, 8) as usize;
    match web::search(&ctx.st.http, query, limit).await {
        Ok(hits) if !hits.is_empty() => {
            let mut text = format!("Web results for “{query}”:\n");
            for (i, hit) in hits.iter().enumerate() {
                text.push_str(&format!(
                    "{}. {} — {}\n   {}\n",
                    i + 1,
                    hit.title,
                    hit.url,
                    hit.snippet
                ));
            }
            let sources = hits
                .iter()
                .map(|h| json!({ "title": h.title, "url": h.url }))
                .collect::<Vec<_>>();
            Outcome::ok(
                format!("Searched the web for “{query}” · {} result{}", hits.len(), if hits.len() == 1 { "" } else { "s" }),
                text,
            )
            .ui(json!({ "type": "sources", "items": sources }))
        }
        Ok(_) => Outcome::err("The search came back empty. Try different words."),
        Err(e) => Outcome::err(e),
    }
}

async fn open_website(ctx: &ToolCtx, args: &Value) -> Outcome {
    let url = str_arg(args, "url");
    if url.is_empty() {
        return Outcome::err("Which page should I open?");
    }
    match web::fetch_page(&ctx.st.http, url).await {
        Ok(page) => {
            let mut text = format!("Page: {}\nURL: {}\n", page.title, page.url);
            if !page.description.trim().is_empty() {
                text.push_str(&format!("Description: {}\n", page.description));
            }
            text.push_str("\n");
            text.push_str(&page.text);
            Outcome::ok(
                format!("Read “{}”", page.title),
                text,
            )
            .ui(json!({ "type": "sources", "items": [{ "title": page.title, "url": page.url }] }))
        }
        Err(e) => Outcome::err(e),
    }
}

fn set_heartbeat(ctx: &ToolCtx, args: &Value) -> Outcome {
    let enabled = bool_arg(args, "enabled");
    let minutes = int_arg(args, "minutes").map(|m| m.clamp(5, 120));
    if enabled.is_none() && minutes.is_none() {
        return Outcome::err("Say whether to enable the check-in or how often it should run.");
    }
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        if let Some(enabled) = enabled {
            d.settings.heartbeat_enabled = enabled;
        }
        if let Some(minutes) = minutes {
            d.settings.heartbeat_minutes = minutes;
        }
        d.life.heartbeat_next_at = if d.settings.heartbeat_enabled {
            now() + 60
        } else {
            0
        };
        Ok(())
    });
    match result {
        Ok(()) => {
            let state = ctx.st.learners.read(&ctx.username, |d| {
                (
                    d.settings.heartbeat_enabled,
                    d.settings.heartbeat_minutes,
                )
            });
            let (on, mins) = state.unwrap_or((true, 15));
            Outcome::ok(
                if on {
                    format!("Self-check every {mins} min")
                } else {
                    "Self-check off".to_string()
                },
                format!(
                    "Heartbeat is now {} ({}).",
                    if on { "on" } else { "off" },
                    if on { format!("every {mins} minutes") } else { "no automatic wake-ups".into() }
                ),
            )
            .ui(json!({ "type": "refresh", "target": "heartbeat" }))
        }
        Err(e) => Outcome::err(format!("Couldn't change the heartbeat: {e}")),
    }
}

fn pause(ctx: &ToolCtx, args: &Value) -> Outcome {
    let hours = int_arg(args, "hours").unwrap_or(24).clamp(1, 168);
    let until = now() + hours * 3600;
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        d.life.pause_until = until;
        d.agent.pause_until = until;
        Ok(())
    });
    match result {
        Ok(()) => Outcome::ok(
            format!("Quiet for {hours}h"),
            format!("Paused proactive messages and automatic checks for {hours} hours. Chat still works."),
        ),
        Err(e) => Outcome::err(format!("Couldn't pause: {e}")),
    }
}

fn resume(ctx: &ToolCtx) -> Outcome {
    let result = ctx.st.learners.update(&ctx.username, move |d| {
        d.life.pause_until = 0;
        d.agent.pause_until = 0;
        d.life.heartbeat_next_at = now() + 60;
        Ok(())
    });
    match result {
        Ok(()) => Outcome::ok("Check-ins resumed", "Proactive check-ins are back on."),
        Err(e) => Outcome::err(format!("Couldn't resume: {e}")),
    }
}

/// Relative day label used by prompts: Today, Tomorrow, or the date.
pub fn day_label(date: &str) -> String {
    let diff = days_between(&today_local(), date);
    match diff {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        d if d > 1 && d < 7 => NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map(|d| d.format("%A").to_string())
            .unwrap_or_else(|_| date.to_string()),
        _ => date.to_string(),
    }
}

/// The short "what is due right now" list used by the heartbeat. It does the clock math the
/// model is bad at, so a check-in can be precise instead of merely noticing that something exists.
pub fn heartbeat_context(data: &LearnerData) -> String {
    let now = Local::now();
    let today = today_local();
    let mut timed: Vec<(i64, String)> = Vec::new();
    for event in &data.events {
        if event.completed || learner::expand_dates(event, &today, &today).is_empty() {
            continue;
        }
        let Some(start) = &event.start_time else {
            timed.push((0, format!("- all day · {} · {}", event.kind, event.title)));
            continue;
        };
        let Ok(time) = NaiveTime::parse_from_str(start, "%H:%M") else {
            continue;
        };
        let dt = NaiveDateTime::new(now.date_naive(), time);
        let minutes = (dt - now.naive_local()).num_minutes();
        if (-240..=240).contains(&minutes) {
            timed.push((
                minutes,
                format!(
                    "- {:+.0} min{} · {} · {}{}",
                    minutes as f64,
                    if minutes.abs() == 1 { "" } else { "s" },
                    event.kind,
                    event.title,
                    if event.location.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" @ {}", event.location.trim())
                    }
                ),
            ));
        }
    }
    timed.sort_by_key(|(m, _)| *m);
    let overdue: Vec<String> = data
        .events
        .iter()
        .filter(|e| {
            !e.completed
                && e.date < today
                && matches!(e.kind.as_str(), "task" | "deadline" | "reminder")
        })
        .take(6)
        .map(|e| format!("- overdue since {} · {} · {}", e.date, e.kind, e.title))
        .collect();
    let mut out = String::new();
    if timed.is_empty() {
        out.push_str("Nothing timed in the next four hours.\n");
    } else {
        out.push_str(&format!(
            "Timed items today:\n{}\n",
            timed
                .iter()
                .take(12)
                .map(|(_, line)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    if overdue.is_empty() {
        out.push_str("Overdue: none.");
    } else {
        out.push_str(&format!("Overdue:\n{}", overdue.join("\n")));
    }
    out
}

/// Formats the next N days for the system prompt. Includes overdue tasks so the model can act.
pub fn calendar_context(data: &LearnerData, days: i64) -> String {
    let today = today_local();
    let to = add_days(&today, days);
    let mut lines: Vec<String> = Vec::new();
    let mut occurrences: Vec<(String, &CalendarEvent)> = Vec::new();
    for event in &data.events {
        for date in learner::expand_dates(event, &today, &to) {
            occurrences.push((date, event));
        }
    }
    occurrences.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.start_time.cmp(&b.1.start_time))
    });
    let total = occurrences.len();
    for (date, event) in occurrences.into_iter().take(60) {
        lines.push(format!(
            "- {}{} · {} · {}{}{}",
            day_label(&date),
            if let Some(t) = &event.start_time {
                format!(" {t}")
            } else {
                " all-day".into()
            },
            event.kind,
            event.title,
            if event.completed { " (done)" } else { "" },
            if event.location.trim().is_empty() {
                String::new()
            } else {
                format!(" @ {}", event.location.trim())
            }
        ));
    }
    let overdue: Vec<String> = data
        .events
        .iter()
        .filter(|e| {
            !e.completed
                && e.date < today
                && matches!(e.kind.as_str(), "task" | "deadline" | "reminder")
        })
        .take(8)
        .map(|e| format!("- {} · {} · {}", e.date, e.kind, e.title))
        .collect();
    let mut out = String::new();
    if overdue.is_empty() {
        out.push_str("Overdue: none.\n");
    } else {
        out.push_str(&format!("Overdue:\n{}\n", overdue.join("\n")));
    }
    if lines.is_empty() {
        out.push_str("Calendar: nothing scheduled in this range.");
    } else {
        out.push_str(&format!("Calendar (next {days} days, {total} items):\n{}", lines.join("\n")));
    }
    out
}
