//! # `ScriptedEngine`: a deterministic [`CodingEngine`] for tests
//!
//! Lets the runner (and anything else built on the engine traits) be tested without an external engine or a
//! model. A script is an ordered list of [`Step`]s; every `start` runs a copy of it and streams the
//! matching [`EngineEvent`]s. It behaves like the real adapter where that matters to the runner:
//!
//! * events begin with `Started{session_id}` and each turn ends with exactly one terminal event;
//! * a permission step emits [`EngineEvent::Permission`] and **blocks until `reply_permission`**,
//!   records the answer, then runs the allow or deny branch (a denied tool call fails, the run
//!   continues, like the native engine);
//! * `edit` steps **really write the file** under `spec.project_root`, report `ToolStarted`,
//!   `ToolFinished` and `FileEdited`. A direct edit is treated as one the person already approved;
//!   use `ask_edit` to ask first. Paths escaping the project never write.
//!   [`ScriptBuilder::edit_ignoring_policy`] is kept for the misbehaving-engine case; no step ever
//!   writes outside the project root;
//! * `interrupt()` during a delay, permission wait or `await_message` ends the turn with
//!   `Interrupted` (session id preserved); `send_message` afterwards resumes with the remaining
//!   steps as a new turn; `shutdown()` ends the task (an active turn ends `Interrupted`) and closes the
//!   event channel;
//! * the script ending without a terminal step finishes with `"scripted run complete"`.
//!
//! ```ignore
//! let engine = ScriptedEngine::builder()
//!     .text("Looking at the project")
//!     .tool("read", "Read src/lib.rs", &["src/lib.rs"])
//!     .ask_edit("src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 { a + b }\n")   // asks, then writes on allow
//!     .ask_shell("cargo test", "ok. 3 passed")
//!     .usage(1200, 300)
//!     .finish("Fixed add()")
//!     .build();
//! let handle = engine.handle();              // clone it before moving the engine into the runner
//! // ... run the task, then:
//! assert_eq!(handle.replies()[0].allow, true);
//! assert_eq!(handle.interrupts(), 0);
//! ```
//!
//! [`ScriptedHandle`] inspects what the code under test did: `replies()`, `interrupts()`, `messages()`,
//! `specs()` (every `EngineRunSpec` it was started with), `session_ids()`, `shutdowns()` and the async
//! helpers `wait_for_replies(n, timeout)` / `wait_for_messages(n, timeout)`.

use super::{BoxFuture, CodingEngine, EngineError, EngineEvent, EngineRunSpec, EngineSession, PermissionKind, PermissionRequest};
use chalk_protocol::{ApprovalField, EngineInfo};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// One step of a script.
#[derive(Debug, Clone)]
pub enum Step {
    Text(String),
    ToolStart { id: String, tool: String, title: String, paths: Vec<String>, command: Option<String> },
    ToolFinish { id: String, ok: bool, detail: Option<String> },
    /// Write `content` to `path` under the project root (see the module docs for the policy rules).
    EditFile { path: String, content: String, append: bool, ignore_policy: bool },
    /// Emit a permission request and wait for the answer; then run the matching branch.
    Permission { kind: PermissionKind, title: String, command: Option<String>, paths: Vec<String>, on_allow: Vec<Step>, on_deny: Vec<Step> },
    /// Emit a question and wait for `reply_question`.
    Question { title: String, fields: Vec<ApprovalField> },
    Usage { input_tokens: u64, output_tokens: u64 },
    Delay(Duration),
    /// Park until `send_message` is called (the message is recorded).
    AwaitMessage,
    /// Terminal: the run failed.
    Fail(String),
    /// Terminal: the run finished.
    Finish(String),
}

/// One recorded `reply_permission` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedReply {
    pub id: String,
    pub allow: bool,
    pub message: Option<String>,
}

/// One recorded `reply_question` call.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptedAnswer {
    pub id: String,
    pub answer: Option<Value>,
}

#[derive(Default)]
struct Shared {
    replies: Mutex<Vec<ScriptedReply>>,
    answers: Mutex<Vec<ScriptedAnswer>>,
    interrupts: AtomicUsize,
    messages: Mutex<Vec<String>>,
    specs: Mutex<Vec<EngineRunSpec>>,
    sessions: Mutex<Vec<String>>,
    shutdowns: AtomicUsize,
    changed: Notify,
}

/// Inspect what the code under test did to the engine. Cheap to clone.
#[derive(Clone)]
pub struct ScriptedHandle {
    shared: Arc<Shared>,
}

impl ScriptedHandle {
    pub fn replies(&self) -> Vec<ScriptedReply> {
        self.shared.replies.lock().unwrap().clone()
    }
    pub fn answers(&self) -> Vec<ScriptedAnswer> {
        self.shared.answers.lock().unwrap().clone()
    }
    pub fn interrupts(&self) -> usize {
        self.shared.interrupts.load(Ordering::SeqCst)
    }
    pub fn messages(&self) -> Vec<String> {
        self.shared.messages.lock().unwrap().clone()
    }
    pub fn specs(&self) -> Vec<EngineRunSpec> {
        self.shared.specs.lock().unwrap().clone()
    }
    pub fn session_ids(&self) -> Vec<String> {
        self.shared.sessions.lock().unwrap().clone()
    }
    pub fn shutdowns(&self) -> usize {
        self.shared.shutdowns.load(Ordering::SeqCst)
    }
    /// Wait until at least `n` permission replies were recorded.
    pub async fn wait_for_replies(&self, n: usize, timeout: Duration) -> bool {
        self.wait_until(|| self.replies().len() >= n, timeout).await
    }
    /// Wait until at least `n` messages were recorded.
    pub async fn wait_for_messages(&self, n: usize, timeout: Duration) -> bool {
        self.wait_until(|| self.messages().len() >= n, timeout).await
    }
    async fn wait_until(&self, cond: impl Fn() -> bool, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            let notified = self.shared.changed.notified();
            if tokio::time::timeout_at(deadline.min(tokio::time::Instant::now() + Duration::from_millis(50)), notified).await.is_err()
                && tokio::time::Instant::now() >= deadline
            {
                return cond();
            }
        }
    }
}

/// The deterministic engine. Build it with [`ScriptedEngine::builder`].
#[derive(Clone)]
pub struct ScriptedEngine {
    script: Arc<Vec<Step>>,
    info: EngineInfo,
    start_error: Option<String>,
    shared: Arc<Shared>,
    counter: Arc<AtomicU64>,
}

impl ScriptedEngine {
    pub fn builder() -> ScriptBuilder {
        ScriptBuilder::default()
    }
    pub fn handle(&self) -> ScriptedHandle {
        ScriptedHandle { shared: self.shared.clone() }
    }
}

/// Builds a script. All methods append one step (or a short group of steps).
#[derive(Default)]
pub struct ScriptBuilder {
    steps: Vec<Step>,
    unavailable: Option<String>,
    start_error: Option<String>,
    tool_seq: u64,
}

impl ScriptBuilder {
    fn next_tool(&mut self) -> String {
        self.tool_seq += 1;
        format!("tool_{}", self.tool_seq)
    }

    /// Any step, including ones without a shortcut (such as a `Network` permission with branches).
    pub fn step(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }
    pub fn text(self, text: impl Into<String>) -> Self {
        self.step(Step::Text(text.into()))
    }
    /// A tool call that succeeds: `ToolStarted` then `ToolFinished{ok: true}`.
    pub fn tool(mut self, tool: &str, title: &str, paths: &[&str]) -> Self {
        let id = self.next_tool();
        self.steps.push(Step::ToolStart {
            id: id.clone(),
            tool: tool.into(),
            title: title.into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            command: None,
        });
        self.steps.push(Step::ToolFinish { id, ok: true, detail: None });
        self
    }
    /// A file edit that obeys the run's `allow_edit` and `deny_paths` (see the module docs).
    pub fn edit(self, path: &str, content: &str) -> Self {
        self.step(Step::EditFile { path: path.into(), content: content.into(), append: false, ignore_policy: false })
    }
    pub fn append(self, path: &str, content: &str) -> Self {
        self.step(Step::EditFile { path: path.into(), content: content.into(), append: true, ignore_policy: false })
    }
    /// A file edit that ignores `allow_edit` and `deny_paths`: a misbehaving engine.
    pub fn edit_ignoring_policy(self, path: &str, content: &str) -> Self {
        self.step(Step::EditFile { path: path.into(), content: content.into(), append: false, ignore_policy: true })
    }
    /// An edit that first asks permission: it is written on allow, and the tool call fails on deny.
    pub fn ask_edit(mut self, path: &str, content: &str) -> Self {
        let id = self.next_tool();
        let on_deny = vec![
            Step::ToolStart { id: id.clone(), tool: "write".into(), title: format!("Write {path}"), paths: vec![path.into()], command: None },
            Step::ToolFinish { id, ok: false, detail: Some("Permission denied: edit".into()) },
        ];
        self.steps.push(Step::Permission {
            kind: PermissionKind::Edit,
            title: format!("Edit {path}"),
            command: None,
            paths: vec![path.into()],
            on_allow: vec![Step::EditFile { path: path.into(), content: content.into(), append: false, ignore_policy: false }],
            on_deny,
        });
        self
    }
    /// A shell command that first asks permission; on allow it "runs" and finishes with `output`.
    pub fn ask_shell(mut self, command: &str, output: &str) -> Self {
        let id = self.next_tool();
        let start = Step::ToolStart {
            id: id.clone(),
            tool: "shell".into(),
            title: format!("Run {command}"),
            paths: vec![],
            command: Some(command.into()),
        };
        self.steps.push(Step::Permission {
            kind: PermissionKind::Shell,
            title: format!("Run {command}"),
            command: Some(command.into()),
            paths: vec![],
            on_allow: vec![start.clone(), Step::ToolFinish { id: id.clone(), ok: true, detail: Some(output.into()) }],
            on_deny: vec![start, Step::ToolFinish { id, ok: false, detail: Some("Permission denied: shell".into()) }],
        });
        self
    }
    /// A shell command that runs without asking and ends with `ok`.
    pub fn shell(mut self, command: &str, ok: bool, output: &str) -> Self {
        let id = self.next_tool();
        self.steps.push(Step::ToolStart { id: id.clone(), tool: "shell".into(), title: format!("Run {command}"), paths: vec![], command: Some(command.into()) });
        self.steps.push(Step::ToolFinish { id, ok, detail: Some(output.into()) });
        self
    }
    /// A read of `path` that first asks permission.
    pub fn ask_read(mut self, path: &str) -> Self {
        let id = self.next_tool();
        let start = Step::ToolStart { id: id.clone(), tool: "read".into(), title: format!("Read {path}"), paths: vec![path.into()], command: None };
        self.steps.push(Step::Permission {
            kind: PermissionKind::Read,
            title: format!("Read {path}"),
            command: None,
            paths: vec![path.into()],
            on_allow: vec![start.clone(), Step::ToolFinish { id: id.clone(), ok: true, detail: None }],
            on_deny: vec![start, Step::ToolFinish { id, ok: false, detail: Some("Permission denied: read".into()) }],
        });
        self
    }
    /// A permission request with no side effects either way (the run just continues).
    pub fn ask(self, kind: PermissionKind, title: &str, command: Option<&str>, paths: &[&str]) -> Self {
        self.step(Step::Permission {
            kind,
            title: title.into(),
            command: command.map(str::to_string),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            on_allow: vec![],
            on_deny: vec![],
        })
    }
    /// Ask the person a question and wait for the answer.
    pub fn ask_question(mut self, title: &str, fields: Vec<ApprovalField>) -> Self {
        self.steps.push(Step::Question { title: title.into(), fields });
        self
    }
    pub fn usage(self, input_tokens: u64, output_tokens: u64) -> Self {
        self.step(Step::Usage { input_tokens, output_tokens })
    }
    pub fn delay(self, d: Duration) -> Self {
        self.step(Step::Delay(d))
    }
    pub fn delay_ms(self, ms: u64) -> Self {
        self.delay(Duration::from_millis(ms))
    }
    pub fn await_message(self) -> Self {
        self.step(Step::AwaitMessage)
    }
    pub fn fail(self, error: &str) -> Self {
        self.step(Step::Fail(error.into()))
    }
    pub fn finish(self, summary: &str) -> Self {
        self.step(Step::Finish(summary.into()))
    }
    /// Report the engine as not available (`info()`), with this note.
    pub fn unavailable(mut self, note: &str) -> Self {
        self.unavailable = Some(note.into());
        self
    }
    /// Make `start` itself fail.
    pub fn fail_start(mut self, error: &str) -> Self {
        self.start_error = Some(error.into());
        self
    }
    pub fn build(self) -> ScriptedEngine {
        let available = self.unavailable.is_none();
        ScriptedEngine {
            script: Arc::new(self.steps),
            info: EngineInfo {
                id: "scripted".into(),
                name: "Scripted test engine".into(),
                version: if available { Some("0.0.0".into()) } else { None },
                available,
                note: self.unavailable,
            },
            start_error: self.start_error,
            shared: Arc::new(Shared::default()),
            counter: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl CodingEngine for ScriptedEngine {
    fn id(&self) -> &'static str {
        "scripted"
    }
    fn info(&self) -> BoxFuture<'_, EngineInfo> {
        let info = self.info.clone();
        Box::pin(async move { info })
    }
    fn start(&self, spec: EngineRunSpec) -> BoxFuture<'_, Result<Box<dyn EngineSession>, EngineError>> {
        Box::pin(async move {
            if let Some(e) = &self.start_error {
                return Err(EngineError(e.clone()));
            }
            let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
            let session_id = spec.resume_session.clone().unwrap_or_else(|| format!("scripted-session-{n}"));
            self.shared.specs.lock().unwrap().push(spec.clone());
            self.shared.sessions.lock().unwrap().push(session_id.clone());
            self.shared.changed.notify_waiters();
            let (tx, rx) = mpsc::channel(1024);
            let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
            let pending = Arc::new(Mutex::new(HashSet::new()));
            let runner = ScriptRun {
                spec,
                steps: self.script.iter().cloned().collect(),
                shared: self.shared.clone(),
                tx,
                ctl_rx,
                pending: pending.clone(),
                pending_message: false,
                perm_seq: 0,
                commands: HashMap::new(),
            };
            let sid = session_id.clone();
            let task = tokio::spawn(runner.run(sid));
            Ok(Box::new(ScriptedSession { shared: self.shared.clone(), events: Some(rx), ctl: ctl_tx, pending, session_id, task: Mutex::new(Some(task)) })
                as Box<dyn EngineSession>)
        })
    }
}

enum Ctl {
    Reply { id: String, allow: bool },
    Answer { id: String },
    Interrupt,
    Message,
    Shutdown,
}

struct ScriptedSession {
    shared: Arc<Shared>,
    events: Option<mpsc::Receiver<EngineEvent>>,
    ctl: mpsc::UnboundedSender<Ctl>,
    pending: Arc<Mutex<HashSet<String>>>,
    session_id: String,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for ScriptedSession {
    fn drop(&mut self) {
        let _ = self.ctl.send(Ctl::Shutdown);
    }
}

impl EngineSession for ScriptedSession {
    fn take_events(&mut self) -> Option<mpsc::Receiver<EngineEvent>> {
        self.events.take()
    }

    fn reply_permission(&self, id: &str, allow: bool, message: Option<&str>) -> BoxFuture<'_, Result<(), EngineError>> {
        let id = id.to_string();
        let message = message.map(str::to_string);
        Box::pin(async move {
            if !self.pending.lock().unwrap().remove(&id) {
                return Err(EngineError("that permission request is no longer pending".into()));
            }
            self.shared.replies.lock().unwrap().push(ScriptedReply { id: id.clone(), allow, message: message.clone() });
            self.shared.changed.notify_waiters();
            let _ = self.ctl.send(Ctl::Reply { id, allow });
            Ok(())
        })
    }

    fn reply_question(&self, id: &str, answer: Option<Value>) -> BoxFuture<'_, Result<(), EngineError>> {
        let id = id.to_string();
        Box::pin(async move {
            if !self.pending.lock().unwrap().remove(&id) {
                return Err(EngineError("that question is no longer pending".into()));
            }
            self.shared.answers.lock().unwrap().push(ScriptedAnswer { id: id.clone(), answer });
            self.shared.changed.notify_waiters();
            let _ = self.ctl.send(Ctl::Answer { id });
            Ok(())
        })
    }

    fn send_message(&self, text: &str) -> BoxFuture<'_, Result<(), EngineError>> {
        let text = text.to_string();
        Box::pin(async move {
            self.shared.messages.lock().unwrap().push(text.clone());
            self.shared.changed.notify_waiters();
            self.ctl.send(Ctl::Message).map_err(|_| EngineError("the scripted session has ended".into()))
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.shared.interrupts.fetch_add(1, Ordering::SeqCst);
            self.shared.changed.notify_waiters();
            let _ = self.ctl.send(Ctl::Interrupt);
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let first = self.task.lock().unwrap().take();
            if let Some(task) = first {
                self.shared.shutdowns.fetch_add(1, Ordering::SeqCst);
                self.shared.changed.notify_waiters();
                let _ = self.ctl.send(Ctl::Shutdown);
                let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
            }
        })
    }

    fn session_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }
}

enum TurnEnd {
    Finished(String),
    Failed(String),
    Interrupted,
    Shutdown,
}

struct ScriptRun {
    spec: EngineRunSpec,
    steps: VecDeque<Step>,
    shared: Arc<Shared>,
    tx: mpsc::Sender<EngineEvent>,
    ctl_rx: mpsc::UnboundedReceiver<Ctl>,
    pending: Arc<Mutex<HashSet<String>>>,
    pending_message: bool,
    perm_seq: u64,
    /// Shell tools that started, by tool id.
    commands: HashMap<String, String>,
}

impl ScriptRun {
    async fn send(&self, ev: EngineEvent) {
        let _ = self.tx.send(ev).await;
    }

    async fn run(mut self, session_id: String) {
        self.send(EngineEvent::Started { session_id: Some(session_id) }).await;
        loop {
            match self.turn().await {
                TurnEnd::Shutdown => return,
                TurnEnd::Finished(summary) => self.send(EngineEvent::Finished { summary }).await,
                TurnEnd::Failed(error) => self.send(EngineEvent::Failed { error }).await,
                TurnEnd::Interrupted => self.send(EngineEvent::Interrupted).await,
            }
            // Idle: a later message starts another turn with the remaining steps.
            loop {
                match self.ctl_rx.recv().await {
                    None | Some(Ctl::Shutdown) => return,
                    Some(Ctl::Message) => break,
                    Some(_) => {}
                }
            }
        }
    }

    async fn turn(&mut self) -> TurnEnd {
        while let Some(step) = self.steps.pop_front() {
            // Between steps: honour a stop request that arrived meanwhile.
            while let Ok(c) = self.ctl_rx.try_recv() {
                match c {
                    Ctl::Interrupt => {
                        self.steps.push_front(step);
                        return TurnEnd::Interrupted;
                    }
                    Ctl::Shutdown => return self.shutdown_turn().await,
                    Ctl::Message => self.pending_message = true,
                    _ => {}
                }
            }
            if let Some(end) = self.step(step).await {
                return end;
            }
        }
        TurnEnd::Finished("scripted run complete".into())
    }

    async fn shutdown_turn(&mut self) -> TurnEnd {
        self.send(EngineEvent::Interrupted).await;
        TurnEnd::Shutdown
    }

    async fn step(&mut self, step: Step) -> Option<TurnEnd> {
        match step {
            Step::Text(text) => self.send(EngineEvent::Text { text }).await,
            Step::ToolStart { id, tool, title, paths, command } => {
                if let Some(c) = &command {
                    self.commands.insert(id.clone(), c.clone());
                }
                self.send(EngineEvent::ToolStarted { id, tool, title, paths, command }).await
            }
            Step::ToolFinish { id, ok, detail } => {
                let refused = detail.as_deref().is_some_and(|d| d.starts_with("Permission denied"));
                if let Some(command) = self.commands.remove(&id).filter(|_| !refused) {
                    self.send(EngineEvent::CommandFinished { command, exit_code: Some(i32::from(!ok)) }).await;
                }
                self.send(EngineEvent::ToolFinished { id, ok, detail }).await
            }
            Step::Usage { input_tokens, output_tokens } => self.send(EngineEvent::Usage { input_tokens, output_tokens }).await,
            Step::Fail(e) => return Some(TurnEnd::Failed(e)),
            Step::Finish(s) => return Some(TurnEnd::Finished(s)),
            Step::EditFile { path, content, append, ignore_policy } => self.edit_file(&path, &content, append, ignore_policy).await,
            Step::Delay(d) => {
                let sleep = tokio::time::sleep(d);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        _ = &mut sleep => break,
                        c = self.ctl_rx.recv() => match c {
                            Some(Ctl::Interrupt) => return Some(TurnEnd::Interrupted),
                            None | Some(Ctl::Shutdown) => return Some(self.shutdown_turn().await),
                            Some(_) => {}
                        },
                    }
                }
            }
            Step::AwaitMessage => {
                if self.pending_message {
                    self.pending_message = false;
                } else {
                    loop {
                        match self.ctl_rx.recv().await {
                            Some(Ctl::Message) => break,
                            Some(Ctl::Interrupt) => return Some(TurnEnd::Interrupted),
                            None | Some(Ctl::Shutdown) => return Some(self.shutdown_turn().await),
                            Some(_) => {}
                        }
                    }
                }
            }
            Step::Permission { kind, title, command, paths, on_allow, on_deny } => {
                self.perm_seq += 1;
                let id = format!("perm_{}", self.perm_seq);
                self.pending.lock().unwrap().insert(id.clone());
                self.send(EngineEvent::Permission(PermissionRequest { id: id.clone(), kind, title, command, paths })).await;
                let allow = loop {
                    match self.ctl_rx.recv().await {
                        Some(Ctl::Reply { id: rid, allow }) if rid == id => break allow,
                        Some(Ctl::Interrupt) => {
                            self.pending.lock().unwrap().remove(&id);
                            return Some(TurnEnd::Interrupted);
                        }
                        None | Some(Ctl::Shutdown) => return Some(self.shutdown_turn().await),
                        Some(_) => {}
                    }
                };
                self.pending.lock().unwrap().remove(&id);
                let branch = if allow { on_allow } else { on_deny };
                for s in branch.into_iter().rev() {
                    self.steps.push_front(s);
                }
            }
            Step::Question { title, fields } => {
                self.perm_seq += 1;
                let id = format!("frm_{}", self.perm_seq);
                self.pending.lock().unwrap().insert(id.clone());
                self.send(EngineEvent::Question { id: id.clone(), title, fields }).await;
                loop {
                    match self.ctl_rx.recv().await {
                        Some(Ctl::Answer { id: rid }) if rid == id => break,
                        Some(Ctl::Interrupt) => {
                            self.pending.lock().unwrap().remove(&id);
                            return Some(TurnEnd::Interrupted);
                        }
                        None | Some(Ctl::Shutdown) => return Some(self.shutdown_turn().await),
                        Some(_) => {}
                    }
                }
                self.pending.lock().unwrap().remove(&id);
            }
        }
        None
    }

    async fn edit_file(&mut self, path: &str, content: &str, append: bool, ignore_policy: bool) {
        let id = format!("edit_{}", self.shared.messages.lock().unwrap().len() + self.perm_seq as usize + 1);
        let id = format!("{id}_{}", path.replace(['/', '.'], "_"));
        self.send(EngineEvent::ToolStarted {
            id: id.clone(),
            tool: "write".into(),
            title: format!("Write {path}"),
            paths: vec![path.into()],
            command: None,
        })
        .await;
        let result = self.try_write(path, content, append, ignore_policy).await;
        match result {
            Ok(()) => {
                self.send(EngineEvent::ToolFinished { id, ok: true, detail: Some(format!("Wrote {path}")) }).await;
                self.send(EngineEvent::FileEdited { path: path.into() }).await;
            }
            Err(why) => self.send(EngineEvent::ToolFinished { id, ok: false, detail: Some(why) }).await,
        }
    }

    async fn try_write(&self, path: &str, content: &str, append: bool, ignore_policy: bool) -> Result<(), String> {
        let rel = Path::new(path);
        let escapes = rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)));
        if escapes || path.is_empty() {
            return Err("Permission denied: path is outside the project".into());
        }
        // The real native engine asks instead of hard-denying; tests that want the old
        // misbehaving-engine case use `edit_ignoring_policy`.
        let _ = ignore_policy;
        let full: PathBuf = self.spec.project_root.join(rel);
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
        }
        if append {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new().create(true).append(true).open(&full).await.map_err(|e| e.to_string())?;
            f.write_all(content.as_bytes()).await.map_err(|e| e.to_string())
        } else {
            tokio::fs::write(&full, content).await.map_err(|e| e.to_string())
        }
    }
}

/// Minimal glob for `deny_paths`: `*` and `**` match anything (including `/`), `?` one character; a
/// pattern without `/` also matches the file name at any depth; a trailing `/` means the directory.
#[cfg(test)]
fn glob_matches(pattern: &str, path: &str) -> bool {
    fn m(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => (0..=s.len()).any(|i| m(&p[1..], &s[i..])),
            (Some(b'?'), Some(_)) => m(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a == b => m(&p[1..], &s[1..]),
            _ => false,
        }
    }
    let mut pat = pattern.trim().trim_start_matches("./").trim_start_matches('/').to_string();
    if pat.ends_with('/') {
        pat.push('*');
    }
    let top_level_name = !pat.contains('/');
    if m(pat.as_bytes(), path.as_bytes()) {
        return true;
    }
    if let Some(rest) = pat.strip_prefix("**/")
        && m(rest.as_bytes(), path.as_bytes())
    {
        return true;
    }
    top_level_name && path.rsplit('/').next().is_some_and(|name| m(pat.as_bytes(), name.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_globs() {
        assert!(glob_matches(".env", ".env"));
        assert!(glob_matches(".env", "sub/.env"));
        assert!(glob_matches("**/.env", ".env"));
        assert!(glob_matches("*.pem", "keys/a.pem"));
        assert!(glob_matches("secrets/", "secrets/a/b.txt"));
        assert!(!glob_matches(".env", "src/main.rs"));
        assert!(!glob_matches("src/*.rs", "lib/a.rs"));
    }
}
