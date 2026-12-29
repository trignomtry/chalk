//! Tasks: creation and locks, the state machine the agent's events drive, approvals, hello
//! reconciliation and the watchdog.
//!
//! The rules that matter:
//!
//! * **The agent is the authority on what happened; the server is the authority on what is
//!   allowed.** The server never reports success because the agent stopped: `Finished` carries the
//!   verification and [`verdict`] downgrades an over-claiming outcome (an Inspect task that changed
//!   files, an Edit task with no passing check) instead of repeating it.
//! * **Final states are sticky**, except that a late `Finished` replaces `Interrupted`, and that a
//!   task interrupted only because its computer went quiet (`Reason::Offline`) comes back to life if
//!   the agent turns out to still be running it.
//! * **Time is the server's.** Active minutes are counted from the server's clock while the task is
//!   working and its computer is in contact, never from what an agent says about its own clock.
//! * **A cut-off never lies.** When the owner loses Chalk Pro or a limit is reached the server asks
//!   the agent to stop (`CancelTask`) and gives it a short grace to say what it kept; if the agent
//!   is not reachable the task is closed as interrupted, with the real reason, at once.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use chalk_protocol::{
    AgentEvent, Approval, ApprovalKind, Capabilities, CheckStatus, Command, ContinueTask, Decision, EventEnvelope, Freshness,
    Hello, HelloResponse, LlmEndpoint, Outcome, ProjectReport, StartTask, TaskKind, TaskLimits, TaskState,
};

use super::{
    ALIAS, Deps, ProState, memory, pro_state, sanitize,
    devices::{CONTROL_TTL_SECS, QueueError, clip, is_online},
    store::{Activity, Core, DeviceRec, MemoryNote, Reason, TaskRec, TaskSlot, ThreadNote, mint_token, valid_id},
};
use crate::{AppState, learner::new_id, usage::{LimitHit, Metric}};

pub const MAX_INSTRUCTION_CHARS: usize = 8_000;
pub const MAX_INTENT_PATHS: usize = 50;
/// How long a task may wait for an offline computer when the person asked to queue it.
pub const QUEUE_WAIT_SECS: i64 = 30 * 60;
/// How long a task started on an online computer may wait to be picked up.
pub const START_TTL_ONLINE_SECS: i64 = 120;
/// A computer silent this long gets a "lost contact" notice on its live tasks.
pub const LOST_CONTACT_SECS: i64 = 90;
/// A computer silent this long has its live tasks closed as interrupted.
pub const INTERRUPT_AFTER_SECS: i64 = 10 * 60;
/// After a stop is requested the agent has this long to confirm before the server closes the task.
pub const CANCEL_GRACE_SECS: i64 = 90;
/// A task token outlives the task's maximum duration by this much (the watchdog stops it first).
pub const TOKEN_GRACE_SECS: i64 = 10 * 60;
/// The time limit counts working time only (not approvals, pauses, the project's own checks or
/// sleep), so a task can take longer than its limit by the clock. It is still stopped once this
/// many times its limit has passed by the clock, whatever it reports.
pub const WALL_LIMIT_FACTOR: i64 = 3;
/// The agent stops a task itself when its working time reaches the limit; the server only steps in
/// if the task is still going this long after that.
pub const LIMIT_GRACE_SECS: i64 = 120;
/// How long a task the agent accepted but is holding until another task on that computer finishes
/// may wait before the server gives up on it.
pub const AGENT_QUEUE_HOLD_SECS: i64 = 4 * 60 * 60;

/// The longest a task may run by the clock (the backstop above its working-time limit).
fn wall_limit_secs(max_minutes: u32) -> i64 {
    i64::from(max_minutes) * 60 * WALL_LIMIT_FACTOR
}
/// Most seconds one accounting step can add (a gap longer than this was not observed).
const MAX_ACCOUNT_STEP_SECS: i64 = 300;
const MAX_APPROVALS: usize = 50;
const MAX_CHANGED_FILES: usize = 2_000;
/// Finished tasks are kept this long.
const KEEP_FINISHED_SECS: i64 = 90 * 24 * 3600;
/// A finished task's event log leaves memory this long after it ended.
const EVICT_AFTER_SECS: i64 = 300;
const MAX_PRUNE_PER_TICK: usize = 50;

// ---- wording --------------------------------------------------------------------------------------

fn stopped_label(reason: Option<Reason>) -> &'static str {
    match reason {
        Some(Reason::Offline) => "Stopped: your computer went offline",
        Some(Reason::AgentRestarted) => "Stopped: the Chalk Desktop Agent restarted",
        Some(Reason::DeviceRevoked) => "Stopped: this computer was disconnected",
        Some(Reason::ProCutoff) => "Stopped: your Chalk Pro access ended",
        Some(Reason::UsageLimit) => "Stopped: you reached a Build Pro limit",
        Some(Reason::MaxDuration) => "Stopped: it reached the time limit",
        Some(Reason::CommandLimit) => "Stopped: it reached the command limit",
        Some(Reason::NotStarted) => "Couldn't start: your computer didn't pick it up",
        Some(Reason::AgentError) => "Couldn't continue on your computer",
        Some(Reason::User) | None => "Stopped before it finished",
    }
}

/// The human text for a task's state.
pub fn state_label(rec: &TaskRec, device_online: bool) -> String {
    match rec.state {
        TaskState::Queued if !device_online && rec.delivered_at.is_none() => "Waiting for your computer".into(),
        TaskState::Queued => "Waiting to start".into(),
        TaskState::Preflight => "Checking your project".into(),
        TaskState::Running if rec.lost_contact => "Working… (lost contact)".into(),
        TaskState::Running => "Working…".into(),
        TaskState::WaitingApproval => "Waiting for your OK".into(),
        TaskState::Paused => "Paused — the repository changed".into(),
        TaskState::Cancelling => "Stopping…".into(),
        TaskState::Succeeded => "Done — verified".into(),
        TaskState::CompletedUnverified => "Done".into(),
        TaskState::Failed => "Failed".into(),
        TaskState::Cancelled => match rec.reason {
            Some(Reason::User) | None => "Cancelled".into(),
            Some(r) => stopped_label(Some(r)).into(),
        },
        TaskState::Interrupted => stopped_label(rec.reason).into(),
        TaskState::Rejected => match rec.reason {
            Some(Reason::NotStarted) if rec.turns > 1 => "Couldn't continue: your computer didn't pick it up".into(),
            Some(Reason::NotStarted) => stopped_label(rec.reason).into(),
            _ => "Couldn't start".into(),
        },
    }
}

/// Approvals the person still has to answer (the ones already answered wait for the agent to
/// confirm and are not shown again).
pub fn pending_approvals(rec: &TaskRec) -> Vec<&Approval> {
    if !rec.is_live() {
        return Vec::new();
    }
    rec.approvals.iter().filter(|a| !rec.decisions.contains_key(&a.id)).collect()
}

pub fn needs_attention(rec: &TaskRec) -> bool {
    rec.is_live() && (!pending_approvals(rec).is_empty() || rec.state == TaskState::Paused)
}

/// Destructive operations, pushes and deploys can never be pre-approved for good.
pub fn can_always_allow(kind: ApprovalKind) -> bool {
    !matches!(kind, ApprovalKind::Destructive | ApprovalKind::Push | ApprovalKind::Deploy | ApprovalKind::Question)
}

fn reason_message(reason: Reason) -> &'static str {
    match reason {
        Reason::ProCutoff => {
            "Your Chalk Pro access ended, so this task was stopped. What it already changed is still on your computer."
        }
        Reason::MaxDuration => "This task reached the time limit for a single task, so it was stopped. What it already changed is still on your computer.",
        Reason::CommandLimit => "This task reached the limit on commands for a single task, so it was stopped. What it already changed is still on your computer.",
        Reason::UsageLimit => "You reached a Build Pro usage limit, so this task was stopped. What it already changed is still on your computer.",
        Reason::User => "Stopping at your request.",
        Reason::Offline => "Your computer went offline, so the task stopped. What it already changed is still on your computer.",
        Reason::AgentRestarted => "The Chalk Desktop Agent restarted, so the task stopped. What it already changed is still on your computer.",
        Reason::DeviceRevoked => "This computer was disconnected from Chalk, so the task stopped. What it already changed is still on your computer.",
        Reason::NotStarted => "Your computer didn't pick the task up in time, so it was never started.",
        Reason::AgentError => "Your computer could not continue this task. Nothing was lost; try sending the message again.",
    }
}

// ---- creating a task ------------------------------------------------------------------------------

/// What a person (or the chat) asks for.
pub struct NewTask {
    pub project_id: String,
    pub instruction: String,
    pub kind: TaskKind,
    pub intent_paths: Vec<String>,
    pub parent_task_id: Option<String>,
    pub queue_if_offline: bool,
}

/// A chat message sent to an existing task: steers it while it is live, or reopens and continues
/// it with the same session and worktree once it has ended.
pub struct NewMessage {
    pub task_id: String,
    pub message: String,
    pub queue_if_offline: bool,
}

#[derive(Debug)]
pub enum SendError {
    Pro(ProState),
    NoTask,
    Offline { device: String },
    Unavailable,
    Usage(LimitHit),
    NoModel,
    QueueFull,
    /// The task is stopping and cannot take a new message.
    Stopping,
    Invalid(String),
}

enum SendStep {
    Done(TaskRec),
    Refused(SendError),
    /// The task changed state between the check and the lock; retry the decision.
    Race,
}

struct ContinueArgs {
    user: String,
    task_id: String,
    message: String,
    context: Option<String>,
    llm_base: String,
    context_window: Option<u32>,
    limits: TaskLimits,
    queue_if_offline: bool,
}

pub struct StartArgs {
    pub user: String,
    pub new: NewTask,
    /// Background from memory (prose only).
    pub context: Option<String>,
    /// `<public url>/api/agent/llm/v1`
    pub llm_base: String,
    /// The model's context window, when known, so the agent's engine does not compact early.
    pub context_window: Option<u32>,
    pub limits: TaskLimits,
}

#[derive(Debug)]
pub enum CreateError {
    /// Not (or no longer) on Chalk Pro.
    Pro(ProState),
    NoProject,
    NoParent,
    Offline { device: String },
    Unavailable,
    Usage(LimitHit),
    /// No model can be served for Build Pro on this server right now.
    NoModel,
    QueueFull,
    Invalid(String),
}

pub fn validate_new(new: &mut NewTask) -> Result<(), CreateError> {
    new.instruction = clip(&sanitize::redact(&new.instruction), MAX_INSTRUCTION_CHARS);
    if new.instruction.is_empty() {
        return Err(CreateError::Invalid("Tell Chalk what to do.".into()));
    }
    if !super::store::valid_ref(&new.project_id) {
        return Err(CreateError::NoProject);
    }
    if new.intent_paths.len() > MAX_INTENT_PATHS {
        return Err(CreateError::Invalid(format!("List at most {MAX_INTENT_PATHS} files or folders.")));
    }
    for p in &new.intent_paths {
        if !chalk_protocol::is_safe_relative_path(p) {
            return Err(CreateError::Invalid(format!("\"{}\" is not a path inside the project.", clip(p, 80))));
        }
    }
    if let Some(parent) = &new.parent_task_id {
        if !valid_id("tsk", parent) {
            return Err(CreateError::NoParent);
        }
    }
    Ok(())
}

/// The whole of "start a task": the one code path behind `POST /api/buildpro/tasks` and the chat
/// tool. Everything is re-checked here, in order, so no caller can skip a step.
pub fn create_task(st: &Arc<AppState>, user: &str, mut new: NewTask) -> Result<TaskRec, CreateError> {
    // 1. entitlement
    let standing = pro_state(&st.entitlements, user);
    if standing != ProState::Active {
        return Err(CreateError::Pro(standing));
    }
    validate_new(&mut new)?;
    // A model has to exist for Build Pro, and it has to be one the proxy can reach.
    match st.model_for_alias(user, ALIAS) {
        Some((_, client)) if client.provider != crate::model::Provider::MistralRs => {}
        _ => return Err(CreateError::NoModel),
    }
    // 2. ownership (and what memory knows about the project, read before taking the hub's lock)
    let project_name = st
        .buildpro
        .read(|c, _| c.find_project(user, &new.project_id).map(|(_, p)| p.name.clone()))
        .ok_or(CreateError::NoProject)?;
    let context = memory::context_for(st, user, &new.project_id, &project_name, &new.instruction);
    let deps = Deps::of(st);
    let args = StartArgs {
        user: user.to_string(),
        new,
        context,
        llm_base: format!("{}/api/agent/llm/v1", st.buildpro.public_url()),
        context_window: st.context_window_for_alias(user, ALIAS),
        limits: TaskLimits::default(),
    };
    let (result, fx) = st.buildpro.run(|core, now| core.start_task(&deps, args, now));
    super::dispatch(st, fx);
    result
}

/// Send a chat message to a task: steer it while it is live, or continue it after it ended.
/// Everything is re-checked under the hub lock, and a state transition racing the check retries
/// the decision once so the message is never dropped on a technicality.
pub fn send_message(st: &Arc<AppState>, user: &str, new: NewMessage) -> Result<TaskRec, SendError> {
    if pro_state(&st.entitlements, user) != ProState::Active {
        return Err(SendError::Pro(pro_state(&st.entitlements, user)));
    }
    let message = clip(&sanitize::redact(&new.message), MAX_INSTRUCTION_CHARS);
    if message.trim().is_empty() {
        return Err(SendError::Invalid("Write a message first.".into()));
    }
    if !valid_id("tsk", &new.task_id) {
        return Err(SendError::NoTask);
    }
    for _ in 0..4 {
        let info = st.buildpro.read(|core, _| {
            core.task_of(user, &new.task_id).map(|r| {
                (
                    r.state.is_final(),
                    r.project_id.clone(),
                    r.project_name.clone(),
                )
            })
        });
        let Some((final_state, project_id, project_name)) = info else {
            return Err(SendError::NoTask);
        };
        if !final_state {
            let res = st.buildpro.run_fx(st, |core, now| core.steer_task(user, &new.task_id, &message, now));
            match res {
                SendStep::Done(rec) => return Ok(rec),
                SendStep::Refused(e) => return Err(e),
                SendStep::Race => continue,
            }
        }
        // Continuing needs a model route, like starting a task does.
        match st.model_for_alias(user, ALIAS) {
            Some((_, client)) if client.provider != crate::model::Provider::MistralRs => {}
            _ => return Err(SendError::NoModel),
        }
        let context = memory::context_for(st, user, &project_id, &project_name, &message);
        let args = ContinueArgs {
            user: user.to_string(),
            task_id: new.task_id.clone(),
            message: message.clone(),
            context,
            llm_base: format!("{}/api/agent/llm/v1", st.buildpro.public_url()),
            context_window: st.context_window_for_alias(user, ALIAS),
            limits: TaskLimits::default(),
            queue_if_offline: new.queue_if_offline,
        };
        let res = st.buildpro.run_fx(st, |core, now| core.continue_task(&Deps::of(st), args, now));
        match res {
            SendStep::Done(rec) => return Ok(rec),
            SendStep::Refused(e) => return Err(e),
            SendStep::Race => continue,
        }
    }
    Err(SendError::NoTask)
}

impl Core {
    fn rec(&self, id: &str) -> Option<&TaskRec> {
        self.tasks.get(id).map(|s| &s.rec)
    }

    fn rec_mut(&mut self, id: &str) -> Option<&mut TaskRec> {
        self.tasks.get_mut(id).map(|s| &mut s.rec)
    }

    /// A task of `user` (other accounts' ids do not exist).
    pub fn task_of(&self, user: &str, id: &str) -> Option<&TaskRec> {
        self.rec(id).filter(|r| r.username == user)
    }

    /// A connected project of `user` and the computer it lives on.
    pub fn find_project(&self, user: &str, project_id: &str) -> Option<(&DeviceRec, &ProjectReport)> {
        self.devices
            .values()
            .filter(|d| d.username == user && d.revoked_at.is_none())
            .find_map(|d| {
                let p = self.mirrors.get(&d.id)?.projects.iter().find(|p| p.id == project_id)?;
                Some((d, p))
            })
    }

    /// The live task of a project that is holding it, for the "active task" badge.
    pub fn active_task_of(&self, device_id: &str, project_id: &str) -> Option<&TaskRec> {
        self.tasks
            .values()
            .map(|s| &s.rec)
            .filter(|t| t.is_live() && t.device_id == device_id && t.project_id == project_id)
            .max_by_key(|t| (t.kind == TaskKind::Edit, t.created_at))
    }

    /// Creates and queues a task: ownership → device online → project usable → lock → usage →
    /// token and `StartTask` → record. Nothing is left half-done when a step refuses.
    pub fn start_task(&mut self, deps: &Deps, a: StartArgs, now: i64) -> Result<TaskRec, CreateError> {
        let StartArgs { user, new, context, llm_base, context_window, limits } = a;
        if !deps.pro_active(&user) {
            return Err(CreateError::Pro(pro_state(deps.ent, &user)));
        }
        let (device_id, device_name, online, project_name, freshness, branch) = {
            let (dev, project) = self.find_project(&user, &new.project_id).ok_or(CreateError::NoProject)?;
            let branch = project.git.as_ref().filter(|g| !g.detached).and_then(|g| g.branch.clone());
            (dev.id.clone(), dev.name.clone(), is_online(dev, now), project.name.clone(), project.freshness, branch)
        };
        let parent_summary = match &new.parent_task_id {
            Some(pid) => match self.task_of(&user, pid) {
                Some(t) if t.project_id == new.project_id => Some(t.outcome.as_ref().map(|o| o.summary.clone()).unwrap_or_default()),
                _ => return Err(CreateError::NoParent),
            },
            None => None,
        };
        if !online && !new.queue_if_offline {
            return Err(CreateError::Offline { device: device_name });
        }
        if freshness == Freshness::Unavailable {
            return Err(CreateError::Unavailable);
        }
        for m in [Metric::BuildProTasks, Metric::BuildProMinutes, Metric::BuildProCommands, Metric::BuildProModelTokens] {
            deps.usage.check(&user, m, 1).map_err(CreateError::Usage)?;
        }

        let id = new_id("tsk");
        let wait = if online { START_TTL_ONLINE_SECS } else { QUEUE_WAIT_SECS };
        let token_expires_at = now + wait + wall_limit_secs(limits.max_minutes) + TOKEN_GRACE_SECS;
        let (token, token_hash) = mint_token("ctt", &id);
        let mut context = context.unwrap_or_default();
        if let Some(sum) = parent_summary.filter(|s| !s.is_empty()) {
            if !context.is_empty() {
                context.push_str("\n\n");
            }
            context.push_str(&format!("This continues an earlier task. What that task did: {sum}"));
        }
        let start = StartTask {
            task_id: id.clone(),
            project_id: new.project_id.clone(),
            kind: new.kind,
            instruction: new.instruction.clone(),
            context: Some(context).filter(|c| !c.is_empty()),
            intent_paths: new.intent_paths.clone(),
            // Only a branch the mirror is sure about; a stale one would make the agent refuse a
            // task for a branch the person has since left.
            expected_branch: branch.filter(|_| freshness == Freshness::Current),
            engine: None,
            llm: Some(LlmEndpoint {
                base_url: llm_base,
                api_key: token,
                model: ALIAS.to_string(),
                context_window,
                supports_images: false,
                expires_at: token_expires_at,
            }),
            limits: limits.clone(),
            parent_task_id: new.parent_task_id.clone(),
        };
        let env = self
            .queue_command(&device_id, Command::StartTask(start), now, wait, Some(&id))
            .map_err(|e| match e {
                QueueError::Full => CreateError::QueueFull,
                QueueError::NoDevice => CreateError::NoProject,
            })?;
        // Counted last: a refusal above never costs anything. A lost race here undoes the queueing.
        if let Err(hit) = deps.usage.consume(&user, Metric::BuildProTasks, 1) {
            self.drop_task_commands(&device_id, &id);
            return Err(CreateError::Usage(hit));
        }
        let rec = TaskRec {
            id: id.clone(),
            username: user,
            device_id,
            device_name,
            project_id: new.project_id,
            project_name,
            kind: new.kind,
            instruction: new.instruction,
            intent_paths: new.intent_paths,
            parent_task_id: new.parent_task_id,
            turns: 1,
            state: TaskState::Queued,
            reason: None,
            reason_detail: None,
            created_at: now,
            updated_at: now,
            started_at: None,
            finished_at: None,
            queue_if_offline: new.queue_if_offline,
            start_expires_at: now + wait,
            delivered_at: None,
            command_id: env.id,
            last_seq: 0,
            event_count: 0,
            activity: None,
            plan: Vec::new(),
            approvals: Vec::new(),
            decisions: BTreeMap::new(),
            changed_files: Vec::new(),
            outcome: None,
            has_patch: false,
            engine: None,
            branch: None,
            head_before: None,
            head_after: None,
            commands_run: 0,
            commands_metered: 0,
            elapsed_secs: 0,
            active_secs: 0,
            limit_secs: None,
            minutes_metered: 0,
            last_account_at: now,
            token_hash,
            token_expires_at,
            max_minutes: limits.max_minutes,
            max_commands: limits.max_commands,
            lost_contact: false,
            cancel_deadline: None,
            memory_noted: false,
        };
        let out = rec.clone();
        self.tasks.insert(id.clone(), TaskSlot::new(rec));
        self.ensure_lines(&id);
        let note = if online {
            None
        } else {
            Some(format!("Waiting for {} to come online. The task starts by itself within 30 minutes, or it is cancelled.", out.device_name))
        };
        self.log_server(&id, AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Queued, message: note }, now);
        Ok(out)
    }

    /// Steer a live task with a message from the person. Queued behind its `StartTask` when it has
    /// not been picked up yet; the agent delivers it before the next model call.
    fn steer_task(&mut self, user: &str, id: &str, message: &str, now: i64) -> SendStep {
        let Some(rec) = self.task_of(user, id).cloned() else {
            return SendStep::Refused(SendError::NoTask);
        };
        if rec.state.is_final() {
            return SendStep::Race;
        }
        if rec.state == TaskState::Cancelling {
            return SendStep::Refused(SendError::Stopping);
        }
        let device_id = rec.device_id.clone();
        let Some(dev) = self.devices.get(&device_id).filter(|d| d.username == user && d.revoked_at.is_none()) else {
            return SendStep::Refused(SendError::Offline { device: rec.device_name.clone() });
        };
        if !is_online(dev, now) {
            return SendStep::Refused(SendError::Offline { device: dev.name.clone() });
        }
        if self
            .queue_command(
                &device_id,
                Command::SteerTask { task_id: id.to_string(), message: message.to_string() },
                now,
                CONTROL_TTL_SECS,
                Some(id),
            )
            .is_err()
        {
            return SendStep::Refused(SendError::QueueFull);
        }
        self.log_server(id, AgentEvent::UserMessage { task_id: id.to_string(), text: message.to_string() }, now);
        SendStep::Done(self.task_of(user, id).cloned().unwrap_or(rec))
    }

    /// Reopen an ended task as a new chat turn. It keeps its event history and sequence watermark
    /// (the agent's outbox continues numbering), gets a fresh task token and limits, and continues
    /// with the same coding session and worktree on the computer.
    fn continue_task(&mut self, deps: &Deps, a: ContinueArgs, now: i64) -> SendStep {
        let Some(rec) = self.task_of(&a.user, &a.task_id).cloned() else {
            return SendStep::Refused(SendError::NoTask);
        };
        if !rec.state.is_final() {
            return SendStep::Race;
        }
        let id = a.task_id.clone();
        let kind = rec.kind;
        let (device_id, device_name, online, freshness, branch, prev_summary) = {
            let Some((dev, project)) = self.find_project(&a.user, &rec.project_id) else {
                return SendStep::Refused(SendError::Unavailable);
            };
            let branch = project.git.as_ref().filter(|g| !g.detached).and_then(|g| g.branch.clone());
            (
                dev.id.clone(),
                dev.name.clone(),
                is_online(dev, now),
                project.freshness,
                branch,
                rec.outcome.as_ref().map(|o| o.summary.clone()).filter(|s| !s.is_empty()),
            )
        };
        if freshness == Freshness::Unavailable {
            return SendStep::Refused(SendError::Unavailable);
        }
        if !online && !a.queue_if_offline {
            return SendStep::Refused(SendError::Offline { device: device_name });
        }
        for m in [Metric::BuildProMinutes, Metric::BuildProCommands, Metric::BuildProModelTokens] {
            if let Err(hit) = deps.usage.check(&a.user, m, 1) {
                return SendStep::Refused(SendError::Usage(hit));
            }
        }
        let wait = if online { START_TTL_ONLINE_SECS } else { QUEUE_WAIT_SECS };
        let token_expires_at = now + wait + wall_limit_secs(a.limits.max_minutes) + TOKEN_GRACE_SECS;
        let (token, token_hash) = mint_token("ctt", &id);
        let mut context = a.context.unwrap_or_default();
        if let Some(sum) = prev_summary {
            if !context.is_empty() {
                context.push_str("\n\n");
            }
            context.push_str(&format!("This continues an earlier task. What that task did: {sum}"));
        }
        let cont = ContinueTask {
            task_id: id.clone(),
            project_id: rec.project_id.clone(),
            kind,
            message: a.message.clone(),
            context: Some(context).filter(|c| !c.is_empty()),
            intent_paths: Vec::new(),
            expected_branch: branch.filter(|_| freshness == Freshness::Current),
            engine: rec.engine.clone(),
            llm: Some(LlmEndpoint {
                base_url: a.llm_base,
                api_key: token,
                model: ALIAS.to_string(),
                context_window: a.context_window,
                supports_images: false,
                expires_at: token_expires_at,
            }),
            limits: a.limits.clone(),
        };
        let env = match self.queue_command(&device_id, Command::ContinueTask(cont), now, wait, Some(&id)) {
            Ok(env) => env,
            Err(QueueError::Full) => return SendStep::Refused(SendError::QueueFull),
            Err(QueueError::NoDevice) => return SendStep::Refused(SendError::Unavailable),
        };
        let Some(r) = self.rec_mut(&id) else {
            return SendStep::Refused(SendError::NoTask);
        };
        r.turns = r.turns.saturating_add(1);
        r.state = TaskState::Queued;
        r.reason = None;
        r.reason_detail = None;
        r.finished_at = None;
        r.started_at = None;
        r.updated_at = now;
        r.start_expires_at = now + wait;
        r.delivered_at = None;
        r.command_id = env.id;
        r.activity = None;
        r.plan.clear();
        r.approvals.clear();
        r.decisions.clear();
        r.changed_files.clear();
        r.outcome = None;
        r.has_patch = false;
        r.commands_run = 0;
        r.commands_metered = 0;
        r.elapsed_secs = 0;
        r.limit_secs = Some(0);
        r.last_account_at = now;
        r.token_hash = token_hash;
        r.token_expires_at = token_expires_at;
        r.max_minutes = a.limits.max_minutes;
        r.max_commands = a.limits.max_commands;
        r.lost_contact = false;
        r.cancel_deadline = None;
        r.memory_noted = false;
        let offline_note = if online {
            None
        } else {
            Some(format!("Waiting for {device_name} to come online. This message starts by itself within 30 minutes, or it is cancelled."))
        };
        self.log_server(&id, AgentEvent::UserMessage { task_id: id.clone(), text: a.message.clone() }, now);
        self.log_server(
            &id,
            AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Queued, message: offline_note },
            now,
        );
        SendStep::Done(self.task_of(&a.user, &id).cloned().unwrap_or(rec))
    }

    // ---- server-made log entries ----

    fn save(&mut self, id: &str, now: i64) {
        if let Some(r) = self.rec_mut(id) {
            r.updated_at = now;
        }
        self.mark_task(id);
        self.bump(id);
    }

    /// A line the server itself adds to a task's stream (sequence `0`, so clients never treat it
    /// as already seen).
    fn log_server(&mut self, id: &str, event: AgentEvent, now: i64) {
        let line = serde_json::to_string(&EventEnvelope { seq: 0, at: now, event }).unwrap_or_default();
        self.push_line(id, line, true);
        self.save(id, now);
    }

    fn log_notice(&mut self, id: &str, text: &str, now: i64) {
        self.log_server(id, AgentEvent::Notice { text: clip(text, 500) }, now);
    }

    fn log_state(&mut self, id: &str, state: TaskState, message: &str, now: i64) {
        self.log_server(
            id,
            AgentEvent::TaskState { task_id: id.to_string(), state, message: Some(clip(message, 500)).filter(|m| !m.is_empty()) },
            now,
        );
    }

    // ---- endings ----

    /// Records the end of a task: state, time, memory note, notification. Callers set the reason
    /// first.
    fn finalize(&mut self, deps: &Deps, id: &str, state: TaskState, now: i64) {
        self.account(deps, id, now, true);
        let Some(rec) = self.rec_mut(id) else { return };
        rec.state = state;
        rec.finished_at = Some(now);
        rec.updated_at = now;
        rec.cancel_deadline = None;
        rec.lost_contact = false;
        rec.activity = None;
        // The proxy refuses this task's token from now on.
        rec.token_expires_at = now;
        let (user, project_id, project_name, reason) = (rec.username.clone(), rec.project_id.clone(), rec.project_name.clone(), rec.reason);
        let summary = rec.outcome.as_ref().map(|o| o.summary.clone()).filter(|s| !s.is_empty());
        let summary_for_thread = summary.clone();
        let noted = rec.memory_noted;
        let label = state_label(rec, true);
        let instruction = rec.instruction.clone();
        if matches!(state, TaskState::Succeeded | TaskState::CompletedUnverified) && !noted {
            if let Some(text) = summary {
                rec.memory_noted = true;
                self.fx.notes.push(MemoryNote { user: user.clone(), project: project_id, text: format!("{project_name}: {text}") });
            }
        }
        if reason != Some(Reason::User) {
            self.fx.push.push((user.clone(), "Build Pro".into(), format!("{project_name}: {label}")));
            let mut text = format!("{project_name}: {label}.");
            if let Some(sum) = summary_for_thread {
                text.push(' ');
                text.push_str(&clip(&sum, 280));
            }
            self.fx.thread.push(ThreadNote { user, task_id: id.to_string(), title: clip(&instruction, 80), text, subtitle: label.clone() });
        }
        self.mark_task(id);
        self.bump(id);
    }

    /// Closes a live task as interrupted for `reason`, and says why in its stream.
    pub fn interrupt(&mut self, deps: &Deps, id: &str, now: i64, reason: Reason, message: &str) {
        let Some(rec) = self.rec_mut(id) else { return };
        if rec.state.is_final() {
            return;
        }
        rec.reason = Some(reason);
        rec.reason_detail = Some(clip(message, 500));
        self.log_state(id, TaskState::Interrupted, message, now);
        self.finalize(deps, id, TaskState::Interrupted, now);
    }

    /// A task that never started (its command expired or was never picked up).
    pub fn reject_unstarted(&mut self, deps: &Deps, id: &str, now: i64) {
        let Some(rec) = self.rec(id) else { return };
        if rec.state != TaskState::Queued {
            return;
        }
        let (device_id, queued, continuation) = (rec.device_id.clone(), rec.queue_if_offline, rec.turns > 1);
        self.drop_task_commands(&device_id, id);
        let message = if continuation && queued {
            "Your computer didn't come online within 30 minutes, so your message was not run. Earlier work is kept."
        } else if continuation {
            "Your computer didn't pick your message up in time, so it was not run. Earlier work is kept."
        } else if queued {
            "Your computer didn't come online within 30 minutes, so the task was cancelled and nothing was changed."
        } else {
            "Your computer didn't pick the task up in time, so it was never started and nothing was changed."
        };
        if let Some(rec) = self.rec_mut(id) {
            rec.reason = Some(Reason::NotStarted);
            rec.reason_detail = Some(message.into());
        }
        self.log_state(id, TaskState::Rejected, message, now);
        self.finalize(deps, id, TaskState::Rejected, now);
    }

    /// Asks for a task to stop, for `reason`. Not yet delivered: it is simply cancelled. Otherwise
    /// the agent is asked to stop and has [`CANCEL_GRACE_SECS`] to confirm; an unreachable computer
    /// is closed at once for server-side reasons.
    pub fn stop_task(&mut self, deps: &Deps, id: &str, now: i64, reason: Reason, message: &str) {
        let Some(rec) = self.rec(id) else { return };
        if rec.state.is_final() || rec.state == TaskState::Cancelling {
            return;
        }
        let (device_id, undelivered) = (rec.device_id.clone(), rec.state == TaskState::Queued && rec.delivered_at.is_none());
        let message = if message.is_empty() { reason_message(reason) } else { message };
        if undelivered {
            self.drop_task_commands(&device_id, id);
            if let Some(rec) = self.rec_mut(id) {
                rec.reason = Some(reason);
                rec.reason_detail = Some(clip(message, 500));
            }
            let text = if reason == Reason::User { "Cancelled before it started." } else { message };
            self.log_state(id, TaskState::Cancelled, text, now);
            self.finalize(deps, id, TaskState::Cancelled, now);
            return;
        }
        // The stop is asked for either way; an agent that comes back picks it up.
        let _ = self.queue_command(&device_id, Command::CancelTask { task_id: id.to_string() }, now, CONTROL_TTL_SECS, Some(id));
        let online = self.devices.get(&device_id).is_some_and(|d| is_online(d, now));
        if !online && reason != Reason::User {
            self.interrupt(deps, id, now, reason, message);
            return;
        }
        if let Some(rec) = self.rec_mut(id) {
            rec.reason = Some(reason);
            rec.reason_detail = Some(clip(message, 500));
            rec.state = TaskState::Cancelling;
            rec.cancel_deadline = Some(now + CANCEL_GRACE_SECS);
        }
        self.log_state(id, TaskState::Cancelling, message, now);
    }

    /// The person's own cancel. Idempotent; `false` if the task is not theirs.
    pub fn cancel_task(&mut self, deps: &Deps, user: &str, id: &str, now: i64) -> bool {
        if self.task_of(user, id).is_none() {
            return false;
        }
        self.stop_task(deps, id, now, Reason::User, "");
        true
    }

    /// An interruption caused only by silence is undone when the agent shows it is still working.
    fn revive(&mut self, id: &str, now: i64) {
        let Some(rec) = self.rec_mut(id) else { return };
        let state = if rec.approvals.iter().any(|a| !rec.decisions.contains_key(&a.id)) {
            TaskState::WaitingApproval
        } else {
            TaskState::Running
        };
        rec.state = state;
        rec.reason = None;
        rec.reason_detail = None;
        rec.finished_at = None;
        rec.lost_contact = false;
        rec.last_account_at = now;
        let from_start = rec.started_at.unwrap_or(rec.created_at) + wall_limit_secs(rec.max_minutes) + TOKEN_GRACE_SECS;
        rec.token_expires_at = from_start.max(now + 60);
        let name = rec.device_name.clone();
        self.log_notice(id, &format!("Contact with {name} is back. The task was still running."), now);
        self.log_state(id, state, "", now);
    }

    // ---- accounting ----

    /// Counts what a task used since the last look: active minutes from the server's clock (only
    /// while it is working and its computer is in contact) and commands from what the agent
    /// reported. Safe to call any number of times.
    fn account(&mut self, deps: &Deps, id: &str, now: i64, finishing: bool) {
        let online = self
            .rec(id)
            .and_then(|r| self.devices.get(&r.device_id))
            .is_some_and(|d| is_online(d, now));
        let Some(rec) = self.rec_mut(id) else { return };
        let step = (now - rec.last_account_at).clamp(0, MAX_ACCOUNT_STEP_SECS) as u64;
        rec.last_account_at = now;
        let working = matches!(rec.state, TaskState::Preflight | TaskState::Running | TaskState::Cancelling);
        if working && online {
            rec.active_secs += step;
        }
        // A task that actually ran for part of a minute is billed for that minute (the fast native
        // engine often finishes inside the same server second it started in).
        let worked_secs = if finishing && working && online { rec.active_secs.max(1) } else { rec.active_secs };
        let whole = if finishing { worked_secs.div_ceil(60) } else { worked_secs / 60 };
        let minutes = whole.saturating_sub(rec.minutes_metered);
        rec.minutes_metered += minutes;
        let commands = u64::from(rec.commands_run.saturating_sub(rec.commands_metered));
        rec.commands_metered = rec.commands_metered.max(rec.commands_run);
        let user = rec.username.clone();
        if minutes > 0 {
            deps.usage.record(&user, Metric::BuildProMinutes, minutes);
        }
        if commands > 0 {
            deps.usage.record(&user, Metric::BuildProCommands, commands);
        }
        if minutes > 0 || commands > 0 {
            self.mark_task(id);
        }
    }

    // ---- events from the agent ----

    /// Applies a batch in order. `duplicates` were already applied (their per-task sequence is at
    /// or below the task's watermark) and change nothing, including usage.
    pub fn apply_events(&mut self, deps: &Deps, device_id: &str, batch: Vec<EventEnvelope>, now: i64) -> EventStats {
        let mut stats = EventStats::default();
        self.contact(device_id, now);
        for env in batch {
            let EventEnvelope { seq, at, event } = env;
            let task_id = event.task_id().map(str::to_string);
            let (event, patch) = match sanitize::clean_event(event) {
                Ok(x) => x,
                Err(e) => {
                    stats.reject(e);
                    continue;
                }
            };
            let Some(tid) = task_id else {
                self.apply_device_event(deps, device_id, event, now);
                stats.accepted += 1;
                continue;
            };
            let Some(rec) = self.rec(&tid).filter(|r| r.device_id == device_id) else {
                stats.reject("an event named a task that does not belong to this computer".into());
                continue;
            };
            if seq == 0 {
                stats.reject("task events need a sequence number starting at 1".into());
                continue;
            }
            if seq <= rec.last_seq {
                stats.duplicates += 1;
                continue;
            }
            // An agent's timestamp is shown as it sent it, unless its clock is clearly off.
            let at = if at > 0 && (at - now).abs() < 86_400 { at } else { now };
            match self.apply_task_event(deps, &tid, seq, at, event, patch, now) {
                Ok(()) => stats.accepted += 1,
                Err(e) => stats.reject(e),
            }
        }
        stats
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_task_event(
        &mut self,
        deps: &Deps,
        id: &str,
        seq: u64,
        at: i64,
        event: AgentEvent,
        patch: Option<String>,
        now: i64,
    ) -> Result<(), String> {
        use AgentEvent as E;
        let (state, reason) = {
            let r = self.rec(id).ok_or("unknown task")?;
            (r.state, r.reason)
        };
        let is_finished = matches!(event, E::Finished { .. });
        if state.is_final() {
            let ends = is_finished || matches!(&event, E::TaskState { state: s, .. } if s.is_final());
            if is_finished && state == TaskState::Interrupted {
                // A late `Finished` replaces `Interrupted`.
            } else if !ends && state == TaskState::Interrupted && reason == Some(Reason::Offline) {
                self.revive(id, now);
            } else {
                // Sticky: nothing about a closed task changes; the event is acknowledged only.
                if let Some(r) = self.rec_mut(id) {
                    r.last_seq = seq;
                }
                self.mark_task(id);
                return Ok(());
            }
        }
        // Time up to now belongs to the state the task was in until this event.
        self.account(deps, id, now, false);
        let important = !matches!(event, E::Log { .. } | E::Activity { .. } | E::Progress { .. } | E::FileChanged { .. });
        let mut logged = event.clone();
        let result: Result<(), String> = (|| {
            match event {
                E::TaskAccepted { branch, head, engine, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    r.branch = branch;
                    r.head_before = head;
                    r.engine = Some(engine);
                    if r.started_at.is_none() {
                        r.started_at = Some(now);
                        // The token's lifetime counts from the real start, not from a wait in a queue.
                        r.token_expires_at = r.token_expires_at.max(now + wall_limit_secs(r.max_minutes) + TOKEN_GRACE_SECS);
                    }
                    if r.state == TaskState::Queued {
                        r.state = TaskState::Preflight;
                    }
                }
                E::TaskState { state: reported, .. } => {
                    // A `Finished` event is the only way to a final state (docs/BUILD_PRO.md): it carries
                    // the outcome (summary, checks, diff). The agent announces every end with a plain
                    // `task_state` just before `Finished`; closing the task on that one would make the
                    // `Finished` that follows a no-op on a final task and lose the outcome of every
                    // failed, cancelled, interrupted or rejected task.
                    if reported.is_final() {
                        return Err("a task ends only with a finished event, which carries what was checked and what changed".into());
                    }
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    if reported == TaskState::Queued {
                        // The agent took the task but holds it until another task on that computer
                        // finishes. It has not started: no time counts yet, and it is not dropped as
                        // never picked up.
                        r.start_expires_at = r.start_expires_at.max(now + AGENT_QUEUE_HOLD_SECS);
                    } else if r.started_at.is_none() {
                        r.started_at = Some(now);
                        // The token's lifetime counts from the real start, not from a wait in a queue.
                        r.token_expires_at = r.token_expires_at.max(now + wall_limit_secs(r.max_minutes) + TOKEN_GRACE_SECS);
                    }
                    // A stop that was asked for is not undone by a late "running".
                    if r.state != TaskState::Cancelling && reported != TaskState::Queued {
                        r.state = reported;
                    }
                }
                E::Activity { label, tool, plan, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    r.activity = Some(Activity { label, tool, at: now });
                    if let Some(plan) = plan {
                        r.plan = plan;
                    }
                }
                E::Log { .. } => {}
                E::FileChanged { change, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    if let Some(slot) = r.changed_files.iter_mut().find(|f| f.path == change.path) {
                        *slot = change;
                    } else if r.changed_files.len() < MAX_CHANGED_FILES {
                        r.changed_files.push(change);
                    }
                }
                E::ApprovalRequested { approval, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    let fresh = !r.approvals.iter().any(|a| a.id == approval.id) && !r.decisions.contains_key(&approval.id);
                    if fresh && r.approvals.len() < MAX_APPROVALS {
                        let (user, project, title) = (r.username.clone(), r.project_name.clone(), approval.title.clone());
                        let (task_id, instruction) = (r.id.clone(), r.instruction.clone());
                        r.approvals.push(approval);
                        self.fx.push.push((user.clone(), "Chalk needs your OK".into(), format!("{project}: {title}")));
                        self.fx.thread.push(ThreadNote {
                            user,
                            task_id,
                            title: clip(&instruction, 80),
                            text: format!("{project} needs your OK: {title}"),
                            subtitle: "Waiting for your OK".into(),
                        });
                    }
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    if !matches!(r.state, TaskState::Paused | TaskState::Cancelling) {
                        r.state = TaskState::WaitingApproval;
                    }
                }
                E::ApprovalResolved { approval_id, decision, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    r.approvals.retain(|a| a.id != approval_id);
                    r.decisions.entry(approval_id).or_insert(decision);
                    if r.approvals.is_empty() && matches!(r.state, TaskState::WaitingApproval | TaskState::Paused) {
                        r.state = TaskState::Running;
                    }
                }
                E::Progress { commands_run, elapsed_secs, limit_secs, .. } => {
                    let r = self.rec_mut(id).ok_or("unknown task")?;
                    r.commands_run = r.commands_run.max(commands_run);
                    r.elapsed_secs = r.elapsed_secs.max(elapsed_secs);
                    if let Some(l) = limit_secs {
                        r.limit_secs = Some(r.limit_secs.unwrap_or(0).max(l));
                    }
                    self.account(deps, id, now, false);
                }
                E::Finished { outcome, .. } => {
                    let outcome = self.finish_from_agent(deps, id, *outcome, patch, now);
                    logged = E::Finished { task_id: id.to_string(), outcome: Box::new(outcome) };
                    self.log_agent(id, seq, at, &logged, true);
                    return Ok(());
                }
                // Device-level events never reach here (they have no task id).
                _ => {}
            }
            Ok(())
        })();
        if let Some(r) = self.rec_mut(id) {
            r.last_seq = seq;
        }
        result?;
        if !matches!(logged, E::Finished { .. }) && !matches!(&logged, E::TaskState { state: s, .. } if s.is_final()) {
            self.log_agent(id, seq, at, &logged, important);
        }
        Ok(())
    }

    fn log_agent(&mut self, id: &str, seq: u64, at: i64, event: &AgentEvent, important: bool) {
        let line = serde_json::to_string(&EventEnvelope { seq, at, event: event.clone() }).unwrap_or_default();
        self.push_line(id, line, important);
        self.mark_task(id);
    }

    /// Applies an agent's `Finished`: the verdict guard, derived fields, the diff sidecar, and the
    /// end of the task. Returns the outcome as stored (what the stream shows).
    fn finish_from_agent(&mut self, deps: &Deps, id: &str, mut outcome: Outcome, patch: Option<String>, now: i64) -> Outcome {
        let kind = self.rec(id).map(|r| r.kind).unwrap_or(TaskKind::Edit);
        let was_interrupted = self.rec(id).is_some_and(|r| r.state == TaskState::Interrupted);
        verdict(kind, &mut outcome);
        let has_patch = patch.is_some();
        if let Some(p) = patch {
            self.store_patch(id, p);
        }
        if let Some(r) = self.rec_mut(id) {
            if !outcome.changed_files.is_empty() {
                r.changed_files = outcome.changed_files.clone();
            }
            if outcome.branch.is_some() {
                r.branch = outcome.branch.clone();
            }
            if r.head_before.is_none() {
                r.head_before = outcome.head_before.clone();
            }
            r.head_after = outcome.head_after.clone();
            r.commands_run = r.commands_run.max(outcome.commands_run);
            r.elapsed_secs = r.elapsed_secs.max(outcome.duration_secs);
            r.has_patch = has_patch;
            r.outcome = Some(outcome.clone());
            if was_interrupted && matches!(r.reason, Some(Reason::Offline | Reason::AgentRestarted)) {
                r.reason = None;
            }
            if was_interrupted {
                r.reason_detail = None;
            }
        }
        // `Finished` carries the end; an interruption it replaces is simply overwritten.
        self.finalize(deps, id, outcome.state, now);
        outcome
    }

    fn apply_device_event(&mut self, deps: &Deps, device_id: &str, event: AgentEvent, now: i64) {
        use AgentEvent as E;
        match event {
            E::ProjectUpdated { project } => {
                let project = *project;
                let m = self.mirrors.entry(device_id.to_string()).or_default();
                match m.projects.iter().position(|p| p.id == project.id) {
                    Some(i) => m.projects[i] = project,
                    None if m.projects.len() < 200 => m.projects.push(project),
                    None => {}
                }
                m.projects_at = now;
                self.mark_mirror(device_id);
            }
            E::ProjectRemoved { project_id } => {
                if let Some(m) = self.mirrors.get_mut(device_id) {
                    m.projects.retain(|p| p.id != project_id);
                    m.projects_at = now;
                    self.mark_mirror(device_id);
                }
            }
            E::DiscoveryResult { candidates } => {
                let m = self.mirrors.entry(device_id.to_string()).or_default();
                m.candidates = candidates;
                m.candidates_at = Some(now);
                self.mark_mirror(device_id);
            }
            E::CommandRejected { command_id, reason } => self.command_rejected(deps, device_id, &command_id, &reason, now),
            E::Notice { text } => self.add_notice(device_id, &text, now),
            _ => {}
        }
    }

    /// The agent could not carry out a command. Attribute it to what it was about.
    fn command_rejected(&mut self, deps: &Deps, device_id: &str, command_id: &str, reason: &str, now: i64) {
        let recent = self
            .devices
            .get(device_id)
            .and_then(|d| d.recent.iter().find(|r| r.id == command_id).cloned());
        let Some(recent) = recent else {
            self.add_notice(device_id, &format!("The computer could not carry out a request: {reason}"), now);
            return;
        };
        let reason = clip(reason, 500);
        match (recent.kind.as_str(), recent.task_id) {
            ("start_task", Some(tid)) => {
                let live = self.rec(&tid).is_some_and(|r| r.state == TaskState::Queued || r.state == TaskState::Preflight);
                if live {
                    if let Some(r) = self.rec_mut(&tid) {
                        r.reason_detail = Some(reason.clone());
                    }
                    self.log_state(&tid, TaskState::Rejected, &reason, now);
                    self.finalize(deps, &tid, TaskState::Rejected, now);
                }
            }
            ("continue_task", Some(tid)) => {
                let live = self.rec(&tid).is_some_and(|r| r.state == TaskState::Queued || r.state == TaskState::Preflight);
                if live {
                    if let Some(r) = self.rec_mut(&tid) {
                        r.reason = Some(Reason::AgentError);
                        r.reason_detail = Some(reason.clone());
                    }
                    self.log_notice(&tid, &format!("Your message could not be continued on the computer: {reason}"), now);
                    self.log_state(&tid, TaskState::Failed, &reason, now);
                    self.finalize(deps, &tid, TaskState::Failed, now);
                }
            }
            ("resolve_approval", Some(tid)) => {
                if let Some(aid) = recent.approval_id {
                    if let Some(r) = self.rec_mut(&tid) {
                        // The answer did not take: let the person answer again.
                        r.decisions.remove(&aid);
                    }
                    self.log_notice(&tid, &format!("That answer could not be applied: {reason}"), now);
                }
            }
            ("steer_task", Some(tid)) => {
                self.log_notice(&tid, &format!("That message could not be delivered to the assistant: {reason}"), now);
            }
            (_, Some(tid)) => self.log_notice(&tid, &format!("The computer could not carry out a request: {reason}"), now),
            (_, None) => self.add_notice(device_id, &format!("The computer could not carry out a request: {reason}"), now),
        }
    }

    // ---- approvals ----

    /// Relays a decision to the agent. Idempotent: the same answer twice is one command.
    pub fn answer_approval(
        &mut self,
        user: &str,
        task_id: &str,
        approval_id: &str,
        decision: Decision,
        answer: Option<serde_json::Value>,
        now: i64,
    ) -> Result<(), ApprovalError> {
        let rec = self.task_of(user, task_id).ok_or(ApprovalError::NoTask)?;
        if !rec.is_live() {
            return Err(ApprovalError::TaskFinished);
        }
        if let Some(prev) = rec.decisions.get(approval_id) {
            return if *prev == decision { Ok(()) } else { Err(ApprovalError::AlreadyAnswered) };
        }
        let approval = rec.approvals.iter().find(|a| a.id == approval_id).ok_or(ApprovalError::NoApproval)?.clone();
        if decision == Decision::ApproveAlways && !can_always_allow(approval.kind) {
            return Err(ApprovalError::CannotAlways);
        }
        if approval.kind == ApprovalKind::Question && decision != Decision::Deny {
            match &answer {
                Some(serde_json::Value::Object(_)) => {}
                _ => return Err(ApprovalError::MissingAnswer),
            }
        }
        let device_id = rec.device_id.clone();
        self.queue_command(
            &device_id,
            Command::ResolveApproval {
                task_id: task_id.to_string(),
                approval_id: approval_id.to_string(),
                decision,
                answer: if approval.kind == ApprovalKind::Question { answer } else { None },
            },
            now,
            CONTROL_TTL_SECS,
            Some(task_id),
        )
        .map_err(|_| ApprovalError::Unavailable)?;
        if let Some(r) = self.rec_mut(task_id) {
            r.decisions.insert(approval_id.to_string(), decision);
        }
        // Everyone watching sees it answered at once; the agent's own confirmation follows.
        self.log_server(
            task_id,
            AgentEvent::ApprovalResolved { task_id: task_id.to_string(), approval_id: approval_id.to_string(), decision },
            now,
        );
        Ok(())
    }

    // ---- hello ----

    /// The agent says who it is and what it has. Replaces the project mirror, stores what the
    /// computer can do, and reconciles tasks: any live task the agent no longer runs is closed as
    /// interrupted, and one that was closed only because the computer went quiet is revived.
    pub fn hello(&mut self, deps: &Deps, device_id: &str, h: Hello, now: i64) -> HelloResponse {
        self.contact(device_id, now);
        let running: HashSet<String> = h.running_tasks.into_iter().take(1_000).collect();
        if let Some(d) = self.devices.get_mut(device_id) {
            d.agent_version = clip(&h.agent_version, 40);
            d.capabilities = clean_capabilities(h.capabilities);
            d.authorized_roots = h.authorized_roots.iter().map(|r| clip(r, 300)).filter(|r| !r.is_empty()).take(50).collect();
            if d.platform.is_empty() {
                d.platform = clip(&format!("{}-{}", d.capabilities.os, d.capabilities.arch), 40);
            }
        }
        let mut seen = HashSet::new();
        let projects: Vec<ProjectReport> = h
            .projects
            .into_iter()
            .take(200)
            .filter_map(sanitize::clean_project)
            .filter(|p| seen.insert(p.id.clone()))
            .collect();
        let m = self.mirrors.entry(device_id.to_string()).or_default();
        m.projects = projects;
        m.projects_at = now;
        self.mark_mirror(device_id);
        self.mark_hub();

        let ids: Vec<String> = self.tasks.values().filter(|t| t.rec.device_id == device_id).map(|t| t.rec.id.clone()).collect();
        for id in ids {
            let Some(rec) = self.rec(&id) else { continue };
            let reported = running.contains(&id);
            if rec.is_live() {
                if reported {
                    continue;
                }
                match rec.state {
                    // Not started yet, or taken a moment ago: the agent has not begun it.
                    TaskState::Queued if rec.delivered_at.is_none_or(|d| now - d <= 60) => {}
                    TaskState::Cancelling if rec.reason == Some(Reason::User) => {
                        self.log_state(&id, TaskState::Cancelled, "Stopped at your request.", now);
                        self.finalize(deps, &id, TaskState::Cancelled, now);
                    }
                    _ => self.interrupt(deps, &id, now, Reason::AgentRestarted, reason_message(Reason::AgentRestarted)),
                }
            } else if reported {
                match (rec.state, rec.reason) {
                    (TaskState::Interrupted, Some(Reason::Offline)) => self.revive(&id, now),
                    (
                        TaskState::Interrupted | TaskState::Cancelled,
                        Some(Reason::ProCutoff | Reason::UsageLimit | Reason::MaxDuration | Reason::CommandLimit | Reason::AgentRestarted),
                    ) => {
                        // It is still running something the server closed: tell it to stop.
                        let already = self.devices.get(device_id).is_some_and(|d| {
                            d.queue.iter().any(|q| q.task_id.as_deref() == Some(id.as_str()) && matches!(q.env.command, Command::CancelTask { .. }))
                        });
                        if !already {
                            let _ = self.queue_command(device_id, Command::CancelTask { task_id: id.clone() }, now, CONTROL_TTL_SECS, Some(&id));
                        }
                    }
                    _ => {}
                }
            }
        }
        HelloResponse {
            device_id: device_id.to_string(),
            poll_secs: chalk_protocol::DEFAULT_POLL_SECS,
            server_time: now,
            latest_command_seq: self.devices.get(device_id).map_or(0, |d| d.last_seq),
        }
    }

    /// Records contact from a computer and clears "lost contact" notices its tasks were showing.
    pub fn contact(&mut self, device_id: &str, now: i64) {
        self.touch(device_id, now);
        let lost: Vec<(String, String)> = self
            .tasks
            .values()
            .filter(|t| t.rec.device_id == device_id && t.rec.lost_contact && t.rec.is_live())
            .map(|t| (t.rec.id.clone(), t.rec.device_name.clone()))
            .collect();
        for (id, name) in lost {
            if let Some(r) = self.rec_mut(&id) {
                r.lost_contact = false;
                r.last_account_at = now;
            }
            self.log_notice(&id, &format!("Contact with {name} is back."), now);
        }
    }

    // ---- the watchdog ----

    /// One pass over everything that changes with time. Called every few seconds.
    pub fn tick(&mut self, deps: &Deps, now: i64) {
        let before = self.codes.len();
        self.codes.retain(|c| c.expires_at > now);
        if self.codes.len() != before {
            self.mark_hub();
        }
        let with_queue: Vec<String> = self
            .devices
            .iter()
            .filter(|(_, d)| d.revoked_at.is_none() && !d.queue.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        for id in with_queue {
            self.sweep_queue(deps, &id, now);
        }
        let live: Vec<String> = self.tasks.values().filter(|t| t.rec.is_live()).map(|t| t.rec.id.clone()).collect();
        for id in live {
            self.tick_task(deps, &id, now);
        }
        self.housekeeping(now);
        if now - self.hub_saved_at >= 60 {
            self.hub_saved_at = now;
            self.mark_hub();
        }
    }

    fn tick_task(&mut self, deps: &Deps, id: &str, now: i64) {
        let Some(rec) = self.rec(id) else { return };
        if rec.state.is_final() {
            return;
        }
        let (user, device_id, state) = (rec.username.clone(), rec.device_id.clone(), rec.state);
        // 1. never started
        if state == TaskState::Queued && rec.start_expires_at <= now {
            self.reject_unstarted(deps, id, now);
            return;
        }
        // 2. its computer was disconnected
        let Some(dev) = self.devices.get(&device_id).filter(|d| d.revoked_at.is_none()) else {
            self.interrupt(deps, id, now, Reason::DeviceRevoked, reason_message(Reason::DeviceRevoked));
            return;
        };
        let silent = now - dev.last_seen_at;
        let device_name = dev.name.clone();
        // 3. a stop that was asked for did not complete in time
        if rec.cancel_deadline.is_some_and(|d| d <= now) {
            let reason = rec.reason;
            match reason {
                Some(Reason::User) | None => {
                    if let Some(r) = self.rec_mut(id) {
                        r.reason = Some(Reason::User);
                        r.reason_detail = Some("Stopped at your request.".into());
                    }
                    self.log_state(id, TaskState::Cancelled, "Stopped at your request. Your computer did not confirm yet; it will stop when it reconnects.", now);
                    self.finalize(deps, id, TaskState::Cancelled, now);
                }
                Some(r) => self.interrupt(deps, id, now, r, reason_message(r)),
            }
            return;
        }
        if state == TaskState::Queued {
            // A task the agent already took (it holds it until another task there finishes) still
            // needs its computer: one that went silent will not start it.
            let taken = self.rec(id).is_some_and(|r| r.delivered_at.is_some());
            if taken && silent >= INTERRUPT_AFTER_SECS {
                self.interrupt(deps, id, now, Reason::Offline, reason_message(Reason::Offline));
            }
            return;
        }
        self.account(deps, id, now, false);
        // 4. the owner lost Chalk Pro
        if !deps.pro_active(&user) {
            self.stop_task(deps, id, now, Reason::ProCutoff, reason_message(Reason::ProCutoff));
            return;
        }
        let Some(rec) = self.rec(id) else { return };
        if rec.state == TaskState::Cancelling {
            // already stopping: only the deadline above can end it
            if silent >= INTERRUPT_AFTER_SECS {
                let reason = rec.reason.unwrap_or(Reason::Offline);
                self.interrupt(deps, id, now, reason, reason_message(reason));
            }
            return;
        }
        // 5. limits. The time limit is about working time: the agent reports it (without waiting
        // for the person, the project's own checks after the work, or sleep). For an older agent
        // the server's own active time stands in (it already leaves out approvals and pauses).
        // The clock is only a backstop.
        let started = rec.started_at.unwrap_or(rec.created_at);
        let limit = i64::from(rec.max_minutes) * 60;
        let worked = rec.limit_secs.unwrap_or(rec.active_secs) as i64;
        if worked >= limit + LIMIT_GRACE_SECS || now - started >= wall_limit_secs(rec.max_minutes) {
            self.stop_task(deps, id, now, Reason::MaxDuration, reason_message(Reason::MaxDuration));
            return;
        }
        if rec.commands_run >= rec.max_commands {
            self.stop_task(deps, id, now, Reason::CommandLimit, reason_message(Reason::CommandLimit));
            return;
        }
        for m in [Metric::BuildProMinutes, Metric::BuildProCommands, Metric::BuildProModelTokens] {
            if let Err(hit) = deps.usage.check(&user, m, 1) {
                let why = if hit.not_in_plan { reason_message(Reason::ProCutoff).to_string() } else { format!("{} What it already changed is still on your computer.", hit.message()) };
                let reason = if hit.not_in_plan { Reason::ProCutoff } else { Reason::UsageLimit };
                self.stop_task(deps, id, now, reason, &why);
                return;
            }
        }
        // 6. silence
        if silent >= INTERRUPT_AFTER_SECS {
            self.interrupt(deps, id, now, Reason::Offline, reason_message(Reason::Offline));
        } else if silent >= LOST_CONTACT_SECS && !self.rec(id).is_some_and(|r| r.lost_contact) {
            if let Some(r) = self.rec_mut(id) {
                r.lost_contact = true;
            }
            self.log_notice(
                id,
                &format!("Lost contact with {device_name}. The task may still be running there. Chalk will keep waiting for a few minutes."),
                now,
            );
        }
    }

    fn housekeeping(&mut self, now: i64) {
        let evictable = self.root().is_some();
        for slot in self.tasks.values_mut() {
            if evictable
                && slot.rec.state.is_final()
                && slot.lines.is_some()
                && slot.rec.finished_at.is_some_and(|f| now - f > EVICT_AFTER_SECS)
                && slot.tx.receiver_count() == 0
            {
                slot.lines = None;
                slot.line_bytes = 0;
            }
        }
        let old: Vec<String> = self
            .tasks
            .values()
            .filter(|t| t.rec.state.is_final() && t.rec.finished_at.is_some_and(|f| now - f > KEEP_FINISHED_SECS) && t.tx.receiver_count() == 0)
            .map(|t| t.rec.id.clone())
            .take(MAX_PRUNE_PER_TICK)
            .collect();
        for id in old {
            self.forget_task(&id);
        }
    }

    // ---- the proxy's view ----

    /// The live task a task token belongs to, with its owner. `None` for a wrong, expired or
    /// finished one; the reasons are not told apart.
    pub fn task_for_token(&self, token: &str, now: i64) -> Option<&TaskRec> {
        let (id, hash) = super::store::split_token("ctt", token)?;
        let rec = self.rec(&id)?;
        let live = rec.is_live() && rec.token_expires_at > now;
        (live && super::store::same_hash(&rec.token_hash, &hash)).then_some(rec)
    }
}

// ---- results ---------------------------------------------------------------------------------------

#[derive(Default, Debug)]
pub struct EventStats {
    pub accepted: usize,
    pub duplicates: usize,
    pub rejected: usize,
    pub errors: Vec<String>,
}

impl EventStats {
    fn reject(&mut self, why: String) {
        self.rejected += 1;
        if self.errors.len() < 20 {
            self.errors.push(why);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApprovalError {
    NoTask,
    TaskFinished,
    NoApproval,
    AlreadyAnswered,
    /// `approve_always` for a destructive, push or deploy approval.
    CannotAlways,
    /// A question approval was approved without an answer object.
    MissingAnswer,
    Unavailable,
}

fn clean_capabilities(mut c: Capabilities) -> Capabilities {
    c.engines.truncate(20);
    for e in &mut c.engines {
        e.id = clip(&e.id, 40);
        e.name = clip(&e.name, 60);
        e.version = e.version.take().map(|v| clip(&v, 40)).filter(|v| !v.is_empty());
        e.note = e.note.take().map(|v| clip(&v, 300)).filter(|v| !v.is_empty());
    }
    c.features = c.features.iter().map(|f| clip(f, 40)).filter(|f| !f.is_empty()).take(50).collect();
    c.os = clip(&c.os, 40);
    c.arch = clip(&c.arch, 40);
    c.max_concurrent_tasks = c.max_concurrent_tasks.clamp(1, 16);
    c
}

/// What the server will stand behind. The agent's claim is kept when the evidence supports it and
/// downgraded when it does not; the reason is recorded in the outcome.
pub fn verdict(kind: TaskKind, o: &mut Outcome) {
    let claimed = o.state;
    let change: Option<(TaskState, &str)> = if !claimed.is_final() {
        Some((TaskState::Failed, "The agent reported a result that was not final."))
    } else {
        let v = o.verification.as_ref();
        let failed = v.is_some_and(|v| v.build.status == CheckStatus::Failed || v.tests.status == CheckStatus::Failed);
        let passed = v.is_some_and(|v| v.build.status == CheckStatus::Passed || v.tests.status == CheckStatus::Passed);
        match (kind, claimed) {
            (TaskKind::Inspect, TaskState::Succeeded | TaskState::CompletedUnverified) => match v {
                None if claimed == TaskState::Succeeded => {
                    Some((TaskState::CompletedUnverified, "Nothing confirmed that the project was left untouched."))
                }
                Some(v) if v.repo_changed => Some((
                    TaskState::Failed,
                    "This was a look-only task, but files in the project changed, so it is not counted as done.",
                )),
                Some(v) if !v.engine_exit_ok && claimed == TaskState::Succeeded => {
                    Some((TaskState::Failed, "The coding engine did not finish cleanly."))
                }
                _ => None,
            },
            // The changes of an editing task are in the project either way, so a failed check makes the
            // result unconfirmed; it doesn't make the work undone.
            (TaskKind::Edit, TaskState::Succeeded) => match v {
                None => Some((TaskState::CompletedUnverified, "Nothing could confirm the result: no checks were reported.")),
                Some(v) if !v.engine_exit_ok => Some((TaskState::Failed, "The coding engine did not finish cleanly.")),
                Some(_) if failed => Some((TaskState::CompletedUnverified, "A check failed.")),
                Some(_) if !passed => {
                    Some((TaskState::CompletedUnverified, "No build or test could confirm the result."))
                }
                _ => None,
            },
            _ => None,
        }
    };
    if let Some((state, why)) = change {
        o.state = state;
        let note = format!("Chalk changed the result from \"{}\" because: {why}", state_word(claimed));
        if state == TaskState::Failed && o.error.is_none() {
            o.error = Some(why.to_string());
        }
        if let Some(v) = &mut o.verification {
            if v.notes.len() < 20 {
                v.notes.push(note);
            }
        }
    }
}

fn state_word(s: TaskState) -> &'static str {
    match s {
        TaskState::Succeeded => "done and verified",
        TaskState::CompletedUnverified => "done but not verified",
        _ => "finished",
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use chalk_protocol::{CheckResult, Verification};

    fn check(status: CheckStatus) -> CheckResult {
        CheckResult { command: None, status, output_tail: None }
    }

    fn outcome(state: TaskState, repo_changed: bool, build: CheckStatus, tests: CheckStatus) -> Outcome {
        Outcome {
            state,
            summary: "x".into(),
            error: None,
            verification: Some(Verification {
                engine_exit_ok: true,
                repo_changed,
                build: check(build),
                tests: check(tests),
                undeclared_changes: vec![],
                external_changes: vec![],
                notes: vec![],
            }),
            changed_files: vec![],
            diff: None,
            commands_run: 0,
            duration_secs: 0,
            branch: None,
            head_before: None,
            head_after: None,
        }
    }

    #[test]
    fn the_verdict_never_repeats_an_unsupported_claim() {
        use CheckStatus::*;
        // Inspect: succeeded only if nothing changed.
        let mut o = outcome(TaskState::Succeeded, false, NotAvailable, NotAvailable);
        verdict(TaskKind::Inspect, &mut o);
        assert_eq!(o.state, TaskState::Succeeded);
        let mut o = outcome(TaskState::Succeeded, true, NotAvailable, NotAvailable);
        verdict(TaskKind::Inspect, &mut o);
        assert_eq!(o.state, TaskState::Failed);
        assert!(o.error.is_some());
        // Edit: needs a passing check and no failing one.
        let mut o = outcome(TaskState::Succeeded, true, Passed, NotAvailable);
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::Succeeded);
        let mut o = outcome(TaskState::Succeeded, true, NotAvailable, NotRun);
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::CompletedUnverified);
        let mut o = outcome(TaskState::Succeeded, true, Passed, Failed);
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::CompletedUnverified);
        let mut o = outcome(TaskState::CompletedUnverified, true, Failed, NotRun);
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::CompletedUnverified);
        assert!(o.error.is_none());
        let mut o = outcome(TaskState::Succeeded, true, Passed, Passed);
        o.verification = None;
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::CompletedUnverified);
        // Agent-stated failures and cancellations stand.
        let mut o = outcome(TaskState::Cancelled, true, Passed, Passed);
        verdict(TaskKind::Edit, &mut o);
        assert_eq!(o.state, TaskState::Cancelled);
    }

    #[test]
    fn destructive_pushes_and_deploys_cannot_be_always_allowed() {
        assert!(!can_always_allow(ApprovalKind::Destructive));
        assert!(!can_always_allow(ApprovalKind::Push));
        assert!(!can_always_allow(ApprovalKind::Deploy));
        assert!(can_always_allow(ApprovalKind::Install));
        assert!(can_always_allow(ApprovalKind::Network));
    }
}
