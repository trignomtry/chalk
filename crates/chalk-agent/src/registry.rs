//! The project registry: what the agent *remembers* about the projects connected to it.
//!
//! **The registry is cached knowledge, never the source of truth.** The filesystem and Git are.
//! Every entry therefore carries a [`Freshness`] state saying how far it has been checked, and
//! every operation that matters (`refresh`, `verify_available`, `relocate_search`) reads the real
//! folder and the real repository again.
//!
//! # Identity
//!
//! A project is identified by what it *is*, not where it lives or what the folder is called: the
//! repository's root commit(s) plus its normalised remote. A non-git folder's identity is its
//! canonical path. Consequences:
//!
//! * a project that was moved or renamed is found again by identity ([`Registry::relocate_search`]);
//! * a *different* repository at the same path, or with the same folder name, is **never**
//!   attached silently: connecting is refused with a typed [`ConnectError`], availability checks
//!   report [`Availability::DifferentRepository`], and moving a project onto a different
//!   repository needs [`Registry::force_update_location`], which takes a [`LocalAuthority`] that
//!   only the CLI can create;
//! * discovery only ever looks inside folders the person authorised ([`AuthorizedRoots`]).
//!
//! The registry file is written atomically after every change. One agent process owns it.

use crate::detect::{self, Detected};
use crate::devdir::{DevDir, DevDirError};
use crate::freshness::{self, EvalInput, Evaluation, Observation, Presence};
use crate::git::{self, GitError};
use crate::policy::{AskInfo, AuthorizedRoots, LocalAuthority, Policy, TightenOutcome};
use crate::util::{display_path, home_dir, new_id, now_unix, sha256_hex};
use chalk_protocol::{
    Capability, DiscoveredProject, Freshness, GitInfo, GrantMode, Grants, ProjectReport, TaskKind, TaskState, VerifiedCommand,
    default_grants,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ───────────────────────────── identity ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityKind {
    Git,
    Folder,
}

/// What a project *is*. See the module documentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub kind: IdentityKind,
    /// First commit(s) of the history (empty for a repository without commits, and for folders).
    pub root_commits: Vec<String>,
    /// Normalised remote URL, credentials stripped.
    pub remote: Option<String>,
    /// Canonical path at the time of connecting (the whole identity for plain folders).
    pub canonical_path: String,
}

fn remotes_compatible(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

impl Identity {
    /// Probe the identity of the folder at `path`, which must be a git repository root or a plain
    /// folder.
    pub async fn probe(path: &Path) -> Result<Identity, GitError> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let canonical_path = canonical.to_string_lossy().into_owned();
        if git::is_repo(&canonical).await {
            let top = git::toplevel(&canonical).await?;
            if top == canonical {
                let root_commits = git::root_commits(&canonical).await?;
                let remote = git::remote_url(&canonical).await.unwrap_or(None);
                return Ok(Identity { kind: IdentityKind::Git, root_commits, remote, canonical_path });
            }
        }
        Ok(Identity { kind: IdentityKind::Folder, root_commits: Vec::new(), remote: None, canonical_path })
    }

    /// Strict: is `other` the *same repository* (for finding a moved project and for duplicate
    /// detection)? Git identities share a root commit and do not contradict each other's remote; a
    /// repository without commits can only be matched by an equal remote; plain folders match by path.
    pub fn matches(&self, other: &Identity) -> bool {
        match (self.kind, other.kind) {
            (IdentityKind::Git, IdentityKind::Git) => {
                if !self.root_commits.is_empty() && !other.root_commits.is_empty() {
                    self.root_commits.iter().any(|r| other.root_commits.contains(r)) && remotes_compatible(&self.remote, &other.remote)
                } else {
                    matches!((&self.remote, &other.remote), (Some(a), Some(b)) if a == b)
                }
            }
            (IdentityKind::Folder, IdentityKind::Folder) => self.canonical_path == other.canonical_path,
            _ => false,
        }
    }

    /// Lenient: does the repository at the *same path* still look like this project? A shared root
    /// commit is enough (the remote may have been renamed); a repository that had no commits yet, or
    /// a folder that became a repository, continues at the same path.
    pub fn continues(&self, now: &Identity) -> bool {
        match (self.kind, now.kind) {
            (IdentityKind::Git, IdentityKind::Git) => {
                self.root_commits.is_empty()
                    || now.root_commits.is_empty()
                    || self.root_commits.iter().any(|r| now.root_commits.contains(r))
            }
            (IdentityKind::Folder, IdentityKind::Folder) => true,
            (IdentityKind::Folder, IdentityKind::Git) => true,
            (IdentityKind::Git, IdentityKind::Folder) => false,
        }
    }
}

// ───────────────────────────── project ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityRecord {
    pub at: i64,
    pub text: String,
}

/// A reference to an earlier task in this project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRef {
    pub task_id: String,
    pub at: i64,
    pub kind: Option<TaskKind>,
    pub state: Option<TaskState>,
    /// One line on what the task did.
    pub summary: String,
}

/// Which list a verified command belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Build,
    Test,
}

/// One connected project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Stable id minted once (`prj_…`).
    pub id: String,
    pub name: String,
    /// Absolute path where the project currently lives.
    pub path: PathBuf,
    pub identity: Identity,
    pub description: String,
    pub language: Option<String>,
    pub framework: Option<String>,
    pub entry_points: Vec<String>,
    /// Detected candidates; `verified_at`/`last_ok` are set only by [`Registry::record_command_result`].
    pub build_commands: Vec<VerifiedCommand>,
    pub test_commands: Vec<VerifiedCommand>,
    /// Cached architecture summary (prose). See `summary_stale`.
    pub summary: Option<String>,
    /// The summary may be out of date (manifests, entry points or HEAD changed); it is not reported.
    pub summary_stale: bool,
    pub freshness: Freshness,
    pub freshness_note: Option<String>,
    pub grants: Grants,
    /// Last known git state (a cache).
    pub git: Option<GitInfo>,
    pub recent_activity: Vec<ActivityRecord>,
    pub previous_tasks: Vec<TaskRef>,
    /// What the cache was last built from (for the freshness state machine).
    pub last_observation: Option<Observation>,
    pub last_refreshed_at: Option<i64>,
    pub connected_at: i64,
    pub updated_at: i64,
    pub last_activity_at: Option<i64>,
}

impl Project {
    /// This project's permission table as a [`Policy`].
    pub fn policy(&self) -> Policy {
        Policy::new(self.grants.clone())
    }
}

const MAX_ACTIVITY: usize = 25;
const MAX_TASK_REFS: usize = 50;

/// What the cloud may see of a project: display path relative to home, no file contents, no secrets.
pub fn to_report(p: &Project) -> ProjectReport {
    ProjectReport {
        id: p.id.clone(),
        name: p.name.clone(),
        display_path: display_path(&p.path),
        description: p.description.clone(),
        language: p.language.clone(),
        framework: p.framework.clone(),
        git: p.git.clone(),
        freshness: p.freshness,
        freshness_note: p.freshness_note.clone(),
        entry_points: p.entry_points.clone(),
        build_commands: p.build_commands.clone(),
        test_commands: p.test_commands.clone(),
        summary: if p.summary_stale { None } else { p.summary.clone() },
        grants: p.grants.clone(),
        last_activity_at: p.last_activity_at,
        updated_at: p.updated_at,
    }
}

// ───────────────────────────── errors and outcomes ─────────────────────────────

/// Why a project could not be connected. Every variant is meant to be shown to the person.
#[derive(Debug)]
pub enum ConnectError {
    NotADirectory(PathBuf),
    /// The filesystem root or the home folder itself.
    TooBroad(PathBuf),
    /// The folder is inside a repository but is not its root.
    NotRepositoryRoot { path: PathBuf, toplevel: PathBuf },
    /// A project is already connected at this path but holds a different repository now.
    DifferentRepositoryAtPath { path: PathBuf, existing_id: String, existing_name: String },
    /// The same repository is already connected from another folder.
    SameRepositoryElsewhere {
        existing_id: String,
        existing_name: String,
        existing_path: PathBuf,
        /// The registered folder is currently missing: the project may simply have moved.
        existing_available: bool,
    },
    /// The candidate id is not from the latest discovery.
    UnknownCandidate(String),
    /// The candidate's folder is not (or no longer) inside an authorised root.
    NotAuthorized(PathBuf),
    Git(GitError),
    Store(RegistryError),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::NotADirectory(p) => write!(f, "{} is not an existing folder.", display_path(p)),
            ConnectError::TooBroad(p) => write!(f, "{} is too broad to be a project; choose the project's own folder.", display_path(p)),
            ConnectError::NotRepositoryRoot { path, toplevel } => write!(
                f,
                "{} is inside a git repository whose top folder is {}. Connect that folder instead.",
                display_path(path),
                display_path(toplevel)
            ),
            ConnectError::DifferentRepositoryAtPath { path, existing_name, .. } => write!(
                f,
                "{} is already connected as \"{existing_name}\", but the repository there is different now. Disconnect the old project first if this is intended.",
                display_path(path)
            ),
            ConnectError::SameRepositoryElsewhere { existing_name, existing_path, existing_available, .. } => {
                if *existing_available {
                    write!(
                        f,
                        "This repository is already connected as \"{existing_name}\" from {}. Connect it only once, or confirm you want a second copy.",
                        display_path(existing_path)
                    )
                } else {
                    write!(
                        f,
                        "This repository is already connected as \"{existing_name}\" from {}, which is missing. If the project moved, update its location instead of connecting it again.",
                        display_path(existing_path)
                    )
                }
            }
            ConnectError::UnknownCandidate(c) => write!(f, "'{c}' is not from the latest search for projects. Search again."),
            ConnectError::NotAuthorized(p) => write!(f, "{} is not inside a folder you authorised for finding projects.", display_path(p)),
            ConnectError::Git(e) => write!(f, "{e}"),
            ConnectError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ConnectError {}

impl From<RegistryError> for ConnectError {
    fn from(e: RegistryError) -> Self {
        ConnectError::Store(e)
    }
}

impl From<GitError> for ConnectError {
    fn from(e: GitError) -> Self {
        ConnectError::Git(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectOutcome {
    Connected { id: String },
    /// The same repository was already connected at this very path.
    AlreadyConnected { id: String },
}

impl ConnectOutcome {
    pub fn id(&self) -> &str {
        match self {
            ConnectOutcome::Connected { id } | ConnectOutcome::AlreadyConnected { id } => id,
        }
    }
}

/// Options for [`Registry::connect_with`].
#[derive(Debug, Clone, Default)]
pub struct ConnectOptions {
    /// Allow connecting a repository that is already connected from another folder (a second clone).
    pub allow_same_repository_elsewhere: bool,
}

/// Other registry failures.
#[derive(Debug)]
pub enum RegistryError {
    NotFound(String),
    Store(DevDirError),
    Git(GitError),
    NotADirectory(PathBuf),
    /// The folder at the new location is not this project's repository.
    IdentityMismatch { project: String, path: PathBuf, reason: String },
    /// Another connected project already lives there.
    PathInUse { path: PathBuf, project_id: String },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::NotFound(id) => write!(f, "no project '{id}' is connected"),
            RegistryError::Store(e) => write!(f, "{e}"),
            RegistryError::Git(e) => write!(f, "{e}"),
            RegistryError::NotADirectory(p) => write!(f, "{} is not an existing folder", display_path(p)),
            RegistryError::IdentityMismatch { project, path, reason } => {
                write!(f, "{} is not the repository of \"{project}\": {reason}", display_path(path))
            }
            RegistryError::PathInUse { path, project_id } => {
                write!(f, "{} is already connected as project {project_id}", display_path(path))
            }
        }
    }
}

impl std::error::Error for RegistryError {}

impl From<DevDirError> for RegistryError {
    fn from(e: DevDirError) -> Self {
        RegistryError::Store(e)
    }
}

impl From<GitError> for RegistryError {
    fn from(e: GitError) -> Self {
        RegistryError::Git(e)
    }
}

/// Result of [`Registry::verify_available`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Available,
    FolderMissing,
    NotADirectory,
    /// The project was a git repository and the folder no longer is (or is not its root).
    NotARepository,
    /// The folder holds a different repository now.
    DifferentRepository,
    /// The repository could not be read.
    Unreadable(String),
}

/// Result of [`Registry::refresh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    Refreshed {
        /// The cached summary was marked stale because HEAD or the branch moved.
        summary_invalidated: bool,
    },
    /// The project is unavailable; nothing was refreshed.
    Unavailable(Availability),
}

/// Result of [`Registry::relocate_search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocateOutcome {
    /// The folder is still where it should be; nothing to do.
    StillAvailable,
    /// Found by identity at a new location and re-pointed there.
    Relocated { new_path: PathBuf },
    /// Not found in the authorised folders; the project is marked `Unavailable`.
    NotFound,
    /// Several copies match; none was chosen.
    Ambiguous { candidates: Vec<PathBuf> },
}

// ───────────────────────────── discovery ─────────────────────────────

/// Caps for a discovery scan. Scans are depth-limited and bounded in entries and time.
#[derive(Debug, Clone)]
pub struct DiscoveryLimits {
    /// How many folders below a root to look (0 = the root itself only).
    pub max_depth: usize,
    /// Directory entries examined across all roots.
    pub max_entries: usize,
    pub max_candidates: usize,
    pub timeout: Duration,
}

impl Default for DiscoveryLimits {
    fn default() -> Self {
        Self { max_depth: 4, max_entries: 20_000, max_candidates: 200, timeout: Duration::from_secs(10) }
    }
}

/// Result of [`Registry::discover`].
#[derive(Debug, Clone, PartialEq)]
pub struct Discovery {
    pub candidates: Vec<DiscoveredProject>,
    /// A cap or the time limit stopped the scan early.
    pub truncated: bool,
    pub scanned_entries: usize,
}

/// Why discovery refused to run.
#[derive(Debug)]
pub enum DiscoveryError {
    /// No folder has been authorised yet.
    NoAuthorizedRoots,
    /// A requested folder is not inside an authorised root. Nothing was scanned.
    NotAuthorized(PathBuf),
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiscoveryError::NoAuthorizedRoots => f.write_str("No folders are authorised for finding projects yet."),
            DiscoveryError::NotAuthorized(p) => write!(f, "{} is not inside a folder you authorised, so it was not searched.", display_path(p)),
        }
    }
}

impl std::error::Error for DiscoveryError {}

/// Folders that never contain projects the person cares about (and are huge).
const SKIP_DIRS: &[&str] = &["Library", "Applications", "AppData", "Pictures", "Music", "Movies", "Videos", "System Volume Information", "$RECYCLE.BIN"];

/// Find git repositories under `roots` without descending into them, hidden folders, symbolic
/// links or noise folders. Returns `(repo paths, entries examined, truncated)`.
fn find_repos(roots: &[PathBuf], limits: &DiscoveryLimits) -> (Vec<PathBuf>, usize, bool) {
    let start = Instant::now();
    let mut repos: Vec<PathBuf> = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    'roots: for root in roots {
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            if start.elapsed() > limits.timeout || scanned >= limits.max_entries || repos.len() >= limits.max_candidates {
                truncated = true;
                break 'roots;
            }
            if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
                repos.push(dir);
                continue;
            }
            if depth >= limits.max_depth {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            let mut subdirs: Vec<PathBuf> = Vec::new();
            for e in rd.flatten() {
                scanned += 1;
                let Ok(ft) = e.file_type() else { continue };
                if !ft.is_dir() {
                    continue; // files and symbolic links are never followed
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.')
                    || crate::index::is_noise_dir(&name)
                    || SKIP_DIRS.contains(&name.as_str())
                    || name.ends_with(".app")
                    || name.ends_with(".photoslibrary")
                {
                    continue;
                }
                subdirs.push(e.path());
            }
            subdirs.sort();
            for s in subdirs.into_iter().rev() {
                stack.push((s, depth + 1));
            }
        }
    }
    repos.sort();
    repos.dedup();
    (repos, scanned, truncated)
}

// ───────────────────────────── registry ─────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    projects: BTreeMap<String, Project>,
}

/// The persisted set of connected projects. See the module documentation.
#[derive(Debug)]
pub struct Registry {
    dev: DevDir,
    projects: BTreeMap<String, Project>,
    /// Candidate id to path, from the latest discovery only.
    candidates: HashMap<String, PathBuf>,
    ttl_secs: i64,
    reset_reason: Option<String>,
}

impl Registry {
    /// Load `registry.json`. A corrupt file is moved aside (`registry.json.corrupt-<time>`) and the
    /// registry starts empty; nothing in it was the source of truth, and projects can be reconnected.
    pub fn open(dev: &DevDir) -> Result<Registry, RegistryError> {
        let path = dev.registry_path();
        let mut reset_reason = None;
        let projects = match crate::devdir::read_json::<RegistryFile>(&path) {
            Ok(Some(f)) => f.projects,
            Ok(None) => BTreeMap::new(),
            Err(DevDirError::Json { source, .. }) => {
                let aside = path.with_file_name(format!("registry.json.corrupt-{}", now_unix()));
                let _ = std::fs::rename(&path, &aside);
                reset_reason = Some(format!("registry.json was unreadable ({source}); it was kept as {}", aside.display()));
                BTreeMap::new()
            }
            Err(e) => return Err(e.into()),
        };
        let ttl = dev.load_config().map(|c| c.freshness_ttl_secs).unwrap_or(freshness::DEFAULT_TTL_SECS);
        Ok(Registry { dev: dev.clone(), projects, candidates: HashMap::new(), ttl_secs: ttl, reset_reason })
    }

    /// Set when [`open`](Self::open) had to discard an unreadable registry file.
    pub fn was_reset(&self) -> Option<&str> {
        self.reset_reason.as_deref()
    }

    pub fn set_ttl_secs(&mut self, secs: i64) {
        self.ttl_secs = secs;
    }

    pub fn save(&self) -> Result<(), RegistryError> {
        let file = RegistryFile { version: 1, projects: self.projects.clone() };
        crate::devdir::write_json_atomic(&self.dev.registry_path(), &file)?;
        Ok(())
    }

    // ── queries ──

    /// All projects, ordered by name then id.
    pub fn list(&self) -> Vec<&Project> {
        let mut v: Vec<&Project> = self.projects.values().collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
        v
    }

    pub fn get(&self, id: &str) -> Option<&Project> {
        self.projects.get(id)
    }

    pub fn len(&self) -> usize {
        self.projects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.projects.is_empty()
    }

    /// The project registered at exactly this path (compared canonically).
    pub fn find_by_path(&self, path: &Path) -> Option<&Project> {
        let c = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.projects.values().find(|p| p.path == c || p.path == path)
    }

    pub fn report(&self, id: &str) -> Option<ProjectReport> {
        self.projects.get(id).map(to_report)
    }

    /// Reports for every project (for `Hello`).
    pub fn reports(&self) -> Vec<ProjectReport> {
        self.list().into_iter().map(to_report).collect()
    }

    fn project_mut(&mut self, id: &str) -> Result<&mut Project, RegistryError> {
        self.projects.get_mut(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))
    }

    fn touch(p: &mut Project) {
        p.updated_at = now_unix();
    }

    // ── connect ──

    /// Connect the project at `path` (manual connect).
    pub async fn connect(&mut self, path: &Path) -> Result<ConnectOutcome, ConnectError> {
        self.connect_with(path, ConnectOptions::default()).await
    }

    /// [`connect`](Self::connect) with options. Refuses, with a typed error, to attach a different
    /// repository to a path that already has a project, or the same repository a second time.
    pub async fn connect_with(&mut self, path: &Path, options: ConnectOptions) -> Result<ConnectOutcome, ConnectError> {
        let canonical = std::fs::canonicalize(path).map_err(|_| ConnectError::NotADirectory(path.to_path_buf()))?;
        if !canonical.is_dir() {
            return Err(ConnectError::NotADirectory(canonical));
        }
        if canonical.parent().is_none() || home_dir().and_then(|h| std::fs::canonicalize(h).ok()).as_deref() == Some(canonical.as_path()) {
            return Err(ConnectError::TooBroad(canonical));
        }
        if git::is_repo(&canonical).await {
            let top = git::toplevel(&canonical).await?;
            if top != canonical {
                return Err(ConnectError::NotRepositoryRoot { path: canonical, toplevel: top });
            }
        }
        let identity = Identity::probe(&canonical).await?;

        if let Some(existing) = self.projects.values().find(|p| p.path == canonical) {
            return if existing.identity.continues(&identity) {
                Ok(ConnectOutcome::AlreadyConnected { id: existing.id.clone() })
            } else {
                Err(ConnectError::DifferentRepositoryAtPath {
                    path: canonical,
                    existing_id: existing.id.clone(),
                    existing_name: existing.name.clone(),
                })
            };
        }
        if !options.allow_same_repository_elsewhere
            && let Some(existing) = self.projects.values().find(|p| p.identity.matches(&identity) && identity.kind == IdentityKind::Git) {
                return Err(ConnectError::SameRepositoryElsewhere {
                    existing_id: existing.id.clone(),
                    existing_name: existing.name.clone(),
                    existing_path: existing.path.clone(),
                    existing_available: existing.path.is_dir(),
                });
            }

        let name = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".to_string());
        let now = now_unix();
        let id = new_id("prj");
        let project = Project {
            id: id.clone(),
            name,
            path: canonical,
            identity,
            description: String::new(),
            language: None,
            framework: None,
            entry_points: Vec::new(),
            build_commands: Vec::new(),
            test_commands: Vec::new(),
            summary: None,
            summary_stale: false,
            freshness: Freshness::Stale,
            freshness_note: Some("Not checked against the repository yet.".to_string()),
            grants: default_grants(),
            git: None,
            recent_activity: vec![ActivityRecord { at: now, text: "Connected to Chalk".to_string() }],
            previous_tasks: Vec::new(),
            last_observation: None,
            last_refreshed_at: None,
            connected_at: now,
            updated_at: now,
            last_activity_at: None,
        };
        self.projects.insert(id.clone(), project);
        self.save()?;
        // Fill in what the manifests and git say; a failure here leaves the project Stale/NeedsAttention.
        let _ = self.refresh(&id).await;
        Ok(ConnectOutcome::Connected { id })
    }

    /// Connect a candidate from the latest [`discover`](Self::discover). The candidate's folder must
    /// still be inside an authorised root.
    pub async fn connect_candidate(&mut self, candidate_id: &str, authorized: &AuthorizedRoots) -> Result<ConnectOutcome, ConnectError> {
        let path = self.candidates.get(candidate_id).cloned().ok_or_else(|| ConnectError::UnknownCandidate(candidate_id.to_string()))?;
        if !authorized.contains(&path) {
            return Err(ConnectError::NotAuthorized(path));
        }
        self.connect(&path).await
    }

    /// Re-point an unavailable project at a candidate from the latest discovery (identity must match).
    pub async fn relocate_to_candidate(&mut self, project_id: &str, candidate_id: &str, authorized: &AuthorizedRoots) -> Result<(), ConnectError> {
        let path = self.candidates.get(candidate_id).cloned().ok_or_else(|| ConnectError::UnknownCandidate(candidate_id.to_string()))?;
        if !authorized.contains(&path) {
            return Err(ConnectError::NotAuthorized(path));
        }
        self.update_location(project_id, &path).await.map_err(ConnectError::Store)
    }

    // ── discovery ──

    /// Search the authorised roots for git repositories. `roots` selects a subset (each must be
    /// inside an authorised root, otherwise nothing is scanned); empty means all authorised roots.
    /// The whole filesystem is never scanned.
    pub async fn discover(
        &mut self,
        authorized: &AuthorizedRoots,
        roots: &[PathBuf],
        limits: &DiscoveryLimits,
    ) -> Result<Discovery, DiscoveryError> {
        if authorized.is_empty() {
            return Err(DiscoveryError::NoAuthorizedRoots);
        }
        let scan_roots: Vec<PathBuf> = if roots.is_empty() {
            authorized.roots().to_vec()
        } else {
            let mut out = Vec::new();
            for r in roots {
                if !authorized.contains(r) {
                    return Err(DiscoveryError::NotAuthorized(r.clone()));
                }
                out.push(std::fs::canonicalize(r).unwrap_or_else(|_| r.clone()));
            }
            out
        };
        let limits2 = limits.clone();
        let (repos, scanned, truncated) = tokio::task::spawn_blocking(move || find_repos(&scan_roots, &limits2))
            .await
            .unwrap_or_default();

        let registered: Vec<PathBuf> = self.projects.values().map(|p| p.path.clone()).collect();
        let unavailable: Vec<(String, Identity)> = self
            .projects
            .values()
            .filter(|p| p.freshness == Freshness::Unavailable || !p.path.is_dir())
            .map(|p| (p.id.clone(), p.identity.clone()))
            .collect();
        let repos: Vec<PathBuf> = repos.into_iter().filter(|r| !registered.contains(r)).collect();

        let mut candidates: Vec<DiscoveredProject> = Vec::new();
        let mut map: HashMap<String, PathBuf> = HashMap::new();
        for chunk in repos.chunks(8) {
            let mut set = tokio::task::JoinSet::new();
            for repo in chunk {
                let repo = repo.clone();
                let want_identity = !unavailable.is_empty();
                set.spawn(async move {
                    let remote = git::remote_url(&repo).await.unwrap_or(None);
                    let r2 = repo.clone();
                    let language = tokio::task::spawn_blocking(move || detect::detect_project(&r2).language).await.unwrap_or(None);
                    let identity = if want_identity { Identity::probe(&repo).await.ok() } else { None };
                    (repo, remote, language, identity)
                });
            }
            while let Some(done) = set.join_next().await {
                let Ok((repo, remote, language, identity)) = done else { continue };
                let matches_project = identity.as_ref().and_then(|probed| {
                    unavailable.iter().find(|(_, stored)| stored.matches(probed)).map(|(id, _)| id.clone())
                });
                let candidate_id = format!("cand_{}", &sha256_hex(repo.to_string_lossy().as_bytes())[..12]);
                map.insert(candidate_id.clone(), repo.clone());
                candidates.push(DiscoveredProject {
                    candidate_id,
                    name: repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    display_path: display_path(&repo),
                    remote,
                    language,
                    matches_project,
                });
            }
        }
        candidates.sort_by(|a, b| a.display_path.cmp(&b.display_path));
        self.candidates = map;
        Ok(Discovery { candidates, truncated, scanned_entries: scanned })
    }

    /// The folder behind a candidate id from the latest discovery.
    pub fn candidate_path(&self, candidate_id: &str) -> Option<&Path> {
        self.candidates.get(candidate_id).map(PathBuf::as_path)
    }

    // ── location ──

    /// Point `id` at `new_path`, which must hold the *same repository* ([`Identity::matches`]).
    /// A different repository is refused; only [`force_update_location`](Self::force_update_location)
    /// can override that.
    pub async fn update_location(&mut self, id: &str, new_path: &Path) -> Result<(), RegistryError> {
        self.relocate(id, new_path, None).await
    }

    /// Point `id` at `new_path` even if it holds a different repository. Local only.
    pub async fn force_update_location(&mut self, id: &str, new_path: &Path, authority: LocalAuthority) -> Result<(), RegistryError> {
        self.relocate(id, new_path, Some(authority)).await
    }

    async fn relocate(&mut self, id: &str, new_path: &Path, force: Option<LocalAuthority>) -> Result<(), RegistryError> {
        let stored = self.get(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?.clone();
        let canonical = std::fs::canonicalize(new_path).map_err(|_| RegistryError::NotADirectory(new_path.to_path_buf()))?;
        if !canonical.is_dir() {
            return Err(RegistryError::NotADirectory(canonical));
        }
        if let Some(other) = self.projects.values().find(|p| p.path == canonical && p.id != id) {
            return Err(RegistryError::PathInUse { path: canonical, project_id: other.id.clone() });
        }
        let probed = Identity::probe(&canonical).await?;
        if force.is_none() && !stored.identity.matches(&probed) {
            let reason = match (stored.identity.kind, probed.kind) {
                (IdentityKind::Git, IdentityKind::Git) => "it is a different repository (its first commit differs).".to_string(),
                (IdentityKind::Git, IdentityKind::Folder) => "it is not a git repository.".to_string(),
                (IdentityKind::Folder, _) => "a folder without git can only be identified by where it is, so it cannot be moved automatically.".to_string(),
            };
            return Err(RegistryError::IdentityMismatch { project: stored.name.clone(), path: canonical, reason });
        }
        let forced = force.is_some() && !stored.identity.matches(&probed);
        let p = self.project_mut(id)?;
        p.path = canonical.clone();
        p.identity = probed;
        p.freshness = Freshness::Stale;
        p.freshness_note = Some("The project moved; refresh before relying on what was remembered.".to_string());
        p.last_observation = None;
        p.last_refreshed_at = None;
        p.summary_stale = p.summary.is_some();
        p.recent_activity.push(ActivityRecord {
            at: now_unix(),
            text: if forced { format!("Re-pointed to {} (different repository, confirmed locally)", display_path(&canonical)) } else { format!("Moved to {}", display_path(&canonical)) },
        });
        trim(&mut p.recent_activity, MAX_ACTIVITY);
        Self::touch(p);
        self.save()
    }

    /// Forget a project. Returns what was removed. Files on disk are never touched.
    pub fn disconnect(&mut self, id: &str) -> Result<Project, RegistryError> {
        let p = self.projects.remove(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?;
        self.save()?;
        Ok(p)
    }

    // ── availability, refresh, freshness ──

    /// Check that the folder exists and still holds the same repository. Updates the project's
    /// freshness (`Unavailable`, or `Stale` when a missing folder came back). A *different*
    /// repository at the same path is never attached.
    pub async fn verify_available(&mut self, id: &str) -> Result<Availability, RegistryError> {
        let project = self.get(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?.clone();
        let outcome = self.probe_availability(&project).await;
        let name = project.name.clone();
        let p = self.project_mut(id)?;
        let mut changed = false;
        match &outcome {
            (Availability::Available, probed) => {
                if let Some(now) = probed
                    && &p.identity != now {
                        p.identity = now.clone();
                        changed = true;
                    }
                if p.freshness == Freshness::Unavailable {
                    p.freshness = Freshness::Stale;
                    p.freshness_note = Some("The folder is back; refresh before relying on what was remembered.".to_string());
                    p.last_observation = None;
                    changed = true;
                }
            }
            (other, _) => {
                let note = match other {
                    Availability::FolderMissing => format!("The folder for \"{name}\" is gone. Reconnect it from where it moved to."),
                    Availability::NotADirectory => format!("\"{name}\" is no longer a folder. Reconnect it."),
                    Availability::NotARepository => format!("\"{name}\" is no longer a git repository. Reconnect it."),
                    Availability::DifferentRepository => format!("The folder for \"{name}\" now holds a different repository. Reconnect the right folder."),
                    Availability::Unreadable(why) => format!("\"{name}\" could not be read: {why}"),
                    Availability::Available => unreachable!(),
                };
                let state = if matches!(other, Availability::Unreadable(_)) { Freshness::NeedsAttention } else { Freshness::Unavailable };
                if p.freshness != state || p.freshness_note.as_deref() != Some(note.as_str()) {
                    p.freshness = state;
                    p.freshness_note = Some(note);
                    changed = true;
                }
            }
        }
        if changed {
            Self::touch(p);
            self.save()?;
        }
        Ok(outcome.0)
    }

    async fn probe_availability(&self, project: &Project) -> (Availability, Option<Identity>) {
        let meta = match std::fs::metadata(&project.path) {
            Ok(m) => m,
            Err(_) => return (Availability::FolderMissing, None),
        };
        if !meta.is_dir() {
            return (Availability::NotADirectory, None);
        }
        let probed = match Identity::probe(&project.path).await {
            Ok(i) => i,
            Err(e) => return (Availability::Unreadable(e.to_string()), None),
        };
        if project.identity.kind == IdentityKind::Git && probed.kind != IdentityKind::Git {
            return (Availability::NotARepository, None);
        }
        if !project.identity.continues(&probed) {
            return (Availability::DifferentRepository, None);
        }
        // Keep what we learned (extra root commits, a renamed or newly added remote).
        let mut updated = project.identity.clone();
        if probed.kind == IdentityKind::Git {
            updated.kind = IdentityKind::Git;
            updated.root_commits = probed.root_commits;
            updated.remote = probed.remote.or(updated.remote);
        }
        updated.canonical_path = probed.canonical_path;
        (Availability::Available, Some(updated))
    }

    /// Re-read the folder and repository: availability, language, framework, entry points, commands,
    /// git state. Commands that did not change keep their verification record. The cached summary is
    /// marked stale when HEAD or the branch moved since the last refresh.
    pub async fn refresh(&mut self, id: &str) -> Result<RefreshOutcome, RegistryError> {
        {
            let p = self.project_mut(id)?;
            p.freshness = Freshness::Refreshing;
            p.freshness_note = Some("Refreshing what Chalk knows about this project.".to_string());
        }
        let availability = self.verify_available(id).await?;
        if availability != Availability::Available {
            return Ok(RefreshOutcome::Unavailable(availability));
        }
        let project = self.get(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?.clone();
        let path = project.path.clone();
        let is_git = project.identity.kind == IdentityKind::Git;
        let detect_path = path.clone();
        let detected: Detected = tokio::task::spawn_blocking(move || detect::detect_project(&detect_path)).await.unwrap_or_default();
        let observed: Result<(Observation, Option<GitInfo>), GitError> = if is_git {
            match (Observation::capture(&path).await, git::git_info(&path).await) {
                (Ok(o), Ok(g)) => Ok((o, Some(g))),
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        } else {
            Ok((Observation::capture_folder(&path).await, None))
        };
        let p = self.project_mut(id)?;
        match observed {
            Err(e) => {
                p.freshness = Freshness::NeedsAttention;
                p.freshness_note = Some(format!("The last refresh failed: {e}"));
                Self::touch(p);
                self.save()?;
                Err(RegistryError::Git(e))
            }
            Ok((obs, info)) => {
                let moved = p
                    .last_observation
                    .as_ref()
                    .map(|prev| prev.head != obs.head || prev.branch != obs.branch)
                    .unwrap_or(false);
                p.description = detected.description;
                p.language = detected.language;
                p.framework = detected.framework;
                p.entry_points = detected.entry_points;
                p.build_commands = merge_commands(&p.build_commands, &detected.build_commands);
                p.test_commands = merge_commands(&p.test_commands, &detected.test_commands);
                p.git = info;
                let invalidated = moved && p.summary.is_some() && !p.summary_stale;
                if moved && p.summary.is_some() {
                    p.summary_stale = true;
                }
                p.last_observation = Some(obs);
                p.last_refreshed_at = Some(now_unix());
                p.freshness = Freshness::Current;
                p.freshness_note = Some("Refreshed just now.".to_string());
                Self::touch(p);
                self.save()?;
                Ok(RefreshOutcome::Refreshed { summary_invalidated: invalidated })
            }
        }
    }

    /// Observe the project now and update its freshness state (`Current`, `ChangesDetected`,
    /// `Stale`, `Unavailable`, `NeedsAttention`). Cheap: one `git status` and a few `stat` calls.
    pub async fn check_freshness(&mut self, id: &str) -> Result<Evaluation, RegistryError> {
        let project = self.get(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?.clone();
        let (presence, now_obs) = self.cheap_probe(&project).await;
        let age = project.last_refreshed_at.map(|t| now_unix() - t).unwrap_or(i64::MAX / 2);
        let evaluation = freshness::evaluate(&EvalInput {
            current: project.freshness,
            prev: project.last_observation.as_ref(),
            now: now_obs.as_ref(),
            age_secs: age,
            presence,
            refreshing: false,
            ttl_secs: self.ttl_secs,
        });
        let p = self.project_mut(id)?;
        let mut changed = false;
        if p.freshness != evaluation.state || p.freshness_note.as_deref() != Some(evaluation.note.as_str()) {
            if p.freshness == Freshness::Unavailable && evaluation.state != Freshness::Unavailable {
                p.last_observation = None; // nothing cached can be trusted until a refresh
            }
            p.freshness = evaluation.state;
            p.freshness_note = Some(evaluation.note.clone());
            changed = true;
        }
        if let (Some(git), Some(obs)) = (p.git.as_mut(), now_obs.as_ref()) {
            let dirty = obs.dirty_count > 0;
            if git.branch != obs.branch || git.head != obs.head || git.dirty != dirty || git.changed_files != obs.dirty_count {
                git.branch = obs.branch.clone();
                git.head = obs.head.clone();
                git.dirty = dirty;
                git.changed_files = obs.dirty_count;
                changed = true;
            }
        }
        if changed {
            Self::touch(p);
            self.save()?;
        }
        Ok(evaluation)
    }

    async fn cheap_probe(&self, project: &Project) -> (Presence, Option<Observation>) {
        match std::fs::metadata(&project.path) {
            Ok(m) if m.is_dir() => {}
            _ => return (Presence::FolderMissing, None),
        }
        if project.identity.kind == IdentityKind::Git {
            if !git::is_repo(&project.path).await {
                return (Presence::IdentityChanged(format!("\"{}\" is no longer a git repository.", project.name)), None);
            }
            if let Some(root) = project.identity.root_commits.first()
                && !git::commit_exists(&project.path, root).await {
                    return (
                        Presence::IdentityChanged(format!("The folder for \"{}\" now holds a different repository.", project.name)),
                        None,
                    );
                }
            match Observation::capture(&project.path).await {
                Ok(o) => (Presence::Present, Some(o)),
                Err(e) => (Presence::Unreadable(e.to_string()), None),
            }
        } else {
            (Presence::Present, Some(Observation::capture_folder(&project.path).await))
        }
    }

    /// Search the authorised roots for the repository with this project's identity (after a move
    /// or rename). Only runs when the project is not available at its recorded path. A single match
    /// is adopted; none marks the project `Unavailable` with a note asking the person to
    /// reconnect; several matches are reported without choosing.
    pub async fn relocate_search(&mut self, id: &str, authorized: &AuthorizedRoots) -> Result<RelocateOutcome, RegistryError> {
        if self.verify_available(id).await? == Availability::Available {
            return Ok(RelocateOutcome::StillAvailable);
        }
        let project = self.get(id).ok_or_else(|| RegistryError::NotFound(id.to_string()))?.clone();
        let reconnect_note = format!(
            "Chalk could not find \"{}\" in the folders you authorised. Reconnect it from its new location, or authorise the folder it moved to.",
            project.name
        );
        if project.identity.kind != IdentityKind::Git || authorized.is_empty() {
            let p = self.project_mut(id)?;
            p.freshness = Freshness::Unavailable;
            p.freshness_note = Some(reconnect_note);
            Self::touch(p);
            self.save()?;
            return Ok(RelocateOutcome::NotFound);
        }
        let limits = DiscoveryLimits::default();
        let roots = authorized.roots().to_vec();
        let (repos, _, _) = tokio::task::spawn_blocking(move || find_repos(&roots, &limits)).await.unwrap_or_default();
        let taken: Vec<PathBuf> = self.projects.values().filter(|p| p.id != id).map(|p| p.path.clone()).collect();
        let repos: Vec<PathBuf> = repos.into_iter().filter(|r| !taken.contains(r) && r != &project.path).collect();

        let first_root = project.identity.root_commits.first().cloned();
        let mut matches: Vec<PathBuf> = Vec::new();
        for chunk in repos.chunks(8) {
            let mut set = tokio::task::JoinSet::new();
            for repo in chunk {
                let repo = repo.clone();
                let stored = project.identity.clone();
                let first_root = first_root.clone();
                set.spawn(async move {
                    // Cheap pre-filter: the repository must contain the project's first commit.
                    if let Some(root) = &first_root
                        && !git::commit_exists(&repo, root).await {
                            return None;
                        }
                    let probed = Identity::probe(&repo).await.ok()?;
                    stored.matches(&probed).then_some(repo)
                });
            }
            while let Some(done) = set.join_next().await {
                if let Ok(Some(repo)) = done {
                    matches.push(repo);
                }
            }
        }
        matches.sort();
        match matches.len() {
            0 => {
                let p = self.project_mut(id)?;
                p.freshness = Freshness::Unavailable;
                p.freshness_note = Some(reconnect_note);
                Self::touch(p);
                self.save()?;
                Ok(RelocateOutcome::NotFound)
            }
            1 => {
                let new_path = matches.remove(0);
                self.update_location(id, &new_path).await?;
                Ok(RelocateOutcome::Relocated { new_path })
            }
            _ => {
                let p = self.project_mut(id)?;
                p.freshness = Freshness::NeedsAttention;
                p.freshness_note = Some(format!(
                    "\"{}\" matches {} folders; connect the one you want to use.",
                    project.name,
                    matches.len()
                ));
                Self::touch(p);
                self.save()?;
                Ok(RelocateOutcome::Ambiguous { candidates: matches })
            }
        }
    }

    // ── command verification, summary, activity ──

    /// Record that the runner **really ran** `command`. Sets `verified_at` and `last_ok`; this is the
    /// only way those fields are ever set. A command not seen before is added to the list for `kind`.
    /// Returns whether the command was already known.
    pub fn record_command_result(&mut self, id: &str, kind: CommandKind, command: &str, ok: bool) -> Result<bool, RegistryError> {
        let p = self.project_mut(id)?;
        let list = match kind {
            CommandKind::Build => &mut p.build_commands,
            CommandKind::Test => &mut p.test_commands,
        };
        let command = command.trim();
        let now = now_unix();
        let known = if let Some(c) = list.iter_mut().find(|c| c.command == command) {
            c.verified_at = Some(now);
            c.last_ok = Some(ok);
            true
        } else {
            list.push(VerifiedCommand {
                label: match kind {
                    CommandKind::Build => "Build".to_string(),
                    CommandKind::Test => "Test".to_string(),
                },
                command: command.to_string(),
                verified_at: Some(now),
                last_ok: Some(ok),
            });
            false
        };
        Self::touch(p);
        self.save()?;
        Ok(known)
    }

    /// Store a fresh architecture summary (prose written by the engine or the agent).
    pub fn set_summary(&mut self, id: &str, text: &str) -> Result<(), RegistryError> {
        let p = self.project_mut(id)?;
        p.summary = Some(text.trim().to_string());
        p.summary_stale = false;
        Self::touch(p);
        self.save()
    }

    /// Mark the cached summary as possibly out of date (a manifest or entry point changed).
    pub fn invalidate_summary(&mut self, id: &str, reason: &str) -> Result<(), RegistryError> {
        let p = self.project_mut(id)?;
        if p.summary.is_some() && !p.summary_stale {
            p.summary_stale = true;
            p.recent_activity.push(ActivityRecord { at: now_unix(), text: format!("Summary marked out of date: {reason}") });
            trim(&mut p.recent_activity, MAX_ACTIVITY);
            Self::touch(p);
            self.save()?;
        }
        Ok(())
    }

    /// Apply a file-index update: invalidates the summary when a manifest or entry point changed.
    pub fn apply_index_update(&mut self, id: &str, update: &crate::index::IndexUpdate) -> Result<bool, RegistryError> {
        if update.invalidates_summary() {
            let reason = format!("{} changed", update.summary_relevant.join(", "));
            self.invalidate_summary(id, &reason)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn record_activity(&mut self, id: &str, text: &str) -> Result<(), RegistryError> {
        let p = self.project_mut(id)?;
        let now = now_unix();
        p.recent_activity.push(ActivityRecord { at: now, text: text.to_string() });
        trim(&mut p.recent_activity, MAX_ACTIVITY);
        p.last_activity_at = Some(now);
        Self::touch(p);
        self.save()
    }

    pub fn record_task(&mut self, id: &str, task: TaskRef) -> Result<(), RegistryError> {
        let p = self.project_mut(id)?;
        p.last_activity_at = Some(task.at);
        p.previous_tasks.retain(|t| t.task_id != task.task_id);
        p.previous_tasks.push(task);
        trim(&mut p.previous_tasks, MAX_TASK_REFS);
        Self::touch(p);
        self.save()
    }

    // ── grants ──

    /// A project's policy (grants), if it exists.
    pub fn policy(&self, id: &str) -> Option<Policy> {
        self.projects.get(id).map(Project::policy)
    }

    /// Apply a `SetGrant` from the cloud: only `Ask`/`Deny`, never loosening.
    pub fn tighten_grant(&mut self, id: &str, capability: Capability, mode: GrantMode) -> Result<TightenOutcome, RegistryError> {
        let p = self.project_mut(id)?;
        let mut policy = p.policy();
        let outcome = policy.tighten(capability, mode);
        if matches!(outcome, TightenOutcome::Applied { .. }) {
            p.grants = policy.into_grants();
            Self::touch(p);
            self.save()?;
        }
        Ok(outcome)
    }

    /// Change a grant on this computer (may widen). Local only.
    pub fn set_grant_local(&mut self, id: &str, capability: Capability, mode: GrantMode, authority: LocalAuthority) -> Result<(), RegistryError> {
        let p = self.project_mut(id)?;
        let mut policy = p.policy();
        policy.set_local(capability, mode, authority);
        p.grants = policy.into_grants();
        Self::touch(p);
        self.save()
    }

    /// Honour `Decision::ApproveAlways` for an approval (see [`Policy::remember`]). Returns whether a
    /// grant changed.
    pub fn remember_approval(&mut self, id: &str, ask: &AskInfo) -> Result<bool, RegistryError> {
        let p = self.project_mut(id)?;
        let mut policy = p.policy();
        let changed = policy.remember(ask);
        if changed {
            p.grants = policy.into_grants();
            Self::touch(p);
            self.save()?;
        }
        Ok(changed)
    }
}

fn trim<T>(v: &mut Vec<T>, max: usize) {
    if v.len() > max {
        let extra = v.len() - max;
        v.drain(..extra);
    }
}

/// Merge freshly detected commands with the stored ones: a command that is unchanged keeps its
/// `verified_at`/`last_ok`; new ones start unverified; commands the runner verified that are no
/// longer detected stay (they were proven to work).
fn merge_commands(old: &[VerifiedCommand], detected: &[detect::DetectedCommand]) -> Vec<VerifiedCommand> {
    let mut out: Vec<VerifiedCommand> = Vec::new();
    for d in detected {
        match old.iter().find(|o| o.command == d.command) {
            Some(o) => out.push(VerifiedCommand { label: d.label.clone(), ..o.clone() }),
            None => out.push(VerifiedCommand { label: d.label.clone(), command: d.command.clone(), verified_at: None, last_ok: None }),
        }
    }
    for o in old {
        if o.verified_at.is_some() && !out.iter().any(|c| c.command == o.command) {
            out.push(o.clone());
        }
    }
    out
}
