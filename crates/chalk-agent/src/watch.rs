//! Filesystem watching with debouncing, and a polling fallback.
//!
//! A [`Watcher`] watches connected projects and emits one [`ChangeSet`] per burst of activity over
//! a tokio channel. Events are debounced (default 300 ms, with a 2 s ceiling so a constant stream
//! of writes still produces batches) and filtered:
//!
//! * noise folders (`node_modules`, `target`, caches, `.git/objects`, `.git/logs`, editor swap
//!   files) are ignored;
//! * `.git/HEAD`, `.git/refs/**`, `.git/index`, `.git/packed-refs` and the in-progress
//!   merge/rebase markers are **watched**, because that is how a branch switch or a commit made
//!   outside the agent is seen. Such changes set [`ChangeSet::git_state_changed`].
//!
//! If the operating system's watcher cannot start (for example the Linux inotify limit is reached)
//! [`Watcher::start`] does not fail: it returns [`WatchMode::Polling`] with the reason, so the
//! runtime can log it, and keeps the project covered by a cheap poll built on [`poll_once`].
//!
//! Recursive native watching includes ignored folders at the OS level (only their events are
//! discarded), which is what exhausts inotify on very large trees; polling takes over then.

use crate::freshness::Observation;
use crate::git::{self, GitError};
use crate::index::{is_git_state_path, is_noise_path};
use crate::util::now_unix;
use notify::{EventKind, RecursiveMode, Watcher as _};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// A burst of changes in one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSet {
    pub project_id: String,
    /// Project-relative, `/`-separated paths that changed (git state files appear as `.git/HEAD`,
    /// `.git/refs/heads/x`, …). May be empty when only git state moved or when polling could not
    /// say which files changed.
    pub paths: Vec<String>,
    /// HEAD, a ref, the index or a merge/rebase marker changed: a branch switch, commit, reset…
    pub git_state_changed: bool,
    pub at: i64,
}

/// Tunables for [`Watcher`].
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    /// Quiet time after the last event before a batch is flushed.
    pub debounce: Duration,
    /// Longest a batch may keep growing before it is flushed anyway.
    pub max_batch: Duration,
    /// Interval of the polling fallback.
    pub poll_interval: Duration,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(300),
            max_batch: Duration::from_secs(2),
            poll_interval: Duration::from_secs(5),
        }
    }
}

/// How a project is being watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchMode {
    /// Operating-system file events.
    Native,
    /// The OS watcher could not start; a periodic poll is used. The reason is for the log.
    Polling { reason: String },
}

/// Why watching could not be set up at all.
#[derive(Debug)]
pub enum WatchError {
    RootMissing(PathBuf),
    /// [`Watcher::start`] must be called from inside a tokio runtime.
    NoRuntime,
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WatchError::RootMissing(p) => write!(f, "cannot watch {}: it does not exist", p.display()),
            WatchError::NoRuntime => f.write_str("the watcher needs a running tokio runtime"),
        }
    }
}

impl std::error::Error for WatchError {}

struct Handle {
    mode: WatchMode,
    task: JoinHandle<()>,
    // Dropping the native watcher stops OS-level event delivery.
    _native: Option<notify::RecommendedWatcher>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Watches connected projects. One instance serves all projects.
pub struct Watcher {
    config: WatcherConfig,
    tx: mpsc::Sender<ChangeSet>,
    handles: HashMap<String, Handle>,
}

impl Watcher {
    /// A watcher that sends its change sets to `tx`.
    pub fn new(tx: mpsc::Sender<ChangeSet>) -> Self {
        Self::with_config(tx, WatcherConfig::default())
    }

    pub fn with_config(tx: mpsc::Sender<ChangeSet>, config: WatcherConfig) -> Self {
        Self { config, tx, handles: HashMap::new() }
    }

    /// Start (or restart) watching `root` for `project_id`. Returns how it is being watched; an
    /// `Err` only when the folder does not exist or there is no tokio runtime.
    pub fn start(&mut self, project_id: &str, root: &Path) -> Result<WatchMode, WatchError> {
        let rt = tokio::runtime::Handle::try_current().map_err(|_| WatchError::NoRuntime)?;
        self.stop(project_id);
        let root = std::fs::canonicalize(root).map_err(|_| WatchError::RootMissing(root.to_path_buf()))?;
        let (raw_tx, raw_rx) = mpsc::unbounded_channel::<notify::Result<notify::Event>>();
        let started = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })
        .and_then(|mut w| {
            w.watch(&root, RecursiveMode::Recursive)?;
            Ok(w)
        });
        let ext_git = external_git_dir(&root);
        match started {
            Ok(mut native) => {
                if let Some(gd) = &ext_git {
                    // Linked work trees keep HEAD and refs outside the folder.
                    let _ = native.watch(gd, RecursiveMode::Recursive);
                }
                let task = rt.spawn(debounce_loop(
                    project_id.to_string(),
                    root,
                    ext_git,
                    raw_rx,
                    self.tx.clone(),
                    self.config.clone(),
                ));
                self.handles.insert(project_id.to_string(), Handle { mode: WatchMode::Native, task, _native: Some(native) });
                Ok(WatchMode::Native)
            }
            Err(e) => {
                let mode = WatchMode::Polling { reason: format!("the operating system watcher could not start: {e}") };
                let task = rt.spawn(poll_loop(project_id.to_string(), root, self.tx.clone(), self.config.poll_interval));
                self.handles.insert(project_id.to_string(), Handle { mode: mode.clone(), task, _native: None });
                Ok(mode)
            }
        }
    }

    /// Force the polling mode (used by tests and by runtimes that know native watching is unreliable,
    /// for example on network drives).
    pub fn start_polling(&mut self, project_id: &str, root: &Path, reason: &str) -> Result<WatchMode, WatchError> {
        let rt = tokio::runtime::Handle::try_current().map_err(|_| WatchError::NoRuntime)?;
        self.stop(project_id);
        let root = std::fs::canonicalize(root).map_err(|_| WatchError::RootMissing(root.to_path_buf()))?;
        let mode = WatchMode::Polling { reason: reason.to_string() };
        let task = rt.spawn(poll_loop(project_id.to_string(), root, self.tx.clone(), self.config.poll_interval));
        self.handles.insert(project_id.to_string(), Handle { mode: mode.clone(), task, _native: None });
        Ok(mode)
    }

    /// Stop watching a project. Returns whether it was being watched.
    pub fn stop(&mut self, project_id: &str) -> bool {
        self.handles.remove(project_id).is_some()
    }

    pub fn stop_all(&mut self) {
        self.handles.clear();
    }

    pub fn is_watching(&self, project_id: &str) -> bool {
        self.handles.contains_key(project_id)
    }

    pub fn mode(&self, project_id: &str) -> Option<&WatchMode> {
        self.handles.get(project_id).map(|h| &h.mode)
    }
}

/// For a linked work tree or submodule `.git` is a file pointing at a git directory elsewhere.
fn external_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if !dot_git.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let path = if Path::new(target).is_absolute() { PathBuf::from(target) } else { root.join(target) };
    let canonical = std::fs::canonicalize(path).ok()?;
    (!canonical.starts_with(root)).then_some(canonical)
}

/// Convert an event path into a project-relative path, or `None` when it is noise.
fn relative_event_path(root: &Path, ext_git: &Option<PathBuf>, p: &Path) -> Option<String> {
    let rel = if let Ok(r) = p.strip_prefix(root) {
        r.to_string_lossy().replace('\\', "/")
    } else if let Some(gd) = ext_git {
        let r = p.strip_prefix(gd).ok()?;
        format!(".git/{}", r.to_string_lossy().replace('\\', "/"))
    } else {
        return None;
    };
    if rel.is_empty() || rel == ".git" || is_noise_path(&rel) {
        return None;
    }
    Some(rel)
}

async fn debounce_loop(
    project_id: String,
    root: PathBuf,
    ext_git: Option<PathBuf>,
    mut rx: mpsc::UnboundedReceiver<notify::Result<notify::Event>>,
    tx: mpsc::Sender<ChangeSet>,
    cfg: WatcherConfig,
) {
    let mut pending: BTreeSet<String> = BTreeSet::new();
    let mut git_changed = false;
    let absorb = |ev: notify::Result<notify::Event>, pending: &mut BTreeSet<String>, git_changed: &mut bool| {
        let Ok(ev) = ev else { return };
        if matches!(ev.kind, EventKind::Access(_)) {
            return;
        }
        for p in &ev.paths {
            if let Some(rel) = relative_event_path(&root, &ext_git, p) {
                if rel.starts_with(".git/") {
                    *git_changed |= is_git_state_path(&rel);
                }
                pending.insert(rel);
            }
        }
    };
    loop {
        let Some(first) = rx.recv().await else { return };
        absorb(first, &mut pending, &mut git_changed);
        if pending.is_empty() {
            continue;
        }
        let started = Instant::now();
        loop {
            let left = cfg.max_batch.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            match tokio::time::timeout(cfg.debounce.min(left), rx.recv()).await {
                Ok(Some(ev)) => absorb(ev, &mut pending, &mut git_changed),
                Ok(None) => {
                    flush(&project_id, &mut pending, &mut git_changed, &tx).await;
                    return;
                }
                Err(_) => break,
            }
        }
        if !flush(&project_id, &mut pending, &mut git_changed, &tx).await {
            return;
        }
    }
}

/// Send the pending batch. Returns false when the receiver is gone.
async fn flush(project_id: &str, pending: &mut BTreeSet<String>, git_changed: &mut bool, tx: &mpsc::Sender<ChangeSet>) -> bool {
    if pending.is_empty() && !*git_changed {
        return true;
    }
    let set = ChangeSet {
        project_id: project_id.to_string(),
        paths: std::mem::take(pending).into_iter().collect(),
        git_state_changed: std::mem::take(git_changed),
        at: now_unix(),
    };
    tx.send(set).await.is_ok()
}

async fn poll_loop(project_id: String, root: PathBuf, tx: mpsc::Sender<ChangeSet>, interval: Duration) {
    let mut state = PollState::default();
    loop {
        if let Ok(Some(set)) = poll_once(&project_id, &root, &mut state).await
            && tx.send(set).await.is_err() {
                return;
            }
        tokio::time::sleep(interval).await;
    }
}

/// What the previous poll saw.
#[derive(Debug, Default, Clone)]
pub struct PollState {
    prev: Option<Observation>,
    /// `(size, mtime_ms)` of every changed file (git) or every file (plain folder).
    stamps: BTreeMap<String, (u64, i64)>,
}

/// One cheap polling step: observe the project and report what differs from the previous call.
///
/// The first call only records a baseline and returns `Ok(None)`. In a git repository it compares
/// branch, HEAD and the changed-file stamps (one `git status`); in a plain folder it compares file
/// stamps of a capped walk.
pub async fn poll_once(project_id: &str, root: &Path, state: &mut PollState) -> Result<Option<ChangeSet>, GitError> {
    let is_git = git::is_repo(root).await;
    let (obs, stamps) = if is_git {
        let st = git::status(root).await?;
        let mut stamps = BTreeMap::new();
        for c in &st.changed {
            let (len, mtime) = std::fs::symlink_metadata(root.join(&c.path))
                .map(|m| (m.len(), crate::util::mtime_ms(&m)))
                .unwrap_or((0, 0));
            stamps.insert(c.path.clone(), (len, mtime));
        }
        let obs = Observation {
            branch: st.branch.clone(),
            head: st.head.clone(),
            status_hash: st.fingerprint(root),
            dirty_count: st.changed.len() as u32,
            at: now_unix(),
        };
        (obs, stamps)
    } else {
        let root_buf = root.to_path_buf();
        let stamps = tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            crate::index::walk(&root_buf, "", 20_000, &mut files);
            let mut stamps = BTreeMap::new();
            for rel in files {
                if let Ok(m) = std::fs::symlink_metadata(root_buf.join(&rel)) {
                    stamps.insert(rel, (m.len(), crate::util::mtime_ms(&m)));
                }
            }
            stamps
        })
        .await
        .unwrap_or_default();
        let mut h = String::new();
        for (p, (l, m)) in &stamps {
            h.push_str(&format!("{p} {l} {m}\n"));
        }
        let obs = Observation {
            branch: None,
            head: None,
            status_hash: crate::util::sha256_hex(h.as_bytes()),
            dirty_count: 0,
            at: now_unix(),
        };
        (obs, stamps)
    };
    let Some(prev) = state.prev.replace(obs.clone()) else {
        state.stamps = stamps;
        return Ok(None);
    };
    let old = std::mem::replace(&mut state.stamps, stamps);
    let git_state_changed = prev.branch != obs.branch || prev.head != obs.head;
    if !git_state_changed && prev.status_hash == obs.status_hash {
        return Ok(None);
    }
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for (p, stamp) in &state.stamps {
        if old.get(p) != Some(stamp) {
            paths.insert(p.clone());
        }
    }
    for p in old.keys() {
        if !state.stamps.contains_key(p) {
            paths.insert(p.clone());
        }
    }
    Ok(Some(ChangeSet {
        project_id: project_id.to_string(),
        paths: paths.into_iter().collect(),
        git_state_changed,
        at: now_unix(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_paths_are_made_relative_and_filtered() {
        let root = Path::new("/p/proj");
        let none = None;
        let rel = |p: &str| relative_event_path(root, &none, Path::new(p));
        assert_eq!(rel("/p/proj/src/a.rs").as_deref(), Some("src/a.rs"));
        assert_eq!(rel("/p/proj/.git/HEAD").as_deref(), Some(".git/HEAD"));
        assert_eq!(rel("/p/proj/.git/refs/heads/x").as_deref(), Some(".git/refs/heads/x"));
        assert_eq!(rel("/p/proj/.git/objects/ab/cd"), None);
        assert_eq!(rel("/p/proj/.git/HEAD.lock"), None);
        assert_eq!(rel("/p/proj/node_modules/x/y.js"), None);
        assert_eq!(rel("/p/proj/target/debug/app"), None);
        assert_eq!(rel("/p/proj/.git"), None);
        assert_eq!(rel("/p/proj"), None);
        assert_eq!(rel("/elsewhere/file"), None);
        let ext = Some(PathBuf::from("/p/main/.git/worktrees/w"));
        assert_eq!(relative_event_path(root, &ext, Path::new("/p/main/.git/worktrees/w/HEAD")).as_deref(), Some(".git/HEAD"));
    }
}
