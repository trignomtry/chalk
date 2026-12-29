//! **Build Pro, the cloud side**: everything Chalk Cloud does for the Chalk Desktop Agent.
//!
//! The agent runs on the person's own computer and only ever calls *out* to this server; the
//! server never executes anything and never touches the person's files. It owns the account side:
//! who may use Build Pro (Chalk Pro, checked on **every** call), device pairing and tokens, the
//! project metadata mirror, the task queue and history, usage metering, the model proxy that keeps
//! provider keys here, and push notifications. The wire protocol is `crates/chalk-protocol`; the
//! contract with the clients is `docs/BUILD_PRO.md`.
//!
//! | file | what |
//! |---|---|
//! | `store.rs` | the state and how it is persisted (atomic, `0600`, hashes only) |
//! | `devices.rs` | pairing codes, device tokens, presence, the per-device command queue |
//! | `sanitize.rs` | second line of defence on everything an agent sends (paths, diffs, sizes) |
//! | `tasks.rs` | the task state machine, orchestration, locks and the watchdog |
//! | `agent_api.rs` | `/api/agent/{claim,hello,commands,events}` |
//! | `client_api.rs` | `/api/buildpro/*` for the web, iPhone and Mac clients |
//! | `proxy.rs` | `/api/agent/llm/v1/*`, the metered model proxy |
//! | `tools.rs` | the chat tools (`buildpro_*`), offered to Chalk Pro people only |
//! | `memory.rs` | the small seam to Chalk's memory (prose only, never source code) |

pub mod agent_api;
pub mod client_api;
pub mod devices;
pub mod memory;
pub mod proxy;
pub mod sanitize;
pub mod store;
pub mod tasks;
pub mod tools;

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    AppState,
    entitlements::{EntitlementStore, Feature, ProStatus},
    usage::UsageStore,
};
use store::{Core, Effects};

/// The model alias an agent asks the proxy for. The real model is the server's choice
/// (`routing.json`).
pub const ALIAS: &str = "chalk-build-pro";
/// How often the watchdog looks at live tasks.
pub const TICK: Duration = Duration::from_secs(10);

/// What the hub needs to know about other parts of Chalk when it changes state.
pub struct Deps<'a> {
    pub usage: &'a UsageStore,
    pub ent: &'a EntitlementStore,
}

impl<'a> Deps<'a> {
    pub fn of(st: &'a AppState) -> Deps<'a> {
        Deps { usage: &st.usage, ent: &st.entitlements }
    }

    /// Does `user` have Build Pro right now? (The one place the answer is computed for tasks.)
    pub fn pro_active(&self, user: &str) -> bool {
        self.ent.tier_of(user).allows(Feature::BuildPro)
    }
}

/// Where a person stands for Build Pro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProState {
    Active,
    Suspended,
    NotPro,
}

pub fn pro_state(ent: &EntitlementStore, user: &str) -> ProState {
    let s = ent.standing(user);
    if s.tier.allows(Feature::BuildPro) {
        ProState::Active
    } else if s.status == Some(ProStatus::Suspended) {
        ProState::Suspended
    } else {
        ProState::NotPro
    }
}

/// The JSON error every route here answers with: `{error, code}` plus extras.
pub fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": message, "code": code }))).into_response()
}

pub fn err_with(status: StatusCode, code: &str, message: &str, extra: Value) -> Response {
    let mut body = json!({ "error": message, "code": code });
    if let (Some(o), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    (status, Json(body)).into_response()
}

/// The `403` an agent gets once its owner is no longer on Chalk Pro. The message is meant to be
/// shown to the person at the computer.
pub fn pro_denied_for_agent(state: ProState) -> Response {
    let (code, message) = match state {
        ProState::Suspended => (
            "pro_suspended",
            "Your Chalk Pro access is suspended, so Build Pro is paused. The desktop agent will stop any running task; ask the Chalk owner to reinstate it.",
        ),
        _ => (
            "pro_required",
            "Build Pro is part of Chalk Pro, which is invite-only, and this account doesn't have it right now. The desktop agent will stop any running task.",
        ),
    };
    err_with(StatusCode::FORBIDDEN, code, message, json!({ "feature": Feature::BuildPro.id(), "inviteOnly": true }))
}

/// The hub's clock: the real time plus an offset. Tests can also stop it (`freeze`) and move it by
/// hand (`advance`), so that time-dependent rules are exercised exactly, with no sleeping.
#[derive(Default)]
pub struct Clock {
    skew: AtomicI64,
    /// Test only: a stopped clock reads this (plus `skew`) instead of the real time. 0 = running.
    #[cfg(test)]
    frozen: AtomicI64,
}

impl Clock {
    pub fn now(&self) -> i64 {
        #[cfg(test)]
        {
            let frozen = self.frozen.load(Ordering::Relaxed);
            if frozen != 0 {
                return frozen + self.skew.load(Ordering::Relaxed);
            }
        }
        crate::store::now() + self.skew.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn advance(&self, secs: i64) {
        self.skew.fetch_add(secs, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn freeze(&self) {
        self.frozen.store(crate::store::now(), Ordering::Relaxed);
    }
}

/// Lets only a few model calls of one task run at once.
pub struct InflightGuard {
    hub: Arc<BuildProHub>,
    task: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let mut map = self.hub.inflight.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = map.get_mut(&self.task) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                map.remove(&self.task);
            }
        }
    }
}

pub struct BuildProHub {
    core: Mutex<Core>,
    pub clock: Clock,
    public_url: RwLock<String>,
    notifies: Mutex<HashMap<String, Arc<Notify>>>,
    inflight: Mutex<HashMap<String, usize>>,
}

impl BuildProHub {
    /// Opens the hub's state under `dir` (loading what a previous run left there).
    pub fn open(dir: impl Into<PathBuf>, public_url: &str) -> io::Result<Arc<BuildProHub>> {
        let core = Core::open(Some(dir.into()))?;
        Ok(Arc::new(BuildProHub {
            core: Mutex::new(core),
            clock: Clock::default(),
            public_url: RwLock::new(public_url.trim().trim_end_matches('/').to_string()),
            notifies: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
        }))
    }

    /// `$CHALK_BUILDPRO_DIR`, else `<data dir>/buildpro`. An unusable directory is fatal: the
    /// server would otherwise forget every paired computer.
    pub fn open_from_env(data_dir: &Path, public_url: &str) -> Arc<BuildProHub> {
        let dir = std::env::var("CHALK_BUILDPRO_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("buildpro"));
        BuildProHub::open(&dir, public_url).unwrap_or_else(|e| {
            eprintln!("Could not open the Build Pro data directory {}: {e}", dir.display());
            std::process::exit(1);
        })
    }

    #[cfg(test)]
    pub(crate) fn for_tests(dir: &Path) -> Arc<BuildProHub> {
        BuildProHub::open(dir.join("buildpro"), "http://127.0.0.1:32786").expect("a test directory")
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// The address agents reach this server at (`PUBLIC_URL`).
    pub fn public_url(&self) -> String {
        self.public_url.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg(test)]
    pub(crate) fn set_public_url(&self, url: &str) {
        *self.public_url.write().unwrap_or_else(|e| e.into_inner()) = url.trim_end_matches('/').to_string();
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads the state. Keep the closure short: it holds the hub's lock.
    pub fn read<R>(&self, f: impl FnOnce(&Core, i64) -> R) -> R {
        let now = self.now();
        f(&self.lock(), now)
    }

    /// Changes the state: runs `f`, writes what changed, wakes the long-polls that should wake,
    /// and hands back the work that needs the whole application (push, memory).
    pub fn run<R>(&self, f: impl FnOnce(&mut Core, i64) -> R) -> (R, Effects) {
        let now = self.now();
        let (out, fx, wake) = {
            let mut core = self.lock();
            let out = f(&mut core, now);
            core.flush();
            (out, std::mem::take(&mut core.fx), std::mem::take(&mut core.wake))
        };
        for id in wake {
            self.notify_for(&id).notify_waiters();
        }
        (out, fx)
    }

    /// Like [`BuildProHub::run`], for the common case of carrying the effects out right away.
    pub fn run_fx<R>(&self, st: &Arc<AppState>, f: impl FnOnce(&mut Core, i64) -> R) -> R {
        let (out, fx) = self.run(f);
        dispatch(st, fx);
        out
    }

    pub fn notify_for(&self, device_id: &str) -> Arc<Notify> {
        self.notifies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(device_id.to_string())
            .or_default()
            .clone()
    }

    /// One watchdog pass. Public so tests (and the watchdog loop) can drive it with the hub's clock.
    pub fn tick(&self, st: &AppState) -> Effects {
        let deps = Deps::of(st);
        self.run(|core, now| core.tick(&deps, now)).1
    }

    /// Admits one model call of a task, or `None` if too many are already running.
    pub fn enter_inflight(self: &Arc<Self>, task_id: &str, max: usize) -> Option<InflightGuard> {
        let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        let n = map.entry(task_id.to_string()).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(InflightGuard { hub: self.clone(), task: task_id.to_string() })
    }
}

/// Carries out what a change asked for: push notifications (best effort) and project notes in
/// Chalk's memory (prose only).
pub fn dispatch(st: &Arc<AppState>, fx: Effects) {
    for note in fx.notes {
        memory::note_finished(st, &note.user, &note.project, &note.text);
    }
    for note in fx.thread {
        tools::post_to_build_thread(st, &note);
    }
    if fx.push.is_empty() || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    for (user, title, body) in fx.push {
        let st = st.clone();
        tokio::spawn(async move {
            st.push.send(&st.http, &user, &title, &body).await;
        });
    }
}

/// The watchdog: every few seconds it enforces time limits, counts active minutes, cuts off tasks
/// whose owner lost Chalk Pro or hit a limit, and closes tasks whose computer has been silent too
/// long. Abort the handle to stop it.
pub fn spawn_watchdog(st: Arc<AppState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let fx = st.buildpro.tick(&st);
            dispatch(&st, fx);
        }
    })
}

/// All Build Pro routes. Merged into the main router with one line.
pub fn routes() -> Router<Arc<AppState>> {
    const EVENTS_BODY: usize = 4 * 1024 * 1024;
    Router::new()
        // the agent
        .route("/api/agent/claim", post(agent_api::claim))
        .route("/api/agent/hello", post(agent_api::hello))
        .route("/api/agent/commands", get(agent_api::commands))
        .route("/api/agent/events", post(agent_api::events).layer(DefaultBodyLimit::max(EVENTS_BODY)))
        .route(
            "/api/agent/llm/v1/chat/completions",
            post(proxy::chat_completions).layer(DefaultBodyLimit::max(proxy::MAX_BODY)),
        )
        .route("/api/agent/llm/v1/models", get(proxy::models))
        // the clients
        .route("/api/buildpro", get(client_api::overview))
        .route("/api/buildpro/plan", get(client_api::plan))
        .route("/api/buildpro/devices", get(client_api::devices_list))
        .route("/api/buildpro/devices/pair", post(client_api::device_pair))
        .route("/api/buildpro/devices/{id}", patch(client_api::device_rename).delete(client_api::device_revoke))
        .route("/api/buildpro/devices/{id}/discover", post(client_api::device_discover))
        .route("/api/buildpro/devices/{id}/candidates", get(client_api::device_candidates))
        .route("/api/buildpro/devices/{id}/connect", post(client_api::device_connect))
        .route("/api/buildpro/projects", get(client_api::projects_list))
        .route("/api/buildpro/projects/{id}", get(client_api::project_get))
        .route("/api/buildpro/projects/{id}/refresh", post(client_api::project_refresh))
        .route("/api/buildpro/projects/{id}/disconnect", post(client_api::project_disconnect))
        .route("/api/buildpro/projects/{id}/relocate", post(client_api::project_relocate))
        .route("/api/buildpro/projects/{id}/grants", post(client_api::project_grants))
        .route("/api/buildpro/tasks", get(client_api::tasks_list).post(client_api::task_create))
        .route("/api/buildpro/tasks/{id}", get(client_api::task_get))
        .route("/api/buildpro/tasks/{id}/events", get(client_api::task_events))
        .route("/api/buildpro/tasks/{id}/messages", post(client_api::task_message))
        .route("/api/buildpro/tasks/{id}/cancel", post(client_api::task_cancel))
        .route("/api/buildpro/tasks/{id}/approvals/{approval}", post(client_api::task_approval))
}
