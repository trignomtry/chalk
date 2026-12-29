//! # Chalk Native: the in-process coding engine
//!
//! A coding agent in the shape of OpenCode's Build agent, running inside `chalk-agent` itself:
//!
//! | module | what it does |
//! |---|---|
//! | [`agent`] | the loop: model step, tool calls, and deciding when the work is really finished |
//! | [`model`] | one streaming model call that is either complete or says why not |
//! | [`compaction`] | keeps long conversations inside the limits without losing the thread |
//! | [`prompt`] | the instructions, the environment, the project's `AGENTS.md`/`CLAUDE.md` |
//! | [`shell_env`] | the person's own shell environment, without secrets |
//! | [`tools`] | read, glob, grep, edit, write, patch, shell, web, to-dos, questions, helpers, skills |
//!
//! The engine never decides policy: what needs a decision goes to the runner as a permission
//! request. The task token stays in memory; it is never written to disk or given to a command, and
//! it is redacted from everything the engine emits or logs. The conversation is saved under
//! `<engine_home>/sessions/` (mode 0600) so a task can be continued later, also after a restart.

mod agent;
mod compaction;
mod message;
mod model;
mod prompt;
mod shell_env;
mod tools;
pub(crate) mod util;

use crate::policy::PathGuard;
use chalk_protocol::{ApprovalField, EngineInfo, LlmEndpoint, PlanStep, TaskKind};
use message::{Conversation, Message};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::{BoxFuture, CodingEngine, EngineError, EngineEvent, EngineRunSpec, EngineSession, PermissionKind, PermissionRequest};

/// Stable engine id reported to the cloud.
pub const ENGINE_ID: &str = "native";
const EVENT_BUFFER: usize = 2048;
const SUMMARY_MAX_CHARS: usize = 12_000;

/// Tunables for the native engine. Defaults are for real tasks; tests shorten the timers.
#[derive(Debug, Clone)]
pub struct NativeOptions {
    /// A model call that sends nothing for this long is given up and made again.
    pub stall_timeout: Duration,
    /// How often a stalled model call is made again before the turn fails.
    pub max_stall_retries: u32,
    /// Retries after a transient model error (429, 408, 5xx, a connection error, an interrupted
    /// stream or an empty answer), with backoff and jitter, honouring `Retry-After`.
    pub max_model_retries: u32,
    /// Largest request body the model service takes. Chalk's proxy allows 4 MB, but web servers in
    /// front of it commonly stop at 1 MB, so the default stays below that.
    pub max_request_bytes: usize,
    /// How long a shell command runs in the foreground when the model names no time. After that it
    /// continues in the background and the model is told when it ends.
    pub shell_foreground: Duration,
    /// How long a finished answer waits for commands that moved to the background.
    pub background_wait: Duration,
    /// Extra environment variables for shell commands (and only shell commands).
    pub extra_env: Vec<(String, String)>,
}

impl Default for NativeOptions {
    fn default() -> Self {
        Self {
            stall_timeout: Duration::from_secs(5 * 60),
            max_stall_retries: 2,
            max_model_retries: 20,
            max_request_bytes: 900_000,
            shell_foreground: Duration::from_secs(2 * 60),
            background_wait: Duration::from_secs(15 * 60),
            extra_env: Vec::new(),
        }
    }
}

/// The native implementation of [`CodingEngine`].
#[derive(Debug, Clone, Default)]
pub struct NativeEngine {
    opts: NativeOptions,
}

impl NativeEngine {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_options(opts: NativeOptions) -> Self {
        Self { opts }
    }
    pub fn options(&self) -> &NativeOptions {
        &self.opts
    }
    /// [`CodingEngine::start`] returning the concrete session (useful in tests).
    pub async fn start_session(&self, spec: EngineRunSpec) -> Result<NativeSession, EngineError> {
        start_session(self.opts.clone(), spec).await
    }
}

impl CodingEngine for NativeEngine {
    fn id(&self) -> &'static str {
        ENGINE_ID
    }
    fn info(&self) -> BoxFuture<'_, EngineInfo> {
        let info = EngineInfo {
            id: ENGINE_ID.into(),
            name: "Chalk Native".into(),
            version: Some(crate::VERSION.into()),
            available: true,
            note: None,
        };
        Box::pin(async move { info })
    }
    fn start(&self, spec: EngineRunSpec) -> BoxFuture<'_, Result<Box<dyn EngineSession>, EngineError>> {
        let opts = self.opts.clone();
        Box::pin(async move {
            let session = start_session(opts, spec).await?;
            Ok(Box::new(session) as Box<dyn EngineSession>)
        })
    }
}

#[derive(Serialize, Deserialize)]
struct SavedSession {
    id: String,
    #[serde(flatten)]
    conversation: Conversation,
    #[serde(default)]
    usage_input: u64,
    #[serde(default)]
    usage_output: u64,
}

// ───────────────────────────── controls and shared state ─────────────────────────────

enum Control {
    Message(String),
    Interrupt,
    Shutdown,
}

#[derive(Debug, Clone)]
struct PermReply {
    allow: bool,
    message: Option<String>,
}

/// Shared state of one running session.
pub(crate) struct Inner {
    pub(crate) opts: NativeOptions,
    pub(crate) llm: LlmEndpoint,
    pub(crate) project_root: PathBuf,
    pub(crate) engine_home: PathBuf,
    pub(crate) guard: PathGuard,
    pub(crate) session_id: String,
    pub(crate) allow_edit: bool,
    pub(crate) deny_paths: Vec<String>,
    pub(crate) context_window: usize,
    pub(crate) client: reqwest::Client,
    pub(crate) shell: shell_env::Shell,
    pub(crate) model_slots: tokio::sync::Semaphore,
    /// The model service refused the reasoning fields once, so they are left out.
    pub(crate) plain_requests: AtomicBool,
    /// Instruction files the model already has.
    pub(crate) instructions_seen: Mutex<HashSet<PathBuf>>,
    /// Files the model has seen, and what they looked like then.
    pub(crate) files_seen: Mutex<HashMap<PathBuf, tools::Stamp>>,
    /// Folders outside the project the runner allowed reading in.
    pub(crate) allowed_dirs: Mutex<Vec<PathBuf>>,
    pub(crate) jobs: tools::Jobs,
    pub(crate) plan: Mutex<Vec<PlanStep>>,
    pub(crate) plan_touched: AtomicBool,
    conversation: Arc<Mutex<Conversation>>,
    steering: Mutex<VecDeque<String>>,
    notices: Mutex<VecDeque<String>>,
    usage: Mutex<(u64, u64)>,
    tx: Mutex<Option<mpsc::Sender<EngineEvent>>>,
    secrets: Vec<String>,
    log_path: PathBuf,
    session_path: PathBuf,
    pending_perms: Mutex<HashMap<String, oneshot::Sender<PermReply>>>,
    pending_questions: Mutex<HashMap<String, oneshot::Sender<Option<Value>>>>,
    shut: AtomicBool,
    active_turn: AtomicBool,
    closed_tx: watch::Sender<bool>,
    control_tx: mpsc::UnboundedSender<Control>,
}

impl Inner {
    pub(crate) fn stopping(&self) -> bool {
        self.shut.load(Ordering::SeqCst)
    }

    pub(crate) fn redact(&self, s: &str) -> String {
        let mut out = s.to_string();
        for secret in &self.secrets {
            if secret.len() >= 6 && out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "[redacted]");
            }
        }
        out
    }

    pub(crate) fn log(&self, line: &str) {
        use std::io::Write;
        let line = self.redact(line);
        let open = || {
            let mut opts = std::fs::OpenOptions::new();
            opts.append(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(&self.log_path)
        };
        if let Ok(mut f) = open() {
            let _ = writeln!(f, "[native {}] {}", now_ms(), line);
        }
    }

    pub(crate) async fn emit(&self, ev: EngineEvent) -> bool {
        let ev = self.sanitize(ev);
        let sender = match self.tx.lock() {
            Ok(g) => g.clone(),
            Err(_) => None,
        };
        let Some(tx) = sender else { return false };
        if tx.send(ev).await.is_ok() {
            true
        } else {
            self.shut.store(true, Ordering::SeqCst);
            false
        }
    }

    fn sanitize(&self, ev: EngineEvent) -> EngineEvent {
        let r = |s: String| self.redact(&s);
        match ev {
            EngineEvent::Text { text } => EngineEvent::Text { text: r(text) },
            EngineEvent::ToolStarted { id, tool, title, paths, command } => EngineEvent::ToolStarted {
                id,
                tool,
                title: r(title),
                paths,
                command: command.map(r),
            },
            EngineEvent::ToolFinished { id, ok, detail } => EngineEvent::ToolFinished { id, ok, detail: detail.map(r) },
            EngineEvent::CommandFinished { command, exit_code } => EngineEvent::CommandFinished { command: r(command), exit_code },
            EngineEvent::Permission(mut p) => {
                p.title = r(p.title);
                p.command = p.command.map(r);
                EngineEvent::Permission(p)
            }
            EngineEvent::Question { id, title, fields } => EngineEvent::Question { id, title: r(title), fields },
            EngineEvent::Retry { attempt, max_attempts, reason, wait_secs } => {
                EngineEvent::Retry { attempt, max_attempts, reason: r(reason), wait_secs }
            }
            EngineEvent::Finished { summary } => EngineEvent::Finished { summary: r(summary) },
            EngineEvent::Failed { error } => EngineEvent::Failed { error: r(error) },
            other => other,
        }
    }

    fn close_tx(&self) {
        if let Ok(mut g) = self.tx.lock() {
            *g = None;
        }
    }

    /// Show the person a step that is not a tool call.
    pub(crate) async fn note(&self, title: &str) {
        let id = format!("note_{}", crate::util::random_hex(4));
        self.emit(EngineEvent::ToolStarted { id: id.clone(), tool: "compact".into(), title: title.into(), paths: Vec::new(), command: None }).await;
        self.emit(EngineEvent::ToolFinished { id, ok: true, detail: None }).await;
    }

    pub(crate) fn add_usage(&self, input: u64, output: u64) -> (u64, u64) {
        let mut u = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        u.0 = u.0.saturating_add(input);
        u.1 = u.1.saturating_add(output);
        *u
    }

    pub(crate) fn push_notice(&self, text: String) {
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).push_back(text);
    }

    pub(crate) fn take_notices(&self) -> Vec<String> {
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
    }

    pub(crate) fn no_notices(&self) -> bool {
        self.notices.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    fn push_steer(&self, text: String) {
        self.steering.lock().unwrap_or_else(|e| e.into_inner()).push_back(text);
    }

    pub(crate) fn take_steering(&self) -> Vec<String> {
        self.steering.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect()
    }

    pub(crate) fn persist(&self) {
        let conversation = compaction::lock(&self.conversation).clone();
        let (usage_input, usage_output) = *self.usage.lock().unwrap_or_else(|e| e.into_inner());
        let saved = SavedSession { id: self.session_id.clone(), conversation, usage_input, usage_output };
        let Ok(bytes) = serde_json::to_vec(&saved) else { return };
        if let Some(parent) = self.session_path.parent() {
            let _ = private_dir(parent);
        }
        let tmp = self.session_path.with_extension("json.tmp");
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        let written = opts.open(&tmp).and_then(|mut f| f.write_all(&bytes)).and_then(|()| std::fs::rename(&tmp, &self.session_path));
        if let Err(e) = written {
            self.log(&format!("the session could not be saved: {e}"));
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn clear_pending(&self) {
        self.pending_perms.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.pending_questions.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Ask the runner for permission and wait for its answer. Waits do not count as a stall.
    pub(crate) async fn request_permission(
        self: &Arc<Self>,
        kind: PermissionKind,
        title: String,
        command: Option<String>,
        paths: Vec<String>,
    ) -> Result<(), String> {
        if self.shut.load(Ordering::SeqCst) {
            return Err("The task is stopping.".into());
        }
        let id = format!("perm_{}", crate::util::random_hex(8));
        let (tx, rx) = oneshot::channel();
        self.pending_perms.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        struct Guard {
            inner: Arc<Inner>,
            id: String,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                self.inner.pending_perms.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
            }
        }
        let _guard = Guard { inner: self.clone(), id: id.clone() };
        let ok = self
            .emit(EngineEvent::Permission(PermissionRequest {
                id,
                kind,
                title,
                command,
                paths,
            }))
            .await;
        if !ok {
            return Err("The task is stopping.".into());
        }
        match rx.await {
            Ok(reply) if reply.allow => {
                        Ok(())
            }
            Ok(reply) => {
                        Err(reply.message.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| "Permission denied".into()))
            }
            Err(_) => Err("The task is stopping.".into()),
        }
    }

    pub(crate) async fn ask_question(self: &Arc<Self>, title: String, fields: Vec<ApprovalField>) -> Option<Value> {
        if self.shut.load(Ordering::SeqCst) {
            return None;
        }
        let id = format!("q_{}", crate::util::random_hex(8));
        let (tx, rx) = oneshot::channel();
        self.pending_questions.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        struct Guard {
            inner: Arc<Inner>,
            id: String,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                self.inner.pending_questions.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
            }
        }
        let _guard = Guard { inner: self.clone(), id: id.clone() };
        if !self.emit(EngineEvent::Question { id, title, fields }).await {
            return None;
        }
        let answer = rx.await.ok().flatten();
        answer
    }
}

// ───────────────────────────── session ─────────────────────────────

/// One native coding session. Dropping it stops the turn and kills every shell process group.
pub struct NativeSession {
    inner: Arc<Inner>,
    events: Option<mpsc::Receiver<EngineEvent>>,
    worker: Option<JoinHandle<()>>,
}

impl NativeSession {
    pub fn session_id(&self) -> &str {
        &self.inner.session_id
    }
    pub fn log_file(&self) -> &Path {
        &self.inner.log_path
    }
    pub fn session_file(&self) -> &Path {
        &self.inner.session_path
    }
    pub fn active_shell_groups(&self) -> Vec<i32> {
        self.inner.jobs.groups()
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        self.inner.shut.store(true, Ordering::SeqCst);
        self.inner.clear_pending();
        let _ = self.inner.control_tx.send(Control::Shutdown);
        self.inner.jobs.kill_all();
        self.inner.close_tx();
        let _ = self.inner.closed_tx.send(true);
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

impl EngineSession for NativeSession {
    fn take_events(&mut self) -> Option<mpsc::Receiver<EngineEvent>> {
        self.events.take()
    }

    fn reply_permission(&self, id: &str, allow: bool, message: Option<&str>) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let id = id.to_string();
        let message = message.map(str::to_string);
        Box::pin(async move {
            let sender = inner.pending_perms.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            match sender {
                Some(tx) => {
                    let _ = tx.send(PermReply { allow, message });
                    Ok(())
                }
                None => Err(EngineError("that permission request is no longer pending".into())),
            }
        })
    }

    fn reply_question(&self, id: &str, answer: Option<Value>) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let id = id.to_string();
        Box::pin(async move {
            let sender = inner.pending_questions.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            match sender {
                Some(tx) => {
                    let _ = tx.send(answer);
                    Ok(())
                }
                None => Err(EngineError("that question is no longer pending".into())),
            }
        })
    }

    fn send_message(&self, text: &str) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let text = text.to_string();
        Box::pin(async move {
            if inner.shut.load(Ordering::SeqCst) {
                return Err(EngineError("the coding assistant is not running".into()));
            }
            inner
                .control_tx
                .send(Control::Message(text))
                .map_err(|_| EngineError("the coding assistant is not running".into()))
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, ()> {
        let inner = self.inner.clone();
        Box::pin(async move {
            if inner.active_turn.load(Ordering::SeqCst) {
                let _ = inner.control_tx.send(Control::Interrupt);
            }
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        let inner = self.inner.clone();
        Box::pin(async move { shutdown_inner(&inner).await })
    }

    fn stop_background(&self) -> BoxFuture<'_, usize> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let n = inner.jobs.stop_all().await;
            if n > 0 {
                inner.log(&format!("stopped {n} leftover shell process group(s)"));
            }
            n
        })
    }

    fn session_id(&self) -> Option<String> {
        Some(self.inner.session_id.clone())
    }
}

async fn shutdown_inner(inner: &Arc<Inner>) {
    let first = !inner.shut.swap(true, Ordering::SeqCst);
    inner.clear_pending();
    let _ = inner.control_tx.send(Control::Shutdown);
    let groups = inner.jobs.groups();
    for g in &groups {
        if util::group_alive(*g) {
            util::killpg(*g, util::SIGTERM);
        }
    }
    if first {
        let mut rx = inner.closed_tx.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !*rx.borrow() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            if tokio::time::timeout(remaining, rx.changed()).await.is_err() {
                break;
            }
        }
    }
    for g in &groups {
        if util::group_alive(*g) {
            util::killpg(*g, util::SIGKILL);
        }
    }
    inner.close_tx();
    let _ = inner.closed_tx.send(true);
}

async fn finalize_worker(inner: &Arc<Inner>) {
    inner.clear_pending();
    inner.close_tx();
    let _ = inner.closed_tx.send(true);
}

// ───────────────────────────── start ─────────────────────────────

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn prune_logs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.into_iter().skip(20) {
        let _ = std::fs::remove_file(p);
    }
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// One pooled HTTP/2 client shared by every session: repeated tasks reuse the warm TLS
/// connection to Chalk's proxy instead of rebuilding the pool per task.
fn shared_http_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(5))
                .pool_idle_timeout(Duration::from_secs(60))
                .pool_max_idle_per_host(8)
                .tcp_keepalive(Duration::from_secs(30))
                .http2_keep_alive_interval(Some(Duration::from_secs(20)))
                .http2_keep_alive_timeout(Duration::from_secs(10))
                .http2_keep_alive_while_idle(true)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

async fn start_session(opts: NativeOptions, spec: EngineRunSpec) -> Result<NativeSession, EngineError> {
    let err = EngineError;
    if !spec.project_root.is_dir() {
        return Err(err(format!("The project folder {} does not exist.", spec.project_root.display())));
    }
    let base = spec.llm.base_url.trim_end_matches('/').to_string();
    if !(base.starts_with("https://") || base.starts_with("http://")) || !base.ends_with("/v1") {
        return Err(err("The model endpoint must be an http(s) URL ending in /v1.".into()));
    }
    if spec.llm.api_key.trim().is_empty() || spec.llm.model.trim().is_empty() {
        return Err(err("The model endpoint is missing its token or model alias.".into()));
    }
    let guard = match PathGuard::new(&spec.project_root) {
        Ok(g) => g,
        Err(e) => return Err(err(format!("The project folder can't be used: {e}"))),
    };
    let home = spec.engine_home.clone();
    for sub in ["", "logs", "sessions", "tmp"] {
        private_dir(&home.join(sub)).map_err(|e| err(format!("Cannot prepare the engine directory {}: {e}", home.join(sub).display())))?;
    }
    prune_logs(&home.join("logs"));

    let client = shared_http_client();

    // Resume an earlier session when asked and its saved conversation exists.
    let mut loaded: Option<SavedSession> = None;
    if let Some(prev) = spec.resume_session.as_deref().filter(|s| valid_session_id(s)) {
        let path = home.join("sessions").join(format!("{prev}.json"));
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(saved) = serde_json::from_slice::<SavedSession>(&bytes)
            && saved.id == prev
            && !saved.conversation.messages.is_empty()
        {
            loaded = Some(saved);
        }
    }
    let (session_id, conversation, usage) = match loaded {
        Some(saved) => (saved.id, saved.conversation, (saved.usage_input, saved.usage_output)),
        None => (format!("ses_{}", crate::util::random_hex(12)), Conversation::new(String::new()), (0, 0)),
    };
    let log_path = home.join("logs").join(format!("native-{session_id}.log"));
    let session_path = home.join("sessions").join(format!("{session_id}.json"));

    let (tx, rx) = mpsc::channel::<EngineEvent>(EVENT_BUFFER);
    let _ = tx.try_send(EngineEvent::Started { session_id: Some(session_id.clone()) });
    let (control_tx, control_rx) = mpsc::unbounded_channel::<Control>();
    let (closed_tx, _closed_rx) = watch::channel(false);
    let context_window = spec.llm.context_window.unwrap_or(128_000).max(4_096) as usize;
    let inner = Arc::new(Inner {
        opts,
        llm: spec.llm.clone(),
        project_root: spec.project_root.clone(),
        engine_home: home,
        guard,
        session_id: session_id.clone(),
        allow_edit: spec.allow_edit && spec.kind == TaskKind::Edit,
        deny_paths: spec.deny_paths.clone(),
        context_window,
        client,
        shell: shell_env::detect(),
        model_slots: tokio::sync::Semaphore::new(3),
        plain_requests: AtomicBool::new(false),
        instructions_seen: Mutex::new(HashSet::new()),
        files_seen: Mutex::new(HashMap::new()),
        allowed_dirs: Mutex::new(Vec::new()),
        jobs: tools::Jobs::default(),
        plan: Mutex::new(Vec::new()),
        plan_touched: AtomicBool::new(false),
        conversation: Arc::new(Mutex::new(conversation)),
        steering: Mutex::new(VecDeque::new()),
        notices: Mutex::new(VecDeque::new()),
        usage: Mutex::new(usage),
        tx: Mutex::new(Some(tx)),
        secrets: vec![spec.llm.api_key.trim().to_string()],
        log_path,
        session_path,
        pending_perms: Mutex::new(HashMap::new()),
        pending_questions: Mutex::new(HashMap::new()),
        shut: AtomicBool::new(false),
        active_turn: AtomicBool::new(false),
        closed_tx,
        control_tx,
    });
    // The system prompt is written anew for every start: the folder, the project's instructions and
    // Chalk itself may have changed since the conversation was saved.
    prepare_conversation(&mut compaction::lock(&inner.conversation), prompt::main_prompt(&inner, spec.kind));
    inner.log(&format!("session started (task {})", spec.task_id));
    let initial = Prompt { text: prompt::user_prompt(&spec), original: spec.instruction.trim().to_string() };
    let worker = tokio::spawn(worker_loop(inner.clone(), control_rx, initial));
    Ok(NativeSession { inner, events: Some(rx), worker: Some(worker) })
}

fn prepare_conversation(conv: &mut Conversation, system: String) {
    conv.repair();
    match conv.messages.first_mut() {
        Some(Message::System { content }) => *content = system,
        _ => conv.messages.insert(0, Message::System { content: system }),
    }
    if conv.requests.is_empty() {
        // Saved before requests were kept separately.
        conv.requests = conv
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::User { content } => Some(content.rsplit("# The person's request\n").next().unwrap_or(content).trim().to_string()),
                _ => None,
            })
            .collect();
    }
}

// ───────────────────────────── worker and turns ─────────────────────────────

/// A message that starts a turn: what the model reads, and the person's own words in it.
struct Prompt {
    text: String,
    original: String,
}

async fn worker_loop(inner: Arc<Inner>, mut rx: mpsc::UnboundedReceiver<Control>, initial: Prompt) {
    let mut pending: Option<Prompt> = Some(initial);
    loop {
        let prompt = if let Some(p) = pending.take() {
            p
        } else {
            loop {
                match rx.recv().await {
                    Some(Control::Message(t)) => {
                        if inner.shut.load(Ordering::SeqCst) {
                            finalize_worker(&inner).await;
                            return;
                        }
                        break Prompt { text: t.clone(), original: t };
                    }
                    Some(Control::Interrupt) => {}
                    Some(Control::Shutdown) | None => {
                        finalize_worker(&inner).await;
                        return;
                    }
                }
            }
        };
        if inner.shut.load(Ordering::SeqCst) {
            finalize_worker(&inner).await;
            return;
        }
        inner.active_turn.store(true, Ordering::SeqCst);
        let mut interrupted = false;
        let mut shutting_down = false;
        {
            let mut turn = Box::pin(run_turn(inner.clone(), prompt));
            loop {
                tokio::select! {
                    biased;
                    ctl = rx.recv() => match ctl {
                        Some(Control::Message(t)) => inner.push_steer(t),
                        Some(Control::Interrupt) => { interrupted = true; break; }
                        Some(Control::Shutdown) | None => { shutting_down = true; break; }
                    },
                    _ = &mut turn => break,
                }
            }
        }
        inner.active_turn.store(false, Ordering::SeqCst);
        if shutting_down {
            let _ = inner.emit(EngineEvent::Interrupted).await;
            finalize_worker(&inner).await;
            return;
        }
        if interrupted {
            inner.log("turn interrupted");
            let _ = inner.emit(EngineEvent::Interrupted).await;
            inner.persist();
            continue;
        }
        if inner.shut.load(Ordering::SeqCst) {
            finalize_worker(&inner).await;
            return;
        }
    }
}

async fn run_turn(inner: Arc<Inner>, prompt: Prompt) {
    compaction::lock(&inner.conversation).push_request(prompt.text, prompt.original);
    inner.plan_touched.store(false, Ordering::SeqCst);
    let conversation = inner.conversation.clone();
    let end = agent::run(&inner, &conversation, tools::ToolScope::main(inner.allow_edit)).await;
    inner.persist();
    match end {
        agent::End::Finished(text) => {
            let summary = util::clip_middle(text.trim(), SUMMARY_MAX_CHARS);
            inner.log(&format!("turn finished ({} chars)", summary.chars().count()));
            inner.emit(EngineEvent::Finished { summary }).await;
        }
        agent::End::Failed(error) => {
            inner.log(&format!("turn failed: {error}"));
            inner.emit(EngineEvent::Failed { error }).await;
        }
        agent::End::Stopped => {}
    }
}
