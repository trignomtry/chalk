//! Read-only, async wrappers around the `git` command line.
//!
//! Nothing in this module can change a repository: no commit, checkout, reset, stash, clean, add
//! or config write. Every call
//!
//! * runs with an explicit working directory,
//! * sets `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0` and passes `--no-optional-locks`, so
//!   inspecting a repository never takes a lock the person's own git commands could trip over,
//! * disables `core.fsmonitor`, external diff drivers and textconv filters (which would execute
//!   programs named in the repository's configuration),
//! * treats path arguments literally (`GIT_LITERAL_PATHSPECS`),
//! * is bounded by a timeout and an output cap, and kills `git` when either is exceeded.
//!
//! The git CLI is used instead of a library so behaviour matches exactly what the person sees when
//! they run `git status` themselves.

use chalk_protocol::{ChangeKind, GitInfo};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Default time limit for one git invocation.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// Time limit for commands that walk the whole history (root commits).
pub const HISTORY_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest stdout kept from one invocation.
pub const MAX_OUTPUT: usize = 32 * 1024 * 1024;
/// Most untracked files a patch will include as additions.
pub const MAX_UNTRACKED_IN_PATCH: usize = 64;
/// The well-known id of the empty tree in SHA-1 repositories.
pub const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d1288a8f7a4d16";

/// Why a git call failed.
#[derive(Debug)]
pub enum GitError {
    /// The path is not inside a git work tree.
    NotARepo(PathBuf),
    /// `git` took longer than the time limit and was killed.
    Timeout { args: String, after: Duration },
    /// `git` could not be started (not installed, bad working directory).
    Spawn(std::io::Error),
    /// `git` ran and reported an error.
    Failed { args: String, code: Option<i32>, stderr: String },
    /// `git` produced output this module could not understand.
    Parse(String),
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::NotARepo(p) => write!(f, "{} is not a git repository", p.display()),
            GitError::Timeout { args, after } => write!(f, "git {args} did not finish within {}s", after.as_secs()),
            GitError::Spawn(e) => write!(f, "could not run git: {e}"),
            GitError::Failed { args, code, stderr } => {
                write!(f, "git {args} failed")?;
                if let Some(c) = code {
                    write!(f, " (exit {c})")?;
                }
                let s = stderr.trim();
                if !s.is_empty() {
                    write!(f, ": {s}")?;
                }
                Ok(())
            }
            GitError::Parse(m) => write!(f, "unexpected git output: {m}"),
        }
    }
}

impl std::error::Error for GitError {}

struct Output {
    stdout: Vec<u8>,
    stderr: String,
    code: Option<i32>,
    truncated: bool,
}

async fn run_raw(cwd: &Path, args: &[&str], timeout: Duration, cap: usize) -> Result<Output, GitError> {
    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false", "-c", "protocol.ext.allow=never"])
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
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(GitError::Spawn)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let work = async move {
        let out_fut = async {
            let mut buf = Vec::new();
            if let Some(out) = stdout {
                // `take` stops reading once the cap is passed; dropping the pipe ends git with EPIPE.
                let _ = out.take(cap as u64 + 1).read_to_end(&mut buf).await;
            }
            buf
        };
        let err_fut = async {
            let mut buf = Vec::new();
            if let Some(err) = stderr {
                let _ = err.take(64 * 1024).read_to_end(&mut buf).await;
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
    match tokio::time::timeout(timeout, work).await {
        Err(_) => Err(GitError::Timeout { args: args.join(" "), after: timeout }),
        Ok((stdout, stderr, truncated, status)) => {
            let status = status.map_err(GitError::Spawn)?;
            Ok(Output {
                stdout,
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                code: status.code(),
                truncated,
            })
        }
    }
}

/// Run git and require exit status 0 (or one of `ok_codes`).
async fn run_ok(cwd: &Path, args: &[&str], timeout: Duration, cap: usize, ok_codes: &[i32]) -> Result<Output, GitError> {
    let out = run_raw(cwd, args, timeout, cap).await?;
    let ok = out.truncated || matches!(out.code, Some(0)) || out.code.map(|c| ok_codes.contains(&c)).unwrap_or(false);
    if ok {
        Ok(out)
    } else {
        if out.stderr.contains("not a git repository") {
            return Err(GitError::NotARepo(cwd.to_path_buf()));
        }
        Err(GitError::Failed { args: args.join(" "), code: out.code, stderr: out.stderr })
    }
}

async fn run(cwd: &Path, args: &[&str]) -> Result<Output, GitError> {
    run_ok(cwd, args, DEFAULT_TIMEOUT, MAX_OUTPUT, &[]).await
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn nul_fields(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect()
}

// ───────────────────────────── repository basics ─────────────────────────────

/// Is `path` inside a git work tree?
pub async fn is_repo(path: &Path) -> bool {
    match run(path, &["rev-parse", "--is-inside-work-tree"]).await {
        Ok(out) => text(&out) == "true",
        Err(_) => false,
    }
}

/// The root of the work tree containing `path` (canonical).
pub async fn toplevel(path: &Path) -> Result<PathBuf, GitError> {
    let out = run(path, &["rev-parse", "--show-toplevel"]).await?;
    let top = PathBuf::from(text(&out));
    Ok(std::fs::canonicalize(&top).unwrap_or(top))
}

/// The absolute path of the repository's git directory (for linked work trees: the private one).
pub async fn git_dir(path: &Path) -> Result<PathBuf, GitError> {
    let out = run(path, &["rev-parse", "--absolute-git-dir"]).await?;
    let dir = PathBuf::from(text(&out));
    Ok(std::fs::canonicalize(&dir).unwrap_or(dir))
}

/// The commit `HEAD` points at; `None` in a repository without commits.
pub async fn head(path: &Path) -> Result<Option<String>, GitError> {
    let out = run_ok(path, &["rev-parse", "--verify", "-q", "HEAD"], DEFAULT_TIMEOUT, MAX_OUTPUT, &[1]).await?;
    let h = text(&out);
    Ok((!h.is_empty()).then_some(h))
}

/// The current branch name; `None` when HEAD is detached.
pub async fn branch(path: &Path) -> Result<Option<String>, GitError> {
    let out = run_ok(path, &["symbolic-ref", "--short", "-q", "HEAD"], DEFAULT_TIMEOUT, MAX_OUTPUT, &[1]).await?;
    let b = text(&out);
    Ok((!b.is_empty()).then_some(b))
}

/// The first commit(s) of the history: the stable part of a repository's identity. Empty when the
/// repository has no commits yet. Sorted.
pub async fn root_commits(path: &Path) -> Result<Vec<String>, GitError> {
    if head(path).await?.is_none() {
        return Ok(Vec::new());
    }
    let out = run_ok(path, &["rev-list", "--max-parents=0", "HEAD"], HISTORY_TIMEOUT, MAX_OUTPUT, &[]).await?;
    let mut roots: Vec<String> = text(&out).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// Does the repository contain the commit `rev`?
pub async fn commit_exists(path: &Path, rev: &str) -> bool {
    if rev.starts_with('-') || rev.contains(char::is_whitespace) {
        return false;
    }
    let spec = format!("{rev}^{{commit}}");
    matches!(run_raw(path, &["cat-file", "-e", &spec], DEFAULT_TIMEOUT, 1024).await, Ok(o) if o.code == Some(0))
}

/// Is `ancestor` an ancestor of (or equal to) `descendant`?
pub async fn is_ancestor(path: &Path, ancestor: &str, descendant: &str) -> Result<bool, GitError> {
    let out = run_raw(path, &["merge-base", "--is-ancestor", ancestor, descendant], DEFAULT_TIMEOUT, 1024).await?;
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        code => Err(GitError::Failed { args: "merge-base --is-ancestor".into(), code, stderr: out.stderr }),
    }
}

/// The id of the empty tree for this repository's hash algorithm.
pub async fn empty_tree(path: &Path) -> String {
    match run(path, &["hash-object", "-t", "tree", "--stdin"]).await {
        Ok(out) if !text(&out).is_empty() => text(&out),
        _ => EMPTY_TREE_SHA1.to_string(),
    }
}

/// Every file git would consider part of the project: tracked plus untracked-but-not-ignored.
/// Project-relative, `/`-separated, sorted.
pub async fn list_files(path: &Path) -> Result<Vec<String>, GitError> {
    let out = run(path, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).await?;
    let mut files = nul_fields(&out.stdout);
    files.sort();
    files.dedup();
    Ok(files)
}

/// Which of `paths` are visible to git (tracked, or untracked and not ignored)?
pub async fn visible_among(path: &Path, paths: &[String]) -> Result<Vec<String>, GitError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = vec!["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = run(path, &args).await?;
    Ok(nul_fields(&out.stdout))
}

// ───────────────────────────── remotes ─────────────────────────────

/// Normalise a remote URL so equivalent spellings compare equal and no credentials survive:
/// `git@github.com:a/b.git`, `ssh://git@github.com/a/b` and `https://tok@github.com/a/b.git/`
/// all become `https://github.com/a/b`. Local paths keep their path (without `.git`).
pub fn normalize_remote(url: &str) -> String {
    let u = url.trim();
    let strip_git = |p: &str| -> String {
        let p = p.trim_matches('/');
        let p = p.strip_suffix(".git").unwrap_or(p);
        p.trim_matches('/').to_string()
    };
    let (scheme, rest): (String, String) = if let Some((s, r)) = u.split_once("://") {
        (s.to_ascii_lowercase(), r.to_string())
    } else {
        let scp_like = u
            .split_once(':')
            .map(|(host, _)| !host.is_empty() && !host.contains('/') && host.len() > 1 && !u.starts_with('.'))
            .unwrap_or(false);
        if scp_like {
            let (host, path) = u.split_once(':').unwrap_or((u, ""));
            ("ssh".to_string(), format!("{host}/{}", path.trim_start_matches('/')))
        } else {
            // A local path: keep its spelling, minus trailing slashes and `.git`.
            let t = u.trim_end_matches('/');
            return t.strip_suffix(".git").unwrap_or(t).to_string();
        }
    };
    if scheme == "file" {
        return format!("file:///{}", strip_git(&rest));
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest.as_str(), ""));
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() => (h, Some(p)),
        _ => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    let keep_port = matches!(scheme.as_str(), "http" | "https")
        && port.map(|p| p != "80" && p != "443").unwrap_or(false);
    let port = if keep_port { format!(":{}", port.unwrap_or("")) } else { String::new() };
    format!("https://{host}{port}/{}", strip_git(path))
}

/// The URL of `origin` (or of the first remote), normalised; `None` without remotes.
pub async fn remote_url(path: &Path) -> Result<Option<String>, GitError> {
    let get = |name: String| async move {
        let key = format!("remote.{name}.url");
        run_ok(path, &["config", "--get", &key], DEFAULT_TIMEOUT, MAX_OUTPUT, &[1]).await.map(|o| text(&o))
    };
    let mut url = get("origin".to_string()).await?;
    if url.is_empty() {
        let remotes = run(path, &["remote"]).await?;
        if let Some(first) = text(&remotes).lines().next() {
            url = get(first.trim().to_string()).await?;
        }
    }
    Ok((!url.is_empty()).then(|| normalize_remote(&url)))
}

// ───────────────────────────── status ─────────────────────────────

/// How a file differs, in git's own vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeClass {
    Modified,
    Added,
    Deleted,
    Renamed,
    TypeChanged,
    Untracked,
    Conflicted,
}

/// One entry of `git status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// The old name for renames and copies.
    pub orig_path: Option<String>,
    /// Porcelain status in the index (`.` when unchanged, `?` for untracked).
    pub index: char,
    /// Porcelain status in the work tree.
    pub worktree: char,
    pub class: ChangeClass,
}

impl ChangedFile {
    /// The two-character porcelain code, e.g. `M.`, `.M`, `??`.
    pub fn xy(&self) -> String {
        format!("{}{}", self.index, self.worktree)
    }
    /// As the wire protocol describes it.
    pub fn change_kind(&self) -> ChangeKind {
        match self.class {
            ChangeClass::Added | ChangeClass::Untracked => ChangeKind::Added,
            ChangeClass::Deleted => ChangeKind::Deleted,
            ChangeClass::Renamed => ChangeKind::Renamed,
            _ => ChangeKind::Modified,
        }
    }
}

/// The state of a work tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitStatus {
    /// Current branch; `None` when detached.
    pub branch: Option<String>,
    /// HEAD commit; `None` before the first commit.
    pub head: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// Changed files, in git's order, untracked files listed one by one.
    pub changed: Vec<ChangedFile>,
    /// The list was cut at the output cap.
    pub truncated: bool,
}

impl GitStatus {
    pub fn dirty(&self) -> bool {
        !self.changed.is_empty()
    }
    pub fn changed_paths(&self) -> Vec<String> {
        self.changed.iter().map(|c| c.path.clone()).collect()
    }
    /// A fingerprint of *what* is changed and how recently: porcelain codes and paths plus the
    /// size and modification time of every changed file. It changes when a dirty file is edited
    /// again, which the porcelain codes alone would not reveal.
    pub fn fingerprint(&self, root: &Path) -> String {
        use sha2::{Digest, Sha256};
        let mut entries: Vec<&ChangedFile> = self.changed.iter().collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let mut hasher = Sha256::new();
        for (i, c) in entries.iter().enumerate() {
            hasher.update(c.xy().as_bytes());
            hasher.update(b" ");
            hasher.update(c.path.as_bytes());
            if i < 5000
                && let Ok(meta) = std::fs::symlink_metadata(root.join(&c.path)) {
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    hasher.update(format!(" {} {mtime}", meta.len()).as_bytes());
                }
            hasher.update(b"\n");
        }
        crate::util::hex(&hasher.finalize())
    }
}

/// Parse `git status --porcelain=v2 --branch -z` output.
pub fn parse_status_v2(bytes: &[u8]) -> Result<GitStatus, GitError> {
    let fields: Vec<String> = bytes
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    let mut st = GitStatus::default();
    let mut i = 0;
    while i < fields.len() {
        let line = &fields[i];
        i += 1;
        if let Some(rest) = line.strip_prefix("# branch.oid ") {
            st.head = (rest != "(initial)").then(|| rest.to_string());
        } else if let Some(rest) = line.strip_prefix("# branch.head ") {
            if rest == "(detached)" {
                st.detached = true;
            } else {
                st.branch = Some(rest.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("# branch.upstream ") {
            st.upstream = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            let mut it = rest.split_whitespace();
            st.ahead = it.next().and_then(|a| a.trim_start_matches('+').parse().ok());
            st.behind = it.next().and_then(|b| b.trim_start_matches('-').parse().ok());
        } else if line.starts_with('#') {
            // other headers (branch.* we do not use)
        } else if let Some(rest) = line.strip_prefix("? ") {
            st.changed.push(ChangedFile {
                path: rest.to_string(),
                orig_path: None,
                index: '?',
                worktree: '?',
                class: ChangeClass::Untracked,
            });
        } else if line.starts_with("1 ") {
            let parts: Vec<&str> = line.splitn(9, ' ').collect();
            if parts.len() < 9 {
                return Err(GitError::Parse(format!("short status entry: {line}")));
            }
            st.changed.push(entry(parts[1], parts[8], None, false));
        } else if line.starts_with("2 ") {
            let parts: Vec<&str> = line.splitn(10, ' ').collect();
            if parts.len() < 10 {
                return Err(GitError::Parse(format!("short rename entry: {line}")));
            }
            let orig = fields.get(i).cloned();
            i += 1;
            st.changed.push(entry(parts[1], parts[9], orig, false));
        } else if line.starts_with("u ") {
            let parts: Vec<&str> = line.splitn(11, ' ').collect();
            if parts.len() < 11 {
                return Err(GitError::Parse(format!("short unmerged entry: {line}")));
            }
            st.changed.push(entry(parts[1], parts[10], None, true));
        }
        // "! " (ignored) entries are not requested and are skipped.
    }
    Ok(st)
}

fn entry(xy: &str, path: &str, orig: Option<String>, conflicted: bool) -> ChangedFile {
    let mut chars = xy.chars();
    let index = chars.next().unwrap_or('.');
    let worktree = chars.next().unwrap_or('.');
    let class = if conflicted {
        ChangeClass::Conflicted
    } else if index == 'R' || index == 'C' || worktree == 'R' || worktree == 'C' {
        ChangeClass::Renamed
    } else if index == 'D' || worktree == 'D' {
        ChangeClass::Deleted
    } else if index == 'A' {
        ChangeClass::Added
    } else if index == 'T' || worktree == 'T' {
        ChangeClass::TypeChanged
    } else {
        ChangeClass::Modified
    };
    ChangedFile { path: path.to_string(), orig_path: orig, index, worktree, class }
}

/// Branch, HEAD, ahead/behind and every changed or untracked file.
pub async fn status(path: &Path) -> Result<GitStatus, GitError> {
    let out = run(path, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--no-renames"]).await?;
    let mut st = parse_status_v2(&out.stdout)?;
    st.truncated = out.truncated;
    Ok(st)
}

/// Everything the registry and the cloud want to know about a repository in one value.
pub async fn git_info(path: &Path) -> Result<GitInfo, GitError> {
    let st = status(path).await?;
    let remote = remote_url(path).await.unwrap_or(None);
    let root_commits = root_commits(path).await.unwrap_or_default();
    Ok(GitInfo {
        remote,
        root_commits,
        branch: st.branch.clone(),
        head: st.head.clone(),
        detached: st.detached,
        dirty: st.dirty(),
        changed_files: st.changed.len() as u32,
    })
}

// ───────────────────────────── diffs ─────────────────────────────

/// One file's line counts. `None` counts mean the file is binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumStat {
    pub path: String,
    pub orig_path: Option<String>,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    /// The file is untracked and counted as an all-additions file.
    pub untracked: bool,
}

/// One file's name-status entry (`A`, `M`, `D`, `R`, `C`, `T`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameStatus {
    pub status: char,
    pub path: String,
    pub orig_path: Option<String>,
}

/// A changed file with its kind and counts, ready for [`chalk_protocol::FileChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub orig_path: Option<String>,
    pub kind: ChangeKind,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

/// A patch together with what could not be included.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Patch {
    pub text: String,
    pub truncated: bool,
    /// Paths left out: sensitive files, files that did not fit in `max_bytes`, surplus untracked files.
    pub omitted_paths: Vec<String>,
}

async fn base_rev(path: &Path, base: Option<&str>) -> Result<String, GitError> {
    if let Some(b) = base {
        return Ok(b.to_string());
    }
    match head(path).await? {
        Some(h) => Ok(h),
        None => Ok(empty_tree(path).await),
    }
}

fn with_paths<'a>(mut args: Vec<&'a str>, paths: &'a [String]) -> Vec<&'a str> {
    if !paths.is_empty() {
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
    }
    args
}

/// Name-status of the work tree (staged and unstaged, not untracked files) against `base`
/// (`None`: HEAD, or the empty tree in a repository without commits), limited to `paths` when
/// given. Renames are detected.
pub async fn diff_name_status(path: &Path, base: Option<&str>, paths: &[String]) -> Result<Vec<NameStatus>, GitError> {
    let base = base_rev(path, base).await?;
    let args = with_paths(vec!["diff", "--name-status", "-z", "-M", "--no-ext-diff", "--no-textconv", &base], paths);
    let out = run(path, &args).await?;
    Ok(parse_name_status(&out.stdout))
}

/// Name-status between two commits (for what a task committed).
pub async fn committed_changes(path: &Path, from: &str, to: &str) -> Result<Vec<NameStatus>, GitError> {
    let args = ["diff", "--name-status", "-z", "-M", "--no-ext-diff", "--no-textconv", from, to];
    let out = run(path, &args).await?;
    Ok(parse_name_status(&out.stdout))
}

fn parse_name_status(bytes: &[u8]) -> Vec<NameStatus> {
    let fields = nul_fields(bytes);
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let st = fields[i].chars().next().unwrap_or('M');
        i += 1;
        if st == 'R' || st == 'C' {
            let (Some(old), Some(new)) = (fields.get(i).cloned(), fields.get(i + 1).cloned()) else { break };
            i += 2;
            out.push(NameStatus { status: st, path: new, orig_path: Some(old) });
        } else if let Some(p) = fields.get(i).cloned() {
            i += 1;
            out.push(NameStatus { status: st, path: p, orig_path: None });
        }
    }
    out
}

fn parse_numstat(bytes: &[u8]) -> Vec<NumStat> {
    // Records: "adds\tdels\tpath\0" or, for renames, "adds\tdels\t\0old\0new\0".
    let mut out = Vec::new();
    let mut parts = bytes.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).into_owned()).peekable();
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let mut it = rec.splitn(3, '\t');
        let (Some(a), Some(d), Some(p)) = (it.next(), it.next(), it.next()) else { continue };
        let adds = a.parse::<u32>().ok();
        let dels = d.parse::<u32>().ok();
        if p.is_empty() {
            let (Some(old), Some(new)) = (parts.next(), parts.next()) else { break };
            out.push(NumStat { path: new, orig_path: Some(old), additions: adds, deletions: dels, untracked: false });
        } else {
            out.push(NumStat { path: p.to_string(), orig_path: None, additions: adds, deletions: dels, untracked: false });
        }
    }
    out
}

/// Untracked, non-ignored files among `paths` (all of them when `paths` is empty).
pub async fn untracked_files(path: &Path, paths: &[String]) -> Result<Vec<String>, GitError> {
    let args = with_paths(vec!["ls-files", "-z", "--others", "--exclude-standard"], paths);
    let out = run(path, &args).await?;
    Ok(nul_fields(&out.stdout))
}

fn count_lines(path: &Path) -> (Option<u32>, bool) {
    use std::io::Read;
    const CAP: u64 = 4 * 1024 * 1024;
    let Ok(meta) = std::fs::symlink_metadata(path) else { return (Some(0), false) };
    if !meta.is_file() {
        return (Some(0), false);
    }
    let Ok(mut f) = std::fs::File::open(path) else { return (Some(0), false) };
    let mut buf = Vec::new();
    if f.by_ref().take(CAP).read_to_end(&mut buf).is_err() {
        return (Some(0), false);
    }
    if crate::util::looks_binary(&buf[..buf.len().min(8000)]) {
        return (None, true);
    }
    let mut lines = buf.iter().filter(|b| **b == b'\n').count() as u32;
    if !buf.is_empty() && buf.last() != Some(&b'\n') {
        lines += 1;
    }
    (Some(lines), false)
}

/// Line counts for changed tracked files against `base` plus every untracked file counted as
/// additions, limited to `paths` when given.
pub async fn diff_numstat(path: &Path, base: Option<&str>, paths: &[String]) -> Result<Vec<NumStat>, GitError> {
    let base = base_rev(path, base).await?;
    let args = with_paths(vec!["diff", "--numstat", "-z", "-M", "--no-ext-diff", "--no-textconv", &base], paths);
    let out = run(path, &args).await?;
    let mut stats = parse_numstat(&out.stdout);
    let root = toplevel_or(path).await;
    for p in untracked_files(path, paths).await? {
        let (adds, _binary) = count_lines(&root.join(&p));
        stats.push(NumStat { path: p, orig_path: None, additions: adds, deletions: adds.map(|_| 0), untracked: true });
    }
    Ok(stats)
}

async fn toplevel_or(path: &Path) -> PathBuf {
    toplevel(path).await.unwrap_or_else(|_| path.to_path_buf())
}

/// Changed files against `base` with kind and line counts: tracked changes (name-status +
/// numstat) plus untracked files as additions.
pub async fn diff_files(path: &Path, base: Option<&str>, paths: &[String]) -> Result<Vec<DiffFile>, GitError> {
    let names = diff_name_status(path, base, paths).await?;
    let stats = diff_numstat(path, base, paths).await?;
    let mut files = Vec::new();
    for n in names {
        let kind = match n.status {
            'A' => ChangeKind::Added,
            'D' => ChangeKind::Deleted,
            'R' | 'C' => ChangeKind::Renamed,
            _ => ChangeKind::Modified,
        };
        let stat = stats.iter().find(|s| s.path == n.path && !s.untracked);
        files.push(DiffFile {
            path: n.path,
            orig_path: n.orig_path,
            kind,
            additions: stat.and_then(|s| s.additions).unwrap_or(0),
            deletions: stat.and_then(|s| s.deletions).unwrap_or(0),
            binary: stat.map(|s| s.additions.is_none()).unwrap_or(false),
        });
    }
    for s in stats.iter().filter(|s| s.untracked) {
        files.push(DiffFile {
            path: s.path.clone(),
            orig_path: None,
            kind: ChangeKind::Added,
            additions: s.additions.unwrap_or(0),
            deletions: 0,
            binary: s.additions.is_none(),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// A unified patch of the work tree against `base`, **including untracked files as additions**.
///
/// * `paths` empty means "every changed file"; either way explicit pathspecs are passed to git, so
///   files that are not requested never enter the output.
/// * Sensitive files (see [`crate::policy::is_sensitive`]) are never included, even if requested;
///   they are listed in [`Patch::omitted_paths`].
/// * Output stops at a file boundary once it would exceed `max_bytes`; the files that did not fit
///   are listed as omitted and `truncated` is set.
pub async fn diff_patch(path: &Path, base: Option<&str>, paths: &[String], max_bytes: usize) -> Result<Patch, GitError> {
    let mut omitted: Vec<String> = Vec::new();
    let candidates: Vec<String> = if paths.is_empty() {
        diff_files(path, base, &[]).await?.into_iter().map(|f| f.path).collect()
    } else {
        paths.to_vec()
    };
    let mut allowed: Vec<String> = Vec::new();
    for p in candidates {
        if crate::policy::is_sensitive(&p) {
            omitted.push(p);
        } else {
            allowed.push(p);
        }
    }
    allowed.sort();
    allowed.dedup();
    let mut patch = Patch::default();
    if allowed.is_empty() {
        patch.omitted_paths = omitted;
        return Ok(patch);
    }
    let base = base_rev(path, base).await?;
    let args = with_paths(
        vec![
            "diff", "--no-color", "--no-ext-diff", "--no-textconv", "-M", "--src-prefix=a/", "--dst-prefix=b/", &base,
        ],
        &allowed,
    );
    let cap = max_bytes.saturating_mul(2).saturating_add(64 * 1024).min(MAX_OUTPUT);
    let out = run_ok(path, &args, DEFAULT_TIMEOUT, cap, &[]).await?;
    let tracked = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut chunks: Vec<(String, String)> = split_patch(&tracked);
    if out.truncated {
        // The last chunk may be cut mid-file; do not ship half a diff.
        if let Some((name, _)) = chunks.pop() {
            omitted.push(name);
        }
        patch.truncated = true;
    }

    let untracked = untracked_files(path, &allowed).await?;
    let root = toplevel_or(path).await;
    for (n, rel) in untracked.iter().enumerate() {
        if n >= MAX_UNTRACKED_IN_PATCH {
            omitted.push(rel.clone());
            patch.truncated = true;
            continue;
        }
        let a = ["diff", "--no-color", "--no-index", "--src-prefix=a/", "--dst-prefix=b/", "--", "/dev/null", rel.as_str()];
        let o = run_ok(&root, &a, DEFAULT_TIMEOUT, max_bytes.saturating_add(1024), &[1]).await?;
        let body = String::from_utf8_lossy(&o.stdout).into_owned();
        if !body.is_empty() {
            chunks.extend(split_patch(&body));
        }
    }

    let mut total = 0usize;
    for (name, chunk) in chunks {
        if total + chunk.len() > max_bytes {
            omitted.push(name);
            patch.truncated = true;
            continue;
        }
        total += chunk.len();
        patch.text.push_str(&chunk);
    }
    omitted.sort();
    omitted.dedup();
    patch.omitted_paths = omitted;
    Ok(patch)
}

/// Split a multi-file patch at `diff --git` headers into `(path, chunk)` pairs.
fn split_patch(text: &str) -> Vec<(String, String)> {
    let mut chunks: Vec<(String, String)> = Vec::new();
    let mut offset = 0;
    let mut starts: Vec<usize> = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    for (i, &s) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(text.len());
        let chunk = &text[s..end];
        let header = chunk.lines().next().unwrap_or("");
        let name = header.rsplit_once(" b/").map(|(_, p)| p.to_string()).unwrap_or_else(|| header.to_string());
        chunks.push((name, chunk.to_string()));
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_urls_normalise_to_one_spelling() {
        let want = "https://github.com/acme/widgets";
        for u in [
            "git@github.com:acme/widgets.git",
            "git@github.com:acme/widgets",
            "https://github.com/acme/widgets",
            "https://github.com/acme/widgets.git",
            "https://github.com/acme/widgets/",
            "https://user:secret-token@github.com/acme/widgets.git",
            "http://GitHub.com/acme/widgets",
            "ssh://git@github.com/acme/widgets.git",
            "ssh://git@github.com:22/acme/widgets.git",
            "git://github.com/acme/widgets.git",
            "  https://x-access-token:abc@github.com/acme/widgets  ",
        ] {
            assert_eq!(normalize_remote(u), want, "{u}");
        }
        assert_eq!(normalize_remote("https://git.example.com:8443/a/b.git"), "https://git.example.com:8443/a/b");
        assert_eq!(normalize_remote("/srv/git/project.git"), "/srv/git/project");
        assert!(!normalize_remote("https://user:pw@host/x").contains("pw"));
    }

    #[test]
    fn porcelain_v2_status_parses() {
        let raw = b"# branch.oid 0123456789abcdef0123456789abcdef01234567\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/lib.rs\0\
1 A. N... 000000 100644 100644 000 ccc new file.txt\0\
2 R. N... 100644 100644 100644 aaa bbb R100 renamed.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a b c conflict.txt\0\
? untracked dir/file.txt\0";
        let st = parse_status_v2(raw).unwrap();
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.head.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
        assert_eq!((st.ahead, st.behind), (Some(2), Some(1)));
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        assert!(!st.detached && st.dirty());
        let by = |p: &str| st.changed.iter().find(|c| c.path == p).unwrap();
        assert_eq!(by("src/lib.rs").class, ChangeClass::Modified);
        assert_eq!(by("src/lib.rs").xy(), ".M");
        assert_eq!(by("new file.txt").class, ChangeClass::Added);
        assert_eq!(by("renamed.rs").orig_path.as_deref(), Some("old.rs"));
        assert_eq!(by("renamed.rs").change_kind(), ChangeKind::Renamed);
        assert_eq!(by("conflict.txt").class, ChangeClass::Conflicted);
        assert_eq!(by("untracked dir/file.txt").change_kind(), ChangeKind::Added);
        assert_eq!(st.changed.len(), 5);
    }

    #[test]
    fn unborn_and_detached_headers() {
        let st = parse_status_v2(b"# branch.oid (initial)\0# branch.head main\0").unwrap();
        assert_eq!((st.head, st.branch.as_deref()), (None, Some("main")));
        let st = parse_status_v2(b"# branch.oid abc\0# branch.head (detached)\0").unwrap();
        assert!(st.detached && st.branch.is_none());
    }

    #[test]
    fn numstat_and_name_status_parse_renames() {
        let n = parse_numstat(b"3\t1\tsrc/a.rs\0-\t-\timg.png\x000\t0\t\0old.txt\0new.txt\0");
        assert_eq!(n.len(), 3);
        assert_eq!((n[0].additions, n[0].deletions), (Some(3), Some(1)));
        assert_eq!(n[1].additions, None);
        assert_eq!((n[2].path.as_str(), n[2].orig_path.as_deref()), ("new.txt", Some("old.txt")));
        let s = parse_name_status(b"M\0a.rs\0R100\0old.rs\0new.rs\0D\0gone.rs\0");
        assert_eq!(s.len(), 3);
        assert_eq!((s[1].status, s[1].path.as_str(), s[1].orig_path.as_deref()), ('R', "new.rs", Some("old.rs")));
    }

    #[test]
    fn patch_splitting_names_files() {
        let text = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/sub dir/y.rs b/sub dir/y.rs\nnew file mode 100644\n";
        let c = split_patch(text);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].0, "x.rs");
        assert_eq!(c[1].0, "sub dir/y.rs");
        assert_eq!(c.iter().map(|(_, t)| t.len()).sum::<usize>(), text.len());
    }
}
