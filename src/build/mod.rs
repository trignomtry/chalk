//! **Chalk Build**: small applications that extend Chalk.
//!
//! An application is two separate things that meet only through a versioned interface:
//!
//! * **logic** — one Rust file, compiled with `rustc` (no Cargo, no build scripts, no procedural
//!   macros, no third-party crates) to a WebAssembly *component* against the trusted Chalk SDK,
//!   then run inside Wasmtime;
//! * **interface** — a Chalk Canvas document (`chalk_canvas::doc`) that binds the logic's *view
//!   model* to native components.
//!
//! The responsibilities are kept in separate places on purpose:
//!
//! | step                   | where                                            | trust            |
//! |------------------------|--------------------------------------------------|------------------|
//! | generation (LLM)       | [`generate`]                                     | untrusted output |
//! | compilation            | `chalk-sandbox build` (OS-sandboxed, or remote)  | untrusted input  |
//! | artifact validation    | `chalk-sandbox validate`, re-checked by runner   | independent      |
//! | execution              | `chalk-sandbox run` (Wasmtime, OS-sandboxed)     | untrusted code   |
//! | privileged operations  | [`broker`] in this process                       | trusted          |
//! | interface rendering    | `chalk_canvas::doc::resolve`                     | trusted          |
//! | storage                | [`store`]                                        | trusted          |
//!
//! Nothing here creates an application on its own. Proposals are only *suggestions* until a
//! person taps Build, and the model has no tool that builds or runs generation.

pub mod api;
pub mod broker;
pub mod generate;
pub mod prompts;
pub mod runtime;
pub mod schedule;
pub mod spec;
pub mod store;
pub mod tools;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chalk_sandbox::{
    launcher::{LocalBuilder, RemoteBuilder, Toolchain},
    protocol::{BuildRequest, BuildResponse},
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::learner::{new_id, now};

#[derive(Clone)]
enum Builder {
    Local(LocalBuilder),
    Remote(RemoteBuilder),
}

/// Everything Chalk Build shares: storage, the builder, running jobs and per-app locks.
pub struct BuildHub {
    pub store: store::AppStore,
    /// The `chalk-sandbox` binary (runner and validator).
    pub exe: Option<PathBuf>,
    /// `local`, `remote` or `off`.
    pub mode: String,
    builder: Mutex<Option<Builder>>,
    ready: AtomicBool,
    status: Mutex<String>,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    run_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// At most this many compilations at once.
    compile_slots: Arc<tokio::sync::Semaphore>,
}

fn locate_sandbox() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CHALK_SANDBOX_BIN") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("chalk-sandbox"));
        }
    }
    for profile in ["release", "debug"] {
        candidates.push(PathBuf::from(format!("crates/chalk-sandbox/target/{profile}/chalk-sandbox")));
    }
    candidates.into_iter().find(|p| p.is_file()).and_then(|p| p.canonicalize().ok())
}

fn is_loopback_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]" | "::1") || h.ends_with(".localhost")))
        .unwrap_or(false)
}

impl BuildHub {
    /// Decides how (and whether) applications can be built on this machine, and starts preparing
    /// the SDK in the background. Never blocks start-up and never fails it.
    ///
    /// `CHALK_BUILD_MODE`: `auto` (default), `local`, `remote` or `off`.
    /// * `remote` — `CHALK_BUILDER_URL` and `CHALK_BUILDER_TOKEN` name a builder on another host.
    /// * `local` — build here, in an OS sandbox with a cleared environment.
    /// * `auto` — `remote` when a builder URL is set, `local` only when Chalk is served from
    ///   a loopback address (development), otherwise `off`: compiling untrusted code on the
    ///   machine that serves people is something an operator must choose explicitly.
    pub fn launch(data_dir: &Path, public_url: &str) -> Arc<BuildHub> {
        let store = store::AppStore::open(data_dir.join("apps")).unwrap_or_else(|e| {
            eprintln!("Could not open the Chalk Build data directory: {e}");
            std::process::exit(1);
        });
        let exe = locate_sandbox();
        let requested = std::env::var("CHALK_BUILD_MODE").unwrap_or_else(|_| "auto".into()).to_ascii_lowercase();
        let remote_url = std::env::var("CHALK_BUILDER_URL").ok().filter(|v| !v.trim().is_empty());
        let mode = match requested.as_str() {
            "off" => "off",
            "remote" => "remote",
            "local" => "local",
            _ => {
                if remote_url.is_some() {
                    "remote"
                } else if is_loopback_url(public_url) {
                    "local"
                } else {
                    "off"
                }
            }
        };
        let hub = Arc::new(BuildHub {
            store,
            exe: exe.clone(),
            mode: mode.to_string(),
            builder: Mutex::new(None),
            ready: AtomicBool::new(false),
            status: Mutex::new(String::new()),
            jobs: Mutex::new(HashMap::new()),
            run_locks: Mutex::new(HashMap::new()),
            compile_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        });
        let set_status = |s: String| *hub.status.lock().unwrap_or_else(|e| e.into_inner()) = s;
        if exe.is_none() {
            set_status("The sandbox helper is not built. Run ./build-sandbox.sh (or `cd crates/chalk-sandbox && cargo build --release`).".into());
            println!("  build:    unavailable ({})", hub.status());
            return hub;
        }
        match mode {
            "off" => {
                set_status(if requested == "off" {
                    "Chalk Build is turned off (CHALK_BUILD_MODE=off).".into()
                } else {
                    "Building bits on this server is off. Set CHALK_BUILDER_URL to a separate builder, or CHALK_BUILD_MODE=local to compile here in a sandbox.".into()
                });
                println!("  build:    off ({})", hub.status());
            }
            "remote" => {
                let token = std::env::var("CHALK_BUILDER_TOKEN").unwrap_or_default();
                match remote_url {
                    Some(url) if token.len() >= 24 => {
                        *hub.builder.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(Builder::Remote(RemoteBuilder { url: url.trim_end_matches('/').to_string(), token }));
                        hub.ready.store(true, Ordering::SeqCst);
                        println!("  build:    remote builder");
                    }
                    _ => {
                        set_status("CHALK_BUILDER_URL and a CHALK_BUILDER_TOKEN of at least 24 characters are required for a remote builder.".into());
                        println!("  build:    unavailable ({})", hub.status());
                    }
                }
            }
            _ => {
                if let Err(e) = LocalBuilder::sandbox_available() {
                    set_status(format!("This machine has no OS sandbox for compiling ({e}). Use a remote builder."));
                    println!("  build:    unavailable ({})", hub.status());
                    return hub;
                }
                let project = PathBuf::from("crates/chalk-sandbox");
                let exe = exe.expect("checked above");
                let work = data_dir.join("build");
                let hub2 = hub.clone();
                set_status("Preparing the Chalk SDK…".into());
                println!("  build:    local sandboxed builder (preparing SDK in the background)");
                std::thread::spawn(move || {
                    let result = Toolchain::discover(&project).and_then(|toolchain| {
                        let b = LocalBuilder {
                            exe,
                            toolchain,
                            sdk_dir: work.join("sdk"),
                            work_dir: work.join("work"),
                        };
                        b.prepare().map(|msg| (b, msg))
                    });
                    match result {
                        Ok((b, msg)) => {
                            *hub2.builder.lock().unwrap_or_else(|e| e.into_inner()) = Some(Builder::Local(b));
                            *hub2.status.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
                            hub2.ready.store(true, Ordering::SeqCst);
                            println!("chalk build: {msg}");
                        }
                        Err(e) => {
                            eprintln!("chalk build: unavailable: {e}");
                            *hub2.status.lock().unwrap_or_else(|e| e.into_inner()) = e;
                        }
                    }
                });
            }
        }
        hub
    }

    /// A hub for tests: no builder, storage under `dir`.
    pub fn for_tests(dir: &Path) -> Arc<BuildHub> {
        Arc::new(BuildHub {
            store: store::AppStore::open(dir.join("apps")).expect("store"),
            exe: locate_sandbox(),
            mode: "off".into(),
            builder: Mutex::new(None),
            ready: AtomicBool::new(false),
            status: Mutex::new("tests".into()),
            jobs: Mutex::new(HashMap::new()),
            run_locks: Mutex::new(HashMap::new()),
            compile_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        })
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Can applications be built right now?
    pub fn can_build(&self) -> bool {
        self.ready.load(Ordering::SeqCst) && self.exe.is_some()
    }

    /// Can applications run? (Needs only the sandbox binary, not a builder.)
    pub fn can_run(&self) -> bool {
        self.exe.is_some()
    }

    pub fn status_json(&self) -> Value {
        json!({
            "available": self.can_build(),
            "canRun": self.can_run(),
            "mode": self.mode,
            "reason": if self.can_build() { String::new() } else { self.status() },
        })
    }

    /// Compiles one application in the isolated builder. Returns the builder's answer; the
    /// caller must still validate the artifact independently.
    pub async fn compile(&self, http: &reqwest::Client, request: BuildRequest) -> BuildResponse {
        let Some(builder) = self.builder.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return BuildResponse::failure(if self.status().is_empty() {
                "Chalk Build is not ready yet.".to_string()
            } else {
                self.status()
            });
        };
        let Ok(_slot) = self.compile_slots.clone().acquire_owned().await else {
            return BuildResponse::failure("The builder is shutting down.");
        };
        match builder {
            Builder::Local(b) => tokio::task::spawn_blocking(move || b.build(request))
                .await
                .unwrap_or_else(|e| BuildResponse::failure(format!("the build task failed: {e}"))),
            Builder::Remote(r) => {
                let limits = request.limits.clone().unwrap_or_default();
                let reply = http
                    .post(format!("{}/build", r.url))
                    .bearer_auth(&r.token)
                    .timeout(Duration::from_secs(limits.compile_secs + 90))
                    .json(&request)
                    .send()
                    .await;
                match reply {
                    Ok(resp) if resp.status().is_success() => resp
                        .json::<BuildResponse>()
                        .await
                        .unwrap_or_else(|e| BuildResponse::failure(format!("the builder sent an unreadable answer: {e}"))),
                    Ok(resp) => BuildResponse::failure(format!("the builder refused the request ({})", resp.status())),
                    Err(e) => BuildResponse::failure(format!("could not reach the builder: {e}")),
                }
            }
        }
    }

    /// The run lock for one application: runs of the same app never overlap, so its storage
    /// transactions cannot interleave.
    pub fn run_lock(&self, user: &str, app_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.run_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(format!("{user}/{app_id}"))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn start_job(&self, user: &str, app_id: &str, kind: &str) -> Result<Arc<Job>, String> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.retain(|_, j| !j.done() || now() - j.snapshot().finished_at < 3600);
        if jobs.values().any(|j| j.user == user && !j.done()) {
            return Err("Chalk is already building something for you. Wait for it to finish.".into());
        }
        let job = Arc::new(Job::new(new_id("job"), user, app_id, kind));
        jobs.insert(job.id.clone(), job.clone());
        Ok(job)
    }

    pub fn job(&self, user: &str, id: &str) -> Option<Arc<Job>> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .filter(|j| j.user == user)
            .cloned()
    }

    pub fn active_jobs(&self, user: &str) -> Vec<Arc<Job>> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|j| j.user == user && (!j.done() || now() - j.snapshot().finished_at < 600))
            .cloned()
            .collect()
    }
}

// ---- jobs ------------------------------------------------------------------------------------

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobState {
    /// `queued`, `generating`, `checking`, `compiling`, `validating`, `testing`, `installing`,
    /// `done` or `failed`.
    pub stage: String,
    pub message: String,
    pub attempt: u32,
    pub attempts: u32,
    pub done: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub started_at: i64,
    pub finished_at: i64,
    pub log: Vec<String>,
}

/// A running (or recently finished) generation-and-build. Visible to the person who started it.
pub struct Job {
    pub id: String,
    pub user: String,
    pub app_id: String,
    pub kind: String,
    state: Mutex<JobState>,
}

impl Job {
    fn new(id: String, user: &str, app_id: &str, kind: &str) -> Job {
        Job {
            id,
            user: user.to_string(),
            app_id: app_id.to_string(),
            kind: kind.to_string(),
            state: Mutex::new(JobState {
                stage: "queued".into(),
                message: "Starting…".into(),
                started_at: now(),
                ..Default::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, stage: &str, message: impl Into<String>) {
        let mut s = self.lock();
        s.stage = stage.to_string();
        s.message = message.into();
        let line = format!("{}: {}", s.stage, s.message);
        s.log.push(line.chars().take(300).collect());
        if s.log.len() > 40 {
            s.log.remove(0);
        }
    }

    pub fn attempt(&self, n: u32, of: u32) {
        let mut s = self.lock();
        s.attempt = n;
        s.attempts = of;
    }

    pub fn note(&self, line: impl Into<String>) {
        let mut s = self.lock();
        s.log.push(line.into().chars().take(300).collect());
        if s.log.len() > 40 {
            s.log.remove(0);
        }
    }

    pub fn succeed(&self, message: &str) {
        let mut s = self.lock();
        s.stage = "done".into();
        s.message = message.into();
        s.done = true;
        s.ok = true;
        s.finished_at = now();
    }

    pub fn fail(&self, error: &str) {
        let mut s = self.lock();
        s.stage = "failed".into();
        s.message = error.chars().take(400).collect();
        s.error = Some(error.chars().take(2000).collect());
        s.done = true;
        s.ok = false;
        s.finished_at = now();
    }

    pub fn done(&self) -> bool {
        self.lock().done
    }

    pub fn snapshot(&self) -> JobState {
        self.lock().clone()
    }

    pub fn to_json(&self) -> Value {
        let s = self.snapshot();
        let mut v = serde_json::to_value(&s).unwrap_or(Value::Null);
        v["id"] = json!(self.id);
        v["appId"] = json!(self.app_id);
        v["kind"] = json!(self.kind);
        let log: Vec<&String> = s.log.iter().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
        v["log"] = json!(log);
        v
    }
}

#[cfg(test)]
mod e2e_tests;

#[cfg(test)]
pub(crate) fn test_state(dir: &Path, build: Arc<BuildHub>, limits: crate::usage::Limits) -> Arc<crate::AppState> {
    let http = reqwest::Client::builder().build().unwrap();
    let usage = Arc::new(crate::usage::UsageStore::in_memory(limits));
    let entitlements = Arc::new(crate::entitlements::EntitlementStore::in_memory());
    usage.attach_plans(entitlements.clone());
    Arc::new(crate::AppState {
        http: http.clone(),
        model: std::sync::RwLock::new(crate::model::ModelClient::from_env(http)),
        inference: Arc::new(crate::runtime::Inference::new(dir.join("models"))),
        installer: crate::models::Installer::default(),
        version: None,
        store: crate::store::Store::open(dir.join("chalk.json")).unwrap(),
        learners: crate::learner::LearnerStore::open(dir.join("learners")).unwrap(),
        auth: crate::auth::AuthConfig::from_env(),
        limiter: crate::auth::Limiter::default(),
        logins: crate::auth::PendingLogins::default(),
        turns: crate::turn::Turns::default(),
        browsers: crate::browser::BrowserHub::detached(dir.join("browser")),
        push: crate::push::Push::open(dir.join("push.json")),
        pairing: crate::pair::Pairing::default(),
        usage,
        build,
        entitlements,
        routing: Arc::new(crate::routing::Routing::default()),
        buildpro: crate::buildpro::BuildProHub::for_tests(dir),
        tool_hub: Arc::new(crate::gentools::ToolHub::open(&dir.join("tools"))),
        computer: Arc::new(crate::computer::ComputerHub::default()),
    })
}
