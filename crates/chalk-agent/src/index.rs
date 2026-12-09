//! A small local file index of a project, kept under `index/<project_id>/`.
//!
//! The index records each file's relative path, size, modification time and (for text files under
//! a size cap) a SHA-256 of its content. It is rebuilt from the filesystem on demand and updated
//! incrementally from watcher events; it never stores file contents.
//!
//! * In a git repository the file list is `git ls-files -co --exclude-standard`, so `.gitignore`
//!   is honoured exactly as git does.
//! * Elsewhere a built-in ignore list applies ([`NOISE_DIRS`], [`GENERATED_DIRS`]).
//! * [`is_summary_relevant`] says whether a changed path (a manifest or an entry point) makes the
//!   cached architecture summary suspect; the registry invalidates the summary when it does.

use crate::devdir::{DevDir, DevDirError, read_json, write_json_atomic};
use crate::git;
use crate::util::{hash_file, looks_binary, mtime_ms, normalize_rel, now_unix};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Directories that are never interesting: dependency caches and build output. Used by the
/// watcher, the index and the folder fingerprint.
pub const NOISE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    ".cache",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
    ".turbo",
    ".parcel-cache",
    ".svelte-kit",
    ".terraform",
    "DerivedData",
    ".build",
];

/// Generated-output directories skipped by the *non-git* index (git's own ignore rules cover
/// repositories).
pub const GENERATED_DIRS: &[&str] = &["dist", "build", "out", "coverage"];

/// Files larger than this are indexed without a content hash.
pub const DEFAULT_HASH_CAP: u64 = 1024 * 1024;

pub fn is_noise_dir(name: &str) -> bool {
    NOISE_DIRS.contains(&name)
}

pub fn is_generated_dir(name: &str) -> bool {
    GENERATED_DIRS.contains(&name)
}

/// Editor and OS litter that never matters.
pub fn is_noise_file(name: &str) -> bool {
    name == ".DS_Store"
        || name == "Thumbs.db"
        || name.ends_with('~')
        || name.ends_with(".swp")
        || name.ends_with(".swx")
        || name.starts_with(".#")
        || (name.starts_with('#') && name.ends_with('#'))
        || name == "4913"
        || name.ends_with(".tmp") && name.starts_with('.')
}

/// Is `rel` (project-relative, `/`-separated) under a noise directory, or editor litter?
/// `.git` internals are noise too, except what [`is_git_state_path`] names.
pub fn is_noise_path(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    if parts.first() == Some(&".git") {
        return !is_git_state_path(rel);
    }
    let Some(name) = parts.last() else { return false };
    // The noise folder itself (its creation or removal) is noise as well as everything inside it.
    parts.iter().any(|d| is_noise_dir(d)) || is_noise_file(name)
}

/// The few places inside `.git` whose change means branch, HEAD, refs or the index moved.
pub fn is_git_state_path(rel: &str) -> bool {
    let rel = rel.trim_start_matches("./");
    let Some(inner) = rel.strip_prefix(".git/") else { return rel == ".git" };
    if inner.ends_with(".lock") {
        return false;
    }
    matches!(inner, "HEAD" | "index" | "packed-refs" | "ORIG_HEAD" | "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD")
        || inner.starts_with("refs/")
        || inner.starts_with("rebase-merge")
        || inner.starts_with("rebase-apply")
}

/// Does a change to this path make an architecture summary suspect? True for build manifests,
/// compose/Docker files, tsconfig and the usual entry points, at the root or up to two levels in.
pub fn is_summary_relevant(rel: &str) -> bool {
    let rel = normalize_rel(rel);
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let Some(name) = parts.last() else { return false };
    if parts.iter().any(|p| is_noise_dir(p) || *p == ".git") {
        return false;
    }
    if parts.len() <= 3 && crate::detect::MANIFEST_FILES.contains(name) {
        return true;
    }
    const ENTRY_POINTS: &[&str] = &[
        "src/main.rs", "src/lib.rs", "main.go", "main.py", "app.py", "manage.py", "src/index.ts", "src/index.tsx",
        "src/index.js", "src/main.ts", "src/main.tsx", "src/main.js", "index.js", "index.ts", "server.js", "app.js",
        "app/page.tsx", "pages/index.tsx",
    ];
    ENTRY_POINTS.contains(&rel.as_str())
}

/// Why indexing failed.
#[derive(Debug)]
pub enum IndexError {
    Io(std::io::Error),
    Store(DevDirError),
    Task(String),
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexError::Io(e) => write!(f, "{e}"),
            IndexError::Store(e) => write!(f, "{e}"),
            IndexError::Task(e) => write!(f, "indexing task failed: {e}"),
        }
    }
}

impl std::error::Error for IndexError {}

/// One indexed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub path: String,
    pub size: u64,
    /// Modification time, milliseconds since the epoch.
    pub mtime_ms: i64,
    /// SHA-256 of the content: only for text files within the hash cap.
    pub sha256: Option<String>,
}

/// Limits for building an index.
#[derive(Debug, Clone)]
pub struct IndexOptions {
    pub max_files: usize,
    pub hash_cap: u64,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self { max_files: 200_000, hash_cap: DEFAULT_HASH_CAP }
    }
}

/// What an incremental update changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexUpdate {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    /// Changed paths that are manifests or entry points (see [`is_summary_relevant`]).
    pub summary_relevant: Vec<String>,
}

impl IndexUpdate {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }
    /// The cached architecture summary should be treated as stale.
    pub fn invalidates_summary(&self) -> bool {
        !self.summary_relevant.is_empty()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexFile {
    version: u32,
    project_id: String,
    root: String,
    git: bool,
    built_at: i64,
    truncated: bool,
    /// `[path, size, mtime_ms, sha256 | null]`
    entries: Vec<(String, u64, i64, Option<String>)>,
}

/// The file index of one project.
#[derive(Debug, Clone)]
pub struct FileIndex {
    pub project_id: String,
    pub root: PathBuf,
    /// The file list comes from git.
    pub git: bool,
    pub built_at: i64,
    /// The walk hit `max_files`.
    pub truncated: bool,
    options: IndexOptions,
    entries: BTreeMap<String, IndexEntry>,
}

fn make_entry(root: &Path, rel: &str, hash_cap: u64) -> Option<IndexEntry> {
    let full = root.join(rel);
    let meta = std::fs::symlink_metadata(&full).ok()?;
    if !meta.is_file() {
        // Symbolic links and special files are recorded by name only.
        if meta.file_type().is_symlink() {
            return Some(IndexEntry { path: rel.to_string(), size: 0, mtime_ms: mtime_ms(&meta), sha256: None });
        }
        return None;
    }
    let mut sha = None;
    if meta.len() <= hash_cap {
        use std::io::Read;
        let mut head = [0u8; 8000];
        let n = std::fs::File::open(&full).ok().and_then(|mut f| f.read(&mut head).ok()).unwrap_or(0);
        if !looks_binary(&head[..n]) {
            sha = hash_file(&full, hash_cap);
        }
    }
    Some(IndexEntry { path: rel.to_string(), size: meta.len(), mtime_ms: mtime_ms(&meta), sha256: sha })
}

/// Walk a directory with the built-in ignore rules. Paths are relative to `root`.
pub(crate) fn walk(root: &Path, start_rel: &str, max: usize, out: &mut Vec<String>) {
    let mut stack = vec![start_rel.to_string()];
    while let Some(rel_dir) = stack.pop() {
        let dir = if rel_dir.is_empty() { root.to_path_buf() } else { root.join(&rel_dir) };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            let rel = if rel_dir.is_empty() { name.clone() } else { format!("{rel_dir}/{name}") };
            if ft.is_dir() {
                if name == ".git" || is_noise_dir(&name) || is_generated_dir(&name) {
                    continue;
                }
                stack.push(rel);
            } else if !is_noise_file(&name) {
                out.push(rel);
                if out.len() >= max {
                    return;
                }
            }
        }
    }
}

impl FileIndex {
    /// Build the index from scratch.
    pub async fn build(root: &Path, project_id: &str, options: IndexOptions) -> Result<FileIndex, IndexError> {
        let is_git = git::is_repo(root).await;
        let mut files: Vec<String> = if is_git {
            git::list_files(root).await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let root_buf = root.to_path_buf();
        let max = options.max_files;
        let cap = options.hash_cap;
        let walk_root = !is_git;
        let (entries, truncated) = tokio::task::spawn_blocking(move || {
            if walk_root {
                walk(&root_buf, "", max, &mut files);
            }
            let truncated = files.len() >= max;
            files.truncate(max);
            let mut entries = BTreeMap::new();
            for rel in files {
                if let Some(e) = make_entry(&root_buf, &rel, cap) {
                    entries.insert(rel, e);
                }
            }
            (entries, truncated)
        })
        .await
        .map_err(|e| IndexError::Task(e.to_string()))?;
        Ok(FileIndex {
            project_id: project_id.to_string(),
            root: root.to_path_buf(),
            git: is_git,
            built_at: now_unix(),
            truncated,
            options,
            entries,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn get(&self, rel: &str) -> Option<&IndexEntry> {
        self.entries.get(rel)
    }
    pub fn entries(&self) -> impl Iterator<Item = &IndexEntry> {
        self.entries.values()
    }
    pub fn paths(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Update the index for `changed` paths (project-relative; files or directories, existing or
    /// deleted) and report what changed.
    pub async fn reindex_incremental(&mut self, changed: &[String]) -> IndexUpdate {
        let root = self.root.clone();
        let cap = self.options.hash_cap;
        let max = self.options.max_files;
        let mut candidates: Vec<String> = Vec::new();
        let mut removed_roots: Vec<String> = Vec::new();
        {
            let root2 = root.clone();
            let skip_generated = !self.git;
            let changed: Vec<String> = changed
                .iter()
                .filter(|p| chalk_protocol::is_safe_relative_path(p))
                .map(|p| normalize_rel(p).trim_end_matches('/').to_string())
                .filter(|p| !p.is_empty())
                .collect();
            let (c, r) = tokio::task::spawn_blocking(move || {
                let mut cands = Vec::new();
                let mut gone = Vec::new();
                for rel in changed {
                    if rel == ".git" || rel.starts_with(".git/") || is_noise_path(&rel) {
                        continue;
                    }
                    if skip_generated && rel.split('/').any(is_generated_dir) {
                        continue;
                    }
                    match std::fs::symlink_metadata(root2.join(&rel)) {
                        Ok(m) if m.is_dir() => {
                            gone.push(rel.clone()); // re-add whatever is still there below
                            walk(&root2, &rel, max, &mut cands);
                        }
                        Ok(_) => cands.push(rel),
                        Err(_) => gone.push(rel),
                    }
                }
                (cands, gone)
            })
            .await
            .unwrap_or_default();
            candidates.extend(c);
            removed_roots.extend(r);
        }

        // In a repository, git decides what is visible (honouring every .gitignore).
        if self.git && !candidates.is_empty()
            && let Ok(visible) = git::visible_among(&root, &candidates).await {
                let visible: std::collections::BTreeSet<String> = visible.into_iter().collect();
                candidates.retain(|c| visible.contains(c));
            }
        candidates.sort();
        candidates.dedup();

        let mut update = IndexUpdate::default();
        // Entries at or below a path that no longer exists, or below a directory that was re-walked,
        // are dropped unless the walk found them again.
        let still_there: std::collections::BTreeSet<&String> = candidates.iter().collect();
        let doomed: Vec<String> = self
            .entries
            .keys()
            .filter(|k| {
                removed_roots.iter().any(|r| *k == r || k.starts_with(&format!("{r}/"))) && !still_there.contains(k)
            })
            .cloned()
            .collect();
        // A changed single file that became ignored is removed as well.
        let ignored_now: Vec<String> = changed
            .iter()
            .map(|p| normalize_rel(p).trim_end_matches('/').to_string())
            .filter(|p| self.entries.contains_key(p) && !still_there.contains(p) && root.join(p).is_file())
            .collect();
        for k in doomed.into_iter().chain(ignored_now) {
            if self.entries.remove(&k).is_some() {
                update.removed.push(k);
            }
        }

        let root3 = root.clone();
        let to_hash = candidates.clone();
        let fresh: Vec<IndexEntry> = tokio::task::spawn_blocking(move || {
            to_hash.iter().filter_map(|rel| make_entry(&root3, rel, cap)).collect()
        })
        .await
        .unwrap_or_default();
        for entry in fresh {
            match self.entries.get(&entry.path) {
                None => update.added.push(entry.path.clone()),
                Some(old) if old != &entry => update.modified.push(entry.path.clone()),
                Some(_) => {}
            }
            self.entries.insert(entry.path.clone(), entry);
        }
        update.removed.sort();
        update.removed.dedup();
        for p in update.added.iter().chain(&update.modified).chain(&update.removed) {
            if is_summary_relevant(p) && !update.summary_relevant.contains(p) {
                update.summary_relevant.push(p.clone());
            }
        }
        self.built_at = now_unix();
        update
    }

    /// Where this project's index lives.
    pub fn store_path(dev: &DevDir, project_id: &str) -> Result<PathBuf, DevDirError> {
        Ok(dev.index_dir(project_id)?.join("files.json"))
    }

    /// Persist the index atomically.
    pub fn save(&self, dev: &DevDir) -> Result<(), DevDirError> {
        let file = IndexFile {
            version: 1,
            project_id: self.project_id.clone(),
            root: self.root.to_string_lossy().into_owned(),
            git: self.git,
            built_at: self.built_at,
            truncated: self.truncated,
            entries: self
                .entries
                .values()
                .map(|e| (e.path.clone(), e.size, e.mtime_ms, e.sha256.clone()))
                .collect(),
        };
        write_json_atomic(&Self::store_path(dev, &self.project_id)?, &file)
    }

    /// Load a saved index; `Ok(None)` when none exists (or it belongs to another root).
    pub fn load(dev: &DevDir, project_id: &str, root: &Path, options: IndexOptions) -> Result<Option<FileIndex>, DevDirError> {
        let Some(file): Option<IndexFile> = read_json(&Self::store_path(dev, project_id)?)? else {
            return Ok(None);
        };
        if file.version != 1 || Path::new(&file.root) != root {
            return Ok(None);
        }
        Ok(Some(FileIndex {
            project_id: file.project_id,
            root: root.to_path_buf(),
            git: file.git,
            built_at: file.built_at,
            truncated: file.truncated,
            options,
            entries: file
                .entries
                .into_iter()
                .map(|(path, size, mtime_ms, sha256)| (path.clone(), IndexEntry { path, size, mtime_ms, sha256 }))
                .collect(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_and_git_state_paths() {
        for p in ["node_modules", "node_modules/x/y.js", "a/target", "a/target/debug/b", ".git/objects/ab/cd", ".git/logs/HEAD", ".DS_Store", "src/.main.rs.swp", "notes~"] {
            assert!(is_noise_path(p), "{p}");
        }
        for p in ["src/main.rs", ".git/HEAD", ".git/refs/heads/main", ".git/index", ".gitignore", "docs/target.md"] {
            assert!(!is_noise_path(p), "{p}");
        }
        assert!(is_git_state_path(".git/HEAD") && is_git_state_path(".git/refs/heads/x") && !is_git_state_path(".git/HEAD.lock"));
        assert!(!is_git_state_path(".git/objects/ab"));
    }

    #[test]
    fn summary_relevance() {
        for p in ["Cargo.toml", "crates/a/Cargo.toml", "package.json", "src/main.rs", "Makefile"] {
            assert!(is_summary_relevant(p), "{p}");
        }
        for p in ["src/util.rs", "node_modules/x/package.json", "docs/a/b/c/package.json", "src/components/Button.tsx"] {
            assert!(!is_summary_relevant(p), "{p}");
        }
    }
}
