//! The **daemon**: the long-running agent that ties the transport, the runner and the project
//! registry together.
//!
//! ```text
//!            ┌──────────── connection loop (backoff, hello on every connect) ────────────┐
//! Chalk Cloud │  hello ─► serve:  flush loop (outbox ─► cloud)   ‖   poll loop (cloud ─► commands) │
//!            └───────────────────────────────────────────────────────────────────────────┘
//!                                         │ commands                        ▲ events (outbox)
//!                                         ▼                                 │
//!     StartTask ─► runner task ──────────────────────────────────────────────┘
//!     Refresh / Discover / Connect / Relocate / Disconnect / SetGrant ─► registry ─► ProjectUpdated
//!     mirror loop: watchers + freshness checks + registry changes made by the CLI ─► ProjectUpdated
//! ```
//!
//! * **Outbound only.** The daemon never listens on a port. Its only network traffic is the four
//!   requests of [`crate::transport`].
//! * **Commands narrow, never widen.** `SetGrant` goes through [`Registry::tighten_grant`]; there is
//!   no [`crate::policy::LocalAuthority`] anywhere in this module, so nothing that arrives from the
//!   cloud can authorise a folder, connect an arbitrary path or loosen a permission.
//! * **Discovery stays inside what the person authorised.** `ConnectDiscovered` and
//!   `RelocateProject` accept only candidate ids from the latest scan of the authorised roots; a path
//!   never travels over the wire.
//! * **Nothing is lost.** Every event is persisted in the [`Outbox`] before it is sent; a lost
//!   connection only delays delivery. A command is recorded as handled (and the `after` cursor moves)
//!   only after it was dispatched, and handled ids are remembered on disk.
//! * **Stopping is clean.** On SIGINT/SIGTERM running tasks are told to stop (they report
//!   `Interrupted` with what changed so far), the outbox is flushed for a few seconds, and the
//!   single-instance lock is released. A revoked token (HTTP 401) also stops the daemon, with a
//!   message saying how to pair again; a Pro problem (403) only slows the reconnects down.
//!
//! The process writes `status.json` (state, last contact, running tasks) for `chalk-agent status`
//! and a log in `logs/agent.log`. Neither ever contains a token.

use crate::devdir::{DevDir, DevDirError, is_valid_id};
use crate::policy::AuthorizedRoots;
use crate::registry::{DiscoveryLimits, RefreshOutcome, RegistryError};
use crate::runner::{self, EngineSet, RunnerConfig, RunnerContext, TaskHandle, task_channel};
use crate::transport::{
    Backoff, BackoffConfig, ClientConfig, CloudClient, CommandLog, EventSink, FlushConfig, HelloInputs, Outbox, TransportError, build_hello,
    default_device_name, flush_loop, flush_now,
};
use crate::util::now_unix;
use crate::watch::{ChangeSet, Watcher};
use chalk_protocol::{
    AgentEvent, Command, CommandEnvelope, ContinueTask, Freshness, Hello, Outcome, ProjectReport, StartTask, TaskKind,
    TaskState,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

// ───────────────────────────── configuration ─────────────────────────────

/// Tunables of the daemon. The defaults are for real use; tests shorten the timers.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Overrides the server of the stored credentials (`--server`, `CHALK_SERVER`).
    pub server_url: Option<String>,
    /// How many tasks may run at once. Further ones wait their turn (reported as `Queued`).
    pub max_concurrent_tasks: u32,
    /// How many tasks may wait for a free slot; beyond that they are refused (`Rejected`) with an
    /// explanation.
    pub max_waiting_tasks: u32,
    pub client: ClientConfig,
    pub flush: FlushConfig,
    /// Pauses between reconnect attempts while the network or the server is failing.
    pub reconnect: BackoffConfig,
    /// Pauses while the account may not use Build Pro or the agent is too old for the server.
    pub long_backoff: BackoffConfig,
    pub runner: RunnerConfig,
    pub discovery: DiscoveryLimits,
    /// How often the project mirror is looked at (changes found are sent as `ProjectUpdated`).
    pub mirror_tick: Duration,
    /// Every project is re-checked against its repository this often, even without file events.
    pub mirror_interval: Duration,
    /// Watch connected projects for changes (falls back to polling by itself).
    pub watch: bool,
    /// On shutdown, how long running tasks get to wind down.
    pub shutdown_task_wait: Duration,
    /// On shutdown, how long the outbox gets to reach the cloud.
    pub shutdown_flush: Duration,
    /// Do not write the log to stderr (tests).
    pub quiet: bool,
    /// Keep the computer from going to sleep while tasks run (macOS: `caffeinate -i`). A computer
    /// that sleeps in the middle of a task loses contact with Chalk and the task stalls.
    pub keep_awake: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            server_url: None,
            max_concurrent_tasks: default_max_tasks(),
            max_waiting_tasks: 5,
            client: ClientConfig::default(),
            flush: FlushConfig::default(),
            reconnect: BackoffConfig::standard(),
            long_backoff: BackoffConfig::long(),
            runner: RunnerConfig::default(),
            discovery: DiscoveryLimits::default(),
            mirror_tick: Duration::from_secs(1),
            mirror_interval: Duration::from_secs(5 * 60),
            watch: true,
            shutdown_task_wait: Duration::from_secs(20),
            shutdown_flush: Duration::from_secs(5),
            quiet: false,
            keep_awake: true,
        }
    }
}

/// How many tasks this computer runs at once by default: one per 8 GB of memory, one to three. A
/// coding assistant plus a Rust or web build easily takes several gigabytes, and a computer that
/// starts swapping makes every task slower than running them one after another.
pub fn default_max_tasks() -> u32 {
    match physical_memory_bytes() {
        Some(bytes) => ((bytes / (8 * 1024 * 1024 * 1024)) as u32).clamp(1, 3),
        None => 2,
    }
}

#[cfg(unix)]
fn physical_memory_bytes() -> Option<u64> {
    // SAFETY: sysconf only reads system configuration values.
    let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    (pages > 0 && size > 0).then(|| pages as u64 * size as u64)
}
#[cfg(not(unix))]
fn physical_memory_bytes() -> Option<u64> {
    None
}

/// Why the daemon returned normally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonExit {
    /// Asked to stop (SIGINT/SIGTERM or the shutdown future).
    Shutdown,
    /// The device token was revoked; the message says how to pair again. The dead token is
    /// forgotten (so a service manager does not restart the agent in a loop).
    Revoked(String),
    /// The agent cannot go on (for example the configured server is unusable).
    Failed(String),
}

/// Why the daemon could not start.
#[derive(Debug)]
pub enum DaemonError {
    /// No credentials: `chalk-agent pair <code>` has not been run.
    NotPaired,
    /// Another agent process already runs for this development directory (its pid, if known).
    AlreadyRunning(Option<u32>),
    InvalidServer(String),
    Storage(String),
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DaemonError::NotPaired => f.write_str("This computer is not paired with Chalk yet. Create a code in Chalk, then run `chalk-agent pair <code>`."),
            DaemonError::AlreadyRunning(Some(pid)) => write!(f, "The Chalk Desktop Agent is already running (process {pid})."),
            DaemonError::AlreadyRunning(None) => f.write_str("The Chalk Desktop Agent is already running."),
            DaemonError::InvalidServer(m) | DaemonError::Storage(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DaemonError {}

fn storage(e: DevDirError) -> DaemonError {
    DaemonError::Storage(format!("The agent's folder could not be used: {e}"))
}

// ───────────────────────────── single instance ─────────────────────────────

/// Holds `agent.lock` (an exclusive `flock`) for as long as the daemon runs, so two agents never
/// share one development directory. The operating system releases it if the process dies.
pub struct DaemonLock {
    _file: File,
}

fn lock_path(dev: &DevDir) -> PathBuf {
    dev.root().join("agent.lock")
}

impl DaemonLock {
    pub fn acquire(dev: &DevDir) -> Result<DaemonLock, DaemonError> {
        let path = lock_path(dev);
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).map_err(|e| DaemonError::Storage(format!("could not open the agent lock: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: plain flock(2) on a descriptor we own.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                return Err(DaemonError::AlreadyRunning(read_pid(dev)));
            }
        }
        let _ = file.set_len(0);
        let _ = write!(file, "{}", std::process::id());
        let _ = file.flush();
        Ok(DaemonLock { _file: file })
    }
}

fn read_pid(dev: &DevDir) -> Option<u32> {
    std::fs::read_to_string(lock_path(dev)).ok().and_then(|s| s.trim().parse().ok())
}

/// The pid of a running agent for this development directory, if there is one.
pub fn running_pid(dev: &DevDir) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let file = File::open(lock_path(dev)).ok()?;
        // SAFETY: plain flock(2) on a descriptor we own.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
        if rc == 0 {
            // SAFETY: releasing the shared lock just taken.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            return None;
        }
        read_pid(dev)
    }
    #[cfg(not(unix))]
    {
        let _ = dev;
        None
    }
}

// ───────────────────────────── status file and log ─────────────────────────────

/// What the daemon last told `status.json`. `state` is one of `starting`, `connecting`,
/// `connected`, `offline`, `waiting` (Build Pro problem), `revoked`, `stopping`, `stopped`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub pid: u32,
    pub started_at: i64,
    pub updated_at: i64,
    pub state: String,
    pub message: Option<String>,
    pub server_url: String,
    pub device_id: String,
    pub last_contact_at: Option<i64>,
    pub running_tasks: Vec<String>,
    pub queued_events: usize,
}

pub fn status_path(dev: &DevDir) -> PathBuf {
    dev.root().join("status.json")
}

/// The last status the daemon wrote (it may be stale if the daemon is not running; check
/// [`running_pid`]).
pub fn read_status(dev: &DevDir) -> Option<AgentStatus> {
    dev.read_json(&status_path(dev)).ok().flatten()
}

/// `2026-12-09 14:03:21Z` for a unix time.
pub fn format_time(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// The agent's log: `logs/agent.log` (rotated at 2 MB) and, unless silenced, stderr. Messages are
/// written by the agent itself and never contain tokens or file contents.
#[derive(Clone)]
pub struct Logger {
    inner: Arc<LogInner>,
}

struct LogInner {
    file: Mutex<Option<File>>,
    path: Option<PathBuf>,
    stderr: bool,
    writes: AtomicU64,
}

const LOG_ROTATE_BYTES: u64 = 2 * 1024 * 1024;

impl Logger {
    pub fn new(dev: &DevDir, stderr: bool) -> Logger {
        let path = dev.logs_dir().join("agent.log");
        let file = std::fs::create_dir_all(dev.logs_dir()).ok().and_then(|_| {
            let mut opts = OpenOptions::new();
            opts.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&path).ok()
        });
        Logger { inner: Arc::new(LogInner { file: Mutex::new(file), path: Some(path), stderr, writes: AtomicU64::new(0) }) }
    }

    pub fn silent() -> Logger {
        Logger { inner: Arc::new(LogInner { file: Mutex::new(None), path: None, stderr: false, writes: AtomicU64::new(0) }) }
    }

    pub fn info(&self, message: &str) {
        let line = format!("{} {}\n", format_time(now_unix()), message.trim_end());
        if self.inner.stderr {
            eprint!("{line}");
        }
        let mut guard = self.inner.file.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = guard.as_mut() {
            let _ = f.write_all(line.as_bytes());
            if self.inner.writes.fetch_add(1, Ordering::Relaxed) % 200 == 199
                && let Some(path) = &self.inner.path
                && f.metadata().map(|m| m.len() > LOG_ROTATE_BYTES).unwrap_or(false)
            {
                let _ = std::fs::rename(path, path.with_extension("log.1"));
                let mut opts = OpenOptions::new();
                opts.create(true).append(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                *guard = opts.open(path).ok();
            }
        }
    }
}

// ───────────────────────────── the daemon's state ─────────────────────────────

struct Running {
    handle: TaskHandle,
    project_id: String,
}

/// The tasks this agent is running right now, by task id.
type RunningTasks = Arc<Mutex<BTreeMap<String, Running>>>;

/// Where the daemon's events go: the outbox, with one rule on top. A task stops counting as running
/// the moment its `Finished` event is queued, *before* that event can reach Chalk. Chalk treats
/// `Finished` as "this computer is free again", so a follow-up (the next task, disconnecting the
/// project) sent right away must never be refused because the agent had not yet finished tidying up.
struct DaemonSink {
    outbox: Arc<Outbox>,
    running: RunningTasks,
}

impl EventSink for DaemonSink {
    fn emit(&self, event: AgentEvent) -> chalk_protocol::EventEnvelope {
        if let AgentEvent::Finished { task_id, .. } = &event {
            guard(&self.running).remove(task_id);
        }
        self.outbox.emit(event)
    }
}

#[derive(Default)]
struct Mirror {
    /// What the cloud was last told about each project (serialised report).
    last: BTreeMap<String, String>,
    dirty: BTreeSet<String>,
}

struct StatusState {
    state: String,
    message: Option<String>,
    last_contact_at: Option<i64>,
    last_written: Option<Instant>,
}

struct Core {
    ctx: RunnerContext,
    outbox: Arc<Outbox>,
    client: CloudClient,
    commands: CommandLog,
    config: DaemonConfig,
    log: Logger,
    running: RunningTasks,
    /// One permit per task that may run at once; tasks beyond that wait for one.
    slots: Arc<tokio::sync::Semaphore>,
    sink: Arc<DaemonSink>,
    mirror: Mutex<Mirror>,
    status: Mutex<StatusState>,
    started_at: i64,
    device_id: String,
    offline_logged: AtomicBool,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn command_name(c: &Command) -> &'static str {
    match c {
        Command::StartTask(_) => "start_task",
        Command::SteerTask { .. } => "steer_task",
        Command::ContinueTask(_) => "continue_task",
        Command::CancelTask { .. } => "cancel_task",
        Command::ResolveApproval { .. } => "resolve_approval",
        Command::RefreshProject { .. } => "refresh_project",
        Command::DiscoverProjects => "discover_projects",
        Command::ConnectDiscovered { .. } => "connect_discovered",
        Command::RelocateProject { .. } => "relocate_project",
        Command::DisconnectProject { .. } => "disconnect_project",
        Command::SetGrant { .. } => "set_grant",
    }
}

fn report_json(r: &ProjectReport) -> String {
    serde_json::to_string(r).unwrap_or_default()
}

/// A refusal before/knowing a continuation uses the same `reject_task` sink as a fresh task.
fn continue_as_start(cont: &ContinueTask) -> StartTask {
    StartTask {
        task_id: cont.task_id.clone(),
        project_id: cont.project_id.clone(),
        kind: cont.kind,
        instruction: cont.message.clone(),
        context: cont.context.clone(),
        intent_paths: cont.intent_paths.clone(),
        expected_branch: cont.expected_branch.clone(),
        engine: cont.engine.clone(),
        llm: cont.llm.clone(),
        limits: cont.limits.clone(),
        parent_task_id: None,
    }
}

// ───────────────────────────── entry point ─────────────────────────────

/// Run the agent until `shutdown` completes or the token is revoked.
///
/// Requires `chalk-agent pair` to have run (credentials in `dev`). Returns
/// [`DaemonError::AlreadyRunning`] if another agent holds the directory.
pub async fn run<F>(dev: DevDir, engines: EngineSet, config: DaemonConfig, shutdown: F) -> Result<DaemonExit, DaemonError>
where
    F: Future<Output = ()> + Send,
{
    let _lock = DaemonLock::acquire(&dev)?;
    let creds = dev.load_credentials().map_err(storage)?.ok_or(DaemonError::NotPaired)?;
    let server = config.server_url.clone().unwrap_or_else(|| creds.server_url.clone());
    let client = CloudClient::with_config(&server, Some(creds.token.clone()), config.client.clone())
        .map_err(|e| DaemonError::InvalidServer(e.user_message()))?;
    let outbox = Arc::new(Outbox::open(&dev).map_err(storage)?);
    let commands = CommandLog::open(&dev).map_err(storage)?;
    let registry = Arc::new(
        runner::SharedRegistry::open(&dev).map_err(|e: RegistryError| DaemonError::Storage(format!("The project registry could not be opened: {e}")))?,
    );
    let log = Logger::new(&dev, !config.quiet);
    let running: RunningTasks = Arc::new(Mutex::new(BTreeMap::new()));
    let sink = Arc::new(DaemonSink { outbox: outbox.clone(), running: running.clone() });
    let ctx = RunnerContext::new(dev.clone(), registry, Arc::new(engines), sink.clone() as Arc<dyn EventSink>).with_config(config.runner.clone());
    let config_slots = config.max_concurrent_tasks.max(1) as usize;
    let core = Arc::new(Core {
        ctx,
        outbox,
        client,
        commands,
        config,
        log,
        running,
        slots: Arc::new(tokio::sync::Semaphore::new(config_slots)),
        sink,
        mirror: Mutex::new(Mirror::default()),
        status: Mutex::new(StatusState { state: "starting".to_string(), message: None, last_contact_at: None, last_written: None }),
        started_at: now_unix(),
        device_id: creds.device_id.clone(),
        offline_logged: AtomicBool::new(false),
    });
    core.log.info(&format!("chalk-agent {} started (process {}), server {}", crate::VERSION, std::process::id(), core.client.server_url()));
    core.write_status();

    // Housekeeping from the previous run: stale leases, tasks that were running when it stopped.
    for r in core.ctx.locks.sweep() {
        core.log.info(&format!("Released a stale project lock of task {}", r.task_id));
    }
    for id in runner::recover_interrupted(&core.ctx).await {
        core.log.info(&format!("Task {id} was running when the agent last stopped; reported as interrupted"));
    }

    tokio::pin!(shutdown);
    let exit = tokio::select! {
        _ = &mut shutdown => DaemonExit::Shutdown,
        exit = core.connection_loop() => exit,
        _ = core.mirror_loop() => DaemonExit::Shutdown,
        _ = core.keep_awake_loop() => DaemonExit::Shutdown,
    };

    // Clean stop: tasks first (they report Interrupted), then deliver what is queued.
    core.set_state("stopping", None);
    core.stop_tasks().await;
    let revoked = matches!(exit, DaemonExit::Revoked(_));
    if !revoked {
        let left = flush_now(&core.outbox, &core.client, core.config.shutdown_flush).await;
        if left > 0 {
            core.log.info(&format!("{left} event(s) could not be delivered before stopping; they stay queued for the next start"));
        }
    } else {
        // The token is dead. Forget it, so nothing keeps retrying with it and `status` says so.
        match core.ctx.dev.clear_credentials() {
            Ok(()) => core.log.info("The revoked pairing was forgotten on this computer"),
            Err(e) => core.log.info(&format!("The revoked pairing could not be removed: {e}")),
        }
    }
    core.set_state(if revoked { "revoked" } else { "stopped" }, None);
    core.log.info("chalk-agent stopped");
    Ok(exit)
}

/// Completes on SIGINT or SIGTERM (Ctrl-C on other platforms).
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
            std::future::pending::<()>().await;
            return;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

// ───────────────────────────── connection ─────────────────────────────

enum Reaction {
    Stop(DaemonExit),
    Wait(Duration),
}

impl Core {
    fn set_state(&self, state: &str, message: Option<String>) {
        {
            let mut s = guard(&self.status);
            s.state = state.to_string();
            s.message = message;
        }
        self.write_status();
    }

    fn touch_contact(&self) {
        let due = {
            let mut s = guard(&self.status);
            s.last_contact_at = Some(now_unix());
            s.last_written.is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        };
        if due {
            self.write_status();
        }
    }

    fn running_ids(&self) -> Vec<String> {
        guard(&self.running).keys().cloned().collect()
    }

    fn write_status(&self) {
        let status = {
            let mut s = guard(&self.status);
            s.last_written = Some(Instant::now());
            AgentStatus {
                pid: std::process::id(),
                started_at: self.started_at,
                updated_at: now_unix(),
                state: s.state.clone(),
                message: s.message.clone(),
                server_url: self.client.server_url().to_string(),
                device_id: self.device_id.clone(),
                last_contact_at: s.last_contact_at,
                running_tasks: self.running_ids(),
                queued_events: self.outbox.pending_len(),
            }
        };
        let _ = self.ctx.dev.write_json_atomic(&status_path(&self.ctx.dev), &status);
    }

    fn emit(&self, event: AgentEvent) {
        self.sink.emit(event);
    }

    fn reject(&self, command_id: &str, reason: impl Into<String>) {
        let reason = reason.into();
        self.log.info(&format!("Command {command_id} refused: {reason}"));
        self.emit(AgentEvent::CommandRejected { command_id: command_id.to_string(), reason });
    }

    /// Decide what a transport error means for the connection loop.
    fn react(&self, error: &TransportError, backoff: &mut Backoff, long: &mut Backoff) -> Reaction {
        let message = error.user_message();
        if error.is_revoked() {
            self.log.info(&message);
            return Reaction::Stop(DaemonExit::Revoked(message));
        }
        if let TransportError::InvalidServer(m) = error {
            self.log.info(m);
            return Reaction::Stop(DaemonExit::Failed(m.clone()));
        }
        if error.is_long_backoff() {
            let wait = long.next_delay();
            self.log.info(&format!("{message} Trying again in {}s.", wait.as_secs()));
            self.set_state("waiting", Some(message));
            return Reaction::Wait(wait);
        }
        let wait = backoff.next_delay();
        if !self.offline_logged.swap(true, Ordering::SeqCst) || backoff.attempts().is_multiple_of(10) {
            self.log.info(&message);
        }
        self.set_state("offline", Some(message));
        Reaction::Wait(wait)
    }

    async fn connection_loop(self: &Arc<Self>) -> DaemonExit {
        let mut backoff = Backoff::new(self.config.reconnect.clone());
        let mut long = Backoff::new(self.config.long_backoff.clone());
        loop {
            self.set_state("connecting", None);
            let error = self.session(&mut backoff, &mut long).await;
            match self.react(&error, &mut backoff, &mut long) {
                Reaction::Stop(exit) => return exit,
                Reaction::Wait(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    async fn hello_payload(&self) -> (Hello, Vec<ProjectReport>) {
        let engines = self.ctx.engines.infos().await;
        let projects = self.ctx.registry.lock().await.reports();
        let authorized_roots = AuthorizedRoots::load(&self.ctx.dev).map(|r| r.display()).unwrap_or_default();
        let device_name = self
            .ctx
            .dev
            .load_config()
            .ok()
            .and_then(|c| c.device_name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(default_device_name);
        let hello = build_hello(HelloInputs {
            device_name,
            engines,
            projects: projects.clone(),
            authorized_roots,
            running_tasks: self.running_ids(),
            max_concurrent_tasks: self.config.max_concurrent_tasks,
        });
        (hello, projects)
    }

    /// One connection: hello, then deliver events and poll for commands until something fails.
    /// Returns the error that ended it.
    async fn session(self: &Arc<Self>, backoff: &mut Backoff, long: &mut Backoff) -> TransportError {
        let (hello, sent) = self.hello_payload().await;
        let response = match self.client.hello(&hello).await {
            Ok(r) => r,
            Err(e) => return e,
        };
        long.reset();
        self.commands.clamp_cursor(response.latest_command_seq);
        {
            let mut m = guard(&self.mirror);
            m.last = sent.iter().map(|p| (p.id.clone(), report_json(p))).collect();
        }
        self.touch_contact();
        self.log.info(&format!("Connected to Chalk Cloud ({} project(s), {} running task(s))", sent.len(), hello.running_tasks.len()));

        let on_retry = |e: &TransportError| {
            if !self.offline_logged.swap(true, Ordering::SeqCst) {
                self.log.info(&format!("Could not deliver events: {}", e.user_message()));
            }
        };
        let flush = flush_loop(&self.outbox, &self.client, &self.config.flush, &on_retry);
        let poll = self.poll_loop(backoff);
        tokio::select! {
            e = flush => e,
            e = poll => e,
        }
    }

    async fn poll_loop(self: &Arc<Self>, backoff: &mut Backoff) -> TransportError {
        let mut first = true;
        loop {
            let started = Instant::now();
            let after = self.commands.cursor();
            let mut batch = match self.client.commands(after).await {
                Ok(b) => b,
                Err(e) => return e,
            };
            if first {
                first = false;
                backoff.reset();
                self.offline_logged.store(false, Ordering::SeqCst);
                self.set_state("connected", None);
            }
            self.touch_contact();
            batch.commands.sort_by_key(|c| c.seq);
            let had_commands = !batch.commands.is_empty();
            for env in &batch.commands {
                if self.commands.is_handled(&env.id) {
                    self.commands.record(env); // acknowledge again; do nothing twice
                    continue;
                }
                self.dispatch(env).await;
                self.commands.record(env);
            }
            if !had_commands && started.elapsed() < Duration::from_millis(200) {
                // A server that answers an empty poll at once must not be hammered.
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

// ───────────────────────────── commands ─────────────────────────────

impl Core {
    async fn dispatch(self: &Arc<Self>, env: &CommandEnvelope) {
        self.log.info(&format!("Command {} ({})", env.id, command_name(&env.command)));
        match env.command.clone() {
            Command::StartTask(start) => self.start_task(&env.id, start).await,
            Command::SteerTask { task_id, message } => {
                let handle = guard(&self.running).get(&task_id).map(|r| r.handle.clone());
                match handle {
                    Some(h) => h.send_message(message),
                    None => self.reject(&env.id, "That task is not running on this computer, so the message was not delivered."),
                }
            }
            Command::ContinueTask(cont) => self.continue_task(&env.id, cont).await,
            Command::CancelTask { task_id } => {
                let handle = guard(&self.running).get(&task_id).map(|r| r.handle.clone());
                match handle {
                    Some(h) => h.cancel(),
                    None => self.reject(&env.id, "That task is not running on this computer."),
                }
            }
            Command::ResolveApproval { task_id, approval_id, decision, answer } => {
                let handle = guard(&self.running).get(&task_id).map(|r| r.handle.clone());
                match handle {
                    Some(h) => h.resolve_with_answer(approval_id, decision, answer),
                    None => self.reject(&env.id, "That task is not running on this computer, so the answer was not used."),
                }
            }
            Command::RefreshProject { project_id } => {
                let core = self.clone();
                let id = env.id.clone();
                tokio::spawn(async move { core.refresh_project(&id, &project_id).await });
            }
            Command::DiscoverProjects => {
                let core = self.clone();
                let id = env.id.clone();
                tokio::spawn(async move { core.discover(&id).await });
            }
            Command::ConnectDiscovered { candidate_id } => {
                let core = self.clone();
                let id = env.id.clone();
                tokio::spawn(async move { core.connect_discovered(&id, &candidate_id).await });
            }
            Command::RelocateProject { project_id, candidate_id } => {
                let core = self.clone();
                let id = env.id.clone();
                tokio::spawn(async move { core.relocate(&id, &project_id, &candidate_id).await });
            }
            Command::DisconnectProject { project_id } => self.disconnect(&env.id, &project_id).await,
            Command::SetGrant { project_id, capability, mode } => self.set_grant(&env.id, &project_id, capability, mode).await,
        }
    }

    /// While any task runs (or waits), keep the computer from idle sleep; let it sleep again once
    /// none is left. Never returns.
    async fn keep_awake_loop(self: &Arc<Self>) {
        #[cfg(target_os = "macos")]
        if self.config.keep_awake {
            let mut child: Option<tokio::process::Child> = None;
            loop {
                let busy = !guard(&self.running).is_empty();
                if busy && child.is_none() {
                    child = tokio::process::Command::new("/usr/bin/caffeinate")
                        // -i: no idle sleep; -w: end by itself if the agent goes away.
                        .args(["-i", "-w", &std::process::id().to_string()])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .kill_on_drop(true)
                        .spawn()
                        .ok();
                    if child.is_some() {
                        self.log.info("Keeping the computer awake while tasks run");
                    }
                } else if !busy && let Some(mut c) = child.take() {
                    let _ = c.kill().await;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
        std::future::pending::<()>().await
    }

    async fn start_task(self: &Arc<Self>, command_id: &str, start: StartTask) {
        let task_id = start.task_id.clone();
        if !is_valid_id(&task_id) || !is_valid_id(&start.project_id) {
            return self.reject(command_id, "The task or project id is not valid.");
        }
        if guard(&self.running).contains_key(&task_id) {
            return self.reject(command_id, "That task is already running on this computer.");
        }
        if runner::task_exists(&self.ctx.dev, &task_id) {
            return self.reject(command_id, "That task was already handled on this computer.");
        }
        let (handle, mut rx) = task_channel();
        let max_running = self.config.max_concurrent_tasks.max(1) as usize;
        let busy = {
            let mut running = guard(&self.running);
            // Running and waiting tasks together.
            if running.len() >= max_running + self.config.max_waiting_tasks as usize {
                Some(running.len().min(max_running))
            } else {
                running.insert(task_id.clone(), Running { handle, project_id: start.project_id.clone() });
                None
            }
        };
        if let Some(n) = busy {
            let reason = format!(
                "This computer is already running {n} task{} and has as many more waiting as it takes. Try again when one has finished.",
                if n == 1 { "" } else { "s" }
            );
            runner::reject_task(&self.ctx, &start, &reason).await;
            return;
        }
        self.write_status();
        let core = self.clone();
        let project_id = start.project_id.clone();
        let kind = start.kind;
        tokio::spawn(async move {
            let mut pending_messages: Vec<String> = Vec::new();
            // Wait for a free slot. The task is reported as queued meanwhile (Chalk keeps it and
            // counts no time), and it can still be cancelled or steered.
            let permit = match core.slots.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    core.log.info(&format!("Task {task_id} waits for another task on this computer to finish"));
                    core.emit(AgentEvent::TaskState {
                        task_id: task_id.clone(),
                        state: TaskState::Queued,
                        message: Some("Waiting for another task on this computer to finish.".to_string()),
                    });
                    let wait = core.slots.clone().acquire_owned();
                    tokio::pin!(wait);
                    let stopped = loop {
                        tokio::select! {
                            p = &mut wait => match p {
                                Ok(p) => break Ok(p),
                                Err(_) => break Err("The Chalk Desktop Agent stopped before this task could start. Nothing was changed."),
                            },
                            ctl = rx.recv() => match ctl {
                                Some(runner::TaskControl::Cancel) => break Err("Cancelled before it started. Nothing was changed."),
                                Some(runner::TaskControl::Shutdown) | None => {
                                    break Err("The Chalk Desktop Agent stopped before this task could start. Nothing was changed.")
                                }
                                Some(runner::TaskControl::Message(text)) => pending_messages.push(text),
                                Some(runner::TaskControl::Resolve { .. }) => {}
                            },
                        }
                    };
                    match stopped {
                        Ok(p) => p,
                        Err(reason) => {
                            runner::reject_task(&core.ctx, &start, reason).await;
                            guard(&core.running).remove(&task_id);
                            core.write_status();
                            return;
                        }
                    }
                }
            };
            let ctx = core.ctx.clone();
            let task = tokio::spawn(async move {
                let outcome = runner::run_task_with_control_and_messages(&ctx, start, rx, pending_messages).await;
                drop(permit);
                outcome
            });
            match task.await {
                Ok(outcome) => core.log.info(&format!("Task {task_id} ended: {:?}", outcome.state)),
                Err(e) => core.task_crashed(&task_id, &project_id, kind, &e.to_string()),
            }
            guard(&core.running).remove(&task_id);
            guard(&core.mirror).dirty.insert(project_id);
            core.write_status();
        });
    }

    /// Continue an ended task on this computer with a new message from the person. It uses the
    /// task's existing meta, session id and kept worktree, and reports as a new turn of the same
    /// task (sequence numbers continue through the outbox).
    async fn continue_task(self: &Arc<Self>, command_id: &str, cont: ContinueTask) {
        let task_id = cont.task_id.clone();
        if !is_valid_id(&task_id) || !is_valid_id(&cont.project_id) {
            return self.reject(command_id, "The task or project id is not valid.");
        }
        if guard(&self.running).contains_key(&task_id) {
            return self.reject(command_id, "That task is already running on this computer.");
        }
        let known = matches!(runner::TaskMeta::load(&self.ctx.dev, &task_id), Ok(Some(m)) if m.project_id == cont.project_id);
        if !known {
            return self.reject(command_id, "This computer has no record of that task, so it could not be continued.");
        }
        let (handle, mut rx) = task_channel();
        let max_running = self.config.max_concurrent_tasks.max(1) as usize;
        let busy = {
            let mut running = guard(&self.running);
            if running.len() >= max_running + self.config.max_waiting_tasks as usize {
                Some(running.len().min(max_running))
            } else {
                running.insert(task_id.clone(), Running { handle, project_id: cont.project_id.clone() });
                None
            }
        };
        if let Some(n) = busy {
            let reason = format!(
                "This computer is already running {n} task{} and has as many more waiting as it takes. Try again when one has finished.",
                if n == 1 { "" } else { "s" }
            );
            let start = continue_as_start(&cont);
            runner::reject_task(&self.ctx, &start, &reason).await;
            return;
        }
        self.write_status();
        let core = self.clone();
        let project_id = cont.project_id.clone();
        let kind = cont.kind;
        tokio::spawn(async move {
            let mut pending_messages: Vec<String> = Vec::new();
            let permit = match core.slots.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    core.log.info(&format!("Continued task {task_id} waits for another task on this computer to finish"));
                    core.emit(AgentEvent::TaskState {
                        task_id: task_id.clone(),
                        state: TaskState::Queued,
                        message: Some("Waiting for another task on this computer to finish.".to_string()),
                    });
                    let wait = core.slots.clone().acquire_owned();
                    tokio::pin!(wait);
                    let stopped = loop {
                        tokio::select! {
                            p = &mut wait => match p {
                                Ok(p) => break Ok(p),
                                Err(_) => break Err("The Chalk Desktop Agent stopped before this task could continue. Nothing was lost."),
                            },
                            ctl = rx.recv() => match ctl {
                                Some(runner::TaskControl::Cancel) => break Err("Cancelled before it continued. Earlier work was kept."),
                                Some(runner::TaskControl::Shutdown) | None => {
                                    break Err("The Chalk Desktop Agent stopped before this task could continue. Nothing was lost.")
                                }
                                Some(runner::TaskControl::Message(text)) => pending_messages.push(text),
                                Some(runner::TaskControl::Resolve { .. }) => {}
                            },
                        }
                    };
                    match stopped {
                        Ok(p) => p,
                        Err(reason) => {
                            let start = continue_as_start(&cont);
                            runner::reject_task(&core.ctx, &start, reason).await;
                            guard(&core.running).remove(&task_id);
                            core.write_status();
                            return;
                        }
                    }
                }
            };
            // Inject messages that arrived while waiting for a slot by wrapping the control
            // receiver: they become initial steering messages for the runner.
            let ctx = core.ctx.clone();
            let task = tokio::spawn(async move {
                let outcome = if pending_messages.is_empty() {
                    runner::continue_task_with_control(&ctx, cont, rx).await
                } else {
                    // Re-open the channel so the messages are delivered ahead of later ones.
                    let (tx2, rx2) = tokio::sync::mpsc::unbounded_channel();
                    for msg in pending_messages {
                        let _ = tx2.send(runner::TaskControl::Message(msg));
                    }
                    let forward = tokio::spawn(async move {
                        let mut rx = rx;
                        while let Some(ctl) = rx.recv().await {
                            if tx2.send(ctl).is_err() {
                                break;
                            }
                        }
                    });
                    let outcome = runner::continue_task_with_control(&ctx, cont, rx2).await;
                    forward.abort();
                    outcome
                };
                drop(permit);
                outcome
            });
            match task.await {
                Ok(outcome) => core.log.info(&format!("Task {task_id} ended: {:?}", outcome.state)),
                Err(e) => core.task_crashed(&task_id, &project_id, kind, &e.to_string()),
            }
            guard(&core.running).remove(&task_id);
            guard(&core.mirror).dirty.insert(project_id);
            core.write_status();
        });
    }

    /// The runner itself panicked: say so instead of leaving the task spinning in the cloud.
    fn task_crashed(&self, task_id: &str, project_id: &str, kind: TaskKind, why: &str) {
        self.log.info(&format!("Task {task_id} stopped because of an internal error: {why}"));
        let message = "The Chalk Desktop Agent hit an internal error while running this task. The work so far is kept on your computer.".to_string();
        self.emit(AgentEvent::TaskState { task_id: task_id.to_string(), state: TaskState::Failed, message: Some(message.clone()) });
        self.emit(AgentEvent::Finished {
            task_id: task_id.to_string(),
            outcome: Box::new(Outcome {
                state: TaskState::Failed,
                summary: message.clone(),
                error: Some(message),
                verification: None,
                changed_files: Vec::new(),
                diff: None,
                commands_run: 0,
                duration_secs: 0,
                branch: None,
                head_before: None,
                head_after: None,
            }),
        });
        if let Ok(Some(mut meta)) = runner::TaskMeta::load(&self.ctx.dev, task_id) {
            meta.state = TaskState::Failed;
            let _ = meta.save(&self.ctx.dev);
        }
        let _ = (project_id, kind);
    }

    async fn refresh_project(self: &Arc<Self>, command_id: &str, project_id: &str) {
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            if reg.get(project_id).is_none() {
                None
            } else {
                Some(reg.refresh(project_id).await)
            }
        };
        match result {
            None => self.reject(command_id, "That project is not connected on this computer."),
            Some(Err(e)) => self.reject(command_id, format!("The project could not be refreshed: {e}")),
            Some(Ok(RefreshOutcome::Unavailable(_))) | Some(Ok(RefreshOutcome::Refreshed { .. })) => {}
        }
        self.mirror_project(project_id).await;
    }

    async fn discover(self: &Arc<Self>, command_id: &str) {
        let authorized = match AuthorizedRoots::load(&self.ctx.dev) {
            Ok(a) => a,
            Err(e) => return self.reject(command_id, format!("The list of folders for finding projects could not be read: {e}")),
        };
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            reg.discover(&authorized, &[], &self.config.discovery).await
        };
        match result {
            // The envelope's `at` is the time the scan finished.
            Ok(found) => self.emit(AgentEvent::DiscoveryResult { candidates: found.candidates }),
            Err(e) => self.reject(command_id, e.to_string()),
        }
    }

    async fn connect_discovered(self: &Arc<Self>, command_id: &str, candidate_id: &str) {
        let authorized = AuthorizedRoots::load(&self.ctx.dev).unwrap_or_default();
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            reg.connect_candidate(candidate_id, &authorized).await
        };
        match result {
            Ok(outcome) => {
                let id = outcome.id().to_string();
                self.mirror_project(&id).await;
            }
            Err(e) => self.reject(command_id, e.to_string()),
        }
    }

    async fn relocate(self: &Arc<Self>, command_id: &str, project_id: &str, candidate_id: &str) {
        let authorized = AuthorizedRoots::load(&self.ctx.dev).unwrap_or_default();
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            if reg.get(project_id).is_none() {
                Err("That project is not connected on this computer.".to_string())
            } else {
                reg.relocate_to_candidate(project_id, candidate_id, &authorized).await.map_err(|e| e.to_string())
            }
        };
        match result {
            Ok(()) => self.mirror_project(project_id).await,
            Err(e) => self.reject(command_id, e),
        }
    }

    async fn disconnect(self: &Arc<Self>, command_id: &str, project_id: &str) {
        if guard(&self.running).values().any(|r| r.project_id == project_id) {
            return self.reject(command_id, "A task is still running in that project. Wait for it to finish or cancel it first.");
        }
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            reg.disconnect(project_id)
        };
        match result {
            Ok(_) => {
                guard(&self.mirror).last.remove(project_id);
                self.emit(AgentEvent::ProjectRemoved { project_id: project_id.to_string() });
            }
            Err(RegistryError::NotFound(_)) => self.reject(command_id, "That project is not connected on this computer."),
            Err(e) => self.reject(command_id, format!("The project could not be disconnected: {e}")),
        }
    }

    async fn set_grant(self: &Arc<Self>, command_id: &str, project_id: &str, capability: chalk_protocol::Capability, mode: chalk_protocol::GrantMode) {
        use crate::policy::TightenOutcome;
        let result = {
            let mut reg = self.ctx.registry.lock().await;
            reg.tighten_grant(project_id, capability, mode)
        };
        match result {
            Ok(TightenOutcome::Applied { from, to }) => {
                self.log.info(&format!("Permission \"{}\" for a project went from {from:?} to {to:?} (asked by Chalk Cloud)", capability.id()));
            }
            Ok(TightenOutcome::NoChange) => {}
            Ok(TightenOutcome::IgnoredWidening { current, requested }) => {
                let text = format!(
                    "Chalk Cloud asked to change \"{}\" from {current:?} to {requested:?}. The cloud can only make permissions stricter, so nothing changed. To allow more, change it on this computer with `chalk-agent grants set`.",
                    capability.describe().0
                );
                self.log.info(&text);
                self.emit(AgentEvent::Notice { text });
            }
            Err(RegistryError::NotFound(_)) => return self.reject(command_id, "That project is not connected on this computer."),
            Err(e) => return self.reject(command_id, format!("The permission could not be changed: {e}")),
        }
        // Whatever happened, the cloud's copy now matches the real grants.
        self.mirror_project(project_id).await;
    }
}

// ───────────────────────────── project mirror ─────────────────────────────

impl Core {
    /// Send the project's current report if it differs from what the cloud last heard.
    async fn mirror_project(&self, project_id: &str) {
        let report = self.ctx.registry.lock().await.report(project_id);
        let Some(report) = report else { return };
        let json = report_json(&report);
        {
            let mut m = guard(&self.mirror);
            if m.last.get(project_id) == Some(&json) {
                return;
            }
            m.last.insert(project_id.to_string(), json);
        }
        self.emit(AgentEvent::ProjectUpdated { project: Box::new(report) });
    }

    /// One pass over the registry: reload what the CLI changed, re-check projects that changed on
    /// disk, and report every difference (new, changed or removed projects).
    async fn mirror_tick(&self) {
        self.ctx.registry.sync().await;
        let dirty: Vec<String> = std::mem::take(&mut guard(&self.mirror).dirty).into_iter().collect();
        for id in dirty {
            let mut reg = self.ctx.registry.lock().await;
            if reg.get(&id).is_some() {
                let _ = reg.check_freshness(&id).await;
            }
        }
        let reports = self.ctx.registry.lock().await.reports();
        let mut updates: Vec<ProjectReport> = Vec::new();
        let mut removed: Vec<String> = Vec::new();
        {
            let mut m = guard(&self.mirror);
            let present: BTreeSet<&str> = reports.iter().map(|r| r.id.as_str()).collect();
            let gone: Vec<String> = m.last.keys().filter(|k| !present.contains(k.as_str())).cloned().collect();
            for id in gone {
                m.last.remove(&id);
                removed.push(id);
            }
            for r in reports {
                let json = report_json(&r);
                if m.last.get(&r.id) != Some(&json) {
                    m.last.insert(r.id.clone(), json);
                    updates.push(r);
                }
            }
        }
        for project_id in removed {
            self.emit(AgentEvent::ProjectRemoved { project_id });
        }
        for project in updates {
            self.emit(AgentEvent::ProjectUpdated { project: Box::new(project) });
        }
    }

    /// Watch connected projects and keep the mirror fresh. Runs for the life of the daemon.
    async fn mirror_loop(self: &Arc<Self>) {
        let (tx, mut changes) = mpsc::channel::<ChangeSet>(256);
        let mut watcher = Watcher::new(tx);
        let mut watched: BTreeSet<String> = BTreeSet::new();
        let mut tick = tokio::time::interval(self.config.mirror_tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_sweep = Instant::now();
        loop {
            tokio::select! {
                change = changes.recv() => {
                    if let Some(c) = change {
                        guard(&self.mirror).dirty.insert(c.project_id);
                    }
                }
                _ = tick.tick() => {
                    if self.config.watch {
                        self.sync_watchers(&mut watcher, &mut watched).await;
                    }
                    if last_sweep.elapsed() >= self.config.mirror_interval {
                        last_sweep = Instant::now();
                        let ids: Vec<String> = self.ctx.registry.lock().await.list().iter().map(|p| p.id.clone()).collect();
                        guard(&self.mirror).dirty.extend(ids);
                    }
                    self.mirror_tick().await;
                }
            }
        }
    }

    async fn sync_watchers(&self, watcher: &mut Watcher, watched: &mut BTreeSet<String>) {
        let projects: Vec<(String, PathBuf, Freshness)> =
            self.ctx.registry.lock().await.list().iter().map(|p| (p.id.clone(), p.path.clone(), p.freshness)).collect();
        let present: BTreeSet<&str> = projects.iter().map(|(id, _, _)| id.as_str()).collect();
        for id in watched.clone() {
            let keep = projects.iter().any(|(pid, _, f)| *pid == id && *f != Freshness::Unavailable);
            if !keep || !present.contains(id.as_str()) {
                watcher.stop(&id);
                watched.remove(&id);
            }
        }
        for (id, path, freshness) in &projects {
            if *freshness == Freshness::Unavailable || watched.contains(id) {
                continue;
            }
            match watcher.start(id, path) {
                Ok(mode) => {
                    self.log.info(&format!("Watching a project for changes ({mode:?})"));
                    watched.insert(id.clone());
                }
                Err(e) => self.log.info(&format!("Could not watch a project: {e}")),
            }
        }
    }

    /// Tell every running task to stop and wait for them to report.
    async fn stop_tasks(&self) {
        let handles: Vec<TaskHandle> = guard(&self.running).values().map(|r| r.handle.clone()).collect();
        if handles.is_empty() {
            return;
        }
        self.log.info(&format!("Stopping {} running task(s)", handles.len()));
        for h in &handles {
            h.shutdown();
        }
        let deadline = Instant::now() + self.config.shutdown_task_wait;
        while !guard(&self.running).is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let left = guard(&self.running).len();
        if left > 0 {
            self.log.info(&format!("{left} task(s) did not stop in time; they will be reported as interrupted on the next start"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_formatted_in_utc() {
        assert_eq!(format_time(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_time(1_700_000_000), "2023-11-14 22:13:20Z");
        assert_eq!(format_time(951_782_400), "2000-02-29 00:00:00Z");
    }

    #[test]
    fn only_one_agent_can_hold_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = DevDir::open(tmp.path().join("dev")).unwrap();
        assert!(running_pid(&dev).is_none());
        let first = DaemonLock::acquire(&dev).unwrap();
        assert_eq!(running_pid(&dev), Some(std::process::id()));
        match DaemonLock::acquire(&dev) {
            Err(DaemonError::AlreadyRunning(pid)) => assert_eq!(pid, Some(std::process::id())),
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("a second agent got the lock"),
        }
        drop(first);
        assert!(running_pid(&dev).is_none());
        assert!(DaemonLock::acquire(&dev).is_ok());
    }
}
