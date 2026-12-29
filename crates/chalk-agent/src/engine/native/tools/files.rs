//! What the file tools share: resolving paths, asking where policy needs a decision, and noticing
//! files that changed behind the model's back.

use super::super::Inner;
use super::super::util::deny_path_matches;
use super::ToolScope;
use crate::engine::PermissionKind;
use crate::policy::{Access, is_sensitive};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// What a file looked like when the model last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

pub(super) fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some(Stamp { modified: m.modified().ok(), len: m.len() })
}

/// The model knows the current content of this file.
pub(super) fn mark_seen(inner: &Inner, path: &Path) {
    let mut seen = inner.files_seen.lock().unwrap_or_else(|e| e.into_inner());
    match stamp(path) {
        Some(s) => seen.insert(path.to_path_buf(), s),
        None => seen.remove(path),
    };
}

/// Did the file change since the model last saw it? `false` when it never did.
pub(super) fn changed_since_seen(inner: &Inner, path: &Path) -> bool {
    let seen = inner.files_seen.lock().unwrap_or_else(|e| e.into_inner());
    seen.get(path).is_some_and(|s| stamp(path) != Some(*s))
}

/// A path as the model wrote it, resolved.
pub(super) struct Target {
    /// What the model (and the runner) call it.
    pub shown: String,
    pub absolute: PathBuf,
    needs_answer: bool,
}

pub(super) fn expand(requested: &str) -> String {
    let p = requested.trim().trim_start_matches("file://");
    if (p == "~" || p.starts_with("~/"))
        && let Some(home) = crate::util::home_dir()
    {
        return home.join(p.trim_start_matches('~').trim_start_matches('/')).to_string_lossy().into_owned();
    }
    p.to_string()
}

/// The engine's own folder for saved tool output: always readable and writable for the model.
fn scratch(inner: &Inner) -> PathBuf {
    std::fs::canonicalize(inner.engine_home.join("tmp")).unwrap_or_else(|_| inner.engine_home.join("tmp"))
}

pub(super) fn resolve(inner: &Inner, requested: &str, access: Access) -> Target {
    let shown = expand(requested);
    match inner.guard.resolve(&shown, access) {
        Ok(r) => {
            let in_git = access == Access::Write && r.relative.split('/').any(|c| c.eq_ignore_ascii_case(".git"));
            let needs_answer = r.sensitive || in_git || deny_path_matches(&inner.deny_paths, &r.relative, &shown);
            Target { shown, absolute: r.absolute, needs_answer }
        }
        Err(_) => {
            let p = Path::new(&shown);
            let joined = if p.is_absolute() { p.to_path_buf() } else { inner.project_root.join(p) };
            let lexical = crate::util::lexical_normalize(&joined);
            // Judge the place a link really leads to, not its name.
            let absolute = real_path(&lexical);
            let own = absolute.starts_with(scratch(inner));
            let allowed = access == Access::Read
                && !is_sensitive(&absolute.to_string_lossy())
                && inner.allowed_dirs.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| absolute.starts_with(d));
            Target { shown, absolute, needs_answer: !own && !allowed }
        }
    }
}

/// `path` with every existing part of it resolved.
fn real_path(path: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut at = path.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&at) {
            return rest.iter().rev().fold(real, |p, c| p.join(c));
        }
        let Some(name) = at.file_name().map(|n| n.to_os_string()) else { return path.to_path_buf() };
        rest.push(name);
        if !at.pop() {
            return path.to_path_buf();
        }
    }
}

/// Resolve a path to read, asking first where that is needed.
pub(super) async fn open(inner: &Arc<Inner>, requested: &str) -> Result<Target, String> {
    let target = resolve(inner, requested, Access::Read);
    if target.needs_answer {
        inner.request_permission(PermissionKind::Read, format!("Read {}", target.shown), None, vec![target.shown.clone()]).await?;
        let outside = !target.absolute.starts_with(&inner.project_root);
        if outside && !is_sensitive(&target.absolute.to_string_lossy()) && !target.absolute.starts_with(&inner.engine_home) {
            // One answer covers the folder: reading a library's sources is one decision, not fifty.
            let dir = if target.absolute.is_dir() { Some(target.absolute.as_path()) } else { target.absolute.parent() };
            if let Some(dir) = dir.filter(|d| d.components().count() > 3) {
                inner.allowed_dirs.lock().unwrap_or_else(|e| e.into_inner()).push(dir.to_path_buf());
            }
        }
    }
    Ok(target)
}

/// Resolve paths to change, asking once for all that need it.
pub(super) async fn open_for_change(inner: &Arc<Inner>, requested: &[String], scope: ToolScope) -> Result<Vec<Target>, String> {
    let targets: Vec<Target> = requested.iter().map(|p| resolve(inner, p, Access::Write)).collect();
    let own = scratch(inner);
    let asks = targets.iter().any(|t| t.needs_answer || (!scope.allow_edit && !t.absolute.starts_with(&own)));
    if asks {
        let shown: Vec<String> = targets.iter().map(|t| t.shown.clone()).collect();
        let creates = targets.iter().all(|t| !t.absolute.exists());
        let title = format!("{} {}", if creates { "Create" } else { "Edit" }, shown.join(", "));
        inner.request_permission(PermissionKind::Edit, title, None, shown).await?;
    }
    Ok(targets)
}

/// May a search show this file's lines without asking?
pub(super) fn searchable(inner: &Inner, path: &Path) -> bool {
    let rel = path.strip_prefix(&inner.project_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    !is_sensitive(&rel) && !deny_path_matches(&inner.deny_paths, &rel, &rel)
}

/// How a path is shown in results: relative to the project where possible.
pub(super) fn display(inner: &Inner, path: &Path) -> String {
    match path.strip_prefix(&inner.project_root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".into(),
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

fn is_script(path: &Path, text: &str) -> bool {
    text.starts_with("#!") || path.extension().is_some_and(|e| ["sh", "bash", "zsh"].iter().any(|s| e == *s))
}

/// Put new content in place of an existing file by renaming. A shell reads its script while it
/// runs, so changing a script in place breaks a build that is running it; this way that build keeps
/// the old version. Fails, changing nothing, where a rename would do more than that.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let real = std::fs::canonicalize(path)?;
    let meta = std::fs::metadata(&real)?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
        return Err(std::io::Error::other("the file has other names"));
    }
    if meta.permissions().readonly() {
        return Err(std::io::Error::other("the file is read-only"));
    }
    let tmp = real.with_file_name(format!(".chalk-{}.tmp", crate::util::random_hex(6)));
    let done = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| std::fs::set_permissions(&tmp, meta.permissions()))
        .and_then(|()| std::fs::rename(&tmp, &real));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Text of a file, and how to write it back unchanged where it isn't edited.
pub(super) struct TextFile {
    /// With `\n` line endings and without a byte-order mark.
    pub text: String,
    bom: bool,
    crlf: bool,
}

impl TextFile {
    pub fn empty() -> Self {
        TextFile { text: String::new(), bom: false, crlf: false }
    }

    pub fn read(path: &Path, shown: &str) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("File not found: {shown}"),
            _ => format!("Could not read {shown}: {e}"),
        })?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not a UTF-8 text file, so it can't be edited with this tool."))?;
        let bom = text.starts_with('\u{feff}');
        let text = text.trim_start_matches('\u{feff}');
        let pairs = text.matches("\r\n").count();
        // Only a file that uses CRLF throughout is converted; a mixed one is left as it is.
        let crlf = pairs > 0 && pairs == text.matches('\n').count();
        Ok(TextFile { text: if crlf { text.replace("\r\n", "\n") } else { text.to_string() }, bom, crlf })
    }

    pub fn write(&self, path: &Path, shown: &str, text: &str) -> Result<(), String> {
        let mut out = String::with_capacity(text.len() + 3);
        if self.bom {
            out.push('\u{feff}');
        }
        if self.crlf {
            out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
        } else {
            out.push_str(text);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Could not create the folder for {shown}: {e}"))?;
        }
        if is_script(path, &out) && replace(path, out.as_bytes()).is_ok() {
            return Ok(());
        }
        std::fs::write(path, out).map_err(|e| format!("Could not write {shown}: {e}"))
    }
}
