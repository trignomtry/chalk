//! The agent's **dedicated development directory**: the one place on the person's computer that
//! Chalk owns. `$CHALK_AGENT_HOME`, or `~/.chalk/build-pro/` when that is not set.
//!
//! ```text
//! config.json         agent settings (server URL, device name, tunables)
//! credentials.json    device token (0600)
//! registry.json       cached knowledge about connected projects
//! roots.json          locations the person authorised for project discovery
//! tasks/<task_id>/    meta.json, events.jsonl, baseline.json …
//! logs/               agent logs
//! tmp/                scratch space
//! index/<project_id>/ the local file index
//! locks/              task lease files
//! outbox/             events waiting to be delivered to the cloud
//! projects/           where Chalk creates *brand-new* projects for non-technical people.
//!                     Existing repositories are never moved here.
//! ```
//!
//! Directories are created `0700` and files `0600`; every JSON file is written atomically
//! (temporary file in the same directory, `fsync`, `rename`) so a crash or a second process can
//! never observe a half-written file.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Environment variable that relocates the development directory.
pub const HOME_ENV: &str = "CHALK_AGENT_HOME";

/// Errors from the development directory.
#[derive(Debug)]
pub enum DevDirError {
    /// No home directory and no `CHALK_AGENT_HOME`, so there is nowhere to keep state.
    NoHome,
    /// An id used as a directory name was empty or contained path separators / dots.
    InvalidId(String),
    Io { path: PathBuf, source: std::io::Error },
    Json { path: PathBuf, source: serde_json::Error },
}

impl fmt::Display for DevDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DevDirError::NoHome => write!(f, "cannot find a home directory; set {HOME_ENV} to choose where the agent keeps its files"),
            DevDirError::InvalidId(id) => write!(f, "'{id}' is not a valid id for a directory name"),
            DevDirError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            DevDirError::Json { path, source } => write!(f, "{} is not valid JSON: {source}", path.display()),
        }
    }
}

impl std::error::Error for DevDirError {}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> DevDirError + '_ {
    move |source| DevDirError::Io { path: path.to_path_buf(), source }
}

/// Agent settings stored in `config.json`. Unknown keys are preserved so a newer agent's settings
/// survive being rewritten by an older one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentConfig {
    /// Base URL of Chalk Cloud (`https://…`), as given when pairing.
    pub server_url: Option<String>,
    /// Name shown for this computer in Chalk.
    pub device_name: Option<String>,
    /// Seconds after which cached project knowledge counts as stale.
    pub freshness_ttl_secs: i64,
    /// Seconds without a heartbeat after which a task lease can be reclaimed.
    pub lease_stale_secs: u64,
    /// Preferred coding engine id.
    pub default_engine: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            server_url: None,
            device_name: None,
            freshness_ttl_secs: 15 * 60,
            lease_stale_secs: 120,
            default_engine: None,
            extra: BTreeMap::new(),
        }
    }
}

/// The paired device's credentials, stored in `credentials.json` with mode `0600`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    pub device_id: String,
    /// The long-lived device token. Never logged, never sent anywhere but the paired server.
    pub token: String,
    pub username: Option<String>,
    pub server_url: String,
}

/// Handle on the development directory. Cheap to clone.
#[derive(Debug, Clone)]
pub struct DevDir {
    root: PathBuf,
}

impl DevDir {
    /// `$CHALK_AGENT_HOME` or `~/.chalk/build-pro/`.
    pub fn default_path() -> Result<PathBuf, DevDirError> {
        Self::default_path_with(|k| std::env::var(k).ok())
    }

    /// [`default_path`](Self::default_path) with an injectable environment (for tests).
    pub fn default_path_with(get_env: impl Fn(&str) -> Option<String>) -> Result<PathBuf, DevDirError> {
        if let Some(p) = get_env(HOME_ENV).filter(|p| !p.trim().is_empty()) {
            return Ok(PathBuf::from(p));
        }
        #[cfg(windows)]
        let home = get_env("USERPROFILE");
        #[cfg(not(windows))]
        let home = get_env("HOME");
        let home = home.filter(|h| !h.is_empty()).ok_or(DevDirError::NoHome)?;
        Ok(PathBuf::from(home).join(".chalk").join("build-pro"))
    }

    /// Open (creating if needed) the default development directory.
    pub fn open_default() -> Result<DevDir, DevDirError> {
        Self::open(Self::default_path()?)
    }

    /// Open `path` as a development directory, creating the whole layout with `0700` directories.
    pub fn open(path: impl Into<PathBuf>) -> Result<DevDir, DevDirError> {
        let root = path.into();
        create_dir_private(&root)?;
        let dev = DevDir { root };
        for dir in [
            dev.tasks_dir(),
            dev.logs_dir(),
            dev.tmp_dir(),
            dev.index_root(),
            dev.locks_dir(),
            dev.outbox_dir(),
            dev.projects_dir(),
        ] {
            create_dir_private(&dir)?;
        }
        Ok(dev)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn credentials_path(&self) -> PathBuf {
        self.root.join("credentials.json")
    }
    pub fn registry_path(&self) -> PathBuf {
        self.root.join("registry.json")
    }
    pub fn roots_path(&self) -> PathBuf {
        self.root.join("roots.json")
    }
    pub fn tasks_dir(&self) -> PathBuf {
        self.root.join("tasks")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }
    pub fn locks_dir(&self) -> PathBuf {
        self.root.join("locks")
    }
    pub fn outbox_dir(&self) -> PathBuf {
        self.root.join("outbox")
    }
    /// Where brand-new projects for non-technical people are created.
    pub fn projects_dir(&self) -> PathBuf {
        self.root.join("projects")
    }
    fn index_root(&self) -> PathBuf {
        self.root.join("index")
    }

    /// `tasks/<task_id>/` (created on demand). The id must be a plain identifier.
    pub fn task_dir(&self, task_id: &str) -> Result<PathBuf, DevDirError> {
        let dir = self.tasks_dir().join(checked_component(task_id)?);
        create_dir_private(&dir)?;
        Ok(dir)
    }

    /// `index/<project_id>/` (created on demand).
    pub fn index_dir(&self, project_id: &str) -> Result<PathBuf, DevDirError> {
        let dir = self.index_root().join(checked_component(project_id)?);
        create_dir_private(&dir)?;
        Ok(dir)
    }

    /// Atomically write `value` as pretty JSON to `path` (mode `0600`).
    pub fn write_json_atomic<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), DevDirError> {
        write_json_atomic(path, value)
    }

    /// Read a JSON file; `Ok(None)` when it does not exist.
    pub fn read_json<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>, DevDirError> {
        read_json(path)
    }

    /// Load `config.json`, or the defaults when it does not exist yet.
    pub fn load_config(&self) -> Result<AgentConfig, DevDirError> {
        Ok(self.read_json(&self.config_path())?.unwrap_or_default())
    }

    pub fn save_config(&self, config: &AgentConfig) -> Result<(), DevDirError> {
        self.write_json_atomic(&self.config_path(), config)
    }

    pub fn load_credentials(&self) -> Result<Option<Credentials>, DevDirError> {
        self.read_json(&self.credentials_path())
    }

    pub fn save_credentials(&self, credentials: &Credentials) -> Result<(), DevDirError> {
        self.write_json_atomic(&self.credentials_path(), credentials)
    }

    /// Forget the device token (after unpairing).
    pub fn clear_credentials(&self) -> Result<(), DevDirError> {
        match std::fs::remove_file(self.credentials_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err(&self.credentials_path())(e)),
        }
    }
}

/// Is `id` usable as one path component (letters, digits, `_`, `-` and inner dots only, at most
/// 128 characters, not starting with a dot)? Project and task ids must pass this before they are
/// used in file names.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn checked_component(id: &str) -> Result<&str, DevDirError> {
    if is_valid_id(id) { Ok(id) } else { Err(DevDirError::InvalidId(id.to_string())) }
}

/// Create a directory (and parents) readable only by the owner.
pub fn create_dir_private(path: &Path) -> Result<(), DevDirError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(io_err(path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A pre-existing directory keeps its mode from `create`; tighten the ones we own.
        if let Ok(meta) = std::fs::metadata(path)
            && meta.permissions().mode() & 0o077 != 0 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
            }
    }
    Ok(())
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to `path` atomically with mode `0600`: a temporary file in the same directory is
/// written and `fsync`ed, then renamed over the destination, and the directory is synced.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), DevDirError> {
    let dir = path.parent().ok_or_else(|| DevDirError::InvalidId(path.display().to_string()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(DevDirError::Io { path: path.to_path_buf(), source: e });
    }
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Serialise `value` as pretty JSON and [`write_atomic`] it.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), DevDirError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|source| DevDirError::Json { path: path.to_path_buf(), source })?;
    bytes.push(b'\n');
    write_atomic(path, &bytes)
}

/// Read and parse a JSON file; `Ok(None)` when it does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, DevDirError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|source| DevDirError::Json { path: path.to_path_buf(), source }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err(path)(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_path_prefers_env_override() {
        let p = DevDir::default_path_with(|k| (k == HOME_ENV).then(|| "/x/agent".to_string())).unwrap();
        assert_eq!(p, PathBuf::from("/x/agent"));
        let p = DevDir::default_path_with(|k| (k == "HOME" || k == "USERPROFILE").then(|| "/Users/me".to_string())).unwrap();
        assert_eq!(p, PathBuf::from("/Users/me/.chalk/build-pro"));
        assert!(matches!(DevDir::default_path_with(|_| None), Err(DevDirError::NoHome)));
    }

    #[test]
    fn ids_cannot_escape_the_directory() {
        for bad in ["", ".", "..", "../x", "a/b", ".hidden", "a b", "a\0b"] {
            assert!(checked_component(bad).is_err(), "{bad:?}");
        }
        assert!(checked_component("task_01-a.b").is_ok());
    }
}
