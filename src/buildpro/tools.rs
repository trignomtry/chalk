//! The chat tools of Build Pro: `buildpro_projects`, `buildpro_project_context`,
//! `buildpro_start_task`, `buildpro_task_status`, `buildpro_send_message`, `buildpro_cancel_task`
//! and `buildpro_propose_plan`.
//!
//! They are offered to the model only for people on Chalk Pro, **and every call re-checks that**:
//! a model that names a tool it was not shown, or a person who lost Pro mid-conversation, reaches
//! nothing. Starting a task goes through [`create_task`], the same function the HTTP route uses, so
//! the lock, the usage limits, the offline rule and the audit trail are identical.

use std::fmt::Write as _;

use chalk_protocol::{TaskKind, TaskState};
use serde_json::{Value, json};

use super::{
    ProState, memory, pro_state,
    client_api::offline_explanation,
    devices::is_online,
    store::Core,
    tasks::{CreateError, NewMessage, NewTask, SendError, create_task, needs_attention, pending_approvals, send_message, state_label},
};
use crate::life_tools::{Outcome, ToolCtx, str_arg, tool};
use crate::{
    AppState,
    learner::{self, BUILD_THREAD, StoredMessage, new_id},
};
use std::sync::Arc;

use super::store::ThreadNote;

const NOT_ENTITLED: &str = "Build Pro is part of Chalk Pro, which is invite-only, and this account doesn't have it right now. Don't offer to work on the person's code with it.";

fn entitled(ctx: &ToolCtx) -> bool {
    pro_state(&ctx.st.entitlements, &ctx.username) == ProState::Active
}

/// The tool definitions, for people who have Build Pro. Background runs never get them.
pub fn definitions(ctx: &ToolCtx) -> Vec<Value> {
    if ctx.internal || !entitled(ctx) {
        return Vec::new();
    }
    vec![
        tool(
            "buildpro_projects",
            "List the code projects connected to the person's own computer through Build Pro, and whether their computer is online. Use it when they talk about their code, a repo or a project on their computer.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "buildpro_project_context",
            "What Chalk knows about one connected project: what it is, how it builds and tests, and notes from earlier work. Works even when the computer is offline (from what Chalk last knew).",
            json!({
                "type": "object",
                "properties": { "project": { "type": "string", "description": "Project id or name from buildpro_projects." } },
                "required": ["project"]
            }),
        ),
        tool(
            "buildpro_start_task",
            "Start Build Pro on a project: it runs on the person's own computer, can read, change and test the code, and asks them before anything risky. Use kind \"inspect\" for questions about the code (nothing is changed) and \"edit\" to change it. If their computer is offline nothing is started and you must say so honestly. This starts real work: only call it when the person asked for it.",
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Project id or name from buildpro_projects. Leave it out to use the project the person picked." },
                    "instruction": { "type": "string", "description": "What to do, in the person's words, with the detail they gave." },
                    "parent_task_id": { "type": "string", "description": "A finished task this one continues (a follow-up in the same project). Optional." },
                    "kind": { "type": "string", "enum": ["edit", "inspect"], "description": "Default edit." },
                    "files": { "type": "array", "items": { "type": "string" }, "description": "Files or folders (end a folder with /) the task should change, when the person named them." },
                    "wait_if_offline": { "type": "boolean", "description": "Queue the task for up to 30 minutes if the computer is offline. Only when the person agreed to wait." }
                },
                "required": ["instruction"]
            }),
        ),
        tool(
            "buildpro_task_status",
            "Where a Build Pro task stands: what it is doing, whether it waits for the person's approval, and what it changed. Without a task id, lists the latest tasks.",
            json!({
                "type": "object",
                "properties": { "task_id": { "type": "string", "description": "Task id (tsk_…). Optional." } }
            }),
        ),
        tool(
            "buildpro_propose_plan",
            "Show the person the plan you agreed on, with a \"Build it\" button that hands it to Build Pro. Nothing starts until they tap it. Use it when you have talked a code change through and the plan is clear, instead of starting the task yourself.",
            json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Project id or name from buildpro_projects. Leave it out to use the project the person picked." },
                    "title": { "type": "string", "description": "A short name for the change, under 60 characters." },
                    "plan": { "type": "string", "description": "The complete plan for the build agent: what to change and why, what to keep, and how to check it. It starts with a fresh context, so include every decision you made together." }
                },
                "required": ["title", "plan"]
            }),
        ),
        tool(
            "buildpro_send_message",
            "Send a chat message to a Build Pro task. While it is running this steers the coding assistant before its next step; after it finished, failed or stopped it continues the same task, coding session and saved work in the same conversation. Use it when the person wants to change course, add a detail, retry, or keep going.",
            json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Task id (tsk_…) from a previous artifact or buildpro_task_status." },
                    "message": { "type": "string", "description": "What the person wants to say to the build agent, in their words." },
                    "wait_if_offline": { "type": "boolean", "description": "For a finished task on an offline computer, queue the message for up to 30 minutes. Only when the person agreed to wait." }
                },
                "required": ["task_id", "message"]
            }),
        ),
        tool(
            "buildpro_cancel_task",
            "Stop a running Build Pro task at the person's request. What it already changed stays on their computer.",
            json!({
                "type": "object",
                "properties": { "task_id": { "type": "string" } },
                "required": ["task_id"]
            }),
        ),
    ]
}

/// Runs one of the tools, or `None` if `name` is not one of them.
pub async fn execute(ctx: &ToolCtx, name: &str, args: &Value) -> Option<Outcome> {
    if !name.starts_with("buildpro_") {
        return None;
    }
    // Checked again here: the model cannot reach Build Pro by naming a tool it was not offered.
    if !entitled(ctx) {
        return Some(Outcome::err(NOT_ENTITLED));
    }
    if ctx.internal && matches!(name, "buildpro_start_task" | "buildpro_cancel_task" | "buildpro_send_message") {
        return Some(Outcome::err("Build Pro tasks are only started or stopped when the person asks in chat."));
    }
    Some(match name {
        "buildpro_projects" => projects(ctx),
        "buildpro_project_context" => project_context(ctx, args),
        "buildpro_start_task" => start_task(ctx, args),
        "buildpro_task_status" => task_status(ctx, args),
        "buildpro_send_message" => send_task_message(ctx, args),
        "buildpro_cancel_task" => cancel_task(ctx, args),
        "buildpro_propose_plan" => propose_plan(ctx, args),
        other => Outcome::err(format!("Unknown tool: {other}")),
    })
}

/// A project by id or name (exactly, then by a unique part of the name).
fn resolve_project(core: &Core, user: &str, query: &str) -> Result<(String, String), String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Err("Say which project. Use buildpro_projects to see them.".into());
    }
    let mut all: Vec<(String, String)> = Vec::new();
    for dev in core.devices.values().filter(|d| d.username == user && d.revoked_at.is_none()) {
        if let Some(m) = core.mirrors.get(&dev.id) {
            all.extend(m.projects.iter().map(|p| (p.id.clone(), p.name.clone())));
        }
    }
    if let Some(hit) = all.iter().find(|(id, name)| id.to_lowercase() == q || name.to_lowercase() == q) {
        return Ok(hit.clone());
    }
    let partial: Vec<&(String, String)> = all.iter().filter(|(_, name)| name.to_lowercase().contains(&q)).collect();
    match partial.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!("No connected project matches \"{query}\". Use buildpro_projects to see them.")),
        many => Err(format!(
            "More than one project matches \"{query}\": {}. Ask which one.",
            many.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn projects(ctx: &ToolCtx) -> Outcome {
    let text = ctx.st.buildpro.read(|core, now| {
        let devs: Vec<_> = core.devices.values().filter(|d| d.username == ctx.username && d.revoked_at.is_none()).collect();
        if devs.is_empty() {
            return "No computer is connected to Build Pro yet. The person can connect one from the Build page: it gives a short code to run on their computer.".to_string();
        }
        let mut out = String::new();
        for d in devs {
            let state = if is_online(d, now) { "online" } else { "OFFLINE (Chalk cannot read, change or test anything there until the Chalk Desktop Agent is running)" };
            let _ = writeln!(out, "Computer \"{}\": {state}", d.name);
            let projects = core.mirrors.get(&d.id).map(|m| m.projects.as_slice()).unwrap_or(&[]);
            if projects.is_empty() {
                out.push_str("  (no projects connected yet)\n");
            }
            for p in projects {
                let _ = writeln!(
                    out,
                    "  - {} [{}] {} · {} · {:?}",
                    p.name,
                    p.id,
                    p.display_path,
                    p.language.clone().unwrap_or_else(|| "unknown language".into()),
                    p.freshness
                );
            }
        }
        out
    });
    Outcome::ok("Listed Build Pro projects", text)
}

fn project_context(ctx: &ToolCtx, args: &Value) -> Outcome {
    let found = ctx.st.buildpro.read(|core, now| {
        let (id, _) = resolve_project(core, &ctx.username, str_arg(args, "project"))?;
        let (dev, p) = core.find_project(&ctx.username, &id).ok_or("No such project.")?;
        let mut out = format!("Project \"{}\" [{}] at {} on \"{}\"\n", p.name, p.id, p.display_path, dev.name);
        if !is_online(dev, now) {
            let _ = writeln!(out, "NOTE: {}", offline_explanation(&dev.name));
        }
        if !p.description.is_empty() {
            let _ = writeln!(out, "About: {}", p.description);
        }
        if let Some(l) = &p.language {
            let _ = writeln!(out, "Language: {l}{}", p.framework.as_ref().map(|f| format!(" ({f})")).unwrap_or_default());
        }
        if let Some(g) = &p.git {
            let _ = writeln!(
                out,
                "Git: branch {}{}, {} changed file(s)",
                g.branch.clone().unwrap_or_else(|| "?".into()),
                if g.dirty { " (uncommitted changes)" } else { "" },
                g.changed_files
            );
        }
        let _ = writeln!(out, "Freshness: {:?}{}", p.freshness, p.freshness_note.as_ref().map(|n| format!(" — {n}")).unwrap_or_default());
        for (label, list) in [("Build", &p.build_commands), ("Test", &p.test_commands)] {
            for c in list {
                let _ = writeln!(out, "{label}: {}", c.command);
            }
        }
        if let Some(s) = &p.summary {
            let _ = writeln!(out, "Summary: {s}");
        }
        Ok::<_, String>((id, out))
    });
    match found {
        Ok((id, mut text)) => {
            let notes = memory::notes_for(&ctx.st, &ctx.username, &id);
            if !notes.is_empty() {
                text.push_str("Notes from earlier work:\n");
                for n in notes.iter().rev().take(10) {
                    let _ = writeln!(text, "- {}", n["text"].as_str().unwrap_or(""));
                }
            }
            Outcome::ok("Read project context", text)
        }
        Err(e) => Outcome::err(e),
    }
}

/// The project the person picked in the Build thread, if any.
fn picked_project(st: &AppState, username: &str) -> String {
    st.learners
        .read(username, |d| d.chat_thread(BUILD_THREAD).map(|t| t.project.clone()).unwrap_or_default())
        .unwrap_or_default()
}

fn start_task(ctx: &ToolCtx, args: &Value) -> Outcome {
    let asked = str_arg(args, "project").trim().to_string();
    let query = if asked.is_empty() { picked_project(&ctx.st, &ctx.username) } else { asked };
    let project = match ctx.st.buildpro.read(|core, _| resolve_project(core, &ctx.username, &query)) {
        Ok(p) => p,
        Err(e) => return Outcome::err(e),
    };
    let kind = match str_arg(args, "kind") {
        "inspect" => TaskKind::Inspect,
        "" | "edit" => TaskKind::Edit,
        other => return Outcome::err(format!("Unknown kind \"{other}\": use \"edit\" or \"inspect\".")),
    };
    let files: Vec<String> = args
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let new = NewTask {
        project_id: project.0.clone(),
        instruction: str_arg(args, "instruction").to_string(),
        kind,
        intent_paths: files,
        parent_task_id: Some(str_arg(args, "parent_task_id").trim().to_string()).filter(|id| !id.is_empty()),
        queue_if_offline: args.get("wait_if_offline").and_then(Value::as_bool).unwrap_or(false),
    };
    match create_task(&ctx.st, &ctx.username, new) {
        Ok(rec) => {
            let waiting = rec.state == TaskState::Queued && rec.delivered_at.is_none();
            let (label, device_online) = ctx.st.buildpro.read(|core, now| {
                let online = core.devices.get(&rec.device_id).is_some_and(|d| is_online(d, now));
                (state_label(&rec, online), online)
            });
            let subtitle = format!("{} · {label}", rec.project_name);
            let model_text = if waiting && !device_online {
                format!(
                    "Queued task {} for \"{}\": the computer is offline, so it will start by itself within 30 minutes if it comes online, or be cancelled. Tell the person that plainly.",
                    rec.id, rec.project_name
                )
            } else {
                format!(
                    "Started task {} on \"{}\" ({}). It runs on the person's own computer and asks them before anything risky. They can follow it on the Build page; do not claim it has finished until buildpro_task_status says so.",
                    rec.id, rec.project_name, label
                )
            };
            let title: String = rec.instruction.chars().take(80).collect();
            Outcome::ok(format!("Started Build Pro task on {}", rec.project_name), model_text).ui(json!({
                "type": "artifact", "kind": "buildpro_task", "id": rec.id, "title": title, "subtitle": subtitle
            }))
        }
        Err(e) => Outcome::err(create_error_text(e, &project.1)),
    }
}

/// Send a chat message to a task through the same path as the Build page: steer while live, or
/// continue the same session/worktree after it ended.
fn send_task_message(ctx: &ToolCtx, args: &Value) -> Outcome {
    let task_id = str_arg(args, "task_id").trim().to_string();
    let message = str_arg(args, "message").trim().to_string();
    if task_id.is_empty() {
        return Outcome::err("Say which Build Pro task to message (use buildpro_task_status to see them).");
    }
    if message.is_empty() {
        return Outcome::err("Write the message for the build agent first.");
    }
    let new = NewMessage {
        task_id,
        message,
        queue_if_offline: args.get("wait_if_offline").and_then(Value::as_bool).unwrap_or(false),
    };
    match send_message(&ctx.st, &ctx.username, new) {
        Ok(rec) => {
            let (label, online) = ctx.st.buildpro.read(|core, now| {
                let online = core.devices.get(&rec.device_id).is_some_and(|d| is_online(d, now));
                (state_label(&rec, online), online)
            });
            let waiting = rec.state == TaskState::Queued && rec.delivered_at.is_none();
            let model_text = if waiting && !online {
                format!(
                    "Queued your message for task {} on \"{}\": the computer is offline, so it will be delivered within 30 minutes if it comes online. Tell the person plainly.",
                    rec.id, rec.project_name
                )
            } else if rec.is_live() {
                format!(
                    "Sent your message to the running task {} on \"{}\" ({}). It steers the coding assistant before its next step; use buildpro_task_status to follow it.",
                    rec.id, rec.project_name, label
                )
            } else {
                format!(
                    "Reopened task {} on \"{}\" with your message ({}). It continues the same coding session and saved work; use buildpro_task_status to follow it.",
                    rec.id, rec.project_name, label
                )
            };
            let title: String = rec.instruction.chars().take(80).collect();
            Outcome::ok("Sent message to Build Pro task", model_text).ui(json!({
                "type": "artifact", "kind": "buildpro_task", "id": rec.id, "title": title, "subtitle": format!("{} · {label}", rec.project_name)
            }))
        }
        Err(e) => Outcome::err(send_error_text(e)),
    }
}

fn send_error_text(e: SendError) -> String {
    match e {
        SendError::Pro(_) => NOT_ENTITLED.to_string(),
        SendError::NoTask => "No Build Pro task matches that id. Check buildpro_task_status first.".into(),
        SendError::Offline { device } => format!(
            "The message was not sent. {} Offer to queue it for a finished task with wait_if_offline.",
            offline_explanation(&device)
        ),
        SendError::Unavailable => "That project isn't connected on the person's computer any more, so the message was not sent.".into(),
        SendError::Usage(hit) => format!("{} Nothing was sent.", hit.message()),
        SendError::NoModel => "Build Pro's model isn't available right now, so the message was not sent.".into(),
        SendError::QueueFull => "Too many requests are waiting for that computer. Try again in a moment.".into(),
        SendError::Stopping => "That task is stopping, so it can't take a message right now.".into(),
        SendError::Invalid(msg) => msg,
    }
}

/// A plan card with a "Build it" button. The task starts only when the person taps it (the client
/// calls `POST /api/buildpro/tasks` with the plan as the instruction).
fn propose_plan(ctx: &ToolCtx, args: &Value) -> Outcome {
    let asked = str_arg(args, "project").trim().to_string();
    let query = if asked.is_empty() { picked_project(&ctx.st, &ctx.username) } else { asked };
    let project = match ctx.st.buildpro.read(|core, _| resolve_project(core, &ctx.username, &query)) {
        Ok(p) => p,
        Err(e) => return Outcome::err(e),
    };
    let plan = str_arg(args, "plan").trim().to_string();
    if plan.is_empty() {
        return Outcome::err("Write out the plan first.");
    }
    let plan: String = plan.chars().take(7_500).collect();
    let mut title: String = str_arg(args, "title").trim().chars().take(80).collect();
    if title.is_empty() {
        title = plan.lines().next().unwrap_or("Plan").chars().take(60).collect();
    }
    Outcome::ok(
        format!("Plan ready for {}", project.1),
        format!(
            "The plan is shown to the person with a \"Build it\" button for \"{}\". Nothing has started. In one short sentence, ask whether it looks right; they tap Build it when it does.",
            project.1
        ),
    )
    .ui(json!({
        "type": "artifact", "kind": "build_plan", "id": new_id("pln"), "title": title,
        "subtitle": project.1, "projectId": project.0, "plan": plan
    }))
}

/// A few lines for the main chat's system prompt: what Build Pro is doing right now, so Chalk can
/// talk about running tasks without being asked to look them up. Empty without Pro or tasks.
pub fn main_chat_note(st: &Arc<AppState>, username: &str) -> String {
    if pro_state(&st.entitlements, username) != ProState::Active {
        return String::new();
    }
    let lines = st.buildpro.read(|core, now| {
        let mut rows: Vec<_> = core.tasks.values().map(|s| &s.rec).filter(|t| t.username == username).collect();
        rows.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        let recent = now - 6 * 3600;
        rows.into_iter()
            .filter(|t| t.is_live() || needs_attention(t) || t.created_at >= recent)
            .take(5)
            .map(|t| format!("- {}", task_line(core, t, now)))
            .collect::<Vec<_>>()
    });
    let mut s = String::from(
        "\n\n# Build (Chalk Pro)\nBuild Pro changes code on the person's own computer. For a code change, talk it through first: ask what is unclear and suggest an approach in a few sentences. When the plan is clear, call buildpro_propose_plan so they can tap Build it. Call buildpro_start_task directly only when they say to just build it. Use buildpro_task_status for details on a task.\n",
    );
    if lines.is_empty() {
        s.push_str("No Build tasks right now.\n");
    } else {
        s.push_str("Build tasks now (newest first):\n");
        for l in lines {
            s.push_str(&l);
            s.push('\n');
        }
    }
    s
}

/// What the model is told when a start is refused. Honest about offline.
fn create_error_text(e: CreateError, project: &str) -> String {
    match e {
        CreateError::Pro(_) => NOT_ENTITLED.to_string(),
        CreateError::NoProject | CreateError::NoParent => "That project isn't connected any more.".into(),
        CreateError::Offline { device } => format!(
            "Nothing was started. {} Offer to queue it for when the computer comes back (wait_if_offline), and meanwhile answer from buildpro_project_context.",
            offline_explanation(&device)
        ),
        CreateError::Unavailable => format!("The folder for \"{project}\" is missing on the person's computer, so nothing was started. They need to reconnect it."),
        CreateError::Usage(hit) => format!("{} Nothing was started.", hit.message()),
        CreateError::NoModel => "Build Pro's model isn't available right now, so nothing was started.".into(),
        CreateError::QueueFull => "Too many requests are waiting for that computer. Try again in a moment.".into(),
        CreateError::Invalid(msg) => msg,
    }
}

fn task_line(core: &Core, t: &super::store::TaskRec, now: i64) -> String {
    let online = core.devices.get(&t.device_id).is_some_and(|d| is_online(d, now));
    let mut s = format!("{} · {} · {} · {}", t.id, t.project_name, state_label(t, online), t.instruction.chars().take(80).collect::<String>());
    if needs_attention(t) {
        s.push_str(" · WAITING FOR THE PERSON'S APPROVAL (they answer it on the Build page)");
    }
    s
}

fn task_status(ctx: &ToolCtx, args: &Value) -> Outcome {
    let id = str_arg(args, "task_id");
    let text = ctx.st.buildpro.read(|core, now| {
        if id.is_empty() {
            let mut rows: Vec<_> = core.tasks.values().map(|s| &s.rec).filter(|t| t.username == ctx.username).collect();
            rows.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
            if rows.is_empty() {
                return Ok("No Build Pro tasks yet.".to_string());
            }
            return Ok(rows.iter().take(8).map(|t| task_line(core, t, now)).collect::<Vec<_>>().join("\n"));
        }
        let t = core.task_of(&ctx.username, id).ok_or("No such task.")?;
        let mut out = task_line(core, t, now);
        out.push('\n');
        if let Some(a) = &t.activity {
            let _ = writeln!(out, "Doing now: {}", a.label);
        }
        for a in pending_approvals(t) {
            let _ = writeln!(out, "Needs approval: {} ({:?}). The person answers it on the Build page.", a.title, a.kind);
        }
        if !t.changed_files.is_empty() {
            let _ = writeln!(out, "Changed files: {}", t.changed_files.iter().take(12).map(|f| f.path.as_str()).collect::<Vec<_>>().join(", "));
        }
        if let Some(o) = &t.outcome {
            let _ = writeln!(out, "Result: {}", o.summary);
            if let Some(e) = &o.error {
                let _ = writeln!(out, "Problem: {e}");
            }
            if let Some(v) = &o.verification {
                let _ = writeln!(out, "Checked: build {:?}, tests {:?}", v.build.status, v.tests.status);
            }
        }
        if let Some(d) = &t.reason_detail {
            let _ = writeln!(out, "Note: {d}");
        }
        Ok::<_, &str>(out)
    });
    match text {
        Ok(t) => Outcome::ok("Checked Build Pro task", t),
        Err(e) => Outcome::err(e),
    }
}

fn cancel_task(ctx: &ToolCtx, args: &Value) -> Outcome {
    let id = str_arg(args, "task_id").to_string();
    let deps = super::Deps::of(&ctx.st);
    let found = ctx.st.buildpro.run_fx(&ctx.st, |core, now| core.cancel_task(&deps, &ctx.username, &id, now));
    if !found {
        return Outcome::err("No such task.");
    }
    let state = ctx.st.buildpro.read(|core, _| core.task_of(&ctx.username, &id).map(|t| t.state));
    match state {
        Some(s) if s.is_final() => Outcome::ok("Task already ended", format!("Task {id} had already ended or was stopped before it started.")),
        _ => Outcome::ok(
            "Stopping the task",
            format!("Asked task {id} to stop. What it already changed stays on the person's computer; it will show as stopped once their computer confirms."),
        ),
    }
}

// ---- the Build thread ----------------------------------------------------------------------------

/// The system prompt of the Build thread. Chalk there is a go-between, not a programmer: the person
/// talks to it, it hands the work to the build agent on their computer, and reports back.
pub fn manager_prompt(st: &Arc<AppState>, username: &str, name: &str) -> String {
    let picked = picked_project(st, username);
    let state = st.buildpro.read(|core, now| {
        let mut out = String::new();
        let devs: Vec<_> = core.devices.values().filter(|d| d.username == username && d.revoked_at.is_none()).collect();
        if devs.is_empty() {
            out.push_str("No computer is connected yet.\n");
        }
        let mut picked_name = None;
        for d in &devs {
            let online = is_online(d, now);
            let _ = writeln!(out, "Computer \"{}\": {}", d.name, if online { "online" } else { "OFFLINE" });
            for p in core.mirrors.get(&d.id).map(|m| m.projects.as_slice()).unwrap_or(&[]) {
                let mark = if !picked.is_empty() && (p.id == picked || p.name.eq_ignore_ascii_case(&picked)) {
                    picked_name = Some(p.name.clone());
                    " (picked)"
                } else {
                    ""
                };
                let _ = writeln!(out, "  - {} [{}]{mark}", p.name, p.id);
            }
        }
        match picked_name {
            Some(n) => {
                let _ = writeln!(out, "Picked project: {n}");
            }
            None => out.push_str("Picked project: none\n"),
        }
        let mut rows: Vec<_> = core.tasks.values().map(|s| &s.rec).filter(|t| t.username == username).collect();
        rows.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        if !rows.is_empty() {
            out.push_str("Latest tasks:\n");
            for t in rows.iter().take(5) {
                let _ = writeln!(out, "  - {}", task_line(core, t, now));
            }
        }
        out
    });
    format!(
        "You are Chalk's Build planner for {name}. You do not write or change code yourself: a separate build agent runs on {name}'s own computer and does the work. Your job is to agree on a clear plan with {name} and hand it over.\n\
         \n\
         How you work:\n\
         - Talk the change through: understand what {name} wants, ask at most one or two short questions when something important is unclear, and suggest an approach in a few plain sentences. Use buildpro_project_context to see what the project is.\n\
         - As soon as the plan is clear, call buildpro_propose_plan with a complete plan (the build agent starts with a fresh context, so include every decision). {name} taps Build it to start it.\n\
         - If {name} says to just build it, or the request is already clear and small, propose the plan straight away without more questions.\n\
         - Use buildpro_task_status to say how a task is going; never say a task is done until it reports so. Use buildpro_send_message to steer a running task or continue one that finished, failed or stopped when {name} wants to change course, retry or keep going. Use buildpro_cancel_task to stop one when asked.\n\
         - If no project is picked and {name} has more than one, ask which. With one project, use it.\n\
         - If their computer is offline, say so; the plan can still be prepared.\n\
         - Keep replies short and plain. No code.\n\
         \n\
         {state}\n\
         {}",
        today_line()
    )
}

fn today_line() -> String {
    format!("Now: {}.", chrono::Local::now().format("%A %Y-%m-%d %H:%M"))
}

/// Adds a line from Build to the person's main conversation: a task ended or needs an answer.
pub fn post_to_build_thread(st: &Arc<AppState>, note: &ThreadNote) {
    if pro_state(&st.entitlements, &note.user) != ProState::Active {
        return;
    }
    let artifact = json!({ "type": "artifact", "kind": "buildpro_task", "id": note.task_id, "title": note.title, "subtitle": note.subtitle });
    let text = note.text.clone();
    // Into the main conversation: Build lives in the Build tab, and Chalk should know what it did.
    let _ = st.learners.update(&note.user, move |d| {
        let t = learner::now();
        let thread = d.thread_for_chat_mut(learner::GENERAL_THREAD);
        thread.messages.push(StoredMessage {
            id: new_id("msg"),
            role: "assistant".into(),
            content: text,
            at: t,
            proactive: true,
            actions: vec![artifact],
            ..Default::default()
        });
        thread.updated_at = t;
        Ok(())
    });
}
