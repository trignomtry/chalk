//! The data model of Chalk Build: applications, proposals and schedules.

use serde::{Deserialize, Serialize};

pub fn valid_app_id(id: &str) -> bool {
    id.len() == 20
        && id.starts_with("app_")
        && id[4..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

pub fn valid_proposal_id(id: &str) -> bool {
    id.len() == 21
        && id.starts_with("prop_")
        && id[5..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

pub fn valid_job_id(id: &str) -> bool {
    id.len() == 20
        && id.starts_with("job_")
        && id[4..].chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// A task an application asked to run later.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Schedule {
    pub id: String,
    /// The action passed to the application's `handle` when this fires.
    pub action: String,
    /// `hourly`, `daily HH:MM`, `weekly mon HH:MM` or `in N minutes` (one shot).
    pub spec: String,
    pub next_at: i64,
    pub last_run_at: i64,
    pub last_error: String,
    pub one_shot: bool,
}

/// One application, as stored in `app.json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AppMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    /// An emoji.
    pub icon: String,
    pub accent: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// The compiled logic in use (0 = none yet). Logic and interface version independently.
    pub logic_version: u32,
    /// The Canvas document in use (0 = none yet).
    pub ui_version: u32,
    /// Capability ids the person approved.
    pub permissions: Vec<String>,
    /// Approved optional packages the source links.
    pub packages: Vec<String>,
    /// `building`, `ready` or `failed`.
    pub status: String,
    pub last_error: String,
    pub schedules: Vec<Schedule>,
    pub storage_bytes: u64,
    pub sdk_version: String,
    pub abi_version: String,
    /// SHA-256 of the component in use.
    pub component_sha256: String,
    pub notify_log: Vec<i64>,
    /// The proposal this application was created from, if any.
    pub proposal_id: String,
    /// Unix time of the last successful run.
    pub last_run_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Proposal {
    pub id: String,
    /// `new` (a new application), `update` (change an existing one).
    pub kind: String,
    pub app_id: String,
    pub name: String,
    /// What the application should do (or what should change).
    pub description: String,
    /// Why an application would help (shown to the person).
    pub why: String,
    pub permissions: Vec<String>,
    /// `pending`, `building`, `built`, `failed` or `dismissed`.
    pub status: String,
    /// `assistant` (Chalk suggested it) or `user`.
    pub requested_by: String,
    pub created_at: i64,
    pub decided_at: i64,
    pub job_id: String,
    pub error: String,
}
