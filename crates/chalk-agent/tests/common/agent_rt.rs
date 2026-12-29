//! Test support for the agent runtime: a mock Chalk Cloud (axum, loopback only) with failure
//! injection, an in-memory event sink, and a runner harness around the scripted engine.
#![allow(dead_code)]

use super::{Tmp, git, init_repo_in, tmp, write};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chalk_agent::devdir::{Credentials, DevDir};
use chalk_agent::engine::CodingEngine;
use chalk_agent::engine::scripted::{ScriptedEngine, ScriptedHandle};
use chalk_agent::registry::{CommandKind, Registry};
use chalk_agent::runner::{EngineSet, RunnerConfig, RunnerContext, SharedRegistry, TaskHandle, run_task_with_control, task_channel};
use chalk_agent::transport::EventSink;
use chalk_agent::util::{new_id, now_unix};
use chalk_protocol::{
    AgentEvent, Approval, ClaimRequest, ClaimResponse, Command, CommandBatch, CommandEnvelope, EventAck, EventBatch, EventEnvelope, Hello,
    HelloResponse, LlmEndpoint, Outcome, PROTOCOL_VERSION, StartTask, TaskKind, TaskLimits, TaskState,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

// ───────────────────────────── polling ─────────────────────────────

/// Poll `cond` every 10 ms until it is true or `timeout` passes. Returns the last answer.
pub async fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return cond();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// [`wait_until`] that panics with `what` if the condition never holds.
pub async fn expect_within(timeout: Duration, what: &str, cond: impl FnMut() -> bool) {
    assert!(wait_until(timeout, cond).await, "timed out after {timeout:?} waiting for: {what}");
}

pub const LONG: Duration = Duration::from_secs(20);

// ───────────────────────────── mock cloud ─────────────────────────────

pub const GOOD_CODE: &str = "GOOD-CODE";
pub const DEVICE_TOKEN: &str = "dev-token-0123456789abcdef-SECRET";
pub const DEVICE_ID: &str = "dev_mock";

#[derive(Default)]
pub struct CloudState {
    pub claims: Vec<ClaimRequest>,
    pub hellos: Vec<Hello>,
    /// The `after` value of every command poll, in order.
    pub polls: Vec<u64>,
    /// Commands queued and not yet acknowledged.
    pub queue: Vec<CommandEnvelope>,
    /// Every command ever queued (for redelivery).
    pub history: Vec<CommandEnvelope>,
    pub next_seq: u64,
    /// Accepted events, in arrival order (task events de-duplicated by `(task, seq)`).
    pub events: Vec<EventEnvelope>,
    pub seen: HashSet<(String, u64)>,
    pub duplicates: usize,
    /// Number of `POST /events` requests, including failed ones.
    pub event_posts: usize,
    /// Bearer tokens seen, to check nothing leaks elsewhere.
    pub bearers: Vec<String>,
}

#[derive(Default)]
pub struct Faults {
    pub revoked: bool,
    /// `(code, message)`: every authenticated request answers 403.
    pub pro: Option<(String, String)>,
    /// Answer every `POST /events` with this status without storing anything.
    pub events_status: Option<u16>,
    /// Fail this many `POST /events` with 503 (before storing anything).
    pub fail_events: usize,
    /// Store this many `POST /events` batches but answer 500 (the ack is lost).
    pub lose_ack: usize,
    pub hello_status: Option<u16>,
    /// Answer 400 to an event batch containing a log with this text.
    pub poison_text: Option<String>,
}

pub struct CloudInner {
    pub state: Mutex<CloudState>,
    pub faults: Mutex<Faults>,
    pub notify: Notify,
    pub hold: Mutex<Duration>,
}

/// A mock Chalk Cloud listening on `127.0.0.1`.
pub struct MockCloud {
    pub inner: Arc<CloudInner>,
    pub port: u16,
    server: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

type Shared = Arc<CloudInner>;

fn json_error(status: u16, code: &str, message: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), Json(json!({ "error": message, "code": code }))).into_response()
}

fn check_auth(inner: &CloudInner, headers: &HeaderMap) -> Result<(), Response> {
    let token = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").to_string();
    inner.state.lock().unwrap().bearers.push(token.clone());
    let faults = inner.faults.lock().unwrap();
    if faults.revoked || token != DEVICE_TOKEN {
        return Err(json_error(401, "device_revoked", "This device was revoked."));
    }
    if let Some((code, message)) = &faults.pro {
        return Err(json_error(403, code, message));
    }
    Ok(())
}

async fn claim(State(s): State<Shared>, Json(req): Json<ClaimRequest>) -> Response {
    let ok = req.code == GOOD_CODE;
    s.state.lock().unwrap().claims.push(req.clone());
    if !ok {
        return json_error(400, "invalid_code", "That code is invalid or has expired.");
    }
    Json(ClaimResponse {
        device_id: DEVICE_ID.to_string(),
        token: DEVICE_TOKEN.to_string(),
        username: "tester".to_string(),
        poll_secs: 25,
        server_time: now_unix(),
    })
    .into_response()
}

async fn hello(State(s): State<Shared>, headers: HeaderMap, Json(h): Json<Hello>) -> Response {
    if let Err(r) = check_auth(&s, &headers) {
        return r;
    }
    if let Some(status) = s.faults.lock().unwrap().hello_status {
        return json_error(status, "hello_fault", "injected");
    }
    if h.protocol != PROTOCOL_VERSION {
        return json_error(426, "protocol_unsupported", "Please update the Chalk Desktop Agent.");
    }
    let latest = {
        let mut st = s.state.lock().unwrap();
        st.hellos.push(h);
        st.next_seq
    };
    s.notify.notify_waiters();
    Json(HelloResponse { device_id: DEVICE_ID.to_string(), poll_secs: 25, server_time: now_unix(), latest_command_seq: latest }).into_response()
}

#[derive(Deserialize)]
struct PollQuery {
    after: Option<u64>,
    wait: Option<u64>,
}

async fn commands(State(s): State<Shared>, headers: HeaderMap, Query(q): Query<PollQuery>) -> Response {
    if let Err(r) = check_auth(&s, &headers) {
        return r;
    }
    let after = q.after.unwrap_or(0);
    let wait = Duration::from_secs(q.wait.unwrap_or(0)).min(*s.hold.lock().unwrap());
    {
        let mut st = s.state.lock().unwrap();
        st.polls.push(after);
        st.queue.retain(|c| c.seq > after);
    }
    s.notify.notify_waiters();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let notified = s.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let batch: Vec<CommandEnvelope> = s.state.lock().unwrap().queue.iter().filter(|c| c.seq > after).cloned().collect();
        if !batch.is_empty() || tokio::time::Instant::now() >= deadline {
            return Json(CommandBatch { commands: batch, server_time: now_unix() }).into_response();
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => {}
        }
    }
}

async fn events(State(s): State<Shared>, headers: HeaderMap, Json(batch): Json<EventBatch>) -> Response {
    if let Err(r) = check_auth(&s, &headers) {
        return r;
    }
    s.state.lock().unwrap().event_posts += 1;
    {
        let mut f = s.faults.lock().unwrap();
        if let Some(status) = f.events_status {
            return json_error(status, "events_fault", "injected");
        }
        if f.fail_events > 0 {
            f.fail_events -= 1;
            return json_error(503, "unavailable", "injected outage");
        }
        if let Some(poison) = &f.poison_text
            && batch.events.iter().any(|e| matches!(&e.event, AgentEvent::Log { text, .. } if text.contains(poison.as_str())))
        {
            return json_error(400, "bad_event", "that event is not acceptable");
        }
    }
    let (accepted, duplicates) = {
        let mut st = s.state.lock().unwrap();
        let (mut accepted, mut duplicates) = (0, 0);
        for env in batch.events {
            let key = env.event.task_id().map(|t| (t.to_string(), env.seq));
            match key {
                Some(k) if !st.seen.insert(k.clone()) => duplicates += 1,
                _ => {
                    st.events.push(env);
                    accepted += 1;
                }
            }
        }
        st.duplicates += duplicates;
        (accepted, duplicates)
    };
    s.notify.notify_waiters();
    let mut f = s.faults.lock().unwrap();
    if f.lose_ack > 0 {
        f.lose_ack -= 1;
        return json_error(500, "ack_lost", "injected: stored, but the answer was lost");
    }
    Json(EventAck { accepted, duplicates }).into_response()
}

fn router(inner: Shared) -> Router {
    Router::new()
        .route("/api/agent/claim", post(claim))
        .route("/api/agent/hello", post(hello))
        .route("/api/agent/commands", get(commands))
        .route("/api/agent/events", post(events))
        .with_state(inner)
}

impl MockCloud {
    pub async fn start() -> MockCloud {
        Self::start_on(0, Arc::new(CloudInner {
            state: Mutex::new(CloudState::default()),
            faults: Mutex::new(Faults::default()),
            notify: Notify::new(),
            hold: Mutex::new(Duration::from_millis(250)),
        }))
        .await
    }

    async fn start_on(port: u16, inner: Arc<CloudInner>) -> MockCloud {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("bind a loopback port");
        let port = listener.local_addr().unwrap().port();
        let app = router(inner.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        MockCloud { inner, port, server: Mutex::new(Some(task)) }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Stop answering (connections are refused), keeping everything it has stored.
    pub fn stop(&self) {
        if let Some(t) = self.server.lock().unwrap().take() {
            t.abort();
        }
    }

    /// Listen again on the same port after [`stop`](Self::stop).
    pub async fn restart(&self) {
        self.stop();
        // The aborted listener may need a moment to let go of the port.
        for _ in 0..100 {
            if let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", self.port)).await {
                let app = router(self.inner.clone());
                let task = tokio::spawn(async move {
                    let _ = axum::serve(listener, app).await;
                });
                *self.server.lock().unwrap() = Some(task);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("could not listen on port {} again", self.port);
    }

    pub fn faults(&self) -> std::sync::MutexGuard<'_, Faults> {
        self.inner.faults.lock().unwrap()
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, CloudState> {
        self.inner.state.lock().unwrap()
    }

    /// Queue a command for the device and wake its long poll.
    pub fn push(&self, command: Command) -> CommandEnvelope {
        let env = {
            let mut st = self.state();
            st.next_seq += 1;
            let env = CommandEnvelope { seq: st.next_seq, id: format!("cmd_{}", st.next_seq), issued_at: now_unix(), command };
            st.queue.push(env.clone());
            st.history.push(env.clone());
            env
        };
        self.inner.notify.notify_waiters();
        env
    }

    /// Queue an earlier command again under a new sequence number but with the same id: the server
    /// delivers at least once, and the agent must not run a command twice.
    pub fn redeliver(&self, seq: u64) -> CommandEnvelope {
        let again = {
            let mut st = self.state();
            let mut env = st.history.iter().find(|c| c.seq == seq).cloned().expect("a command with that sequence");
            st.next_seq += 1;
            env.seq = st.next_seq;
            st.queue.push(env.clone());
            st.history.push(env.clone());
            env
        };
        self.inner.notify.notify_waiters();
        again
    }

    pub fn events(&self) -> Vec<EventEnvelope> {
        self.state().events.clone()
    }

    pub fn events_of(&self, task_id: &str) -> Vec<EventEnvelope> {
        self.events().into_iter().filter(|e| e.event.task_id() == Some(task_id)).collect()
    }

    pub fn finished(&self, task_id: &str) -> Option<Outcome> {
        self.events_of(task_id).into_iter().find_map(|e| match e.event {
            AgentEvent::Finished { outcome, .. } => Some(*outcome),
            _ => None,
        })
    }

    pub fn hellos(&self) -> Vec<Hello> {
        self.state().hellos.clone()
    }

    pub fn count(&self, pred: impl Fn(&AgentEvent) -> bool) -> usize {
        self.events().iter().filter(|e| pred(&e.event)).count()
    }

    pub fn find<T>(&self, pick: impl Fn(&AgentEvent) -> Option<T>) -> Vec<T> {
        self.events().iter().filter_map(|e| pick(&e.event)).collect()
    }
}

impl Drop for MockCloud {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Store credentials for the mock cloud in `dev`, as `chalk-agent pair` would.
pub fn pair_with(dev: &DevDir, cloud: &MockCloud) {
    dev.save_credentials(&Credentials {
        device_id: DEVICE_ID.to_string(),
        token: DEVICE_TOKEN.to_string(),
        username: Some("tester".to_string()),
        server_url: cloud.url(),
    })
    .unwrap();
}

// ───────────────────────────── event sink ─────────────────────────────

/// Collects emitted events in memory, numbering task events per task like the real outbox.
#[derive(Default)]
pub struct CollectSink {
    events: Mutex<Vec<EventEnvelope>>,
    seqs: Mutex<BTreeMap<String, u64>>,
}

impl EventSink for CollectSink {
    fn emit(&self, event: AgentEvent) -> EventEnvelope {
        let seq = match event.task_id() {
            Some(t) => {
                let mut seqs = self.seqs.lock().unwrap();
                let n = seqs.entry(t.to_string()).or_insert(0);
                *n += 1;
                *n
            }
            None => 0,
        };
        let env = EventEnvelope { seq, at: now_unix(), event };
        self.events.lock().unwrap().push(env.clone());
        env
    }
}

impl CollectSink {
    pub fn events(&self) -> Vec<EventEnvelope> {
        self.events.lock().unwrap().clone()
    }

    pub fn events_of(&self, task_id: &str) -> Vec<AgentEvent> {
        self.events().into_iter().filter(|e| e.event.task_id() == Some(task_id)).map(|e| e.event).collect()
    }

    pub fn states(&self, task_id: &str) -> Vec<TaskState> {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::TaskState { state, .. } => Some(state),
                _ => None,
            })
            .collect()
    }

    pub fn has_state(&self, task_id: &str, state: TaskState) -> bool {
        self.states(task_id).contains(&state)
    }

    pub fn approvals(&self, task_id: &str) -> Vec<Approval> {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::ApprovalRequested { approval, .. } => Some(approval),
                _ => None,
            })
            .collect()
    }

    pub fn resolved(&self, task_id: &str) -> Vec<(String, chalk_protocol::Decision)> {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::ApprovalResolved { approval_id, decision, .. } => Some((approval_id, decision)),
                _ => None,
            })
            .collect()
    }

    pub fn outcome(&self, task_id: &str) -> Option<Outcome> {
        self.events_of(task_id).into_iter().find_map(|e| match e {
            AgentEvent::Finished { outcome, .. } => Some(*outcome),
            _ => None,
        })
    }

    pub fn logs(&self, task_id: &str) -> String {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Log { text, .. } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn activities(&self, task_id: &str) -> Vec<String> {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Activity { label, .. } => Some(label),
                _ => None,
            })
            .collect()
    }

    pub fn changed(&self, task_id: &str) -> Vec<chalk_protocol::FileChange> {
        self.events_of(task_id)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::FileChanged { change, .. } => Some(change),
                _ => None,
            })
            .collect()
    }

    /// Everything emitted for the task as one JSON string (for "this must never appear" checks).
    pub fn dump(&self, task_id: &str) -> String {
        serde_json::to_string(&self.events().into_iter().filter(|e| e.event.task_id() == Some(task_id)).collect::<Vec<_>>()).unwrap()
    }

    pub fn dump_all(&self) -> String {
        serde_json::to_string(&self.events()).unwrap()
    }
}

// ───────────────────────────── runner harness ─────────────────────────────

/// A repository without any build manifest, so the runner's checks are exactly the ones a test
/// seeds with [`Rt::verified`].
pub fn plain_repo(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    write(&path, "README.md", &format!("# {name}\n\nseed {}\n", chalk_agent::util::random_hex(6)));
    write(&path, "src/app.txt", "line one\nline two\n");
    write(&path, "src/other.txt", "other file\n");
    write(&path, "docs/guide.txt", "a guide\n");
    write(&path, ".gitignore", "target/\n");
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", "initial"]);
    std::fs::canonicalize(&path).unwrap()
}

pub fn fast_config() -> RunnerConfig {
    RunnerConfig {
        tick: Duration::from_millis(15),
        monitor_interval: Duration::from_millis(40),
        external_grace: Duration::from_millis(120),
        progress_interval: Duration::from_millis(200),
        log_flush_interval: Duration::from_millis(15),
        approval_timeout: Duration::from_secs(30),
        outside_secret_timeout: Duration::from_secs(30),
        review_timeout: Duration::from_millis(800),
        wrap_up_before: Duration::from_secs(60),
        cancel_grace: Duration::from_secs(2),
        engine_call_timeout: Duration::from_secs(5),
        engine_start_timeout: Duration::from_secs(5),
        minute: Duration::from_secs(60),
        max_summary_chars: 1500,
        allow_missing_llm: false,
        max_turn_retries: 3,
        retry_base: Duration::from_millis(20),
    }
}

pub fn llm() -> LlmEndpoint {
    LlmEndpoint {
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: "task-token-SECRET-xyz".into(),
        model: "chalk-build".into(),
        context_window: None,
        supports_images: false,
        expires_at: now_unix() + 3600,
    }
}

/// Everything one runner test needs: a temporary agent directory, a connected project in a real
/// git repository, the scripted engine and an in-memory sink.
pub struct Rt {
    pub tmp: Tmp,
    pub dev: DevDir,
    pub repo: PathBuf,
    pub project_id: String,
    pub sink: Arc<CollectSink>,
    pub registry: Arc<SharedRegistry>,
    pub ctx: RunnerContext,
    pub engine: ScriptedHandle,
}

impl Rt {
    pub async fn new(engine: ScriptedEngine) -> Rt {
        let tmp = tmp();
        let repo = plain_repo(&tmp.path, "project");
        Self::in_repo(tmp, repo, engine).await
    }

    pub async fn in_repo(tmp: Tmp, repo: PathBuf, engine: ScriptedEngine) -> Rt {
        let dev = DevDir::open(tmp.path.join("agent-home")).unwrap();
        let mut reg = Registry::open(&dev).unwrap();
        let project_id = reg.connect(&repo).await.expect("connect the project").id().to_string();
        let registry = Arc::new(SharedRegistry::new(&dev, reg));
        let handle = engine.handle();
        let engines = Arc::new(EngineSet::new().with(Arc::new(engine) as Arc<dyn CodingEngine>));
        let sink = Arc::new(CollectSink::default());
        let ctx = RunnerContext::new(dev.clone(), registry.clone(), engines, sink.clone() as Arc<dyn EventSink>).with_config(fast_config());
        Rt { tmp, dev, repo, project_id, sink, registry, ctx, engine: handle }
    }

    pub fn config(&mut self, f: impl FnOnce(&mut RunnerConfig)) {
        let mut c = self.ctx.config.clone();
        f(&mut c);
        self.ctx = self.ctx.clone().with_config(c);
    }

    /// A start command for this project.
    pub fn start(&self, kind: TaskKind, instruction: &str) -> StartTask {
        StartTask {
            task_id: new_id("tsk"),
            project_id: self.project_id.clone(),
            kind,
            instruction: instruction.to_string(),
            context: None,
            intent_paths: Vec::new(),
            expected_branch: None,
            engine: Some("scripted".to_string()),
            llm: Some(llm()),
            limits: TaskLimits { max_minutes: 5, max_commands: 100 },
            parent_task_id: None,
        }
    }

    pub async fn run(&self, start: StartTask) -> Outcome {
        let (handle, rx) = task_channel();
        let out = run_task_with_control(&self.ctx, start, rx).await;
        drop(handle);
        out
    }

    /// Run in the background; returns the control handle and the join handle.
    pub fn spawn(&self, start: StartTask) -> (TaskHandle, tokio::task::JoinHandle<Outcome>) {
        let (handle, rx) = task_channel();
        let ctx = self.ctx.clone();
        (handle, tokio::spawn(async move { run_task_with_control(&ctx, start, rx).await }))
    }

    /// Seed a project command as one that already passed (or failed) before, so the runner picks it.
    pub async fn verified(&self, kind: CommandKind, command: &str, ok: bool) {
        let mut reg = self.registry.lock().await;
        reg.record_command_result(&self.project_id, kind, command, ok).unwrap();
    }

    pub async fn set_grant(&self, cap: chalk_protocol::Capability, mode: chalk_protocol::GrantMode) {
        let mut reg = self.registry.lock().await;
        reg.set_grant_local(&self.project_id, cap, mode, chalk_agent::policy::LocalAuthority::assert_local()).unwrap();
    }

    pub async fn grants(&self) -> chalk_protocol::Grants {
        self.registry.lock().await.get(&self.project_id).unwrap().grants.clone()
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.repo, args)
    }

    pub fn file(&self, rel: &str) -> String {
        std::fs::read_to_string(self.repo.join(rel)).unwrap_or_default()
    }

    pub fn write(&self, rel: &str, content: &str) {
        write(&self.repo, rel, content);
    }

    /// Wait until the task asked for an approval and return it.
    pub async fn approval(&self, task_id: &str) -> Approval {
        let sink = self.sink.clone();
        let tid = task_id.to_string();
        expect_within(LONG, "an approval request", move || !sink.approvals(&tid).is_empty()).await;
        self.sink.approvals(task_id).remove(0)
    }

    /// Wait for the n-th (1-based) approval request.
    pub async fn nth_approval(&self, task_id: &str, n: usize) -> Approval {
        let sink = self.sink.clone();
        let tid = task_id.to_string();
        expect_within(LONG, "an approval request", move || sink.approvals(&tid).len() >= n).await;
        self.sink.approvals(task_id).remove(n - 1)
    }

    pub async fn wait_state(&self, task_id: &str, state: TaskState) {
        let sink = self.sink.clone();
        let tid = task_id.to_string();
        expect_within(LONG, &format!("state {state:?}"), move || sink.has_state(&tid, state)).await;
    }
}

/// Run a future with a hard limit so a hung runner fails the test instead of hanging it.
pub async fn within<T>(secs: u64, what: &str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(secs), fut).await.unwrap_or_else(|_| panic!("timed out after {secs}s: {what}"))
}

pub static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A second repository with its own history, for "a different repository at the same path".
pub fn other_plain_repo(parent: &Path, name: &str) -> PathBuf {
    plain_repo(parent, name)
}

pub fn init_cargo_repo(parent: &Path, name: &str) -> PathBuf {
    init_repo_in(parent, name, &chalk_agent::util::random_hex(6))
}

// ───────────────────────────── daemon harness ─────────────────────────────

use chalk_agent::daemon::{self, DaemonConfig, DaemonError, DaemonExit};
use chalk_agent::transport::{BackoffConfig, ClientConfig, FlushConfig};

pub fn fast_daemon_config() -> DaemonConfig {
    DaemonConfig {
        server_url: None,
        max_concurrent_tasks: 3,
        max_waiting_tasks: 5,
        client: ClientConfig {
            poll_wait: Duration::from_secs(1),
            poll_grace: Duration::from_secs(5),
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(1),
        },
        flush: FlushConfig { coalesce: Duration::from_millis(5), backoff: BackoffConfig { base: Duration::from_millis(10), cap: Duration::from_millis(80) } },
        reconnect: BackoffConfig { base: Duration::from_millis(20), cap: Duration::from_millis(150) },
        long_backoff: BackoffConfig { base: Duration::from_millis(100), cap: Duration::from_millis(300) },
        runner: fast_config(),
        discovery: chalk_agent::registry::DiscoveryLimits::default(),
        mirror_tick: Duration::from_millis(100),
        mirror_interval: Duration::from_millis(400),
        watch: false,
        shutdown_task_wait: Duration::from_secs(10),
        shutdown_flush: Duration::from_secs(5),
        quiet: true,
        keep_awake: false,
    }
}

/// The stop signal and the task of a daemon started by [`DaemonRt::start`].
type RunningDaemon = (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<Result<DaemonExit, DaemonError>>);

/// A paired agent directory with one connected project, a mock cloud, and a daemon that can be
/// started and stopped (several times: a "restart" keeps the directory).
pub struct DaemonRt {
    pub tmp: Tmp,
    pub dev: DevDir,
    pub cloud: MockCloud,
    pub repo: PathBuf,
    pub project_id: String,
    pub engine: ScriptedHandle,
    engines: EngineSet,
    pub config: DaemonConfig,
    running: Option<RunningDaemon>,
    /// What `daemon::run` returned, as text, as soon as it returned (so a daemon that ended when it
    /// should not have is reported with its reason instead of as a bare timeout).
    ended: Arc<Mutex<Option<String>>>,
}

impl DaemonRt {
    /// Prepare everything but do not start the daemon yet.
    pub async fn prepare(engine: ScriptedEngine) -> DaemonRt {
        let tmp = tmp();
        let dev = DevDir::open(tmp.path.join("agent-home")).unwrap();
        let cloud = MockCloud::start().await;
        pair_with(&dev, &cloud);
        let repo = plain_repo(&tmp.path.join("code"), "alpha");
        let project_id = {
            let mut reg = Registry::open(&dev).unwrap();
            reg.connect(&repo).await.unwrap().id().to_string()
        };
        let handle = engine.handle();
        let engines = EngineSet::new().with(Arc::new(engine) as Arc<dyn CodingEngine>);
        DaemonRt { tmp, dev, cloud, repo, project_id, engine: handle, engines, config: fast_daemon_config(), running: None, ended: Arc::new(Mutex::new(None)) }
    }

    pub async fn new(engine: ScriptedEngine) -> DaemonRt {
        let mut rt = Self::prepare(engine).await;
        rt.start();
        rt
    }

    pub fn start(&mut self) {
        assert!(self.running.is_none(), "already started");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let (dev, engines, config) = (self.dev.clone(), self.engines.clone(), self.config.clone());
        *self.ended.lock().unwrap() = None;
        let ended = self.ended.clone();
        let join = tokio::spawn(async move {
            let result = daemon::run(dev, engines, config, async {
                let _ = rx.await;
            })
            .await;
            *ended.lock().unwrap() = Some(format!("{result:?}"));
            result
        });
        self.running = Some((tx, join));
    }

    /// Ask the daemon to stop and wait for it.
    pub async fn stop(&mut self) -> Result<DaemonExit, DaemonError> {
        let (tx, join) = self.running.take().expect("running");
        let _ = tx.send(());
        let result = within(30, "the daemon to stop", join).await.expect("the daemon task did not panic");
        self.lock_released().await;
        result
    }

    /// The single-instance lock is free again. `daemon::run` has dropped it by the time it returns,
    /// but this test process is multi-threaded and other tests fork `git` children all the time: a
    /// child that is between `fork` and `exec` briefly shares the lock's file description, and the
    /// lock stays held until that child has exec'd (the descriptor is close-on-exec). A restart in
    /// the same process must wait for that, or it fails with "already running".
    async fn lock_released(&self) {
        expect_within(LONG, "the agent's single-instance lock to be released", || daemon::running_pid(&self.dev).is_none()).await;
    }

    /// `expect_within` for conditions that depend on the running daemon: if the daemon ends while
    /// waiting (it should only end when told to), fail at once and say why.
    pub async fn until(&self, what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + LONG;
        loop {
            if cond() {
                return;
            }
            if let Some(result) = self.ended.lock().unwrap().clone()
                && self.running.is_some()
            {
                panic!("the daemon ended on its own while waiting for: {what}\n  it returned {result}");
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out after {LONG:?} waiting for: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Wait for the daemon to end by itself (revoked token, ...).
    pub async fn wait_exit(&mut self) -> Result<DaemonExit, DaemonError> {
        let (_tx, join) = self.running.take().expect("running");
        let result = within(30, "the daemon to exit", join).await.expect("the daemon task did not panic");
        self.lock_released().await;
        result
    }

    /// Wait until the daemon reported in with a hello.
    pub async fn connected(&self) {
        self.until("the daemon to connect", || !self.cloud.hellos().is_empty()).await;
    }

    /// A start command for the connected project.
    pub fn start_command(&self, kind: TaskKind, intent: &[&str]) -> StartTask {
        StartTask {
            task_id: new_id("tsk"),
            project_id: self.project_id.clone(),
            kind,
            instruction: "do the thing".into(),
            context: None,
            intent_paths: intent.iter().map(|s| s.to_string()).collect(),
            expected_branch: None,
            engine: Some("scripted".into()),
            llm: Some(llm()),
            limits: TaskLimits { max_minutes: 5, max_commands: 100 },
            parent_task_id: None,
        }
    }

    pub async fn finished(&self, task_id: &str) -> Outcome {
        self.until(&format!("task {task_id} to finish at the cloud"), || self.cloud.finished(task_id).is_some()).await;
        self.cloud.finished(task_id).unwrap()
    }

    /// The registry as another process (the CLI) would read it.
    pub fn registry(&self) -> Registry {
        Registry::open(&self.dev).unwrap()
    }

    pub fn rejections(&self) -> Vec<(String, String)> {
        self.cloud.find(|e| match e {
            AgentEvent::CommandRejected { command_id, reason } => Some((command_id.clone(), reason.clone())),
            _ => None,
        })
    }

    pub fn notices(&self) -> Vec<String> {
        self.cloud.find(|e| match e {
            AgentEvent::Notice { text } => Some(text.clone()),
            _ => None,
        })
    }
}

impl Drop for DaemonRt {
    fn drop(&mut self) {
        if let Some((tx, join)) = self.running.take() {
            let _ = tx.send(());
            join.abort();
        }
    }
}

/// The registry as the command line opens it: after taking the lock that makes it and the running
/// agent take turns. Keep the lock alive for as long as the registry is being changed.
pub async fn cli_registry(dev: &DevDir) -> (Option<chalk_agent::runner::RegistryFileLock>, Registry) {
    // Waits without blocking the runtime the in-process daemon runs on.
    let lock = chalk_agent::runner::RegistryFileLock::acquire(dev, Duration::from_secs(10)).await;
    assert!(lock.is_some(), "the registry lock was not released in time");
    (lock, Registry::open(dev).unwrap())
}
