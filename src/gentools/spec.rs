//! The data model of generated tools: what a tool is, what it asks for, what it was granted.
//!
//! Three ideas matter here:
//!
//! * a **tool** (`ToolMeta`) is stable identity plus the person's decisions (grants, on/off);
//! * a **version** (`VersionMeta`) is immutable code plus what that code *asks for*;
//! * a **grant** is a decision the person made about one item (a capability, a host, a
//!   connection). Code never grants anything to itself: requests come from the compiled artifact
//!   and the design, grants come only from the permissions API.

use std::collections::BTreeSet;

use chalk_sandbox::policy::{BuildKind, Capability};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MAX_NAME: usize = 40;

/// A tool id: lower-case letters, digits and `_`, starting with a letter. It is also the model-facing
/// function name (`gen_<id>`), so it must stay boring.
pub fn valid_tool_id(id: &str) -> bool {
    let n = id.len();
    (3..=MAX_NAME).contains(&n)
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !id.ends_with('_')
        && !id.contains("__")
}

/// Turns anything a model might send ("Vortice CPU check!") into a valid id, or an empty string.
pub fn slugify(text: &str) -> String {
    let mut out = String::new();
    let mut last_us = true;
    for c in text.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let mut out = out.trim_matches('_').to_string();
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert_str(0, "t_");
    }
    out.truncate(MAX_NAME);
    out.trim_end_matches('_').to_string()
}

pub fn valid_connection_id(id: &str) -> bool {
    (2..=32).contains(&id.len())
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn valid_run_id(id: &str) -> bool {
    id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

// ---- permissions -------------------------------------------------------------------------------

/// One web host a tool may talk to. `host` is a hostname (`api.vortice.app`), optionally with a port
/// (`api.vortice.app:8443`), a `*.suffix` wildcard, or `*` for any public host. `write` allows
/// requests other than GET/HEAD.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkItem {
    pub host: String,
    pub write: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// A capability or connection with the reason a design gave for wanting it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reasoned {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// What one version asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Requested {
    /// `storage`, `ai`, `integrations` (the calendar). Network is expressed by `network`.
    pub capabilities: Vec<Reasoned>,
    pub network: Vec<NetworkItem>,
    pub connections: Vec<Reasoned>,
}

/// A set of decisions (the allowed set, or the turned-off set).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Decisions {
    pub capabilities: Vec<String>,
    pub network: Vec<NetworkItem>,
    pub connections: Vec<String>,
}

/// Does a host pattern cover a concrete host (and port)? Patterns are lower-case. `*` covers every
/// host, `*.example.com` covers subdomains (not the bare domain), anything else must match exactly.
/// A pattern without a port covers the default ports only.
pub fn host_matches(pattern: &str, host: &str, port: u16, default_port: u16) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let (pat_host, pat_port) = match pattern.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && !h.contains(':') => (h.to_string(), p.parse::<u16>().ok()),
        _ => (pattern.clone(), None),
    };
    let port_ok = match pat_port {
        Some(p) => p == port,
        None => port == default_port || port == 80 || port == 443,
    };
    if !port_ok {
        return false;
    }
    if pat_host == "*" {
        return true;
    }
    if let Some(suffix) = pat_host.strip_prefix("*.") {
        return host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}"));
    }
    pat_host == host
}

/// Is `host` something a design may ask for? Hostnames and IP literals only: no schemes, paths or
/// credentials. `*` and `*.domain` wildcards are allowed.
pub fn valid_host_pattern(p: &str) -> bool {
    let p = p.trim();
    if p.is_empty() || p.len() > 120 || p != p.to_ascii_lowercase() {
        return false;
    }
    if p == "*" {
        return true;
    }
    let (host, port) = match p.rsplit_once(':') {
        Some((h, port)) if !h.contains(':') => (h, Some(port)),
        _ => (p, None),
    };
    if let Some(port) = port {
        if port.parse::<u16>().ok().filter(|p| *p > 0).is_none() {
            return false;
        }
    }
    let host = host.strip_prefix("*.").unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

impl Requested {
    pub fn has_network(&self) -> bool {
        !self.network.is_empty()
    }

    /// The sandbox capabilities this request implies (network when any host is requested).
    pub fn sandbox_capabilities(&self) -> BTreeSet<Capability> {
        let mut set: BTreeSet<Capability> = self.capabilities.iter().filter_map(|c| Capability::from_id(&c.id)).collect();
        if self.has_network() {
            set.insert(Capability::Network);
        }
        set
    }
}

fn network_covered_by(item: &NetworkItem, decided: &[NetworkItem]) -> Option<bool> {
    // A decision on the same host counts for this request when it is at least as wide as the request.
    decided.iter().find(|d| d.host == item.host && (d.write || !item.write)).map(|_| true)
}

/// Where each requested item stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Review {
    pub undecided: usize,
    pub all_granted: bool,
}

pub fn review(requested: &Requested, granted: &Decisions, denied: &Decisions) -> Review {
    let mut undecided = 0usize;
    let mut all_granted = true;
    for c in &requested.capabilities {
        if granted.capabilities.contains(&c.id) {
        } else if denied.capabilities.contains(&c.id) {
            all_granted = false;
        } else {
            undecided += 1;
            all_granted = false;
        }
    }
    for n in &requested.network {
        if network_covered_by(n, &granted.network).is_some() {
        } else if denied.network.iter().any(|d| d.host == n.host) {
            all_granted = false;
        } else {
            undecided += 1;
            all_granted = false;
        }
    }
    for c in &requested.connections {
        if granted.connections.contains(&c.id) {
        } else if denied.connections.contains(&c.id) {
            all_granted = false;
        } else {
            undecided += 1;
            all_granted = false;
        }
    }
    Review { undecided, all_granted }
}

/// Capabilities that are safe to grant without asking: they reach nothing outside the tool.
pub fn auto_granted(cap_id: &str) -> bool {
    cap_id == "storage"
}

pub fn capability_label(id: &str) -> String {
    match id {
        "storage" => "Keep its own settings and history".into(),
        "ai" => "Ask Chalk's AI to read or sort text (counts toward your usage)".into(),
        "integrations" => "Read your calendar (read only)".into(),
        "network" => "Make web requests to the sites listed".into(),
        other => Capability::from_id(other).map(|c| c.describe().to_string()).unwrap_or_else(|| other.to_string()),
    }
}

/// The capability ids a person may be asked about (network is shown per host).
pub fn is_tool_capability(id: &str) -> bool {
    Capability::from_id(id).is_some_and(|c| c != Capability::Network && BuildKind::Tool.allows(c))
}

// ---- examples ------------------------------------------------------------------------------------

/// A canned HTTP answer used only while testing: tests never touch the network.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MockHttp {
    /// A request whose URL starts with this gets this answer.
    pub url: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

/// One worked example: the design's own test. `expect` is a partial match against the output.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Example {
    pub name: String,
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<Value>,
    /// The tool must refuse this input with an error.
    #[serde(skip_serializing_if = "is_false")]
    pub expect_error: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mock_http: Vec<MockHttp>,
    /// Events returned for the calendar while testing.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mock_calendar: Vec<Value>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

// ---- tool and version records ----------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Origin {
    pub created_by: String,
    pub thread: String,
    /// What the person asked for when Chalk decided it needed this tool.
    pub request: String,
    /// `missing_capability`, `complexity` or `reuse`, and Chalk's own words.
    pub justification_kind: String,
    pub justification: String,
}

/// A newly activated version is watched for a few runs; if it crashes it is rolled back.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Probation {
    pub version: u32,
    pub previous: u32,
    pub runs: u32,
    pub crashes: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolMeta {
    pub id: String,
    /// Display name.
    pub name: String,
    pub description: String,
    pub icon: String,
    pub tags: Vec<String>,
    /// `account` (every conversation) or `thread` (only `thread_id`).
    pub scope: String,
    pub thread_id: String,
    pub enabled: bool,
    pub active_version: u32,
    pub pending_version: Option<u32>,
    pub next_version: u32,
    pub granted: Decisions,
    pub denied: Decisions,
    pub origin: Origin,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_used_at: i64,
    pub run_count: u64,
    pub failure_count: u64,
    pub consecutive_crashes: u32,
    pub last_error: String,
    pub storage_bytes: u64,
    pub probation: Option<Probation>,
}

impl ToolMeta {
    pub fn visible_in(&self, thread: &str) -> bool {
        self.scope != "thread" || self.thread_id == thread
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VersionMeta {
    pub n: u32,
    pub created_at: i64,
    pub created_by: String,
    /// What this version changed (or why the tool exists, for version 1).
    pub note: String,
    pub description: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub requested: Requested,
    pub input_schema: Value,
    pub output_schema: Value,
    pub examples: Vec<Example>,
    /// Behaviour notes the code was generated from (kept so a later update can start from them).
    pub behavior: String,
    pub packages: Vec<String>,
    /// `""`, `failed` (never activated) or `rolled_back` (activated, then undone).
    pub outcome: String,
    pub error: String,
    pub sdk_version: String,
    pub abi_version: String,
}

/// One entry in a tool's execution history.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunRecord {
    pub id: String,
    pub at: i64,
    pub version: u32,
    /// `chat`, `followup`, `heartbeat`, `user` or `test`.
    pub trigger: String,
    pub thread: String,
    /// Why Chalk ran it (its own words), or what the person asked.
    pub why: String,
    pub args: String,
    pub ok: bool,
    pub crashed: bool,
    pub error: String,
    pub summary: String,
    pub millis: u64,
    pub fuel_used: u64,
    pub host_calls: Vec<HostCall>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostCall {
    /// `http`, `ai` or `calendar`.
    pub kind: String,
    pub host: String,
    pub method: String,
    pub status: u16,
    /// Why a request was refused, if it was.
    pub blocked: String,
}

// ---- connections -------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectionAuth {
    /// `bearer`, `header`, `basic` or `query`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The header or query-parameter name (`header` and `query`).
    pub name: String,
}

/// A credential the person added for a service. The secret is stored here and nowhere else.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    pub id: String,
    pub label: String,
    pub hosts: Vec<String>,
    pub auth: ConnectionAuth,
    pub secret: String,
    pub created_at: i64,
    pub last_used_at: i64,
}

impl Connection {
    /// The client-facing view: never the secret.
    pub fn view(&self, used_by: &[String]) -> Value {
        json!({
            "id": self.id, "label": self.label, "hosts": self.hosts,
            "auth": { "type": self.auth.kind, "name": self.auth.name },
            "hasSecret": !self.secret.is_empty(),
            "createdAt": self.created_at, "lastUsedAt": self.last_used_at,
            "usedBy": used_by,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_boring() {
        assert!(valid_tool_id("vortice_cpu_check"));
        assert!(!valid_tool_id("Vortice"));
        assert!(!valid_tool_id("a"));
        assert!(!valid_tool_id("1abc"));
        assert!(!valid_tool_id("a__b"));
        assert!(!valid_tool_id("abc_"));
        assert_eq!(slugify("Vortice CPU check!"), "vortice_cpu_check");
        assert_eq!(slugify("  9 lives "), "t_9_lives");
        assert!(valid_tool_id(&slugify("A very long name that keeps going and going and going on")));
    }

    #[test]
    fn host_patterns_cover_exactly_what_they_say() {
        assert!(host_matches("api.vortice.app", "API.vortice.app", 443, 443));
        assert!(!host_matches("api.vortice.app", "evil.api.vortice.app", 443, 443));
        assert!(host_matches("*.vortice.app", "api.vortice.app", 443, 443));
        assert!(!host_matches("*.vortice.app", "vortice.app", 443, 443));
        assert!(!host_matches("*.vortice.app", "notvortice.app", 443, 443));
        assert!(host_matches("*", "anything.example", 443, 443));
        // Unusual ports need to be named.
        assert!(!host_matches("api.vortice.app", "api.vortice.app", 8443, 443));
        assert!(host_matches("api.vortice.app:8443", "api.vortice.app", 8443, 443));
        assert!(!host_matches("api.vortice.app:8443", "api.vortice.app", 443, 443));
    }

    #[test]
    fn host_pattern_syntax() {
        assert!(valid_host_pattern("api.vortice.app"));
        assert!(valid_host_pattern("*.vortice.app"));
        assert!(valid_host_pattern("*"));
        assert!(valid_host_pattern("1.2.3.4:8080"));
        assert!(!valid_host_pattern("https://api.vortice.app"));
        assert!(!valid_host_pattern("api.vortice.app/path"));
        assert!(!valid_host_pattern("user@host.com"));
        assert!(!valid_host_pattern("API.vortice.app"));
        assert!(!valid_host_pattern(""));
    }

    #[test]
    fn review_tracks_undecided_denied_and_granted() {
        let req = Requested {
            capabilities: vec![Reasoned { id: "storage".into(), reason: String::new() }, Reasoned { id: "ai".into(), reason: String::new() }],
            network: vec![NetworkItem { host: "a.example".into(), write: false, reason: String::new() }],
            connections: vec![Reasoned { id: "key".into(), reason: String::new() }],
        };
        let mut granted = Decisions::default();
        let mut denied = Decisions::default();
        let r = review(&req, &granted, &denied);
        assert_eq!(r.undecided, 4);
        granted.capabilities.push("storage".into());
        granted.network.push(NetworkItem { host: "a.example".into(), write: true, reason: String::new() });
        denied.capabilities.push("ai".into());
        let r = review(&req, &granted, &denied);
        assert_eq!(r.undecided, 1, "only the connection is still undecided");
        assert!(!r.all_granted);
        granted.connections.push("key".into());
        let r = review(&req, &granted, &denied);
        assert_eq!(r.undecided, 0);
        assert!(!r.all_granted, "ai was denied");
        // A read-only grant does not cover a request to change data.
        let write_req = Requested { network: vec![NetworkItem { host: "a.example".into(), write: true, reason: String::new() }], ..Default::default() };
        let read_grant = Decisions { network: vec![NetworkItem { host: "a.example".into(), write: false, reason: String::new() }], ..Default::default() };
        assert_eq!(review(&write_req, &read_grant, &Decisions::default()).undecided, 1);
    }

    #[test]
    fn network_implies_the_network_capability() {
        let req = Requested { network: vec![NetworkItem { host: "a.example".into(), ..Default::default() }], ..Default::default() };
        assert!(req.sandbox_capabilities().contains(&Capability::Network));
        assert!(Requested::default().sandbox_capabilities().is_empty());
    }
}
