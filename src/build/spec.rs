//! The data model of Chalk Build: applications, proposals and schedules.

use std::collections::BTreeMap;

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

impl AppMeta {
    /// Requested capabilities the person has neither granted nor turned off yet. While any are
    /// left the app does not run: it waits for the person to accept or deny each one.
    pub fn pending_review(&self) -> Vec<String> {
        self.requested
            .iter()
            .filter(|c| !self.permissions.contains(c) && !self.denied.contains(c))
            .cloned()
            .collect()
    }

    /// What to tell the model the app currently asks for (falls back to what was granted for apps
    /// built before review existed).
    pub fn requested_or_granted(&self) -> Vec<String> {
        if self.requested.is_empty() { self.permissions.clone() } else { self.requested.clone() }
    }

    pub fn needs_review(&self) -> bool {
        !self.pending_review().is_empty()
    }

    /// Everything the person has a say over: what it asks for, plus anything they already
    /// decided about (which covers apps that predate `requested`).
    pub fn all_capabilities(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in self.requested.iter().chain(&self.permissions).chain(&self.denied) {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
        out
    }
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
    /// Capability ids the person has **granted**. Only these work.
    pub permissions: Vec<String>,
    /// Capabilities the current build uses (read from the compiled program's imports, so the
    /// model cannot understate them). Empty on apps built before permission review existed.
    pub requested: Vec<String>,
    /// Requested capabilities the person turned off. The app keeps running; calls to them fail.
    pub denied: Vec<String>,
    /// Why the app wants each requested capability, in the model's words for the person.
    pub permission_reasons: BTreeMap<String, String>,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn app(requested: &[&str], granted: &[&str], denied: &[&str]) -> AppMeta {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        AppMeta { requested: v(requested), permissions: v(granted), denied: v(denied), ..Default::default() }
    }

    #[test]
    fn review_is_pending_until_each_request_is_granted_or_denied() {
        assert_eq!(app(&["storage", "notify"], &[], &[]).pending_review(), vec!["storage", "notify"]);
        assert_eq!(app(&["storage", "notify"], &["storage"], &[]).pending_review(), vec!["notify"]);
        assert!(!app(&["storage", "notify"], &["storage"], &["notify"]).needs_review());
        // Apps built before review existed have no `requested` list and never wait.
        assert!(!app(&[], &["storage"], &[]).needs_review());
        assert_eq!(app(&[], &["storage"], &[]).all_capabilities(), vec!["storage"]);
    }
}
