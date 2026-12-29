//! `todowrite`, `question` and `skill`.

use super::super::Inner;
use super::super::util::{clip_middle, truncate_chars};
use super::{Outcome, Tool, define, str_arg};
use crate::engine::EngineEvent;
use chalk_protocol::{ApprovalField, ApprovalOption, PlanStatus, PlanStep};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) fn todo_definition() -> Value {
    define(
        "todowrite",
        "Create and update a to-do list for the current task. The user sees it as your working plan, so write each item in plain language.\n\nUse it when a task has 3 or more distinct steps, or when the user asks for several things. Skip it for a single simple task or a question.\n\n- Send the full list on every call; it replaces the previous one.\n- Mark items `in_progress` when you start them and `completed` as soon as they're actually done.\n- Only call it when the list changes.",
        json!({
            "todos": {
                "type": "array",
                "description": "The updated to-do list",
                "items": {
                    "type": "object",
                    "properties": {
                        "content": { "type": "string", "description": "Brief description of the step" },
                        "status": { "type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"] }
                    },
                    "required": ["content", "status"]
                }
            }
        }),
        &["todos"],
    )
}

pub(super) async fn todowrite(inner: &Arc<Inner>, args: &Value) -> Tool {
    let list = args.get("todos").and_then(Value::as_array).ok_or("todowrite needs `todos` (a list).")?;
    let mut steps: Vec<PlanStep> = Vec::new();
    for item in list.iter().take(50) {
        let title = item.as_str().or_else(|| str_arg(item, &["content", "title", "text"])).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let status = match str_arg(item, &["status"]).unwrap_or("pending").to_ascii_lowercase().as_str() {
            "completed" | "done" | "complete" => PlanStatus::Done,
            "in_progress" | "in-progress" | "active" => PlanStatus::InProgress,
            "cancelled" | "canceled" | "skipped" => PlanStatus::Skipped,
            _ => PlanStatus::Pending,
        };
        steps.push(PlanStep { title: truncate_chars(title, 160), status });
    }
    let count = |s: PlanStatus| steps.iter().filter(|x| x.status == s).count();
    let mut parts = vec![format!("{}/{} completed", count(PlanStatus::Done), steps.len())];
    for (s, word) in [(PlanStatus::InProgress, "in progress"), (PlanStatus::Pending, "pending"), (PlanStatus::Skipped, "cancelled")] {
        if count(s) > 0 {
            parts.push(format!("{} {word}", count(s)));
        }
    }
    *inner.plan.lock().unwrap_or_else(|e| e.into_inner()) = steps.clone();
    inner.plan_touched.store(true, Ordering::SeqCst);
    inner.emit(EngineEvent::Plan { steps }).await;
    Ok(Outcome::ok(format!("To-do list updated: {}.", parts.join(", "))).detail("Updated the checklist"))
}

pub(super) fn question_definition() -> Value {
    define(
        "question",
        "Ask the user a question and wait for the answer. They are often away, so use it only when you can't continue sensibly without a decision that is theirs.\n\n- The user can always type an answer of their own; don't add an \"Other\" option.\n- If you recommend an option, put it first and add \"(Recommended)\" to its label.",
        json!({
            "questions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "The complete question" },
                        "header": { "type": "string", "description": "A label of a few words" },
                        "options": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": { "label": { "type": "string" }, "description": { "type": "string" } },
                                "required": ["label"]
                            }
                        },
                        "multiple": { "type": "boolean", "description": "Allow more than one option" }
                    },
                    "required": ["question"]
                }
            }
        }),
        &["questions"],
    )
}

fn text(v: &Value, keys: &[&str]) -> Option<String> {
    str_arg(v, keys).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn fields(args: &Value) -> Vec<ApprovalField> {
    let list = args.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
    list.iter()
        .take(20)
        .enumerate()
        .filter_map(|(i, f)| {
            let question = text(f, &["question", "prompt", "description"]);
            let label = text(f, &["header", "label", "title"]).or_else(|| question.clone())?;
            let multiple = f.get("multiple").and_then(Value::as_bool).unwrap_or(false);
            let options = f
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(50)
                .filter_map(|o| {
                    let label = o.as_str().map(str::to_string).or_else(|| text(o, &["label", "value"]))?;
                    Some(ApprovalOption { value: label.clone(), label, description: text(o, &["description"]) })
                })
                .collect();
            Some(ApprovalField {
                key: format!("q{i}"),
                description: question.filter(|q| *q != label),
                label,
                kind: if multiple { "multiselect" } else { "string" }.into(),
                options,
                multiple,
                custom: true,
                required: false,
                default: None,
            })
        })
        .collect()
}

pub(super) async fn question(inner: &Arc<Inner>, args: &Value) -> Tool {
    let fields = fields(args);
    if fields.is_empty() {
        return Err("question needs at least one entry in `questions`.".into());
    }
    let asked: Vec<(String, String)> = fields.iter().map(|f| (f.key.clone(), f.description.clone().unwrap_or_else(|| f.label.clone()))).collect();
    let Some(answer) = inner.ask_question("Questions".into(), fields).await else {
        return Ok(Outcome::ok("The user dismissed the question without answering. Go on with your best judgment, and mention the choice you made at the end.").detail("Question dismissed"));
    };
    let say = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    };
    let mut out = String::from("The user answered:\n");
    match answer.as_object() {
        Some(map) => {
            for (key, value) in map {
                let label = asked.iter().find(|(k, _)| k == key).map(|(_, l)| l.as_str()).unwrap_or(key);
                out.push_str(&format!("- {label}: {}\n", say(value)));
            }
        }
        None => out.push_str(&say(&answer)),
    }
    Ok(Outcome::ok(out).detail("You answered"))
}

struct Skill {
    name: String,
    description: String,
    path: PathBuf,
}

fn skills(inner: &Inner) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for dir in [".chalk/skills", ".agents/skills", ".claude/skills", ".opencode/skills"] {
        let Ok(rd) = std::fs::read_dir(inner.project_root.join(dir)) else { continue };
        for e in rd.flatten() {
            let path = e.path().join("SKILL.md");
            let name = e.file_name().to_string_lossy().into_owned();
            if out.iter().any(|s| s.name == name) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            // `description:` in the front matter, else the first line of text.
            let description = text
                .lines()
                .take(20)
                .find_map(|l| l.strip_prefix("description:"))
                .or_else(|| text.lines().find(|l| !l.trim().is_empty() && !l.starts_with(['#', '-'])))
                .unwrap_or("")
                .trim()
                .trim_matches(['"', '\'']);
            out.push(Skill { name, description: truncate_chars(description, 300), path });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Offered only when the project has skills.
pub(super) fn skill_definition(inner: &Inner) -> Option<Value> {
    let skills = skills(inner);
    if skills.is_empty() {
        return None;
    }
    let list = skills.iter().take(50).map(|s| format!("- {}: {}", s.name, s.description)).collect::<Vec<_>>().join("\n");
    Some(define(
        "skill",
        &format!("Load the project's instructions for a kind of work. When a skill below fits the task, load it before you start.\n\n{list}"),
        json!({ "id": { "type": "string", "description": "The name of the skill" } }),
        &["id"],
    ))
}

pub(super) fn skill(inner: &Inner, args: &Value) -> Tool {
    let id = str_arg(args, &["id", "name"]).map(str::trim).unwrap_or("");
    let all = skills(inner);
    let Some(skill) = all.iter().find(|s| s.name == id) else {
        let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
        return Err(format!("There is no skill called {id:?}. Available: {}.", names.join(", ")));
    };
    let text = std::fs::read_to_string(&skill.path).map_err(|e| format!("Could not read the skill {id}: {e}"))?;
    let dir = skill.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    Ok(Outcome::ok(format!("Skill {id} (files it mentions are relative to {dir}):\n\n{}", clip_middle(text.trim(), 40_000))).detail(format!("Loaded the skill {id}")))
}
