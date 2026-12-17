//! Running an application: load it, run it in an isolated Wasmtime process, commit what it
//! changed (only if it succeeded) and hand back its view model for Chalk Canvas.

use std::sync::Arc;
use std::time::Duration;

use chalk_sandbox::{
    launcher::run_component,
    policy::{BuildKind, RunLimits},
    protocol::{FailKind, RunStart},
};
use chrono::Local;
use serde_json::{Value, json};

use super::{
    broker::{Mode, RunBroker},
    schedule,
    spec::{AppMeta, valid_app_id},
    store::kv_bytes,
};
use crate::{
    AppState,
    learner::now,
    usage::Metric,
};

/// One event for an application's `handle`.
#[derive(Clone, Debug)]
pub struct RunEvent {
    pub action: String,
    pub payload: Value,
    pub inputs: Value,
    /// `init`, `user` or `schedule`. Set by the server, never by a client.
    pub trigger: &'static str,
}

impl RunEvent {
    pub fn init() -> RunEvent {
        RunEvent {
            action: "init".into(),
            payload: Value::Null,
            inputs: Value::Null,
            trigger: "init",
        }
    }

    fn to_json(&self) -> String {
        json!({
            "action": self.action,
            "payload": self.payload,
            "inputs": self.inputs,
            "trigger": self.trigger,
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunResult {
    pub ok: bool,
    /// The run was stopped or crashed (trap, limit, denied capability, bad output), as opposed
    /// to the application deliberately returning an error such as "enter a number".
    pub crashed: bool,
    /// The application's view model, when it returned one.
    pub model: Option<Value>,
    pub toast: Option<String>,
    pub error: Option<String>,
    pub logs: Vec<String>,
    pub fuel_used: u64,
}

impl RunResult {
    fn failed(msg: impl Into<String>) -> RunResult {
        RunResult {
            crashed: true,
            error: Some(msg.into()),
            ..Default::default()
        }
    }
}

/// The limits one run is held to, from the central limits file (the person's own plan).
pub fn run_limits(st: &AppState, user: &str) -> RunLimits {
    let b = st.usage.limits_for(user).build;
    RunLimits {
        fuel: b.fuel,
        memory_bytes: b.memory_mb.saturating_mul(1024 * 1024),
        wall_ms: b.cpu_seconds.saturating_mul(1000),
        max_output_bytes: 1024 * 1024,
        max_host_calls: b.host_calls_per_run,
    }
}

fn friendly_failure(kind: FailKind, message: &str) -> String {
    match kind {
        FailKind::Fuel => "This bit used too much computation and was stopped.".into(),
        FailKind::Time => "This bit ran for too long and was stopped.".into(),
        FailKind::Memory => "This bit tried to use too much memory and was stopped.".into(),
        FailKind::Limit => format!("This bit was stopped: {message}"),
        FailKind::Denied => format!("This bit tried something it has no permission for: {message}"),
        FailKind::Invalid => format!("This bit can't run: {message}"),
        FailKind::Trap => "This bit crashed. Nothing it was doing was saved.".into(),
    }
}

/// Runs `event` against the application's current version.
///
/// Counts one run against the person's usage, serialises with other runs of the same app, and
/// commits storage, schedules and notifications only when the run returns `ok`.
pub async fn run_app(st: &Arc<AppState>, user: &str, app_id: &str, event: RunEvent) -> RunResult {
    if !valid_app_id(app_id) {
        return RunResult::failed("That bit doesn't exist.");
    }
    let Some(exe) = st.build.exe.clone() else {
        return RunResult::failed("Bits can't run on this server: the sandbox helper is not installed.");
    };
    let Some(meta) = st.build.store.get(user, app_id) else {
        return RunResult::failed("That bit doesn't exist.");
    };
    if meta.status != "ready" || meta.logic_version == 0 {
        return RunResult::failed("That bit isn't ready yet.");
    }
    // Every way of running an app (its screen, chat, schedules) comes through here, so this one
    // check keeps an app inert until the person has decided about each permission it asked for.
    if meta.needs_review() {
        return RunResult::failed("This bit is waiting for you to accept or deny its permissions. Open it in Bits to review them.");
    }
    if let Err(hit) = st.usage.consume(user, Metric::BuildRuns, 1) {
        return RunResult::failed(hit.message());
    }
    let lock = st.build.run_lock(user, app_id);
    let _guard = lock.lock().await;
    // Re-read under the lock: an earlier run may have changed storage or schedules.
    let Some(meta) = st.build.store.get(user, app_id) else {
        return RunResult::failed("That bit doesn't exist.");
    };
    let component = match st.build.store.read_component(user, app_id, meta.logic_version) {
        Ok(c) => c,
        Err(e) => return RunResult::failed(format!("The bit's program is missing: {e}")),
    };
    let kv = st.build.store.load_kv(user, app_id);
    let (result, broker) = execute(st, &exe, user, meta.clone(), kv, &component, &event, Mode::Real).await;
    if !result.ok {
        return result;
    }
    match commit(st, user, meta, broker, &result).await {
        Ok(()) => result,
        Err(e) => RunResult::failed(format!("The bit ran, but its changes could not be saved: {e}")),
    }
}

/// The shared core: run `component` with `event` under a broker. Used for real runs and for the
/// smoke tests that gate every new build.
pub async fn execute(
    st: &Arc<AppState>,
    exe: &std::path::Path,
    user: &str,
    meta: AppMeta,
    kv: std::collections::BTreeMap<String, String>,
    component: &[u8],
    event: &RunEvent,
    mode: Mode,
) -> (RunResult, RunBroker) {
    let handle = tokio::runtime::Handle::current();
    let granted: Vec<String> = meta.permissions.clone();
    // Turned off by the person: the app may still use the interface, but every call fails softly.
    let declined: Vec<String> = meta.denied.iter().filter(|c| !granted.contains(c)).cloned().collect();
    let mut broker = RunBroker::new(st.clone(), handle, user, meta, kv, mode);
    let limits = run_limits(st, user);
    let overall = Duration::from_secs(st.usage.limits_for(user).build.run_seconds.max(5));
    let local = Local::now();
    let start = RunStart {
        component_b64: base64::encode(component),
        input: event.to_json(),
        limits,
        now_ms: local.timestamp_millis(),
        utc_offset_minutes: local.offset().local_minus_utc() / 60,
        seed: rand::random::<u64>(),
        granted,
        declined,
        kind: BuildKind::App,
    };
    let exe = exe.to_path_buf();
    let joined = tokio::task::spawn_blocking(move || {
        let outcome = run_component(&exe, &start, overall, &mut broker, false);
        (outcome, broker)
    })
    .await;
    let (outcome, broker) = match joined {
        Ok(pair) => pair,
        Err(e) => {
            // The blocking task itself failed; make an empty broker so callers have something.
            let b = RunBroker::new(
                st.clone(),
                tokio::runtime::Handle::current(),
                user,
                AppMeta::default(),
                Default::default(),
                mode,
            );
            return (RunResult::failed(format!("the run could not complete: {e}")), b);
        }
    };
    let logs = outcome.logs.clone();
    let fuel = outcome.fuel_used;
    let result = match outcome.result {
        Err(f) => RunResult {
            ok: false,
            crashed: true,
            error: Some(friendly_failure(f.kind, &f.message)),
            logs,
            fuel_used: fuel,
            ..Default::default()
        },
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v["ok"].as_bool() == Some(true) => {
                let model = v.get("model").cloned().unwrap_or(Value::Null);
                if model.to_string().len() > 512 * 1024 {
                    RunResult {
                        crashed: true,
                        error: Some("The bit returned too much data for its screen.".into()),
                        logs,
                        fuel_used: fuel,
                        ..Default::default()
                    }
                } else {
                    RunResult {
                        ok: true,
                        model: Some(model),
                        toast: v["toast"].as_str().map(|t| t.chars().take(200).collect()),
                        logs,
                        fuel_used: fuel,
                        ..Default::default()
                    }
                }
            }
            Ok(v) => RunResult {
                ok: false,
                error: Some(
                    v["error"]
                        .as_str()
                        .map(|e| e.chars().take(300).collect::<String>())
                        .unwrap_or_else(|| "The bit reported a problem.".into()),
                ),
                logs,
                fuel_used: fuel,
                ..Default::default()
            },
            Err(_) => RunResult {
                crashed: true,
                error: Some("The bit returned something Chalk couldn't read.".into()),
                logs,
                fuel_used: fuel,
                ..Default::default()
            },
        },
    };
    (result, broker)
}

/// Persists a successful real run: storage, schedules, the notification log, the cached view
/// model; then delivers queued notifications.
async fn commit(st: &Arc<AppState>, user: &str, original: AppMeta, broker: RunBroker, result: &RunResult) -> Result<(), String> {
    let store = &st.build.store;
    let id = original.id.clone();
    let mut meta = store.get(user, &id).unwrap_or(original);
    if broker.storage_changed {
        store.save_kv(user, &id, &broker.kv).map_err(|e| e.to_string())?;
        meta.storage_bytes = kv_bytes(&broker.kv);
    }
    if broker.schedules_changed {
        meta.schedules = broker.app.schedules.clone();
    }
    for file_id in &broker.files_deleted {
        store.delete_file(user, &id, file_id).map_err(|e| e.to_string())?;
    }
    if !broker.notifications.is_empty() {
        meta.notify_log = broker.app.notify_log.clone();
        for _ in &broker.notifications {
            meta.notify_log.push(now());
        }
    }
    meta.last_run_at = now();
    store.save(user, &meta).map_err(|e| e.to_string())?;
    if let Some(model) = &result.model {
        let _ = store.write_model(user, &id, model);
    }
    for (title, body) in broker.notifications {
        let message = if body.is_empty() {
            format!("{}: {title}", meta.name)
        } else {
            format!("{}: {title} — {body}", meta.name)
        };
        let st = st.clone();
        let user = user.to_string();
        tokio::spawn(async move {
            crate::heartbeat::deliver_proactive(&st, &user, &message, Vec::new()).await;
        });
    }
    Ok(())
}

/// Runs one scheduled task of an application and advances (or removes) it.
pub async fn run_scheduled(st: &Arc<AppState>, user: &str, app_id: &str, sched_id: &str, action: &str) -> Result<(), String> {
    // Move the schedule forward first so a slow or failing run is never started twice.
    let Some(mut meta) = st.build.store.get(user, app_id) else {
        return Err("the bit no longer exists".into());
    };
    let Some(i) = meta.schedules.iter().position(|s| s.id == sched_id) else {
        return Ok(());
    };
    let spec = meta.schedules[i].clone();
    if spec.one_shot {
        meta.schedules.remove(i);
    } else {
        meta.schedules[i].next_at = schedule::next_after(&spec.spec, Local::now()).unwrap_or(0);
        meta.schedules[i].last_run_at = now();
    }
    st.build.store.save(user, &meta).map_err(|e| e.to_string())?;
    let result = run_app(
        st,
        user,
        app_id,
        RunEvent {
            action: action.to_string(),
            payload: Value::Null,
            inputs: Value::Null,
            trigger: "schedule",
        },
    )
    .await;
    if !result.ok {
        let msg = result.error.unwrap_or_default();
        if let Some(mut meta) = st.build.store.get(user, app_id) {
            if let Some(s) = meta.schedules.iter_mut().find(|s| s.id == sched_id) {
                s.last_error = msg.chars().take(200).collect();
                let _ = st.build.store.save(user, &meta);
            }
        }
        return Err(msg);
    }
    Ok(())
}
