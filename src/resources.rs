//! Study-resource retrieval and tools (stub — filled in by the Resources workstream).
use serde_json::Value;

use crate::{
    learner::LearnerData,
    tools::{ToolContext, ToolOutcome},
};

pub struct Passage {
    pub doc_id: String,
    pub title: String,
    pub part: usize,
    pub total_parts: usize,
    pub text: String,
    pub score: f32,
    pub kind: &'static str,
}

pub fn definitions(_ctx: &ToolContext) -> Vec<Value> {
    Vec::new()
}

pub async fn execute(_ctx: &ToolContext, _name: &str, _args: &Value) -> Option<ToolOutcome> {
    None
}

pub fn retrieve_passages(_data: &LearnerData, _subject_id: Option<&str>, _query: &str, _k: usize) -> Vec<Passage> {
    Vec::new()
}

pub fn library_context(_data: &LearnerData, _subject_id: Option<&str>) -> String {
    String::new()
}

pub fn format_passages(_ps: &[Passage]) -> String {
    String::new()
}

pub fn subject_tutor_digest(_data: &LearnerData, _subject_id: &str) -> String {
    String::new()
}
