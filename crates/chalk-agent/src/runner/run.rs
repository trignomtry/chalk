//! The life of one task: the run loop and everything it reacts to. See the module documentation of
//! [`super`] for the overall flow.

use super::labels::{self, is_edit_tool};
use super::meta::{self, TaskMeta};
use super::permissions::{Effects, JudgeEnv, Judgement, judge};
use super::review::{self, Review};
use super::scrub::Scrubber;
use super::verify::{self, Facts, pick_command, run_shell, tail_chars};
use super::{Prepared, RunnerContext, TaskControl, one_line, plain_approval, state_label, summarize, task_ref};
use crate::baseline::{AfterReport, Baseline, ChangeMonitor, ExternalSignal, ReportOptions};
use crate::devdir::is_valid_id;
use crate::engine::{
    BoxFuture, EngineError, EngineEvent, EngineRunSpec, EngineSession, PermissionKind, PermissionRequest,
};
use crate::git;
use crate::policy::{Access, AskInfo, PathGuard, Policy};
use crate::registry::CommandKind;
use crate::tasklock::{LeaseError, paths_overlap};
use crate::util::{display_path, new_id, now_unix};
use crate::worktree::{self, Worktree};
use chalk_protocol::{
    AgentEvent, ApprovalForm, ApprovalKind, ChangeKind, CheckResult, CheckStatus, Decision, DiffPayload, LlmEndpoint, LogStream,
    MAX_DIFF_BYTES, Outcome, PlanStatus, PlanStep, StartTask, TaskKind, TaskState, Verification,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, timeout, timeout_at};

// ───────────────────────────── emitting events ─────────────────────────────

/// Sends a task's events to the sink (the outbox) and keeps a local copy in `events.jsonl`.
/// Everything passes through the [`Scrubber`] on the way out.
pub(super) struct Emitter {
    sink: Arc<dyn crate::transport::EventSink>,
    file: Option<std::fs::File>,
    pub scrub: Scrubber,
}

impl Emitter {
    fn new(ctx: &RunnerContext, task_id: &str) -> Emitter {
        let file = if is_valid_id(task_id) {
            ctx.dev.task_dir(task_id).ok().and_then(|dir| {
                let mut opts = std::fs::OpenOptions::new();
                opts.create(true).append(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                opts.open(dir.join("events.jsonl")).ok()
            })
        } else {
            None
        };
        Emitter { sink: ctx.sink.clone(), file, scrub: Scrubber::none() }
    }

    pub(super) fn emit(&mut self, mut event: AgentEvent) {
        scrub_event(&mut event, &self.scrub);
        let env = self.sink.emit(event);
        if let Some(f) = &mut self.file
            && let Ok(mut line) = serde_json::to_vec(&env)
        {
            line.push(b'\n');
            let _ = f.write_all(&line);
        }
    }
}

fn scrub_outcome(o: &mut Outcome, s: &Scrubber) {
    o.summary = s.text(&o.summary);
    o.error = o.error.take().map(|e| s.text(&e));
    if let Some(v) = &mut o.verification {
        for n in &mut v.notes {
            *n = s.text(n);
        }
        for c in [&mut v.build, &mut v.tests] {
            c.command = c.command.take().map(|x| s.text(&x));
            c.output_tail = c.output_tail.take().map(|x| s.text(&x));
        }
    }
    if let Some(d) = &mut o.diff {
        d.patch = s.strict(&d.patch);
    }
}

fn scrub_event(event: &mut AgentEvent, s: &Scrubber) {
    match event {
        AgentEvent::Log { text, .. } | AgentEvent::Notice { text } => *text = s.text(text),
        AgentEvent::Activity { label, detail, .. } => {
            *label = s.text(label);
            *detail = detail.take().map(|d| s.text(&d));
        }
        AgentEvent::TaskState { message, .. } => *message = message.take().map(|m| s.text(&m)),
        AgentEvent::ApprovalRequested { approval, .. } => {
            approval.title = s.text(&approval.title);
            approval.detail = s.text(&approval.detail);
            approval.command = approval.command.take().map(|c| s.text(&c));
            for p in &mut approval.paths {
                *p = s.strict(p);
            }
        }
        AgentEvent::Retry { reason, .. } => *reason = s.text(reason),
        AgentEvent::UserMessage { text, .. } => *text = s.text(text),
        AgentEvent::Finished { outcome, .. } => scrub_outcome(outcome, s),
        _ => {}
    }
}

// ───────────────────────────── how a run ends ─────────────────────────────

enum End {
    /// The engine said it finished.
    Finished { summary: String },
    Failed { error: String },
    Cancelled,
    /// The agent is shutting down.
    ShutDown,
    /// The person chose not to continue after the project changed underneath the task.
    PauseDenied,
    Limit(String),
    LockLost,
    EngineGone(String),
    /// The engine stopped on its own account without finishing.
    EngineInterrupted,
}

enum Stop {
    Cancel,
    Shutdown,
}

async fn next_control(rx: &mut mpsc::UnboundedReceiver<TaskControl>) -> TaskControl {
    match rx.recv().await {
        Some(c) => c,
        None => std::future::pending().await,
    }
}

// ───────────────────────────── the entry points ─────────────────────────────

fn outcome_of(state: TaskState, summary: String, error: Option<String>, started: std::time::Instant) -> Outcome {
    Outcome {
        state,
        summary,
        error,
        verification: None,
        changed_files: Vec::new(),
        diff: None,
        commands_run: 0,
        duration_secs: started.elapsed().as_secs(),
        branch: None,
        head_before: None,
        head_after: None,
    }
}

pub(super) async fn reject_only(ctx: &RunnerContext, start: &StartTask, reason: &str) -> Outcome {
    let started = std::time::Instant::now();
    let mut em = Emitter::new(ctx, &start.task_id);
    let mut meta = if is_valid_id(&start.task_id) && is_valid_id(&start.project_id) {
        Some(TaskMeta::new(&start.task_id, &start.project_id, start.kind, &start.instruction))
    } else {
        None
    };
    finish_rejected(ctx, &mut em, meta.as_mut(), start, reason.to_string(), started).await
}

async fn finish_rejected(
    ctx: &RunnerContext,
    em: &mut Emitter,
    meta: Option<&mut TaskMeta>,
    start: &StartTask,
    reason: String,
    started: std::time::Instant,
) -> Outcome {
    let outcome = outcome_of(TaskState::Rejected, reason.clone(), Some(reason.clone()), started);
    em.emit(AgentEvent::TaskState { task_id: start.task_id.clone(), state: TaskState::Rejected, message: Some(reason.clone()) });
    em.emit(AgentEvent::Finished { task_id: start.task_id.clone(), outcome: Box::new(outcome.clone()) });
    if let Some(meta) = meta {
        meta.state = TaskState::Rejected;
        meta.summary = Some(reason.clone());
        meta.error = Some(reason.clone());
        let _ = meta.save(&ctx.dev);
    }
    if is_valid_id(&start.project_id) {
        let mut reg = ctx.registry.lock().await;
        if reg.get(&start.project_id).is_some() {
            let _ = reg.record_task(&start.project_id, task_ref(&start.task_id, start.kind, TaskState::Rejected, &reason));
        }
    }
    outcome
}

pub(super) async fn execute(
    ctx: &RunnerContext,
    start: StartTask,
    mut control: mpsc::UnboundedReceiver<TaskControl>,
    initial_messages: Vec<String>,
) -> Outcome {
    let started = std::time::Instant::now();
    let mut em = Emitter::new(ctx, &start.task_id);
    if !is_valid_id(&start.task_id) || !is_valid_id(&start.project_id) {
        return finish_rejected(ctx, &mut em, None, &start, "The task or project id is not valid, so nothing was started.".to_string(), started).await;
    }
    let mut meta = TaskMeta::new(&start.task_id, &start.project_id, start.kind, &start.instruction);
    if let Err(e) = meta.save(&ctx.dev) {
        eprintln!("chalk-agent: could not save the task's metadata: {e}");
    }
    em.emit(AgentEvent::TaskState { task_id: start.task_id.clone(), state: TaskState::Preflight, message: None });

    let prepared = match super::preflight(ctx, &start).await {
        Ok(p) => p,
        Err(reason) => return finish_rejected(ctx, &mut em, Some(&mut meta), &start, reason, started).await,
    };
    em.scrub = Scrubber::for_project(&prepared.project.path);
    execute_prepared(ctx, &start, &mut control, em, meta, started, prepared, None, initial_messages).await
}

/// Continue an ended task with another message from the person. Same session, same worktree and
/// conversation when the engine kept them, fresh verification and a fresh task token.
pub(super) async fn continue_task(
    ctx: &RunnerContext,
    cont: chalk_protocol::ContinueTask,
    mut control: mpsc::UnboundedReceiver<TaskControl>,
) -> Outcome {
    let started = std::time::Instant::now();
    let mut em = Emitter::new(ctx, &cont.task_id);
    let start = StartTask {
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
    };
    if !is_valid_id(&start.task_id) || !is_valid_id(&start.project_id) {
        return finish_rejected(ctx, &mut em, None, &start, "The task or project id is not valid, so nothing was continued.".to_string(), started).await;
    }
    let prior = match TaskMeta::load(&ctx.dev, &start.task_id) {
        Ok(Some(m)) if m.project_id == start.project_id => m,
        _ => {
            let mut meta = TaskMeta::new(&start.task_id, &start.project_id, start.kind, &start.instruction);
            return finish_rejected(
                ctx,
                &mut em,
                Some(&mut meta),
                &start,
                "This computer has no record of this task, so it could not be continued.".to_string(),
                started,
            )
            .await;
        }
    };
    let prior_state = prior.state;
    let resume_session = prior.session_id.clone();
    let mut meta = prior;
    meta.kind = start.kind;
    let follow = format!("{} — follow-up: {}", meta.instruction.trim(), start.instruction.trim());
    meta.instruction = follow.chars().take(2000).collect();
    meta.state = TaskState::Preflight;
    meta.finished_at = None;
    meta.summary = None;
    meta.error = None;
    let _ = meta.save(&ctx.dev);
    em.emit(AgentEvent::TaskState { task_id: start.task_id.clone(), state: TaskState::Preflight, message: None });
    let prepared = match super::preflight_continue(ctx, &start, prior_state).await {
        Ok(p) => p,
        Err(reason) => return finish_rejected(ctx, &mut em, Some(&mut meta), &start, reason, started).await,
    };
    em.scrub = Scrubber::for_project(&prepared.project.path);
    execute_prepared(ctx, &start, &mut control, em, meta, started, prepared, resume_session, Vec::new()).await
}

#[allow(clippy::too_many_arguments)]
async fn execute_prepared(
    ctx: &RunnerContext,
    start: &StartTask,
    control: &mut mpsc::UnboundedReceiver<TaskControl>,
    mut em: Emitter,
    mut meta: TaskMeta,
    started: std::time::Instant,
    prepared: Prepared,
    resume_session: Option<String>,
    initial_messages: Vec<String>,
) -> Outcome {
    let Prepared { project, engine, engine_id, lease, baseline, worktree, isolation_note } = prepared;
    let main_root = match std::fs::canonicalize(&project.path) {
        Ok(r) => r,
        Err(_) => project.path.clone(),
    };
    let source_branch = worktree.as_ref().and_then(|w| w.source_branch.clone()).or_else(|| baseline.branch().map(str::to_string));
    let root = worktree.as_ref().map(|w| w.path.clone()).unwrap_or_else(|| main_root.clone());
    let guard = match PathGuard::new(&root) {
        Ok(g) => g,
        Err(e) => {
            drop(lease);
            if let Some(wt) = &worktree {
                wt.remove().await;
            }
            return finish_rejected(ctx, &mut em, Some(&mut meta), start, format!("The project folder can't be used: {e}"), started).await;
        }
    };
    meta.engine = Some(engine_id.clone());
    meta.branch = source_branch.clone();
    meta.head_before = baseline.head().map(str::to_string);
    em.emit(AgentEvent::TaskAccepted {
        task_id: start.task_id.clone(),
        branch: source_branch.clone(),
        head: baseline.head().map(str::to_string),
        dirty_files: baseline.dirty_count(),
        engine: engine_id.clone(),
    });
    if let Some(note) = isolation_note {
        em.emit(AgentEvent::Log {
            task_id: start.task_id.clone(),
            stream: LogStream::System,
            text: note,
        });
    }

    // A follow-up ("keep going") continues from the changes the earlier task left in its kept
    // worktree, instead of starting over from the project as it is.
    let mut carried: Vec<String> = Vec::new();
    let mut parent_worktree: Option<Worktree> = None;
    if let (Some(parent_id), Some(wt)) = (start.parent_task_id.as_deref(), worktree.as_ref()) {
        let note = match carry_over(ctx, parent_id, &start.task_id, wt).await {
            Ok(Some((pw, paths))) => {
                let note = format!("Continuing from the earlier task's unfinished changes ({} file(s)).", paths.len());
                carried = paths;
                parent_worktree = Some(pw);
                Some(note)
            }
            Ok(None) => None,
            Err(e) => Some(format!("The earlier task's unfinished changes could not be carried over ({e}), so this task starts from your project as it is.")),
        };
        if let Some(text) = note {
            em.emit(AgentEvent::Log { task_id: start.task_id.clone(), stream: LogStream::System, text });
        }
    }

    let monitor = ChangeMonitor::new(&baseline, &start.intent_paths);
    let spec = EngineRunSpec {
        task_id: start.task_id.clone(),
        project_root: root.clone(),
        kind: start.kind,
        instruction: start.instruction.clone(),
        context: engine_context(start, &carried),
        llm: start.llm.clone().unwrap_or_else(placeholder_llm),
        engine_home: ctx.dev.root().join("engines").join(&engine_id).join(&start.task_id),
        resume_session,
        deny_paths: deny_paths(&root),
        allow_edit: start.kind == TaskKind::Edit,
    };
    let _ = crate::devdir::create_dir_private(&spec.engine_home);

    let heartbeat_every = (ctx.locks.config().stale_after / 3).max(Duration::from_secs(1));
    let max_minutes = start.limits.max_minutes.max(1);
    let deadline = Instant::now() + ctx.config.minute * max_minutes;
    let mut run = Run {
        ctx,
        start,
        em,
        meta,
        started,
        deadline,
        blocked_since: None,
        not_counted: Duration::ZERO,
        in_checks: false,
        check_incomplete: false,
        wrap_up_sent: false,
        root,
        guard,
        baseline,
        monitor,
        lease: Some(lease),
        engine: engine.clone(),
        engine_id: engine_id.clone(),
        main_root,
        source_branch,
        worktree,
        parent_worktree,
        session: Box::new(DeadSession),
        events: closed_receiver(),
        events_closed: false,
        session_started: false,
        spec: spec.clone(),
        pending_steering: initial_messages.into(),
        retry_rounds: 0,
        state: TaskState::Preflight,
        pending: BTreeMap::new(),
        review_cache: HashMap::new(),
        pause: None,
        interrupts_outstanding: 0,
        commands_run: 0,
        unmatched_allows: 0,
        allowed_shell: VecDeque::new(),
        shell_reqs: BTreeMap::new(),
        denied_shell: VecDeque::new(),
        started_unmatched: Vec::new(),
        shell_running: BTreeMap::new(),
        git_depth: 0,
        text_buf: String::new(),
        recent_text: String::new(),
        last_text_flush: Instant::now(),
        announced: BTreeSet::new(),
        emitted_changes: BTreeMap::new(),
        files_dirty: false,
        last_reconcile: Instant::now(),
        suspects: Vec::new(),
        reasons: Vec::new(),
        flagged_external: BTreeSet::new(),
        external_ref_moved: false,
        last_monitor: Instant::now(),
        last_progress: Instant::now(),
        last_heartbeat: Instant::now(),
        heartbeat_every,
        reported_monitor_error: false,
    };
    for path in &carried {
        run.announce_edit(path);
    }
    if !carried.is_empty() {
        run.files_dirty = true;
    }
    run.set_state(TaskState::Running, None);
    let end = run.run_engine(control).await;
    run.finish(end, control).await
}

fn placeholder_llm() -> LlmEndpoint {
    LlmEndpoint { base_url: String::new(), api_key: String::new(), model: String::new(), context_window: None, supports_images: false, expires_at: 0 }
}

fn closed_receiver() -> mpsc::Receiver<EngineEvent> {
    let (_tx, rx) = mpsc::channel(1);
    rx
}

/// Does this engine error look like a temporary problem worth retrying automatically? Auth
/// refusals, malformed requests, exhausted allowances and explicit failures stay permanent.
fn is_transient_engine_error(error: &str) -> bool {
    let e = error.to_lowercase();
    if e.contains("credentials")
        || e.contains("no allowance")
        || e.contains("could not accept")
        || e.contains("rejected this task")
        || e.contains("not valid")
        || e.contains("gave up")
    {
        return false;
    }
    [
        "could not be reached",
        "not responding",
        "temporarily unavailable",
        "rate limit",
        "connection to the model service was interrupted",
        "returned an empty answer",
        "made no progress",
        "could not be started",
        "did not start in time",
        "did not provide a way to follow",
        "stopped without saying",
        "stopped unexpectedly",
        "stopped and could not continue",
        "did not respond when asked",
        "could not continue after",
        "coding assistant stopped",
        "model service could not",
        "interrupted",
        "timed out",
        "timeout",
    ]
    .iter()
    .any(|needle| e.contains(needle))
}

/// The message sent to the engine to nudge it after a transient failure.
fn retry_prompt(attempt: u32, max: u32, error: &str) -> String {
    format!(
        "Your previous step stopped because: {}. This is an automatic retry (attempt {attempt} of {max}). \
Continue the task from where you left off: re-read the files that matter, check your checklist so you do not repeat work that is already finished, and finish with a short summary of what you did and what you verified. \
Do not reset, stash, discard or clean existing work.",
        one_line(error, 400)
    )
}

/// Apply the changes an earlier task left in its kept worktree to this task's worktree. `Ok(None)`
/// when there is nothing to carry over (the earlier task's work was applied, or it changed nothing).
async fn carry_over(ctx: &RunnerContext, parent_id: &str, own_id: &str, wt: &Worktree) -> Result<Option<(Worktree, Vec<String>)>, String> {
    if !is_valid_id(parent_id) || parent_id == own_id {
        return Ok(None);
    }
    let Ok(Some(meta)) = TaskMeta::load(&ctx.dev, parent_id) else { return Ok(None) };
    if !meta.state.is_final() {
        return Err("the earlier task is still running".to_string());
    }
    let Some(parent) = super::kept_worktree(&ctx.dev, parent_id) else { return Ok(None) };
    if parent.repo != wt.repo {
        return Ok(None);
    }
    let patch = parent.patch().await.map_err(|e| e.to_string())?;
    if patch.is_empty() {
        return Ok(None);
    }
    let paths = wt.apply_into(&patch).await.map_err(|e| e.to_string())?;
    Ok(Some((parent, paths)))
}

/// Background for the engine: what Chalk remembered plus the rules of this task.
fn engine_context(start: &StartTask, carried: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = &start.context
        && !c.trim().is_empty()
    {
        parts.push(c.trim().to_string());
    }
    let mut rules: Vec<String> = Vec::new();
    if start.kind == TaskKind::Inspect {
        rules.push("This is a read-only task: prefer reading and explaining. An edit needs the person's approval and makes the task no longer count as unchanged.".to_string());
    }
    if !start.intent_paths.is_empty() {
        rules.push(format!("The files this task is expected to change: {}. Keep changes inside them where you can.", start.intent_paths.join(", ")));
    }
    if !carried.is_empty() {
        rules.push(format!(
            "This continues an earlier task that did not finish. Its changes are already in the files ({}): build on them instead of starting over, and check what still needs doing.",
            list_some(carried)
        ));
    }
    rules.push("All tools are enabled like the OpenCode desktop Build agent; reading .env or .env.* files (except .env.example) asks the person first. Chalk's local safety checks may also ask before destructive or risky actions; wait for the answer when asked and never try to get around a refusal.".to_string());
    rules.push("Prefer the built-in read, grep, glob, edit and write tools over shell commands for reading, searching and editing; use parallel tool calls, Code Mode or subagents for independent work at once.".to_string());
    rules.push(format!(
        "This task has a {} minute time limit of working time (waiting for the person's answers does not count). Near the end you will receive a wrap-up reminder: stop exploring, finish the current change, delete scratch files, rebuild generated artifacts, run the relevant checks and write your final summary. Do not leave commands running in the background when you finish: Chalk stops them before it runs the project's own checks.",
        start.limits.max_minutes
    ));
    parts.push(format!("Rules from Chalk for this task:\n- {}", rules.join("\n- ")));
    Some(parts.join("\n\n"))
}

/// Project-relative globs the engine must ask the person about before reading or editing: the usual
/// secret names plus every sensitive file actually present in the project.
pub(super) fn deny_paths(root: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = [
        "**/.env",
        "**/.env.local",
        "**/.env.*.local",
        "**/.env.production",
        "**/.env.development",
        "**/.env.staging",
        "**/.env.test",
        "**/*.pem",
        "**/*.key",
        "**/*.p12",
        "**/*.pfx",
        "**/*.jks",
        "**/*.keystore",
        "**/*.kdbx",
        "**/*.tfstate",
        "**/*.tfvars",
        "**/id_rsa*",
        "**/id_ed25519*",
        "**/id_ecdsa*",
        "**/id_dsa*",
        "**/.npmrc",
        "**/.pypirc",
        "**/.netrc",
        "**/.git-credentials",
        "**/.htpasswd",
        "**/.pgpass",
        "**/credentials",
        "**/credentials.json",
        "**/secrets.json",
        "**/secrets.yml",
        "**/secrets.yaml",
        "**/service-account*.json",
        "**/.ssh/**",
        "**/.aws/**",
        "**/.gnupg/**",
        "**/.kube/**",
        ".git/config",
        ".git/credentials",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // Plus the concrete files found in the work tree (a bounded walk).
    let mut stack: Vec<(std::path::PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    let mut seen = 0usize;
    let mut found = 0usize;
    while let Some((dir, rel, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 20_000 || found >= 400 {
                return out;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < 6 && name != ".git" && !crate::index::is_noise_dir(&name) {
                    stack.push((e.path(), child_rel, depth + 1));
                }
            } else if crate::policy::is_sensitive(&child_rel) {
                found += 1;
                out.push(child_rel);
            }
        }
    }
    out
}

// ───────────────────────────── a session that does nothing ─────────────────────────────

/// Stands in for the engine session until (or unless) the real one has started.
struct DeadSession;

impl EngineSession for DeadSession {
    fn take_events(&mut self) -> Option<mpsc::Receiver<EngineEvent>> {
        None
    }
    fn reply_permission(&self, _id: &str, _allow: bool, _message: Option<&str>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }
    fn reply_question(&self, _id: &str, _answer: Option<serde_json::Value>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Ok(()) })
    }
    fn send_message(&self, _text: &str) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async { Err(EngineError("the coding assistant is not running".to_string())) })
    }
    fn interrupt(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn session_id(&self) -> Option<String> {
        None
    }
}

// ───────────────────────────── the run ─────────────────────────────

struct Pending {
    /// The engine's own permission request id (none for the external-change pause or a question).
    engine_req: Option<String>,
    /// The engine's form id when this approval is a question.
    form_id: Option<String>,
    ask: AskInfo,
    effects: Effects,
    asked: Instant,
    external: bool,
}

struct Pause {
    changed: BTreeSet<String>,
    notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SuspectKind {
    /// Changed outside the declared scope.
    Outside,
    /// A file the person already had modified when the task began.
    Prior,
    /// Inside the scope but never announced by the engine.
    Unattributed,
}

struct Suspect {
    path: String,
    kind: SuspectKind,
    seen: Instant,
}

enum Reason {
    Branch { from: Option<String>, to: Option<String> },
    Head { from: Option<String>, to: Option<String> },
    Files { paths: Vec<String>, kind: SuspectKind },
}

/// What to do with a request the local policy flagged as possibly risky.
enum ReviewFlow {
    Allow,
    Deny(String),
    AskUser,
}

struct ShellInfo {
    git: bool,
    command: String,
}

struct Run<'a> {
    ctx: &'a RunnerContext,
    start: &'a StartTask,
    em: Emitter,
    meta: TaskMeta,
    started: std::time::Instant,
    /// The task's overall time limit (engine turns and fix-up turns). It moves later by the time
    /// that does not count: waiting for the person and running the project's own checks.
    deadline: Instant,
    /// Since when the task is waiting for the person (an approval or a pause), if it is.
    blocked_since: Option<Instant>,
    /// Time so far that does not count against the limit.
    not_counted: Duration,
    /// The project's own checks are running: their time is counted as a whole, not per approval.
    in_checks: bool,
    /// A check ran out of time or was killed, so the result is not verified.
    check_incomplete: bool,
    wrap_up_sent: bool,
    root: std::path::PathBuf,
    guard: PathGuard,
    baseline: Baseline,
    monitor: ChangeMonitor,
    lease: Option<crate::tasklock::Lease>,
    /// The engine that ran this task, kept for an automatic merge pass if one is needed.
    engine: Arc<dyn crate::engine::CodingEngine>,
    engine_id: String,
    /// The person's real project folder (the worktree lives under it).
    main_root: std::path::PathBuf,
    /// The branch the person had checked out.
    source_branch: Option<String>,
    /// The isolated worktree this task edits, when one was made.
    worktree: Option<Worktree>,
    /// The kept worktree of the earlier task this one continues; its changes were carried over and
    /// it is removed once this task's changes are in the project.
    parent_worktree: Option<Worktree>,
    session: Box<dyn EngineSession>,
    events: mpsc::Receiver<EngineEvent>,
    events_closed: bool,
    /// Has the current engine process been started and taken its event stream?
    session_started: bool,
    /// The engine run spec, kept so a lost engine can be restarted with the same session id.
    spec: EngineRunSpec,
    /// Messages from the person waiting to be handed to the engine (steering). They are delivered
    /// before the next model call, never while the task is paused.
    pending_steering: VecDeque<String>,
    /// Runner-level automatic retries used so far in this turn.
    retry_rounds: u32,
    state: TaskState,
    pending: BTreeMap<String, Pending>,
    /// Safety reviewer decisions already made in this task, by [`review::cache_key`].
    review_cache: HashMap<String, Review>,
    pause: Option<Pause>,
    interrupts_outstanding: u32,
    commands_run: u32,
    unmatched_allows: u32,
    allowed_shell: VecDeque<(String, Effects)>,
    /// Shell permission requests not answered yet: request id to command.
    shell_reqs: BTreeMap<String, String>,
    /// Commands that were refused; the engine may still report them as (failed) tool calls.
    denied_shell: VecDeque<String>,
    /// Shell tools counted when they started, before any permission request named them (the native
    /// engine announces the tool first and asks second): command and tool id. The answer to the request
    /// finds them here, so each command is counted once, and a refused one is not counted at all.
    started_unmatched: Vec<(String, String)>,
    shell_running: BTreeMap<String, ShellInfo>,
    git_depth: u32,
    text_buf: String,
    recent_text: String,
    last_text_flush: Instant,
    announced: BTreeSet<String>,
    emitted_changes: BTreeMap<String, (ChangeKind, u32, u32, bool)>,
    files_dirty: bool,
    last_reconcile: Instant,
    suspects: Vec<Suspect>,
    /// Reasons to pause that were noticed since the last evaluation.
    reasons: Vec<Reason>,
    flagged_external: BTreeSet<String>,
    /// The branch or HEAD moved in a way the task did not cause.
    external_ref_moved: bool,
    last_monitor: Instant,
    last_progress: Instant,
    last_heartbeat: Instant,
    heartbeat_every: Duration,
    reported_monitor_error: bool,
}

fn short(h: &str) -> &str {
    &h[..h.len().min(8)]
}

fn list_some(paths: &[String]) -> String {
    let shown: Vec<&str> = paths.iter().take(6).map(String::as_str).collect();
    let more = paths.len().saturating_sub(6);
    if more > 0 { format!("{} and {more} more", shown.join(", ")) } else { shown.join(", ") }
}

/// A file name that looks like a temporary probe or backup rather than part of the project.
fn looks_like_scratch(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with(".tmp") || name.contains(".tmp-") || name.ends_with(".tmp") || name.ends_with(".bak") || name.ends_with(".orig") || name.ends_with(".rej")
}

impl Run<'_> {
    fn task_id(&self) -> String {
        self.start.task_id.clone()
    }

    // ── small emitters ──

    fn set_state(&mut self, state: TaskState, message: Option<String>) {
        if self.state == state && message.is_none() {
            return;
        }
        let blocked = matches!(state, TaskState::WaitingApproval | TaskState::Paused);
        match (self.blocked_since, blocked) {
            (None, true) if !self.in_checks => self.blocked_since = Some(Instant::now()),
            (Some(since), false) => {
                self.blocked_since = None;
                self.hold_time(since.elapsed());
            }
            _ => {}
        }
        self.state = state;
        self.meta.state = state;
        if let Err(e) = self.meta.save(&self.ctx.dev) {
            eprintln!("chalk-agent: could not save the task's metadata: {e}");
        }
        let task_id = self.task_id();
        self.em.emit(AgentEvent::TaskState { task_id, state, message });
    }

    /// Time that does not count against the task's limit (waiting for the person, running the
    /// project's checks): the limit moves later by as much.
    fn hold_time(&mut self, d: Duration) {
        self.not_counted += d;
        self.deadline += d;
    }

    /// When the time limit is reached, counting a wait for the person that is still going on.
    fn effective_deadline(&self) -> Instant {
        self.deadline + self.blocked_since.map(|t| t.elapsed()).unwrap_or_default()
    }

    /// Seconds of working time so far (what the limit is about). `Instant` does not advance while
    /// the computer sleeps, so sleep is left out as well.
    fn limit_secs(&self) -> u64 {
        let held = self.not_counted + self.blocked_since.map(|t| t.elapsed()).unwrap_or_default();
        self.started.elapsed().saturating_sub(held).as_secs()
    }

    /// Running, waiting for an approval, or paused: whichever is true right now.
    fn refresh_state(&mut self, message: Option<String>) {
        let want = if self.pause.is_some() {
            TaskState::Paused
        } else if !self.pending.is_empty() {
            TaskState::WaitingApproval
        } else {
            TaskState::Running
        };
        self.set_state(want, message);
    }

    fn log(&mut self, stream: LogStream, text: String) {
        let task_id = self.task_id();
        self.em.emit(AgentEvent::Log { task_id, stream, text });
    }

    fn log_system(&mut self, text: impl Into<String>) {
        self.log(LogStream::System, text.into());
    }

    fn activity(&mut self, label: String, tool: Option<String>, detail: Option<String>) {
        self.activity_with_plan(label, tool, detail, None);
    }

    fn activity_with_plan(&mut self, label: String, tool: Option<String>, detail: Option<String>, plan: Option<Vec<PlanStep>>) {
        let task_id = self.task_id();
        self.em.emit(AgentEvent::Activity { task_id, label, tool, detail, plan });
    }

    /// Send buffered engine text as one log event. Unless `force`, only whole words are sent so a
    /// secret split across two chunks is not cut in the middle.
    fn flush_text(&mut self, force: bool) {
        self.last_text_flush = Instant::now();
        if self.text_buf.trim().is_empty() {
            if force {
                self.text_buf.clear();
            }
            return;
        }
        let text = if force {
            std::mem::take(&mut self.text_buf)
        } else {
            match self.text_buf.rfind(char::is_whitespace) {
                Some(i) => {
                    let cut = i + self.text_buf[i..].chars().next().map_or(1, char::len_utf8);
                    let rest = self.text_buf.split_off(cut);
                    std::mem::replace(&mut self.text_buf, rest)
                }
                None if self.text_buf.len() > 4000 => std::mem::take(&mut self.text_buf),
                None => return,
            }
        };
        if !text.trim().is_empty() {
            self.log(LogStream::Engine, text);
        }
    }

    // ── talking to the engine ──

    async fn reply(&mut self, id: &str, allow: bool, message: Option<&str>) {
        // A busy computer can drop the local connection to the engine; one more try is cheap, and an
        // answer that never arrives leaves the engine waiting until its own watchdog gives up.
        for attempt in 0..2 {
            let call = self.session.reply_permission(id, allow, message);
            let err = match timeout(self.ctx.config.engine_call_timeout, call).await {
                Ok(Ok(())) => return,
                Ok(Err(e)) => {
                    let text = e.to_string();
                    if text.contains("no longer pending") {
                        self.log_system(format!("Could not answer the coding assistant: {text}"));
                        return;
                    }
                    format!("Could not answer the coding assistant: {text}")
                }
                Err(_) => "The coding assistant did not take the answer in time.".to_string(),
            };
            if attempt == 1 {
                self.log_system(err);
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn deny(&mut self, id: &str, message: &str) {
        if let Some(cmd) = self.shell_reqs.remove(id) {
            if let Some(i) = self.started_unmatched.iter().position(|(c, _)| *c == cmd) {
                // Its tool was counted when it started, but it will never run.
                let (_, tool_id) = self.started_unmatched.remove(i);
                self.shell_running.remove(&tool_id);
                self.commands_run = self.commands_run.saturating_sub(1);
            } else {
                self.denied_shell.push_back(cmd);
            }
        }
        self.reply(id, false, Some(message)).await;
    }

    async fn current_policy(&self) -> Policy {
        let reg = self.ctx.registry.lock().await;
        reg.policy(&self.start.project_id).unwrap_or_default()
    }

    // ── file bookkeeping ──

    fn rel_of(&self, path: &str) -> Option<String> {
        self.guard.resolve(path, Access::Read).ok().map(|r| r.relative).filter(|r| !r.is_empty())
    }

    fn announce_edit(&mut self, path: &str) {
        if let Some(rel) = self.rel_of(path) {
            self.monitor.note_engine_edit(&rel);
            self.announced.insert(rel);
        }
    }

    fn scope(&self) -> Vec<String> {
        super::normalized_scopes(&self.start.intent_paths)
    }

    /// Called when a request is about to be allowed: tell the change monitor about the edit and,
    /// for a fallback task in the main tree, widen the lease if it reaches beyond its declared files.
    fn prepare_allow(&mut self, fx: &Effects) -> Result<(), String> {
        if fx.edited.is_empty() {
            return Ok(());
        }
        let scope = self.scope();
        if self.start.kind == TaskKind::Edit && !scope.is_empty() {
            let outside: Vec<String> =
                fx.edited.iter().filter(|p| !scope.iter().any(|s| paths_overlap(p, s))).cloned().collect();
            if !outside.is_empty() {
                if let Some(lease) = &mut self.lease {
                    lease
                        .widen(&outside)
                        .map_err(|c| format!("{} Stay within the files this task declared, or ask for a new task.", c.reason))?;
                }
                self.log_system(format!("The task is also changing {}, which it did not list up front.", list_some(&outside)));
            }
        }
        for p in &fx.edited {
            self.monitor.note_engine_edit(p);
            self.announced.insert(p.clone());
        }
        self.files_dirty = true;
        Ok(())
    }

    /// Allow a request (after the final checks) and, for a shell command, count it.
    async fn grant(&mut self, req_id: &str, fx: Effects) {
        match self.prepare_allow(&fx) {
            Err(message) => {
                self.log_system(format!("Refused: {message}"));
                self.deny(req_id, &message).await;
            }
            Ok(()) => {
                self.shell_reqs.remove(req_id);
                if let Some(cmd) = fx.shell.clone() {
                    if let Some(i) = self.started_unmatched.iter().position(|(c, _)| *c == cmd) {
                        // Its tool already started and was counted then.
                        self.started_unmatched.remove(i);
                    } else {
                        self.commands_run += 1;
                        self.unmatched_allows += 1;
                        self.allowed_shell.push_back((cmd, fx));
                    }
                }
                self.reply(req_id, true, None).await;
            }
        }
    }

    // ── engine events ──

    async fn on_engine_event(&mut self, ev: EngineEvent) -> Option<End> {
        match ev {
            EngineEvent::Started { session_id } => {
                if let Some(s) = session_id {
                    self.meta.session_id = Some(s);
                    let _ = self.meta.save(&self.ctx.dev);
                }
                None
            }
            EngineEvent::Text { text } => {
                self.recent_text.push_str(&text);
                if self.recent_text.len() > 12_000 {
                    let cut = self.recent_text.len() - 8_000;
                    let boundary = (cut..self.recent_text.len()).find(|i| self.recent_text.is_char_boundary(*i)).unwrap_or(cut);
                    self.recent_text.drain(..boundary);
                }
                self.text_buf.push_str(&text);
                if self.text_buf.len() >= 1800 {
                    self.flush_text(false);
                }
                None
            }
            EngineEvent::ToolStarted { id, tool, title, paths, command } => self.on_tool_started(id, tool, title, paths, command).await,
            EngineEvent::ToolFinished { id, ok, detail } => self.on_tool_finished(id, ok, detail).await,
            EngineEvent::FileEdited { path } => {
                self.announce_edit(&path);
                self.files_dirty = true;
                None
            }
            EngineEvent::Permission(req) => self.on_permission(req).await,
            EngineEvent::Question { id, title, fields } => {
                self.on_question(id, title, fields).await;
                None
            }
            EngineEvent::Plan { steps } => {
                let next = steps
                    .iter()
                    .find(|s| s.status == PlanStatus::InProgress)
                    .or_else(|| steps.iter().find(|s| s.status == PlanStatus::Pending))
                    .map(|s| s.title.clone());
                self.activity_with_plan("Updated the checklist".to_string(), Some("plan".to_string()), next, Some(steps));
                None
            }
            EngineEvent::Usage { .. } => None,
            EngineEvent::Retry { attempt, max_attempts, reason, wait_secs: _ } => {
                // Kept to the original activity event so older deployed servers keep accepting
                // the agent's event batches during a staggered release.
                self.activity(
                    format!("Retrying the model call (attempt {attempt} of {})", max_attempts.max(attempt)),
                    None,
                    Some(one_line(&reason, 200)),
                );
                None
            }
            EngineEvent::Finished { summary } => {
                let summary = if summary.trim().is_empty() { self.recent_text.clone() } else { summary };
                Some(End::Finished { summary })
            }
            EngineEvent::Failed { error } => Some(End::Failed { error }),
            EngineEvent::Interrupted => {
                if self.interrupts_outstanding > 0 {
                    self.interrupts_outstanding -= 1;
                    None
                } else {
                    Some(End::EngineInterrupted)
                }
            }
        }
    }

    async fn on_tool_started(&mut self, id: String, tool: String, title: String, paths: Vec<String>, command: Option<String>) -> Option<End> {
        self.flush_text(true);
        self.recent_text.clear();
        let label = labels::describe_tool(&self.root, &tool, &title, &paths, command.as_deref());
        self.activity(label.label, Some(tool.clone()), label.detail);
        if let Some(cmd) = command {
            if let Some(i) = self.denied_shell.iter().position(|c| *c == cmd) {
                // A refused command shows up as a failed tool call: it never ran, so it is not counted.
                self.denied_shell.remove(i);
                return None;
            }
            let fx = match self.allowed_shell.iter().position(|(c, _)| *c == cmd) {
                Some(i) => self.allowed_shell.remove(i).map(|(_, fx)| fx).unwrap_or_default(),
                None => Effects::default(),
            };
            if self.unmatched_allows > 0 {
                self.unmatched_allows -= 1;
            } else {
                self.commands_run += 1;
                if self.commands_run > self.start.limits.max_commands {
                    return Some(End::Limit(format!("Stopped after reaching the limit of {} commands.", self.start.limits.max_commands)));
                }
                self.started_unmatched.push((cmd.clone(), id.clone()));
            }
            if fx.git {
                self.git_depth += 1;
            }
            self.shell_running.insert(id, ShellInfo { git: fx.git, command: cmd });
        } else if is_edit_tool(&tool) && self.start.kind == TaskKind::Edit {
            for p in &paths {
                self.announce_edit(p);
            }
            self.files_dirty = true;
        }
        None
    }

    async fn on_tool_finished(&mut self, id: String, ok: bool, detail: Option<String>) -> Option<End> {
        if let Some(d) = detail.filter(|d| !d.trim().is_empty()) {
            let text = if ok { d } else { format!("A step did not succeed: {d}") };
            self.log(LogStream::Engine, tail_chars(&text, 2000));
        }
        if let Some(i) = self.started_unmatched.iter().position(|(_, tool_id)| *tool_id == id) {
            let (cmd, _) = self.started_unmatched.remove(i);
            if !ok && self.shell_reqs.values().any(|c| *c == cmd) {
                // The engine gave up on it (a pause interrupted it) while it still waited for an
                // answer: it never ran, so it is not counted.
                self.commands_run = self.commands_run.saturating_sub(1);
            }
        }
        if let Some(info) = self.shell_running.remove(&id) {
            // Whatever the command touched is the task's own doing.
            if let Err(e) = self.monitor.absorb_changes_as_engine().await {
                self.log_system(format!("Could not compare the project after a command: {e}"));
            }
            if info.git {
                self.git_depth = self.git_depth.saturating_sub(1);
                self.after_git_command().await;
            }
            self.files_dirty = true;
        } else {
            self.files_dirty = true;
        }
        None
    }

    /// A git command the task ran (for example a commit it was allowed to make) moved HEAD or the
    /// branch on purpose: tell the monitor so it is not called an outside change.
    async fn after_git_command(&mut self) {
        if let Ok(Some(head)) = git::head(&self.root).await {
            self.monitor.expect_head(head);
        }
        match self.monitor.poll().await {
            Ok(signals) => {
                for s in signals {
                    match s {
                        ExternalSignal::BranchChanged { .. } | ExternalSignal::HeadMoved { .. } => {
                            self.log_system("The branch or the latest commit changed because of a command that was approved for this task.");
                        }
                        other => self.note_signal(other),
                    }
                }
            }
            Err(e) => self.log_system(format!("Could not compare the project after a git command: {e}")),
        }
    }

    // ── permissions ──

    async fn on_permission(&mut self, req: PermissionRequest) -> Option<End> {
        if req.kind == PermissionKind::Shell {
            self.shell_reqs.insert(req.id.clone(), req.command.clone().unwrap_or_else(|| req.title.clone()));
        }
        if self.pause.is_some() {
            self.deny(&req.id, "The task is paused because the project changed. Wait until the person decides.").await;
            return None;
        }
        if req.kind == PermissionKind::Shell && self.commands_run >= self.start.limits.max_commands {
            self.deny(&req.id, "The limit on commands for this task has been reached.").await;
            return Some(End::Limit(format!("Stopped after reaching the limit of {} commands.", self.start.limits.max_commands)));
        }
        let policy = self.current_policy().await;
        let judgement = judge(&JudgeEnv { kind: self.start.kind, policy: &policy, guard: &self.guard }, &req);
        match judgement {
            Judgement::Allow(fx) => self.grant(&req.id, fx).await,
            Judgement::Deny(message) => {
                self.log_system(format!("Refused \"{}\": {message}", one_line(&req.command.clone().unwrap_or_else(|| req.title.clone()), 120)));
                self.deny(&req.id, &message).await;
            }
            Judgement::Ask(info, fx) => {
                let mut info = *info;
                match self.review_flow(&req, &mut info).await {
                    ReviewFlow::Allow => self.grant(&req.id, fx).await,
                    ReviewFlow::Deny(message) => {
                        self.log_system(format!("Refused \"{}\": {message}", one_line(&req.command.clone().unwrap_or_else(|| req.title.clone()), 120)));
                        self.deny(&req.id, &message).await;
                    }
                    ReviewFlow::AskUser => self.raise_approval(Some(req.id.clone()), info, fx),
                }
            }
        }
        None
    }

    /// Ask the safety reviewer about a flagged request, caching the answer for this task. `None`
    /// means no reviewer could answer and the caller should fall back to the person.
    async fn review_action(&mut self, req: &PermissionRequest, info: &AskInfo) -> Option<Review> {
        let key = review::cache_key(info, req);
        if let Some(decision) = self.review_cache.get(&key) {
            return Some(decision.clone());
        }
        let llm = self.start.llm.clone()?;
        if llm.base_url.trim().is_empty() || llm.api_key.trim().is_empty() || llm.model.trim().is_empty() {
            return None;
        }
        let decision = review::review(&llm, self.ctx.config.review_timeout, &self.meta.instruction, req, info).await?;
        // Network/install decisions are shared across that capability for speed; a reviewer "ask"
        // there is not shared, so a different URL or package gets its own look before bothering
        // the person again.
        let kind_shared = matches!(info.kind, ApprovalKind::Network | ApprovalKind::Install);
        if !(kind_shared && decision.verdict == review::Verdict::Ask) {
            self.review_cache.insert(key, decision.clone());
        }
        Some(decision)
    }

    /// Turn the reviewer's answer into what to do with a locally flagged request. A reviewer
    /// `ask` keeps the person in the loop with the reviewer's note attached.
    async fn review_flow(&mut self, req: &PermissionRequest, info: &mut AskInfo) -> ReviewFlow {
        match self.review_action(req, info).await {
            None => ReviewFlow::AskUser,
            Some(decision) => match decision.verdict {
                review::Verdict::Allow => ReviewFlow::Allow,
                review::Verdict::Deny => ReviewFlow::Deny(decision.refusal()),
                review::Verdict::Ask => {
                    info.reason = format!("{} The safety reviewer wants you to decide: {}", info.reason, decision.reason);
                    ReviewFlow::AskUser
                }
            },
        }
    }

    /// The coding assistant asked the person a question: surface its form as an approval.
    async fn on_question(&mut self, form_id: String, title: String, fields: Vec<chalk_protocol::ApprovalField>) {
        if self.pause.is_some() {
            self.answer_question(&form_id, None).await;
            return;
        }
        let ask = AskInfo {
            kind: ApprovalKind::Question,
            capability: None,
            reason: "The assistant needs your answer to continue.".to_string(),
            rememberable: false,
            command: String::new(),
            paths: Vec::new(),
        };
        let id = new_id("apr");
        let mut approval = ask.clone().into_approval(&id);
        approval.title = title;
        approval.form = Some(ApprovalForm { fields });
        self.pending.insert(
            id,
            Pending { engine_req: None, form_id: Some(form_id), ask, effects: Effects::default(), asked: Instant::now(), external: false },
        );
        let task_id = self.task_id();
        self.em.emit(AgentEvent::ApprovalRequested { task_id, approval });
        self.refresh_state(None);
    }

    async fn answer_question(&mut self, form_id: &str, answer: Option<serde_json::Value>) {
        let call = self.session.reply_question(form_id, answer);
        match timeout(self.ctx.config.engine_call_timeout, call).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => self.log_system(format!("Could not answer the assistant's question: {e}")),
            Err(_) => self.log_system("The coding assistant did not take the answer in time."),
        }
    }

    fn raise_approval(&mut self, engine_req: Option<String>, info: AskInfo, effects: Effects) {
        let id = new_id("apr");
        let mut approval = info.clone().into_approval(&id);
        if info.command.is_empty() {
            approval.command = None;
        }
        self.pending.insert(id, Pending { engine_req, form_id: None, ask: info, effects, asked: Instant::now(), external: false });
        let task_id = self.task_id();
        self.em.emit(AgentEvent::ApprovalRequested { task_id, approval });
        self.refresh_state(None);
    }

    async fn remember(&mut self, ask: &AskInfo) -> bool {
        let mut reg = self.ctx.registry.lock().await;
        reg.remember_approval(&self.start.project_id, ask).unwrap_or(false)
    }

    /// The person answered an approval.
    async fn resolve(&mut self, approval_id: &str, decision: Decision, answer: Option<serde_json::Value>) -> Option<End> {
        let Some(p) = self.pending.remove(approval_id) else {
            self.log_system("An answer arrived for an approval that is no longer waiting; it was ignored.");
            return None;
        };
        let task_id = self.task_id();
        if p.external {
            let honoured = if decision == Decision::Deny { Decision::Deny } else { Decision::Approve };
            self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: approval_id.to_string(), decision: honoured });
            if decision == Decision::Deny {
                self.pause = None;
                return Some(End::PauseDenied);
            }
            return self.resume_after_pause().await;
        }
        if let Some(form_id) = p.form_id.clone() {
            if decision == Decision::Deny {
                self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: approval_id.to_string(), decision });
                self.answer_question(&form_id, None).await;
            } else {
                let Some(answer) = answer else {
                    self.pending.insert(approval_id.to_string(), p);
                    self.log_system("An answer for the assistant's question arrived without any content; it is still waiting.");
                    return None;
                };
                self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: approval_id.to_string(), decision: Decision::Approve });
                self.answer_question(&form_id, Some(answer)).await;
            }
            self.refresh_state(None);
            return None;
        }
        let engine_req = p.engine_req.clone().unwrap_or_default();
        match decision {
            Decision::Deny => {
                self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: approval_id.to_string(), decision });
                self.deny(&engine_req, "The person said no. Do not try this again; choose another way.").await;
            }
            Decision::Approve | Decision::ApproveAlways => {
                let mut honoured = Decision::Approve;
                if decision == Decision::ApproveAlways {
                    if p.ask.rememberable && self.remember(&p.ask).await {
                        honoured = Decision::ApproveAlways;
                        self.log_system("Approved, and remembered for this project.");
                    } else {
                        self.log_system("Approved this time only: this kind of action is always asked about.");
                    }
                }
                self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: approval_id.to_string(), decision: honoured });
                self.grant(&engine_req, p.effects).await;
            }
        }
        self.refresh_state(None);
        None
    }

    async fn expire_approvals(&mut self) -> Option<End> {
        let timeout_after = self.ctx.config.approval_timeout;
        let expired: Vec<String> =
            self.pending.iter().filter(|(_, p)| p.asked.elapsed() >= timeout_after).map(|(id, _)| id.clone()).collect();
        for id in expired {
            let Some(p) = self.pending.remove(&id) else { continue };
            let task_id = self.task_id();
            self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: id, decision: Decision::Deny });
            if p.external {
                self.log_system("Nobody answered in time, so the request was refused.");
                self.pause = None;
                return Some(End::PauseDenied);
            }
            if let Some(form_id) = p.form_id {
                self.log_system("Nobody answered in time, so the question was dismissed.");
                self.answer_question(&form_id, None).await;
                self.refresh_state(None);
                continue;
            }
            self.log_system("Nobody answered in time, so the request was refused.");
            if let Some(req) = p.engine_req {
                self.deny(&req, "Nobody answered in time, so this was refused. Choose another way.").await;
            }
            self.refresh_state(None);
        }
        None
    }

    // ── external changes ──

    fn note_signal(&mut self, signal: ExternalSignal) {
        let now = Instant::now();
        match signal {
            ExternalSignal::BranchChanged { from, to } => {
                if self.git_depth == 0 {
                    self.queue_reason(Reason::Branch { from, to });
                }
            }
            ExternalSignal::HeadMoved { from, to } => {
                if self.git_depth == 0 {
                    self.queue_reason(Reason::Head { from, to });
                }
            }
            ExternalSignal::PriorDirtyFileChanged(path) => self.suspects.push(Suspect { path, kind: SuspectKind::Prior, seen: now }),
            ExternalSignal::ChangedOutsideScope(paths) => {
                self.suspects.extend(paths.into_iter().map(|path| Suspect { path, kind: SuspectKind::Outside, seen: now }));
            }
            ExternalSignal::UnattributedChange(paths) => {
                self.suspects.extend(paths.into_iter().map(|path| Suspect { path, kind: SuspectKind::Unattributed, seen: now }));
            }
        }
    }

    fn queue_reason(&mut self, reason: Reason) {
        self.reasons.push(reason);
    }
}

// ── pausing when the project changes underneath the task ──

fn describe_reasons(reasons: &[Reason]) -> (String, Vec<String>) {
    let mut lines: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for r in reasons {
        match r {
            Reason::Branch { from, to } => lines.push(format!(
                "The checked-out branch changed from \"{}\" to \"{}\".",
                from.as_deref().unwrap_or("a detached commit"),
                to.as_deref().unwrap_or("a detached commit")
            )),
            Reason::Head { from, to } => lines.push(format!(
                "The latest commit moved from {} to {}, and the task did not make a commit.",
                from.as_deref().map(short).unwrap_or("nothing"),
                to.as_deref().map(short).unwrap_or("nothing")
            )),
            Reason::Files { paths: p, kind } => {
                let what = match kind {
                    SuspectKind::Prior => "Files that already had your own unsaved changes were changed again",
                    SuspectKind::Outside => "Files outside the ones this task was meant to change were changed",
                    SuspectKind::Unattributed => "Files changed that the task did not account for",
                };
                lines.push(format!("{what}: {}.", list_some(p)));
                paths.extend(p.iter().cloned());
            }
        }
    }
    paths.sort();
    paths.dedup();
    let detail = format!(
        "Something changed in the repository that this task did not account for. {} The task is paused and nothing was reset, stashed or removed. Approve to let it re-read what changed and carry on, or deny to stop here (everything stays exactly as it is).",
        lines.join(" ")
    );
    (detail, paths)
}

impl Run<'_> {
    async fn check_external(&mut self) {
        if self.last_monitor.elapsed() < self.ctx.config.monitor_interval {
            return;
        }
        self.last_monitor = Instant::now();
        match self.monitor.poll().await {
            Ok(signals) => {
                for s in signals {
                    self.note_signal(s);
                }
            }
            Err(e) => {
                if !self.reported_monitor_error {
                    self.reported_monitor_error = true;
                    self.log_system(format!("Could not compare the project with where the task started: {e}"));
                }
            }
        }
        self.evaluate_suspects().await;
    }

    /// Decide what to do with changes the task has not accounted for.
    async fn evaluate_suspects(&mut self) {
        let attributed: BTreeSet<String> = self.monitor.engine_paths().into_iter().chain(self.announced.iter().cloned()).collect();
        let grace = self.ctx.config.external_grace;
        let now = Instant::now();
        let mut reasons: Vec<Reason> = std::mem::take(&mut self.reasons);
        // A command that is really running may touch files, so those are looked at when it ends. One
        // that the engine announced but is still waiting for an answer has not started yet.
        let executing = self.shell_running.values().any(|i| !self.shell_reqs.values().any(|c| *c == i.command));
        if !executing {
            let mut due: Vec<(String, SuspectKind)> = Vec::new();
            self.suspects.retain(|s| {
                if attributed.contains(&s.path) {
                    return false; // the task announced it after all
                }
                if now.duration_since(s.seen) >= grace {
                    due.push((s.path.clone(), s.kind));
                    return false;
                }
                true
            });
            for kind in [SuspectKind::Prior, SuspectKind::Outside, SuspectKind::Unattributed] {
                let paths: Vec<String> = due.iter().filter(|(_, k)| *k == kind).map(|(p, _)| p.clone()).collect();
                if paths.is_empty() {
                    continue;
                }
                self.flagged_external.extend(paths.iter().cloned());
                if kind == SuspectKind::Unattributed {
                    // Inside the declared scope and not announced: noted in the result, no pause.
                    self.log_system(format!("Noticed changes the task did not announce: {}.", list_some(&paths)));
                } else {
                    reasons.push(Reason::Files { paths, kind });
                }
            }
        }
        if reasons.is_empty() {
            return;
        }
        for r in &reasons {
            match r {
                Reason::Branch { .. } | Reason::Head { .. } => self.external_ref_moved = true,
                Reason::Files { paths, .. } => self.flagged_external.extend(paths.iter().cloned()),
            }
        }
        self.enter_pause(reasons).await;
    }

    async fn enter_pause(&mut self, reasons: Vec<Reason>) {
        let (detail, paths) = describe_reasons(&reasons);
        if let Some(p) = &mut self.pause {
            // Already paused: remember what else changed; the person decides once.
            p.changed.extend(paths);
            p.notes.push(detail);
            return;
        }
        let id = new_id("apr");
        let approval = plain_approval(&id, ApprovalKind::ExternalChange, "The project changed outside this task", detail.clone(), paths.clone());
        let ask = AskInfo {
            kind: ApprovalKind::ExternalChange,
            capability: None,
            reason: detail.clone(),
            rememberable: false,
            command: String::new(),
            paths: paths.clone(),
        };
        self.pending.insert(id.clone(), Pending { engine_req: None, form_id: None, ask, effects: Effects::default(), asked: Instant::now(), external: true });
        self.pause = Some(Pause { changed: paths.into_iter().collect(), notes: vec![detail.clone()] });
        let task_id = self.task_id();
        self.em.emit(AgentEvent::ApprovalRequested { task_id, approval });
        self.set_state(TaskState::Paused, Some("Paused: the project changed outside this task.".to_string()));
        self.interrupts_outstanding += 1;
        let call = self.session.interrupt();
        if timeout(self.ctx.config.engine_call_timeout, call).await.is_err() {
            self.log_system("The coding assistant did not stop in time; it will be refused anything it asks for while paused.");
        }
        self.log_system("Paused. Nothing was changed, reset or removed.");
    }

    async fn resume_after_pause(&mut self) -> Option<End> {
        let pause = self.pause.take();
        self.git_depth = 0;
        self.refresh_state(None);
        if self.events_closed {
            return Some(End::EngineGone("The coding assistant stopped and could not continue after the pause.".to_string()));
        }
        let changed: Vec<String> = pause.as_ref().map(|p| p.changed.iter().cloned().collect()).unwrap_or_default();
        let notes = pause.as_ref().map(|p| p.notes.join(" ")).unwrap_or_default();
        let mut message = String::from(
            "The repository changed while you were working, and not because of anything you did. \
Before you continue, re-read the files that changed, check whether your plan and what you assumed earlier still hold, and revalidate your work against the repository as it is now. \
Do not overwrite changes you did not make.",
        );
        if !changed.is_empty() {
            message.push_str(&format!(" Files that changed: {}.", list_some(&changed)));
        }
        if !notes.is_empty() {
            message.push_str(&format!(" What was noticed: {notes}"));
        }
        message.push_str(" Then carry on with the task.");
        let call = self.session.send_message(&message);
        match timeout(self.ctx.config.engine_call_timeout, call).await {
            Ok(Ok(())) => {
                self.log_system("Resumed after approval: the coding assistant was told to re-read what changed and revalidate.");
                None
            }
            Ok(Err(e)) => Some(End::EngineGone(format!("The coding assistant could not continue after the pause: {e}"))),
            Err(_) => Some(End::EngineGone("The coding assistant did not respond when asked to continue after the pause.".to_string())),
        }
    }

    // ── verified file changes ──

    /// Emit `FileChanged` for the task's own edits that really differ from the baseline.
    fn emit_file_changes(&mut self, report: &AfterReport) {
        let attributed: BTreeSet<String> = self.monitor.engine_paths().into_iter().chain(self.announced.iter().cloned()).collect();
        for fc in &report.changed_files {
            if !attributed.contains(&fc.path) {
                continue;
            }
            let key = (fc.kind, fc.additions, fc.deletions, fc.redacted);
            if self.emitted_changes.get(&fc.path) != Some(&key) {
                self.emitted_changes.insert(fc.path.clone(), key);
                let task_id = self.task_id();
                self.em.emit(AgentEvent::FileChanged { task_id, change: fc.clone() });
            }
        }
    }

    async fn reconcile_files(&mut self) {
        self.files_dirty = false;
        self.last_reconcile = Instant::now();
        if let Ok(report) = self.baseline.report_after(&ReportOptions { max_patch_bytes: 2048 }).await {
            self.emit_file_changes(&report);
        }
    }

    // ── the loop ──

    async fn on_tick(&mut self) -> Option<End> {
        let now = Instant::now();
        if now.duration_since(self.last_text_flush) >= self.ctx.config.log_flush_interval {
            self.flush_text(false);
        }
        if now.duration_since(self.last_heartbeat) >= self.heartbeat_every {
            self.last_heartbeat = now;
            if let Some(lease) = &mut self.lease
                && let Err(LeaseError::Lost) = lease.touch()
            {
                return Some(End::LockLost);
            }
        }
        if let Some(end) = self.expire_approvals().await {
            return Some(end);
        }
        self.check_external().await;
        if self.files_dirty && now.duration_since(self.last_reconcile) >= self.ctx.config.monitor_interval {
            self.reconcile_files().await;
        }
        if now.duration_since(self.last_progress) >= self.ctx.config.progress_interval {
            self.last_progress = now;
            let task_id = self.task_id();
            let limit_secs = Some(self.limit_secs());
            self.em.emit(AgentEvent::Progress { task_id, commands_run: self.commands_run, elapsed_secs: self.started.elapsed().as_secs(), limit_secs });
        }
        None
    }

    async fn request_wrap_up(&mut self, deadline: Instant) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mins = remaining.as_secs().div_ceil(60).max(1);
        let message = format!(
            "The task's time limit is close: you have about {mins} minute(s) left. Stop exploring and do not start new work. Finish the change you are making, delete any temporary or scratch files you created, rebuild generated artifacts your changes affect, run the relevant build and tests, and then write your final summary of what you did and what you did not do. If something cannot be finished in time, leave the repository in a clean, working state and say what remains."
        );
        self.log_system(format!("Time check: about {mins} minute(s) left. Asking the assistant to wrap up, clean up and verify."));
        self.activity("Wrapping up and checking the result".to_string(), None, None);
        let call = self.session.send_message(&message);
        match timeout(self.ctx.config.engine_call_timeout, call).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => self.log_system(format!("Could not send the wrap-up reminder: {e}")),
            Err(_) => self.log_system("The coding assistant did not take the wrap-up reminder in time."),
        }
        // Give the engine's event loop a turn to react before the hard deadline is selected.
        tokio::task::yield_now().await;
    }

    fn queue_steering(&mut self, text: String) {
        if !text.trim().is_empty() {
            self.pending_steering.push_back(text);
        }
    }

    /// Deliver queued messages from the person to the engine before its next model call. A paused
    /// task keeps them queued until it resumes; an engine that has not started yet gets them once
    /// it is running.
    async fn flush_steering(&mut self) {
        if self.pause.is_some() || !self.session_started || self.events_closed || self.pending_steering.is_empty() {
            return;
        }
        while let Some(message) = self.pending_steering.pop_front() {
            let call = self.session.send_message(&message);
            match timeout(self.ctx.config.engine_call_timeout, call).await {
                Ok(Ok(())) => {
                    self.log_system("Your message was handed to the assistant; it will steer the next step.");
                }
                Ok(Err(e)) => {
                    self.pending_steering.push_front(message);
                    self.log_system(format!("Could not deliver your message to the assistant yet: {e}"));
                    break;
                }
                Err(_) => {
                    self.pending_steering.push_front(message);
                    self.log_system("The coding assistant did not take your message in time; it will be tried again.");
                    break;
                }
            }
        }
    }

    fn retry_delay(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(6);
        let millis = (self.ctx.config.retry_base.as_millis() as u64)
            .saturating_mul(1u64 << shift)
            .min(15_000);
        Duration::from_millis(millis.max(10))
    }

    async fn announce_retry(&mut self, attempt: u32, max: u32, reason: &str, wait: Duration) {
        let wait_secs = wait.as_secs().max(1);
        // Older deployed servers do not know the new `retry` event; the original activity and
        // system log events carry the same plain-language retry line.
        self.activity(format!("Retrying automatically (attempt {attempt} of {max})"), None, Some(one_line(reason, 200)));
        self.log_system(format!(
            "Automatic retry {attempt} of {max} in {wait_secs}s: {}",
            one_line(reason, 240)
        ));
    }

    /// Wait before a retry, still reacting to Stop/Shutdown (and queueing messages sent meanwhile).
    async fn wait_before_retry(&mut self, control: &mut mpsc::UnboundedReceiver<TaskControl>, wait: Duration) -> Option<End> {
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return None,
                ctl = next_control(control) => match ctl {
                    TaskControl::Cancel => return Some(End::Cancelled),
                    TaskControl::Shutdown => return Some(End::ShutDown),
                    TaskControl::Message(text) => self.queue_steering(text),
                    TaskControl::Resolve { .. } => {}
                },
            }
        }
    }

    /// Acquire a start permit (one engine starts at a time on this computer), then start the engine.
    /// The wait for another task's engine does not count against this task's time limit.
    async fn start_engine(&mut self, control: &mut mpsc::UnboundedReceiver<TaskControl>) -> Result<(), End> {
        let waited = Instant::now();
        let permit = {
            let slots = engine_start_slots();
            match slots.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    self.activity("Waiting for another task's coding assistant to start".to_string(), None, None);
                    let wait = slots.acquire_owned();
                    tokio::pin!(wait);
                    loop {
                        tokio::select! {
                            p = &mut wait => match p {
                                Ok(p) => break p,
                                Err(_) => return Err(End::Failed { error: "The coding assistant could not be started.".to_string() }),
                            },
                            ctl = next_control(control) => match ctl {
                                TaskControl::Cancel => return Err(End::Cancelled),
                                TaskControl::Shutdown => return Err(End::ShutDown),
                                TaskControl::Message(text) => self.queue_steering(text),
                                TaskControl::Resolve { .. } => {}
                            },
                        }
                    }
                }
            }
        };
        self.hold_time(waited.elapsed());
        // A restart resumes the last session; the retry prompt becomes the next user message.
        let mut spec = self.spec.clone();
        if let Some(sid) = self.meta.session_id.clone() {
            spec.resume_session = Some(sid);
        }
        if self.retry_rounds > 0 {
            if spec.resume_session.is_some() {
                // The saved conversation already holds the original request and context.
                spec.instruction = retry_prompt(
                    self.retry_rounds,
                    self.ctx.config.max_turn_retries,
                    "the previous engine process stopped unexpectedly",
                );
                spec.context = None;
            } else {
                let note = format!(
                    "{}\n\n(Automatic retry {} after the previous run stopped. Continue from the current state of the files and the conversation; do not start over.)",
                    self.spec.instruction.trim(),
                    self.retry_rounds
                );
                spec.instruction = note;
            }
        }
        let start_result = timeout(self.ctx.config.engine_start_timeout, self.engine.start(spec)).await;
        drop(permit);
        match start_result {
            Ok(Ok(mut session)) => match session.take_events() {
                Some(rx) => {
                    self.events = rx;
                    self.session = session;
                    self.events_closed = false;
                    self.session_started = true;
                    Ok(())
                }
                None => {
                    let _ = session.shutdown().await;
                    Err(End::Failed { error: "The coding assistant did not provide a way to follow its work.".to_string() })
                }
            },
            Ok(Err(e)) => Err(End::Failed { error: format!("The coding assistant could not be started: {e}") }),
            Err(_) => Err(End::Failed { error: "The coding assistant did not start in time.".to_string() }),
        }
    }

    /// Run the engine, restarting or nudging it after transient failures. Real refusals and
    /// permanent errors still end the task immediately with a plain explanation.
    async fn run_engine(&mut self, control: &mut mpsc::UnboundedReceiver<TaskControl>) -> End {
        let max = self.ctx.config.max_turn_retries;
        loop {
            if !self.session_started {
                if let Err(end) = self.start_engine(control).await {
                    match end {
                        End::Cancelled | End::ShutDown | End::LockLost => return end,
                        End::Failed { error } if self.retry_rounds < max && is_transient_engine_error(&error) => {
                            self.retry_rounds += 1;
                            let attempt = self.retry_rounds;
                            let wait = self.retry_delay(attempt);
                            self.announce_retry(attempt, max, &error, wait).await;
                            if let Some(stop) = self.wait_before_retry(control, wait).await {
                                return stop;
                            }
                            let _ = self.session.shutdown().await;
                            self.session_started = false;
                            continue;
                        }
                        other => return other,
                    }
                }
            }
            self.flush_steering().await;
            let end = self.drive(control).await;
            match end {
                End::Finished { .. } | End::Cancelled | End::ShutDown | End::PauseDenied | End::Limit(_) | End::LockLost => return end,
                End::Failed { error } => {
                    if self.retry_rounds < max && is_transient_engine_error(&error) {
                        self.retry_rounds += 1;
                        let attempt = self.retry_rounds;
                        let wait = self.retry_delay(attempt);
                        self.announce_retry(attempt, max, &error, wait).await;
                        if let Some(stop) = self.wait_before_retry(control, wait).await {
                            return stop;
                        }
                        if !self.events_closed && self.session_started {
                            // The native engine keeps its worker alive after a failed model call;
                            // nudge it to continue in the same conversation.
                            let prompt = retry_prompt(attempt, max, &error);
                            let call = self.session.send_message(&prompt);
                            match timeout(self.ctx.config.engine_call_timeout, call).await {
                                Ok(Ok(())) => {
                                    self.events_closed = false;
                                    continue;
                                }
                                _ => {
                                    let _ = self.session.shutdown().await;
                                    self.session_started = false;
                                }
                            }
                        }
                        let _ = self.session.shutdown().await;
                        self.session_started = false;
                        continue;
                    }
                    return End::Failed { error };
                }
                End::EngineGone(error) => {
                    if self.retry_rounds < max {
                        self.retry_rounds += 1;
                        let attempt = self.retry_rounds;
                        let wait = self.retry_delay(attempt);
                        self.announce_retry(attempt, max, &error, wait).await;
                        if let Some(stop) = self.wait_before_retry(control, wait).await {
                            return stop;
                        }
                        let _ = self.session.shutdown().await;
                        self.session_started = false;
                        continue;
                    }
                    return End::EngineGone(error);
                }
                End::EngineInterrupted => {
                    if self.retry_rounds < max {
                        self.retry_rounds += 1;
                        let attempt = self.retry_rounds;
                        let wait = self.retry_delay(attempt);
                        let reason = "The coding assistant stopped unexpectedly; continuing in the same session.";
                        self.announce_retry(attempt, max, reason, wait).await;
                        if let Some(stop) = self.wait_before_retry(control, wait).await {
                            return stop;
                        }
                        if !self.events_closed && self.session_started {
                            let prompt = retry_prompt(attempt, max, reason);
                            let call = self.session.send_message(&prompt);
                            if matches!(timeout(self.ctx.config.engine_call_timeout, call).await, Ok(Ok(()))) {
                                continue;
                            }
                        }
                        let _ = self.session.shutdown().await;
                        self.session_started = false;
                        continue;
                    }
                    return End::EngineInterrupted;
                }
            }
        }
    }

    async fn drive(&mut self, control: &mut mpsc::UnboundedReceiver<TaskControl>) -> End {
        self.flush_steering().await;
        let max_minutes = self.start.limits.max_minutes.max(1);
        let limit = self.ctx.config.minute * max_minutes;
        let wrap_span = self.ctx.config.wrap_up_before.min(limit / 3);
        let mut tick = tokio::time::interval(self.ctx.config.tick);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut events_open = !self.events_closed;
        loop {
            // The limit moves while the task waits for the person, so it is read anew every time.
            let deadline = self.effective_deadline();
            let wrap_up_at = deadline.checked_sub(wrap_span).unwrap_or(deadline);
            let wrap_up_pending = !self.wrap_up_sent && wrap_span > Duration::ZERO;
            tokio::select! {
                biased;
                ctl = next_control(control) => match ctl {
                    TaskControl::Cancel => return End::Cancelled,
                    TaskControl::Shutdown => return End::ShutDown,
                    TaskControl::Message(text) => {
                        self.queue_steering(text);
                        self.flush_steering().await;
                    }
                    TaskControl::Resolve { approval_id, decision, answer } => {
                        if let Some(end) = self.resolve(&approval_id, decision, answer).await {
                            return end;
                        }
                    }
                },
                ev = self.events.recv(), if events_open => match ev {
                    Some(e) => {
                        if let Some(end) = self.on_engine_event(e).await {
                            return end;
                        }
                    }
                    None => {
                        events_open = false;
                        self.events_closed = true;
                        if self.pause.is_none() && self.interrupts_outstanding == 0 {
                            return End::EngineGone("The coding assistant stopped without saying it was done.".to_string());
                        }
                    }
                },
                _ = tick.tick() => {
                    if let Some(end) = self.on_tick().await {
                        return end;
                    }
                }
                _ = tokio::time::sleep_until(wrap_up_at), if wrap_up_pending => {
                    let deadline = self.effective_deadline();
                    if Instant::now() + wrap_span >= deadline {
                        self.wrap_up_sent = true;
                        self.request_wrap_up(deadline).await;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    if Instant::now() >= self.effective_deadline() {
                        return End::Limit(format!(
                            "Stopped after reaching the time limit of {max_minutes} minutes of work (time spent waiting for your answers and on Chalk's own checks did not count)."
                        ));
                    }
                }
            }
        }
    }

    /// Refuse what is in flight, ask the engine to stop, wait briefly for its last word, then
    /// make sure nothing it started is left running.
    async fn stop_engine(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for (_, p) in pending {
            if let Some(form_id) = p.form_id {
                self.answer_question(&form_id, None).await;
            } else if let Some(req) = p.engine_req {
                self.deny(&req, "The task is stopping.").await;
            }
        }
        if !self.events_closed {
            self.interrupts_outstanding += 1;
            let call = self.session.interrupt();
            let _ = timeout(self.ctx.config.engine_call_timeout, call).await;
            let deadline = Instant::now() + self.ctx.config.cancel_grace;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match timeout(remaining, self.events.recv()).await {
                    Ok(Some(EngineEvent::Permission(req))) => self.deny(&req.id, "The task is stopping.").await,
                    Ok(Some(EngineEvent::Question { id, .. })) => self.answer_question(&id, None).await,
                    Ok(Some(EngineEvent::FileEdited { path })) => self.announce_edit(&path),
                    Ok(Some(EngineEvent::Finished { .. } | EngineEvent::Failed { .. } | EngineEvent::Interrupted)) => break,
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
        }
        self.shutdown_engine().await;
    }

    async fn shutdown_engine(&mut self) {
        let call = self.session.shutdown();
        let _ = timeout(self.ctx.config.engine_call_timeout, call).await;
    }
}

// ── finishing: verify, decide, report ──

/// How many coding engines may be starting up at the same time on this computer.
fn engine_start_slots() -> std::sync::Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1))).clone()
}

/// How many tasks may run their build/test checks at the same time on this computer.
fn check_slots() -> std::sync::Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1))).clone()
}

/// How many times a failed check is sent back to the coding engine before the task stops.
const MAX_REPAIRS: usize = 6;

fn not_run() -> CheckResult {
    CheckResult { command: None, status: CheckStatus::NotRun, output_tail: None }
}

fn not_available() -> CheckResult {
    CheckResult { command: None, status: CheckStatus::NotAvailable, output_tail: None }
}

/// A stable summary of what the work tree looks like, so the runner can tell whether a repair
/// turn actually changed anything before running the checks again.
fn report_signature(report: &AfterReport) -> String {
    let mut s = String::new();
    for f in &report.changed_files {
        s.push_str(&format!("{}|{:?}|{}|{}|{}|{}\n", f.path, f.kind, f.additions, f.deletions, f.redacted, f.had_prior_changes));
    }
    s.push_str(&format!(
        "{}|{}|{}|{}|{}|{}",
        report.branch_changed,
        report.head_moved,
        report.branch_after.as_deref().unwrap_or(""),
        report.head_after.as_deref().unwrap_or(""),
        report.branch_before.as_deref().unwrap_or(""),
        report.head_before.as_deref().unwrap_or("")
    ));
    if let Some(patch) = &report.patch {
        s.push_str(&patch.patch);
    }
    s
}

/// The prompt that sends a failed build/test check back to the coding engine so it can fix it
/// instead of the task stopping at the first failure.
fn repair_prompt(build: &CheckResult, tests: &CheckResult) -> String {
    let mut s = String::from(
        "Chalk ran the project's checks after your last turn, and they failed. Fix what your change broke, then finish with a short summary of what you changed. Do not reset, stash, switch branches or discard existing work. If a failure is clearly unrelated to your change (for example a timing-sensitive or flaky test, or a test that also fails without your change), do not rewrite unrelated code to make it pass: confirm it once with a quick targeted run, then stop and say so in your summary.",
    );
    for (name, r) in [("Build", build), ("Tests", tests)] {
        if r.status != CheckStatus::Failed {
            continue;
        }
        s.push_str(&format!("\n\n{name} check failed"));
        if let Some(cmd) = &r.command {
            s.push_str(&format!(" (`{cmd}`)"));
        }
        s.push(':');
        if let Some(tail) = &r.output_tail {
            let tail = tail_chars(tail, 3000);
            if !tail.trim().is_empty() {
                s.push('\n');
                s.push_str(&tail);
            }
        }
    }
    s
}

fn empty_report(baseline: &Baseline) -> AfterReport {
    AfterReport {
        changed_files: Vec::new(),
        branch_before: baseline.branch().map(str::to_string),
        branch_after: baseline.branch().map(str::to_string),
        head_before: baseline.head().map(str::to_string),
        head_after: baseline.head().map(str::to_string),
        branch_changed: false,
        head_moved: false,
        history_diverged: false,
        untouched_prior_changes: Vec::new(),
        patch: None,
        notes: Vec::new(),
    }
}

impl Run<'_> {
    /// One last look at the repository: whatever changed unexplained is flagged, never hidden.
    async fn final_external_check(&mut self) {
        match self.monitor.poll().await {
            Ok(signals) => {
                for s in signals {
                    match s {
                        ExternalSignal::BranchChanged { .. } | ExternalSignal::HeadMoved { .. } => {
                            if self.git_depth == 0 {
                                self.external_ref_moved = true;
                            }
                        }
                        other => self.note_signal(other),
                    }
                }
            }
            Err(e) => self.log_system(format!("Could not take a last look at the project: {e}")),
        }
        for r in std::mem::take(&mut self.reasons) {
            match r {
                Reason::Branch { .. } | Reason::Head { .. } => self.external_ref_moved = true,
                Reason::Files { paths, .. } => self.flagged_external.extend(paths),
            }
        }
        for s in std::mem::take(&mut self.suspects) {
            self.flagged_external.insert(s.path);
        }
    }

    async fn ask_blocking(&mut self, info: AskInfo, control: &mut mpsc::UnboundedReceiver<TaskControl>) -> Result<bool, Stop> {
        let id = new_id("apr");
        let mut approval = info.clone().into_approval(&id);
        if info.command.is_empty() {
            approval.command = None;
        }
        let task_id = self.task_id();
        self.em.emit(AgentEvent::ApprovalRequested { task_id: task_id.clone(), approval });
        self.set_state(TaskState::WaitingApproval, None);
        let deadline = Instant::now() + self.ctx.config.approval_timeout;
        let decision = loop {
            tokio::select! {
                ctl = next_control(control) => match ctl {
                    TaskControl::Resolve { approval_id, decision, .. } if approval_id == id => break decision,
                    TaskControl::Cancel => return Err(Stop::Cancel),
                    TaskControl::Shutdown => return Err(Stop::Shutdown),
                    TaskControl::Message(text) => self.queue_steering(text),
                    TaskControl::Resolve { .. } => {}
                },
                _ = tokio::time::sleep_until(deadline) => break Decision::Deny,
            }
        };
        let mut honoured = decision;
        if decision == Decision::ApproveAlways {
            honoured = if info.rememberable && self.remember(&info).await { Decision::ApproveAlways } else { Decision::Approve };
        }
        self.em.emit(AgentEvent::ApprovalResolved { task_id, approval_id: id, decision: honoured });
        self.set_state(TaskState::Running, None);
        Ok(decision != Decision::Deny)
    }

    async fn run_check(
        &mut self,
        kind: CommandKind,
        changed: &[String],
        control: &mut mpsc::UnboundedReceiver<TaskControl>,
        notes: &mut Vec<String>,
    ) -> Result<CheckResult, Stop> {
        let (word, label) = match kind {
            CommandKind::Build => ("build", "Building the project"),
            CommandKind::Test => ("tests", "Running tests"),
        };
        let list = {
            let reg = self.ctx.registry.lock().await;
            reg.get(&self.start.project_id)
                .map(|p| match kind {
                    CommandKind::Build => p.build_commands.clone(),
                    CommandKind::Test => p.test_commands.clone(),
                })
                .unwrap_or_default()
        };
        let Some(command) = pick_command(&list) else {
            notes.push(format!("No {word} command is known for this project, so that could not be checked."));
            return Ok(not_available());
        };
        let commands = match verify::plan_check(&command, word, &self.root, changed) {
            verify::CheckPlan::Run(c) => c,
            verify::CheckPlan::Skip(why) => {
                notes.push(why.clone());
                return Ok(CheckResult { command: Some(command), status: CheckStatus::NotRun, output_tail: Some(why) });
            }
        };
        let shown = commands.join(" && ");
        let policy = self.current_policy().await;
        for one in &commands {
            let (_, verdict) = policy.check_command(one, &self.root, &self.root);
            match verdict {
                crate::policy::Verdict::Deny(why) => {
                    notes.push(format!("The {word} check was not run: {why}"));
                    return Ok(CheckResult { command: Some(shown), status: CheckStatus::NotRun, output_tail: Some(why) });
                }
                crate::policy::Verdict::Ask(info) => {
                    let mut info = info;
                    let req = PermissionRequest {
                        id: String::new(),
                        kind: PermissionKind::Shell,
                        title: format!("Run the project's {word} check"),
                        command: Some(info.command.clone()),
                        paths: info.paths.clone(),
                    };
                    let allowed = match self.review_flow(&req, &mut info).await {
                        ReviewFlow::Allow => true,
                        ReviewFlow::Deny(why) => {
                            notes.push(format!("The {word} check was not run: {why}"));
                            return Ok(CheckResult { command: Some(shown), status: CheckStatus::NotRun, output_tail: Some(why) });
                        }
                        ReviewFlow::AskUser => self.ask_blocking(info, control).await?,
                    };
                    if !allowed {
                        notes.push(format!("The {word} check was not run because it was not approved."));
                        return Ok(CheckResult {
                            command: Some(shown),
                            status: CheckStatus::NotRun,
                            output_tail: Some("It was not approved.".to_string()),
                        });
                    }
                }
                crate::policy::Verdict::Allow => {}
            }
        }
        // Heavy builds of several tasks at once only slow each other down (and make timing
        // sensitive tests fail), so the agent runs one task's checks at a time.
        let permit = {
            let slots = check_slots();
            match slots.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    self.activity("Waiting for another task's checks to finish".to_string(), None, None);
                    let wait = slots.acquire_owned();
                    tokio::pin!(wait);
                    loop {
                        tokio::select! {
                            p = &mut wait => match p {
                                Ok(p) => break p,
                                Err(_) => return Ok(not_run()),
                            },
                            ctl = next_control(control) => match ctl {
                                TaskControl::Cancel => return Err(Stop::Cancel),
                                TaskControl::Shutdown => return Err(Stop::Shutdown),
                                TaskControl::Message(text) => self.queue_steering(text),
                                TaskControl::Resolve { .. } => {}
                            },
                        }
                    }
                }
            }
        };
        self.activity(label.to_string(), None, Some(shown.clone()));
        let mut ok = true;
        let mut incomplete: Option<String> = None;
        let mut tails = String::new();
        let check_root = self.root.clone();
        let check_timeout = self.ctx.config.check_timeout;
        for one in &commands {
            let res = {
                let run = run_shell(one, &check_root, check_timeout);
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        r = &mut run => break r,
                        ctl = next_control(control) => match ctl {
                            TaskControl::Cancel => return Err(Stop::Cancel),
                            TaskControl::Shutdown => return Err(Stop::Shutdown),
                            TaskControl::Message(text) => self.queue_steering(text),
                            TaskControl::Resolve { .. } => {}
                        },
                    }
                }
            };
            if let Some(e) = res.spawn_error {
                notes.push(format!("The {word} check could not be started: {e}"));
                return Ok(CheckResult { command: Some(shown), status: CheckStatus::NotRun, output_tail: Some(e) });
            }
            tails.push_str(&res.tail);
            if res.timed_out || res.killed {
                // Out of time or killed from outside (for example when memory ran out): that says
                // nothing about the change, so it is neither a pass nor a failure to "fix".
                let why = if res.timed_out {
                    format!("`{one}` did not finish within {} minutes and was stopped", self.ctx.config.check_timeout.as_secs().div_ceil(60))
                } else {
                    format!("`{one}` was stopped by the system before it finished")
                };
                tails.push_str(&format!("\n{why}.\n"));
                incomplete = Some(why);
                break;
            }
            if !res.ok {
                ok = false;
                break;
            }
        }
        drop(permit);
        let tail = self.em.scrub.text(&tail_chars(&tails, 4000));
        if !tail.trim().is_empty() {
            self.log(LogStream::Stdout, tail_chars(&tail, 2000));
        }
        if let Some(why) = incomplete {
            self.check_incomplete = true;
            notes.push(format!("The {word} check is not verified: {why}."));
            return Ok(CheckResult { command: Some(shown), status: CheckStatus::NotRun, output_tail: Some(tail) });
        }
        {
            let mut reg = self.ctx.registry.lock().await;
            let _ = reg.record_command_result(&self.start.project_id, kind, &command, ok);
        }
        Ok(CheckResult {
            command: Some(shown),
            status: if ok { CheckStatus::Passed } else { CheckStatus::Failed },
            output_tail: Some(tail),
        })
    }

    /// Apply this task's worktree to the person's real project. One worktree lands at a time.
    /// Returns the (possibly failed) state and error.
    async fn apply_worktree(
        &mut self,
        state: TaskState,
        error: Option<String>,
        notes: &mut Vec<String>,
        changed: &[String],
    ) -> (TaskState, Option<String>) {
        let Some(wt) = self.worktree.take() else {
            return (state, error);
        };
        if !matches!(state, TaskState::Succeeded | TaskState::CompletedUnverified) {
            notes.push(format!("The work is kept in a separate copy at {}.", display_path(&wt.path)));
            return (state, error);
        }
        self.activity("Applying the changes to your project".to_string(), None, None);
        let patch = match wt.patch().await {
            Ok(p) => p,
            Err(e) => {
                return (
                    TaskState::Failed,
                    Some(format!(
                        "The finished changes could not be prepared for your project ({e}). They are kept in {}.",
                        display_path(&wt.path)
                    )),
                );
            }
        };
        if patch.is_empty() {
            wt.remove().await;
            return (state, error);
        }
        // Only one worktree is merged into the project at a time, even across agent processes.
        let apply_lock = self.ctx.apply_lock(&self.main_root);
        let _guard = apply_lock.lock().await;
        let _file_lock = match worktree::apply_lock(&self.main_root, Duration::from_secs(30 * 60)).await {
            Ok(lock) => lock,
            Err(e) => {
                return (
                    TaskState::Failed,
                    Some(format!(
                        "The finished changes could not be applied ({e}). They are kept in {}.",
                        display_path(&wt.path)
                    )),
                );
            }
        };

        // The patch is relative to the working tree as it was when the task began, including the
        // person's uncommitted changes, so a plain apply is safe even over prior edits. If they
        // changed a file while the task ran, it fails or conflicts and is reconciled below.
        let result = worktree::apply_patch(&self.main_root, &patch).await;
        match result {
            Ok(r) if r.applied => {
                if r.three_way {
                    notes.push("The project had changed since the task began, so its changes were merged in.".to_string());
                } else {
                    notes.push("The changes are in your project now.".to_string());
                }
                wt.remove().await;
            }
            Ok(r) => {
                let conflicts = if r.conflicts.is_empty() { changed.to_vec() } else { r.conflicts };
                self.activity(
                    "Merging conflicting changes".to_string(),
                    None,
                    Some(format!("{} file(s)", conflicts.len())),
                );
                match self.reconcile(&conflicts, &wt).await {
                    Ok(()) => {
                        notes.push(
                            "Some files already had your own changes. A second AI pass merged them, and the result is in your project now."
                                .to_string(),
                        );
                        wt.remove().await;
                    }
                    Err(e) => {
                        return (
                            TaskState::Failed,
                            Some(format!(
                                "The finished changes could not be applied automatically ({e}). They are kept in {}.",
                                display_path(&wt.path)
                            )),
                        );
                    }
                }
            }
            Err(e) => {
                return (
                    TaskState::Failed,
                    Some(format!(
                        "The finished changes could not be applied ({e}). They are kept in {}.",
                        display_path(&wt.path)
                    )),
                );
            }
        }
        if let Ok(Some(head)) = git::head(&self.main_root).await {
            self.meta.head_before = Some(head);
        }
        (state, error)
    }

    /// Ask a fresh coding pass to merge a finished task's files into the person's project.
    /// Read and edit are allowed; commands are refused, so the merge is purely textual.
    async fn reconcile(&mut self, files: &[String], wt: &Worktree) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        let llm = self.start.llm.clone().ok_or("there is no model available for the merge")?;
        self.log_system(format!("Asking a second coding pass to merge {}.", list_some(files)));
        let instruction = format!(
            "Chalk finished the task \"{}\". Its complete result is in the separate worktree at {}; each changed file has its final version there.\n\
             This project has conflicting changes: {}.\n\
             Merge the finished work into the current files in this project. Keep the person's own uncommitted changes and the task's intent. Remove every conflict marker (`<<<<<<<`, `=======`, `>>>>>>>`). Do not commit, reset, stash, switch branches or run commands. Edit only the files listed above unless a file had to be renamed by the task.",
            one_line(&self.start.instruction, 200),
            wt.path.display(),
            list_some(files)
        );
        let merge_id = format!("{}-merge", self.start.task_id);
        let engine_home = self.ctx.dev.root().join("engines").join(&self.engine_id).join(&merge_id);
        let _ = crate::devdir::create_dir_private(&engine_home);
        let spec = EngineRunSpec {
            task_id: merge_id,
            project_root: self.main_root.clone(),
            kind: TaskKind::Edit,
            instruction,
            context: None,
            llm,
            engine_home,
            resume_session: None,
            deny_paths: deny_paths(&self.main_root),
            allow_edit: true,
        };
        let mut session = match timeout(self.ctx.config.engine_start_timeout, self.engine.start(spec)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(format!("the merge assistant could not start: {e}")),
            Err(_) => return Err("the merge assistant did not start in time".to_string()),
        };
        let Some(mut events) = session.take_events() else {
            let _ = session.shutdown().await;
            return Err("the merge assistant did not report its work".to_string());
        };
        let deadline = Instant::now() + Duration::from_secs(5 * 60);
        let mut failed = None;
        loop {
            let next = timeout_at(deadline, events.recv()).await;
            match next {
                Err(_) => {
                    failed = Some("the merge assistant ran out of time".to_string());
                    break;
                }
                Ok(None) => {
                    failed = Some("the merge assistant stopped unexpectedly".to_string());
                    break;
                }
                Ok(Some(EngineEvent::Finished { .. })) => break,
                Ok(Some(EngineEvent::Failed { error })) => {
                    failed = Some(error);
                    break;
                }
                Ok(Some(EngineEvent::Interrupted)) => {
                    failed = Some("the merge assistant was interrupted".to_string());
                    break;
                }
                Ok(Some(EngineEvent::Permission(req))) => {
                    let allow = matches!(
                        req.kind,
                        crate::engine::PermissionKind::Read
                            | crate::engine::PermissionKind::Edit
                            | crate::engine::PermissionKind::Search
                    );
                    let answer = session.reply_permission(
                        &req.id,
                        allow,
                        (!allow).then_some("Only reading and editing files is allowed while merging. Choose another way."),
                    );
                    let _ = timeout(self.ctx.config.engine_call_timeout, answer).await;
                }
                Ok(Some(_)) => {}
            }
        }
        let _ = session.shutdown().await;
        if let Some(e) = failed {
            return Err(e);
        }
        let left = worktree::conflict_markers(&self.main_root, files);
        if left.is_empty() {
            Ok(())
        } else {
            Err(format!("conflict markers remain in {}", list_some(&left)))
        }
    }

    async fn finish(mut self, mut end: End, control: &mut mpsc::UnboundedReceiver<TaskControl>) -> Outcome {
        let mut engine_stopped = false;
        if !matches!(end, End::Finished { .. }) {
            match &end {
                End::Failed { .. } | End::EngineInterrupted => self.shutdown_engine().await,
                _ => self.stop_engine().await,
            }
            engine_stopped = true;
        }
        self.flush_text(true);

        let kind = self.start.kind;
        let (mut report, mut report_error) = match self.baseline.report_after(&ReportOptions::default()).await {
            Ok(r) => (r, None),
            Err(e) => (empty_report(&self.baseline), Some(e.to_string())),
        };
        self.emit_file_changes(&report);

        // Run the project's own checks (Edit tasks whose engine finished). A failed check does not
        // end the task on the spot: the failure output goes back to the engine, which gets another
        // turn to fix it, and the checks run again until they pass or the task's time runs out.
        let mut notes: Vec<String> = Vec::new();
        let mut stop: Option<Stop> = None;
        let (mut build, mut tests) = if kind == TaskKind::Inspect { (not_available(), not_available()) } else { (not_run(), not_run()) };
        let mut ran_checks = false;
        if kind == TaskKind::Edit && matches!(end, End::Finished { .. }) && report_error.is_none() {
            self.activity("Checking the result".to_string(), None, None);
            let mut repairs = 0usize;
            loop {
                let mut checked = true;
                let changed_now: Vec<String> = report.changed_files.iter().map(|f| f.path.clone()).collect();
                // Notes from an earlier round are replaced by this round's.
                notes.retain(|n| !n.contains("check was not run") && !n.contains("could not be checked") && !n.contains("not verified"));
                // Builds or test runs the assistant left going in the background would fight the
                // checks for the processors and the build lock.
                let stopped = {
                    let call = self.session.stop_background();
                    timeout(self.ctx.config.engine_call_timeout, call).await.unwrap_or(0)
                };
                if stopped > 0 {
                    self.log_system(format!("Stopped {stopped} command(s) the assistant left running, so they do not slow down the checks."));
                }
                // The checks' time does not count against the task's limit.
                let checks_started = Instant::now();
                self.in_checks = true;
                self.check_incomplete = false;
                let checks = self.run_check(CommandKind::Build, &changed_now, control, &mut notes).await;
                match checks {
                    Ok(b) => {
                        build = b;
                        // A build that does not compile cannot be tested; send it back first.
                        let tested = if build.status == CheckStatus::Failed {
                            Ok(not_run())
                        } else {
                            self.run_check(CommandKind::Test, &changed_now, control, &mut notes).await
                        };
                        match tested {
                            Ok(t) => {
                                tests = t;
                                ran_checks = true;
                            }
                            Err(s) => {
                                stop = Some(s);
                                checked = false;
                            }
                        }
                    }
                    Err(s) => {
                        stop = Some(s);
                        checked = false;
                    }
                }
                self.in_checks = false;
                self.hold_time(checks_started.elapsed());
                if !checked || stop.is_some() {
                    break;
                }
                let failed_build = build.status == CheckStatus::Failed;
                let failed_tests = tests.status == CheckStatus::Failed;
                if !failed_build && !failed_tests {
                    break;
                }
                if !matches!(end, End::Finished { .. }) || Instant::now() >= self.deadline {
                    break;
                }
                if repairs >= MAX_REPAIRS {
                    self.log_system(format!("The checks still fail after {MAX_REPAIRS} attempts to fix them, so the task stops here."));
                    break;
                }
                repairs += 1;
                // Remember the current shape of the work tree before asking for a fix, so a turn
                // that changes nothing does not loop forever.
                if let Ok(after) = self.baseline.report_after(&ReportOptions::default()).await {
                    self.emit_file_changes(&after);
                    report = after;
                }
                let last_summary = match &end {
                    End::Finished { summary } => Some(summary.clone()),
                    _ => None,
                };
                let what = match (failed_build, failed_tests) {
                    (true, true) => "build and tests",
                    (true, false) => "build",
                    _ => "tests",
                };
                self.log_system(format!("The {what} check failed. Asking the assistant to fix it and try again."));
                self.activity(format!("Fixing the failed {what}"), None, None);
                let prompt = self.em.scrub.text(&repair_prompt(&build, &tests));
                let call = self.session.send_message(&prompt);
                match timeout(self.ctx.config.engine_call_timeout, call).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        end = End::EngineGone(format!("The coding assistant could not continue after the failed check: {e}"));
                        break;
                    }
                    Err(_) => {
                        end = End::EngineGone("The coding assistant did not respond when asked to fix the failed check.".to_string());
                        break;
                    }
                }
                let next_end = self.drive(control).await;
                if !matches!(next_end, End::Finished { .. }) {
                    end = next_end;
                    break;
                }
                match self.baseline.report_after(&ReportOptions::default()).await {
                    Ok(after) => {
                        self.emit_file_changes(&after);
                        let changed = report_signature(&after) != report_signature(&report);
                        report = after;
                        if !changed {
                            if let Some(summary) = last_summary {
                                end = End::Finished { summary };
                            } else {
                                end = next_end;
                            }
                            self.log_system("The assistant made no further changes after the failed check, so there is nothing more to try.");
                            break;
                        }
                        end = next_end;
                    }
                    Err(e) => {
                        report_error = Some(e.to_string());
                        end = next_end;
                        break;
                    }
                }
                self.activity("Checking the result".to_string(), None, None);
            }
        }

        if !engine_stopped {
            match &end {
                End::Finished { .. } | End::Failed { .. } | End::EngineInterrupted | End::EngineGone(_) => {
                    self.shutdown_engine().await;
                }
                _ => self.stop_engine().await,
            }
        }
        self.flush_text(true);
        self.final_external_check().await;

        // The tree as it is left (running a build can change it too).
        let mut final_report = report;
        if ran_checks && let Ok(after) = self.baseline.report_after(&ReportOptions::default()).await {
            let before: BTreeSet<&str> = final_report.changed_files.iter().map(|f| f.path.as_str()).collect();
            let new_paths: Vec<String> =
                after.changed_files.iter().filter(|f| !before.contains(f.path.as_str())).map(|f| f.path.clone()).collect();
            if !new_paths.is_empty() {
                notes.push(format!("Running the checks also produced changes in: {}.", list_some(&new_paths)));
            }
            final_report = after;
        }

        let engine_ok = matches!(end, End::Finished { .. });
        let attributed: BTreeSet<String> = self.monitor.engine_paths().into_iter().chain(self.announced.iter().cloned()).collect();
        let external: Vec<String> = self.flagged_external.iter().filter(|p| !attributed.contains(*p)).cloned().collect();
        let scope = self.scope();
        let undeclared: Vec<String> = if kind == TaskKind::Edit && !scope.is_empty() {
            final_report
                .changed_files
                .iter()
                .map(|f| f.path.clone())
                .filter(|p| !scope.iter().any(|s| paths_overlap(p, s)) && !external.contains(p))
                .collect()
        } else {
            Vec::new()
        };

        let changed_paths: Vec<String> = final_report.changed_files.iter().map(|f| f.path.clone()).collect();
        let repo_changed = !final_report.changed_files.is_empty() || final_report.head_moved || final_report.branch_changed;

        // Decide.
        let (mut state, mut error): (TaskState, Option<String>) = match (&end, &stop) {
            (_, Some(Stop::Cancel)) => (TaskState::Cancelled, None),
            (_, Some(Stop::Shutdown)) => (TaskState::Interrupted, None),
            (End::Finished { .. }, None) => {
                let d = verify::decide(&Facts { kind, engine_ok, repo_changed, changed: &changed_paths, build: build.status, tests: tests.status });
                // A check that ran out of time proves nothing either way.
                if d.state == TaskState::Succeeded && self.check_incomplete {
                    (TaskState::CompletedUnverified, None)
                } else {
                    (d.state, d.error)
                }
            }
            (End::Failed { error }, _) => (TaskState::Failed, Some(error.clone())),
            (End::Cancelled | End::PauseDenied, _) => (TaskState::Cancelled, None),
            (End::ShutDown | End::EngineInterrupted, _) => (TaskState::Interrupted, None),
            (End::Limit(m), _) => (TaskState::Failed, Some(m.clone())),
            (End::LockLost, _) => (
                TaskState::Failed,
                Some("Chalk lost its lock on this project (another process took it over), so the task was stopped.".to_string()),
            ),
            (End::EngineGone(m), _) => (TaskState::Failed, Some(m.clone())),
        };
        if let Some(e) = &report_error
            && matches!(state, TaskState::Succeeded | TaskState::CompletedUnverified)
        {
            state = TaskState::Failed;
            error = Some(format!("Chalk could not compare the project with where the task started, so the result can't be confirmed: {e}"));
        }

        // Notes for the person.
        notes.splice(0..0, final_report.notes.iter().cloned());
        if self.baseline.dirty_count() > 0 {
            notes.push(format!(
                "{} file(s) already had uncommitted changes when the task started; they were preserved and are marked in the file list.",
                self.baseline.dirty_count()
            ));
        }
        if !final_report.untouched_prior_changes.is_empty() {
            notes.push(format!("{} of those files were not touched by the task.", final_report.untouched_prior_changes.len()));
        }
        if final_report.changed_files.iter().any(|f| f.redacted) {
            notes.push("Changes to sensitive files are listed, but their content is hidden.".to_string());
        }
        if !external.is_empty() || self.external_ref_moved {
            notes.push("Something changed in the repository while the task ran that the task did not account for.".to_string());
        }
        if !undeclared.is_empty() {
            notes.push("The task also changed files beyond the ones declared up front.".to_string());
        }
        let scratch: Vec<String> = final_report.changed_files.iter().map(|f| f.path.clone()).filter(|p| looks_like_scratch(p)).collect();
        if !scratch.is_empty() {
            notes.push(format!("These look like temporary files left behind: {}.", list_some(&scratch)));
        }
        if kind == TaskKind::Edit
            && engine_ok
            && stop.is_none()
            && build.status != CheckStatus::Passed
            && tests.status != CheckStatus::Passed
            && build.status != CheckStatus::Failed
            && tests.status != CheckStatus::Failed
        {
            notes.push("No build or test could be run, so the result is not confirmed.".to_string());
        }
        if kind == TaskKind::Edit && engine_ok && !repo_changed && report_error.is_none() {
            notes.push("The task finished without changing any files.".to_string());
        }
        if let Some(e) = &report_error {
            notes.push(format!("The comparison with the starting state failed: {e}"));
        }

        // Finished worktrees are merged into the real project one at a time. Failures here are
        // reported honestly and the worktree is kept, never silently discarded.
        let error_before_apply = error.clone();
        (state, error) = self.apply_worktree(state, error, &mut notes, &changed_paths).await;
        let apply_failed = error != error_before_apply;
        if !apply_failed
            && matches!(state, TaskState::Succeeded | TaskState::CompletedUnverified)
            && self.worktree.is_none()
            && let Some(parent) = self.parent_worktree.take()
        {
            // Its changes went into the project with this task's.
            parent.remove().await;
        }

        let summary = if apply_failed && matches!(state, TaskState::Failed) {
            error.clone().unwrap_or_default()
        } else {
            match (&end, state) {
            (End::Finished { summary }, _) => {
                let s = summarize(summary, self.ctx.config.max_summary_chars);
                if s.is_empty() {
                    if changed_paths.is_empty() { "The task finished without changing any files.".to_string() } else { format!("The task finished and changed {} file(s).", changed_paths.len()) }
                } else {
                    s
                }
            }
            (End::Failed { .. }, _) => "The coding assistant stopped with an error.".to_string(),
            (End::Cancelled, _) | (_, TaskState::Cancelled) if !matches!(end, End::PauseDenied) => {
                "Cancelled. Changes made so far are kept in a separate copy of the project.".to_string()
            }
            (End::PauseDenied, _) => "Stopped: the project changed outside the task and you chose not to continue. Nothing was overwritten.".to_string(),
            (End::ShutDown, _) | (_, TaskState::Interrupted) => {
                "The Chalk Desktop Agent stopped while this task was running. Changes made so far are kept in a separate copy of the project.".to_string()
            }
            (End::Limit(m), _) => format!("{m} Changes made so far are kept in a separate copy of the project."),
            (End::LockLost, _) => "The task was stopped when its project lock was lost. Changes made so far are kept in a separate copy of the project.".to_string(),
            (End::EngineGone(_), _) => "The coding assistant stopped unexpectedly. Changes made so far are kept in a separate copy of the project.".to_string(),
            _ => "The task ended.".to_string(),
            }
        };

        let verification = Verification {
            engine_exit_ok: engine_ok,
            repo_changed,
            build,
            tests,
            undeclared_changes: undeclared,
            external_changes: external,
            notes,
        };
        let main_head_after = git::head(&self.main_root).await.ok().flatten();
        let mut outcome = Outcome {
            state,
            summary,
            error,
            verification: Some(verification),
            changed_files: final_report.changed_files.clone(),
            diff: final_report.patch.clone().map(|p| DiffPayload { patch: p.patch, truncated: p.truncated, omitted_paths: p.omitted_paths }),
            commands_run: self.commands_run,
            duration_secs: self.started.elapsed().as_secs(),
            branch: self.source_branch.clone().or_else(|| final_report.branch_after.clone()),
            head_before: self.baseline.head().map(str::to_string).or_else(|| final_report.head_before.clone()),
            head_after: main_head_after.or_else(|| final_report.head_after.clone()),
        };
        if let Some(d) = &mut outcome.diff
            && d.patch.len() > MAX_DIFF_BYTES
        {
            d.patch.truncate(MAX_DIFF_BYTES);
            d.truncated = true;
        }
        scrub_outcome(&mut outcome, &self.em.scrub);

        // Release the project before announcing the end, so a follow-up task can start at once.
        self.lease.take();
        self.meta.summary = Some(outcome.summary.chars().take(500).collect());
        self.meta.error = outcome.error.clone();
        self.set_state(state, outcome.error.clone().or_else(|| Some(state_label(state).to_string())));
        let task_id = self.task_id();
        self.em.emit(AgentEvent::Finished { task_id: task_id.clone(), outcome: Box::new(outcome.clone()) });

        // Remember it in the registry (prose only, never code).
        {
            let mut reg = self.ctx.registry.lock().await;
            let pid = &self.start.project_id;
            let _ = reg.record_activity(pid, &format!("{}: {}", state_label(state), one_line(&outcome.summary, 160)));
            let _ = reg.record_task(pid, task_ref(&task_id, kind, state, &outcome.summary));
            if kind == TaskKind::Inspect
                && state == TaskState::Succeeded
                && outcome.summary.chars().count() >= 120
                && !outcome.summary.contains("[code omitted]")
                && reg.get(pid).is_some_and(|p| p.summary.is_none() || p.summary_stale)
            {
                let _ = reg.set_summary(pid, &outcome.summary);
            }
        }
        outcome
    }
}

// ───────────────────────────── recovery after a restart ─────────────────────────────

pub(super) async fn recover(ctx: &RunnerContext) -> Vec<String> {
    let mut done = Vec::new();
    for mut meta in meta::unfinished(&ctx.dev) {
        if ctx.locks.active(&meta.project_id).iter().any(|l| l.task_id == meta.task_id) {
            continue; // a live agent process still owns it
        }
        let mut em = Emitter::new(ctx, &meta.task_id);
        let root = {
            let reg = ctx.registry.lock().await;
            reg.get(&meta.project_id).map(|p| p.path.clone())
        };
        if let Some(root) = &root {
            em.scrub = Scrubber::for_project(root);
        }
        let report = match Baseline::load(&ctx.dev, &meta.task_id) {
            Ok(Some(b)) => b.report_after(&ReportOptions::default()).await.ok(),
            _ => None,
        };
        let message = "The Chalk Desktop Agent stopped (or was restarted) while this task was running. What was done so far was kept.".to_string();
        let (changed, diff, branch, before, after, notes, changed_flag) = match report {
            Some(r) => (
                r.changed_files.clone(),
                r.patch.clone().map(|p| DiffPayload { patch: p.patch, truncated: p.truncated, omitted_paths: p.omitted_paths }),
                r.branch_after.clone(),
                r.head_before.clone(),
                r.head_after.clone(),
                r.notes.clone(),
                !r.changed_files.is_empty() || r.head_moved || r.branch_changed,
            ),
            None => (Vec::new(), None, meta.branch.clone(), meta.head_before.clone(), None, Vec::new(), false),
        };
        let mut outcome = Outcome {
            state: TaskState::Interrupted,
            summary: message.clone(),
            error: None,
            verification: Some(Verification {
                engine_exit_ok: false,
                repo_changed: changed_flag,
                build: not_run(),
                tests: not_run(),
                undeclared_changes: Vec::new(),
                external_changes: Vec::new(),
                notes,
            }),
            changed_files: changed,
            diff,
            commands_run: 0,
            duration_secs: (now_unix() - meta.started_at).max(0) as u64,
            branch,
            head_before: before,
            head_after: after,
        };
        scrub_outcome(&mut outcome, &em.scrub);
        em.emit(AgentEvent::TaskState { task_id: meta.task_id.clone(), state: TaskState::Interrupted, message: Some(message.clone()) });
        em.emit(AgentEvent::Finished { task_id: meta.task_id.clone(), outcome: Box::new(outcome) });
        meta.state = TaskState::Interrupted;
        meta.summary = Some(message.clone());
        let _ = meta.save(&ctx.dev);
        {
            let mut reg = ctx.registry.lock().await;
            if reg.get(&meta.project_id).is_some() {
                let _ = reg.record_task(&meta.project_id, task_ref(&meta.task_id, meta.kind, TaskState::Interrupted, &message));
                let _ = reg.record_activity(&meta.project_id, &format!("{}: {}", state_label(TaskState::Interrupted), one_line(&message, 160)));
            }
        }
        done.push(meta.task_id.clone());
    }
    done
}
