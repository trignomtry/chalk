//! The security core of the agent: what it may touch and what it may run.
//!
//! * [`PathGuard`] resolves every path the agent reads or writes to a canonical location **inside**
//!   a connected project.
//! * [`Policy`] holds one project's [`Grants`]. The cloud may only [`tighten`](Policy::tighten) them;
//!   widening ([`set_local`](Policy::set_local)) is a local, human action.
//! * [`AuthorizedRoots`] are the folders the person allowed project discovery to look in.
//! * [`classify_command`] + [`evaluate`] turn a shell command into a [`Verdict`]: run it, ask the
//!   person first, or refuse. Destructive commands can never be approved "always".
//!
//! Everything here is pure policy plus a few `stat` calls; nothing in this module runs a command.

mod command;
mod shell;

pub use command::{AskInfo, Finding, Risk, RiskKind, Verdict, classify_command, evaluate};

use crate::devdir::{DevDir, DevDirError};
use crate::util::lexical_normalize;
use chalk_protocol::{Capability, GrantMode, Grants, default_grants};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Component, Path, PathBuf};

// ───────────────────────────── local authority ─────────────────────────────

/// Proof that a change originates on this computer (the CLI or the agent's own UI) and not from a
/// command that arrived from Chalk Cloud.
///
/// Operations that can *widen* what the agent may do take this token. The cloud command handler
/// must never construct one; `grep LocalAuthority` should only ever find CLI code.
#[derive(Debug, Clone, Copy)]
pub struct LocalAuthority(());

impl LocalAuthority {
    /// Assert that the caller is local code acting for the person at the keyboard.
    pub fn assert_local() -> Self {
        LocalAuthority(())
    }
}

// ───────────────────────────── sensitive files ─────────────────────────────

/// Is `path` a file the agent must not read into a prompt, send to the cloud or put in a diff?
///
/// This is [`chalk_protocol::is_sensitive_path`] plus these agent-side rules:
/// * `.git/config` and `.git/credentials` (remote URLs may embed tokens);
/// * `.envrc`, `.secrets`, shell/database history files, `.dockercfg`, `.boto`, `.s3cfg`,
///   `.vault-token`, `application_default_credentials.json`, `credentials.{toml,yml,yaml}`,
///   `secrets.toml`, `secret.{yml,yaml}`;
/// * `hosts.yml` inside a `gh` directory (GitHub CLI tokens);
/// * `*.tfvars`, `*.tfrc.json`, `*.secret`, `*.secrets`, `*.p8`, `*.pkcs12`, `*.keychain(-db)`.
///
/// Matching is on path components, case-insensitively; templates (`.env.example`) are not
/// sensitive.
pub fn is_sensitive(path: &str) -> bool {
    if chalk_protocol::is_sensitive_path(path) {
        return true;
    }
    let norm = path.replace('\\', "/").to_ascii_lowercase();
    let parts: Vec<&str> = norm.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let Some(&name) = parts.last() else {
        return false;
    };
    if parts.len() >= 2 {
        let parent = parts[parts.len() - 2];
        if parent == ".git" && matches!(name, "config" | "credentials") {
            return true;
        }
        if parent == "gh" && name == "hosts.yml" {
            return true;
        }
    }
    const EXACT: &[&str] = &[
        ".envrc",
        ".secrets",
        ".dockercfg",
        ".boto",
        ".s3cfg",
        ".vault-token",
        ".bash_history",
        ".zsh_history",
        ".psql_history",
        ".mysql_history",
        ".python_history",
        ".node_repl_history",
        ".rediscli_history",
        ".sqlite_history",
        "application_default_credentials.json",
        "credentials.toml",
        "credentials.yml",
        "credentials.yaml",
        "secrets.toml",
        "secret.yml",
        "secret.yaml",
    ];
    if EXACT.contains(&name) {
        return true;
    }
    const SUFFIXES: &[&str] = &[
        ".tfvars", ".tfrc.json", ".secret", ".secrets", ".p8", ".pkcs12", ".keychain", ".keychain-db",
    ];
    SUFFIXES.iter().any(|s| name.ends_with(s))
}

// ───────────────────────────── path guard ─────────────────────────────

/// What a path is being resolved for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// Create, modify or delete. Refused under `.git/`.
    Write,
}

/// Why a path was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// Empty path, NUL byte, or a `~` prefix (home is never expanded for the agent's own file access).
    Invalid(String),
    /// Resolves outside the project (`..`, or an absolute path elsewhere).
    OutsideProject { requested: String },
    /// Inside the project lexically, but a symbolic link leads outside it.
    SymlinkEscape { requested: String },
    /// A symbolic link whose target does not exist; writing through it could create a file anywhere.
    DanglingSymlink { requested: String },
    /// Writes under `.git/` are never allowed; use the git layer.
    GitInternal { requested: String },
    Io(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Invalid(why) => write!(f, "invalid path: {why}"),
            PathError::OutsideProject { requested } => write!(f, "'{requested}' is outside the project"),
            PathError::SymlinkEscape { requested } => {
                write!(f, "'{requested}' goes through a symbolic link that leads outside the project")
            }
            PathError::DanglingSymlink { requested } => {
                write!(f, "'{requested}' is a symbolic link to a file that does not exist")
            }
            PathError::GitInternal { requested } => {
                write!(f, "'{requested}' is inside .git, which is never written directly")
            }
            PathError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PathError {}

/// A path that passed the [`PathGuard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    /// Canonical absolute path (for a file that does not exist yet: canonical parent + file name).
    pub absolute: PathBuf,
    /// Project-relative, `/`-separated; empty for the project root itself.
    pub relative: String,
    pub exists: bool,
    /// The requested or the resolved path is sensitive (see [`is_sensitive`]).
    pub sensitive: bool,
}

/// Confines file access to one project root.
///
/// Resolution follows the operating system: the longest existing prefix of the path is
/// canonicalised (so `..` and symbolic links are resolved by the kernel, not guessed at
/// lexically), the not-yet-existing remainder is appended, and the result must lie inside the
/// canonical project root.
#[derive(Debug, Clone)]
pub struct PathGuard {
    root: PathBuf,
}

impl PathGuard {
    /// Guard for `project_root`, which must exist; it is canonicalised once here.
    pub fn new(project_root: impl AsRef<Path>) -> Result<Self, PathError> {
        let root = std::fs::canonicalize(project_root.as_ref())
            .map_err(|e| PathError::Io(format!("{}: {e}", project_root.as_ref().display())))?;
        if !root.is_dir() {
            return Err(PathError::Io(format!("{} is not a directory", root.display())));
        }
        Ok(PathGuard { root })
    }

    /// The canonical project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Is this (project-relative or absolute) path sensitive? Pure string check, no filesystem.
    pub fn is_sensitive(&self, requested: &str) -> bool {
        is_sensitive(requested)
    }

    /// Resolve `requested` (relative to the project root, or absolute) for `access`.
    pub fn resolve(&self, requested: &str, access: Access) -> Result<ResolvedPath, PathError> {
        if requested.is_empty() {
            return Err(PathError::Invalid("empty path".into()));
        }
        if requested.contains('\0') {
            return Err(PathError::Invalid("contains a NUL byte".into()));
        }
        if requested == "~" || requested.starts_with("~/") || requested.starts_with("~\\") {
            return Err(PathError::Invalid("'~' is not expanded; use a project-relative path".into()));
        }
        let req = Path::new(requested);
        let joined = if req.is_absolute() { req.to_path_buf() } else { self.root.join(req) };

        // Canonicalise the longest existing prefix; whatever is left must be plain names.
        let mut prefix = joined.clone();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let canonical_prefix = loop {
            match std::fs::canonicalize(&prefix) {
                Ok(c) => break c,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if std::fs::symlink_metadata(&prefix).is_ok() {
                        return Err(PathError::DanglingSymlink { requested: requested.to_string() });
                    }
                    match prefix.components().next_back() {
                        Some(Component::Normal(name)) => {
                            tail.push(name.to_os_string());
                            prefix.pop();
                        }
                        Some(Component::ParentDir) => {
                            return Err(PathError::Invalid(
                                "'..' after a path component that does not exist".into(),
                            ));
                        }
                        _ => return Err(PathError::Io(format!("cannot resolve '{requested}'"))),
                    }
                }
                Err(e) => return Err(PathError::Io(format!("{requested}: {e}"))),
            }
        };
        let exists = tail.is_empty();
        let mut absolute = canonical_prefix;
        for name in tail.iter().rev() {
            absolute.push(name);
        }

        if !absolute.starts_with(&self.root) {
            let lexical = lexical_normalize(&joined);
            return Err(if lexical.starts_with(&self.root) {
                PathError::SymlinkEscape { requested: requested.to_string() }
            } else {
                PathError::OutsideProject { requested: requested.to_string() }
            });
        }
        let rel_path = absolute.strip_prefix(&self.root).unwrap_or(Path::new(""));
        let relative = rel_path.to_string_lossy().replace('\\', "/");

        if access == Access::Write && relative.split('/').any(|c| c.eq_ignore_ascii_case(".git")) {
            return Err(PathError::GitInternal { requested: requested.to_string() });
        }
        let sensitive = is_sensitive(&relative) || is_sensitive(requested);
        Ok(ResolvedPath { absolute, relative, exists, sensitive })
    }

    /// [`resolve`](Self::resolve) for reading.
    pub fn resolve_read(&self, requested: &str) -> Result<ResolvedPath, PathError> {
        self.resolve(requested, Access::Read)
    }

    /// [`resolve`](Self::resolve) for writing (also refuses `.git/`).
    pub fn resolve_write(&self, requested: &str) -> Result<ResolvedPath, PathError> {
        self.resolve(requested, Access::Write)
    }

    /// Project-relative `/`-separated form of an absolute path that is already inside the project
    /// (lexically; no filesystem access). `None` when it is not inside.
    pub fn relative_of(&self, absolute: &Path) -> Option<String> {
        absolute
            .strip_prefix(&self.root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    }
}

// ───────────────────────────── grants ─────────────────────────────

/// Result of [`Policy::tighten`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TightenOutcome {
    Applied { from: GrantMode, to: GrantMode },
    /// Already at (or stricter than) the requested mode.
    NoChange,
    /// The request would have widened the grant; ignored (widening is local-only).
    IgnoredWidening { current: GrantMode, requested: GrantMode },
}

/// One project's permission table.
///
/// Strictness order is `Allow < Ask < Deny`. Chalk Cloud may only move a capability to a stricter
/// mode; anything else is ignored and reported as such.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Policy {
    grants: Grants,
}

impl Default for Policy {
    fn default() -> Self {
        Self { grants: default_grants() }
    }
}

fn strictness(mode: GrantMode) -> u8 {
    match mode {
        GrantMode::Allow => 0,
        GrantMode::Ask => 1,
        GrantMode::Deny => 2,
    }
}

impl Policy {
    /// Policy from stored grants; capabilities missing from the table take their default.
    pub fn new(mut grants: Grants) -> Self {
        for (cap, mode) in default_grants() {
            grants.entry(cap).or_insert(mode);
        }
        Policy { grants }
    }

    pub fn grants(&self) -> &Grants {
        &self.grants
    }

    pub fn into_grants(self) -> Grants {
        self.grants
    }

    pub fn mode(&self, capability: Capability) -> GrantMode {
        mode_of(&self.grants, capability)
    }

    /// Apply a `SetGrant` that arrived from the cloud: only `Ask` and `Deny` are honoured, and only
    /// when they do not loosen the current mode.
    pub fn tighten(&mut self, capability: Capability, requested: GrantMode) -> TightenOutcome {
        let current = self.mode(capability);
        if requested == GrantMode::Allow || strictness(requested) < strictness(current) {
            return TightenOutcome::IgnoredWidening { current, requested };
        }
        if requested == current {
            return TightenOutcome::NoChange;
        }
        self.grants.insert(capability, requested);
        TightenOutcome::Applied { from: current, to: requested }
    }

    /// Set a grant on this computer. May widen. Callers outside the CLI must not use this.
    pub fn set_local(&mut self, capability: Capability, mode: GrantMode, _authority: LocalAuthority) {
        self.grants.insert(capability, mode);
    }

    /// Honour `Decision::ApproveAlways` for the approval described by `ask`: the capability moves
    /// from `Ask` to `Allow`, but only when the approval is rememberable (never destructive
    /// operations, sensitive files, branch changes, pushes, deploys or privileged commands).
    /// Returns whether the grant changed.
    pub fn remember(&mut self, ask: &AskInfo) -> bool {
        match ask.capability {
            Some(cap) if ask.rememberable && self.mode(cap) == GrantMode::Ask => {
                self.grants.insert(cap, GrantMode::Allow);
                true
            }
            _ => false,
        }
    }

    /// Classify `command` and evaluate it against these grants in one step.
    pub fn check_command(&self, command: &str, cwd: &Path, project_root: &Path) -> (Risk, Verdict) {
        let risk = classify_command(command, cwd, project_root);
        let verdict = evaluate(&self.grants, &risk);
        (risk, verdict)
    }
}

/// Grant lookup that falls back to the default table, then to `Ask`.
pub(crate) fn mode_of(grants: &Grants, capability: Capability) -> GrantMode {
    grants
        .get(&capability)
        .copied()
        .or_else(|| default_grants().get(&capability).copied())
        .unwrap_or(GrantMode::Ask)
}

// ───────────────────────────── authorised roots ─────────────────────────────

/// Why a root could not be authorised.
#[derive(Debug)]
pub enum RootError {
    NotADirectory(PathBuf),
    /// The filesystem root or a top-level system folder such as `/Users`: far too broad to scan.
    TooBroad(PathBuf),
    Persist(DevDirError),
}

impl fmt::Display for RootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RootError::NotADirectory(p) => write!(f, "{} is not an existing folder", p.display()),
            RootError::TooBroad(p) => write!(
                f,
                "{} is too broad to search for projects; choose a more specific folder such as ~/dev",
                p.display()
            ),
            RootError::Persist(e) => write!(f, "could not save the list of folders: {e}"),
        }
    }
}

impl std::error::Error for RootError {}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RootsFile {
    roots: Vec<String>,
}

/// The folders the person authorised for project discovery, persisted in `roots.json`.
///
/// Only local code ([`add_local`](Self::add_local)) can add a root. The cloud can ask the agent to
/// discover projects, but only inside what is listed here; the whole filesystem is never scanned.
#[derive(Debug, Clone, Default)]
pub struct AuthorizedRoots {
    path: Option<PathBuf>,
    roots: Vec<PathBuf>,
}

impl AuthorizedRoots {
    /// Load `roots.json` from the development directory (an empty list when it does not exist).
    pub fn load(dev: &DevDir) -> Result<Self, DevDirError> {
        let file: Option<RootsFile> = dev.read_json(&dev.roots_path())?;
        let roots = file
            .map(|f| f.roots.into_iter().map(PathBuf::from).collect())
            .unwrap_or_default();
        Ok(AuthorizedRoots { path: Some(dev.roots_path()), roots })
    }

    /// A list that is not persisted (tests, one-off scans).
    pub fn in_memory(roots: Vec<PathBuf>) -> Self {
        AuthorizedRoots { path: None, roots }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Home-relative display forms for the `Hello` message.
    pub fn display(&self) -> Vec<String> {
        self.roots.iter().map(|r| crate::util::display_path(r)).collect()
    }

    /// Authorise `path` (canonicalised). Local only.
    pub fn add_local(&mut self, path: &Path, _authority: LocalAuthority) -> Result<PathBuf, RootError> {
        let canonical = std::fs::canonicalize(path).map_err(|_| RootError::NotADirectory(path.to_path_buf()))?;
        if !canonical.is_dir() {
            return Err(RootError::NotADirectory(canonical));
        }
        let normal = canonical.components().filter(|c| matches!(c, Component::Normal(_))).count();
        if normal < 2 {
            return Err(RootError::TooBroad(canonical));
        }
        if !self.roots.contains(&canonical) {
            self.roots.push(canonical.clone());
            self.persist()?;
        }
        Ok(canonical)
    }

    /// Stop authorising `path`. Returns whether it was listed. Local only.
    pub fn remove_local(&mut self, path: &Path, _authority: LocalAuthority) -> Result<bool, RootError> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let before = self.roots.len();
        self.roots.retain(|r| r != &canonical && r != path);
        let removed = self.roots.len() != before;
        if removed {
            self.persist()?;
        }
        Ok(removed)
    }

    /// Is `path` one of the authorised roots or inside one? Existing paths are compared
    /// canonically, so a symbolic link cannot smuggle a scan outside a root.
    pub fn contains(&self, path: &Path) -> bool {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| lexical_normalize(path));
        self.roots.iter().any(|root| resolved.starts_with(root))
    }

    fn persist(&self) -> Result<(), RootError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = RootsFile { roots: self.roots.iter().map(|r| r.to_string_lossy().into_owned()).collect() };
        crate::devdir::write_json_atomic(path, &file).map_err(RootError::Persist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_sensitive_rules() {
        for p in [
            ".git/config",
            "sub/.git/credentials",
            ".envrc",
            "infra/prod.tfvars",
            "home/.zsh_history",
            ".config/gh/hosts.yml",
            "keys/AuthKey_ABC.p8",
            "app/credentials.yml",
        ] {
            assert!(is_sensitive(p), "{p}");
        }
        for p in [".git/HEAD", "src/main.rs", "docs/hosts.yml", ".env.example", "README.md", "git/config"] {
            assert!(!is_sensitive(p), "{p}");
        }
    }

    #[test]
    fn tighten_only_accepts_stricter_modes() {
        let mut p = Policy::default();
        assert_eq!(p.mode(Capability::Network), GrantMode::Ask);
        // Allow from the cloud is ignored.
        assert_eq!(
            p.tighten(Capability::Network, GrantMode::Allow),
            TightenOutcome::IgnoredWidening { current: GrantMode::Ask, requested: GrantMode::Allow }
        );
        assert_eq!(p.mode(Capability::Network), GrantMode::Ask);
        // Ask on an Allow capability tightens it.
        assert_eq!(
            p.tighten(Capability::EditFiles, GrantMode::Ask),
            TightenOutcome::Applied { from: GrantMode::Allow, to: GrantMode::Ask }
        );
        // Deny tightens further, and a later Ask cannot loosen it again.
        assert!(matches!(p.tighten(Capability::EditFiles, GrantMode::Deny), TightenOutcome::Applied { .. }));
        assert_eq!(
            p.tighten(Capability::EditFiles, GrantMode::Ask),
            TightenOutcome::IgnoredWidening { current: GrantMode::Deny, requested: GrantMode::Ask }
        );
        assert_eq!(p.tighten(Capability::EditFiles, GrantMode::Deny), TightenOutcome::NoChange);
        assert_eq!(p.mode(Capability::EditFiles), GrantMode::Deny);
        // Local changes may widen.
        p.set_local(Capability::EditFiles, GrantMode::Allow, LocalAuthority::assert_local());
        assert_eq!(p.mode(Capability::EditFiles), GrantMode::Allow);
    }

    #[test]
    fn missing_capabilities_fall_back_to_defaults() {
        let mut g = Grants::new();
        g.insert(Capability::Network, GrantMode::Deny);
        let p = Policy::new(g);
        assert_eq!(p.mode(Capability::Network), GrantMode::Deny);
        assert_eq!(p.mode(Capability::GitPublish), GrantMode::Ask);
        assert_eq!(p.mode(Capability::ReadFiles), GrantMode::Allow);
    }
}
