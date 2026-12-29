//! The coding-engine abstraction. The task runner talks only to these traits, so the coding engine
//! can be replaced without touching the runner, the policy layer or the cloud protocol.
//!
//! An engine does the *thinking and editing* for one task inside one project directory. It never
//! decides policy: every action that needs a decision arrives as an [`EngineEvent::Permission`]
//! and waits for [`EngineSession::reply_permission`]. The runner (using `crate::policy`) answers.

pub mod native;
pub mod scripted;

use chalk_protocol::{ApprovalField, EngineInfo, LlmEndpoint, PlanStep, TaskKind};
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use tokio::sync::mpsc;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Everything an engine needs to start one run.
#[derive(Debug, Clone)]
pub struct EngineRunSpec {
    pub task_id: String,
    /// Canonical, already policy-checked project root. The engine's working directory.
    pub project_root: PathBuf,
    pub kind: TaskKind,
    /// What the person asked for.
    pub instruction: String,
    /// Background from Chalk's memory (prose only).
    pub context: Option<String>,
    /// The model endpoint (Chalk's metered proxy). Never a provider key.
    pub llm: LlmEndpoint,
    /// A private directory for the engine's own config/data/logs (inside the agent's dev dir).
    /// The person's own engine configuration is deliberately not used.
    pub engine_home: PathBuf,
    /// Continue an earlier engine session (after a pause or a restart), if the engine supports it.
    pub resume_session: Option<String>,
    /// Paths (project-relative globs) the engine must not read or edit; sensitive files at least.
    pub deny_paths: Vec<String>,
    /// Whether the engine may edit at all (false for `Inspect`).
    pub allow_edit: bool,
}

/// What kind of thing an engine is asking permission for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    Read,
    Edit,
    Shell,
    Network,
    /// A content search inside the project (for example the grep tool). The engine may not
    /// name every file it will scan, so the runner checks the search folder for sensitive files.
    Search,
    /// A path outside the project directory.
    External,
    Other,
}

#[derive(Debug, Clone)]
pub struct PermissionRequest {
    /// The engine's own request id; echoed back by `reply_permission`.
    pub id: String,
    pub kind: PermissionKind,
    pub title: String,
    pub command: Option<String>,
    /// Paths involved (as the engine reported them: absolute or project-relative).
    pub paths: Vec<String>,
}

/// What an engine reports while it works. The last event of a run is always exactly one of
/// `Finished`, `Failed` or `Interrupted`. (Each prompt, the first one and every later
/// `send_message` that starts work while idle, is a *turn* that ends with exactly one terminal
/// event; the channel stays open after it so a paused session can be continued, and closes on
/// `shutdown`.)
#[derive(Debug, Clone)]
pub enum EngineEvent {
    Started { session_id: Option<String> },
    /// Assistant text (a chunk, not necessarily a whole message).
    Text { text: String },
    ToolStarted { id: String, tool: String, title: String, paths: Vec<String>, command: Option<String> },
    ToolFinished { id: String, ok: bool, detail: Option<String> },
    /// A shell command really ended (which can be long after its tool call, when it moved to the
    /// background). `exit_code` is `None` when it was stopped.
    CommandFinished { command: String, exit_code: Option<i32> },
    /// The engine says it changed this file (absolute or project-relative). A hint only: the runner
    /// still verifies against the real work tree.
    FileEdited { path: String },
    /// The coding agent's own checklist (its todo list), in plain language. Replaces the previous one.
    Plan { steps: Vec<PlanStep> },
    Permission(PermissionRequest),
    /// The coding agent asked the person a question. `reply_question` answers or dismisses it.
    Question { id: String, title: String, fields: Vec<ApprovalField> },
    /// Token usage so far: **cumulative totals for the session**, not a delta (so a lost event never
    /// undercounts and the last value wins).
    Usage { input_tokens: u64, output_tokens: u64 },
    /// A transient model error is about to be retried (shown to the person; not terminal).
    Retry { attempt: u32, max_attempts: u32, reason: String, wait_secs: u64 },
    Finished { summary: String },
    Failed { error: String },
    Interrupted,
}

impl EngineEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, EngineEvent::Finished { .. } | EngineEvent::Failed { .. } | EngineEvent::Interrupted)
    }
}

#[derive(Debug, Clone)]
pub struct EngineError(pub String);

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EngineError {}

/// A coding engine that can be started for a task.
pub trait CodingEngine: Send + Sync {
    /// Stable id reported to the cloud (`native`).
    fn id(&self) -> &'static str;
    /// Is it installed and a supported version? Never errors: unavailability is data.
    fn info(&self) -> BoxFuture<'_, EngineInfo>;
    /// Start a run. The returned session streams events until a terminal event.
    fn start(&self, spec: EngineRunSpec) -> BoxFuture<'_, Result<Box<dyn EngineSession>, EngineError>>;
}

/// One running engine session. All methods may be called from any task.
pub trait EngineSession: Send + Sync {
    /// The event stream. Taken once by the runner.
    fn take_events(&mut self) -> Option<mpsc::Receiver<EngineEvent>>;
    /// Answer an [`EngineEvent::Permission`]. `message` explains a refusal to the engine.
    fn reply_permission(&self, id: &str, allow: bool, message: Option<&str>) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Answer an [`EngineEvent::Question`]. `None` dismisses the question.
    fn reply_question(&self, id: &str, answer: Option<Value>) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Send another instruction in the same session. While the engine is working, engines that
    /// support steering deliver it before the next model call (used for the wrap-up reminder).
    fn send_message(&self, text: &str) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Stop the current work but keep the session so it can be resumed. A terminal
    /// `Interrupted` event follows.
    fn interrupt(&self) -> BoxFuture<'_, ()>;
    /// Kill the engine and everything it started. Idempotent. Must also run on drop paths the
    /// runner controls; engines must not leave orphan processes behind.
    fn shutdown(&self) -> BoxFuture<'_, ()>;
    fn session_id(&self) -> Option<String>;
    /// Stop commands the engine left running in the background (builds, test runs, watchers) while
    /// keeping the session usable for another turn. Returns how many processes were stopped.
    fn stop_background(&self) -> BoxFuture<'_, usize> {
        Box::pin(async { 0 })
    }
}
