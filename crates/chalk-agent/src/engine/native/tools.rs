//! The native engine's in-process toolset.
//!
//! File tools (`read`, `write`, `edit`, `patch`, `glob`, `grep`, `todowrite`, `todoread`, `skill`,
//! `execute`) run directly in Rust with no child process. Only `shell` spawns a command, in its own
//! process group with a cleared environment. Every tool reports through [`EngineEvent`] and routes
//! risky actions through the runner's existing permission protocol.

use super::util::{
    GroupGuard, clean_html_text, decode_entities, deny_path_matches, first_line, html_to_text, path_glob_match, percent_decode, truncate_chars,
};
use super::{Inner, Message, ToolCall};
use crate::engine::{EngineEvent, PermissionKind};
use crate::policy::Access;
use chalk_protocol::{ApprovalField, ApprovalOption, PlanStatus, PlanStep};
use regex::RegexBuilder;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ToolScope {
    pub allow_edit: bool,
    pub depth: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct ToolOutcome {
    pub ok: bool,
    pub content: String,
}

struct ExecResult {
    ok: bool,
    content: String,
    detail: Option<String>,
    edited: Vec<String>,
}

impl ExecResult {
    fn ok(content: impl Into<String>) -> Self {
        let content = content.into();
        let detail = Some(truncate_chars(first_line(&content), 300)).filter(|d| !d.is_empty());
        ExecResult { ok: true, content, detail, edited: Vec::new() }
    }
    fn fail(content: impl Into<String>) -> Self {
        let content = content.into();
        let detail = Some(truncate_chars(first_line(&content), 300)).filter(|d| !d.is_empty());
        ExecResult { ok: false, content, detail, edited: Vec::new() }
    }
    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(truncate_chars(&detail.into(), 300));
        self
    }
    fn with_edited(mut self, paths: Vec<String>) -> Self {
        self.edited = paths;
        self
    }
}

fn all_tool_definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a text file inside the project. Returns line-numbered text. Use offset and limit for large files instead of reading them whole. Paths may be project-relative or absolute.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File path" },
                        "offset": { "type": "integer", "description": "First line to return (1-based, default 1)" },
                        "limit": { "type": "integer", "description": "Maximum lines to return (default 2000)" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write",
                "description": "Create or overwrite a file with exact content. Parent folders are created as needed. Use edit for small changes to an existing file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File path" },
                        "content": { "type": "string", "description": "Complete file content" }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit",
                "description": "Replace an exact substring in a file. oldString must match exactly and be unique unless replaceAll is true.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File path" },
                        "oldString": { "type": "string", "description": "Exact text to replace" },
                        "newString": { "type": "string", "description": "Replacement text" },
                        "replaceAll": { "type": "boolean", "description": "Replace every occurrence" }
                    },
                    "required": ["path", "oldString", "newString"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "patch",
                "description": "Apply a multi-file patch in apply_patch format (`*** Begin Patch`, `*** Add File: path`, `*** Update File: path` with `@@` hunks using ` `, `-`, `+` lines, `*** Delete File: path`, `*** End Patch`). Unified diffs with `---`/`+++`/`@@` are also accepted.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "patchText": { "type": "string", "description": "Patch text" }
                    },
                    "required": ["patchText"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find files in the project matching a glob pattern (`**` spans folders, `*` stays inside one name). Returns relative paths.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Glob pattern, for example `src/**/*.rs`" },
                        "path": { "type": "string", "description": "Folder to search under (default the project root)" }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Search file contents in the project with a regular expression. Returns matching lines as path:line: text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regular expression" },
                        "path": { "type": "string", "description": "File or folder to search (default the project root)" },
                        "include": { "type": "string", "description": "Only search files matching this glob" },
                        "caseSensitive": { "type": "boolean", "description": "Match case exactly (default false)" }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Run a shell command in the project folder. Use for builds, tests and commands that need a program. Prefer the file tools for reading, searching and editing. Avoid leaving background processes running.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Command line" }
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "webfetch",
                "description": "Fetch a public web page and return its readable text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "http(s) URL" }
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "websearch",
                "description": "Search the web and return a short list of result titles, URLs and snippets.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search query" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "todowrite",
                "description": "Write or replace the task checklist shown to the person. Keep it short (3-7 plain-language steps) and update statuses as you go.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "todos": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "content": { "type": "string" },
                                    "status": { "type": "string", "enum": ["pending", "in_progress", "done", "skipped"] }
                                },
                                "required": ["content"]
                            }
                        }
                    },
                    "required": ["todos"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "todoread",
                "description": "Read the current task checklist.",
                "parameters": { "type": "object", "properties": {} }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "question",
                "description": "Ask the person a multiple-choice or free-form question when a decision genuinely needs their input. Use sparingly.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "questions": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "header": { "type": "string" },
                                    "question": { "type": "string" },
                                    "options": {
                                        "type": "array",
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "label": { "type": "string" },
                                                "description": { "type": "string" }
                                            },
                                            "required": ["label"]
                                        }
                                    },
                                    "multiple": { "type": "boolean" }
                                },
                                "required": ["question"]
                            }
                        }
                    },
                    "required": ["questions"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "subagent",
                "description": "Delegate a self-contained piece of work to a helper agent. `explore` is read-only; `general` can edit. Returns the helper's final report.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "agent": { "type": "string", "description": "`explore` (read-only) or `general` (default)" },
                        "description": { "type": "string", "description": "Short label for the person" },
                        "prompt": { "type": "string", "description": "Complete self-contained instructions for the helper" }
                    },
                    "required": ["prompt"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "skill",
                "description": "Load a project skill's instructions by id (from `.chalk/skills/<id>/SKILL.md`). Without an id, lists available skills.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Skill id" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "execute",
                "description": "Code Mode: run several tool calls in one step and return their combined output. Accepts a JSON call list `{ \"calls\": [{ \"tool\": \"read\", \"input\": { \"path\": \"...\" } }] }` or a short script of `await tools.name({...})` calls. Inner calls go through the same permissions and events; execute cannot call itself.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string", "description": "Script or JSON call list" }
                    },
                    "required": ["code"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "generate_image",
                "description": "Generate an image from a text prompt through the model service's image endpoint and save it to the project (when that service offers image generation).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string", "description": "What the image should show" },
                        "path": { "type": "string", "description": "Where to save it (default generated-image.png)" },
                        "model": { "type": "string", "description": "Optional image model id" },
                        "size": { "type": "string", "description": "Optional size such as 1024x1024" }
                    },
                    "required": ["prompt"]
                }
            }
        }
    ])
}

pub(crate) fn tool_definitions() -> Value {
    all_tool_definitions()
}

/// Tools offered to a helper agent, matching OpenCode desktop's built-in agent defaults:
/// `general` has every tool except `question`, while `explore`/`plan` are read-only search
/// helpers limited to reading, searching, fetching and running shell commands.
pub(crate) fn tool_definitions_for(agent: &str) -> Value {
    let full = all_tool_definitions();
    let deny_question = !matches!(agent, "explore" | "plan");
    let explore_tools = ["read", "glob", "grep", "shell", "webfetch", "websearch"];
    let filtered: Vec<Value> = full
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|tool| {
            let Some(name) = tool.pointer("/function/name").and_then(Value::as_str) else { return false };
            if explore_tools.contains(&name) {
                return true;
            }
            if matches!(agent, "explore" | "plan") {
                return false;
            }
            if deny_question {
                return name != "question";
            }
            true
        })
        .collect();
    Value::Array(filtered)
}

// ───────────────────────────── argument helpers ─────────────────────────────

fn str_arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = args.get(*key).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

fn path_arg(args: &Value) -> Option<&str> {
    str_arg(args, &["path", "filePath", "file_path", "file", "directory"])
}

fn patch_arg(args: &Value) -> Option<&str> {
    str_arg(args, &["patchText", "patch_text", "patch", "input"])
}

fn bool_arg(args: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|k| args.get(*k).and_then(Value::as_bool).unwrap_or(false))
}

fn patch_files(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        for prefix in ["*** Add File:", "*** Update File:", "*** Delete File:", "*** Move to:"] {
            if let Some(rest) = l.strip_prefix(prefix) {
                let p = rest.trim();
                if !p.is_empty() && !out.iter().any(|x| x == p) {
                    out.push(p.to_string());
                }
            }
        }
        if let Some(rest) = l.strip_prefix("+++ ") {
            let p = rest.trim();
            let p = p.strip_prefix("b/").unwrap_or(p);
            if p != "/dev/null" && !p.is_empty() && !out.iter().any(|x| x == p) {
                out.push(p.to_string());
            }
        }
    }
    out
}

struct CallMeta {
    title: String,
    paths: Vec<String>,
    command: Option<String>,
}

fn describe(inner: &Inner, name: &str, args: &Value, scope: ToolScope) -> CallMeta {
    let path = path_arg(args).unwrap_or("");
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    let (title, paths, command) = match name {
        "write" => (format!("Write {path}"), if path.is_empty() { vec![] } else { vec![path.to_string()] }, None),
        "edit" => (format!("Edit {path}"), if path.is_empty() { vec![] } else { vec![path.to_string()] }, None),
        "read" => (format!("Read {path}"), if path.is_empty() { vec![] } else { vec![path.to_string()] }, None),
        "patch" => {
            let files = patch_arg(args).map(patch_files).unwrap_or_default();
            let shown = if files.is_empty() { "files".to_string() } else { files.join(", ") };
            (format!("Edit {shown}"), files, None)
        }
        "glob" => (format!("Find files {}", s("pattern")), if path.is_empty() { vec![] } else { vec![path.to_string()] }, None),
        "grep" => (format!("Search for {}", s("pattern")), if path.is_empty() { vec![] } else { vec![path.to_string()] }, None),
        "shell" => {
            let command = s("command").to_string();
            (format!("Run {}", truncate_chars(first_line(&command), 120)), Vec::new(), Some(command))
        }
        "webfetch" => (format!("Fetch {}", s("url")), Vec::new(), None),
        "websearch" => (format!("Search the web for {}", truncate_chars(s("query"), 120)), Vec::new(), None),
        "question" => ("Ask you a question".to_string(), Vec::new(), None),
        "subagent" => {
            let agent = if s("agent").is_empty() { s("subagent_type") } else { s("agent") };
            let desc = s("description");
            let title = if !desc.is_empty() {
                format!("Start a helper: {}", truncate_chars(desc, 80))
            } else if !agent.is_empty() {
                format!("Start the {agent} helper")
            } else {
                "Start a helper agent".to_string()
            };
            (title, Vec::new(), None)
        }
        "execute" => ("Use Code Mode".to_string(), Vec::new(), None),
        "skill" => (format!("Load the skill {}", s("id")), Vec::new(), None),
        "generate_image" => ("Generate an image".to_string(), Vec::new(), None),
        "todowrite" | "todoread" => ("Update the checklist".to_string(), Vec::new(), None),
        _ => (name.to_string(), Vec::new(), None),
    };
    let _ = (inner, scope);
    CallMeta { title, paths, command }
}

// ───────────────────────────── permission gates ─────────────────────────────

fn absolute_lexical(inner: &Inner, requested: &str) -> PathBuf {
    let p = Path::new(requested);
    if p.is_absolute() {
        crate::util::lexical_normalize(p)
    } else {
        crate::util::lexical_normalize(&inner.project_root.join(p))
    }
}

fn under(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
}

fn engine_tmp(inner: &Inner) -> PathBuf {
    let home = std::fs::canonicalize(&inner.engine_home).unwrap_or_else(|_| inner.engine_home.clone());
    home.join("tmp")
}

fn under_engine_tmp(inner: &Inner, requested: &str) -> bool {
    let abs = absolute_lexical(inner, requested);
    let tmp = engine_tmp(inner);
    under(&abs, &tmp) && abs != tmp
}

fn under_engine_home(inner: &Inner, requested: &str) -> bool {
    let abs = absolute_lexical(inner, requested);
    let home = std::fs::canonicalize(&inner.engine_home).unwrap_or_else(|_| inner.engine_home.clone());
    under(&abs, &home)
}

async fn gate(inner: &Arc<Inner>, name: &str, args: &Value, meta: &CallMeta, scope: ToolScope) -> Result<(), String> {
    match name {
        "shell" => {
            let Some(command) = args.get("command").and_then(Value::as_str) else { return Ok(()) };
            inner
                .request_permission(
                    PermissionKind::Shell,
                    format!("Run {}", truncate_chars(first_line(command), 120)),
                    Some(command.to_string()),
                    Vec::new(),
                )
                .await
        }
        "webfetch" => {
            let Some(url) = args.get("url").and_then(Value::as_str) else { return Ok(()) };
            inner
                .request_permission(PermissionKind::Network, format!("Fetch {url}"), Some(url.to_string()), Vec::new())
                .await
        }
        "websearch" => {
            let Some(query) = args.get("query").and_then(Value::as_str) else { return Ok(()) };
            inner
                .request_permission(
                    PermissionKind::Network,
                    format!("Search the web for {}", truncate_chars(query, 120)),
                    Some(query.to_string()),
                    Vec::new(),
                )
                .await
        }
        "grep" => {
            let Some(pattern) = args.get("pattern").and_then(Value::as_str) else { return Ok(()) };
            if regex::Regex::new(pattern).is_err() {
                return Ok(());
            }
            let paths = path_arg(args).filter(|p| !p.is_empty()).map(|p| vec![p.to_string()]).unwrap_or_default();
            inner
                .request_permission(
                    PermissionKind::Search,
                    format!("Search the project for {pattern}"),
                    None,
                    paths,
                )
                .await
        }
        "read" => {
            let Some(requested) = path_arg(args) else { return Ok(()) };
            if under_engine_tmp(inner, requested) {
                return Ok(());
            }
            let mut ask = under_engine_home(inner, requested);
            match inner.guard.resolve(requested, Access::Read) {
                Ok(r) => {
                    if r.sensitive || deny_path_matches(&inner.deny_paths, &r.relative, requested) {
                        ask = true;
                    }
                }
                Err(_) => ask = true,
            }
            if ask {
                inner
                    .request_permission(PermissionKind::Read, format!("Read {requested}"), None, vec![requested.to_string()])
                    .await
            } else {
                Ok(())
            }
        }
        "edit" | "write" | "patch" => {
            let paths: Vec<String> = if name == "patch" {
                patch_arg(args).map(patch_files).unwrap_or_default()
            } else {
                path_arg(args).map(|p| vec![p.to_string()]).unwrap_or_default()
            };
            if paths.is_empty() {
                return Ok(());
            }
            let mut ask = !scope.allow_edit;
            for requested in &paths {
                if under_engine_tmp(inner, requested) {
                    continue;
                }
                if under_engine_home(inner, requested) {
                    ask = true;
                    continue;
                }
                match inner.guard.resolve(requested, Access::Write) {
                    Ok(r) => {
                        if r.sensitive
                            || deny_path_matches(&inner.deny_paths, &r.relative, requested)
                            || r.relative.split('/').any(|c| c.eq_ignore_ascii_case(".git"))
                        {
                            ask = true;
                        }
                    }
                    Err(_) => ask = true,
                }
            }
            if ask {
                let shown = paths.join(", ");
                let title = if name == "write" && paths.len() == 1 && !inner.guard.resolve(&paths[0], Access::Write).map(|r| r.exists).unwrap_or(false) {
                    format!("Create {shown}")
                } else {
                    format!("Edit {shown}")
                };
                inner.request_permission(PermissionKind::Edit, title, None, paths).await
            } else {
                Ok(())
            }
        }
        "generate_image" => {
            let requested = path_arg(args).filter(|p| !p.is_empty()).unwrap_or("generated-image.png");
            let mut ask_edit = !scope.allow_edit;
            match inner.guard.resolve(requested, Access::Write) {
                Ok(r) => {
                    if r.sensitive
                        || deny_path_matches(&inner.deny_paths, &r.relative, requested)
                        || r.relative.split('/').any(|c| c.eq_ignore_ascii_case(".git"))
                    {
                        ask_edit = true;
                    }
                }
                Err(_) => ask_edit = true,
            }
            if ask_edit {
                inner
                    .request_permission(PermissionKind::Edit, format!("Create {requested}"), None, vec![requested.to_string()])
                    .await?;
            }
            let prompt = args.get("prompt").and_then(Value::as_str).unwrap_or("");
            inner
                .request_permission(
                    PermissionKind::Other,
                    format!("Generate an image with {}", truncate_chars(prompt, 120)),
                    None,
                    vec![requested.to_string()],
                )
                .await
        }
        "glob" => {
            let Some(requested) = path_arg(args).filter(|p| !p.is_empty()) else { return Ok(()) };
            if under_engine_tmp(inner, requested) {
                return Ok(());
            }
            let mut ask = under_engine_home(inner, requested);
            if inner.guard.resolve(requested, Access::Read).is_err() {
                ask = true;
            }
            if ask {
                inner
                    .request_permission(
                        PermissionKind::External,
                        format!("Access outside the project: {requested}"),
                        None,
                        vec![requested.to_string()],
                    )
                    .await
            } else {
                Ok(())
            }
        }
        _ => {
            let _ = (args, meta);
            Ok(())
        }
    }
}

// ───────────────────────────── tool execution ─────────────────────────────

pub(crate) async fn run_tool(inner: &Arc<Inner>, id: &str, name: &str, raw_arguments: &str, scope: ToolScope) -> ToolOutcome {
    let args: Value = if raw_arguments.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(raw_arguments) {
            Ok(v) if !v.is_null() => v,
            Ok(_) => json!({}),
            Err(e) => {
                let _ = inner
                    .emit(EngineEvent::ToolStarted {
                        id: id.to_string(),
                        tool: name.to_string(),
                        title: name.to_string(),
                        paths: Vec::new(),
                        command: None,
                    })
                    .await;
                let message = format!("Invalid arguments for {name}: {e}");
                let _ = inner
                    .emit(EngineEvent::ToolFinished {
                        id: id.to_string(),
                        ok: false,
                        detail: Some(truncate_chars(&message, 300)),
                    })
                    .await;
                return ToolOutcome { ok: false, content: message };
            }
        }
    };
    let meta = describe(inner, name, &args, scope);
    if !inner
        .emit(EngineEvent::ToolStarted {
            id: id.to_string(),
            tool: name.to_string(),
            title: meta.title.clone(),
            paths: meta.paths.clone(),
            command: meta.command.clone(),
        })
        .await
    {
        return ToolOutcome { ok: false, content: "The task is no longer running.".into() };
    }
    if let Err(reason) = gate(inner, name, &args, &meta, scope).await {
        let content = format!("Permission denied: {}", inner.redact(&reason));
        let _ = inner
            .emit(EngineEvent::ToolFinished {
                id: id.to_string(),
                ok: false,
                detail: Some(truncate_chars(first_line(&content), 300)),
            })
            .await;
        return ToolOutcome { ok: false, content };
    }
    let result = execute(inner, name, &args, scope).await;
    let content = inner.redact(&result.content);
    let detail = result
        .detail
        .map(|d| inner.redact(&d))
        .or_else(|| Some(truncate_chars(first_line(&content), 300)).filter(|d| !d.is_empty()));
    let _ = inner
        .emit(EngineEvent::ToolFinished { id: id.to_string(), ok: result.ok, detail })
        .await;
    if result.ok {
        for path in result.edited {
            let path = inner.redact(&path);
            let _ = inner.emit(EngineEvent::FileEdited { path }).await;
        }
    }
    ToolOutcome { ok: result.ok, content }
}

async fn execute(inner: &Arc<Inner>, name: &str, args: &Value, scope: ToolScope) -> ExecResult {
    match name {
        "read" => exec_read(inner, args),
        "write" => exec_write(inner, args),
        "edit" => exec_edit(inner, args),
        "patch" => exec_patch(inner, args),
        "glob" => exec_glob(inner, args),
        "grep" => exec_grep(inner, args),
        "shell" => exec_shell(inner, args).await,
        "webfetch" => exec_webfetch(inner, args).await,
        "websearch" => exec_websearch(inner, args).await,
        "todowrite" => exec_todowrite(inner, args).await,
        "todoread" => exec_todoread(inner),
        "question" => {
            if scope.depth > 0 {
                ExecResult::fail("Helper agents can't ask the person directly; report back to the main assistant instead.")
            } else {
                exec_question(inner, args).await
            }
        }
        "subagent" => exec_subagent(inner, args, scope).await,
        "skill" => exec_skill(inner, args),
        "execute" => exec_code_mode(inner, args, scope).await,
        "generate_image" => exec_generate_image(inner, args).await,
        other => ExecResult::fail(format!("Unknown tool `{other}`.")),
    }
}

fn resolve_exec_path(inner: &Inner, requested: &str, access: Access) -> Result<PathBuf, String> {
    match inner.guard.resolve(requested, access) {
        Ok(r) => Ok(r.absolute),
        Err(_) => Ok(absolute_lexical(inner, requested)),
    }
}

fn rel_display(inner: &Inner, path: &Path) -> String {
    path.strip_prefix(&inner.project_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

// ───────────── read / write / edit / patch ─────────────

fn exec_read(inner: &Inner, args: &Value) -> ExecResult {
    let Some(requested) = path_arg(args) else { return ExecResult::fail("read needs a path") };
    let abs = match resolve_exec_path(inner, requested, Access::Read) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    let meta = match std::fs::metadata(&abs) {
        Ok(m) => m,
        Err(e) => return ExecResult::fail(format!("Could not read {requested}: {e}")),
    };
    if meta.is_dir() {
        return ExecResult::fail(format!("{requested} is a directory; use glob to list its files."));
    }
    if meta.len() > 16 * 1024 * 1024 {
        return ExecResult::fail(format!("{requested} is too large to read ({} bytes).", meta.len()));
    }
    let bytes = match std::fs::read(&abs) {
        Ok(b) => b,
        Err(e) => return ExecResult::fail(format!("Could not read {requested}: {e}")),
    };
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return ExecResult::ok(format!("Binary file {requested} ({} bytes); content not shown.", bytes.len()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(2_000).clamp(1, 5_000) as usize;
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return ExecResult::ok(format!("(empty file: {requested})")).with_detail(format!("Read {requested} (0 lines)"));
    }
    let start = offset.saturating_sub(1).min(total);
    let end = (start + limit).min(total);
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate().take(end).skip(start) {
        out.push_str(&format!("{:>5}| {}\n", i + 1, truncate_chars(line, 2_000)));
        if out.len() > 80_000 {
            out.push_str("… (output shortened)\n");
            break;
        }
    }
    if end < total {
        out.push_str(&format!("\n[showing lines {}-{} of {total}; use offset to read more]\n", start + 1, end));
    }
    ExecResult::ok(out).with_detail(format!("Read {requested} ({} lines)", end.saturating_sub(start)))
}

fn exec_write(inner: &Inner, args: &Value) -> ExecResult {
    let Some(requested) = path_arg(args) else { return ExecResult::fail("write needs a path") };
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return ExecResult::fail("write needs `content` (a string)");
    };
    let abs = match resolve_exec_path(inner, requested, Access::Write) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    if abs.is_dir() {
        return ExecResult::fail(format!("{requested} is a directory."));
    }
    if let Some(parent) = abs.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return ExecResult::fail(format!("Could not create the folder for {requested}: {e}"));
    }
    if let Err(e) = std::fs::write(&abs, content.as_bytes()) {
        return ExecResult::fail(format!("Could not write {requested}: {e}"));
    }
    ExecResult::ok(format!("Wrote {} bytes to {requested}.", content.len()))
        .with_detail(format!("Wrote {requested}"))
        .with_edited(vec![requested.to_string()])
}

fn exec_edit(inner: &Inner, args: &Value) -> ExecResult {
    let Some(requested) = path_arg(args) else { return ExecResult::fail("edit needs a path") };
    let Some(old) = str_arg(args, &["oldString", "old_string", "oldText", "old"]) else {
        return ExecResult::fail("edit needs `oldString`");
    };
    let Some(new) = str_arg(args, &["newString", "new_string", "newText", "new"]) else {
        return ExecResult::fail("edit needs `newString`");
    };
    if old.is_empty() {
        return ExecResult::fail("edit needs a non-empty oldString");
    }
    let abs = match resolve_exec_path(inner, requested, Access::Write) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    let bytes = match std::fs::read(&abs) {
        Ok(b) => b,
        Err(e) => return ExecResult::fail(format!("Could not read {requested}: {e}")),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let count = text.matches(old).count();
    if count == 0 {
        return ExecResult::fail(format!("oldString was not found in {requested}."));
    }
    let replace_all = bool_arg(args, &["replaceAll", "replace_all"]);
    if count > 1 && !replace_all {
        return ExecResult::fail(format!(
            "oldString appears {count} times in {requested}; include more surrounding text or set replaceAll."
        ));
    }
    let updated = if replace_all { text.replace(old, new) } else { text.replacen(old, new, 1) };
    if let Err(e) = std::fs::write(&abs, updated.as_bytes()) {
        return ExecResult::fail(format!("Could not write {requested}: {e}"));
    }
    ExecResult::ok(format!("Edited {requested} ({count} replacement(s))."))
        .with_detail(format!("Edited {requested}"))
        .with_edited(vec![requested.to_string()])
}

enum PatchKind {
    Add,
    Update,
    Delete,
}

struct PatchOp {
    kind: PatchKind,
    path: String,
    move_to: Option<String>,
    add_lines: Vec<String>,
    hunks: Vec<(Vec<String>, Vec<String>)>,
}

fn parse_patch(text: &str) -> Result<Vec<PatchOp>, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut ops: Vec<PatchOp> = Vec::new();
    let mut cur: Option<PatchOp> = None;
    let mut hunk: Option<(Vec<String>, Vec<String>)> = None;

    let flush_hunk = |cur: &mut Option<PatchOp>, hunk: &mut Option<(Vec<String>, Vec<String>)>| {
        if let Some((old, new)) = hunk.take()
            && let Some(op) = cur.as_mut()
            && (!old.is_empty() || !new.is_empty())
        {
            op.hunks.push((old, new));
        }
    };
    let flush_op = |ops: &mut Vec<PatchOp>, cur: &mut Option<PatchOp>, hunk: &mut Option<(Vec<String>, Vec<String>)>| {
        flush_hunk(cur, hunk);
        if let Some(op) = cur.take() {
            ops.push(op);
        }
    };

    let has_markers = lines.iter().any(|l| l.trim_start().starts_with("*** "));
    if has_markers {
        for raw in lines {
            let line = raw.trim_end_matches('\r');
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("*** Add File:") {
                flush_op(&mut ops, &mut cur, &mut hunk);
                cur = Some(PatchOp { kind: PatchKind::Add, path: rest.trim().to_string(), move_to: None, add_lines: Vec::new(), hunks: Vec::new() });
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("*** Update File:") {
                flush_op(&mut ops, &mut cur, &mut hunk);
                cur = Some(PatchOp { kind: PatchKind::Update, path: rest.trim().to_string(), move_to: None, add_lines: Vec::new(), hunks: Vec::new() });
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("*** Delete File:") {
                flush_op(&mut ops, &mut cur, &mut hunk);
                cur = Some(PatchOp { kind: PatchKind::Delete, path: rest.trim().to_string(), move_to: None, add_lines: Vec::new(), hunks: Vec::new() });
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("*** Move to:") {
                if let Some(op) = cur.as_mut() {
                    op.move_to = Some(rest.trim().to_string());
                }
                continue;
            }
            if trimmed == "*** End Patch" || trimmed == "*** Begin Patch" || trimmed == "*** End of File" {
                if trimmed == "*** End Patch" {
                    flush_op(&mut ops, &mut cur, &mut hunk);
                }
                continue;
            }
            let Some(op) = cur.as_mut() else { continue };
            match op.kind {
                PatchKind::Add => {
                    if let Some(rest) = line.strip_prefix('+') {
                        op.add_lines.push(rest.to_string());
                    } else if !line.is_empty() {
                        op.add_lines.push(line.to_string());
                    }
                }
                PatchKind::Delete => {}
                PatchKind::Update => {
                    if trimmed.starts_with("@@") {
                        flush_hunk(&mut cur, &mut hunk);
                        hunk = Some((Vec::new(), Vec::new()));
                        continue;
                    }
                    let h = hunk.get_or_insert_with(|| (Vec::new(), Vec::new()));
                    if let Some(rest) = line.strip_prefix(' ') {
                        h.0.push(rest.to_string());
                        h.1.push(rest.to_string());
                    } else if let Some(rest) = line.strip_prefix('-') {
                        h.0.push(rest.to_string());
                    } else if let Some(rest) = line.strip_prefix('+') {
                        h.1.push(rest.to_string());
                    } else if line.is_empty() {
                        h.0.push(String::new());
                        h.1.push(String::new());
                    } else {
                        return Err(format!("Unrecognised patch line: {}", truncate_chars(line, 120)));
                    }
                }
            }
        }
        flush_op(&mut ops, &mut cur, &mut hunk);
        if ops.is_empty() {
            return Err("The patch named no files.".into());
        }
        return Ok(ops);
    }

    // Unified diff fallback.
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("+++ ") {
            let new_path = rest.trim().split('\t').next().unwrap_or("").trim();
            let new_path = new_path.strip_prefix("b/").unwrap_or(new_path);
            let old_path = if i > 0 {
                lines[i - 1]
                    .trim_end_matches('\r')
                    .strip_prefix("--- ")
                    .map(|s| s.trim().split('\t').next().unwrap_or("").trim().to_string())
            } else {
                None
            };
            let old_path = old_path.as_deref().map(|p| p.strip_prefix("a/").unwrap_or(p)).unwrap_or("");
            let (kind, path) = if old_path == "/dev/null" {
                (PatchKind::Add, new_path.to_string())
            } else if new_path == "/dev/null" {
                (PatchKind::Delete, old_path.to_string())
            } else {
                (PatchKind::Update, new_path.to_string())
            };
            let mut op = PatchOp { kind, path, move_to: None, add_lines: Vec::new(), hunks: Vec::new() };
            i += 1;
            let mut hunk: Option<(Vec<String>, Vec<String>)> = None;
            while i < lines.len() {
                let l = lines[i].trim_end_matches('\r');
                if l.starts_with("--- ") || l.starts_with("diff --git ") {
                    break;
                }
                if l.starts_with("@@") {
                    if let Some((a, b)) = hunk.take()
                        && (!a.is_empty() || !b.is_empty())
                    {
                        op.hunks.push((a, b));
                    }
                    hunk = Some((Vec::new(), Vec::new()));
                } else if l.starts_with('\\') {
                    // "\ No newline at end of file"
                } else if let Some(h) = hunk.as_mut() {
                    if let Some(rest) = l.strip_prefix(' ') {
                        h.0.push(rest.to_string());
                        h.1.push(rest.to_string());
                    } else if let Some(rest) = l.strip_prefix('-') {
                        h.0.push(rest.to_string());
                    } else if let Some(rest) = l.strip_prefix('+') {
                        h.1.push(rest.to_string());
                    } else if l.is_empty() {
                        h.0.push(String::new());
                        h.1.push(String::new());
                    }
                } else if let Some(rest) = l.strip_prefix('+') {
                    op.add_lines.push(rest.to_string());
                }
                i += 1;
            }
            if let Some((a, b)) = hunk.take()
                && (!a.is_empty() || !b.is_empty())
            {
                op.hunks.push((a, b));
            }
            ops.push(op);
            continue;
        }
        i += 1;
    }
    if ops.is_empty() {
        return Err("No file changes found in the patch.".into());
    }
    Ok(ops)
}

fn apply_update(text: &str, hunks: &[(Vec<String>, Vec<String>)], path: &str) -> Result<String, String> {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut cursor = 0usize;
    for (old, new) in hunks {
        if old.is_empty() {
            lines.splice(cursor..cursor, new.iter().cloned());
            cursor += new.len();
            continue;
        }
        let found = (cursor..=lines.len().saturating_sub(old.len())).find(|&start| {
            old.iter().enumerate().all(|(i, line)| lines.get(start + i).map(|l| l == line).unwrap_or(false))
        });
        let Some(start) = found else {
            return Err(format!("A hunk did not match {path}; re-read the file and try again."));
        };
        lines.splice(start..start + old.len(), new.iter().cloned());
        cursor = start + new.len();
    }
    let mut out = lines.join("\n");
    if trailing_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

fn exec_patch(inner: &Inner, args: &Value) -> ExecResult {
    let Some(patch) = patch_arg(args) else { return ExecResult::fail("patch needs `patchText`") };
    let ops = match parse_patch(patch) {
        Ok(o) => o,
        Err(e) => return ExecResult::fail(e),
    };
    let mut edited: Vec<String> = Vec::new();
    for op in ops {
        match op.kind {
            PatchKind::Add => {
                let abs = match resolve_exec_path(inner, &op.path, Access::Write) {
                    Ok(p) => p,
                    Err(e) => return ExecResult::fail(e),
                };
                if let Some(parent) = abs.parent()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    return ExecResult::fail(format!("Could not create the folder for {}: {e}", op.path));
                }
                let mut content = op.add_lines.join("\n");
                if !content.is_empty() {
                    content.push('\n');
                }
                if let Err(e) = std::fs::write(&abs, content.as_bytes()) {
                    return ExecResult::fail(format!("Could not create {}: {e}", op.path));
                }
                edited.push(op.path);
            }
            PatchKind::Delete => {
                let abs = match resolve_exec_path(inner, &op.path, Access::Write) {
                    Ok(p) => p,
                    Err(e) => return ExecResult::fail(e),
                };
                if let Err(e) = std::fs::remove_file(&abs) {
                    return ExecResult::fail(format!("Could not delete {}: {e}", op.path));
                }
                edited.push(op.path);
            }
            PatchKind::Update => {
                let abs = match resolve_exec_path(inner, &op.path, Access::Write) {
                    Ok(p) => p,
                    Err(e) => return ExecResult::fail(e),
                };
                let bytes = match std::fs::read(&abs) {
                    Ok(b) => b,
                    Err(e) => return ExecResult::fail(format!("Could not read {}: {e}", op.path)),
                };
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let updated = match apply_update(&text, &op.hunks, &op.path) {
                    Ok(u) => u,
                    Err(e) => return ExecResult::fail(e),
                };
                let target_path = op.move_to.clone().unwrap_or_else(|| op.path.clone());
                let target = match resolve_exec_path(inner, &target_path, Access::Write) {
                    Ok(p) => p,
                    Err(e) => return ExecResult::fail(e),
                };
                if let Some(parent) = target.parent()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    return ExecResult::fail(format!("Could not create the folder for {target_path}: {e}"));
                }
                if let Err(e) = std::fs::write(&target, updated.as_bytes()) {
                    return ExecResult::fail(format!("Could not write {target_path}: {e}"));
                }
                if target_path != op.path {
                    let _ = std::fs::remove_file(&abs);
                    edited.push(target_path);
                } else {
                    edited.push(op.path);
                }
            }
        }
    }
    let shown: Vec<String> = edited.iter().take(6).cloned().collect();
    let more = edited.len().saturating_sub(shown.len());
    let list = if more > 0 { format!("{} and {more} more", shown.join(", ")) } else { shown.join(", ") };
    ExecResult::ok(format!("Applied the patch to {}.", list))
        .with_detail(format!("Edited {list}"))
        .with_edited(edited)
}

// ───────────── glob / grep ─────────────

const WALK_MAX_ENTRIES: usize = 30_000;
const WALK_MAX_DEPTH: usize = 12;

fn skip_dir(name: &str) -> bool {
    name == ".git" || name == ".chalk-worktrees" || crate::index::is_noise_dir(name)
}

fn walk_files(base: &Path, out: &mut Vec<PathBuf>, seen: &mut usize) {
    let mut stack: Vec<(PathBuf, usize)> = vec![(base.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            *seen += 1;
            if *seen > WALK_MAX_ENTRIES {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < WALK_MAX_DEPTH && !skip_dir(&name) {
                    stack.push((entry.path(), depth + 1));
                }
            } else if ft.is_file() {
                out.push(entry.path());
            }
        }
    }
}

fn exec_glob(inner: &Inner, args: &Value) -> ExecResult {
    let Some(pattern) = args.get("pattern").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
        return ExecResult::fail("glob needs a `pattern`");
    };
    let base_requested = path_arg(args).unwrap_or(".");
    let base = match resolve_exec_path(inner, base_requested, Access::Read) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    let base = if base.is_file() {
        base
    } else if base.is_dir() {
        base
    } else {
        return ExecResult::fail(format!("{base_requested} does not exist."));
    };
    let mut files = Vec::new();
    let mut seen = 0usize;
    if base.is_file() {
        files.push(base.clone());
    } else {
        walk_files(&base, &mut files, &mut seen);
    }
    let mut matched: Vec<String> = Vec::new();
    for file in files {
        let rel = rel_display(inner, &file);
        let rel_base = file.strip_prefix(&base).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| rel.clone());
        if path_glob_match(pattern, &rel) || path_glob_match(pattern, &rel_base) {
            matched.push(if rel.is_empty() { file.to_string_lossy().into_owned() } else { rel });
            if matched.len() >= 500 {
                break;
            }
        }
    }
    matched.sort();
    matched.dedup();
    if matched.is_empty() {
        return ExecResult::ok(format!("No files matched `{pattern}`.")).with_detail("No files found");
    }
    let n = matched.len();
    let mut text = matched.join("\n");
    if n >= 500 {
        text.push_str("\n… (first 500 matches)");
    }
    ExecResult::ok(text).with_detail(format!("Found {n} file(s)"))
}

fn exec_grep(inner: &Inner, args: &Value) -> ExecResult {
    let Some(pattern) = args.get("pattern").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return ExecResult::fail("grep needs a `pattern`");
    };
    let case_sensitive = bool_arg(args, &["caseSensitive", "case_sensitive"]);
    let regex = match RegexBuilder::new(pattern).case_insensitive(!case_sensitive).size_limit(2 * 1024 * 1024).build() {
        Ok(r) => r,
        Err(e) => return ExecResult::fail(format!("Invalid regular expression: {e}")),
    };
    let include = str_arg(args, &["include", "glob", "filePattern"]).map(str::to_string);
    let base_requested = path_arg(args).unwrap_or(".");
    let base = match resolve_exec_path(inner, base_requested, Access::Read) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    let mut files: Vec<PathBuf> = Vec::new();
    if base.is_file() {
        files.push(base);
    } else if base.is_dir() {
        let mut seen = 0usize;
        walk_files(&base, &mut files, &mut seen);
        files.sort();
    } else {
        return ExecResult::fail(format!("{base_requested} does not exist."));
    }
    let mut out = String::new();
    let mut matches = 0usize;
    let mut truncated = false;
    'files: for file in files {
        let rel = rel_display(inner, &file);
        if let Some(inc) = &include
            && !path_glob_match(inc, &rel)
        {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        if meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file) else { continue };
        if bytes.iter().take(4096).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (lineno, line) in text.lines().enumerate() {
            if regex.is_match(line) {
                matches += 1;
                out.push_str(&format!("{rel}:{}: {}\n", lineno + 1, truncate_chars(line.trim(), 500)));
                if matches >= 200 || out.len() >= 20_000 {
                    truncated = true;
                    break 'files;
                }
            }
        }
    }
    if matches == 0 {
        return ExecResult::ok(format!("No matches for `{pattern}`.")).with_detail("No matches");
    }
    if truncated {
        out.push_str("\n… (more matches omitted)");
    }
    ExecResult::ok(out).with_detail(format!("{matches} match(es)"))
}

// ───────────── shell ─────────────

fn shell_env(inner: &Inner) -> Vec<(String, String)> {
    let home = &inner.engine_home;
    let p = |sub: &str| home.join(sub).to_string_lossy().to_string();
    let mut env: Vec<(String, String)> = vec![
        ("HOME".into(), p("home")),
        ("USERPROFILE".into(), p("home")),
        ("XDG_CONFIG_HOME".into(), p("config")),
        ("XDG_DATA_HOME".into(), p("data")),
        ("XDG_STATE_HOME".into(), p("state")),
        ("XDG_CACHE_HOME".into(), p("cache")),
        ("TMPDIR".into(), p("tmp")),
        ("TMP".into(), p("tmp")),
        ("TEMP".into(), p("tmp")),
        ("TERM".into(), "dumb".into()),
        ("NO_COLOR".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ];
    let passthrough = [
        "PATH", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "USER", "LOGNAME", "SHELL", "CARGO_HOME", "RUSTUP_HOME", "CARGO_BUILD_JOBS",
        "SystemRoot", "COMSPEC", "PATHEXT",
    ];
    for key in passthrough {
        if let Some(v) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            env.push((key.to_string(), v.to_string_lossy().to_string()));
        }
    }
    if let Some(real) = crate::util::home_dir() {
        for (var, dir) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            if !env.iter().any(|(k, _)| k == var) && real.join(dir).is_dir() {
                env.push((var.to_string(), real.join(dir).to_string_lossy().to_string()));
            }
        }
    }
    if !env.iter().any(|(k, _)| k == "CARGO_BUILD_JOBS") {
        env.push(("CARGO_BUILD_JOBS".into(), crate::runner::verify::check_jobs().to_string()));
    }
    for (k, v) in &inner.opts.extra_env {
        env.retain(|(ek, _)| ek != k);
        env.push((k.clone(), v.clone()));
    }
    env
}

async fn read_capped<R: AsyncReadExt + Unpin>(mut r: R, max: usize) -> (Vec<u8>, usize) {
    let mut buf: Vec<u8> = Vec::new();
    let mut total = 0usize;
    let mut chunk = [0u8; 8_192];
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += n;
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > max * 2 {
                    let cut = buf.len() - max;
                    buf.drain(..cut);
                }
            }
        }
    }
    if buf.len() > max {
        let cut = buf.len() - max;
        buf.drain(..cut);
    }
    (buf, total)
}

async fn exec_shell(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let Some(command) = args.get("command").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
        return ExecResult::fail("shell needs a `command`");
    };
    let shell = if Path::new("/bin/bash").is_file() { "/bin/bash" } else { "/bin/sh" };
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(["-c", command])
        .current_dir(&inner.project_root)
        .env_clear()
        .envs(shell_env(inner))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ExecResult::fail(format!("Could not start the command: {e}")),
    };
    let pid = child.id().unwrap_or(0);
    let pgid = pid as i32;
    inner.register_shell_group(pgid);
    let mut guard = GroupGuard::new(pgid);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(async move {
        match stdout {
            Some(s) => read_capped(s, 64 * 1024).await,
            None => (Vec::new(), 0),
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr {
            Some(s) => read_capped(s, 64 * 1024).await,
            None => (Vec::new(), 0),
        }
    });
    let timeout_secs = args.get("timeout").and_then(Value::as_u64).unwrap_or(0);
    let deadline = (timeout_secs > 0).then(|| tokio::time::Instant::now() + Duration::from_secs(timeout_secs.min(3_600)));
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let status = loop {
        tokio::select! {
            res = child.wait() => break res,
            _ = tick.tick() => { inner.touch(); }
            _ = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                util_killpg(pgid);
                let _ = child.wait().await;
                out_task.abort();
                err_task.abort();
                return ExecResult::fail(format!("The command timed out after {timeout_secs} seconds and was stopped."));
            }
        }
    };
    let (out, out_total) = match tokio::time::timeout(Duration::from_secs(5), out_task).await {
        Ok(Ok(v)) => v,
        _ => (Vec::new(), 0),
    };
    let (err, err_total) = match tokio::time::timeout(Duration::from_secs(5), err_task).await {
        Ok(Ok(v)) => v,
        _ => (Vec::new(), 0),
    };
    guard.disarm();
    let code = match status {
        Ok(s) => s.code().unwrap_or(-1),
        Err(e) => return ExecResult::fail(format!("The command could not be waited on: {e}")),
    };
    let mut combined = String::from_utf8_lossy(&out).into_owned();
    let err_text = String::from_utf8_lossy(&err);
    if !err_text.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&err_text);
    }
    if out_total + err_total > combined.len() {
        let note = format!("\n… (output truncated; showing the last {} bytes)", combined.len());
        combined.push_str(&note);
    }
    let combined = combined.trim_end().to_string();
    let ok = code == 0;
    let detail = if !combined.trim().is_empty() {
        truncate_chars(first_line(&combined), 300)
    } else {
        format!("exit code {code}")
    };
    let content = if combined.trim().is_empty() {
        format!("(no output)\n[exit code {code}]")
    } else {
        format!("{combined}\n[exit code {code}]")
    };
    ExecResult { ok, content, detail: Some(detail), edited: Vec::new() }
}

fn util_killpg(pgid: i32) {
    super::util::killpg(pgid, super::util::SIGKILL);
}

// ───────────── webfetch / websearch ─────────────

fn validate_public_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "That isn't a valid web address.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https links can be opened.".into());
    }
    let host = url.host_str().ok_or("That link has no host.")?.to_lowercase();
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".internal") {
        return Err("Chalk can only open public websites.".into());
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let private = match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_broadcast(),
            std::net::IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        };
        if ip.is_loopback() || private || ip.is_unspecified() || ip.is_multicast() {
            return Err("Chalk can only open public websites.".into());
        }
    }
    Ok(url)
}

async fn read_response(resp: reqwest::Response, max: usize) -> Result<String, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut resp = resp;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        let take = (max.saturating_sub(out.len())).min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= max {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).to_string())
}

async fn exec_webfetch(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let Some(raw_url) = args.get("url").and_then(Value::as_str) else { return ExecResult::fail("webfetch needs a `url`") };
    let url = match validate_public_url(raw_url) {
        Ok(u) => u,
        Err(e) => return ExecResult::fail(e),
    };
    let resp = match inner
        .client
        .get(url)
        .timeout(Duration::from_secs(20))
        .header("user-agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .header("accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.5")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return ExecResult::fail(format!("Could not fetch {}: {}", raw_url, e.without_url())),
    };
    if !resp.status().is_success() {
        return ExecResult::fail(format!("Fetching {} returned HTTP {}.", raw_url, resp.status()));
    }
    let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let body = match read_response(resp, 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return ExecResult::fail(format!("Could not read {}: {e}", raw_url)),
    };
    let text = if content_type.contains("html") || body.trim_start().starts_with('<') {
        html_to_text(&body)
    } else {
        body
    };
    let text = truncate_chars(text.trim(), 20_000);
    if text.is_empty() {
        return ExecResult::ok(format!("The page {} had no readable text.", raw_url));
    }
    ExecResult::ok(text).with_detail(format!("Fetched {}", truncate_chars(raw_url, 300)))
}

fn html_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let needle = format!("{name}=");
    let start = lower.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(decode_entities(&inner[..end]))
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        Some(decode_entities(&rest[..end]))
    }
}

fn clean_result_url(href: &str) -> String {
    let href = href.trim();
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if let Some(rest) = href.strip_prefix("//duckduckgo.com/l/?").or_else(|| href.strip_prefix("https://duckduckgo.com/l/?")) {
        for pair in rest.split('&') {
            if let Some(v) = pair.strip_prefix("uddg=") {
                return percent_decode(v);
            }
        }
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    if href.starts_with('/') {
        return format!("https://duckduckgo.com{href}");
    }
    href.to_string()
}

fn parse_duck(html: &str) -> Vec<(String, String, String)> {
    let lower = html.to_lowercase();
    let mut hits: Vec<(String, String, String)> = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<a ") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find("</a>") else { break };
        let end = start + end_rel + 4;
        let tag_end = lower[start..].find('>').map(|i| start + i).unwrap_or(start);
        let tag = &html[start..tag_end.saturating_add(1)];
        let class = html_attr(tag, "class").unwrap_or_default().to_lowercase();
        if class.contains("result__a") || class.contains("result-link") {
            if let Some(href) = html_attr(tag, "href") {
                let url = clean_result_url(&href);
                let title = clean_html_text(&html[tag_end.saturating_add(1)..end.saturating_sub(4)]);
                let is_ad = reqwest::Url::parse(&url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .is_some_and(|h| h == "duckduckgo.com" || h.ends_with(".duckduckgo.com"));
                if (url.starts_with("http://") || url.starts_with("https://")) && !title.is_empty() && !is_ad {
                    let snippet = find_snippet(html, end);
                    hits.push((title, url, snippet));
                }
            }
        }
        pos = end;
        if hits.len() >= 20 {
            break;
        }
    }
    hits
}

fn find_snippet(html: &str, from: usize) -> String {
    let window_end = (from + 1500).min(html.len());
    let segment = &html[from.min(html.len())..window_end];
    let lower = segment.to_lowercase();
    let Some(i) = lower.find("result__snippet").or_else(|| lower.find("result-snippet")) else { return String::new() };
    let rest = &segment[i..];
    let Some(tag_end) = rest.find('>') else { return String::new() };
    let after = &rest[tag_end + 1..];
    let end = after.find("</a>").or_else(|| after.find("</div>")).or_else(|| after.find("</td>")).unwrap_or(after.len());
    truncate_chars(&clean_html_text(&after[..end]), 300)
}

async fn exec_websearch(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let Some(query) = args.get("query").and_then(Value::as_str).map(str::trim).filter(|q| !q.is_empty()) else {
        return ExecResult::fail("websearch needs a `query`");
    };
    let resp = match inner
        .client
        .get("https://html.duckduckgo.com/html/")
        .query(&[("q", query)])
        .timeout(Duration::from_secs(20))
        .header("user-agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .header("accept", "text/html,application/xhtml+xml")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return ExecResult::fail(format!("The web search failed: {}", e.without_url())),
    };
    if !resp.status().is_success() {
        return ExecResult::fail(format!("The web search returned HTTP {}.", resp.status()));
    }
    let body = match read_response(resp, 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return ExecResult::fail(format!("The web search answer could not be read: {e}")),
    };
    let mut hits = parse_duck(&body);
    let mut seen = std::collections::HashSet::new();
    hits.retain(|(_, url, _)| seen.insert(url.clone()));
    hits.truncate(8);
    if hits.is_empty() {
        return ExecResult::ok(format!("No web results for `{query}`.")).with_detail("No results");
    }
    let mut out = String::new();
    for (i, (title, url, snippet)) in hits.iter().enumerate() {
        out.push_str(&format!("{}. {}\n   {}\n", i + 1, title, url));
        if !snippet.is_empty() {
            out.push_str(&format!("   {}\n", snippet));
        }
    }
    ExecResult::ok(out).with_detail(format!("Found {} result(s)", hits.len()))
}

// ───────────── generate_image ─────────────

async fn exec_generate_image(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let Some(prompt) = args.get("prompt").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) else {
        return ExecResult::fail("generate_image needs a `prompt`");
    };
    let requested = path_arg(args).filter(|p| !p.is_empty()).unwrap_or("generated-image.png");
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty())
        .unwrap_or(&inner.llm.model);
    let size = args.get("size").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or("1024x1024");
    let url = format!("{}/images/generations", inner.llm.base_url.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": size,
        "response_format": "b64_json",
    });
    let resp = match inner
        .client
        .post(&url)
        .bearer_auth(inner.llm.api_key.trim())
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return ExecResult::fail(format!("The image service could not be reached: {}", e.without_url())),
    };
    let status = resp.status();
    if !status.is_success() {
        let detail = read_response(resp, 8 * 1024).await.unwrap_or_default();
        let hint = if status == 404 || status == 405 {
            " The model service does not offer image generation for this task."
        } else {
            ""
        };
        let detail = detail.trim();
        let suffix = if detail.is_empty() { String::new() } else { format!(" ({})", truncate_chars(first_line(detail), 200)) };
        return ExecResult::fail(format!("Image generation returned HTTP {status}.{hint}{suffix}"));
    }
    let content_type = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let bytes: Vec<u8> = if content_type.starts_with("image/") {
        match resp.bytes().await {
            Ok(b) => b.to_vec(),
            Err(e) => return ExecResult::fail(format!("The generated image could not be read: {e}")),
        }
    } else {
        let text = match read_response(resp, 32 * 1024 * 1024).await {
            Ok(t) => t,
            Err(e) => return ExecResult::fail(format!("The image service's answer could not be read: {e}")),
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => return ExecResult::fail(format!("The image service sent an unreadable answer ({e}).")),
        };
        let item = value.pointer("/data/0").cloned().unwrap_or(Value::Null);
        if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
            match super::util::decode_base64(b64) {
                Ok(b) => b,
                Err(e) => return ExecResult::fail(format!("The image service sent bad image data: {e}")),
            }
        } else if let Some(image_url) = item.get("url").and_then(Value::as_str) {
            let parsed = match validate_public_url(image_url) {
                Ok(u) => u,
                Err(e) => return ExecResult::fail(format!("The image service returned a bad image link: {e}")),
            };
            let dl = match inner.client.get(parsed).timeout(Duration::from_secs(60)).send().await {
                Ok(r) => r,
                Err(e) => return ExecResult::fail(format!("The generated image could not be downloaded: {}", e.without_url())),
            };
            if !dl.status().is_success() {
                return ExecResult::fail(format!("Downloading the generated image returned HTTP {}.", dl.status()));
            }
            match dl.bytes().await {
                Ok(b) => b.to_vec(),
                Err(e) => return ExecResult::fail(format!("The generated image could not be downloaded: {e}")),
            }
        } else {
            return ExecResult::fail("The image service answered without an image.");
        }
    };
    if bytes.is_empty() {
        return ExecResult::fail("The image service returned an empty image.");
    }
    if bytes.len() > 24 * 1024 * 1024 {
        return ExecResult::fail(format!("The generated image is too large to save ({} bytes).", bytes.len()));
    }
    let abs = match resolve_exec_path(inner, requested, Access::Write) {
        Ok(p) => p,
        Err(e) => return ExecResult::fail(e),
    };
    if let Some(parent) = abs.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return ExecResult::fail(format!("Could not create the folder for {requested}: {e}"));
    }
    if let Err(e) = std::fs::write(&abs, &bytes) {
        return ExecResult::fail(format!("Could not save the image to {requested}: {e}"));
    }
    ExecResult::ok(format!("Generated the image and saved {} bytes to {requested}.", bytes.len()))
        .with_detail(format!("Generated {requested}"))
        .with_edited(vec![requested.to_string()])
}

// ───────────── checklist ─────────────

async fn exec_todowrite(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let list = ["todos", "items", "steps", "plan"]
        .iter()
        .find_map(|k| args.get(*k).and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let mut steps: Vec<PlanStep> = Vec::new();
    for item in list.iter().take(30) {
        let title = if let Some(s) = item.as_str() {
            s
        } else {
            ["content", "title", "text", "step", "description"]
                .iter()
                .find_map(|k| item.get(*k).and_then(Value::as_str))
                .unwrap_or("")
        };
        let title = title.trim();
        if title.is_empty() {
            continue;
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .map(|s| match s.to_ascii_lowercase().as_str() {
                "done" | "completed" | "complete" | "success" | "succeeded" => PlanStatus::Done,
                "in_progress" | "in-progress" | "active" | "running" | "doing" => PlanStatus::InProgress,
                "cancelled" | "canceled" | "skipped" | "abandoned" => PlanStatus::Skipped,
                _ => PlanStatus::Pending,
            })
            .unwrap_or(PlanStatus::Pending);
        steps.push(PlanStep { title: title.chars().take(160).collect(), status });
    }
    if steps.is_empty() {
        return ExecResult::fail("todowrite needs at least one item in `todos`.");
    }
    *inner.plan.lock().unwrap_or_else(|e| e.into_inner()) = steps.clone();
    if !inner.emit(EngineEvent::Plan { steps: steps.clone() }).await {
        return ExecResult::fail("The task is no longer running.");
    }
    ExecResult::ok(format!("Updated the checklist ({} steps).", steps.len())).with_detail("Updated the checklist")
}

fn exec_todoread(inner: &Inner) -> ExecResult {
    let steps = inner.plan.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if steps.is_empty() {
        return ExecResult::ok("The checklist is empty.").with_detail("Read the checklist");
    }
    let items: Vec<Value> = steps
        .iter()
        .map(|s| {
            json!({
                "content": s.title,
                "status": match s.status {
                    PlanStatus::Pending => "pending",
                    PlanStatus::InProgress => "in_progress",
                    PlanStatus::Done => "done",
                    PlanStatus::Skipped => "skipped",
                }
            })
        })
        .collect();
    ExecResult::ok(serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".into())).with_detail("Read the checklist")
}

// ───────────── question ─────────────

fn question_fields(args: &Value) -> Vec<ApprovalField> {
    let list = args
        .get("questions")
        .or_else(|| args.get("fields"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (i, f) in list.iter().enumerate() {
        if f.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let key = if let Some(s) = f.get("key").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            s.to_string()
        } else {
            format!("q{i}")
        };
        let header = f.get("header").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let question = f
            .get("question")
            .or_else(|| f.get("prompt"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let label = f
            .get("label")
            .or_else(|| f.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or(header)
            .or(question)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Question {}", i + 1));
        let description = f
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or(question.filter(|q| *q != label))
            .map(str::to_string);
        let multiple = f.get("multiple").and_then(Value::as_bool).unwrap_or(false);
        let kind = if multiple { "multiselect" } else { "string" }.to_string();
        let options: Vec<ApprovalOption> = f
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        if let Some(s) = o.as_str().filter(|s| !s.is_empty()) {
                            return Some(ApprovalOption { value: s.to_string(), label: s.to_string(), description: None });
                        }
                        let label = o
                            .get("label")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| o.get("value").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))?;
                        let value = o
                            .get("value")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| label.clone());
                        let description = o.get("description").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                        Some(ApprovalOption { value, label, description })
                    })
                    .take(50)
                    .collect()
            })
            .unwrap_or_default();
        let custom = f.get("custom").and_then(Value::as_bool).unwrap_or(true);
        let required = f.get("required").and_then(Value::as_bool).unwrap_or(false);
        let default = f.get("default").cloned().filter(|v| !v.is_null());
        out.push(ApprovalField { key, label, description, kind, options, multiple, custom, required, default });
        if out.len() >= 20 {
            break;
        }
    }
    out
}

async fn exec_question(inner: &Arc<Inner>, args: &Value) -> ExecResult {
    let fields = question_fields(args);
    if fields.is_empty() {
        return ExecResult::fail("question needs at least one question in `questions`.");
    }
    let labels: Vec<(String, String)> = fields.iter().map(|f| (f.key.clone(), f.label.clone())).collect();
    let title = "Questions".to_string();
    let answer = inner.ask_question(title, fields).await;
    match answer {
        Some(answer) => {
            let mut out = String::from("The person answered:\n");
            if let Some(obj) = answer.as_object() {
                for (key, label) in &labels {
                    if let Some(v) = obj.get(key) {
                        let shown = match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        out.push_str(&format!("- {label}: {shown}\n"));
                    }
                }
                for (k, v) in obj {
                    if !labels.iter().any(|(key, _)| key == k) {
                        out.push_str(&format!("- {k}: {v}\n"));
                    }
                }
            } else {
                out.push_str(&answer.to_string());
            }
            ExecResult::ok(out).with_detail("The person answered")
        }
        None => ExecResult::ok("The person dismissed the question without answering. Continue without it.").with_detail("Question dismissed"),
    }
}

// ───────────── subagent ─────────────

fn compact_child_messages(messages: &mut Vec<Message>, context_window: usize) {
    let budget_chars = (context_window.max(4_096) * 85 / 100).saturating_mul(4);
    let estimate = |msgs: &[Message]| -> usize { msgs.iter().map(|m| m.chars() + 64).sum() };
    if estimate(messages) <= budget_chars {
        return;
    }
    let len = messages.len();
    for m in messages.iter_mut().take(len.saturating_sub(6)) {
        if let Message::Tool { content, .. } = m
            && content.chars().count() > 600
        {
            *content = format!("{}… [earlier tool output shortened]", truncate_chars(content, 500));
        }
    }
    while estimate(messages) > budget_chars && messages.len() > 6 {
        let mut remove_range = None;
        let mut i = 2usize;
        while i < messages.len().saturating_sub(5) {
            if matches!(messages[i], Message::Assistant { .. }) {
                let mut j = i + 1;
                while j < messages.len() && matches!(messages[j], Message::Tool { .. }) {
                    j += 1;
                }
                if j < messages.len() {
                    remove_range = Some((i, j));
                    break;
                }
                i = j;
            } else {
                i += 1;
            }
        }
        let Some((a, b)) = remove_range else { break };
        messages.drain(a..b);
    }
}

async fn exec_subagent(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> ExecResult {
    let Some(prompt) = args.get("prompt").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) else {
        return ExecResult::fail("subagent needs a `prompt`");
    };
    if scope.depth >= 2 {
        return ExecResult::fail("Helper agents cannot start further helpers (depth limit reached).");
    }
    let agent = str_arg(args, &["agent", "subagent_type"]).filter(|s| !s.is_empty()).unwrap_or("general");
    let description = args.get("description").and_then(Value::as_str).unwrap_or("");
    let read_only = matches!(agent, "explore" | "plan");
    let child_allow_edit = !read_only && scope.allow_edit && inner.allow_edit;
    let system = format!(
        "You are a {agent} helper agent working for a person through Chalk, inside the project at {}. Work only on the task you are given and report exact facts, files and results back to the main assistant. Use the OpenCode desktop default restrictions for this agent: general helpers have every tool except question; explore/plan helpers are read-only search helpers with read, glob, grep, shell, webfetch and websearch. Risky actions are reviewed and may ask the person.{}{}",
        inner.project_root.display(),
        if read_only { " This helper is read-only: do not change files; read and report." } else { "" },
        if description.is_empty() { String::new() } else { format!(" Task label: {description}.") }
    );
    let mut messages: Vec<Message> = vec![
        Message::System { content: system },
        Message::User { content: prompt.to_string() },
    ];
    let child_scope = ToolScope { allow_edit: child_allow_edit, depth: scope.depth + 1 };
    let child_tools = tool_definitions_for(agent);
    for step in 0..100u32 {
        compact_child_messages(&mut messages, inner.context_window);
        let completion = match super::model::complete_with_tools(inner, &messages, false, child_tools.clone()).await {
            Ok(c) => c,
            Err(e) => return ExecResult::fail(format!("The helper agent stopped: {e}")),
        };
        if completion.tool_calls.is_empty() {
            let text = completion.content.unwrap_or_default();
            let text = truncate_chars(text.trim(), 12_000);
            return ExecResult::ok(if text.is_empty() { "The helper finished without a written report.".to_string() } else { text })
                .with_detail(if description.is_empty() { "Helper agent finished".into() } else { format!("Helper: {description}") });
        }
        let mut calls: Vec<ToolCall> = Vec::new();
        for (i, mut c) in completion.tool_calls.into_iter().enumerate() {
            if c.id.trim().is_empty() || calls.iter().any(|x| x.id == c.id) {
                c.id = format!("sub_{step}_{}_{}", scope.depth, i + 1);
            }
            calls.push(c);
        }
        messages.push(Message::Assistant {
            content: completion.content.filter(|s| !s.is_empty()),
            tool_calls: calls.clone(),
            reasoning_content: completion.reasoning,
        });
        for c in &calls {
            messages.push(Message::Tool { tool_call_id: c.id.clone(), content: "Tool call did not finish.".into() });
        }
        for call in &calls {
            let outcome = Box::pin(run_tool(inner, &call.id, &call.name, &call.arguments, child_scope)).await;
            for m in messages.iter_mut().rev() {
                if let Message::Tool { tool_call_id, content } = m
                    && tool_call_id == &call.id
                {
                    *content = outcome.content.clone();
                    break;
                }
            }
        }
    }
    ExecResult::fail("The helper agent took too many steps and was stopped.")
}

// ───────────── skill / code mode ─────────────

fn exec_skill(inner: &Inner, args: &Value) -> ExecResult {
    let id = str_arg(args, &["id", "name"]).map(str::trim).filter(|s| !s.is_empty());
    let dirs = [".chalk/skills", ".agents/skills", ".claude/skills"];
    if let Some(id) = id {
        if id.contains('/') || id.contains('\\') || id == ".." || id == "." {
            return ExecResult::fail("A skill id must be a simple name, not a path.");
        }
        for dir in dirs {
            let candidate = inner.project_root.join(dir).join(id).join("SKILL.md");
            if candidate.is_file() {
                match std::fs::read_to_string(&candidate) {
                    Ok(text) => {
                        return ExecResult::ok(truncate_chars(text.trim(), 32_000))
                            .with_detail(format!("Loaded skill {id}"));
                    }
                    Err(e) => return ExecResult::fail(format!("Could not read skill {id}: {e}")),
                }
            }
        }
        return ExecResult::fail(format!(
            "No skill named `{id}` was found (looked in .chalk/skills, .agents/skills and .claude/skills)."
        ));
    }
    let mut names: Vec<String> = Vec::new();
    for dir in dirs {
        let root = inner.project_root.join(dir);
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            if e.path().join("SKILL.md").is_file() {
                let n = e.file_name().to_string_lossy().into_owned();
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
    }
    names.sort();
    if names.is_empty() {
        ExecResult::ok("No project skills are available.").with_detail("No skills")
    } else {
        ExecResult::ok(format!("Available skills:\n{}", names.iter().map(|n| format!("- {n}")).collect::<Vec<_>>().join("\n")))
            .with_detail(format!("{} skill(s)", names.len()))
    }
}

fn parse_tool_calls_from_code(code: &str) -> Vec<(String, Value)> {
    let trimmed = code.trim();
    let mut out: Vec<(String, Value)> = Vec::new();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let list = v.get("calls").and_then(Value::as_array).cloned().or_else(|| v.as_array().cloned());
            if let Some(list) = list {
                for item in list {
                    let name = item
                        .get("tool")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let args = item.get("input").or_else(|| item.get("args")).cloned().unwrap_or_else(|| json!({}));
                    if let Some(name) = name {
                        out.push((name, args));
                    }
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
    }
    // Parse `await tools.name({...})` style calls; the inner argument is a JSON object/string.
    let bytes = code.as_bytes();
    let mut i = 0usize;
    while i + 6 < bytes.len() {
        let Some(rel) = code[i..].find("tools.") else { break };
        let start = i + rel + 6;
        let mut n = start;
        while n < bytes.len() && (bytes[n].is_ascii_alphanumeric() || bytes[n] == b'_' || bytes[n] == b'-') {
            n += 1;
        }
        let name = code[start..n].to_string();
        let mut p = n;
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if !name.is_empty() && p < bytes.len() && bytes[p] == b'(' {
            let open = p;
            let mut depth = 0i32;
            let mut in_str: Option<u8> = None;
            let mut esc = false;
            let mut q = open;
            while q < bytes.len() {
                let c = bytes[q];
                if let Some(s) = in_str {
                    if esc {
                        esc = false;
                    } else if c == b'\\' {
                        esc = true;
                    } else if c == s {
                        in_str = None;
                    }
                } else if c == b'"' || c == b'\'' {
                    in_str = Some(c);
                } else if c == b'(' {
                    depth += 1;
                } else if c == b')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                q += 1;
            }
            if depth == 0 && q < bytes.len() {
                let inner = code[open + 1..q].trim();
                let inner = inner.strip_prefix("await ").unwrap_or(inner).trim();
                let args = if inner.is_empty() {
                    json!({})
                } else {
                    serde_json::from_str::<Value>(inner).unwrap_or_else(|_| json!({ "value": inner }))
                };
                out.push((name, args));
                i = q + 1;
                continue;
            }
        }
        i = n.max(start + 1);
    }
    out
}

async fn exec_code_mode(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> ExecResult {
    let Some(code) = args.get("code").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty()) else {
        return ExecResult::fail("execute needs `code`");
    };
    let calls = parse_tool_calls_from_code(code);
    if calls.is_empty() {
        return ExecResult::fail(
            "Code Mode expects a JSON call list (`{\"calls\":[{\"tool\":\"read\",\"input\":{\"path\":\"...\"}}]}`) or `await tools.read({...})` calls.",
        );
    }
    let mut ok = true;
    let mut out = String::new();
    for (i, (name, call_args)) in calls.into_iter().enumerate() {
        if name == "execute" {
            out.push_str("## execute\nCode Mode cannot call itself.\n\n");
            ok = false;
            continue;
        }
        if name == "subagent" && scope.depth >= 2 {
            out.push_str("## subagent\nDepth limit reached.\n\n");
            ok = false;
            continue;
        }
        let id = format!("exec_{}_{}_{}", scope.depth, i + 1, crate::util::random_hex(4));
        let outcome = Box::pin(run_tool(inner, &id, &name, &call_args.to_string(), scope)).await;
        if !outcome.ok {
            ok = false;
        }
        out.push_str(&format!("## {name}\n{}\n\n", outcome.content));
        if out.len() > 28_000 {
            out = truncate_chars(&out, 28_000);
            break;
        }
    }
    ExecResult { ok, content: out.trim_end().to_string(), detail: Some(format!("Ran {} tool call(s)", if ok { "all" } else { "some" })), edited: Vec::new() }
}
