//! `subagent`: a helper with its own conversation, on the same loop as the main agent.

use super::super::message::Conversation;
use super::super::{Inner, agent, prompt};
use super::{AgentKind, Outcome, Tool, ToolScope, define, limited, str_arg};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub(super) fn definition() -> Value {
    define(
        "subagent",
        "Hand a self-contained piece of work to a helper agent and get its report. The helper starts with no knowledge of this conversation, so put everything it needs into the prompt, and say what to report back. Independent helpers can run in parallel calls.\n\n- explore: read-only search agent for broad questions about a codebase, when an answer means looking across many files and you only need the conclusion.\n- general: does complete units of work, including changing files. Don't give two helpers the same files.",
        json!({
            "agent": { "type": "string", "enum": ["explore", "general"], "description": "The kind of helper" },
            "description": { "type": "string", "description": "A 3-5 word label, shown to the user" },
            "prompt": { "type": "string", "description": "The complete task for the helper" }
        }),
        &["agent", "description", "prompt"],
    )
}

pub(super) async fn run(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> Tool {
    let task = str_arg(args, &["prompt"]).map(str::trim).filter(|p| !p.is_empty()).ok_or("subagent needs a `prompt`.")?;
    let explore = matches!(str_arg(args, &["agent", "subagent_type"]), Some("explore" | "plan"));
    let kind = if explore { AgentKind::Explore } else { AgentKind::General };
    let mut conv = Conversation::new(prompt::helper_prompt(inner, explore));
    conv.push_request(task.to_string(), task.to_string());
    let conv = Arc::new(Mutex::new(conv));
    let scope = ToolScope { allow_edit: scope.allow_edit && !explore, agent: kind };
    let label = str_arg(args, &["description"]).unwrap_or("Helper");
    match agent::run(inner, &conv, scope).await {
        agent::End::Finished(report) => Ok(Outcome::ok(limited(inner, "report", report)).detail(format!("{label}: finished"))),
        agent::End::Failed(e) => Err(format!("The helper stopped before it was done: {e} Do the work yourself, or start a helper with a smaller task.")),
        agent::End::Stopped => Err("The task is stopping.".into()),
    }
}
