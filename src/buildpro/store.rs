//! Build Pro's state and how it is kept on disk.
//!
//! Everything lives in one [`Core`] behind a single mutex in the hub. Handlers do short, purely
//! in-memory work on it and every change is written through [`Core::flush`] before the lock is
//! released, so a restart picks up exactly where the server was:
//!
//! ```text
//! <data dir>/buildpro/                 mode 0700
//!   hub.json                           devices (token *hashes*), pairing codes (hashed), command queues
//!   mirrors/<deviceId>.json            the project mirror and discovery candidates of one device
//!   tasks/<taskId>.json                one task: state, approvals, outcome, token hash, metering
//!   tasks/<taskId>.jsonl               the task's event log, one `EventEnvelope` per line (append-only)
//!   tasks/<taskId>.patch               the finished task's diff (kept out of memory)
//! ```
//!
//! All files are written atomically with mode `0600` (`build::store::write_atomic`). Nothing in
//! here holds a plaintext token: device tokens, task tokens and pairing codes are stored as
//! SHA-256 hashes and compared in constant time.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
};

use chalk_protocol::{
    Approval, Capabilities, CommandEnvelope, Decision, DiscoveredProject, FileChange, Outcome, PlanStep, ProjectReport,
    TaskKind, TaskState,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::build::store::write_atomic;

/// Most event lines kept per task; past it only the events that change what a person sees are kept.
pub const MAX_TASK_LINES: usize = 20_000;
/// Most bytes of event log kept per task (same rule).
pub const MAX_TASK_LINE_BYTES: usize = 24 * 1024 * 1024;

// ---- ids, tokens, hashes ------------------------------------------------------------------------

/// `dev_0123456789abcdef`: an id this server minted (`prefix_` and 16 lowercase hex digits).
pub fn valid_id(prefix: &str, id: &str) -> bool {
    id.strip_prefix(prefix)
        .and_then(|r| r.strip_prefix('_'))
        .is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// An id an agent minted (project, approval, candidate): short, printable, no path characters.
pub fn valid_ref(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Equality of two hex digests that does not stop at the first difference. (Both sides are
/// SHA-256 digests of secrets, so an attacker cannot steer the bytes compared either way.)
pub fn same_hash(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

/// `(token, hash)`: `<prefix>.<id>.<64 hex>`; only the hash of the secret part is stored.
pub fn mint_token(prefix: &str, id: &str) -> (String, String) {
    let mut raw = [0u8; 32];
    rand::fill(&mut raw);
    let secret: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    (format!("{prefix}.{id}.{secret}"), sha256_hex(&secret))
}

/// Splits `<prefix>.<id>.<secret>` into the id and the hash of the secret. `None` if malformed.
pub fn split_token(prefix: &str, token: &str) -> Option<(String, String)> {
    let rest = token.strip_prefix(prefix)?.strip_prefix('.')?;
    let (id, secret) = rest.split_once('.')?;
    if secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) || id.len() > 40 {
        return None;
    }
    Some((id.to_string(), sha256_hex(secret)))
}

// ---- persisted records --------------------------------------------------------------------------

/// A command waiting for the agent.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct QueuedCommand {
    pub env: CommandEnvelope,
    pub expires_at: i64,
    #[serde(default)]
    pub task_id: Option<String>,
}

/// What a delivered command was about, so a later `CommandRejected` can be attributed.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RecentCommand {
    pub id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub approval_id: Option<String>,
    pub kind: String,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Notice {
    pub at: i64,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRec {
    pub id: String,
    pub username: String,
    pub name: String,
    pub platform: String,
    pub agent_version: String,
    /// SHA-256 of the token's secret part. Kept after a revocation so the agent can be told so.
    pub token_hash: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub revoked_at: Option<i64>,
    pub capabilities: Capabilities,
    pub authorized_roots: Vec<String>,
    /// Highest command sequence issued for this device.
    pub last_seq: u64,
    /// Highest sequence the agent has acknowledged (`after`).
    pub acked: u64,
    /// Highest sequence ever handed to the agent. An acknowledgement above it is not believed:
    /// the agent cannot have seen a command it was never sent, so a wrong `after` can never
    /// swallow commands queued later.
    #[serde(default)]
    pub delivered_seq: u64,
    pub queue: Vec<QueuedCommand>,
    pub recent: Vec<RecentCommand>,
    pub notices: Vec<Notice>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CodeRec {
    /// SHA-256 of the normalised code.
    pub hash: String,
    pub username: String,
    pub expires_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct HubFile {
    pub version: u32,
    pub devices: Vec<DeviceRec>,
    pub codes: Vec<CodeRec>,
}

/// What the agent last told the cloud about its projects and what a scan found.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Mirror {
    pub projects: Vec<ProjectReport>,
    pub projects_at: i64,
    pub candidates: Vec<DiscoveredProject>,
    /// When the server received the latest scan result (`null` before any).
    pub candidates_at: Option<i64>,
}

/// Why a task ended (or is ending) the way it did. Drives the human wording.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The person asked to stop.
    User,
    /// The device went quiet for too long.
    Offline,
    /// The agent reported (in `hello`) that it no longer runs the task.
    AgentRestarted,
    DeviceRevoked,
    /// The owner's Chalk Pro access ended.
    ProCutoff,
    UsageLimit,
    MaxDuration,
    CommandLimit,
    /// The agent never picked the task up.
    NotStarted,
    /// The agent could not carry out a continuation of the task.
    AgentError,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Activity {
    pub label: String,
    pub tool: Option<String>,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TaskRec {
    pub id: String,
    pub username: String,
    pub device_id: String,
    pub device_name: String,
    pub project_id: String,
    pub project_name: String,
    pub kind: TaskKind,
    pub instruction: String,
    pub intent_paths: Vec<String>,
    pub parent_task_id: Option<String>,
    /// How many chat turns (the first request plus follow-up messages) this task has had.
    #[serde(default = "one_turn")]
    pub turns: u32,
    pub state: TaskState,
    pub reason: Option<Reason>,
    /// Extra words for the reason (which limit was reached, the agent's own message).
    pub reason_detail: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub queue_if_offline: bool,
    /// After this the unstarted task is dropped.
    pub start_expires_at: i64,
    pub delivered_at: Option<i64>,
    pub command_id: String,
    /// Highest per-task event sequence applied (the de-duplication watermark).
    pub last_seq: u64,
    pub event_count: u64,
    pub activity: Option<Activity>,
    /// The coding agent's own checklist, in plain language. Empty until it writes one.
    #[serde(default)]
    pub plan: Vec<PlanStep>,
    /// Approvals the agent is waiting on.
    pub approvals: Vec<Approval>,
    /// Decisions already relayed to the agent, by approval id (makes answering idempotent).
    pub decisions: BTreeMap<String, Decision>,
    pub changed_files: Vec<FileChange>,
    /// The agent's outcome, with the diff text moved to `<id>.patch`.
    pub outcome: Option<Outcome>,
    pub has_patch: bool,
    pub engine: Option<String>,
    pub branch: Option<String>,
    pub head_before: Option<String>,
    pub head_after: Option<String>,
    pub commands_run: u32,
    pub commands_metered: u32,
    pub elapsed_secs: u64,
    /// Seconds the server saw the task actively working (what `BuildProMinutes` is counted from).
    pub active_secs: u64,
    /// Working time against the task's time limit, as the agent reports it (left out: waiting for
    /// the person, the project's checks after the work, sleep). `None` from older agents.
    #[serde(default)]
    pub limit_secs: Option<u64>,
    pub minutes_metered: u64,
    pub last_account_at: i64,
    pub token_hash: String,
    pub token_expires_at: i64,
    pub max_minutes: u32,
    pub max_commands: u32,
    /// A "lost contact" notice is showing.
    pub lost_contact: bool,
    /// A server-requested stop that did not finish by then is closed by the server.
    pub cancel_deadline: Option<i64>,
    pub memory_noted: bool,
}

fn one_turn() -> u32 {
    1
}

impl TaskRec {
    pub fn is_live(&self) -> bool {
        !self.state.is_final()
    }
}

// ---- in-memory core -------------------------------------------------------------------------------

/// Work a handler asks for that needs the whole application state (push, memory), done after the
/// hub's lock is released.
#[derive(Default)]
pub struct Effects {
    /// `(username, title, body)`
    pub push: Vec<(String, String, String)>,
    pub notes: Vec<MemoryNote>,
    /// Updates for the person's Build thread.
    pub thread: Vec<ThreadNote>,
}

/// One line the Build thread shows when something happens to a task: it ended, or it needs an
/// answer.
pub struct ThreadNote {
    pub user: String,
    pub task_id: String,
    /// What the person asked for, for the card.
    pub title: String,
    pub text: String,
    /// The state label for the card's subtitle.
    pub subtitle: String,
}

pub struct MemoryNote {
    pub user: String,
    pub project: String,
    pub text: String,
}

pub struct TaskSlot {
    pub rec: TaskRec,
    /// The event log as NDJSON lines; `None` until first needed (a finished task's log is read
    /// from disk on demand and dropped again after a while).
    pub lines: Option<Vec<String>>,
    pub line_bytes: usize,
    /// Bumped on every change; stream followers wait on it.
    pub tx: watch::Sender<u64>,
    pub ver: u64,
}

#[derive(Default)]
struct Dirty {
    hub: bool,
    mirrors: HashSet<String>,
    tasks: HashSet<String>,
    lines: Vec<(String, String)>,
    patches: Vec<(String, String)>,
    forget_mirrors: Vec<String>,
    forget_tasks: Vec<String>,
}

pub struct Core {
    pub devices: BTreeMap<String, DeviceRec>,
    pub codes: Vec<CodeRec>,
    pub mirrors: HashMap<String, Mirror>,
    pub tasks: HashMap<String, TaskSlot>,
    pub fx: Effects,
    /// Devices whose long-polls should wake up.
    pub wake: HashSet<String>,
    /// When the device presence times were last written (they are saved lazily).
    pub hub_saved_at: i64,
    dirty: Dirty,
    root: Option<PathBuf>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("buildpro: {} is not readable ({e}); ignoring it", path.display());
            None
        }
    }
}

fn json_bytes<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(io::Error::other)
}

impl Core {
    /// A core that is kept at `root` (loading what is there), or only in memory.
    pub fn open(root: Option<PathBuf>) -> io::Result<Core> {
        let mut core = Core {
            devices: BTreeMap::new(),
            codes: Vec::new(),
            mirrors: HashMap::new(),
            tasks: HashMap::new(),
            fx: Effects::default(),
            wake: HashSet::new(),
            hub_saved_at: 0,
            dirty: Dirty::default(),
            root: root.clone(),
        };
        let Some(root) = root else { return Ok(core) };
        fs::create_dir_all(root.join("tasks"))?;
        fs::create_dir_all(root.join("mirrors"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [root.clone(), root.join("tasks"), root.join("mirrors")] {
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        if let Some(file) = read_json::<HubFile>(&root.join("hub.json")) {
            core.devices = file.devices.into_iter().map(|d| (d.id.clone(), d)).collect();
            core.codes = file.codes;
        }
        for id in core.devices.keys().cloned().collect::<Vec<_>>() {
            if let Some(m) = read_json::<Mirror>(&root.join("mirrors").join(format!("{id}.json"))) {
                core.mirrors.insert(id, m);
            }
        }
        if let Ok(entries) = fs::read_dir(root.join("tasks")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(rec) = read_json::<TaskRec>(&path) else { continue };
                if !valid_id("tsk", &rec.id) {
                    continue;
                }
                let live = rec.is_live();
                let id = rec.id.clone();
                core.tasks.insert(id.clone(), TaskSlot::new(rec));
                if live {
                    core.ensure_lines(&id);
                }
            }
        }
        Ok(core)
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    // ---- dirty tracking ----

    pub fn mark_hub(&mut self) {
        self.dirty.hub = true;
    }

    pub fn mark_mirror(&mut self, device_id: &str) {
        self.dirty.mirrors.insert(device_id.to_string());
    }

    pub fn mark_task(&mut self, task_id: &str) {
        self.dirty.tasks.insert(task_id.to_string());
    }

    pub fn forget_mirror(&mut self, device_id: &str) {
        self.mirrors.remove(device_id);
        self.dirty.mirrors.remove(device_id);
        self.dirty.forget_mirrors.push(device_id.to_string());
    }

    pub fn forget_task(&mut self, task_id: &str) {
        self.tasks.remove(task_id);
        self.dirty.tasks.remove(task_id);
        self.dirty.forget_tasks.push(task_id.to_string());
    }

    pub fn store_patch(&mut self, task_id: &str, patch: String) {
        self.dirty.patches.push((task_id.to_string(), patch));
    }

    /// The diff text of a finished task.
    pub fn read_patch(&self, task_id: &str) -> Option<String> {
        if let Some((_, p)) = self.dirty.patches.iter().rev().find(|(id, _)| id == task_id) {
            return Some(p.clone());
        }
        let root = self.root.as_ref()?;
        fs::read_to_string(root.join("tasks").join(format!("{task_id}.patch"))).ok()
    }

    // ---- event log ----

    /// Loads a task's event log into memory if it is not there.
    pub fn ensure_lines(&mut self, task_id: &str) {
        let Some(root) = self.root.clone() else {
            if let Some(slot) = self.tasks.get_mut(task_id) {
                slot.lines.get_or_insert_with(Vec::new);
            }
            return;
        };
        let Some(slot) = self.tasks.get_mut(task_id) else { return };
        if slot.lines.is_some() {
            return;
        }
        let text = fs::read_to_string(root.join("tasks").join(format!("{task_id}.jsonl"))).unwrap_or_default();
        // A line without its newline is a write that was cut short; it does not count.
        let complete = text.rfind('\n').map_or("", |i| &text[..=i]);
        let lines: Vec<String> = complete.lines().map(str::to_string).collect();
        slot.line_bytes = lines.iter().map(|l| l.len() + 1).sum();
        slot.rec.event_count = lines.len() as u64;
        slot.lines = Some(lines);
    }

    /// Appends one line to a task's log (`important` lines are kept even past the caps).
    pub fn push_line(&mut self, task_id: &str, line: String, important: bool) {
        self.ensure_lines(task_id);
        let Some(slot) = self.tasks.get_mut(task_id) else { return };
        let lines = slot.lines.get_or_insert_with(Vec::new);
        if !important && (lines.len() >= MAX_TASK_LINES || slot.line_bytes + line.len() >= MAX_TASK_LINE_BYTES) {
            return;
        }
        slot.line_bytes += line.len() + 1;
        lines.push(line.clone());
        slot.rec.event_count = lines.len() as u64;
        self.dirty.lines.push((task_id.to_string(), line));
        self.dirty.tasks.insert(task_id.to_string());
        self.bump(task_id);
    }

    /// Wakes the followers of a task's event stream.
    pub fn bump(&mut self, task_id: &str) {
        if let Some(slot) = self.tasks.get_mut(task_id) {
            slot.ver += 1;
            slot.tx.send_replace(slot.ver);
        }
    }

    /// Writes everything that changed. Failures are logged and retried by the next flush; the
    /// in-memory state stays authoritative.
    pub fn flush(&mut self) {
        let Some(root) = self.root.clone() else {
            self.dirty = Dirty::default();
            return;
        };
        let dirty = std::mem::take(&mut self.dirty);
        let mut retry = Dirty::default();
        if dirty.hub {
            let file = HubFile {
                version: 1,
                devices: self.devices.values().cloned().collect(),
                codes: self.codes.clone(),
            };
            if let Err(e) = json_bytes(&file).and_then(|b| write_atomic(&root.join("hub.json"), &b)) {
                eprintln!("buildpro: could not save hub.json: {e}");
                retry.hub = true;
            }
        }
        for id in &dirty.mirrors {
            if let Some(m) = self.mirrors.get(id) {
                let path = root.join("mirrors").join(format!("{id}.json"));
                if let Err(e) = json_bytes(m).and_then(|b| write_atomic(&path, &b)) {
                    eprintln!("buildpro: could not save a project mirror: {e}");
                    retry.mirrors.insert(id.clone());
                }
            }
        }
        for id in &dirty.forget_mirrors {
            let _ = fs::remove_file(root.join("mirrors").join(format!("{id}.json")));
        }
        // Patches and lines first, so the record never points at text that is not there yet.
        for (id, patch) in &dirty.patches {
            let path = root.join("tasks").join(format!("{id}.patch"));
            if let Err(e) = write_atomic(&path, patch.as_bytes()) {
                eprintln!("buildpro: could not save a diff: {e}");
                retry.patches.push((id.clone(), patch.clone()));
            }
        }
        let mut by_task: BTreeMap<&str, String> = BTreeMap::new();
        for (id, line) in &dirty.lines {
            let buf = by_task.entry(id.as_str()).or_default();
            buf.push_str(line);
            buf.push('\n');
        }
        for (id, text) in by_task {
            if let Err(e) = append_private(&root.join("tasks").join(format!("{id}.jsonl")), text.as_bytes()) {
                eprintln!("buildpro: could not append to a task log: {e}");
                for (tid, line) in dirty.lines.iter().filter(|(t, _)| t == id) {
                    retry.lines.push((tid.clone(), line.clone()));
                }
            }
        }
        for id in &dirty.tasks {
            if let Some(slot) = self.tasks.get(id) {
                let path = root.join("tasks").join(format!("{id}.json"));
                if let Err(e) = json_bytes(&slot.rec).and_then(|b| write_atomic(&path, &b)) {
                    eprintln!("buildpro: could not save a task: {e}");
                    retry.tasks.insert(id.clone());
                }
            }
        }
        for id in &dirty.forget_tasks {
            for ext in ["json", "jsonl", "patch"] {
                let _ = fs::remove_file(root.join("tasks").join(format!("{id}.{ext}")));
            }
        }
        self.dirty = retry;
    }
}

fn append_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(bytes)
}

impl TaskSlot {
    pub fn new(rec: TaskRec) -> TaskSlot {
        let (tx, _) = watch::channel(0);
        TaskSlot { rec, lines: None, line_bytes: 0, tx, ver: 0 }
    }
}
