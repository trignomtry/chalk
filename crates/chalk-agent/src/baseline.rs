//! What a task started from, and what changed that the task did not account for.
//!
//! # Baseline
//!
//! Before a task touches anything, [`Baseline::capture`] records the branch, HEAD and the set of
//! files that are **already dirty, together with a hash of their content**. That is what makes the
//! person's uncommitted work safe to build on: afterwards [`Baseline::report_after`] can tell which
//! changes are new, which landed on top of the person's own edits
//! ([`FileChange::had_prior_changes`]), and which of their edits the task never went near.
//!
//! The report lists changed files (sensitive ones flagged `redacted` and left out of the patch),
//! how branch and HEAD moved, and a sanitised unified patch produced by git.
//!
//! # ChangeMonitor
//!
//! During a task, [`ChangeMonitor::poll`] reports [`ExternalSignal`]s: the branch or HEAD moved,
//! files changed outside the declared scope, one of the person's prior-dirty files changed, or
//! files changed that the task did not announce. **These signals say that something changed that
//! the task did not account for. They never say which program or person did it**: a build tool run
//! by the engine can also touch files the engine never announced (use
//! [`ChangeMonitor::absorb_changes_as_engine`] after the task's own commands to attribute those).
//!
//! Nothing here resets, stashes, cleans, checks out or overwrites the work tree: every git call is
//! read-only (see [`crate::git`]).

use crate::devdir::{DevDir, DevDirError, read_json, write_json_atomic};
use crate::git::{self, GitError};
use crate::policy::is_sensitive;
use crate::tasklock::paths_overlap;
use crate::util::{hash_file, normalize_rel, now_unix};
use chalk_protocol::{ChangeKind, DiffPayload, FileChange, MAX_DIFF_BYTES};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

/// Files above this size are fingerprinted by size and time instead of content.
const HASH_CAP: u64 = 32 * 1024 * 1024;
/// At most this many files per snapshot are content-hashed; the rest use size and time.
const HASH_BUDGET: usize = 10_000;
/// Cap on files in a non-git snapshot.
const FOLDER_FILE_CAP: usize = 50_000;

/// Why a baseline operation failed.
#[derive(Debug)]
pub enum BaselineError {
    Git(GitError),
    Store(DevDirError),
    Io(String),
}

impl fmt::Display for BaselineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BaselineError::Git(e) => write!(f, "{e}"),
            BaselineError::Store(e) => write!(f, "{e}"),
            BaselineError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for BaselineError {}

impl From<GitError> for BaselineError {
    fn from(e: GitError) -> Self {
        BaselineError::Git(e)
    }
}

impl From<DevDirError> for BaselineError {
    fn from(e: DevDirError) -> Self {
        BaselineError::Store(e)
    }
}

/// One file's state: its porcelain code (empty outside git) and a content fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    /// `M.`, `.M`, `??`, … (git); empty for plain folders.
    pub xy: String,
    /// `sha256:<hex>`, `deleted`, `dir`, `link:<target>`, or `stat:<size>:<mtime>` for huge files.
    pub fingerprint: String,
}

/// Cache of content hashes keyed by `(size, mtime)`, so polling does not re-read unchanged files.
#[derive(Debug, Default)]
pub struct HashCache {
    map: HashMap<String, (u64, u128, String)>,
}

fn fingerprint(root: &Path, rel: &str, cache: &mut HashCache, budget: &mut usize) -> String {
    let full = root.join(rel);
    let Ok(meta) = std::fs::symlink_metadata(&full) else {
        return "deleted".to_string();
    };
    if meta.is_dir() {
        return "dir".to_string();
    }
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&full).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default();
        return format!("link:{target}");
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stat = format!("stat:{}:{mtime}", meta.len());
    if meta.len() > HASH_CAP || *budget == 0 {
        return stat;
    }
    // A file modified within the last two seconds may still be rewritten without changing its
    // timestamp on coarse filesystems, so it is never served from the cache.
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let racy = now_ns.saturating_sub(mtime) < 2_000_000_000;
    if !racy
        && let Some((len, m, h)) = cache.map.get(rel)
            && *len == meta.len() && *m == mtime {
                return h.clone();
            }
    *budget -= 1;
    match hash_file(&full, HASH_CAP) {
        Some(h) => {
            let fp = format!("sha256:{h}");
            cache.map.insert(rel.to_string(), (meta.len(), mtime, fp.clone()));
            fp
        }
        None => stat,
    }
}

/// The observable state of a project at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoSnapshot {
    pub is_git: bool,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    /// Git: every changed or untracked file. Plain folder: every (non-ignored) file.
    pub files: BTreeMap<String, FileState>,
}

async fn snapshot(root: &Path, cache: &mut HashCache) -> Result<RepoSnapshot, BaselineError> {
    // One `git status` call decides both "is this a repository?" and the changed files; a separate
    // `rev-parse` before every poll doubled the process spawns for no benefit.
    match git::status(root).await {
        Ok(st) => {
            let entries: Vec<(String, String)> = st.changed.iter().map(|c| (c.path.clone(), c.xy())).collect();
            let root_buf = root.to_path_buf();
            let taken = std::mem::take(cache);
            let (files, taken) = tokio::task::spawn_blocking(move || {
                let mut cache = taken;
                let mut budget = HASH_BUDGET;
                let mut files = BTreeMap::new();
                for (rel, xy) in entries {
                    let fp = fingerprint(&root_buf, &rel, &mut cache, &mut budget);
                    files.insert(rel, FileState { xy, fingerprint: fp });
                }
                (files, cache)
            })
            .await
            .map_err(|e| BaselineError::Io(e.to_string()))?;
            *cache = taken;
            Ok(RepoSnapshot { is_git: true, branch: st.branch, head: st.head, detached: st.detached, files })
        }
        Err(GitError::NotARepo(_)) => folder_snapshot(root, cache).await,
        Err(e) => Err(BaselineError::Git(e)),
    }
}

async fn folder_snapshot(root: &Path, cache: &mut HashCache) -> Result<RepoSnapshot, BaselineError> {
    let root_buf = root.to_path_buf();
    let taken = std::mem::take(cache);
    let (files, taken) = tokio::task::spawn_blocking(move || {
        let mut cache = taken;
        let mut budget = HASH_BUDGET;
        let mut rels = Vec::new();
        crate::index::walk(&root_buf, "", FOLDER_FILE_CAP, &mut rels);
        let mut files = BTreeMap::new();
        for rel in rels {
            let fp = fingerprint(&root_buf, &rel, &mut cache, &mut budget);
            files.insert(rel, FileState { xy: String::new(), fingerprint: fp });
        }
        (files, cache)
    })
    .await
    .map_err(|e| BaselineError::Io(e.to_string()))?;
    *cache = taken;
    Ok(RepoSnapshot { is_git: false, branch: None, head: None, detached: false, files })
}

/// Options for [`Baseline::report_after`].
#[derive(Debug, Clone)]
pub struct ReportOptions {
    /// Largest patch returned; bigger diffs are cut at a file boundary.
    pub max_patch_bytes: usize,
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self { max_patch_bytes: MAX_DIFF_BYTES }
    }
}

/// What a task changed, relative to its [`Baseline`].
#[derive(Debug, Clone, PartialEq)]
pub struct AfterReport {
    /// Files that differ from the baseline state, with kind, line counts and flags.
    pub changed_files: Vec<FileChange>,
    pub branch_before: Option<String>,
    pub branch_after: Option<String>,
    pub head_before: Option<String>,
    pub head_after: Option<String>,
    pub branch_changed: bool,
    pub head_moved: bool,
    /// HEAD moved to something that does not descend from where the task started (a reset, a
    /// rebase or a branch switch happened). The committed range cannot be listed then.
    pub history_diverged: bool,
    /// Files that were dirty at the start and are exactly as they were: the person's own work.
    pub untouched_prior_changes: Vec<String>,
    /// Sanitised patch (sensitive files removed); `None` outside git or when nothing changed.
    pub patch: Option<DiffPayload>,
    /// Plain-language observations for the task log.
    pub notes: Vec<String>,
}

/// The state a task started from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Baseline {
    pub project_root: PathBuf,
    pub captured_at: i64,
    pub snapshot: RepoSnapshot,
}

impl Baseline {
    /// Record branch, HEAD and the already-dirty files (with content hashes) of `project_root`.
    pub async fn capture(project_root: &Path) -> Result<Baseline, BaselineError> {
        let root = std::fs::canonicalize(project_root).map_err(|e| BaselineError::Io(format!("{}: {e}", project_root.display())))?;
        let mut cache = HashCache::default();
        let snapshot = snapshot(&root, &mut cache).await?;
        Ok(Baseline { project_root: root, captured_at: now_unix(), snapshot })
    }

    pub fn branch(&self) -> Option<&str> {
        self.snapshot.branch.as_deref()
    }
    pub fn head(&self) -> Option<&str> {
        self.snapshot.head.as_deref()
    }
    /// Files that were already dirty (git) when the task began.
    pub fn dirty_paths(&self) -> Vec<String> {
        if self.snapshot.is_git { self.snapshot.files.keys().cloned().collect() } else { Vec::new() }
    }
    pub fn dirty_count(&self) -> u32 {
        if self.snapshot.is_git { self.snapshot.files.len() as u32 } else { 0 }
    }
    /// Was `path` already dirty at the start?
    pub fn had_prior_changes(&self, path: &str) -> bool {
        self.snapshot.is_git && self.snapshot.files.contains_key(path)
    }

    /// Persist next to the task (`tasks/<task_id>/baseline.json`) so a restarted agent can still
    /// report against it.
    pub fn save(&self, dev: &DevDir, task_id: &str) -> Result<(), DevDirError> {
        write_json_atomic(&dev.task_dir(task_id)?.join("baseline.json"), self)
    }

    pub fn load(dev: &DevDir, task_id: &str) -> Result<Option<Baseline>, DevDirError> {
        read_json(&dev.task_dir(task_id)?.join("baseline.json"))
    }

    /// Compare the project now with the baseline.
    pub async fn report_after(&self, options: &ReportOptions) -> Result<AfterReport, BaselineError> {
        let root = &self.project_root;
        let mut cache = HashCache::default();
        let now = snapshot(root, &mut cache).await?;
        if !self.snapshot.is_git || !now.is_git {
            return Ok(self.report_folder(&now));
        }
        let before = &self.snapshot;
        let mut notes = Vec::new();
        let branch_changed = before.branch != now.branch || before.detached != now.detached;
        let head_moved = before.head != now.head;
        let mut history_diverged = false;

        // Files committed while the task ran (only when history moved forward in a straight line).
        let mut committed: BTreeSet<String> = BTreeSet::new();
        let diff_base: Option<String> = match (&before.head, &now.head) {
            (Some(b), _) => Some(b.clone()),
            (None, Some(_)) => Some(git::empty_tree(root).await),
            (None, None) => None,
        };
        if head_moved {
            match (&before.head, &now.head) {
                (b, Some(a)) => {
                    let from = match b {
                        Some(b) => b.clone(),
                        None => git::empty_tree(root).await,
                    };
                    let forward = match b {
                        Some(b) => git::is_ancestor(root, b, a).await.unwrap_or(false),
                        None => true,
                    };
                    if forward {
                        for n in git::committed_changes(root, &from, a).await? {
                            committed.insert(n.path);
                            if let Some(o) = n.orig_path {
                                committed.insert(o);
                            }
                        }
                        notes.push("New commits were made while the task ran.".to_string());
                    } else {
                        history_diverged = true;
                        notes.push(
                            "HEAD moved to a commit that does not build on where the task started (a reset, rebase or branch switch).".to_string(),
                        );
                    }
                }
                (Some(_), None) => {
                    history_diverged = true;
                    notes.push("The repository no longer has a HEAD commit.".to_string());
                }
                (None, None) => {}
            }
        }
        if branch_changed {
            notes.push(format!(
                "The branch changed from {} to {}.",
                before.branch.as_deref().unwrap_or("a detached commit"),
                now.branch.as_deref().unwrap_or("a detached commit")
            ));
        }

        // Which paths differ from the baseline?
        let mut candidates: BTreeSet<String> = BTreeSet::new();
        candidates.extend(now.files.keys().cloned());
        candidates.extend(before.files.keys().cloned());
        candidates.extend(committed.iter().cloned());
        let mut changed: BTreeSet<String> = BTreeSet::new();
        let mut untouched_prior: Vec<String> = Vec::new();
        let mut vanished_prior = 0usize;
        for p in candidates {
            if committed.contains(&p) {
                changed.insert(p);
                continue;
            }
            match (before.files.get(&p), now.files.get(&p)) {
                (Some(b), Some(n)) => {
                    if b.fingerprint == n.fingerprint {
                        untouched_prior.push(p);
                    } else {
                        changed.insert(p);
                    }
                }
                (None, Some(_)) => {
                    changed.insert(p);
                }
                (Some(_), None) => {
                    vanished_prior += 1;
                    changed.insert(p);
                }
                (None, None) => {}
            }
        }
        if vanished_prior > 0 {
            notes.push(format!(
                "{vanished_prior} file(s) that had uncommitted changes at the start are clean now (committed or reverted)."
            ));
        }

        let changed_paths: Vec<String> = changed.iter().cloned().collect();
        let (sensitive, plain): (Vec<String>, Vec<String>) = changed_paths.iter().cloned().partition(|p| is_sensitive(p));

        let mut files: Vec<FileChange> = Vec::new();
        let diffed = if plain.is_empty() { Vec::new() } else { git::diff_files(root, diff_base.as_deref(), &plain).await? };
        for p in &plain {
            let found = diffed.iter().find(|d| &d.path == p);
            files.push(FileChange {
                path: p.clone(),
                kind: found.map(|d| d.kind).unwrap_or(ChangeKind::Modified),
                additions: found.map(|d| d.additions).unwrap_or(0),
                deletions: found.map(|d| d.deletions).unwrap_or(0),
                redacted: false,
                had_prior_changes: self.had_prior_changes(p),
            });
        }
        for p in &sensitive {
            let kind = match (before.files.get(p), now.files.get(p)) {
                (_, Some(n)) if n.fingerprint == "deleted" => ChangeKind::Deleted,
                (None, Some(n)) if n.xy == "??" || n.xy.starts_with('A') => ChangeKind::Added,
                _ => ChangeKind::Modified,
            };
            files.push(FileChange {
                path: p.clone(),
                kind,
                additions: 0,
                deletions: 0,
                redacted: true,
                had_prior_changes: self.had_prior_changes(p),
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));

        let patch = if plain.is_empty() && sensitive.is_empty() {
            None
        } else {
            let p = if plain.is_empty() {
                git::Patch::default()
            } else {
                git::diff_patch(root, diff_base.as_deref(), &plain, options.max_patch_bytes).await?
            };
            let mut omitted = p.omitted_paths;
            omitted.extend(sensitive.iter().cloned());
            omitted.sort();
            omitted.dedup();
            Some(DiffPayload { patch: p.text, truncated: p.truncated, omitted_paths: omitted })
        };

        untouched_prior.sort();
        Ok(AfterReport {
            changed_files: files,
            branch_before: before.branch.clone(),
            branch_after: now.branch.clone(),
            head_before: before.head.clone(),
            head_after: now.head.clone(),
            branch_changed,
            head_moved,
            history_diverged,
            untouched_prior_changes: untouched_prior,
            patch,
            notes,
        })
    }

    fn report_folder(&self, now: &RepoSnapshot) -> AfterReport {
        let before = &self.snapshot;
        let mut files = Vec::new();
        let all: BTreeSet<&String> = before.files.keys().chain(now.files.keys()).collect();
        for p in all {
            let (b, n) = (before.files.get(p), now.files.get(p));
            let kind = match (b, n) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Deleted,
                (Some(x), Some(y)) if x.fingerprint != y.fingerprint => ChangeKind::Modified,
                _ => continue,
            };
            files.push(FileChange {
                path: p.clone(),
                kind,
                additions: 0,
                deletions: 0,
                redacted: is_sensitive(p),
                had_prior_changes: false,
            });
        }
        AfterReport {
            changed_files: files,
            branch_before: None,
            branch_after: None,
            head_before: None,
            head_after: None,
            branch_changed: false,
            head_moved: false,
            history_diverged: false,
            untouched_prior_changes: Vec::new(),
            patch: None,
            notes: vec!["This folder is not a git repository, so no patch is available; files were compared by content.".to_string()],
        }
    }
}

// ───────────────────────────── change monitor ─────────────────────────────

/// Something changed that the task did not account for. Says nothing about *who* changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalSignal {
    /// The checked-out branch changed (`None` means a detached HEAD).
    BranchChanged { from: Option<String>, to: Option<String> },
    /// HEAD moved on the same branch without the task announcing a commit ([`ChangeMonitor::expect_head`]).
    HeadMoved { from: Option<String>, to: Option<String> },
    /// Files changed outside the task's declared scope and were not announced as the task's edits.
    ChangedOutsideScope(Vec<String>),
    /// A file that was already dirty when the task began changed, and the task did not announce an edit to it.
    PriorDirtyFileChanged(String),
    /// Files changed inside the scope (or the scope is unknown) that the task did not announce.
    UnattributedChange(Vec<String>),
}

/// Watches a running task's repository for changes the task did not account for.
///
/// Call [`note_engine_edit`](Self::note_engine_edit) **before** the task writes a file and
/// [`expect_head`](Self::expect_head) when the runtime itself approved a commit, then
/// [`poll`](Self::poll) periodically. Each change is reported once: after a signal the monitor's
/// expectations move to the new state.
#[derive(Debug)]
pub struct ChangeMonitor {
    root: PathBuf,
    expected_branch: Option<String>,
    expected_detached: bool,
    expected_head: Option<String>,
    scopes: Vec<String>,
    engine_paths: BTreeSet<String>,
    prior_dirty: BTreeSet<String>,
    last: BTreeMap<String, String>,
    cache: HashCache,
}

impl ChangeMonitor {
    /// A monitor starting from `baseline` with the task's declared `scopes` (project-relative paths;
    /// a trailing `/` marks a directory; empty means unknown).
    pub fn new(baseline: &Baseline, scopes: &[String]) -> Self {
        let snap = &baseline.snapshot;
        Self {
            root: baseline.project_root.clone(),
            expected_branch: snap.branch.clone(),
            expected_detached: snap.detached,
            expected_head: snap.head.clone(),
            scopes: scopes.iter().map(|s| normalize_rel(s)).filter(|s| !s.is_empty()).collect(),
            engine_paths: BTreeSet::new(),
            prior_dirty: snap.files.keys().filter(|&_| snap.is_git).cloned().collect(),
            last: snap.files.iter().map(|(p, s)| (p.clone(), s.fingerprint.clone())).collect(),
            cache: HashCache::default(),
        }
    }

    fn relative(&self, path: &str) -> String {
        let p = Path::new(path);
        let rel = p
            .strip_prefix(&self.root)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string());
        normalize_rel(&rel.replace('\\', "/")).trim_end_matches('/').to_string()
    }

    /// Announce that the task is about to change `path` (project-relative, or absolute inside the project).
    pub fn note_engine_edit(&mut self, path: &str) {
        let rel = self.relative(path);
        if !rel.is_empty() {
            self.engine_paths.insert(rel);
        }
    }

    /// The runtime approved and made a commit: this HEAD is expected.
    pub fn expect_head(&mut self, new_head: impl Into<String>) {
        self.expected_head = Some(new_head.into());
    }

    /// Everything announced so far.
    pub fn engine_paths(&self) -> Vec<String> {
        self.engine_paths.iter().cloned().collect()
    }

    fn in_scope(&self, path: &str) -> bool {
        self.scopes.is_empty() || self.scopes.iter().any(|s| paths_overlap(path, s))
    }

    /// Announced edits that fall outside the declared scope (the task's own undeclared changes).
    pub fn engine_edits_outside_scope(&self) -> Vec<String> {
        self.engine_paths.iter().filter(|p| !self.in_scope(p)).cloned().collect()
    }

    async fn diff_against_last(&mut self) -> Result<(RepoSnapshot, BTreeSet<String>), BaselineError> {
        let now = snapshot(&self.root, &mut self.cache).await?;
        let now_fp: BTreeMap<&String, &String> = now.files.iter().map(|(p, s)| (p, &s.fingerprint)).collect();
        let mut changed = BTreeSet::new();
        for (p, fp) in &now_fp {
            if self.last.get(*p) != Some(*fp) {
                changed.insert((*p).clone());
            }
        }
        for p in self.last.keys() {
            if !now_fp.contains_key(p) {
                changed.insert(p.clone());
            }
        }
        Ok((now, changed))
    }

    /// Look at the repository now and report what the task did not account for since the last call.
    pub async fn poll(&mut self) -> Result<Vec<ExternalSignal>, BaselineError> {
        let (now, changed) = self.diff_against_last().await?;
        let mut signals = Vec::new();

        if now.is_git {
            if now.branch != self.expected_branch || now.detached != self.expected_detached {
                signals.push(ExternalSignal::BranchChanged { from: self.expected_branch.clone(), to: now.branch.clone() });
                self.expected_branch = now.branch.clone();
                self.expected_detached = now.detached;
                self.expected_head = now.head.clone();
            } else if now.head != self.expected_head {
                signals.push(ExternalSignal::HeadMoved { from: self.expected_head.clone(), to: now.head.clone() });
                self.expected_head = now.head.clone();
            }
        }

        let mut outside = Vec::new();
        let mut unattributed = Vec::new();
        for p in &changed {
            if self.engine_paths.contains(p) {
                continue;
            }
            if self.prior_dirty.contains(p) {
                signals.push(ExternalSignal::PriorDirtyFileChanged(p.clone()));
            } else if !self.in_scope(p) {
                outside.push(p.clone());
            } else {
                unattributed.push(p.clone());
            }
        }
        if !outside.is_empty() {
            signals.push(ExternalSignal::ChangedOutsideScope(outside));
        }
        if !unattributed.is_empty() {
            signals.push(ExternalSignal::UnattributedChange(unattributed));
        }
        self.last = now.files.iter().map(|(p, s)| (p.clone(), s.fingerprint.clone())).collect();
        Ok(signals)
    }

    /// Treat every change since the last poll as the task's own. Call after a command the task ran
    /// (a build, `npm install`, a formatter) when you want whatever it touched attributed to the task.
    /// An outside edit made during that command window cannot be told apart. Returns the paths absorbed.
    pub async fn absorb_changes_as_engine(&mut self) -> Result<Vec<String>, BaselineError> {
        let (now, changed) = self.diff_against_last().await?;
        self.last = now.files.iter().map(|(p, s)| (p.clone(), s.fingerprint.clone())).collect();
        self.engine_paths.extend(changed.iter().cloned());
        Ok(changed.into_iter().collect())
    }
}
