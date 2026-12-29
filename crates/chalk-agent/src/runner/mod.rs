//! The **task runner**: drives one cloud task from the first check to its outcome.
//!
//! ```text
//! preflight ─► run (engine events ⇄ policy ⇄ approvals) ─► finish
//! ```
//!
//! * **Preflight** never trusts the registry. The folder must exist and still hold the same
//!   repository, the live branch must be the one the task expected (Chalk never switches
//!   branches), the grants must allow the work, and the engine must be installed. Anything else
//!   ends the task as `Rejected` with the reason in plain words.
//! * **Where a task works**: right in the project folder, like a person at the keyboard. Only when
//!   another task is already editing the same files does it get a linked worktree of its own, whose
//!   changes are merged into the project when it is done.
//! * **Run**: engine events become protocol events (plain-English activity, scrubbed logs, real
//!   file changes). Every permission the engine asks for goes through [`permissions::judge`]: quiet
//!   allow, a safety-reviewer check, or a refusal. The reviewer ([`review`]) allows ordinary flagged
//!   work quietly and only escalates truly risky actions to the person; destructive commands,
//!   pushes, deploys and branch switches can never be remembered.
//! * **Changes by others** never stop a task. A person may edit, commit and switch branches while it
//!   runs: the assistant is told when the branch or the latest commit moved, its edit tools notice
//!   files that changed, and the result says what the task did not do itself.
//! * **Finish**: the assistant checks its own work. Chalk adds no build or test of its own; it
//!   reports what it saw ([`verify`]): which build and test commands really ran, how they ended, and
//!   whether the code changed afterwards.
//!
//! One task's state lives in `tasks/<id>/` (`meta.json`, `events.jsonl`, `baseline.json`); a
//! restarted agent reports tasks that were running as `Interrupted` ([`recover_interrupted`]).

mod labels;
mod meta;
pub mod permissions;
pub mod review;
mod run;
pub mod scrub;
mod shared;
pub mod verify;

pub use meta::{TaskMeta, exists as task_exists, unfinished as unfinished_tasks};
pub use scrub::Scrubber;
pub use shared::{REGISTRY_LOCK_WAIT, RegistryFileLock, RegistryGuard, SharedRegistry};

use crate::baseline::Baseline;
use crate::devdir::{DevDir, is_valid_id};
use crate::engine::CodingEngine;
use crate::git;
use crate::policy::Policy;
use crate::registry::{Availability, Project, TaskRef};
use crate::tasklock::{ConflictKind, Lease, LockManager};
use crate::transport::EventSink;
use crate::util::{display_path, now_unix};
use crate::worktree::Worktree;
use chalk_protocol::{Capability, Decision, EngineInfo, GrantMode, Outcome, StartTask, TaskKind, TaskState};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

// ───────────────────────────── configuration and context ─────────────────────────────

/// Tunables of the runner. The defaults are for real use; tests shorten the timers.
#[derive(Debug, Clone)]
pub struct RunnerConfig {
    /// How often the run loop wakes up to do housekeeping.
    pub tick: Duration,
    /// How often the repository is compared with what the task accounts for.
    pub monitor_interval: Duration,
    /// An unexplained file change is held this long, in case the engine is just about to announce it.
    pub external_grace: Duration,
    pub progress_interval: Duration,
    /// How long engine text is buffered before it is sent as one log event.
    pub log_flush_interval: Duration,
    /// An approval nobody answers is refused after this long.
    pub approval_timeout: Duration,
    /// The same for a look at secrets outside the project (`~/.ssh`, for example). Tasks rarely
    /// need that and can go on without it, so a person who is away must not hold them up for long.
    pub outside_secret_timeout: Duration,
    /// How long the safety reviewer model gets to answer a flagged request before the person is
    /// asked instead.
    pub review_timeout: Duration,
    /// How long before the task's time limit the engine is told to wrap up.
    pub wrap_up_before: Duration,
    /// How long to wait for the engine to wind down after an interrupt.
    pub cancel_grace: Duration,
    /// Time limit for each call into the engine (reply, interrupt, message, shutdown).
    pub engine_call_timeout: Duration,
    pub engine_start_timeout: Duration,
    /// What "a minute" is for `max_minutes` (tests shrink it).
    pub minute: Duration,
    /// Longest summary kept from the engine's final message.
    pub max_summary_chars: usize,
    /// Start tasks that arrive without a model endpoint (only meaningful for engines that need none).
    pub allow_missing_llm: bool,
    /// How many automatic retries the runner makes when the engine fails transiently, starts
    /// slowly or stops unexpectedly mid-task. Model calls retry inside the engine first.
    pub max_turn_retries: u32,
    /// First pause before a runner-level retry; doubles up to 15 seconds.
    pub retry_base: Duration,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_millis(250),
            // Comparison runs `git status` and is only a background check; keep it light so a
            // big repository (and several tasks at once) never slows the engine's own work.
            monitor_interval: Duration::from_secs(10),
            external_grace: Duration::from_millis(1500),
            progress_interval: Duration::from_secs(15),
            log_flush_interval: Duration::from_millis(300),
            approval_timeout: Duration::from_secs(30 * 60),
            outside_secret_timeout: Duration::from_secs(2 * 60),
            // A busy computer or a slow model answer must not turn ordinary work into a question
            // for the person.
            review_timeout: Duration::from_secs(30),
            wrap_up_before: Duration::from_secs(15 * 60),
            cancel_grace: Duration::from_secs(5),
            engine_call_timeout: Duration::from_secs(15),
            // Generous for slow machines; the native engine starts in milliseconds and reports its own
            // errors (with the engine log path) instead of a generic runner timeout.
            engine_start_timeout: Duration::from_secs(180),
            minute: Duration::from_secs(60),
            max_summary_chars: 8000,
            allow_missing_llm: false,
            max_turn_retries: 6,
            retry_base: Duration::from_secs(1),
        }
    }
}

/// The coding engines installed on this computer.
#[derive(Clone, Default)]
pub struct EngineSet {
    engines: Vec<Arc<dyn CodingEngine>>,
}

impl EngineSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, engine: Arc<dyn CodingEngine>) -> Self {
        self.add(engine);
        self
    }

    pub fn add(&mut self, engine: Arc<dyn CodingEngine>) {
        self.engines.retain(|e| e.id() != engine.id());
        self.engines.push(engine);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn CodingEngine>> {
        self.engines.iter().find(|e| e.id() == id).cloned()
    }

    pub fn ids(&self) -> Vec<String> {
        self.engines.iter().map(|e| e.id().to_string()).collect()
    }

    /// What each engine reports about itself (never fails; unavailability is data).
    pub async fn infos(&self) -> Vec<EngineInfo> {
        let mut out = Vec::new();
        for e in &self.engines {
            out.push(e.info().await);
        }
        out
    }
}

/// Everything a task needs from its surroundings. Cheap to clone.
#[derive(Clone)]
pub struct RunnerContext {
    pub dev: DevDir,
    pub registry: Arc<SharedRegistry>,
    pub locks: LockManager,
    pub engines: Arc<EngineSet>,
    pub sink: Arc<dyn EventSink>,
    pub config: RunnerConfig,
    /// One async mutex per project: worktree changes are applied one at a time.
    apply_locks: Arc<std::sync::Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
}

impl RunnerContext {
    pub fn new(dev: DevDir, registry: Arc<SharedRegistry>, engines: Arc<EngineSet>, sink: Arc<dyn EventSink>) -> Self {
        let locks = LockManager::new(&dev);
        Self {
            dev,
            registry,
            locks,
            engines,
            sink,
            config: RunnerConfig::default(),
            apply_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    pub fn with_config(mut self, config: RunnerConfig) -> Self {
        self.config = config;
        self
    }

    /// Serialise applying finished worktrees for one project. Held across the merge and any agent
    /// reconciliation, so only one worktree's changes land at a time.
    pub fn apply_lock(&self, project_root: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.apply_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(project_root.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }
}

// ───────────────────────────── controlling a running task ─────────────────────────────

/// What the daemon can tell a running task.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskControl {
    /// The person cancelled it.
    Cancel,
    /// The person sent a message in the task's chat: steer the assistant with it before its next
    /// model call (or after it finishes its current step).
    Message(String),
    /// The person answered an approval. `answer` is set when the
    /// approval was a question from the engine.
    Resolve { approval_id: String, decision: Decision, answer: Option<serde_json::Value> },
    /// The agent is shutting down: stop cleanly and report `Interrupted`.
    Shutdown,
}

/// The sending half of a task's control channel.
#[derive(Debug, Clone)]
pub struct TaskHandle {
    tx: mpsc::UnboundedSender<TaskControl>,
}

impl TaskHandle {
    pub fn cancel(&self) {
        let _ = self.tx.send(TaskControl::Cancel);
    }
    pub fn resolve(&self, approval_id: impl Into<String>, decision: Decision) {
        self.resolve_with_answer(approval_id, decision, None);
    }
    pub fn resolve_with_answer(&self, approval_id: impl Into<String>, decision: Decision, answer: Option<serde_json::Value>) {
        let _ = self.tx.send(TaskControl::Resolve { approval_id: approval_id.into(), decision, answer });
    }
    pub fn send_message(&self, text: impl Into<String>) {
        let _ = self.tx.send(TaskControl::Message(text.into()));
    }
    pub fn shutdown(&self) {
        let _ = self.tx.send(TaskControl::Shutdown);
    }
}

/// A control channel for one task: give the receiver to [`run_task_with_control`].
pub fn task_channel() -> (TaskHandle, mpsc::UnboundedReceiver<TaskControl>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (TaskHandle { tx }, rx)
}

// ───────────────────────────── entry points ─────────────────────────────

/// Run one task to its end with no external control (it cannot be cancelled or answered).
pub async fn run_task(ctx: &RunnerContext, start: StartTask) -> Outcome {
    let (handle, rx) = task_channel();
    let outcome = run_task_with_control(ctx, start, rx).await;
    drop(handle);
    outcome
}

/// Run one task to its end. Returns the same [`Outcome`] that was sent in the `Finished` event.
pub async fn run_task_with_control(ctx: &RunnerContext, start: StartTask, control: mpsc::UnboundedReceiver<TaskControl>) -> Outcome {
    run::execute(ctx, start, control, Vec::new()).await
}

/// Like [`run_task_with_control`], with messages that arrived before the runner was started
/// (a task that waited for a free slot on this computer). They are delivered to the engine as
/// steering once it is running.
pub async fn run_task_with_control_and_messages(
    ctx: &RunnerContext,
    start: StartTask,
    control: mpsc::UnboundedReceiver<TaskControl>,
    initial_messages: Vec<String>,
) -> Outcome {
    run::execute(ctx, start, control, initial_messages).await
}

/// Reopen an ended task with another message from the person. The agent continues the same
/// coding session and worktree (carrying any unapplied changes), then verifies and reports again.
pub async fn continue_task_with_control(
    ctx: &RunnerContext,
    cont: chalk_protocol::ContinueTask,
    control: mpsc::UnboundedReceiver<TaskControl>,
) -> Outcome {
    run::continue_task(ctx, cont, control).await
}

/// Refuse a task without running anything (for example when the computer is busy): emits
/// `TaskState{rejected}` and `Finished` and records the task as seen.
pub async fn reject_task(ctx: &RunnerContext, start: &StartTask, reason: &str) -> Outcome {
    run::reject_only(ctx, start, reason).await
}

/// Tasks whose `meta.json` says they were still running when the agent last stopped are reported
/// as `Interrupted` (with what changed in the work tree so far). Returns their ids.
///
/// Tasks that a live process still holds a lease for are left alone.
pub async fn recover_interrupted(ctx: &RunnerContext) -> Vec<String> {
    run::recover(ctx).await
}

// ───────────────────────────── preflight ─────────────────────────────

fn save_worktree(dev: &DevDir, task_id: &str, wt: &Worktree) -> Result<(), crate::devdir::DevDirError> {
    crate::devdir::write_json_atomic(&dev.task_dir(task_id)?.join("worktree.json"), wt)
}

/// The worktree a task left behind (its changes were not applied), if it is still there.
pub(crate) fn kept_worktree(dev: &DevDir, task_id: &str) -> Option<Worktree> {
    let path = dev.task_dir(task_id).ok()?.join("worktree.json");
    let wt: Worktree = crate::devdir::read_json(&path).ok()??;
    let inside = wt.path.starts_with(wt.repo.join(crate::worktree::DIR));
    (inside && wt.path.is_dir()).then_some(wt)
}

/// What preflight produced.
pub(crate) struct Prepared {
    pub project: Project,
    pub engine: Arc<dyn CodingEngine>,
    pub engine_id: String,
    pub lease: Lease,
    pub baseline: Baseline,
    /// Some when the task works in its own linked worktree.
    pub worktree: Option<Worktree>,
    /// One sentence for the log about where the task works, when that is not the project folder.
    pub isolation_note: Option<String>,
    /// The baseline is from an earlier turn whose changes still count as this task's.
    pub resumed_baseline: bool,
}

fn unavailable_reason(project: &Project, why: &Availability) -> String {
    let name = &project.name;
    match why {
        Availability::Available => String::new(),
        Availability::FolderMissing => format!(
            "The folder for \"{name}\" ({}) is missing, so nothing was started. If the project moved, reconnect it from its new location.",
            display_path(&project.path)
        ),
        Availability::NotADirectory => format!("\"{name}\" ({}) is no longer a folder, so nothing was started.", display_path(&project.path)),
        Availability::NotARepository => format!("\"{name}\" ({}) is no longer a git repository, so nothing was started.", display_path(&project.path)),
        Availability::DifferentRepository => format!(
            "The folder for \"{name}\" ({}) now holds a different repository, so Chalk left it alone. Reconnect the right folder.",
            display_path(&project.path)
        ),
        Availability::Unreadable(e) => format!("\"{name}\" could not be read ({e}), so nothing was started."),
    }
}

/// Check the real state of the world, decide where the task works, and record the starting state.
/// `prior` is how the task's previous turn ended when this is another message in its chat. `Err` is
/// the reason nothing was started, in plain words.
pub(crate) async fn preflight(ctx: &RunnerContext, start: &StartTask, prior: Option<TaskState>) -> Result<Prepared, String> {
    // 1. The project, checked against the filesystem and git (the registry is only a cache).
    let project = {
        let mut reg = ctx.registry.lock().await;
        if reg.get(&start.project_id).is_none() {
            return Err("That project is not connected on this computer (any more), so nothing was started.".to_string());
        }
        match reg.verify_available(&start.project_id).await {
            Ok(Availability::Available) => {}
            Ok(other) => {
                let project = reg.get(&start.project_id).cloned().ok_or("The project disappeared.")?;
                return Err(unavailable_reason(&project, &other));
            }
            Err(e) => return Err(format!("Chalk could not check the project folder: {e}")),
        }
        reg.get(&start.project_id).cloned().ok_or_else(|| "The project disappeared.".to_string())?
    };
    let root = project.path.clone();

    // 2. The live branch. Chalk never switches branches to suit a task.
    if git::is_repo(&root).await {
        let status = git::status(&root).await.map_err(|e| format!("Chalk could not read the repository state: {e}"))?;
        if let Some(expected) = start.expected_branch.as_deref() {
            match status.branch.as_deref() {
                Some(b) if b == expected => {}
                Some(b) => {
                    return Err(format!(
                        "You are on the branch \"{b}\", but the task expected \"{expected}\". Chalk never switches branches by itself: switch in your own terminal, or start the task again from the branch you want."
                    ));
                }
                None => {
                    return Err(format!(
                        "The repository is not on a branch right now (a detached commit), but the task expected \"{expected}\". Chalk never switches branches by itself."
                    ));
                }
            }
        }
    } else if let Some(expected) = start.expected_branch.as_deref() {
        return Err(format!("The task expected the branch \"{expected}\", but this folder is not a git repository."));
    }

    // 3. The engine.
    let wanted = start.engine.clone().or_else(|| ctx.dev.load_config().ok().and_then(|c| c.default_engine));
    let engine = match wanted.as_deref() {
        Some(id) => ctx
            .engines
            .get(id)
            .ok_or_else(|| format!("This computer has no coding engine called \"{id}\", so nothing was started."))?,
        None => ctx
            .engines
            .ids()
            .first()
            .and_then(|id| ctx.engines.get(id))
            .ok_or_else(|| "No coding engine is set up on this computer, so nothing was started.".to_string())?,
    };
    let info = engine.info().await;
    if !info.available {
        return Err(format!(
            "The coding engine \"{}\" is not available on this computer{}",
            info.name,
            info.note.map(|n| format!(": {n}")).unwrap_or_else(|| ".".to_string())
        ));
    }
    if start.llm.is_none() && !ctx.config.allow_missing_llm {
        return Err("Chalk Cloud did not include a model for this task, so nothing was started.".to_string());
    }

    // 4. The grants.
    let policy: Policy = project.policy();
    if policy.mode(Capability::ReadFiles) == GrantMode::Deny {
        return Err("Reading files is turned off for this project, so the task can't start. You can allow it again from the Chalk Desktop Agent on your computer.".to_string());
    }
    if start.kind == TaskKind::Edit {
        if policy.mode(Capability::EditFiles) == GrantMode::Deny {
            return Err("Editing files is turned off for this project, so the task can't start. You can allow it again from the Chalk Desktop Agent on your computer.".to_string());
        }
        if policy.mode(Capability::ExecuteCommands) == GrantMode::Deny {
            return Err("Running commands is turned off for this project, so an editing task can't be built and tested. You can allow it again from the Chalk Desktop Agent on your computer.".to_string());
        }
    }

    // 5. Where to work. In the project folder, unless this task already has a copy with unfinished
    //    work, or another task is editing the same files right now.
    let engine_id = engine.id().to_string();
    let is_git = git::is_repo(&root).await;
    if start.kind == TaskKind::Edit && is_git && prior.is_some() {
        let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if let Some(wt) = kept_worktree(&ctx.dev, &start.task_id).filter(|wt| wt.repo == canonical && wt.task_id == start.task_id) {
            let lease = ctx.locks.acquire_isolated(&project.id, &start.task_id, start.kind, &start.intent_paths).map_err(|c| c.reason)?;
            let saved = Baseline::load(&ctx.dev, &start.task_id).ok().flatten();
            let resumed_baseline = saved.is_some();
            let baseline = match saved {
                Some(b) => b,
                None => capture_baseline(ctx, start, &wt.path).await?,
            };
            let note = "Continuing in this task's own copy of the project. Its changes go into your project when it is done.";
            return Ok(Prepared { project, engine, engine_id, lease, baseline, worktree: Some(wt), isolation_note: Some(note.to_string()), resumed_baseline });
        }
    }
    let lease = match ctx.locks.acquire(&project.id, &start.task_id, start.kind, &start.intent_paths) {
        Ok(lease) => lease,
        Err(conflict) if conflict.kind == ConflictKind::Overlap && is_git => {
            let lease = ctx.locks.acquire_isolated(&project.id, &start.task_id, start.kind, &start.intent_paths).map_err(|c| c.reason)?;
            let wt = Worktree::create(&root, &start.task_id)
                .await
                .map_err(|e| format!("{} A separate copy to work in could not be made either: {e}", conflict.reason))?;
            let baseline = match capture_baseline(ctx, start, &wt.path).await {
                Ok(b) => b,
                Err(e) => {
                    wt.remove().await;
                    return Err(e);
                }
            };
            if let Err(e) = save_worktree(&ctx.dev, &start.task_id, &wt) {
                eprintln!("chalk-agent: could not save the worktree record for {}: {e}", start.task_id);
            }
            let note = "Another task is editing this project right now, so this one works in a separate copy. Its changes go into your project when it is done.";
            return Ok(Prepared { project, engine, engine_id, lease, baseline, worktree: Some(wt), isolation_note: Some(note.to_string()), resumed_baseline: false });
        }
        Err(conflict) => return Err(conflict.reason),
    };

    // 6. What the task starts from (kept on disk so a restart can still report against it). A turn
    //    that was cut short left its changes in the project; they still belong to this task, as long
    //    as nothing was committed since.
    let mut saved = match prior {
        Some(TaskState::Succeeded | TaskState::CompletedUnverified) | None => None,
        Some(_) => Baseline::load(&ctx.dev, &start.task_id).ok().flatten(),
    };
    if let Some(b) = &saved
        && (b.head().map(str::to_string) != git::head(&root).await.unwrap_or(None) || b.branch().map(str::to_string) != git::branch(&root).await.unwrap_or(None))
    {
        saved = None;
    }
    let resumed_baseline = saved.is_some();
    let baseline = match saved {
        Some(b) => b,
        None => capture_baseline(ctx, start, &root).await?,
    };
    Ok(Prepared { project, engine, engine_id, lease, baseline, worktree: None, isolation_note: None, resumed_baseline })
}

async fn capture_baseline(ctx: &RunnerContext, start: &StartTask, root: &Path) -> Result<Baseline, String> {
    let baseline = Baseline::capture(root).await.map_err(|e| format!("Chalk could not record the project's current state: {e}"))?;
    if let Err(e) = baseline.save(&ctx.dev, &start.task_id) {
        eprintln!("chalk-agent: could not save the baseline for {}: {e}", start.task_id);
    }
    Ok(baseline)
}

// ───────────────────────────── small shared helpers ─────────────────────────────

/// The engine's final message as a summary: no code blocks, shortened.
pub(crate) fn summarize(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if !in_code {
                out.push_str("[code omitted]\n");
            }
            in_code = !in_code;
            continue;
        }
        if !in_code {
            out.push_str(line);
            out.push('\n');
        }
    }
    let out = out.trim().to_string();
    if out.chars().count() > max_chars {
        out.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…"
    } else {
        out
    }
}

/// One line for the registry's activity list.
pub(crate) fn one_line(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max_chars { flat.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…" } else { flat }
}

pub(crate) fn state_label(state: TaskState) -> &'static str {
    match state {
        TaskState::Succeeded => "Done and verified",
        TaskState::CompletedUnverified => "Done",
        TaskState::Failed => "Failed",
        TaskState::Cancelled => "Cancelled",
        TaskState::Interrupted => "Interrupted",
        TaskState::Rejected => "Not started",
        _ => "Working",
    }
}

pub(crate) fn task_ref(task_id: &str, kind: TaskKind, state: TaskState, summary: &str) -> TaskRef {
    TaskRef { task_id: task_id.to_string(), at: now_unix(), kind: Some(kind), state: Some(state), summary: one_line(summary, 200) }
}

/// Convenience used by the daemon and tests: the intent paths of a task, normalised the same way
/// the lock manager does.
pub fn normalized_scopes(paths: &[String]) -> Vec<String> {
    crate::tasklock::normalize_scopes(paths).unwrap_or_default()
}

/// Is `id` usable for a task directory?
pub fn valid_task_id(id: &str) -> bool {
    is_valid_id(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_never_contain_code_blocks() {
        let text = "I fixed the bug.\n```rust\nfn secret() {}\n```\nThen I ran the tests.";
        let s = summarize(text, 1000);
        assert!(!s.contains("fn secret"), "{s}");
        assert!(s.contains("I fixed the bug.") && s.contains("[code omitted]") && s.contains("ran the tests"), "{s}");
        assert!(summarize(&"a".repeat(5000), 100).chars().count() == 100);
    }
}
