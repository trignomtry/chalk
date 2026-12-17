//! Task-level coordination per project, with on-disk lease files.
//!
//! A [`Lease`] says "task T, running in process P, is working in project X on these paths". Lease
//! files live in `locks/`, so a restarted agent or a second agent process on the same computer sees
//! them and cannot double-run a task or start a conflicting edit.
//!
//! # Rules
//!
//! * `Inspect` tasks never conflict with anything and are never blocked.
//! * An `Edit` task that works in its own linked worktree takes an **isolated** lease: it never
//!   conflicts with another task, because neither touches the person's working tree until the
//!   worktree is applied (one at a time by [`crate::worktree`]). The same task id still cannot run
//!   twice.
//! * A fallback `Edit` task (not a git repository, or no worktree could be made) conflicts with
//!   another non-isolated `Edit` task when **either** declares no paths (unknown means the whole
//!   project) or when their declared paths overlap. Overlap is path-prefix: `src/` and `src/app.rs`
//!   overlap, `src/a.rs` and `src/b.rs` do not. A trailing `/` is the canonical way to write a
//!   directory; the test is component-wise, so a directory written without the slash is still
//!   treated conservatively. Isolated tasks never conflict with fallback tasks either.
//! * The same task id cannot hold two leases in a project.
//! * A lease is **stale** when the process that took it is gone, or its heartbeat is older than
//!   [`LockConfig::stale_after`]. Stale leases are removed by the next acquirer and reported in
//!   [`Lease::reclaimed`].
//!
//! Scanning and writing leases happens inside a short critical section guarded by an exclusive
//! `*.guard` file (created with `O_EXCL`), so two processes cannot both decide they are alone.

use crate::devdir::{DevDir, is_valid_id, write_atomic};
use crate::util::{normalize_rel, now_unix, random_hex};
use chalk_protocol::TaskKind;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Tunables for [`LockManager`].
#[derive(Debug, Clone)]
pub struct LockConfig {
    /// A lease whose heartbeat is older than this is stale even if its process is alive.
    pub stale_after: Duration,
    /// How long to wait for the project guard before giving up.
    pub guard_timeout: Duration,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self { stale_after: Duration::from_secs(120), guard_timeout: Duration::from_secs(5) }
    }
}

/// What a lease file records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseInfo {
    pub task_id: String,
    pub project_id: String,
    pub pid: u32,
    pub kind: TaskKind,
    /// Declared paths; empty means unknown (the whole project).
    pub scopes: Vec<String>,
    /// The task works in its own linked worktree, so it does not conflict with another edit. Old
    /// leases (and non-git projects) leave this false.
    #[serde(default)]
    pub isolated: bool,
    pub acquired_at: i64,
    pub heartbeat_at: i64,
    /// Random token proving the file is still *this* lease (a reclaimed lease must not delete the
    /// file of whoever replaced it).
    pub nonce: String,
}

/// A stale lease that was removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimedLease {
    pub project_id: String,
    pub task_id: String,
    pub pid: u32,
    pub kind: TaskKind,
    /// Why it counted as stale, in plain words.
    pub reason: String,
}

/// Why a lease could not be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictKind {
    /// Overlapping `Edit` scopes (or an unknown scope).
    Overlap,
    /// The same task already holds a lease.
    SameTask,
    /// A scope or id was not acceptable.
    Invalid,
    /// The lock directory could not be used.
    Unavailable,
}

/// A refused acquisition, with enough detail to tell the person what to wait for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub kind: ConflictKind,
    /// The task that holds the conflicting lease.
    pub holder_task: Option<String>,
    pub holder_pid: Option<u32>,
    /// Paths that overlap (`(the whole project)` when a scope is unknown).
    pub overlapping_paths: Vec<String>,
    /// A sentence a person can read.
    pub reason: String,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Conflict {}

fn invalid(reason: String) -> Conflict {
    Conflict { kind: ConflictKind::Invalid, holder_task: None, holder_pid: None, overlapping_paths: vec![], reason }
}

fn unavailable(reason: String) -> Conflict {
    Conflict { kind: ConflictKind::Unavailable, holder_task: None, holder_pid: None, overlapping_paths: vec![], reason }
}

/// The text used for "everything".
pub const WHOLE_PROJECT: &str = "(the whole project)";

/// Normalise and validate declared scopes. Empty input stays empty (unknown).
pub fn normalize_scopes(scopes: &[String]) -> Result<Vec<String>, Conflict> {
    let mut out: Vec<String> = Vec::new();
    for s in scopes {
        if s.trim().is_empty() {
            continue;
        }
        // Validate the path as given: normalising first would silently turn `/etc/passwd` into a
        // project-relative `etc/passwd`.
        if !chalk_protocol::is_safe_relative_path(s) {
            return Err(invalid(format!("'{s}' is not a project-relative path, so it cannot be used to scope a task.")));
        }
        let n = normalize_rel(s);
        if n.is_empty() {
            // "." or "./" declares the whole project: same as unknown.
            return Ok(Vec::new());
        }
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out.sort();
    Ok(out)
}

fn components(p: &str) -> Vec<&str> {
    p.split('/').filter(|c| !c.is_empty()).collect()
}

/// Do two declared paths overlap (one is the other, or inside it)?
pub fn paths_overlap(a: &str, b: &str) -> bool {
    let (ca, cb) = (components(a), components(b));
    let n = ca.len().min(cb.len());
    ca[..n] == cb[..n]
}

/// The paths at which two `Edit` scope sets overlap. Either side empty means the whole project.
pub fn scope_overlaps(a: &[String], b: &[String]) -> Vec<String> {
    if a.is_empty() || b.is_empty() {
        return vec![WHOLE_PROJECT.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    for pa in a {
        for pb in b {
            if paths_overlap(pa, pb) {
                let narrower = if components(pa).len() >= components(pb).len() { pa } else { pb };
                if !out.contains(narrower) {
                    out.push(narrower.clone());
                }
            }
        }
    }
    out
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true
}

fn stale_reason(info: &LeaseInfo, now: i64, cfg: &LockConfig) -> Option<String> {
    if info.pid != std::process::id() && !pid_alive(info.pid) {
        return Some(format!("the agent process that held it (pid {}) is no longer running", info.pid));
    }
    let idle = now - info.heartbeat_at;
    if idle > cfg.stale_after.as_secs() as i64 {
        return Some(format!("it has not been refreshed for {idle} seconds"));
    }
    None
}

fn human_age(secs: i64) -> String {
    match secs {
        s if s < 60 => format!("{s} seconds ago"),
        s if s < 3600 => format!("{} minutes ago", s / 60),
        s => format!("{} hours ago", s / 3600),
    }
}

/// Exclusive short-lived guard file for one project.
struct Guard {
    path: PathBuf,
}

impl Guard {
    fn take(dir: &Path, project_id: &str, timeout: Duration) -> Result<Guard, Conflict> {
        let path = dir.join(format!("{project_id}.guard"));
        let start = Instant::now();
        loop {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            match opts.open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Guard { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // A guard left by a crashed process: guards are held for milliseconds.
                    let old = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .map(|age| age > Duration::from_secs(10))
                        .unwrap_or(false);
                    if old {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() > timeout {
                        return Err(unavailable("Another Chalk agent process is busy with this project's locks; try again.".into()));
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
                Err(e) => return Err(unavailable(format!("cannot use the lock directory: {e}"))),
            }
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Hands out and reclaims task leases for every project of one development directory.
#[derive(Debug, Clone)]
pub struct LockManager {
    dir: PathBuf,
    config: LockConfig,
}

impl LockManager {
    pub fn new(dev: &DevDir) -> Self {
        Self::with_config(dev, LockConfig::default())
    }

    pub fn with_config(dev: &DevDir, config: LockConfig) -> Self {
        Self { dir: dev.locks_dir(), config }
    }

    pub fn config(&self) -> &LockConfig {
        &self.config
    }

    fn lease_path(&self, project_id: &str, task_id: &str) -> PathBuf {
        self.dir.join(format!("{project_id}--{task_id}.lease"))
    }

    /// All lease files of a project, parsed. Unreadable files are returned with `None`.
    fn read_leases(&self, project_id: &str) -> Vec<(PathBuf, Option<LeaseInfo>)> {
        let prefix = format!("{project_id}--");
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && name.ends_with(".lease") {
                let info = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<LeaseInfo>(&b).ok());
                out.push((e.path(), info));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Remove stale leases of a project (caller holds the guard). Returns the live ones.
    fn reclaim_and_live(&self, project_id: &str, reclaimed: &mut Vec<ReclaimedLease>) -> Vec<LeaseInfo> {
        let now = now_unix();
        let mut live = Vec::new();
        for (path, info) in self.read_leases(project_id) {
            match info {
                None => {
                    let _ = std::fs::remove_file(&path);
                    reclaimed.push(ReclaimedLease {
                        project_id: project_id.to_string(),
                        task_id: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                        pid: 0,
                        kind: TaskKind::Edit,
                        reason: "the lease file was unreadable".to_string(),
                    });
                }
                Some(info) => match stale_reason(&info, now, &self.config) {
                    Some(reason) => {
                        let _ = std::fs::remove_file(&path);
                        reclaimed.push(ReclaimedLease {
                            project_id: project_id.to_string(),
                            task_id: info.task_id,
                            pid: info.pid,
                            kind: info.kind,
                            reason,
                        });
                    }
                    None => live.push(info),
                },
            }
        }
        live
    }

    /// Live (non-stale) leases of a project. Does not modify anything.
    pub fn active(&self, project_id: &str) -> Vec<LeaseInfo> {
        let now = now_unix();
        self.read_leases(project_id)
            .into_iter()
            .filter_map(|(_, i)| i)
            .filter(|i| stale_reason(i, now, &self.config).is_none())
            .collect()
    }

    /// Remove every stale lease of every project (call at startup). Reports what was reclaimed.
    pub fn sweep(&self) -> Vec<ReclaimedLease> {
        let mut projects: Vec<String> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some((project, _)) = name.split_once("--")
                    && name.ends_with(".lease") && !projects.iter().any(|p| p == project) {
                        projects.push(project.to_string());
                    }
            }
        }
        let mut reclaimed = Vec::new();
        for project in projects {
            if let Ok(_g) = Guard::take(&self.dir, &project, self.config.guard_timeout) {
                self.reclaim_and_live(&project, &mut reclaimed);
            }
        }
        reclaimed
    }

    fn conflict_between(mine_kind: TaskKind, mine: &[String], other: &LeaseInfo, now: i64) -> Option<Conflict> {
        if mine_kind == TaskKind::Inspect || other.kind == TaskKind::Inspect || other.isolated {
            return None;
        }
        let overlaps = scope_overlaps(mine, &other.scopes);
        if overlaps.is_empty() {
            return None;
        }
        let who = format!("another task ({}, started {})", other.task_id, human_age(now - other.acquired_at));
        let reason = if other.scopes.is_empty() {
            format!(
                "{} is already editing this project and has not said which files it will change, so the whole project is locked until it finishes.",
                capitalise(&who)
            )
        } else if mine.is_empty() {
            format!(
                "This task has not said which files it will change, so it needs the whole project, but {who} is already editing {}.",
                list(&other.scopes)
            )
        } else {
            format!(
                "{} is already editing {}, which overlaps this task's files. Wait for it to finish, or narrow this task to other files.",
                capitalise(&who),
                list(&overlaps)
            )
        };
        Some(Conflict {
            kind: ConflictKind::Overlap,
            holder_task: Some(other.task_id.clone()),
            holder_pid: Some(other.pid),
            overlapping_paths: overlaps,
            reason,
        })
    }

    /// Take a lease for `task_id` in `project_id`.
    ///
    /// `scopes` are the declared intent paths (empty: unknown, whole project). Fails with a
    /// [`Conflict`] when the task is already running or an `Edit` conflict exists.
    pub fn acquire(&self, project_id: &str, task_id: &str, kind: TaskKind, scopes: &[String]) -> Result<Lease, Conflict> {
        if !is_valid_id(project_id) || !is_valid_id(task_id) {
            return Err(invalid(format!("'{project_id}' / '{task_id}' are not valid ids for a lease.")));
        }
        let scopes = normalize_scopes(scopes)?;
        let _guard = Guard::take(&self.dir, project_id, self.config.guard_timeout)?;
        let mut reclaimed = Vec::new();
        let live = self.reclaim_and_live(project_id, &mut reclaimed);
        let now = now_unix();
        for other in &live {
            if other.task_id == task_id {
                return Err(Conflict {
                    kind: ConflictKind::SameTask,
                    holder_task: Some(other.task_id.clone()),
                    holder_pid: Some(other.pid),
                    overlapping_paths: vec![],
                    reason: format!(
                        "Task {task_id} is already running in this project (agent process {}, started {}).",
                        other.pid,
                        human_age(now - other.acquired_at)
                    ),
                });
            }
            if let Some(c) = Self::conflict_between(kind, &scopes, other, now) {
                return Err(c);
            }
        }
        let info = LeaseInfo {
            task_id: task_id.to_string(),
            project_id: project_id.to_string(),
            pid: std::process::id(),
            kind,
            scopes,
            isolated: false,
            acquired_at: now,
            heartbeat_at: now,
            nonce: random_hex(8),
        };
        let path = self.lease_path(project_id, task_id);
        let bytes = serde_json::to_vec_pretty(&info).map_err(|e| unavailable(e.to_string()))?;
        write_atomic(&path, &bytes).map_err(|e| unavailable(e.to_string()))?;
        Ok(Lease { manager: self.clone(), path, info, reclaimed, released: false })
    }

    /// Take a lease for a task that works in its own linked worktree. Two isolated tasks never
    /// conflict, because neither touches the person's working tree until its changes are applied
    /// one at a time. The same task id still cannot run twice.
    pub fn acquire_isolated(&self, project_id: &str, task_id: &str, kind: TaskKind, scopes: &[String]) -> Result<Lease, Conflict> {
        if !is_valid_id(project_id) || !is_valid_id(task_id) {
            return Err(invalid(format!("'{project_id}' / '{task_id}' are not valid ids for a lease.")));
        }
        let scopes = normalize_scopes(scopes)?;
        // Inspect never writes, so it needs no worktree and no exclusivity either way.
        if kind == TaskKind::Inspect {
            return Err(invalid("inspection tasks do not need an isolated worktree".into()));
        }
        let _guard = Guard::take(&self.dir, project_id, self.config.guard_timeout)?;
        let mut reclaimed = Vec::new();
        let live = self.reclaim_and_live(project_id, &mut reclaimed);
        let now = now_unix();
        for other in &live {
            if other.task_id == task_id {
                return Err(Conflict {
                    kind: ConflictKind::SameTask,
                    holder_task: Some(other.task_id.clone()),
                    holder_pid: Some(other.pid),
                    overlapping_paths: vec![],
                    reason: format!(
                        "Task {task_id} is already running in this project (agent process {}, started {}).",
                        other.pid,
                        human_age(now - other.acquired_at)
                    ),
                });
            }
        }
        let info = LeaseInfo {
            task_id: task_id.to_string(),
            project_id: project_id.to_string(),
            pid: std::process::id(),
            kind,
            scopes,
            isolated: true,
            acquired_at: now,
            heartbeat_at: now,
            nonce: random_hex(8),
        };
        let path = self.lease_path(project_id, task_id);
        let bytes = serde_json::to_vec_pretty(&info).map_err(|e| unavailable(e.to_string()))?;
        write_atomic(&path, &bytes).map_err(|e| unavailable(e.to_string()))?;
        Ok(Lease { manager: self.clone(), path, info, reclaimed, released: false })
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn list(paths: &[String]) -> String {
    match paths {
        [] => WHOLE_PROJECT.to_string(),
        [one] => format!("'{one}'"),
        many => many.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", "),
    }
}

/// Why a heartbeat could not be recorded.
#[derive(Debug)]
pub enum LeaseError {
    /// The lease file is gone or was replaced: this task no longer holds the project.
    Lost,
    Io(String),
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeaseError::Lost => f.write_str("this task's lock was removed (it was considered stale); stop and re-acquire"),
            LeaseError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for LeaseError {}

/// A held lease. Dropping it releases the lock.
#[derive(Debug)]
pub struct Lease {
    manager: LockManager,
    path: PathBuf,
    info: LeaseInfo,
    reclaimed: Vec<ReclaimedLease>,
    released: bool,
}

impl Lease {
    pub fn info(&self) -> &LeaseInfo {
        &self.info
    }

    /// Stale leases of other tasks that were removed to make room for this one.
    pub fn reclaimed(&self) -> &[ReclaimedLease] {
        &self.reclaimed
    }

    fn still_ours(&self) -> bool {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice::<LeaseInfo>(&b).ok())
            .map(|i| i.nonce == self.info.nonce)
            .unwrap_or(false)
    }

    fn write(&self) -> Result<(), LeaseError> {
        let bytes = serde_json::to_vec_pretty(&self.info).map_err(|e| LeaseError::Io(e.to_string()))?;
        write_atomic(&self.path, &bytes).map_err(|e| LeaseError::Io(e.to_string()))
    }

    /// Record a heartbeat. Call at least every `stale_after / 3` while the task runs. Fails with
    /// [`LeaseError::Lost`] if the lease was reclaimed in the meantime.
    pub fn touch(&mut self) -> Result<(), LeaseError> {
        if !self.still_ours() {
            return Err(LeaseError::Lost);
        }
        self.info.heartbeat_at = now_unix();
        self.write()
    }

    /// Declare more paths mid-task. Fails with a [`Conflict`] if another edit task holds an
    /// overlapping path; the lease is unchanged in that case.
    pub fn widen(&mut self, paths: &[String]) -> Result<(), Conflict> {
        let whole = paths.iter().any(|p| normalize_rel(p).is_empty());
        let extra = if whole { Vec::new() } else { normalize_scopes(paths)? };
        if self.info.kind == TaskKind::Inspect || self.info.scopes.is_empty() {
            return Ok(()); // inspect tasks have nothing to protect; unknown already covers everything
        }
        let mut combined = self.info.scopes.clone();
        if whole {
            combined.clear();
        } else {
            for p in extra {
                if !combined.contains(&p) {
                    combined.push(p);
                }
            }
            combined.sort();
        }
        if self.info.isolated {
            self.info.scopes = combined;
            self.info.heartbeat_at = now_unix();
            return self.write().map_err(|e| unavailable(e.to_string()));
        }
        let _guard = Guard::take(&self.manager.dir, &self.info.project_id, self.manager.config.guard_timeout)?;
        let mut reclaimed = Vec::new();
        let live = self.manager.reclaim_and_live(&self.info.project_id, &mut reclaimed);
        let now = now_unix();
        for other in live.iter().filter(|o| o.task_id != self.info.task_id) {
            if let Some(c) = LockManager::conflict_between(self.info.kind, &combined, other, now) {
                return Err(c);
            }
        }
        self.reclaimed.extend(reclaimed);
        self.info.scopes = combined;
        self.info.heartbeat_at = now;
        self.write().map_err(|e| unavailable(e.to_string()))
    }

    /// Release now (equivalent to dropping).
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if !self.released {
            self.released = true;
            if self.still_ours() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_rules() {
        assert!(paths_overlap("src/", "src/a.rs"));
        assert!(paths_overlap("src/a.rs", "src/"));
        assert!(paths_overlap("src/a.rs", "src/a.rs"));
        assert!(paths_overlap("src", "src/a.rs"));
        assert!(!paths_overlap("src/a.rs", "src/b.rs"));
        assert!(!paths_overlap("src/a", "src/ab"));
        assert!(!paths_overlap("docs/", "src/"));
        let a = vec!["src/".to_string(), "docs/x.md".to_string()];
        let b = vec!["docs/".to_string()];
        assert_eq!(scope_overlaps(&a, &b), vec!["docs/x.md".to_string()]);
        assert_eq!(scope_overlaps(&[], &b), vec![WHOLE_PROJECT.to_string()]);
        assert_eq!(scope_overlaps(&a, &[]), vec![WHOLE_PROJECT.to_string()]);
    }

    #[test]
    fn scopes_are_normalised_and_validated() {
        assert_eq!(normalize_scopes(&["./src//a.rs".into(), "src/a.rs".into()]).unwrap(), vec!["src/a.rs"]);
        assert_eq!(normalize_scopes(&["src/".into(), ".".into()]).unwrap(), Vec::<String>::new());
        assert!(normalize_scopes(&["../x".into()]).is_err());
        assert!(normalize_scopes(&["/etc/passwd".into()]).is_err());
    }
}
