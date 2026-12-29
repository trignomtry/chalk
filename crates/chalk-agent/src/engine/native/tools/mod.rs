//! The tools the model works with. Names, parameters, limits and result texts follow OpenCode's
//! (MIT License, Copyright (c) 2025 opencode), because models are used to them.
//!
//! Every call goes through [`run`]: it announces the call, asks the runner where policy needs a
//! decision, runs the tool, keeps the result to a size the conversation can carry, and reports how
//! it ended. A result that doesn't fit is saved in full to a file the model can read and search.

mod edit;
mod files;
mod helper;
mod interact;
mod patch;
mod read;
mod search;
mod shell;
mod web;

pub(crate) use files::Stamp;
pub(crate) use shell::Jobs;

use super::Inner;
use super::message::ToolCall;
use super::util::{first_line, floor_boundary, truncate_chars};
use crate::engine::{EngineEvent, PermissionKind};
use serde_json::{Value, json};
use std::sync::Arc;

/// Who is calling, and what they may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolScope {
    pub allow_edit: bool,
    pub agent: AgentKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentKind {
    Main,
    General,
    Explore,
}

impl ToolScope {
    pub(crate) fn main(allow_edit: bool) -> Self {
        ToolScope { allow_edit, agent: AgentKind::Main }
    }
    pub(crate) fn is_main(self) -> bool {
        self.agent == AgentKind::Main
    }
}

/// What a tool call came to.
pub(crate) struct Outcome {
    ok: bool,
    /// For the model.
    content: String,
    /// One line for the person.
    detail: Option<String>,
    /// Files the call changed, as the runner should resolve them.
    edited: Vec<String>,
}

impl Outcome {
    fn ok(content: impl Into<String>) -> Self {
        Outcome { ok: true, content: content.into(), detail: None, edited: Vec::new() }
    }
    fn fail(content: impl Into<String>) -> Self {
        Outcome { ok: false, content: content.into(), detail: None, edited: Vec::new() }
    }
    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    fn edited(mut self, paths: Vec<String>) -> Self {
        self.edited = paths;
        self
    }
}

/// `?` on a tool's own errors: the text goes to the model.
type Tool = Result<Outcome, String>;

// ───────────────────────────── definitions ─────────────────────────────

fn define(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": { "type": "object", "properties": properties, "required": required, "additionalProperties": false }
        }
    })
}

/// The tools offered to this agent.
pub(crate) fn definitions(inner: &Inner, scope: ToolScope) -> Value {
    let mut out = vec![read::definition(), search::glob_definition(), search::grep_definition()];
    if scope.agent != AgentKind::Explore {
        out.extend([edit::edit_definition(), edit::write_definition(), patch::definition()]);
    }
    out.extend([shell::definition(inner), web::fetch_definition(), web::search_definition()]);
    if scope.is_main() {
        out.extend([interact::todo_definition(), interact::question_definition(), helper::definition()]);
    }
    if scope.agent != AgentKind::Explore
        && let Some(skill) = interact::skill_definition(inner)
    {
        out.push(skill);
    }
    Value::Array(out)
}

// ───────────────────────────── arguments ─────────────────────────────

fn str_arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| args.get(*k).and_then(Value::as_str))
}

/// A number, also when the model wrote it as text.
fn num_arg(args: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| args.get(*k)).and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)).or_else(|| v.as_str()?.trim().parse().ok()))
}

fn bool_arg(args: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| args.get(*k)).and_then(|v| v.as_bool().or_else(|| v.as_str()?.trim().parse().ok()))
}

fn path_arg(args: &Value) -> Option<&str> {
    str_arg(args, &["path", "filePath", "file_path", "file", "directory"]).map(str::trim).filter(|p| !p.is_empty())
}

// ───────────────────────────── running ─────────────────────────────

struct Meta {
    title: String,
    paths: Vec<String>,
    command: Option<String>,
}

fn describe(name: &str, args: &Value) -> Meta {
    let path = path_arg(args).map(str::to_string);
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    let target = path.clone().unwrap_or_default();
    let mut paths: Vec<String> = path.into_iter().collect();
    let mut command = None;
    let title = match name {
        "read" => format!("Read {target}"),
        "write" => format!("Write {target}"),
        "edit" => format!("Edit {target}"),
        "patch" => {
            paths = patch::files(args);
            format!("Edit {}", if paths.is_empty() { "files".into() } else { paths.join(", ") })
        }
        "glob" => format!("Find files {}", s("pattern")),
        "grep" => format!("Search for {}", truncate_chars(s("pattern"), 100)),
        "shell" => {
            paths.clear();
            command = Some(shell::announced(args));
            format!("Run {}", truncate_chars(first_line(s("command")), 120))
        }
        "webfetch" => format!("Fetch {}", s("url")),
        "websearch" => format!("Search the web for {}", truncate_chars(s("query"), 120)),
        "question" => "Ask you a question".into(),
        "todowrite" => "Update the checklist".into(),
        "subagent" => match s("description") {
            "" => "Start a helper agent".into(),
            d => format!("Start a helper: {}", truncate_chars(d, 80)),
        },
        "skill" => format!("Load the skill {}", str_arg(args, &["id", "name"]).unwrap_or("")),
        other => other.to_string(),
    };
    Meta { title, paths, command }
}

/// Names other harnesses use for the same tools.
fn canonical(name: &str) -> &str {
    match name.trim() {
        "bash" | "Bash" | "run" | "terminal" => "shell",
        "Read" | "read_file" | "view" | "list" | "ls" => "read",
        "Write" | "write_file" => "write",
        "Edit" | "edit_file" | "str_replace" => "edit",
        "apply_patch" => "patch",
        "Grep" | "search" => "grep",
        "Glob" => "glob",
        "WebFetch" | "fetch" => "webfetch",
        "WebSearch" => "websearch",
        "TodoWrite" => "todowrite",
        "Task" | "task" | "agent" => "subagent",
        other => other,
    }
}

/// Run one call and return the text the model gets.
pub(crate) async fn run(inner: &Arc<Inner>, call: &ToolCall, scope: ToolScope) -> String {
    let name = canonical(&call.name).to_string();
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
    let offered = definitions(inner, scope);
    let names: Vec<&str> = offered.as_array().into_iter().flatten().filter_map(|t| t.pointer("/function/name").and_then(Value::as_str)).collect();
    if !names.contains(&name.as_str()) {
        return refuse(inner, call, &format!("There is no tool called `{}`. Available tools: {}.", call.name, names.join(", "))).await;
    }
    let meta = describe(&name, &args);
    let started =
        EngineEvent::ToolStarted { id: call.id.clone(), tool: name.clone(), title: meta.title, paths: meta.paths, command: meta.command.clone() };
    if !inner.emit(started).await {
        return "The task is stopping.".into();
    }
    let result = match name.as_str() {
        "read" => read::run(inner, &args).await,
        "glob" => search::glob(inner, &args).await,
        "grep" => search::grep(inner, &args).await,
        "edit" => edit::edit(inner, &args, scope).await,
        "write" => edit::write(inner, &args, scope).await,
        "patch" => patch::run(inner, &args, scope).await,
        "shell" => shell::run(inner, &args).await,
        "webfetch" => web::fetch(inner, &args).await,
        "websearch" => web::search(inner, &args).await,
        "todowrite" => interact::todowrite(inner, &args).await,
        "question" => interact::question(inner, &args).await,
        "skill" => interact::skill(inner, &args),
        "subagent" => helper::run(inner, &args, scope).await,
        _ => Err("Unknown tool.".into()),
    };
    let outcome = result.unwrap_or_else(Outcome::fail);
    let content = inner.redact(&outcome.content);
    let detail = outcome.detail.or_else(|| Some(first_line(&content).to_string())).map(|d| truncate_chars(d.trim(), 300)).filter(|d| !d.is_empty());
    for path in outcome.edited {
        inner.emit(EngineEvent::FileEdited { path }).await;
    }
    inner.emit(EngineEvent::ToolFinished { id: call.id.clone(), ok: outcome.ok, detail }).await;
    if !outcome.ok {
        inner.log(&format!("{name} failed: {}", truncate_chars(&content, 300)));
    }
    content
}

/// Report a call that could not even start.
pub(crate) async fn refuse(inner: &Arc<Inner>, call: &ToolCall, why: &str) -> String {
    let name = if call.name.trim().is_empty() { "unknown".to_string() } else { call.name.clone() };
    inner.log(&format!("refused a call to {name}: {why}"));
    inner.emit(EngineEvent::ToolStarted { id: call.id.clone(), tool: name.clone(), title: name, paths: Vec::new(), command: None }).await;
    inner.emit(EngineEvent::ToolFinished { id: call.id.clone(), ok: false, detail: Some(truncate_chars(why, 300)) }).await;
    why.to_string()
}

// ───────────────────────────── output limits ─────────────────────────────

pub(crate) const MAX_LINES: usize = 2_000;
pub(crate) const MAX_BYTES: usize = 50 * 1024;

/// Save text the conversation has no room for, and return where.
fn save_output(inner: &Inner, kind: &str, text: &str) -> Option<String> {
    let path = inner.engine_home.join("tmp").join(format!("{kind}-{}.txt", crate::util::random_hex(6)));
    std::fs::write(&path, inner.redact(text)).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// The beginning of a long text, with a pointer to the whole.
fn limited(inner: &Inner, kind: &str, text: String) -> String {
    let lines = text.lines().count();
    if text.len() <= MAX_BYTES && lines <= MAX_LINES {
        return text;
    }
    let mut cut = floor_boundary(&text, MAX_BYTES);
    if let Some((i, _)) = text.match_indices('\n').nth(MAX_LINES - 1) {
        cut = cut.min(i);
    }
    let shown = &text[..cut];
    let place = match save_output(inner, kind, &text) {
        Some(path) => format!(" The full text ({lines} lines) is in {path}; use grep or read with offset and limit on it."),
        None => String::new(),
    };
    format!("{shown}\n\n[Output truncated.{place}]")
}

/// Ask the runner about something that isn't a file.
async fn ask_network(inner: &Arc<Inner>, title: String, what: &str) -> Result<(), String> {
    inner.request_permission(PermissionKind::Network, title, Some(what.to_string()), Vec::new()).await
}
