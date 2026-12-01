//! Tools available to the tutor model.
//!
//! Every tool has a real backend effect. Write tools enforce the student's
//! calendar permission, detect conflicts, stamp provenance and refresh the UI.
//! The model never receives the Canvas token or another student's data.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::{
    AppState,
    canvas::{self, Canvas},
    learner::{
        self, CalendarEvent, CalendarProposal, LearnerData, MemoryItem, Provenance, add_days,
        new_id, now, today_local,
    },
    study,
};

pub struct ToolContext {
    pub st: Arc<AppState>,
    pub username: String,
    pub subject_id: Option<String>,
    pub session_id: Option<String>,
    pub source_ref: String,
    pub canvas: Option<Canvas>,
    pub calendar_write: bool,
}

pub struct ToolOutcome {
    pub ok: bool,
    pub summary: String,
    pub model: String,
    pub ui: Vec<Value>,
}

impl ToolOutcome {
    fn ok(summary: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            model: model.into(),
            ui: Vec::new(),
        }
    }
    fn err(model: impl Into<String>) -> Self {
        let model = model.into();
        let first = model.lines().next().unwrap_or("Couldn't complete").trim();
        let summary = if first.chars().count() > 140 {
            let mut s: String = first.chars().take(139).collect();
            s.push('…');
            s
        } else {
            first.to_string()
        };
        Self {
            ok: false,
            summary,
            model,
            ui: Vec::new(),
        }
    }
    fn with_ui(mut self, ui: Value) -> Self {
        self.ui.push(ui);
        self
    }
    fn refresh(mut self, target: &str) -> Self {
        self.ui.push(json!({ "type": "refresh", "target": target }));
        self
    }
}

pub fn definitions(ctx: &ToolContext) -> Vec<Value> {
    let mut tools = vec![
        tool(
            "search_memory",
            "Search the student's persistent memory (core, subject and episodic). Use this before asking the student to repeat something they may already have told you.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to search for. Empty returns the most relevant/recent items." },
                    "system": { "type": "string", "enum": ["all", "core", "subject", "episodic"], "description": "Memory system. Default all." },
                    "subject_id": { "type": "string", "description": "Optional subject filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                }
            }),
        ),
        tool(
            "search_conversation",
            "Search older stored messages (beyond the current recent window and summary) for exact details, decisions or commitments. Use this instead of guessing when the student refers to an earlier conversation.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words or phrase to find." },
                    "subject_id": { "type": "string", "description": "Optional subject filter; a subject tutor searches its own thread and the general thread." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 10 }
                },
                "required": ["query"]
            }),
        ),
        tool(
            "search_documents",
            "Search the student's own subject notes, summaries and saved links. Use this when the answer may be in their course material before teaching it from scratch.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "subject_id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 8 }
                }
            }),
        ),
        tool(
            "remember",
            "Save a durable fact worth carrying into future conversations: preference, goal, commitment, misconception, course resource or important event. Do not save chit-chat or guesses. Near-duplicates are merged automatically.",
            json!({
                "type": "object",
                "properties": {
                    "system": { "type": "string", "enum": ["core", "subject", "episodic"], "description": "core = personal/preferences/goals; subject = course knowledge/misconceptions/resources; episodic = notable events/decisions." },
                    "text": { "type": "string", "description": "The fact, stated plainly and without assumptions." },
                    "title": { "type": "string", "description": "Short label. Optional." },
                    "category": { "type": "string", "description": "preference, goal, commitment, academic, misconception, resource, progress, event, decision." },
                    "subject_id": { "type": "string", "description": "Required for subject memory unless the current tutor has a subject." },
                    "confidence": { "type": "number", "minimum": 0.1, "maximum": 0.95, "description": "How strongly the evidence supports this. Use ~0.6 for a single student statement, higher only with repeated evidence." }
                },
                "required": ["text"]
            }),
        ),
        tool(
            "update_memory",
            "Correct an existing memory when the student says it is wrong or out of date. Prefer correction over adding a contradictory duplicate.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "text": { "type": "string" },
                    "title": { "type": "string" },
                    "category": { "type": "string" },
                    "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "pinned": { "type": "boolean" }
                },
                "required": ["id"]
            }),
        ),
        tool(
            "forget_memory",
            "Archive a memory that is wrong, no longer relevant, or that the student asked you to forget.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["id"]
            }),
        ),
        tool(
            "get_student_context",
            "Read a compact overview of the student's profile, subjects, memory counts, review load, recent sessions and upcoming calendar. Use it at the start of work that spans subjects.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "add_hypothesis",
            "Record an evidence-informed hypothesis about how this student learns. Keep confidence low for a single observation; mark it as a hypothesis, never a fixed label.",
            json!({
                "type": "object",
                "properties": {
                    "statement": { "type": "string" },
                    "area": { "type": "string", "description": "e.g. explanation_style, study_approach, motivation, organization, confidence." },
                    "confidence": { "type": "number", "minimum": 0.15, "maximum": 0.75 }
                },
                "required": ["statement"]
            }),
        ),
        tool(
            "update_hypothesis",
            "Revise a profile hypothesis after new evidence. Status can be hypothesis, supported, revised or retired.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "confidence": { "type": "number", "minimum": 0.0, "maximum": 0.95 },
                    "status": { "type": "string", "enum": ["hypothesis", "supported", "revised", "retired"] },
                    "evidence": { "type": "string", "description": "Short note about what changed." }
                },
                "required": ["id"]
            }),
        ),
        tool(
            "complete_goal",
            "Mark a profile goal complete ONLY when the student explicitly says they achieved it. This writes a real milestone and may trigger celebration.",
            json!({
                "type": "object",
                "properties": { "goal_id": { "type": "string" } },
                "required": ["goal_id"]
            }),
        ),
        tool(
            "list_calendar_events",
            "List the student's calendar events and scheduled study sessions in a date range. Includes recurring commitments.",
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "YYYY-MM-DD. Default today." },
                    "to": { "type": "string", "description": "YYYY-MM-DD. Default 21 days out." }
                }
            }),
        ),
        tool(
            "create_calendar_event",
            "Create a calendar event. This only works if the student enabled calendar editing for Chalk; otherwise use propose_calendar_change. Detects time conflicts and refuses an overlapping event unless force=true.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "date": { "type": "string", "description": "YYYY-MM-DD" },
                    "start_time": { "type": "string", "description": "HH:MM local. Omit for all-day." },
                    "end_time": { "type": "string", "description": "HH:MM local." },
                    "kind": { "type": "string", "enum": ["assignment", "exam", "study", "commitment", "other"] },
                    "subject_id": { "type": "string" },
                    "notes": { "type": "string" },
                    "recurrence": { "type": "string", "enum": ["none", "daily", "weekly", "weekdays"] },
                    "confirmed": { "type": "boolean", "description": "True only if the student gave this exact date/time." },
                    "force": { "type": "boolean", "description": "Create despite a detected overlap." }
                },
                "required": ["title", "date"]
            }),
        ),
        tool(
            "update_calendar_event",
            "Move, rename or change an event. Enforces calendar permission and conflicts. AI edits are marked unconfirmed unless the student explicitly confirmed the new details.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "date": { "type": "string" },
                    "start_time": { "type": "string" },
                    "end_time": { "type": "string" },
                    "kind": { "type": "string", "enum": ["assignment", "exam", "study", "commitment", "other"] },
                    "subject_id": { "type": "string" },
                    "notes": { "type": "string" },
                    "recurrence": { "type": "string", "enum": ["none", "daily", "weekly", "weekdays"] },
                    "confirmed": { "type": "boolean" },
                    "completed": { "type": "boolean" },
                    "force": { "type": "boolean" }
                },
                "required": ["id"]
            }),
        ),
        tool(
            "delete_calendar_event",
            "Delete an event. Enforces calendar permission.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" }, "reason": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        tool(
            "propose_calendar_change",
            "Propose a calendar change for the student to approve in the UI. Use this when calendar permission is off or when a change is significant and should be confirmed. Does not alter the calendar.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update", "delete"] },
                    "event_id": { "type": "string", "description": "Required for update/delete." },
                    "title": { "type": "string" },
                    "date": { "type": "string" },
                    "start_time": { "type": "string" },
                    "end_time": { "type": "string" },
                    "kind": { "type": "string", "enum": ["assignment", "exam", "study", "commitment", "other"] },
                    "subject_id": { "type": "string" },
                    "notes": { "type": "string" },
                    "recurrence": { "type": "string", "enum": ["none", "daily", "weekly", "weekdays"] },
                    "reason": { "type": "string", "description": "Why this helps the student." }
                },
                "required": ["action", "reason"]
            }),
        ),
        tool(
            "create_study_session",
            "Schedule a structured study session with a generated plan. Use when the student asks to study, revise, prepare for an exam, or wants a session added to their plan.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string", "description": "Use the current subject if omitted." },
                    "subject": { "type": "string", "description": "Subject name, e.g. Physics. Use this if you do not know the subject id." },
                    "title": { "type": "string" },
                    "date": { "type": "string", "description": "YYYY-MM-DD, default today." },
                    "time": { "type": "string", "description": "HH:MM local. Optional." },
                    "minutes": { "type": "integer", "minimum": 10, "maximum": 120 },
                    "topics": { "type": "array", "items": { "type": "string" } },
                    "force": { "type": "boolean", "description": "Create despite a detected overlap. Only after the student agrees." }
                }
            }),
        ),
        tool(
            "list_due_reviews",
            "List the student's review cards due now, with their question and answer. Ask one at a time; do not reveal the answer before the attempt.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string", "description": "Defaults to the current subject, if any." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 10 }
                }
            }),
        ),
        tool(
            "create_review_item",
            "Add a retrieval-practice card after teaching something worth remembering. Keep the question answerable from memory and the answer concise.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string" },
                    "subject": { "type": "string", "description": "Subject name if the id is unknown." },
                    "topic": { "type": "string" },
                    "question": { "type": "string" },
                    "answer": { "type": "string" }
                },
                "required": ["topic", "question", "answer"]
            }),
        ),
        tool(
            "grade_review_item",
            "Reschedule a review card after the student answers it in chat.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "grade": { "type": "string", "enum": ["again", "hard", "good", "easy"] }
                },
                "required": ["id", "grade"]
            }),
        ),
        tool(
            "log_attempt",
            "Record a quiz answer in the active study session. Use for every graded question when a session is active.",
            json!({
                "type": "object",
                "properties": {
                    "topic": { "type": "string" },
                    "question": { "type": "string" },
                    "correct": { "type": "boolean" },
                    "confidence": { "type": "number", "minimum": 0, "maximum": 1 },
                    "note": { "type": "string" },
                    "session_id": { "type": "string", "description": "Defaults to the active session passed into this chat." }
                },
                "required": ["correct"]
            }),
        ),
        tool(
            "plan_study_week",
            "Create a realistic personalized plan of up to four short sessions over the next week, using due reviews, weak areas and upcoming exams while avoiding conflicts.",
            json!({
                "type": "object",
                "properties": { "max_sessions": { "type": "integer", "minimum": 1, "maximum": 5 } }
            }),
        ),
        tool(
            "get_progress",
            "Read real study statistics, mastery and retention estimates, due reviews and upcoming review load. Do not invent progress.",
            json!({
                "type": "object",
                "properties": { "subject_id": { "type": "string" } }
            }),
        ),
        tool(
            "search_study_science",
            "Search Chalk's evidence-based learning library for techniques, evidence quality, conditions and citations.",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
        ),
        tool(
            "get_study_technique",
            "Read a full study-science entry, including when to use it, when to avoid it and its citations.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        tool(
            "celebrate",
            "Trigger a genuine celebration for a real recorded achievement: a completed goal or a completed study session. Never use it for encouragement alone, and never invent progress.",
            json!({
                "type": "object",
                "properties": {
                    "goal_id": { "type": "string" },
                    "session_id": { "type": "string" }
                }
            }),
        ),
    ];
    if !ctx.calendar_write {
        tools.retain(|t| {
            let name = t["function"]["name"].as_str().unwrap_or("");
            !matches!(
                name,
                "create_calendar_event"
                    | "update_calendar_event"
                    | "delete_calendar_event"
                    | "plan_study_week"
            )
        });
    }
    if ctx.canvas.is_some() {
        tools.push(tool(
            "get_canvas_assignments",
            "Read-only. List the student's Canvas assignments, quizzes and graded discussions due in one calendar month, soonest first.",
            json!({
                "type": "object",
                "properties": {
                    "month": { "type": "string", "description": "YYYY-MM. Defaults to the current month." }
                }
            }),
        ));
    }
    tools
}

fn tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": { "name": name, "description": description, "parameters": parameters }
    })
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn f32_arg(args: &Value, key: &str) -> Option<f32> {
    args.get(key).and_then(Value::as_f64).map(|v| v as f32)
}

fn day_arg(args: &Value, key: &str) -> Option<String> {
    let s = str_arg(args, key);
    if learner::parse_date(s).is_some() {
        Some(s.to_string())
    } else {
        None
    }
}

fn valid_time(s: &str) -> bool {
    let Some((h, m)) = s.split_once(':') else {
        return false;
    };
    matches!((h.parse::<u32>(), m.parse::<u32>()), (Ok(h), Ok(m)) if h < 24 && m < 60)
}

fn conflict_text(conflicts: &[learner::Conflict]) -> String {
    conflicts
        .iter()
        .take(6)
        .map(|c| {
            let t = c.start_time.as_deref().unwrap_or("all day");
            let e = c
                .end_time
                .as_deref()
                .map(|x| format!("–{x}"))
                .unwrap_or_default();
            format!("{} ({}{e})", c.title, t)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn subject_for(ctx: &ToolContext, args: &Value) -> Option<String> {
    let explicit = str_arg(args, "subject_id");
    if !explicit.is_empty() {
        return Some(explicit.to_string());
    }
    ctx.subject_id.clone()
}

pub async fn execute(ctx: &ToolContext, name: &str, args: &Value) -> ToolOutcome {
    match name {
        "search_memory" => search_memory(ctx, args),
        "search_conversation" => search_conversation(ctx, args),
        "search_documents" => search_documents(ctx, args),
        "remember" => remember(ctx, args),
        "update_memory" => update_memory(ctx, args),
        "forget_memory" => forget_memory(ctx, args),
        "get_student_context" => student_context(ctx),
        "add_hypothesis" => add_hypothesis(ctx, args),
        "update_hypothesis" => update_hypothesis(ctx, args),
        "complete_goal" => complete_goal(ctx, args),
        "list_calendar_events" => list_calendar(ctx, args),
        "create_calendar_event" => create_event(ctx, args),
        "update_calendar_event" => update_event(ctx, args),
        "delete_calendar_event" => delete_event(ctx, args),
        "propose_calendar_change" => propose_change(ctx, args),
        "create_study_session" => create_session(ctx, args),
        "list_due_reviews" => list_reviews(ctx, args),
        "create_review_item" => create_review(ctx, args),
        "grade_review_item" => grade_review(ctx, args),
        "log_attempt" => log_attempt(ctx, args),
        "plan_study_week" => plan_week(ctx, args),
        "get_progress" => progress(ctx, args),
        "search_study_science" => search_science(args),
        "get_study_technique" => technique(args),
        "celebrate" => celebrate(ctx, args),
        "get_canvas_assignments" => canvas_assignments(ctx, args).await,
        other => ToolOutcome::err(format!("Unknown tool “{other}”.")),
    }
}

// ---- memory ---------------------------------------------------------------------------

fn search_memory(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let query = str_arg(args, "query");
    let system = str_arg(args, "system");
    let explicit = str_arg(args, "subject_id");
    let subject = if explicit.is_empty() {
        ctx.subject_id.as_deref()
    } else {
        Some(explicit)
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 20) as usize;
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read memory: {e}")),
    };
    let (core, subject_mem, episodic) =
        learner::retrieve_memories(&data, query, subject, 20, 20, 20);
    let mut lines = Vec::new();
    let want_core = system.is_empty() || system == "all" || system == "core";
    let want_subject = system.is_empty() || system == "all" || system == "subject";
    let want_episodic = system.is_empty() || system == "all" || system == "episodic";
    for (label, list, want) in [
        ("core", core, want_core),
        ("subject", subject_mem, want_subject),
        ("episodic", episodic, want_episodic),
    ] {
        if !want {
            continue;
        }
        for m in list.iter().take(limit) {
            lines.push(format!("{label} | {}\n{}", m.id, learner::memory_line(m)));
        }
    }
    if lines.is_empty() {
        return ToolOutcome::ok("No matching memories.", "No memories matched.");
    }
    ToolOutcome::ok(
        format!("Found {} memory item(s).", lines.len()),
        format!(
            "Stored memories (cite IDs when correcting):\n{}",
            lines.join("\n")
        ),
    )
}

fn search_conversation(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let query = str_arg(args, "query").to_lowercase();
    if query.split_whitespace().count() == 0 {
        return ToolOutcome::err("Provide words to search for.");
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(6)
        .clamp(1, 10) as usize;
    let subject = subject_for(ctx, args);
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read conversations: {e}")),
    };
    let words: Vec<&str> = query.split_whitespace().filter(|w| w.len() > 1).collect();
    let mut hits: Vec<(usize, &learner::StoredMessage, String)> = Vec::new();
    for (key, thread) in &data.threads {
        if let Some(sid) = &subject {
            let own = key == &learner::LearnerData::thread_key(Some(sid));
            let general = key == learner::GENERAL_THREAD;
            if !own && !general {
                continue;
            }
        }
        let label = thread
            .subject_id
            .as_deref()
            .and_then(|id| data.subject(id))
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "General conversation".into());
        for msg in &thread.messages {
            let hay = msg.content.to_lowercase();
            let score = words.iter().filter(|w| hay.contains(**w)).count();
            if score > 0 {
                hits.push((score, msg, label.clone()));
            }
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.at.cmp(&a.1.at)));
    if hits.is_empty() {
        return ToolOutcome::ok(
            "No matching messages.",
            "No older stored message matched. The rolling summary may still cover it; do not invent a quote.",
        );
    }
    let mut out = String::new();
    for (_, msg, label) in hits.iter().take(limit) {
        let role = if msg.role == "user" {
            "Student"
        } else {
            "Chalk"
        };
        let text: String = msg.content.chars().take(700).collect();
        let when = chrono::DateTime::from_timestamp(msg.at, 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        out.push_str(&format!("[{label} · {when} · {role}] {text}\n"));
    }
    ToolOutcome::ok(format!("{} matching turn(s)", hits.len()), out)
}

fn search_documents(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let query = str_arg(args, "query").to_lowercase();
    let subject = subject_for(ctx, args);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 8) as usize;
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read notes: {e}")),
    };
    let mut docs: Vec<&learner::Document> = data
        .documents
        .iter()
        .filter(|d| subject.is_none() || d.subject_id == subject)
        .filter(|d| {
            query.is_empty()
                || format!(
                    "{} {} {}",
                    d.title,
                    d.content,
                    d.url.as_deref().unwrap_or("")
                )
                .to_lowercase()
                .contains(&query)
        })
        .collect();
    docs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    if docs.is_empty() {
        return ToolOutcome::ok(
            "No matching notes.",
            "No saved subject notes matched. You can save one with a document in the Memory view, or rely on the student's review cards.",
        );
    }
    let mut out = String::new();
    for d in docs.iter().take(limit) {
        let subject_name = d
            .subject_id
            .as_deref()
            .and_then(|id| data.subject(id))
            .map(|s| s.name.as_str())
            .unwrap_or("General");
        let body = if d.content.trim().is_empty() {
            "(no body)".to_string()
        } else {
            let mut b: String = d.content.trim().chars().take(1200).collect();
            if d.content.trim().chars().count() > 1200 {
                b.push('…');
            }
            b
        };
        out.push_str(&format!(
            "\n[{} · {}] {}\n{}{}\n",
            subject_name,
            d.id,
            d.title,
            body,
            d.url
                .as_deref()
                .map(|u| format!("\nLink: {u}"))
                .unwrap_or_default()
        ));
    }
    ToolOutcome::ok(format!("{} note(s)", docs.len()), out)
}

fn remember(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let text = str_arg(args, "text");
    if text.len() < 3 {
        return ToolOutcome::err("Memory text is empty.");
    }
    if text.chars().count() > 1600 {
        return ToolOutcome::err("That memory is too long; shorten it to the durable fact.");
    }
    let system = match str_arg(args, "system") {
        "subject" => "subject",
        "episodic" => "episodic",
        _ => "core",
    };
    let subject = subject_for(ctx, args);
    if system == "subject" && subject.is_none() {
        return ToolOutcome::err("Subject memory needs a subject_id (or use a subject tutor).");
    }
    let category = {
        let c = str_arg(args, "category");
        if c.is_empty() {
            "academic".to_string()
        } else {
            c.to_string()
        }
    };
    let confidence = f32_arg(args, "confidence").unwrap_or(0.6).clamp(0.1, 0.95);
    let title = str_arg(args, "title").to_string();
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let item = MemoryItem {
            id: new_id("mem"),
            category: category.clone(),
            title,
            text: text.to_string(),
            subject_id: if system == "core" {
                None
            } else {
                subject.clone()
            },
            confidence,
            provenance: vec![Provenance {
                source: "tutor".into(),
                reference: Some(ctx.source_ref.clone()),
                note: None,
                at: now(),
            }],
            tags: vec!["tutor".into()],
            ..Default::default()
        };
        let (id, merged) = data.add_memory(system, item);
        let title = data
            .find_memory(&id)
            .map(|(_, m)| m.title.clone())
            .unwrap_or_default();
        Ok((id, merged, title))
    });
    match out {
        Ok((id, merged, title)) => ToolOutcome::ok(
            format!("{}: {title}", if merged { "Updated memory" } else { "Remembered" }),
            format!(
                "{} memory {id}: “{title}”. {}",
                if merged { "Merged into existing" } else { "Saved" },
                if merged { "Confidence raised and provenance added." } else { "The student can inspect and correct it in Memory." }
            ),
        )
        .with_ui(json!({ "type": "toast", "kind": "memory", "text": format!("{}: {title}", if merged { "Memory updated" } else { "Remembered" }) }))
        .refresh("memory"),
        Err(e) => ToolOutcome::err(format!("Could not save memory: {e}")),
    }
}

fn update_memory(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return ToolOutcome::err("Memory id is required.");
    }
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let Some((_, m)) = data.find_memory_mut(id) else {
            return Err("No memory with that id.".to_string());
        };
        if let Some(t) = args.get("text").and_then(Value::as_str) {
            m.text = t.trim().to_string();
        }
        if let Some(t) = args.get("title").and_then(Value::as_str) {
            m.title = t.trim().to_string();
        }
        if let Some(c) = args
            .get("category")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            m.category = c.to_string();
        }
        if let Some(c) = f32_arg(args, "confidence") {
            m.confidence = c.clamp(0.0, 1.0);
        }
        if let Some(p) = bool_arg(args, "pinned") {
            m.pinned = p;
        }
        m.updated_at = now();
        m.provenance.push(Provenance {
            source: "tutor_correction".into(),
            reference: Some(ctx.source_ref.clone()),
            note: Some("corrected in conversation".into()),
            at: now(),
        });
        Ok(m.title.clone())
    });
    match out {
        Ok(title) => ToolOutcome::ok(format!("Corrected memory: {title}"), format!("Memory {id} corrected to “{title}”."))
            .with_ui(json!({ "type": "toast", "kind": "memory", "text": format!("Memory corrected: {title}") }))
            .refresh("memory"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not update memory: {e}")),
    }
}

fn forget_memory(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let Some((_, m)) = data.find_memory_mut(id) else {
            return Err("No memory with that id.".to_string());
        };
        m.archived = true;
        m.updated_at = now();
        m.provenance.push(Provenance {
            source: "tutor_forget".into(),
            reference: Some(ctx.source_ref.clone()),
            note: Some("archived at student's request".into()),
            at: now(),
        });
        Ok(m.title.clone())
    });
    match out {
        Ok(title) => ToolOutcome::ok(
            format!("Forgot memory: {title}"),
            format!("Memory {id} archived."),
        )
        .with_ui(json!({ "type": "toast", "kind": "memory", "text": format!("Forgot: {title}") }))
        .refresh("memory"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not archive memory: {e}")),
    }
}

fn student_context(ctx: &ToolContext) -> ToolOutcome {
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read student data: {e}")),
    };
    let mut s = String::new();
    let p = &data.profile;
    s.push_str(&format!(
        "Student: {} | grade: {} | structure: {} | explanation preference: {} | motivation: {}\n",
        if p.preferred_name.is_empty() {
            &ctx.username
        } else {
            &p.preferred_name
        },
        if p.grade_level.is_empty() {
            "not given"
        } else {
            &p.grade_level
        },
        p.structure,
        p.explanation_style,
        p.motivation
    ));
    s.push_str(&study::progress_text(&data));
    s.push_str("\nSubjects: ");
    s.push_str(
        &data
            .active_subjects()
            .iter()
            .map(|x| x.name.clone())
            .collect::<Vec<_>>()
            .join(", "),
    );
    s.push_str(&format!(
        "\nDue reviews: {} | pending calendar proposals: {}\n",
        data.due_reviews(None).len(),
        data.proposals
            .iter()
            .filter(|p| p.status == "pending")
            .count()
    ));
    let core: Vec<String> = data
        .memories
        .core
        .iter()
        .filter(|m| !m.archived && (m.pinned || m.confidence >= 0.65))
        .take(8)
        .map(learner::memory_line)
        .collect();
    if !core.is_empty() {
        s.push_str("Core memory:\n");
        s.push_str(&core.join("\n"));
        s.push('\n');
    }
    let upcoming = data.upcoming_events(14);
    if !upcoming.is_empty() {
        s.push_str("Next 14 days:\n");
        for e in upcoming.iter().take(10) {
            s.push_str(&format!(
                "- {} {}{} ({}, {})\n",
                e.date,
                e.start_time.as_deref().unwrap_or(""),
                if e.source == "canvas" {
                    " [Canvas]"
                } else {
                    ""
                },
                e.kind,
                if e.confirmed { "confirmed" } else { "inferred" }
            ));
        }
    }
    ToolOutcome::ok("Student overview loaded.", s)
}

fn add_hypothesis(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let statement = str_arg(args, "statement");
    if statement.len() < 4 {
        return ToolOutcome::err("Hypothesis statement is empty.");
    }
    let area = {
        let a = str_arg(args, "area");
        if a.is_empty() {
            "learning".to_string()
        } else {
            a.to_string()
        }
    };
    let confidence = f32_arg(args, "confidence")
        .unwrap_or(0.35)
        .clamp(0.15, 0.75);
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let h = learner::Hypothesis::new(&area, statement, confidence, "tutor");
        let id = h.id.clone();
        data.profile.hypotheses.push(h);
        data.profile.updated_at = now();
        Ok(id)
    });
    match out {
        Ok(id) => ToolOutcome::ok(
            "Hypothesis recorded.",
            format!(
                "Hypothesis {id} recorded with {:.0}% confidence. Treat it as provisional.",
                confidence * 100.0
            ),
        )
        .with_ui(json!({ "type": "toast", "kind": "profile", "text": "Profile hypothesis added" }))
        .refresh("profile"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not save hypothesis: {e}")),
    }
}

fn update_hypothesis(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let Some(h) = data.profile.hypotheses.iter_mut().find(|h| h.id == id) else {
            return Err("No hypothesis with that id.".to_string());
        };
        if let Some(c) = f32_arg(args, "confidence") {
            h.confidence = c.clamp(0.0, 0.95);
        }
        if let Some(s) = args
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "hypothesis" | "supported" | "revised" | "retired"))
        {
            h.status = s.to_string();
        }
        if let Some(e) = args
            .get("evidence")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            h.evidence.push(format!("{}: {}", today_local(), e.trim()));
            if h.evidence.len() > 12 {
                h.evidence.drain(0..h.evidence.len() - 12);
            }
        }
        h.updated_at = now();
        Ok(h.statement.clone())
    });
    match out {
        Ok(s) => ToolOutcome::ok("Hypothesis updated.", format!("Hypothesis updated: “{s}”."))
            .refresh("profile"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not update hypothesis: {e}")),
    }
}

fn complete_goal(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let goal_id = str_arg(args, "goal_id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let celebrate = data.settings.celebrations;
        let Some(g) = data.profile.goals.iter_mut().find(|g| g.id == goal_id) else {
            return Err("No goal with that id.".to_string());
        };
        if g.status == "completed" {
            return Err("That goal is already completed.".to_string());
        }
        g.status = "completed".into();
        g.completed_at = Some(now());
        let text = g.text.clone();
        let milestone = if data
            .milestones
            .iter()
            .any(|m| m.kind == format!("goal_{goal_id}"))
        {
            None
        } else {
            let m = learner::Milestone {
                id: new_id("mile"),
                kind: format!("goal_{goal_id}"),
                title: format!("Goal completed: {}", learner::title_from_text(&text)),
                detail: "A goal the student set and confirmed as complete.".into(),
                confetti: celebrate,
                earned_at: now(),
            };
            data.milestones.push(m.clone());
            Some(m)
        };
        data.add_memory(
            "episodic",
            learner::MemoryItem {
                id: new_id("mem"),
                category: "event".into(),
                title: learner::title_from_text(&format!("Goal completed: {text}")),
                text: format!("Completed goal “{text}” on {}.", today_local()),
                confidence: 0.95,
                provenance: vec![Provenance {
                    source: "goal".into(),
                    reference: Some(goal_id.to_string()),
                    note: None,
                    at: now(),
                }],
                ..Default::default()
            },
        );
        data.profile.updated_at = now();
        Ok((text, milestone))
    });
    match out {
        Ok((text, Some(m))) => {
            let mut outcome = ToolOutcome::ok(
                "Goal completed",
                format!("Goal completed: “{text}”. Milestone recorded: {}.", m.title),
            )
            .refresh("profile")
            .refresh("today");
            if m.confetti {
                outcome = outcome.with_ui(json!({ "type": "celebration", "title": m.title, "detail": m.detail, "confetti": true }));
            } else {
                outcome = outcome.with_ui(json!({ "type": "toast", "kind": "info", "text": format!("Goal completed: {text}") }));
            }
            outcome
        }
        Ok((text, None)) => ToolOutcome::ok("Goal completed", format!("Goal completed: “{text}”."))
            .refresh("profile"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not complete goal: {e}")),
    }
}

// ---- calendar -------------------------------------------------------------------------

fn list_calendar(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let from = day_arg(args, "from").unwrap_or_else(today_local);
    let to = day_arg(args, "to").unwrap_or_else(|| add_days(&from, 21));
    if to < from {
        return ToolOutcome::err("The end date is before the start date.");
    }
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read calendar: {e}")),
    };
    let mut lines = Vec::new();
    for e in &data.events {
        for date in learner::expand_dates(e, &from, &to) {
            let subj = e
                .subject_id
                .as_deref()
                .and_then(|id| data.subject(id))
                .map(|s| s.name.as_str())
                .unwrap_or("");
            lines.push(format!(
                "- {} {} {}{} | {} | {} | {} | {}{}",
                date,
                e.start_time.as_deref().unwrap_or("all-day"),
                e.end_time
                    .as_deref()
                    .map(|x| format!("–{x}"))
                    .unwrap_or_default(),
                if subj.is_empty() {
                    String::new()
                } else {
                    format!(" | {subj}")
                },
                e.kind,
                e.title,
                e.source,
                if e.confirmed { "confirmed" } else { "INFERRED" },
                if e.completed { " | completed" } else { "" },
            ));
        }
    }
    for s in &data.sessions {
        if let Some(d) = &s.scheduled_date
            && d >= &from
            && d <= &to
            && matches!(s.status.as_str(), "scheduled" | "active" | "paused")
        {
            let subj = s
                .subject_id
                .as_deref()
                .and_then(|id| data.subject(id))
                .map(|x| x.name.as_str())
                .unwrap_or("");
            lines.push(format!(
                "- {} {} | study session | {} | {} min | status {} | id {}",
                d,
                s.scheduled_time.as_deref().unwrap_or("flexible"),
                if subj.is_empty() { "General" } else { subj },
                s.planned_minutes,
                s.status,
                s.id
            ));
        }
    }
    lines.sort();
    if lines.is_empty() {
        return ToolOutcome::ok(
            "Calendar is clear.",
            format!("Nothing scheduled between {from} and {to}."),
        );
    }
    ToolOutcome::ok(
        format!("{} calendar items", lines.len()),
        format!(
            "Calendar {from} to {to} (source and confirmation are explicit):\n{}",
            lines.join("\n")
        ),
    )
}

fn build_draft(args: &Value, base: Option<&CalendarEvent>) -> Result<CalendarEvent, String> {
    let mut e = base.cloned().unwrap_or_else(|| CalendarEvent {
        id: String::new(),
        confirmed: false,
        ..Default::default()
    });
    if let Some(v) = args.get("title").and_then(Value::as_str) {
        e.title = v.trim().to_string();
    }
    if let Some(v) = day_arg(args, "date") {
        e.date = v;
    }
    if let Some(v) = args.get("start_time").and_then(Value::as_str) {
        let v = v.trim();
        if v.is_empty() {
            e.start_time = None;
        } else if valid_time(v) {
            e.start_time = Some(v.to_string());
        } else {
            return Err("Start time must be HH:MM.".into());
        }
    }
    if let Some(v) = args.get("end_time").and_then(Value::as_str) {
        let v = v.trim();
        if v.is_empty() {
            e.end_time = None;
        } else if valid_time(v) {
            e.end_time = Some(v.to_string());
        } else {
            return Err("End time must be HH:MM.".into());
        }
    }
    if let Some(v) = args
        .get("kind")
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "assignment" | "exam" | "study" | "commitment" | "other"))
    {
        e.kind = v.to_string();
    }
    if let Some(v) = args.get("subject_id").and_then(Value::as_str) {
        e.subject_id = if v.trim().is_empty() {
            None
        } else {
            Some(v.trim().to_string())
        };
    }
    if let Some(v) = args.get("notes").and_then(Value::as_str) {
        e.notes = v.trim().to_string();
    }
    if let Some(v) = args
        .get("recurrence")
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "none" | "daily" | "weekly" | "weekdays"))
    {
        e.recurrence = v.to_string();
    }
    if let Some(v) = args.get("confirmed").and_then(Value::as_bool) {
        e.confirmed = v;
    }
    if let Some(v) = args.get("completed").and_then(Value::as_bool) {
        e.completed = v;
    }
    if e.title.trim().is_empty() {
        return Err("Event title is required.".into());
    }
    if learner::parse_date(&e.date).is_none() {
        return Err("Event date must be YYYY-MM-DD.".into());
    }
    if e.title.chars().count() > 180 {
        return Err("Event title is too long.".into());
    }
    if let (Some(s), Some(en)) = (&e.start_time, &e.end_time)
        && en <= s
    {
        return Err("End time must be after start time.".into());
    }
    Ok(e)
}

fn create_event(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let out = ctx.st.learners.update(&ctx.username, |data| {
        if !data.settings.ai_calendar_write {
            return Err("Calendar editing is off for Chalk. Use propose_calendar_change so the student can approve it.".to_string());
        }
        let mut e = build_draft(args, None)?;
        let conflicts = learner::conflicts_for(data, &e, None);
        if !conflicts.is_empty() && !bool_arg(args, "force").unwrap_or(false) {
            return Err(format!("Conflict detected with {}. Nothing was created; ask the student whether to move it or use force=true.", conflict_text(&conflicts)));
        }
        e.id = new_id("ev");
        e.source = "ai".into();
        e.updated_by = Some("ai".into());
        e.created_at = now();
        e.updated_at = now();
        let title = e.title.clone();
        let when = format!("{} {}", e.date, e.start_time.clone().unwrap_or_default());
        data.events.push(e);
        Ok((title, when, conflicts.len()))
    });
    match out {
        Ok((title, when, conflicts)) => ToolOutcome::ok(
            format!("Created: {title}"),
            format!(
                "Created “{title}” for {when} as an AI-sourced event{}. It is marked {} until the student confirms it.",
                if conflicts > 0 { " despite a conflict (force was set)" } else { "" },
                "unconfirmed"
            ),
        )
        .with_ui(json!({ "type": "toast", "kind": "calendar", "text": format!("Added to calendar: {title}") }))
        .refresh("calendar")
        .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not create event: {e}")),
    }
}

fn update_event(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        if !data.settings.ai_calendar_write {
            return Err(
                "Calendar editing is off for Chalk. Use propose_calendar_change instead."
                    .to_string(),
            );
        }
        let Some(idx) = data.events.iter().position(|e| e.id == id) else {
            return Err("No event with that id.".to_string());
        };
        let based = data.events[idx].clone();
        let mut e = build_draft(args, Some(&based))?;
        if e.date != based.date || e.start_time != based.start_time || e.end_time != based.end_time
        {
            let conflicts = learner::conflicts_for(data, &e, Some(id));
            if !conflicts.is_empty() && !bool_arg(args, "force").unwrap_or(false) {
                return Err(format!(
                    "Conflict detected with {}. Nothing changed; ask the student before forcing.",
                    conflict_text(&conflicts)
                ));
            }
        }
        // Keep the original source; record that an AI edit happened and mark the
        // details unconfirmed unless the student explicitly confirmed them.
        e.source = based.source.clone();
        e.updated_by = Some("ai".into());
        if !bool_arg(args, "confirmed").unwrap_or(false) {
            e.confirmed = false;
        }
        e.updated_at = now();
        let title = e.title.clone();
        data.events[idx] = e;
        Ok(title)
    });
    match out {
        Ok(title) => ToolOutcome::ok(format!("Updated: {title}"), format!("Updated “{title}”. The new details are marked unconfirmed unless you set confirmed=true."))
            .with_ui(json!({ "type": "toast", "kind": "calendar", "text": format!("Calendar updated: {title}") }))
            .refresh("calendar")
            .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not update event: {e}")),
    }
}

fn delete_event(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        if !data.settings.ai_calendar_write {
            return Err(
                "Calendar editing is off for Chalk. Use propose_calendar_change instead."
                    .to_string(),
            );
        }
        let Some(idx) = data.events.iter().position(|e| e.id == id) else {
            return Err("No event with that id.".to_string());
        };
        let title = data.events[idx].title.clone();
        data.events.remove(idx);
        Ok(title)
    });
    match out {
        Ok(title) => ToolOutcome::ok(format!("Deleted: {title}"), format!("Deleted “{title}”."))
            .with_ui(json!({ "type": "toast", "kind": "calendar", "text": format!("Removed from calendar: {title}") }))
            .refresh("calendar")
            .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not delete event: {e}")),
    }
}

fn propose_change(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let action = str_arg(args, "action");
    if !matches!(action, "create" | "update" | "delete") {
        return ToolOutcome::err("Action must be create, update or delete.");
    }
    let reason = str_arg(args, "reason");
    if reason.is_empty() {
        return ToolOutcome::err("A short reason is required so the student can decide.");
    }
    let event_id = str_arg(args, "event_id").to_string();
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let event = match action {
            "delete" => {
                if !data.events.iter().any(|e| e.id == event_id) {
                    return Err("No event with that id.".to_string());
                }
                None
            }
            "update" => {
                let Some(existing) = data.events.iter().find(|e| e.id == event_id) else {
                    return Err("No event with that id.".to_string());
                };
                Some(build_draft(args, Some(existing))?)
            }
            _ => Some(build_draft(args, None)?),
        };
        let summary = event
            .as_ref()
            .map(|e| {
                format!(
                    "{} {} {}",
                    e.title,
                    e.date,
                    e.start_time.clone().unwrap_or_default()
                )
            })
            .unwrap_or_else(|| {
                data.events
                    .iter()
                    .find(|e| e.id == event_id)
                    .map(|e| format!("delete {}", e.title))
                    .unwrap_or_default()
            });
        let p = CalendarProposal {
            id: new_id("prop"),
            action: action.into(),
            event_id: if event_id.is_empty() {
                None
            } else {
                Some(event_id.clone())
            },
            event,
            reason: reason.to_string(),
            status: "pending".into(),
            created_at: now(),
            resolved_at: None,
            result: String::new(),
        };
        let pid = p.id.clone();
        data.proposals.push(p);
        Ok((pid, summary))
    });
    match out {
        Ok((pid, summary)) => ToolOutcome::ok(
            "Change proposed",
            format!("Proposal {pid} created: {summary}. The student must approve it in the calendar; the calendar was not changed."),
        )
        .with_ui(json!({ "type": "toast", "kind": "proposal", "text": format!("Chalk proposed a calendar change: {summary}") }))
        .refresh("calendar"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not create proposal: {e}")),
    }
}

// ---- study ----------------------------------------------------------------------------

fn create_session(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let subject_id = subject_for(ctx, args);
    let subject_name_arg = str_arg(args, "subject").to_string();
    let date = day_arg(args, "date").unwrap_or_else(today_local);
    let time = str_arg(args, "time");
    if !time.is_empty() && !valid_time(time) {
        return ToolOutcome::err("Time must be HH:MM.");
    }
    let minutes = args.get("minutes").and_then(Value::as_i64).unwrap_or(0) as i32;
    let topics: Vec<String> = args
        .get("topics")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(6)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string);
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let mut subject_id = subject_id.clone();
        if subject_id.is_none() && !subject_name_arg.is_empty() {
            subject_id = data.subjects.iter().find(|s| s.name.eq_ignore_ascii_case(&subject_name_arg)).map(|s| s.id.clone());
        }
        if let Some(id) = &subject_id
            && data.subject(id).is_none()
        {
            return Err("Unknown subject. Choose one of the subjects listed in the prompt.".to_string());
        }
        let mut s = study::new_plan_session(
            data,
            subject_id.clone(),
            title,
            if minutes > 0 { Some(minutes) } else { None },
            Some(date.clone()),
            if time.is_empty() { None } else { Some(time.to_string()) },
            topics,
            "ai",
        );
        s.confidence_before = Some(0.5);
        let (start, end) = study::session_calendar_time(&s);
        let draft = CalendarEvent {
            id: String::new(),
            title: s.title.clone(),
            date: date.clone(),
            start_time: start,
            end_time: end,
            ..Default::default()
        };
        let conflicts = learner::conflicts_for(data, &draft, None);
        if !conflicts.is_empty() && !bool_arg(args, "force").unwrap_or(false) {
            return Err(format!(
                "Conflict detected with {}. Nothing was scheduled. Ask the student whether to move it or confirm an overlap.",
                conflict_text(&conflicts)
            ));
        }
        let sid = s.id.clone();
        let title = s.title.clone();
        let minutes = s.planned_minutes;
        data.sessions.push(s);
        Ok((sid, title, minutes, conflicts.len()))
    });
    match out {
        Ok((sid, title, minutes, conflicts)) => ToolOutcome::ok(
            format!("Scheduled: {title}"),
            format!(
                "Created study session {sid}: “{title}”, {minutes} minutes on {date}{}. {} Plan steps were generated from due reviews and weak areas.",
                if time.is_empty() { String::new() } else { format!(" at {time}") },
                if conflicts > 0 { "Warning: this overlaps another calendar item." } else { "" }
            ),
        )
        .with_ui(json!({ "type": "toast", "kind": "study", "text": format!("Study session created: {title}") }))
        .refresh("study")
        .refresh("calendar")
        .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not create session: {e}")),
    }
}

fn list_reviews(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let subject_id = subject_for(ctx, args);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 10) as usize;
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read reviews: {e}")),
    };
    let due = data.due_reviews(subject_id.as_deref());
    if due.is_empty() {
        return ToolOutcome::ok(
            "No reviews due.",
            "No review cards are due. Ask a retrieval question on current material instead, or create a card after teaching.",
        );
    }
    let mut lines = Vec::new();
    for r in due.iter().take(limit) {
        lines.push(format!(
            "id: {} | subject: {} | topic: {}\nQ: {}\nA: {}",
            r.id,
            data.subject(&r.subject_id)
                .map(|s| s.name.as_str())
                .unwrap_or("?"),
            r.topic,
            r.question,
            r.answer
        ));
    }
    ToolOutcome::ok(
        format!("{} due", due.len()),
        format!(
            "{} card(s) due. Ask ONE question at a time, wait for the student, then grade with grade_review_item (again/hard/good/easy) and log the attempt.\n\n{}",
            due.len(),
            lines.join("\n\n")
        ),
    )
}

fn create_review(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let subject = subject_for(ctx, args);
    let subject_name_arg = str_arg(args, "subject").to_string();
    let topic = str_arg(args, "topic");
    let question = str_arg(args, "question");
    let answer = str_arg(args, "answer");
    if topic.is_empty() || question.is_empty() || answer.is_empty() {
        return ToolOutcome::err("topic, question and answer are all required.");
    }
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let subject = subject.clone().or_else(|| {
            if subject_name_arg.is_empty() {
                None
            } else {
                data.subjects
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(&subject_name_arg))
                    .map(|s| s.id.clone())
            }
        });
        let Some(subject) = subject else {
            return Err("Could not match that subject. Use a subject from the prompt.".to_string());
        };
        if data.subject(&subject).is_none() {
            return Err("Unknown subject id.".to_string());
        }
        let r = learner::ReviewItem {
            id: new_id("rev"),
            subject_id: subject.clone(),
            topic: topic.to_string(),
            question: question.to_string(),
            answer: answer.to_string(),
            due: today_local(),
            interval_days: 1,
            ease: 2.5,
            repetitions: 0,
            lapses: 0,
            last_reviewed: None,
            history: Vec::new(),
            source: "tutor".into(),
            archived: false,
            created_at: now(),
            updated_at: now(),
        };
        let id = r.id.clone();
        data.review_items.push(r);
        Ok(id)
    });
    match out {
        Ok(id) => ToolOutcome::ok(
            "Review card created.",
            format!("Created review card {id}: “{question}” (due today)."),
        )
        .with_ui(json!({ "type": "toast", "kind": "study", "text": "Review card added" }))
        .refresh("study")
        .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not create review card: {e}")),
    }
}

fn grade_review(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let grade = str_arg(args, "grade");
    if !matches!(grade, "again" | "hard" | "good" | "easy") {
        return ToolOutcome::err("Grade must be again, hard, good or easy.");
    }
    let session_id = if str_arg(args, "session_id").is_empty() {
        ctx.session_id.clone()
    } else {
        Some(str_arg(args, "session_id").to_string())
    };
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let idx = match data.review_items.iter().position(|r| r.id == id) {
            Some(i) => i,
            None => return Err("No review card with that id.".to_string()),
        };
        let topic = data.review_items[idx].topic.clone();
        let question = data.review_items[idx].question.clone();
        let correct =
            study::grade_review(&mut data.review_items[idx], grade, session_id.as_deref());
        let due = data.review_items[idx].due.clone();
        let interval = data.review_items[idx].interval_days;
        let sid = session_id
            .clone()
            .or_else(|| data.working.active_session.clone());
        if let Some(sid) = sid
            && let Some(s) = data.session_mut(&sid)
        {
            s.questions_answered += 1;
            if correct {
                s.questions_correct += 1;
            }
            s.attempts.push(learner::Attempt {
                id: new_id("att"),
                topic,
                question,
                correct,
                confidence: 0.5,
                note: format!("review card graded {grade}"),
                at: now(),
                source: "review".into(),
            });
            s.updated_at = now();
        }
        Ok((due, interval, correct))
    });
    match out {
        Ok((due, interval, correct)) => ToolOutcome::ok(
            "Review rescheduled",
            format!("Card graded “{grade}”. Next review {due} (interval {interval} days). Correct: {correct}."),
        )
        .with_ui(json!({ "type": "toast", "kind": "study", "text": format!("Review scheduled for {due}") }))
        .refresh("study")
        .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not grade review: {e}")),
    }
}

fn log_attempt(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let correct = args.get("correct").and_then(Value::as_bool);
    let Some(correct) = correct else {
        return ToolOutcome::err("correct (true/false) is required.");
    };
    let topic = str_arg(args, "topic").to_string();
    let question = str_arg(args, "question").to_string();
    let note = str_arg(args, "note").to_string();
    let confidence = f32_arg(args, "confidence").unwrap_or(0.5).clamp(0.0, 1.0);
    let sid = {
        let explicit = str_arg(args, "session_id");
        if !explicit.is_empty() {
            Some(explicit.to_string())
        } else {
            ctx.session_id.clone()
        }
    };
    let Some(sid) = sid else {
        return ToolOutcome::err(
            "No active study session. Ask the student to start one first; practice outside a session is still fine, but it won't update session statistics.",
        );
    };
    let out = ctx.st.learners.update(&ctx.username, |data| {
        let Some(s) = data.session_mut(&sid) else {
            return Err("That study session doesn't exist.".to_string());
        };
        if !matches!(s.status.as_str(), "active" | "paused") {
            return Err("That study session isn't active.".to_string());
        }
        s.questions_answered += 1;
        if correct {
            s.questions_correct += 1;
        }
        s.attempts.push(learner::Attempt {
            id: new_id("att"),
            topic: topic.clone(),
            question: question.clone(),
            correct,
            confidence,
            note: note.clone(),
            at: now(),
            source: "tutor".into(),
        });
        s.updated_at = now();
        let answered = s.questions_answered;
        let right = s.questions_correct;
        Ok((answered, right))
    });
    match out {
        Ok((answered, right)) => ToolOutcome::ok(
            "Attempt logged.",
            format!("Logged {}. Session total: {right}/{answered} correct.", if correct { "correct" } else { "incorrect" }),
        )
        .with_ui(json!({ "type": "toast", "kind": "study", "text": format!("Question logged ({right}/{answered} correct)") }))
        .refresh("study"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not log attempt: {e}")),
    }
}

fn plan_week(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let max = args
        .get("max_sessions")
        .and_then(Value::as_u64)
        .unwrap_or(4)
        .clamp(1, 5) as usize;
    let out = ctx.st.learners.update(&ctx.username, |data| {
        if !data.settings.ai_calendar_write {
            return Err("Calendar editing is off for Chalk. Ask the student to enable it in Settings, or propose individual sessions.".to_string());
        }
        let slots = study::weekly_plan_slots(data, max);
        if slots.is_empty() {
            return Ok(Vec::<String>::new());
        }
        let mut lines = Vec::new();
        for slot in slots {
            let s = study::new_plan_session(
                data,
                Some(slot.subject_id.clone()),
                Some(slot.title.clone()),
                Some(slot.minutes),
                Some(slot.date.clone()),
                Some(slot.time.clone()),
                Vec::new(),
                "ai",
            );
            data.sessions.push(s);
            lines.push(format!("{} {} — {} ({} min) [{}]", slot.date, slot.time, slot.title, slot.minutes, slot.reason));
        }
        Ok(lines)
    });
    match out {
        Ok(lines) if lines.is_empty() => ToolOutcome::ok("Nothing to plan.", "There isn't enough review/exam data to build a useful week yet. Create a few review cards or schedule one diagnostic session first."),
        Ok(lines) => ToolOutcome::ok(
            format!("Planned {} sessions", lines.len()),
            format!("Created personalized sessions:\n{}", lines.join("\n")),
        )
        .with_ui(json!({ "type": "toast", "kind": "study", "text": format!("Planned {} study sessions", lines.len()) }))
        .refresh("study")
        .refresh("calendar")
        .refresh("today"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not plan the week: {e}")),
    }
}

fn progress(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let subject = subject_for(ctx, args);
    let data = match ctx.st.learners.read(&ctx.username, |d| d.clone()) {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(format!("Could not read progress: {e}")),
    };
    let mut s = study::progress_text(&data);
    if let Some(id) = subject {
        let due = data.due_reviews(Some(&id));
        s.push_str(&format!(
            "\nSelected subject due reviews: {}. Mastery estimate: {:.0}%.",
            due.len(),
            data.subject_mastery(&id) * 100.0
        ));
        for m in data
            .memories
            .subject
            .iter()
            .filter(|m| {
                !m.archived && m.subject_id.as_deref() == Some(&id) && m.category == "misconception"
            })
            .take(5)
        {
            s.push_str(&format!("\nWeak area: {}", m.text));
        }
    }
    let forecast = study::review_forecast(&data, 7, None);
    s.push_str("\nNext 7 days review load: ");
    s.push_str(
        &forecast
            .iter()
            .map(|d| format!("{}={}", &d.date[5..], d.due))
            .collect::<Vec<_>>()
            .join(" "),
    );
    ToolOutcome::ok("Progress loaded.", s)
}

fn search_science(args: &Value) -> ToolOutcome {
    let query = str_arg(args, "query");
    let hits = study::search(query);
    if hits.is_empty() {
        return ToolOutcome::ok(
            "No matching technique.",
            "No study-science entry matched. Try retrieval, spacing, interleaving, feedback, self-explanation, metacognition or worked examples.",
        );
    }
    let mut s = String::new();
    for t in hits.iter().take(4) {
        s.push_str(&format!(
            "\n[{}] {} — evidence: {}. {}\nBest for: {}\nCaveat: {}\nUse: {}\n",
            t.id,
            t.name,
            t.evidence,
            t.summary,
            t.best_for.join(", "),
            t.avoid_when.join("; "),
            t.how_to_use.join(" ")
        ));
        if !t.citations.is_empty() {
            s.push_str(&format!("Citation: {}\n", t.citations[0].label));
        }
    }
    ToolOutcome::ok(format!("{} technique(s)", hits.len()), s)
}

fn technique(args: &Value) -> ToolOutcome {
    let id = str_arg(args, "id");
    let Some(t) = study::technique(id) else {
        return ToolOutcome::err("No study-science entry with that id.");
    };
    let mut s = format!(
        "{} — evidence: {}\n{}\n\nEvidence note: {}\nBest for: {}\nAvoid when: {}\nHow:\n",
        t.name,
        t.evidence,
        t.summary,
        t.evidence_note,
        t.best_for.join(", "),
        t.avoid_when.join("; ")
    );
    for h in t.how_to_use {
        s.push_str(&format!("- {h}\n"));
    }
    s.push_str("\nCitations:\n");
    for c in t.citations {
        s.push_str(&format!("- {}: {}\n", c.label, c.url));
    }
    ToolOutcome::ok("Technique loaded.", s)
}

fn celebrate(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let goal_id = str_arg(args, "goal_id");
    let session_id = str_arg(args, "session_id");
    let out = ctx.st.learners.update(&ctx.username, |data| {
        if !data.settings.celebrations {
            return Err("Celebrations are turned off in Settings.".to_string());
        }
        if !goal_id.is_empty() {
            let Some(g) = data.profile.goals.iter_mut().find(|g| g.id == goal_id) else {
                return Err("No goal with that id.".to_string());
            };
            if g.status != "completed" {
                return Err(
                    "That goal is not complete yet. Do not celebrate unfinished progress."
                        .to_string(),
                );
            }
            let kind = format!("goal_{goal_id}");
            if data.milestones.iter().any(|m| m.kind == kind) {
                return Err("That goal already has a recorded celebration.".to_string());
            }
            let text = g.text.clone();
            let m = learner::Milestone {
                id: new_id("mile"),
                kind,
                title: format!("Goal completed: {}", learner::title_from_text(&text)),
                detail: "A goal the student set and confirmed as complete.".into(),
                confetti: true,
                earned_at: now(),
            };
            data.milestones.push(m.clone());
            return Ok(m);
        }
        if !session_id.is_empty() {
            let Some(s) = data.session(session_id) else {
                return Err("No session with that id.".to_string());
            };
            if s.status != "completed" {
                return Err(
                    "That session is not completed. Don't celebrate invented progress.".to_string(),
                );
            }
            let kind = format!("session_{session_id}");
            if data.milestones.iter().any(|m| m.kind == kind) {
                return Err("That session already has a recorded celebration.".to_string());
            }
            let title = s.title.clone();
            let m = learner::Milestone {
                id: new_id("mile"),
                kind,
                title: format!("Session completed: {}", learner::title_from_text(&title)),
                detail: "A study session the student actually completed and reflected on.".into(),
                confetti: true,
                earned_at: now(),
            };
            data.milestones.push(m.clone());
            return Ok(m);
        }
        Err(
            "Provide a completed goal_id or session_id. Encouragement alone is not a milestone."
                .into(),
        )
    });
    match out {
        Ok(m) => ToolOutcome::ok(
            "Celebrated a real milestone.",
            format!("Celebration triggered for “{}”.", m.title),
        )
        .with_ui(json!({ "type": "celebration", "title": m.title, "detail": m.detail, "confetti": m.confetti }))
        .refresh("progress"),
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not celebrate: {e}")),
    }
}

async fn canvas_assignments(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let Some(canvas) = &ctx.canvas else {
        return ToolOutcome::err("Canvas isn't connected for this student.");
    };
    let (year, month) = match canvas::parse_month(Some(str_arg(args, "month"))) {
        Ok(ym) => ym,
        Err(e) => return ToolOutcome::err(e),
    };
    match canvas.assignments_in_month(year, month).await {
        Ok(items) => {
            let summary = format!("{} due", items.len());
            ToolOutcome::ok(summary, canvas::format_for_model(&items, year, month))
        }
        Err(e) => ToolOutcome::err(format!("Canvas error: {e}")),
    }
}

/// The UI uses this to turn a stored draft into a readable proposal line.
pub fn proposal_summary(data: &LearnerData, p: &CalendarProposal) -> String {
    match p.action.as_str() {
        "delete" => {
            let title = p
                .event_id
                .as_deref()
                .and_then(|id| data.events.iter().find(|e| e.id == id))
                .map(|e| e.title.clone())
                .unwrap_or_else(|| "event".into());
            format!("Delete “{title}”")
        }
        _ => {
            let e = p.event.as_ref();
            match e {
                Some(e) => format!(
                    "{} “{}” on {}{}",
                    if p.action == "create" {
                        "Create"
                    } else {
                        "Update"
                    },
                    e.title,
                    e.date,
                    e.start_time
                        .as_deref()
                        .map(|t| format!(" at {t}"))
                        .unwrap_or_default()
                ),
                None => "Calendar change".into(),
            }
        }
    }
}
