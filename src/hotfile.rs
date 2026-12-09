//! A JSON configuration file that is written with every default on first start and re-read within
//! a few seconds of being edited, without a restart.
//!
//! `usage.rs` (`limits.json`) and `routing.rs` (`routing.json`) share this so both behave the same
//! way: a missing file is created (mode `0600`) with all defaults so every knob is visible, an
//! invalid edit keeps the previous good value and logs a warning, and nothing about the file's
//! location or contents is ever compiled into a client.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

/// How often the file's modification time is looked at.
const CHECK_EVERY: Duration = Duration::from_secs(3);

/// A value that lives in a hot-reloadable file.
pub trait HotConfig: Sized + Send + Sync + 'static {
    /// Parses the file's text. An error keeps the previous value.
    fn parse(text: &str) -> Result<Self, String>;
    /// What a new file is created with.
    fn default_text() -> String;
    /// The value used before any file has been read (and when there is no file at all).
    fn fallback() -> Self;
    /// For a file written by an older Chalk: the same file with the settings it lacks added at
    /// their defaults (nothing it already says is changed), so every knob is visible after an
    /// update. `None` when there is nothing to add or the file is not usable.
    fn upgrade(_text: &str) -> Option<String> {
        None
    }
}

/// Adds to `given` every setting in `defaults` that it does not mention, as `Some(text)` when
/// that changed anything and the result still parses. Used by `HotConfig::upgrade`.
pub fn add_missing_defaults<T: HotConfig>(defaults: serde_json::Value, given: &str) -> Option<String> {
    let given: serde_json::Value = serde_json::from_str(given).ok()?;
    if !given.is_object() {
        return None;
    }
    let mut merged = defaults;
    merge_defaults(&mut merged, given.clone());
    if merged == given {
        return None;
    }
    let text = serde_json::to_string_pretty(&merged).ok()?;
    T::parse(&text).ok().map(|_| text)
}

struct Inner<T> {
    value: Arc<T>,
    mtime: Option<SystemTime>,
    /// When the file was last looked at. `None` forces the next read.
    checked: Option<Instant>,
}

pub struct HotFile<T: HotConfig> {
    path: Option<PathBuf>,
    label: &'static str,
    inner: Mutex<Inner<T>>,
}

impl<T: HotConfig> HotFile<T> {
    /// Opens (creating, with defaults, if missing) the file at `path`. `None` means "no file":
    /// the fallback value is used and never reloaded.
    pub fn open(path: Option<PathBuf>, label: &'static str) -> Self {
        if let Some(p) = &path {
            if !p.exists() {
                if let Err(e) = atomic_write(p, T::default_text().as_bytes()) {
                    eprintln!("{label}: could not create {}: {e}", p.display());
                }
            } else if let Some(text) = fs::read_to_string(p).ok().and_then(|t| T::upgrade(&t)) {
                match atomic_write(p, text.as_bytes()) {
                    Ok(()) => println!("{label}: added the new default settings to {}", p.display()),
                    Err(e) => eprintln!("{label}: could not update {}: {e}", p.display()),
                }
            }
        }
        let file = HotFile {
            path,
            label,
            inner: Mutex::new(Inner {
                value: Arc::new(T::fallback()),
                mtime: None,
                checked: None,
            }),
        };
        let _ = file.get();
        file
    }

    /// A value that never changes and has no file. For tests and fixed setups.
    pub fn fixed(value: T) -> Self {
        HotFile {
            path: None,
            label: "config",
            inner: Mutex::new(Inner {
                value: Arc::new(value),
                mtime: None,
                checked: Some(Instant::now()),
            }),
        }
    }

    /// The current value, re-read from disk when the file changed.
    pub fn get(&self) -> Arc<T> {
        let mut f = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if f.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return f.value.clone();
        }
        f.checked = Some(Instant::now());
        if let Some(path) = &self.path {
            let mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
            if mtime != f.mtime {
                match fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| T::parse(&t)) {
                    Ok(value) => {
                        if f.mtime.is_some() {
                            println!("{}: reloaded {}", self.label, path.display());
                        }
                        f.value = Arc::new(value);
                    }
                    Err(e) => eprintln!(
                        "{}: {} is not usable ({e}); keeping the previous settings",
                        self.label,
                        path.display()
                    ),
                }
                f.mtime = mtime;
            }
        }
        f.value.clone()
    }

    /// Makes the next `get` look at the file regardless of the check interval. For tests.
    #[cfg(test)]
    pub fn invalidate(&self) {
        let mut f = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f.checked = None;
        f.mtime = None;
    }
}

/// Writes `bytes` to `path` through a temporary file (mode `0600`) and an atomic rename.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

/// Merges `given` into `into` field by field, so a file that mentions one setting never resets the
/// others to something other than their built-in default. Explicit `null`s are kept (they mean
/// "inherit" to the files that use them).
pub fn merge_defaults(into: &mut serde_json::Value, given: serde_json::Value) {
    use serde_json::Value;
    match (into, given) {
        (Value::Object(dst), Value::Object(src)) => {
            for (k, v) in src {
                match dst.get_mut(&k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge_defaults(slot, v),
                    _ => {
                        dst.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

/// `$name` if set and non-empty, else `dir/default_file`.
pub fn path_from_env(name: &str, dir: &Path, default_file: &str) -> PathBuf {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join(default_file))
}
