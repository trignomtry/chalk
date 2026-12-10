//! Running a generated tool: check the arguments, run the component in the sandbox under the
//! tool broker, check the result, commit storage only on success, and record the run.
//!
//! The same engine serves real runs (`run_tool`) and the example tests that gate every new
//! version (`check_example`), with a test broker that can only answer from canned data.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use chalk_sandbox::launcher::run_component;
use chalk_sandbox::policy::{BuildKind, Capability};
use chalk_sandbox::protocol::{FailKind, RunStart};
use serde_json::{Value, json};

use super::broker::{ToolBroker, ToolMode, overall_deadline};
use super::net::{NetPolicy, RequestedHosts};
use super::schema;
use super::spec::{Example, HostCall, ToolMeta, VersionMeta};
#[cfg(test)]
use super::spec::NetworkItem;
use crate::build::runtime::run_limits;
use crate::learner::now;
use crate::usage::Metric;
use crate::AppState;

#[derive(Debug)]
pub struct ToolRunOutcome {
    pub ok: bool,
    pub crashed: bool,
    pub result: Option<Value>,
    pub error: String,
    pub summary: String,
    pub version: u32,
    pub millis: u64,
    pub fuel_used: u64,
    pub host_calls: Vec<HostCall>,
    /// The tool was rolled back automatically after this run.
    pub rolled_back_to: Option<u32>,
}

/// The sandbox capabilities a run is granted (from the person's decisions) and those declined
/// softly (requested by the active version but not granted).
pub fn sandbox_grants(meta: &ToolMeta, version: &VersionMeta) -> (Vec<String>, Vec<String>) {
    let mut granted: Vec<String> = Vec::new();
    for cap in &meta.granted.capabilities {
        if let Some(c) = Capability::from_id(cap) {
            if BuildKind::Tool.allows(c) && c != Capability::Network && !granted.contains(&c.id().to_string()) {
                granted.push(c.id().to_string());
            }
        }
    }
    if !meta.granted.network.is_empty() {
        granted.push("network".into());
    }
    let mut declined: Vec<String> = Vec::new();
    for r in &version.requested.capabilities {
        if !meta.granted.capabilities.iter().any(|g| g == &r.id) && !declined.contains(&r.id) {
            declined.push(r.id.clone());
        }
    }
    if version.requested.has_network() && meta.granted.network.is_empty() {
        declined.push("network".into());
    }
    granted.retain(|g| !declined.contains(g));
    (granted, declined)
}

fn friendly_failure(kind: FailKind, message: &str) -> String {
    match kind {
        FailKind::Fuel => "The tool used too much computation and was stopped.".into(),
        FailKind::Time => "The tool ran for too long and was stopped.".into(),
        FailKind::Memory => "The tool tried to use too much memory and was stopped.".into(),
        FailKind::Limit => format!("The tool was stopped: {message}"),
        FailKind::Denied => format!("The tool tried something it has no permission for: {message}"),
        FailKind::Invalid => format!("The tool can't run: {message}"),
        FailKind::Trap => "The tool crashed. Nothing it was doing was saved.".into(),
    }
}

struct ExecResult {
    ok: bool,
    crashed: bool,
    result: Option<Value>,
    error: String,
    fuel_used: u64,
    host_calls: Vec<HostCall>,
    kv: BTreeMap<String, String>,
    storage_changed: bool,
}

/// One sandbox execution under a tool broker. `granted_caps` are the capability ids the runner
/// is told about; the broker is built by the caller.
async fn execute(
    st: &Arc<AppState>,
    user: &str,
    component: &[u8],
    payload: Value,
    trigger: &str,
    granted_caps: Vec<String>,
    declined_caps: Vec<String>,
    mut broker: ToolBroker,
) -> ExecResult {
    let Some(exe) = st.build.exe.clone() else {
        return ExecResult {
            ok: false,
            crashed: true,
            result: None,
            error: "Generated tools can't run on this server: the sandbox helper is not installed.".into(),
            fuel_used: 0,
            host_calls: Vec::new(),
            kv: broker.kv,
            storage_changed: false,
        };
    };
    let input = json!({ "action": "run", "payload": payload, "inputs": Value::Null, "trigger": trigger }).to_string();
    let start = RunStart {
        component_b64: base64::encode(component),
        input,
        limits: run_limits(st, user),
        now_ms: chrono::Local::now().timestamp_millis(),
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        seed: rand::random::<u64>(),
        granted: granted_caps,
        declined: declined_caps,
        kind: BuildKind::Tool,
    };
    let overall = overall_deadline(st, user);
    let exe2 = exe.clone();
    let joined = tokio::task::spawn_blocking(move || {
        let outcome = run_component(&exe2, &start, overall, &mut broker, false);
        (outcome, broker)
    })
    .await;
    let (outcome, broker) = match joined {
        Ok(pair) => pair,
        Err(_) => {
            return ExecResult {
                ok: false,
                crashed: true,
                result: None,
                error: "The tool run could not complete.".into(),
                fuel_used: 0,
                host_calls: Vec::new(),
                kv: BTreeMap::new(),
                storage_changed: false,
            };
        }
    };
    let fuel_used = outcome.fuel_used;
    let host_calls = broker.host_calls;
    let kv = broker.kv;
    let storage_changed = broker.storage_changed;
    match outcome.result {
        Err(f) => ExecResult {
            ok: false,
            crashed: true,
            result: None,
            error: friendly_failure(f.kind, &f.message),
            fuel_used,
            host_calls,
            kv,
            storage_changed: false,
        },
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v["ok"].as_bool() == Some(true) => ExecResult {
                ok: true,
                crashed: false,
                result: Some(v.get("model").cloned().unwrap_or(Value::Null)),
                error: String::new(),
                fuel_used,
                host_calls,
                kv,
                storage_changed,
            },
            Ok(v) => ExecResult {
                ok: false,
                crashed: false,
                result: None,
                error: v["error"].as_str().map(|e| e.chars().take(400).collect::<String>()).unwrap_or_else(|| "The tool reported a problem.".into()),
                fuel_used,
                host_calls,
                kv,
                storage_changed: false,
            },
            Err(_) => ExecResult {
                ok: false,
                crashed: true,
                result: None,
                error: "The tool returned something Chalk couldn't read.".into(),
                fuel_used,
                host_calls,
                kv,
                storage_changed: false,
            },
        },
    }
}

fn truncate(text: &str, max: usize) -> String {
    let trimmed: String = text.chars().take(max).collect();
    if text.chars().count() > max { format!("{trimmed}…") } else { trimmed }
}

fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(s.as_str(), "[hidden]");
    }
    out
}

/// Run the active version of a tool with already-authorized arguments (callers check enabled,
/// visibility and status). Returns `Err` only for infrastructure problems the model or the
/// person cannot act on (missing tool, quota, sandbox absent); a tool that ran and failed is
/// `Ok` with `ok: false`.
#[allow(clippy::too_many_arguments)]
pub async fn run_tool(
    st: &Arc<AppState>,
    user: &str,
    id: &str,
    args: Value,
    trigger: &str,
    thread: &str,
    why: &str,
) -> Result<ToolRunOutcome, String> {
    let hub = &st.tool_hub;
    let Some(meta) = hub.store.get(user, id) else {
        return Err("That tool doesn't exist.".into());
    };
    if meta.active_version == 0 {
        return Err("This tool has no active version yet. It is waiting for its permissions to be reviewed.".into());
    }
    let Some(version) = hub.store.version(user, id, meta.active_version) else {
        return Err("This tool's program is missing. Chalk may need to rebuild it.".into());
    };
    let version_n = meta.active_version;
    let started = Instant::now();
    let now_ts = now();
    let record = |ok: bool, crashed: bool, error: &str, summary: &str, millis: u64, fuel: u64, host_calls: &[HostCall]| {
        super::spec::RunRecord {
            id: crate::learner::new_id("run"),
            at: now_ts,
            version: version_n,
            trigger: trigger.to_string(),
            thread: thread.to_string(),
            why: truncate(why, 300),
            args: truncate(&args.to_string(), 2000),
            ok,
            crashed,
            error: truncate(error, 500),
            summary: truncate(summary, 500),
            millis,
            fuel_used: fuel,
            host_calls: host_calls.to_vec(),
        }
    };

    // Arguments are checked before the sandbox starts; a bad call costs no quota.
    let problems = schema::validate(&version.input_schema, &args);
    if !problems.is_empty() {
        let error = format!("Arguments do not match this tool's input: {}", problems.join(" "));
        let _ = hub.store.append_run(user, id, &record(false, false, &error, "", 0, 0, &[]));
        return Ok(ToolRunOutcome {
            ok: false,
            crashed: false,
            result: None,
            error,
            summary: String::new(),
            version: version_n,
            millis: 0,
            fuel_used: 0,
            host_calls: Vec::new(),
            rolled_back_to: None,
        });
    }
    if trigger != "test" {
        if let Err(hit) = st.usage.consume(user, Metric::ToolRuns, 1) {
            return Err(hit.message());
        }
    }

    let lock = hub.run_lock(user, id);
    let _guard = lock.lock().await;
    // Re-read under the lock: permissions or the active version may have changed.
    let Some(meta) = hub.store.get(user, id) else {
        return Err("That tool doesn't exist.".into());
    };
    if meta.active_version == 0 {
        return Err("This tool has no active version yet.".into());
    }
    let Some(version) = hub.store.version(user, id, meta.active_version) else {
        return Err("This tool's program is missing.".into());
    };
    let component = hub
        .store
        .read_component(user, id, meta.active_version)
        .map_err(|_| "This tool's program is missing. Chalk may need to rebuild it.".to_string())?;

    let granted_caps: BTreeSet<Capability> = sandbox_grants(&meta, &version)
        .0
        .iter()
        .filter_map(|id| Capability::from_id(id))
        .collect();
    let (granted_ids, declined_ids) = sandbox_grants(&meta, &version);
    let connections: Vec<super::spec::Connection> = meta
        .granted
        .connections
        .iter()
        .filter_map(|cid| hub.store.connection(user, cid))
        .collect();
    let secrets: Vec<String> = connections.iter().map(|c| c.secret.clone()).filter(|s| !s.is_empty()).collect();
    let net = NetPolicy::real(meta.granted.network.clone(), connections.clone());
    let kv = hub.store.load_kv(user, id);
    let broker = ToolBroker::new(st.clone(), user, ToolMode::Real, granted_caps, kv, net);
    let exec = execute(st, user, &component, args.clone(), trigger, granted_ids, declined_ids, broker).await;
    let millis = started.elapsed().as_millis() as u64;

    let mut outcome_error = exec.error.clone();
    let mut result_value: Option<Value> = None;
    let mut ok = exec.ok;
    if ok {
        // The result is checked before anyone sees it, and storage is committed only for a
        // result that fits the tool's own output schema.
        let value = exec.result.clone().unwrap_or(Value::Null);
        let problems = schema::validate(&version.output_schema, &value);
        if problems.is_empty() {
            result_value = Some(value);
            if exec.storage_changed {
                let _ = hub.store.save_kv(user, id, &exec.kv);
            }
        } else {
            ok = false;
            outcome_error = format!("The tool returned a result that does not match its output shape: {}", problems.join(" "));
        }
    }
    let summary = match &result_value {
        Some(v) => scrub(&truncate(&v.to_string(), 500), &secrets),
        None => String::new(),
    };
    if !outcome_error.is_empty() {
        outcome_error = scrub(&outcome_error, &secrets);
    }
    let _ = hub.store.append_run(user, id, &record(ok, exec.crashed, &outcome_error, &summary, millis, exec.fuel_used, &exec.host_calls));

    // Bookkeeping: stats, last-used connections, probation watch.
    let mut rolled_back_to: Option<u32> = None;
    let crash_run = exec.crashed;
    let ran_version = meta.active_version;
    let exec_kv_bytes: u64 = exec.kv.iter().map(|(k, v)| (k.len() + v.len()) as u64).sum();
    let _ = hub.store.update(user, id, |m| {
        m.run_count += 1;
        m.last_used_at = now_ts;
        m.updated_at = now_ts;
        if ok {
            m.consecutive_crashes = 0;
        }
        m.storage_bytes = exec_kv_bytes;
        if !ok {
            if crash_run {
                m.consecutive_crashes += 1;
            }
            if !outcome_error.is_empty() {
                m.last_error = truncate(&outcome_error, 300);
            }
            m.failure_count += 1;
        }
        if let Some(p) = &mut m.probation {
            if p.version == ran_version {
                p.runs += 1;
                if crash_run {
                    p.crashes += 1;
                }
                if p.crashes >= 2 && p.runs <= 5 && p.previous > 0 {
                    rolled_back_to = Some(p.previous);
                } else if p.runs >= 5 {
                    m.probation = None;
                }
            }
        }
    });
    if let Some(prev) = rolled_back_to {
        apply_rollback(st, user, id, ran_version, prev);
    }
    for c in &connections {
        hub.store.touch_connection(user, &c.id, now_ts);
    }

    Ok(ToolRunOutcome {
        ok,
        crashed: exec.crashed,
        result: result_value,
        error: outcome_error,
        summary,
        version: ran_version,
        millis,
        fuel_used: exec.fuel_used,
        host_calls: exec.host_calls,
        rolled_back_to,
    })
}

/// Move the active pointer back to `prev` after a bad probation run, marking the failed
/// version rolled back. Shared by the automatic rollback in `run_tool`.
pub fn apply_rollback(st: &Arc<AppState>, user: &str, id: &str, from_version: u32, to_version: u32) {
    let hub = &st.tool_hub;
    if let Some(mut v) = hub.store.version(user, id, from_version) {
        if v.outcome.is_empty() {
            v.outcome = "rolled_back".into();
        }
        let _ = hub.store.save_version(user, id, &v);
    }
    let _ = hub.store.update(user, id, |m| {
        m.active_version = to_version;
        m.probation = None;
        m.consecutive_crashes = 0;
        m.updated_at = now();
        m.last_error = format!("Version {from_version} kept crashing, so Chalk put version {to_version} back.");
    });
}

// ---- example tests (generation pipeline) -----------------------------------------------------

/// Everything wrong with running `example` against `component`, phrased for the generator.
/// `declared` is the host/connection set the test broker will answer for.
#[allow(clippy::too_many_arguments)]
pub async fn check_example(
    st: &Arc<AppState>,
    user: &str,
    component: &[u8],
    version: &VersionMeta,
    example: &Example,
    declared: &RequestedHosts,
) -> Vec<String> {
    let mut problems = Vec::new();
    let input_problems = schema::validate(&version.input_schema, &example.input);
    if !input_problems.is_empty() {
        problems.push(format!("Example `{}`: its input does not match the input schema: {}", example.name, input_problems.join(" ")));
        return problems;
    }
    let granted_caps: Vec<String> = version.requested.sandbox_capabilities().iter().map(|c| c.id().to_string()).collect();
    let granted_set: BTreeSet<Capability> = version.requested.sandbox_capabilities();
    let net = NetPolicy::test(declared, example.mock_http.clone());
    let broker = ToolBroker::new(
        st.clone(),
        user,
        ToolMode::Test { mock_calendar: example.mock_calendar.clone() },
        granted_set,
        BTreeMap::new(),
        net,
    );
    let exec = execute(st, user, component, example.input.clone(), "test", granted_caps, Vec::new(), broker).await;

    for call in &exec.host_calls {
        if call.kind == "http" && call.blocked.contains("did not declare") {
            problems.push(format!("Example `{}`: the tool contacted a host it did not declare ({})", example.name, call.blocked));
        }
    }

    if example.expect_error {
        if exec.crashed {
            problems.push(format!("Example `{}`: the tool crashed instead of reporting an error: {}", example.name, exec.error));
        }
        return problems;
    }
    if exec.crashed {
        problems.push(format!("Example `{}`: the tool crashed: {}", example.name, exec.error));
        return problems;
    }
    if !exec.ok {
        problems.push(format!("Example `{}`: the tool failed: {}", example.name, exec.error));
        return problems;
    }
    let value = exec.result.unwrap_or(Value::Null);
    for p in schema::validate(&version.output_schema, &value) {
        problems.push(format!("Example `{}`: result does not match the output schema: {p}", example.name));
    }
    if let Some(expect) = &example.expect {
        for d in schema::partial_match(expect, &value) {
            problems.push(format!("Example `{}`: {d}", example.name));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gentools::spec::{Reasoned, Requested};

    fn version() -> VersionMeta {
        VersionMeta {
            requested: Requested {
                capabilities: vec![
                    Reasoned { id: "storage".into(), reason: String::new() },
                    Reasoned { id: "ai".into(), reason: String::new() },
                ],
                network: vec![NetworkItem { host: "api.example".into(), write: false, reason: String::new() }],
                connections: vec![],
            },
            ..Default::default()
        }
    }

    #[test]
    fn sandbox_grants_follow_the_persons_decisions() {
        let mut meta = ToolMeta { id: "t".into(), ..Default::default() };
        meta.granted.capabilities = vec!["storage".into(), "notify".into()]; // notify can never be granted to a tool
        meta.granted.network = vec![NetworkItem { host: "api.example".into(), write: false, reason: String::new() }];
        let (granted, declined) = sandbox_grants(&meta, &version());
        assert!(granted.contains(&"storage".to_string()));
        assert!(granted.contains(&"network".to_string()));
        assert!(!granted.contains(&"notify".to_string()), "notify is refused for tools even if listed");
        assert!(declined.contains(&"ai".to_string()), "ai was requested but not granted");
        assert!(!declined.contains(&"network".to_string()));
    }
}
