//! Guarded file operations for every edit the agent itself performs.
//!
//! The person may be editing the same files. These functions make sure the agent **never silently
//! overwrites** their work:
//!
//! 1. [`read_file`] returns the text together with a *version* (SHA-256 of the exact bytes).
//! 2. [`guarded_write`] takes the version the edit was based on ([`Expect::Version`]) or
//!    [`Expect::Absent`] for a new file. It writes to a temporary file in the same directory,
//!    re-hashes the target **immediately before** the atomic `rename`, and returns
//!    [`EditError::Changed`] instead of replacing a file that changed in between. The caller must
//!    then re-read and revalidate its edit against the new content.
//! 3. [`guarded_delete`] works the same way.
//!
//! Every path goes through the [`PathGuard`]: no escapes from the project, no symlink tricks, no
//! writes under `.git/`, and sensitive files (`.env`, keys, …) are refused for both reading and
//! writing. Reads also refuse binary files and files over the size cap, with errors that say why.
//!
//! The re-check and the rename are two system calls, so a writer that lands in that microsecond
//! window can still lose; plain POSIX offers no compare-and-swap rename. The window is as small as
//! it can be made without file locking, and creating a *new* file is fully atomic (hard link, which
//! fails if the name appeared).

use crate::policy::{PathError, PathGuard};
use crate::util::{hash_file, looks_binary, sha256_hex};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Size limits for reads and writes.
#[derive(Debug, Clone)]
pub struct EditLimits {
    /// Largest file [`read_file`] returns.
    pub max_read_bytes: u64,
    /// Largest content [`guarded_write`] accepts.
    pub max_write_bytes: u64,
}

impl Default for EditLimits {
    fn default() -> Self {
        Self { max_read_bytes: 2 * 1024 * 1024, max_write_bytes: 8 * 1024 * 1024 }
    }
}

/// Largest existing file that will be hashed to check a version.
const MAX_HASH_BYTES: u64 = 64 * 1024 * 1024;

/// What the caller believes the file looks like right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// The file does not exist yet.
    Absent,
    /// The file exists with exactly this content version (SHA-256 hex of its bytes).
    Version(String),
}

/// Why a guarded operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    Path(PathError),
    /// A sensitive file (`.env`, keys, …); never read or written by the agent.
    Sensitive { path: String },
    TooLarge { path: String, size: u64, limit: u64 },
    Binary { path: String },
    NotUtf8 { path: String },
    NotFound { path: String },
    NotAFile { path: String },
    /// The file is not in the state the caller expected: re-read it and revalidate the edit.
    Changed { path: String, expected: String, actual: Option<String> },
    BadExpectation(String),
    Io(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Path(e) => write!(f, "{e}"),
            EditError::Sensitive { path } => {
                write!(f, "'{path}' may contain secrets and is never read or changed by the agent")
            }
            EditError::TooLarge { path, size, limit } => {
                write!(f, "'{path}' is {size} bytes, over the {limit} byte limit")
            }
            EditError::Binary { path } => write!(f, "'{path}' is a binary file, not text"),
            EditError::NotUtf8 { path } => write!(f, "'{path}' is not valid UTF-8 text"),
            EditError::NotFound { path } => write!(f, "'{path}' does not exist"),
            EditError::NotAFile { path } => write!(f, "'{path}' is not a regular file"),
            EditError::Changed { path, expected, actual } => {
                let short = |s: &str| s.chars().take(10).collect::<String>();
                match actual {
                    Some(a) => write!(
                        f,
                        "'{path}' changed since it was read (expected {}, found {}). Read it again and redo the edit.",
                        short(expected),
                        short(a)
                    ),
                    None => write!(
                        f,
                        "'{path}' no longer exists or appeared unexpectedly (expected {}). Read it again and redo the edit.",
                        short(expected)
                    ),
                }
            }
            EditError::BadExpectation(m) => f.write_str(m),
            EditError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for EditError {}

impl From<PathError> for EditError {
    fn from(e: PathError) -> Self {
        EditError::Path(e)
    }
}

fn io(path: &Path, e: std::io::Error) -> EditError {
    EditError::Io(format!("{}: {e}", path.display()))
}

/// A text file with the version it was read at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    /// Project-relative path.
    pub relative: String,
    pub text: String,
    /// SHA-256 hex of the exact bytes read: pass it back as [`Expect::Version`].
    pub version: String,
    pub size: u64,
}

/// What a successful write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    pub relative: String,
    /// Version of the content now on disk.
    pub version: String,
    pub created: bool,
    pub bytes: u64,
}

/// Read a text file inside the project with the default limits.
pub fn read_file(guard: &PathGuard, rel: &str) -> Result<FileContent, EditError> {
    read_file_with(guard, rel, &EditLimits::default())
}

/// [`read_file`] with explicit limits. Refuses sensitive, over-size, binary and non-UTF-8 files.
pub fn read_file_with(guard: &PathGuard, rel: &str, limits: &EditLimits) -> Result<FileContent, EditError> {
    let r = guard.resolve_read(rel)?;
    if r.sensitive {
        return Err(EditError::Sensitive { path: r.relative });
    }
    let meta = std::fs::metadata(&r.absolute).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            EditError::NotFound { path: r.relative.clone() }
        } else {
            io(&r.absolute, e)
        }
    })?;
    if !meta.is_file() {
        return Err(EditError::NotAFile { path: r.relative });
    }
    if meta.len() > limits.max_read_bytes {
        return Err(EditError::TooLarge { path: r.relative, size: meta.len(), limit: limits.max_read_bytes });
    }
    let bytes = std::fs::read(&r.absolute).map_err(|e| io(&r.absolute, e))?;
    if looks_binary(&bytes[..bytes.len().min(8000)]) {
        return Err(EditError::Binary { path: r.relative });
    }
    let version = sha256_hex(&bytes);
    let size = bytes.len() as u64;
    let text = String::from_utf8(bytes).map_err(|_| EditError::NotUtf8 { path: r.relative.clone() })?;
    Ok(FileContent { relative: r.relative, text, version, size })
}

/// The current version (content hash) of a file; `None` when it does not exist. Refuses
/// sensitive files so that even a hash of a secret is not computed on request.
pub fn file_version(guard: &PathGuard, rel: &str) -> Result<Option<String>, EditError> {
    let r = guard.resolve_read(rel)?;
    if r.sensitive {
        return Err(EditError::Sensitive { path: r.relative });
    }
    current_version(&r.absolute, &r.relative)
}

fn current_version(abs: &Path, rel: &str) -> Result<Option<String>, EditError> {
    match std::fs::symlink_metadata(abs) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(abs, e)),
        Ok(m) if m.is_dir() => Err(EditError::NotAFile { path: rel.to_string() }),
        Ok(m) if m.len() > MAX_HASH_BYTES => {
            Err(EditError::TooLarge { path: rel.to_string(), size: m.len(), limit: MAX_HASH_BYTES })
        }
        Ok(_) => match hash_file(abs, MAX_HASH_BYTES) {
            Some(h) => Ok(Some(h)),
            None => Err(EditError::Io(format!("{} could not be read", abs.display()))),
        },
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_sibling(target: &Path) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    target.with_file_name(format!(
        ".{name}.chalk-tmp-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

fn check_expectation(abs: &Path, rel: &str, expect: &Expect) -> Result<(), EditError> {
    let actual = current_version(abs, rel)?;
    match (expect, &actual) {
        (Expect::Absent, None) => Ok(()),
        (Expect::Absent, Some(a)) => {
            Err(EditError::Changed { path: rel.to_string(), expected: "(a new file)".to_string(), actual: Some(a.clone()) })
        }
        (Expect::Version(v), Some(a)) if v == a => Ok(()),
        (Expect::Version(v), other) => {
            Err(EditError::Changed { path: rel.to_string(), expected: v.clone(), actual: other.clone() })
        }
    }
}

/// Write `content` to `rel` if (and only if) the file is still in the state `expect` describes.
pub fn guarded_write(guard: &PathGuard, rel: &str, expect: Expect, content: &[u8]) -> Result<WriteReceipt, EditError> {
    guarded_write_with(guard, rel, expect, content, &EditLimits::default())
}

/// [`guarded_write`] with explicit limits.
pub fn guarded_write_with(
    guard: &PathGuard,
    rel: &str,
    expect: Expect,
    content: &[u8],
    limits: &EditLimits,
) -> Result<WriteReceipt, EditError> {
    let r = guard.resolve_write(rel)?;
    if r.sensitive {
        return Err(EditError::Sensitive { path: r.relative });
    }
    if r.relative.is_empty() {
        return Err(EditError::NotAFile { path: ".".to_string() });
    }
    if content.len() as u64 > limits.max_write_bytes {
        return Err(EditError::TooLarge { path: r.relative, size: content.len() as u64, limit: limits.max_write_bytes });
    }
    let target = r.absolute.clone();
    // Fail fast before doing any work.
    check_expectation(&target, &r.relative, &expect)?;

    let dir = target.parent().ok_or_else(|| EditError::Io("path has no parent directory".into()))?;
    std::fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
    // Creating directories may have followed a path we have not seen; verify we are still inside.
    guard.resolve_write(rel)?;

    let existing_meta = std::fs::metadata(&target).ok();
    let tmp = temp_sibling(&target);
    let created = existing_meta.is_none();
    let result = (|| -> Result<(), EditError> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| io(&tmp, e))?;
        if let Some(meta) = &existing_meta {
            // Keep the permissions (executable bit, read-only group, …) of the file being replaced.
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        file.write_all(content).map_err(|e| io(&tmp, e))?;
        file.sync_all().map_err(|e| io(&tmp, e))?;
        drop(file);

        match &expect {
            Expect::Absent => {
                // A hard link fails if the name appeared in the meantime: atomic "create if absent".
                match std::fs::hard_link(&tmp, &target) {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&tmp);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        let actual = current_version(&target, &r.relative).ok().flatten();
                        return Err(EditError::Changed {
                            path: r.relative.clone(),
                            expected: "(a new file)".to_string(),
                            actual,
                        });
                    }
                    Err(_) => {
                        // No hard links on this filesystem: check, then rename.
                        check_expectation(&target, &r.relative, &expect)?;
                        std::fs::rename(&tmp, &target).map_err(|e| io(&target, e))?;
                    }
                }
            }
            Expect::Version(_) => {
                // The last look before replacing: re-hash right now.
                check_expectation(&target, &r.relative, &expect)?;
                std::fs::rename(&tmp, &target).map_err(|e| io(&target, e))?;
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(WriteReceipt {
        relative: r.relative,
        version: sha256_hex(content),
        created,
        bytes: content.len() as u64,
    })
}

/// Delete `rel` if its content is still the version the caller saw.
pub fn guarded_delete(guard: &PathGuard, rel: &str, expected_version: &str) -> Result<(), EditError> {
    let r = guard.resolve_write(rel)?;
    if r.sensitive {
        return Err(EditError::Sensitive { path: r.relative });
    }
    if r.relative.is_empty() {
        return Err(EditError::NotAFile { path: ".".to_string() });
    }
    if !r.exists {
        return Err(EditError::NotFound { path: r.relative });
    }
    let meta = std::fs::symlink_metadata(&r.absolute).map_err(|e| io(&r.absolute, e))?;
    if !meta.is_file() {
        return Err(EditError::NotAFile { path: r.relative });
    }
    check_expectation(&r.absolute, &r.relative, &Expect::Version(expected_version.to_string()))?;
    std::fs::remove_file(&r.absolute).map_err(|e| io(&r.absolute, e))
}
