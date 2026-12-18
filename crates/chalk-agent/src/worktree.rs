//! Lightweight git worktrees for editing tasks.
//!
//! A task that changes files no longer works directly in the person's checked-out folder. Chalk
//! creates a linked worktree under `./.chalk-worktrees/<task_id>` (the same repository objects, no
//! second clone), mirrors the person's uncommitted work into it, and lets the coding engine work
//! there. When the task is done its changes are applied back to the real working tree.
//!
//! * **Nothing is locked for the duration.** Two tasks can work on the same project (even the same
//!   files): each has its own worktree.
//! * **Applying is serialised.** One worktree is merged into the project at a time, in the order
//!   tasks finish. `git apply` is tried first; when the project has moved on, a three-way merge is
//!   tried; when that conflicts, the runner asks a coding agent to reconcile the files.
//! * **The person's own uncommitted edits are never thrown away.** The original index is backed up
//!   and restored around a three-way apply, so nothing is silently staged or unstaged. If a file
//!   the task touched is already dirty, that file is handed to the reconciliation agent instead of
//!   being overwritten.
//! * **Worktrees never appear in `git status`.** `.chalk-worktrees/` is added to the repository's
//!   local exclude file (not a tracked `.gitignore`).
//!
//! The module uses the `git` CLI for the same reason [`crate::git`] does: behaviour matches what
//! the person sees when they run git themselves. Hooks and external diff drivers are disabled.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::devdir::create_dir_private;
use crate::git::{self, ChangeClass};

/// Folder (inside the project) that holds the linked worktrees.
pub const DIR: &str = ".chalk-worktrees";
/// Largest patch Chalk will apply in one go.
const MAX_PATCH: usize = 32 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug)]
pub enum WorktreeError {
    /// The folder is not a git repository with a commit, or git refused the operation.
    Git(String),
    Io(String),
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorktreeError::Git(m) | WorktreeError::Io(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for WorktreeError {}

impl From<std::io::Error> for WorktreeError {
    fn from(e: std::io::Error) -> Self {
        WorktreeError::Io(e.to_string())
    }
}

struct GitOut {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
    truncated: bool,
}

impl GitOut {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }
}

async fn git(cwd: &Path, args: &[&str], stdin: Option<&[u8]>, cap: usize) -> Result<GitOut, WorktreeError> {
    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_EXTERNAL_DIFF")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().map_err(|e| WorktreeError::Io(format!("could not run git: {e}")))?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            let _ = pipe.write_all(input).await;
            let _ = pipe.shutdown().await;
        }
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let work = async move {
        let out_fut = async {
            let mut buf = Vec::new();
            if let Some(out) = stdout {
                let _ = out.take(cap as u64 + 1).read_to_end(&mut buf).await;
            }
            buf
        };
        let err_fut = async {
            let mut buf = Vec::new();
            if let Some(err) = stderr {
                let _ = err.take(256 * 1024).read_to_end(&mut buf).await;
            }
            buf
        };
        let (mut out, err) = tokio::join!(out_fut, err_fut);
        let truncated = out.len() > cap;
        if truncated {
            out.truncate(cap);
        }
        let status = child.wait().await;
        (out, err, truncated, status)
    };
    match tokio::time::timeout(GIT_TIMEOUT, work).await {
        Err(_) => Err(WorktreeError::Git(format!("git {} took too long", args.first().copied().unwrap_or("")))),
        Ok((stdout, stderr, truncated, status)) => {
            let code = status.map_err(|e| WorktreeError::Io(e.to_string()))?.code();
            Ok(GitOut { code, stdout, stderr: String::from_utf8_lossy(&stderr).into_owned(), truncated })
        }
    }
}

fn failed(out: &GitOut, what: &str) -> WorktreeError {
    let err = out.stderr.trim();
    let detail = if err.is_empty() { format!("git {what} failed (exit {:?})", out.code) } else { err.to_string() };
    WorktreeError::Git(detail)
}

/// A linked worktree that one task works in.
#[derive(Debug, Clone)]
pub struct Worktree {
    /// The real project folder.
    pub repo: PathBuf,
    /// The linked worktree the engine edits.
    pub path: PathBuf,
    /// The commit the worktree started from.
    pub base: String,
    /// A tree object holding exactly what the working tree looked like when the task started
    /// (HEAD plus the person's uncommitted work). The applied patch is the difference from here.
    pub start_tree: String,
    pub task_id: String,
    /// The branch the person had checked out (the worktree itself is detached).
    pub source_branch: Option<String>,
    /// Extra environment for everything that runs in this worktree (the engine and the checks).
    /// For a Rust project this points Cargo at the task's own warm build directory.
    pub build_env: Vec<(String, String)>,
}

impl Worktree {
    /// Create `.chalk-worktrees/<task_id>` from the project's current HEAD and mirror every
    /// uncommitted change (tracked diff plus untracked, non-ignored files) into it.
    pub async fn create(repo: &Path, task_id: &str) -> Result<Worktree, WorktreeError> {
        if !chalk_protocol::is_safe_relative_path(task_id) || task_id.contains('/') {
            return Err(WorktreeError::Git("the task id is not usable as a folder name".into()));
        }
        let root = std::fs::canonicalize(repo).map_err(|e| WorktreeError::Io(format!("{}: {e}", repo.display())))?;
        let base = git::head(&root)
            .await
            .map_err(|e| WorktreeError::Git(e.to_string()))?
            .ok_or_else(|| WorktreeError::Git("this repository has no commits yet, so a worktree cannot be made".into()))?;
        let source_branch = git::branch(&root).await.unwrap_or(None);
        let dir = root.join(DIR);
        create_dir_private(&dir).map_err(|e| WorktreeError::Io(e.to_string()))?;
        add_to_exclude(&root).await;

        let path = dir.join(task_id);
        // A leftover from an interrupted run of the same task: remove it first, so `git worktree
        // add` is not refused. It is strictly inside our own worktree folder.
        if path.exists() {
            let _ = git(&root, &["worktree", "remove", "--force", &path.to_string_lossy()], None, 64 * 1024).await;
            let _ = std::fs::remove_dir_all(&path);
        }
        let _ = std::fs::remove_dir_all(build_dir_of(&root, task_id));
        let path_s = path.to_string_lossy().to_string();
        let out = git(&root, &["worktree", "add", "--detach", "--force", &path_s, &base], None, 1024 * 1024).await?;
        if !out.ok() {
            return Err(failed(&out, "worktree add"));
        }
        let mut wt = Worktree {
            repo: root,
            path,
            base,
            start_tree: String::new(),
            task_id: task_id.to_string(),
            source_branch,
            build_env: Vec::new(),
        };
        wt.mirror_uncommitted().await?;
        wt.private_cargo_dir().await;
        wt.link_shared_caches().await;
        wt.start_tree = wt.snapshot_tree().await?;
        Ok(wt)
    }

    /// Link the main project's ignored dependency/build caches (`target`, `node_modules`, Gradle
    /// caches, …) into the worktree when they exist. Without this every task compiles every
    /// dependency from scratch; the caches are git-ignored so the worktree still stays clean and
    /// only source changes are ever applied back.
    /// Give a Rust task its own Cargo build directory, cloned copy-on-write from the project's
    /// existing one (APFS `clonefile`, or a reflink on Linux), so it starts warm, costs almost no
    /// disk, and never waits on or invalidates another task's (or the person's own) build. A
    /// symlinked shared `target/` made parallel tasks block on Cargo's lock and rebuild each
    /// other's crates. When the file system cannot clone, the shared cache is linked as before.
    async fn private_cargo_dir(&mut self) {
        if !self.repo.join("Cargo.toml").is_file() {
            return;
        }
        let Some(src) = cargo_build_dir(&self.repo).await else { return };
        let dst = build_dir_of(&self.repo, &self.task_id);
        let _ = std::fs::remove_dir_all(&dst);
        if let Some(parent) = dst.parent()
            && create_dir_private(parent).is_err()
        {
            return;
        }
        let ready = if src.is_dir() { clone_tree(&src, &dst).await } else { std::fs::create_dir_all(&dst).is_ok() };
        if !ready {
            let _ = std::fs::remove_dir_all(&dst);
            return;
        }
        self.build_env.push(("CARGO_BUILD_BUILD_DIR".into(), dst.to_string_lossy().into_owned()));
    }

    async fn link_shared_caches(&self) {
        const CACHE_DIRS: &[&str] = &[
            "target",
            "node_modules",
            ".venv",
            "venv",
            ".gradle",
            ".next",
            ".nuxt",
            ".cache",
            ".terraform",
            ".pytest_cache",
            ".mypy_cache",
            ".turbo",
            ".parcel-cache",
            ".svelte-kit",
            "Pods",
            "DerivedData",
            "vendor",
        ];
        let mut found: Vec<PathBuf> = Vec::new();
        let mut stack: Vec<(PathBuf, String, usize)> = vec![(self.repo.clone(), String::new(), 0)];
        let mut seen = 0usize;
        while let Some((dir, rel, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                seen += 1;
                if seen > 2_000 || found.len() >= 24 {
                    break;
                }
                let Ok(ft) = entry.file_type() else { continue };
                if !ft.is_dir() || ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if CACHE_DIRS.contains(&name.as_str()) {
                    found.push(PathBuf::from(&child_rel));
                    continue;
                }
                if depth < 3 && !name.starts_with('.') && name != "node_modules" && name != "target" {
                    stack.push((entry.path(), child_rel, depth + 1));
                }
            }
        }
        found.sort();
        let private_cargo = self.build_env.iter().any(|(k, _)| k == "CARGO_BUILD_BUILD_DIR");
        for rel in found {
            // A task with its own Cargo build directory gets a fresh, private `target/` for final
            // artifacts too, instead of writing into the person's.
            if private_cargo && rel.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            let src = self.repo.join(&rel);
            let dst = self.path.join(&rel);
            if dst.exists() || std::fs::symlink_metadata(&dst).is_ok() {
                continue;
            }
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            // Only touch ignored paths, so the linked cache never appears as a worktree change.
            // (`GIT_LITERAL_PATHSPECS` is incompatible with check-ignore, so run this one plainly.)
            let ignored = tokio::process::Command::new("git")
                .args(["-c", "core.fsmonitor=false", "check-ignore", "-q", &format!("{rel_s}/")])
                .current_dir(&self.path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await
                .map(|s| s.success())
                .unwrap_or(false);
            if !ignored {
                continue;
            }
            if let Some(parent) = dst.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                continue;
            }
            link_dir(&src, &dst);
        }
    }

    /// Record the current worktree content as a git tree object, then put the index back on HEAD so
    /// the worktree is still visibly "dirty" like the person's folder was.
    async fn snapshot_tree(&self) -> Result<String, WorktreeError> {
        let out = git(&self.path, &["add", "-A"], None, 64 * 1024).await?;
        if !out.ok() {
            return Err(failed(&out, "add"));
        }
        let out = git(&self.path, &["write-tree"], None, 64 * 1024).await?;
        if !out.ok() {
            return Err(failed(&out, "write-tree"));
        }
        let tree = out.text();
        let reset = git(&self.path, &["read-tree", "HEAD"], None, 64 * 1024).await?;
        if !reset.ok() {
            return Err(failed(&reset, "read-tree"));
        }
        Ok(tree)
    }

    /// Copy the person's uncommitted work into the new worktree, so the task builds on what they
    /// see instead of on an older commit.
    async fn mirror_uncommitted(&self) -> Result<(), WorktreeError> {
        let status = git::status(&self.repo).await.map_err(|e| WorktreeError::Git(e.to_string()))?;
        if !status.dirty() {
            return Ok(());
        }
        // Tracked and staged changes, against HEAD. Binary-safe.
        let out = git(
            &self.repo,
            &["diff", "--binary", "--no-color", "--no-ext-diff", "--no-textconv", "HEAD"],
            None,
            MAX_PATCH,
        )
        .await?;
        if out.truncated {
            return Err(WorktreeError::Git("your uncommitted changes are too large to copy into a worktree".into()));
        }
        if !out.stdout.is_empty() {
            let applied = git(&self.path, &["apply", "--binary", "--whitespace=nowarn", "-"], Some(&out.stdout), 1024 * 1024).await?;
            if !applied.ok() {
                return Err(failed(&applied, "apply (copying your uncommitted changes)"));
            }
        }
        // Untracked-but-not-ignored files are not in `git diff`.
        let untracked: Vec<String> = status
            .changed
            .iter()
            .filter(|c| c.class == ChangeClass::Untracked && c.xy() == "??")
            .map(|c| c.path.clone())
            .collect();
        for rel in untracked {
            if rel == DIR || rel.starts_with(&format!("{DIR}/")) {
                continue;
            }
            let from = self.repo.join(&rel);
            let to = self.path.join(&rel);
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let meta = match std::fs::symlink_metadata(&from) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() {
                #[cfg(unix)]
                if let Ok(target) = std::fs::read_link(&from) {
                    let _ = std::fs::remove_file(&to);
                    let _ = std::os::unix::fs::symlink(target, &to);
                }
            } else if meta.is_file() {
                std::fs::copy(&from, &to)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = meta.permissions().mode() & 0o777;
                    let _ = std::fs::set_permissions(&to, std::fs::Permissions::from_mode(mode));
                }
            }
        }
        Ok(())
    }

    /// The complete change this worktree made, as a binary-safe patch from the starting working
    /// tree (including the person's uncommitted work) to the finished worktree. Files are staged
    /// in the worktree's own index first (never the person's index).
    pub async fn patch(&self) -> Result<Vec<u8>, WorktreeError> {
        let out = git(&self.path, &["add", "-A"], None, 64 * 1024).await?;
        if !out.ok() {
            return Err(failed(&out, "add"));
        }
        let end = git(&self.path, &["write-tree"], None, 64 * 1024).await?;
        if !end.ok() {
            return Err(failed(&end, "write-tree"));
        }
        let end_tree = end.text();
        if end_tree == self.start_tree {
            return Ok(Vec::new());
        }
        let out = git(
            &self.path,
            &["diff", "--binary", "--no-color", "--no-ext-diff", "--no-textconv", "-M", &self.start_tree, &end_tree],
            None,
            MAX_PATCH,
        )
        .await?;
        if !out.ok() {
            return Err(failed(&out, "diff"));
        }
        if out.truncated {
            return Err(WorktreeError::Git("the finished changes are too large to apply automatically".into()));
        }
        Ok(out.stdout)
    }

    /// Remove the worktree after its changes were applied (or after it was abandoned).
    pub async fn remove(&self) {
        let path = self.path.to_string_lossy().to_string();
        let _ = git(&self.repo, &["worktree", "remove", "--force", &path], None, 1024 * 1024).await;
        if self.path.starts_with(self.repo.join(DIR)) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
        let _ = std::fs::remove_dir_all(build_dir_of(&self.repo, &self.task_id));
        let _ = git(&self.repo, &["worktree", "prune"], None, 1024 * 1024).await;
    }
}

/// Where a task's private Cargo build directory lives: beside the worktrees (outside the worktree
/// itself, so it never shows up as a change), in a folder named `target` so sync tools and
/// backups that skip `target/` skip it too.
pub fn build_dir_of(repo: &Path, task_id: &str) -> PathBuf {
    repo.join(DIR).join(".build").join(task_id).join("target")
}

/// The project's Cargo build directory (where intermediate artifacts live), which may be outside
/// the project when the person configured a shared `build.build-dir`.
async fn cargo_build_dir(repo: &Path) -> Option<PathBuf> {
    let mut candidates = vec![PathBuf::from("cargo")];
    if let Some(home) = crate::util::home_dir() {
        candidates.push(home.join(".cargo").join("bin").join("cargo"));
    }
    for cargo in candidates {
        let mut cmd = Command::new(&cargo);
        cmd.args(["metadata", "--no-deps", "--format-version", "1", "--offline"])
            .current_dir(repo)
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .env_remove("CARGO_TARGET_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(60), cmd.output()).await else { continue };
        if !out.status.success() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        let dir = v.get("build_directory").or_else(|| v.get("target_directory")).and_then(|d| d.as_str())?;
        return Some(PathBuf::from(dir));
    }
    None
}

/// Copy-on-write clone of a directory tree; `false` when the file system cannot clone (a full copy
/// of a build cache would be too slow and too big to be worth it).
async fn clone_tree(src: &Path, dst: &Path) -> bool {
    let mut cmd = Command::new("cp");
    #[cfg(target_os = "macos")]
    cmd.arg("-c").arg("-R");
    #[cfg(target_os = "linux")]
    cmd.arg("-R").arg("--reflink=always");
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    return false;
    cmd.arg(src).arg(dst).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    matches!(tokio::time::timeout(Duration::from_secs(180), cmd.status()).await, Ok(Ok(s)) if s.success())
}

/// Best-effort symlink for a shared cache directory (skipped where symlinks are unavailable).
#[cfg(unix)]
fn link_dir(src: &Path, dst: &Path) {
    let _ = std::os::unix::fs::symlink(src, dst);
}
#[cfg(windows)]
fn link_dir(src: &Path, dst: &Path) {
    let _ = std::os::windows::fs::symlink_dir(src, dst);
}
#[cfg(not(any(unix, windows)))]
fn link_dir(_src: &Path, _dst: &Path) {}

/// Add `.chalk-worktrees/` to this repository's local exclude file. A tracked `.gitignore` is never
/// modified.
async fn add_to_exclude(repo: &Path) {
    let Ok(out) = git(repo, &["rev-parse", "--git-path", "info/exclude"], None, 64 * 1024).await else { return };
    if !out.ok() {
        return;
    }
    let raw = out.text();
    if raw.is_empty() {
        return;
    }
    let path = PathBuf::from(&raw);
    let path = if path.is_absolute() { path } else { repo.join(path) };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == format!("{DIR}/")) {
        return;
    }
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(DIR);
    text.push_str("/\n");
    let _ = std::fs::write(&path, text);
}

/// A held cross-process apply lock. Dropping it releases the lock.
pub struct ApplyLock {
    path: PathBuf,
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

impl Drop for ApplyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Serialise applying worktrees to one project even across agent processes. The in-process mutex
/// already orders this agent's tasks; this file makes a second agent home point on the same folder
/// wait too.
pub async fn apply_lock(repo: &Path, wait: Duration) -> Result<ApplyLock, WorktreeError> {
    let dir = repo.join(DIR);
    create_dir_private(&dir).map_err(|e| WorktreeError::Io(e.to_string()))?;
    let path = dir.join(".apply.lock");
    let started = std::time::Instant::now();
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
                return Ok(ApplyLock { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let age = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .unwrap_or_default();
                let pid = std::fs::read_to_string(&path).ok().and_then(|s| s.trim().parse::<u32>().ok());
                let dead = pid.map(|p| !pid_alive(p)).unwrap_or(false);
                if dead || age > Duration::from_secs(30 * 60) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if started.elapsed() > wait {
                    return Err(WorktreeError::Git("another Chalk task is still applying its changes to this project".into()));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            Err(e) => return Err(WorktreeError::Io(format!("cannot use the worktree folder: {e}"))),
        }
    }
}

/// What a patch application did.
#[derive(Debug, Clone, Default)]
pub struct ApplyResult {
    /// The patch (or a three-way merge of it) landed in the working tree.
    pub applied: bool,
    /// Files left with conflict markers that need a reconciliation agent.
    pub conflicts: Vec<String>,
    /// The apply needed a three-way merge (the project had moved on).
    pub three_way: bool,
}

/// Apply a worktree patch to the real working tree.
///
/// 1. A plain `git apply` when the project still matches what the task started from.
/// 2. Otherwise a three-way merge. The original index is backed up first and restored afterwards,
///    so the person's staged work is exactly what it was; the task's changes appear unstaged.
/// 3. If files remain conflicted, they are returned in [`ApplyResult::conflicts`] for the caller to
///    reconcile with a coding agent. Their conflict markers are left in place for it.
pub async fn apply_patch(repo: &Path, patch: &[u8]) -> Result<ApplyResult, WorktreeError> {
    if patch.is_empty() {
        return Ok(ApplyResult { applied: true, ..ApplyResult::default() });
    }
    let check = git(repo, &["apply", "--check", "--whitespace=nowarn", "-"], Some(patch), 1024 * 1024).await?;
    if check.ok() {
        let out = git(repo, &["apply", "--whitespace=nowarn", "-"], Some(patch), 1024 * 1024).await?;
        if out.ok() {
            return Ok(ApplyResult { applied: true, ..ApplyResult::default() });
        }
    }

    let index_path = git(repo, &["rev-parse", "--git-path", "index"], None, 64 * 1024)
        .await
        .ok()
        .filter(|o| o.ok())
        .map(|o| {
            let p = PathBuf::from(o.text());
            if p.is_absolute() { p } else { repo.join(p) }
        });
    let backup = index_path.as_ref().and_then(|p| std::fs::read(p).ok());
    let existed = backup.is_some();

    let outcome = git(
        repo,
        &["apply", "--3way", "--whitespace=nowarn", "-"],
        Some(patch),
        MAX_PATCH,
    )
    .await;

    // Gather unmerged paths before restoring the index: `git diff --diff-filter=U` reads the
    // temporary conflict state.
    let conflict_out = git(repo, &["diff", "--name-only", "--diff-filter=U", "-z"], None, 1024 * 1024).await;
    let mut conflicts: Vec<String> = conflict_out
        .ok()
        .filter(|o| o.ok())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split('\0')
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    // Put the person's index back exactly as it was.
    if let Some(path) = &index_path {
        match &backup {
            Some(bytes) => {
                let _ = std::fs::write(path, bytes);
            }
            None if !existed => {
                let _ = std::fs::remove_file(path);
            }
            None => {}
        }
    }
    
    let out = outcome?;
    if out.ok() && conflicts.is_empty() {
        return Ok(ApplyResult { applied: true, conflicts, three_way: true });
    }
    conflicts.sort();
    conflicts.dedup();
    if conflicts.is_empty() {
        // A three-way apply that did not start leaves the project untouched; let the caller run the
        // agent over the task's changed files rather than inventing a conflict list here.
        return Ok(ApplyResult { applied: false, conflicts, three_way: true });
    }
    Ok(ApplyResult { applied: false, conflicts, three_way: true })
}

/// Does any of `paths` still contain a git conflict block?
pub fn conflict_markers(repo: &Path, paths: &[String]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for p in paths {
        let full = repo.join(p);
        let Ok(text) = std::fs::read_to_string(&full) else { continue };
        let mut open = false;
        let mut close = false;
        for line in text.lines() {
            if line.starts_with("<<<<<<<") {
                open = true;
            } else if line.starts_with(">>>>>>>") {
                close = true;
            }
        }
        if open && close {
            out.insert(p.clone());
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_markers_are_detected_only_when_a_block_is_complete() {
        let dir = std::env::temp_dir().join(format!("chalk-wt-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("clean.txt"), "hello\n").unwrap();
        std::fs::write(dir.join("open.txt"), "<<<<<<< ours\nhello\n").unwrap();
        std::fs::write(dir.join("conflict.txt"), "<<<<<<< ours\nhello\n=======\nthere\n>>>>>>> theirs\n").unwrap();
        let found = conflict_markers(&dir, &["clean.txt".into(), "open.txt".into(), "conflict.txt".into()]);
        assert_eq!(found, vec!["conflict.txt".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
