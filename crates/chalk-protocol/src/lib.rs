//! The wire protocol between **Chalk Cloud** (the Chalk server) and the **Chalk Desktop Agent**.
//!
//! One crate, two users: the server depends on it to parse what agents send and to build what it
//! sends back, and the desktop agent depends on it for the mirror image. Nothing else is shared, so
//! each side can change internally without breaking the other as long as this crate stays
//! compatible (bump [`PROTOCOL_VERSION`] when it does not).
//!
//! # Transport
//!
//! The agent only ever makes **outbound HTTPS requests** to the server; it opens no listening port.
//!
//! | Request | Auth | Purpose |
//! |---|---|---|
//! | `POST /api/agent/claim` | one-time pairing code | exchange the code for a device token |
//! | `POST /api/agent/hello` | device token | report capabilities and projects |
//! | `GET  /api/agent/commands?after=N&wait=25` | device token | long-poll for [`CommandEnvelope`]s; also the heartbeat |
//! | `POST /api/agent/events` | device token | deliver a batch of [`EventEnvelope`]s |
//! | `POST /api/agent/llm/v1/chat/completions` | task token | OpenAI-compatible model proxy (metered, tier-routed) |
//!
//! Commands are delivered **at least once** and are acknowledged by the next `after` value.
//! Task events carry a per-task sequence number and are **de-duplicated by the server**, so an
//! agent that lost its connection simply keeps its outbox and resends it.
//!
//! All JSON is camelCase; enums are internally tagged with `"type"` in snake_case, matching the
//! rest of Chalk's API.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Bumped when a change is not backwards compatible. The server refuses agents that speak a
/// protocol it cannot serve and says why, so the person knows to update the agent.
///
/// New commands/events here are additive: agents only emit the original event set, and new
/// commands are only sent when a client uses the new endpoints, so version 1 agents and servers
/// keep working across a staggered deploy.
pub const PROTOCOL_VERSION: u32 = 1;
/// Seconds a long-poll is held open when nothing is queued.
pub const DEFAULT_POLL_SECS: u64 = 25;
/// A device counts as online if it was seen within this many seconds.
pub const ONLINE_GRACE_SECS: u64 = 60;
/// Most events an agent sends in one request.
pub const MAX_EVENT_BATCH: usize = 200;
/// Longest text of a single log or activity event; the agent truncates, the server enforces.
pub const MAX_LOG_CHARS: usize = 8_000;
/// Largest patch the agent attaches to a finished task; larger diffs are summarised by file.
pub const MAX_DIFF_BYTES: usize = 400_000;

pub mod routes {
    pub const CLAIM: &str = "/api/agent/claim";
    pub const HELLO: &str = "/api/agent/hello";
    pub const COMMANDS: &str = "/api/agent/commands";
    pub const EVENTS: &str = "/api/agent/events";
    pub const LLM_BASE: &str = "/api/agent/llm/v1";
}

// ───────────────────────────── pairing and identity ─────────────────────────────

/// `POST /api/agent/claim` — the only unauthenticated agent endpoint. The code is single-use,
/// short-lived and created by a signed-in person in Chalk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest {
    pub code: String,
    pub device_name: String,
    pub platform: String,
    pub agent_version: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimResponse {
    pub device_id: String,
    /// Long-lived bearer token for every other `/api/agent/*` call. Shown once; the server keeps
    /// only a hash and can revoke it at any time.
    pub token: String,
    pub username: String,
    pub poll_secs: u64,
    pub server_time: i64,
}

/// What an engine installed on the machine can do.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub available: bool,
    /// Why it is unavailable (not installed, wrong version, ...), in plain words.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub engines: Vec<EngineInfo>,
    /// `git`, `watch`, ... Free-form feature ids the UI may key off.
    pub features: Vec<String>,
    pub os: String,
    pub arch: String,
    pub max_concurrent_tasks: u32,
}

/// `POST /api/agent/hello`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub agent_version: String,
    pub protocol: u32,
    pub device_name: String,
    pub capabilities: Capabilities,
    pub projects: Vec<ProjectReport>,
    /// Task ids the agent believes it is still running (empty after a restart). The server marks
    /// any other running task of this device **interrupted** instead of leaving it spinning.
    pub running_tasks: Vec<String>,
    /// Home-relative display paths of the locations the person authorised for discovery.
    pub authorized_roots: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HelloResponse {
    pub device_id: String,
    pub poll_secs: u64,
    pub server_time: i64,
    /// Highest command sequence the server has already queued for this device.
    pub latest_command_seq: u64,
}

// ───────────────────────────── permissions ─────────────────────────────

/// What the agent may do on the machine. Each project has its own [`GrantMode`] per capability;
/// `DiscoverProjects` is global because it concerns locations, not one project.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    DiscoverProjects,
    ReadFiles,
    EditFiles,
    ExecuteCommands,
    Network,
    InstallDependencies,
    GitOperations,
    /// Pushing commits or tags to a remote.
    GitPublish,
    /// Deploying, publishing packages, or anything else that changes something outside the machine.
    Deploy,
}

impl Capability {
    pub const ALL: [Capability; 9] = [
        Capability::DiscoverProjects,
        Capability::ReadFiles,
        Capability::EditFiles,
        Capability::ExecuteCommands,
        Capability::Network,
        Capability::InstallDependencies,
        Capability::GitOperations,
        Capability::GitPublish,
        Capability::Deploy,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Capability::DiscoverProjects => "discover_projects",
            Capability::ReadFiles => "read_files",
            Capability::EditFiles => "edit_files",
            Capability::ExecuteCommands => "execute_commands",
            Capability::Network => "network",
            Capability::InstallDependencies => "install_dependencies",
            Capability::GitOperations => "git_operations",
            Capability::GitPublish => "git_publish",
            Capability::Deploy => "deploy",
        }
    }

    /// Plain-language label and explanation for the permission screens. Written for people who
    /// are not developers.
    pub fn describe(self) -> (&'static str, &'static str) {
        match self {
            Capability::DiscoverProjects => (
                "Find projects",
                "Look for code projects inside folders you chose. Nothing outside them is scanned.",
            ),
            Capability::ReadFiles => (
                "Read files",
                "Read the files of a connected project. Passwords, keys and .env files always ask first.",
            ),
            Capability::EditFiles => (
                "Edit files",
                "Create and change files in a connected project. Your own unsaved changes are never overwritten.",
            ),
            Capability::ExecuteCommands => (
                "Run commands",
                "Run build, test and other everyday commands inside the project. Anything destructive asks first.",
            ),
            Capability::Network => (
                "Use the internet",
                "Let commands in the project reach the internet, for example to download documentation.",
            ),
            Capability::InstallDependencies => (
                "Install packages",
                "Install the libraries a project needs with npm, pip, cargo and similar tools.",
            ),
            Capability::GitOperations => (
                "Use git",
                "Look at changes and make local commits. It never switches branches or rewrites history without asking.",
            ),
            Capability::GitPublish => (
                "Push code",
                "Send commits to a remote such as GitHub. Always asks first.",
            ),
            Capability::Deploy => (
                "Deploy or publish",
                "Publish a site, an app or a package. Always asks first.",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum GrantMode {
    Allow,
    Ask,
    Deny,
}

/// Per-project permission table. The agent is the authority; the server mirrors it for display.
pub type Grants = BTreeMap<Capability, GrantMode>;

/// The grants a newly connected project starts with: working inside the project is allowed,
/// anything that reaches outside it asks.
pub fn default_grants() -> Grants {
    use Capability::*;
    use GrantMode::*;
    BTreeMap::from([
        (DiscoverProjects, Ask),
        (ReadFiles, Allow),
        (EditFiles, Allow),
        (ExecuteCommands, Allow),
        (Network, Ask),
        (InstallDependencies, Ask),
        (GitOperations, Allow),
        (GitPublish, Ask),
        (Deploy, Ask),
    ])
}

// ───────────────────────────── projects ─────────────────────────────

/// How far the cached knowledge about a project can be trusted. The filesystem and Git remain the
/// source of truth; this only says how much the cache has been checked against them.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    /// Checked recently and nothing changed since.
    Current,
    /// A watcher or a status check saw changes the cached summary has not absorbed yet.
    ChangesDetected,
    /// A refresh is running.
    Refreshing,
    /// Not checked for a while, or the branch changed; refresh before relying on it.
    Stale,
    /// The folder is gone or is a different repository. The person must reconnect it.
    Unavailable,
    /// Something needs a human: a conflict, an unreadable repository, a failed refresh.
    NeedsAttention,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitInfo {
    /// Normalised remote URL (credentials stripped), if the repository has one.
    pub remote: Option<String>,
    /// First commit(s) of the history; the stable part of a repository's identity.
    pub root_commits: Vec<String>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    pub dirty: bool,
    pub changed_files: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedCommand {
    pub label: String,
    pub command: String,
    /// Unix seconds of the last time this command was actually run and passed.
    pub verified_at: Option<i64>,
    pub last_ok: Option<bool>,
}

/// What the agent tells the cloud about one project. Never contains file contents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReport {
    /// Stable id the agent minted when the project was connected (`prj_…`).
    pub id: String,
    pub name: String,
    /// Home-relative (`~/dev/site`), for display only.
    pub display_path: String,
    pub description: String,
    pub language: Option<String>,
    pub framework: Option<String>,
    pub git: Option<GitInfo>,
    pub freshness: Freshness,
    /// One sentence on why the freshness is what it is.
    pub freshness_note: Option<String>,
    pub entry_points: Vec<String>,
    pub build_commands: Vec<VerifiedCommand>,
    pub test_commands: Vec<VerifiedCommand>,
    /// Cached architecture summary (prose written by the engine or the agent, never source code).
    pub summary: Option<String>,
    pub grants: Grants,
    pub last_activity_at: Option<i64>,
    pub updated_at: i64,
}

/// A repository found inside an authorised root but not connected yet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredProject {
    /// Opaque, stable for this scan; the only way a remote client can refer to a candidate.
    pub candidate_id: String,
    pub name: String,
    pub display_path: String,
    pub remote: Option<String>,
    pub language: Option<String>,
    /// Set when this candidate is the new home of an unavailable connected project.
    pub matches_project: Option<String>,
}

// ───────────────────────────── tasks ─────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// Read and explain; never writes. Several may run at once.
    Inspect,
    /// May change files. At most one per project unless the declared scopes do not overlap.
    Edit,
}

/// Where a task stands. The first group is live; the second is final.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting on the server or the agent (device offline, project locked).
    Queued,
    /// Checking the real repository state before touching anything.
    Preflight,
    Running,
    /// A person must decide something (an approval).
    WaitingApproval,
    /// Stopped because the repository changed underneath the task; waiting for a person.
    Paused,
    Cancelling,
    // final
    /// The engine finished and every check that could be run passed.
    Succeeded,
    /// The engine finished but nothing could confirm the result (no tests, no build).
    CompletedUnverified,
    Failed,
    Cancelled,
    /// The agent or the connection went away mid-task. Changes made so far are preserved.
    Interrupted,
    /// Refused before starting (project missing, locked, permission denied).
    Rejected,
}

impl TaskState {
    pub fn is_final(self) -> bool {
        matches!(
            self,
            TaskState::Succeeded
                | TaskState::CompletedUnverified
                | TaskState::Failed
                | TaskState::Cancelled
                | TaskState::Interrupted
                | TaskState::Rejected
        )
    }
}

/// How the agent reaches a model. The server issues a short-lived, task-scoped token; the provider
/// key never leaves the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LlmEndpoint {
    /// OpenAI-compatible base URL, ending in `/v1`.
    pub base_url: String,
    pub api_key: String,
    /// The alias the server routes (e.g. `chalk-build-pro`); the real model is the server's choice.
    pub model: String,
    pub context_window: Option<u32>,
    pub supports_images: bool,
    /// Unix seconds after which the token stops working.
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskLimits {
    pub max_minutes: u32,
    pub max_commands: u32,
}

impl Default for TaskLimits {
    fn default() -> Self {
        Self { max_minutes: 90, max_commands: 800 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StartTask {
    pub task_id: String,
    pub project_id: String,
    pub kind: TaskKind,
    /// What the person asked for, in their words.
    pub instruction: String,
    /// Background Chalk retrieved from its memory for this task (project decisions, preferences).
    /// Prose only; never source code.
    pub context: Option<String>,
    /// Paths (relative, `/`-separated; a trailing `/` means a directory prefix) the task expects to
    /// change. Empty means "unknown": the whole project is locked for the duration.
    pub intent_paths: Vec<String>,
    /// Refuse to start unless the repository is on this branch (the person's current branch).
    pub expected_branch: Option<String>,
    pub engine: Option<String>,
    pub llm: Option<LlmEndpoint>,
    pub limits: TaskLimits,
    /// The earlier task this one continues ("keep going", "finish it"). When that task's
    /// unfinished changes are still kept in its own worktree, the agent starts from them instead
    /// of from the project as it is. Absent for a fresh task (and from older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
}

/// Continue a finished task with another message from the person (the same session, worktree and
/// conversation). Sent when the person chats with a task after it succeeded, failed or stopped.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContinueTask {
    pub task_id: String,
    pub project_id: String,
    pub kind: TaskKind,
    /// The new message from the person.
    pub message: String,
    /// Background Chalk retrieved from its memory for this turn (prose only).
    pub context: Option<String>,
    /// Paths (relative, `/`-separated) this turn expects to change.
    pub intent_paths: Vec<String>,
    pub expected_branch: Option<String>,
    pub engine: Option<String>,
    pub llm: Option<LlmEndpoint>,
    pub limits: TaskLimits,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    /// Approve and remember for this project (only honoured for `Ask` capabilities, never for
    /// destructive operations).
    ApproveAlways,
    Deny,
}

/// What a command asks of the agent. Commands from the cloud can only *narrow* what the agent may
/// do; widening a permission or authorising a new location always happens on the computer itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Command {
    StartTask(StartTask),
    /// Send a message from the person to a live task so the coding assistant can steer while it
    /// works. The message is delivered before the next model call.
    SteerTask { task_id: String, message: String },
    /// Reopen an ended task with another message from the person. The agent continues the same
    /// session and worktree instead of starting over.
    ContinueTask(ContinueTask),
    CancelTask { task_id: String },
    /// Answer an [`AgentEvent::ApprovalRequested`], or resume/cancel a paused task.
    /// `answer` carries the person's answers for a question approval (an object keyed by field).
    ResolveApproval {
        task_id: String,
        approval_id: String,
        decision: Decision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<serde_json::Value>,
    },
    RefreshProject { project_id: String },
    /// Scan only the authorised roots for Git repositories.
    DiscoverProjects,
    /// Connect a candidate from the last discovery result (never an arbitrary path).
    ConnectDiscovered { candidate_id: String },
    /// Point an unavailable project at a candidate found in an authorised root.
    RelocateProject { project_id: String, candidate_id: String },
    DisconnectProject { project_id: String },
    /// Tighten only: `Allow` is ignored.
    SetGrant { project_id: String, capability: Capability, mode: GrantMode },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommandEnvelope {
    /// Monotonic per device; the agent echoes the highest one it handled as `after`.
    pub seq: u64,
    /// Unique; agents ignore ids they have already handled (at-least-once delivery).
    pub id: String,
    pub issued_at: i64,
    pub command: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommandBatch {
    pub commands: Vec<CommandEnvelope>,
    pub server_time: i64,
}

// ───────────────────────────── events ─────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    Stdout,
    Stderr,
    /// What the coding engine said.
    Engine,
    /// What the agent itself did or decided.
    System,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// How one step of the coding agent's own checklist stands.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Done,
    Skipped,
}

/// One plain-language step of the work a task is doing. The coding agent writes these at the
/// start and updates them as it goes, so a person can follow without reading logs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub title: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub kind: ChangeKind,
    pub additions: u32,
    pub deletions: u32,
    /// The file is sensitive (`.env`, keys, …): listed, but its content never leaves the machine.
    pub redacted: bool,
    /// The file already had uncommitted changes from the person (or another tool) when the task
    /// began; the task built on top of them instead of replacing them.
    pub had_prior_changes: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    /// `rm -rf`, `git reset --hard`, `git clean`, force pushes, dropping data, …
    Destructive,
    Push,
    Deploy,
    Network,
    Install,
    /// The task wants to read or change a sensitive file.
    SensitiveFile,
    /// The branch or relevant files changed outside the task.
    ExternalChange,
    /// The coding assistant asked the person a question; `Approval::form` carries the fields.
    Question,
    Other,
}

/// One field of a question the coding assistant asks the person.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalField {
    /// Key in the answer object (for example `q0`).
    pub key: String,
    /// Short heading shown above the field.
    pub label: String,
    pub description: Option<String>,
    /// `string`, `number`, `integer`, `boolean` or `multiselect`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Choices for a select or multiselect field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ApprovalOption>,
    /// A multiselect field accepts a list of choices.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiple: bool,
    /// A free-form answer is allowed in addition to the listed options.
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
}

/// One choice in a question field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

/// The fields of a question the assistant wants answered.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalForm {
    pub fields: Vec<ApprovalField>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub kind: ApprovalKind,
    pub capability: Option<Capability>,
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
    pub paths: Vec<String>,
    /// Present for a question approval: the fields the person should answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<ApprovalForm>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Passed,
    Failed,
    /// No command exists to check this.
    NotAvailable,
    NotRun,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    pub command: Option<String>,
    pub status: CheckStatus,
    /// Tail of the output, for the person to read when it failed.
    pub output_tail: Option<String>,
}

/// What the agent established *after* the engine stopped. The cloud never reports success from the
/// engine's say-so alone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Verification {
    pub engine_exit_ok: bool,
    pub repo_changed: bool,
    pub build: CheckResult,
    pub tests: CheckResult,
    /// Files the task changed that it had not declared in `intentPaths`.
    pub undeclared_changes: Vec<String>,
    /// Files that changed while the task ran but not because of it, as far as the agent can tell.
    pub external_changes: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiffPayload {
    /// Unified diff with sensitive files removed. May be truncated.
    pub patch: String,
    pub truncated: bool,
    pub omitted_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub state: TaskState,
    /// What was done, in the engine's words, shortened.
    pub summary: String,
    pub error: Option<String>,
    pub verification: Option<Verification>,
    pub changed_files: Vec<FileChange>,
    pub diff: Option<DiffPayload>,
    pub commands_run: u32,
    pub duration_secs: u64,
    pub branch: Option<String>,
    pub head_before: Option<String>,
    pub head_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AgentEvent {
    // ── task lifecycle ──
    /// Preflight passed; this is the repository state the task started from.
    TaskAccepted {
        task_id: String,
        branch: Option<String>,
        head: Option<String>,
        dirty_files: u32,
        engine: String,
    },
    TaskState { task_id: String, state: TaskState, message: Option<String> },
    /// What the agent is doing right now, in a few words ("Reading src/app.js", "Running tests").
    /// When `plan` is present it replaces the task's checklist (the coding agent's own todo list).
    /// The field is optional on the wire, so an older server simply records the activity line.
    Activity { task_id: String, label: String, tool: Option<String>, detail: Option<String>, #[serde(default)] plan: Option<Vec<PlanStep>> },
    Log { task_id: String, stream: LogStream, text: String },
    /// A file changed while the task ran.
    FileChanged { task_id: String, change: FileChange },
    ApprovalRequested { task_id: String, approval: Approval },
    ApprovalResolved { task_id: String, approval_id: String, decision: Decision },
    /// Tokens or commands consumed so far, for cheap server-side accounting between proxy calls.
    /// `limit_secs` is the time that counts against the task's time limit: the agent leaves out
    /// time spent waiting for the person (approvals, pauses), running the project's own checks
    /// after the engine finished, and time the computer was asleep. Older agents omit it.
    Progress {
        task_id: String,
        commands_run: u32,
        elapsed_secs: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_secs: Option<u64>,
    },
    Finished { task_id: String, outcome: Box<Outcome> },
    /// A message the person sent in the task's chat. Logged by the server when accepted.
    UserMessage { task_id: String, text: String },
    /// An automatic retry is about to happen (model call, engine start/turn or another transient
    /// failure). Shown to the person so resilient retrying is visible instead of silent.
    Retry {
        task_id: String,
        attempt: u32,
        max_attempts: Option<u32>,
        reason: String,
        delay_secs: Option<u64>,
    },
    // ── projects and device ──
    ProjectUpdated { project: Box<ProjectReport> },
    ProjectRemoved { project_id: String },
    DiscoveryResult { candidates: Vec<DiscoveredProject> },
    /// A command could not be carried out; `command_id` identifies which.
    CommandRejected { command_id: String, reason: String },
    Notice { text: String },
}

impl AgentEvent {
    /// The task an event belongs to, if it is a task event. Task events are sequenced and
    /// de-duplicated per task; the others are idempotent state reports.
    pub fn task_id(&self) -> Option<&str> {
        match self {
            AgentEvent::TaskAccepted { task_id, .. }
            | AgentEvent::TaskState { task_id, .. }
            | AgentEvent::Activity { task_id, .. }
            | AgentEvent::Log { task_id, .. }
            | AgentEvent::FileChanged { task_id, .. }
            | AgentEvent::ApprovalRequested { task_id, .. }
            | AgentEvent::ApprovalResolved { task_id, .. }
            | AgentEvent::Progress { task_id, .. }
            | AgentEvent::Finished { task_id, .. }
            | AgentEvent::UserMessage { task_id, .. }
            | AgentEvent::Retry { task_id, .. } => Some(task_id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventEnvelope {
    /// Per-task sequence for task events (starting at 1); `0` for non-task events.
    pub seq: u64,
    pub at: i64,
    pub event: AgentEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventBatch {
    pub events: Vec<EventEnvelope>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventAck {
    pub accepted: usize,
    pub duplicates: usize,
}

// ───────────────────────────── sensitive files ─────────────────────────────

/// Is this path one the agent must never read into a model prompt, send to the cloud, or include
/// in a diff? Matches on path components and file names, case-insensitively, so it works for
/// relative paths and absolute ones alike. Templates such as `.env.example` are not sensitive.
///
/// Both sides use this: the agent to enforce it, the server as a second line of defence.
pub fn is_sensitive_path(path: &str) -> bool {
    let norm = path.replace('\\', "/").to_ascii_lowercase();
    let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let Some(name) = parts.last().copied() else {
        return false;
    };
    const SECRET_DIRS: &[&str] = &[".ssh", ".gnupg", ".aws", ".azure", ".gcloud", ".kube", ".docker", ".password-store"];
    if parts[..parts.len().saturating_sub(1)].iter().any(|d| SECRET_DIRS.contains(d)) {
        return true;
    }
    if name == ".env" || name.starts_with(".env.") || name.ends_with(".env") {
        let template = [".example", ".sample", ".template", ".dist", ".defaults"];
        return !template.iter().any(|t| name.ends_with(t));
    }
    const EXACT: &[&str] = &[
        ".npmrc", ".pypirc", ".netrc", ".git-credentials", ".htpasswd", ".pgpass", ".my.cnf",
        "credentials", "credentials.json", "secrets.json", "secrets.yml", "secrets.yaml",
        "secret.json", "service-account.json", "serviceaccount.json", "terraform.tfvars",
        "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "kubeconfig", "wp-config.php",
        "master.key", "keystore.jks", "token.json", "auth.json",
    ];
    if EXACT.contains(&name) {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        ".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".kdbx", ".tfstate", ".tfstate.backup",
        ".ppk", ".gpg", ".asc",
    ];
    if SUFFIXES.iter().any(|s| name.ends_with(s)) {
        return true;
    }
    name.starts_with("id_rsa") || name.starts_with("id_ed25519") || name.starts_with("service-account")
}

/// Whether a project-relative path is acceptable on the wire: relative, `/`-separated, no `..`,
/// no absolute prefix, no NUL. The server validates every path the agent or a client sends.
pub fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 1024 || path.contains('\0') || path.contains('\\') {
        return false;
    }
    if path.starts_with('/') || path.starts_with('~') || path.as_bytes().get(1) == Some(&b':') {
        return false;
    }
    !path.split('/').any(|c| c == "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_paths_are_recognised() {
        for p in [
            ".env",
            "app/.env.local",
            "config/production.env",
            "/Users/me/.ssh/id_rsa",
            "keys/server.pem",
            "deploy/Terraform.tfstate",
            ".aws/credentials",
            "~/.config/x/.npmrc",
            "secrets/service-account-prod.json",
            "ID_ED25519",
        ] {
            assert!(is_sensitive_path(p), "{p} should be sensitive");
        }
        for p in [
            ".env.example",
            "src/environment.rs",
            "README.md",
            "src/keyboard.rs",
            "docs/key-concepts.md",
            "package.json",
            "",
        ] {
            assert!(!is_sensitive_path(p), "{p} should not be sensitive");
        }
    }

    #[test]
    fn relative_paths_are_validated() {
        assert!(is_safe_relative_path("src/main.rs"));
        assert!(is_safe_relative_path("docs/"));
        for bad in ["", "/etc/passwd", "../x", "a/../../b", "~/x", "C:/x", "a\\b", "a\0b"] {
            assert!(!is_safe_relative_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn commands_and_events_round_trip_in_camel_case() {
        let cmd = CommandEnvelope {
            seq: 7,
            id: "cmd_1".into(),
            issued_at: 100,
            command: Command::ResolveApproval {
                task_id: "t1".into(),
                approval_id: "a1".into(),
                decision: Decision::ApproveAlways,
                answer: None,
            },
        };
        let json = serde_json::to_value(&cmd).unwrap();
        assert_eq!(json["command"]["type"], "resolve_approval");
        assert_eq!(json["command"]["taskId"], "t1");
        assert_eq!(json["command"]["decision"], "approve_always");
        assert_eq!(serde_json::from_value::<CommandEnvelope>(json).unwrap(), cmd);

        let ev = EventEnvelope {
            seq: 3,
            at: 5,
            event: AgentEvent::TaskState {
                task_id: "t1".into(),
                state: TaskState::WaitingApproval,
                message: None,
            },
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["event"]["type"], "task_state");
        assert_eq!(json["event"]["state"], "waiting_approval");
        assert_eq!(serde_json::from_value::<EventEnvelope>(json).unwrap(), ev);
        assert_eq!(ev.event.task_id(), Some("t1"));

        // The chat and continuation commands round-trip in camelCase too.
        let steer = Command::SteerTask { task_id: "t1".into(), message: "Also update the tests".into() };
        let json = serde_json::to_value(&steer).unwrap();
        assert_eq!(json["type"], "steer_task");
        assert_eq!(json["message"], "Also update the tests");
        assert_eq!(serde_json::from_value::<Command>(json).unwrap(), steer);
        let retry = AgentEvent::Retry { task_id: "t1".into(), attempt: 2, max_attempts: Some(20), reason: "busy".into(), delay_secs: Some(1) };
        let json = serde_json::to_value(&retry).unwrap();
        assert_eq!(json["type"], "retry");
        assert_eq!(serde_json::from_value::<AgentEvent>(json).unwrap(), retry);
    }

    #[test]
    fn final_states_are_final() {
        assert!(TaskState::CompletedUnverified.is_final());
        assert!(TaskState::Interrupted.is_final());
        assert!(!TaskState::Paused.is_final());
        assert!(!TaskState::Running.is_final());
    }

    #[test]
    fn default_grants_cover_every_capability_and_ask_before_pushing() {
        let g = default_grants();
        for c in Capability::ALL {
            assert!(g.contains_key(&c), "{c:?}");
        }
        assert_eq!(g[&Capability::GitPublish], GrantMode::Ask);
        assert_eq!(g[&Capability::Deploy], GrantMode::Ask);
        assert_eq!(g[&Capability::ReadFiles], GrantMode::Allow);
    }
}
