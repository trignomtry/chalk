//! End-to-end tests of generated tools on this machine: a scripted "model" writes tool
//! programs, and the real sandbox compiles, validates and runs them; registration, approval
//! and a real (brokered, offline-failing) run are checked too. Skipped when the sandbox helper
//! or builder is not available, like the Chalk Build end-to-end tests.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::api::{maybe_activate_pending, status_of};
use super::generate::{build_version, design_from_args};
use super::runtime::run_tool;
use super::spec::{Connection, ConnectionAuth, Decisions, NetworkItem};
use super::tools::register_create;
use crate::build::BuildHub;
use crate::build::generate::{BoxFuture, CodeModel};
use crate::learner::new_id;
use crate::usage::Limits;

/// Replies in order; the last reply repeats.
struct Scripted {
    replies: Mutex<Vec<String>>,
    seen: Mutex<Vec<Vec<Value>>>,
}

impl Scripted {
    fn new(replies: Vec<String>) -> Arc<Scripted> {
        Arc::new(Scripted { replies: Mutex::new(replies), seen: Mutex::new(Vec::new()) })
    }
    fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl CodeModel for Scripted {
    fn generate<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, String>> {
        self.seen.lock().unwrap().push(messages);
        let mut r = self.replies.lock().unwrap();
        let reply = if r.len() > 1 { r.remove(0) } else { r[0].clone() };
        Box::pin(async move { Ok(reply) })
    }
}

fn ready_hub(dir: &std::path::Path) -> Option<Arc<BuildHub>> {
    let hub = BuildHub::launch(dir, "http://127.0.0.1:1");
    if hub.exe.is_none() {
        eprintln!("skipping: chalk-sandbox is not available");
        return None;
    }
    let t = Instant::now();
    while !hub.can_build() {
        let status = hub.status();
        if !status.is_empty() && !status.starts_with("Preparing") {
            eprintln!("skipping: the builder is unavailable: {status}");
            return None;
        }
        if t.elapsed() > Duration::from_secs(240) {
            eprintln!("skipping: the builder never became ready: {}", hub.status());
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Some(hub)
}

const NOTIFY_PROGRAM: &str = r#"```rust
use chalk_sdk::prelude::*;
struct Metrics;
impl Tool for Metrics {
    fn run(cx: &mut Cx, _args: &Json) -> Result<Json, String> {
        cx.notify("metrics", "checking")?;
        Ok(json!({ "cpuPercent": 0.0, "high": false, "checks": 0.0 }))
    }
}
export_tool!(Metrics);
```"#;

const METRICS_PROGRAM: &str = r#"```rust
use chalk_sdk::prelude::*;
struct Metrics;
impl Tool for Metrics {
    fn run(cx: &mut Cx, args: &Json) -> Result<Json, String> {
        let threshold = args.get("threshold").f64_or(85.0);
        let req = HttpRequest::new("GET", "https://api.example/v1/metrics").connection("svc");
        let resp = cx.http.request(&req).map_err(|e| format!("could not reach the metrics service: {e}"))?;
        let data = resp.require_ok()?.json()?;
        let cpu = data.get("cpu_percent").as_f64().ok_or("the metrics service did not report cpu_percent")?;
        let count = cx.store.get_f64("checks", 0.0) + 1.0;
        cx.store.set("checks", &count.to_string())?;
        Ok(json!({ "cpuPercent": (math::round_to(cpu, 1)), "high": cpu > threshold, "checks": count }))
    }
}
export_tool!(Metrics);
```"#;

const COUNTER_PROGRAM: &str = r#"```rust
use chalk_sdk::prelude::*;
struct Counter;
impl Tool for Counter {
    fn run(cx: &mut Cx, _args: &Json) -> Result<Json, String> {
        let count = cx.store.get_f64("count", 0.0) + 1.0;
        cx.store.set("count", &count.to_string())?;
        Ok(json!({ "count": count }))
    }
}
export_tool!(Counter);
```"#;

fn metrics_design_args() -> Value {
    json!({
        "name": "Example metrics check",
        "description": "Reads CPU percentage from the example metrics API and says whether it exceeds a threshold.",
        "behavior": "GET https://api.example/v1/metrics with the svc connection, read cpu_percent, remember how many checks ran, return cpuPercent, high (above threshold, default 85) and checks.",
        "justificationKind": "missing_capability",
        "justification": "No existing tool can read this API.",
        "inputSchema": { "type": "object", "properties": { "threshold": { "type": "number" } } },
        "outputSchema": { "type": "object", "properties": { "cpuPercent": { "type": "number" }, "high": { "type": "boolean" }, "checks": { "type": "number" } }, "required": ["cpuPercent", "high", "checks"] },
        "permissions": {
            "capabilities": [{ "id": "storage", "reason": "remember how many checks ran" }],
            "network": [{ "host": "api.example", "write": false, "reason": "read the metrics endpoint" }],
            "connections": [{ "id": "svc", "reason": "the API key" }]
        },
        "examples": [
            { "name": "busy", "input": { "threshold": 85 }, "expect": { "high": true }, "mockHttp": [{ "url": "https://api.example/v1/metrics", "json": { "cpu_percent": 91 } }] },
            { "name": "quiet", "input": {}, "expect": { "high": false }, "mockHttp": [{ "url": "https://api.example/v1/metrics", "json": { "cpu_percent": 12 } }] }
        ]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_generated_tool_is_built_tested_registered_approved_and_run() {
    let dir = std::env::temp_dir().join(format!("chalk-tools-e2e-{}", new_id("t")));
    let Some(hub) = ready_hub(&dir) else { return };
    let st = crate::build::test_state(&dir, hub, Limits::default());
    let user = "ada";

    st.tool_hub.store.save_connection(user, Connection {
        id: "svc".into(),
        label: "Example service".into(),
        hosts: vec!["api.example".into()],
        auth: ConnectionAuth { kind: "bearer".into(), name: String::new() },
        secret: "s3cret-test-value".into(),
        created_at: 1,
        last_used_at: 0,
    }).unwrap();

    // Reply 1 uses notify, which tools may never do: the build must reject it and ask for a
    // repair. Reply 2 is correct.
    let model = Scripted::new(vec![NOTIFY_PROGRAM.to_string(), METRICS_PROGRAM.to_string()]);
    let args = metrics_design_args();
    let design = design_from_args(&args, None, None, true).expect("design");
    let built = build_version(&st, user, &*model, &design, None).await.expect("tool built after repair");
    assert_eq!(model.calls(), 2, "the notify version must be rejected and repaired");

    let meta = register_create(&st, user, &design, &built, "account", "general", "check the metrics", "missing_capability", "No existing tool can read this API.").expect("registered");
    assert_eq!(status_of(&meta), "needs_approval", "network+connection must wait for the person: {meta:?}");
    assert_eq!(meta.active_version, 0);

    // The person grants exactly what was asked; the pending version goes live.
    let granted = Decisions {
        capabilities: vec!["storage".into()],
        network: vec![NetworkItem { host: "api.example".into(), write: false, reason: String::new() }],
        connections: vec!["svc".into()],
    };
    let (meta, _) = st.tool_hub.store.update(user, &meta.id, |m| {
        m.granted = granted;
    }).unwrap().unwrap();
    let meta = maybe_activate_pending(&st, user, &meta);
    assert_eq!(meta.active_version, 1);
    assert_eq!(status_of(&meta), "active");

    // Bad arguments never reach the sandbox.
    let bad = run_tool(&st, user, &meta.id, json!({ "threshold": "high" }), "chat", "general", "e2e bad args").await.expect("run");
    assert!(!bad.ok);
    assert!(bad.error.contains("Arguments do not match"), "{}", bad.error);
    assert!(bad.host_calls.is_empty());

    // A real run: api.example does not resolve, so the broker refuses before connecting and
    // the tool reports a clean error. The secret must appear nowhere.
    let run = run_tool(&st, user, &meta.id, json!({ "threshold": 85 }), "chat", "general", "e2e real run").await.expect("run");
    assert!(!run.ok, "{run:?}");
    assert!(!run.crashed, "{}", run.error);
    assert!(run.error.contains("could not reach"), "{}", run.error);
    assert_eq!(run.host_calls.len(), 1);
    assert_eq!(run.host_calls[0].kind, "http");
    assert_eq!(run.host_calls[0].host, "api.example");
    assert!(!run.host_calls[0].blocked.is_empty());

    let runs = st.tool_hub.store.runs(user, &meta.id, 10, None);
    assert_eq!(runs.len(), 2, "both attempts recorded: {runs:?}");
    let history = serde_json::to_string(&runs).unwrap();
    assert!(!history.contains("s3cret-test-value"), "the secret leaked into the run history");
    assert!(!serde_json::to_string(&meta).unwrap().contains("s3cret-test-value"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_storage_tool_runs_and_commits_between_calls() {
    let dir = std::env::temp_dir().join(format!("chalk-tools-e2e2-{}", new_id("t")));
    let Some(hub) = ready_hub(&dir) else { return };
    let st = crate::build::test_state(&dir, hub, Limits::default());
    let user = "ada";

    let args = json!({
        "name": "Counter",
        "description": "Counts how many times it has run, remembering the total in its own storage.",
        "behavior": "Add one to the stored count and return it.",
        "inputSchema": { "type": "object", "properties": {} },
        "outputSchema": { "type": "object", "properties": { "count": { "type": "number" } }, "required": ["count"] },
        "permissions": { "capabilities": [{ "id": "storage", "reason": "remember the count" }] },
        "examples": [
            { "name": "first", "input": {}, "expect": { "count": 1 } },
            { "name": "again-from-empty", "input": {}, "expect": { "count": 1 } }
        ]
    });
    let design = design_from_args(&args, None, None, true).expect("design");
    let model = Scripted::new(vec![format!("```rust\n{}\n```", COUNTER_PROGRAM.trim().trim_start_matches("```rust").trim_end_matches("```").trim())]);
    let built = build_version(&st, user, &*model, &design, None).await.expect("built");
    let meta = register_create(&st, user, &design, &built, "account", "general", "count runs", "reuse", "It will be asked again and again.").expect("registered");
    assert_eq!(status_of(&meta), "active", "storage-only tools go live at once");

    let one = run_tool(&st, user, &meta.id, json!({}), "chat", "general", "e2e count 1").await.expect("run 1");
    assert!(one.ok, "{}", one.error);
    assert_eq!(one.result.unwrap()["count"], 1);
    let two = run_tool(&st, user, &meta.id, json!({}), "chat", "general", "e2e count 2").await.expect("run 2");
    assert!(two.ok, "{}", two.error);
    assert_eq!(two.result.unwrap()["count"], 2, "storage committed after the first run");

    let _ = std::fs::remove_dir_all(&dir);
}
