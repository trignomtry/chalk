//! Study-resource retrieval and tools (stub — filled in by the Resources workstream).
use serde_json::Value;

use crate::tools::{ToolContext, ToolOutcome};

pub fn definitions(_ctx: &ToolContext) -> Vec<Value> {
    Vec::new()
}

pub async fn execute(_ctx: &ToolContext, _name: &str, _args: &Value) -> Option<ToolOutcome> {
    None
}
