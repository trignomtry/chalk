//! Operating-system isolation for the helper processes.
//!
//! The Wasm sandbox is the boundary for *running* applications. `rustc` is not a security
//! boundary at all (`include_str!`, `#[path]`, build-time diagnostics and compiler bugs can all
//! read or leak files), so the compile step runs inside an OS sandbox as well, and the runner is
//! wrapped in one for defence in depth:
//!
//! * macOS: a `sandbox-exec` profile that denies everything and then allows reads of the
//!   toolchain and system libraries, and writes to one scratch directory. No network, no other
//!   files, no other processes.
//! * Linux: `bwrap` (bubblewrap) with an empty root, read-only toolchain binds and no network.
//!
//! If no OS sandbox is available the caller is told, and the build step refuses to run locally.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What a sandboxed process may touch.
#[derive(Clone, Debug, Default)]
pub struct SandboxSpec {
    /// Directories or files that may be read.
    pub read: Vec<PathBuf>,
    /// Directories or files that may be executed (and read).
    pub exec: Vec<PathBuf>,
    /// Directories that may be written (and read).
    pub write: Vec<PathBuf>,
    /// Environment for the child. The environment is always cleared first.
    pub env: Vec<(String, String)>,
}

/// Why an OS sandbox could not be set up.
#[derive(Debug)]
pub struct Unavailable(pub String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether this platform has a usable OS sandbox.
pub fn available() -> Result<&'static str, Unavailable> {
    if cfg!(target_os = "macos") {
        if Path::new("/usr/bin/sandbox-exec").exists() {
            return Ok("sandbox-exec");
        }
        return Err(Unavailable("/usr/bin/sandbox-exec is missing".into()));
    }
    if cfg!(target_os = "linux") {
        if find_in_path("bwrap").is_some() {
            return Ok("bwrap");
        }
        return Err(Unavailable(
            "bubblewrap (bwrap) is not installed; install it or use a remote builder".into(),
        ));
    }
    Err(Unavailable("no OS sandbox is implemented for this platform".into()))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn sbpl_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The macOS profile text for `spec`. Paths are canonicalised because the sandbox matches real
/// paths (`/tmp` is really `/private/tmp`).
pub fn macos_profile(spec: &SandboxSpec) -> String {
    let mut p = String::from(
        "(version 1)\n(deny default)\n\
         (allow process-fork)\n\
         (allow sysctl-read)\n\
         (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n\
         (allow file-read* (subpath \"/usr/lib\") (subpath \"/System\") (subpath \"/private/var/db/dyld\") \
          (literal \"/\") (literal \"/dev/null\") (literal \"/dev/urandom\") (literal \"/dev/random\"))\n\
         (allow file-write* (literal \"/dev/null\"))\n",
    );
    for path in &spec.read {
        p.push_str(&format!("(allow file-read* (subpath {}))\n", sbpl_quote(&canon(path))));
    }
    for path in &spec.exec {
        let q = sbpl_quote(&canon(path));
        p.push_str(&format!(
            "(allow file-read* (subpath {q}))\n(allow process-exec (subpath {q}))\n"
        ));
    }
    for path in &spec.write {
        let q = sbpl_quote(&canon(path));
        p.push_str(&format!(
            "(allow file-read* (subpath {q}))\n(allow file-write* (subpath {q}))\n"
        ));
    }
    p
}

/// A command that runs `exe args…` inside the OS sandbox described by `spec`.
pub fn command(spec: &SandboxSpec, exe: &Path, args: &[String]) -> Result<Command, Unavailable> {
    let kind = available()?;
    let mut cmd;
    if kind == "sandbox-exec" {
        let mut full = spec.clone();
        // The executable itself must be runnable.
        if let Some(dir) = exe.parent() {
            full.exec.push(dir.to_path_buf());
        }
        let profile = macos_profile(&full);
        cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.arg("-p").arg(profile).arg(exe).args(args);
    } else {
        cmd = Command::new("bwrap");
        cmd.args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
        ]);
        for dir in ["/usr", "/lib", "/lib64", "/bin", "/sbin"] {
            if Path::new(dir).exists() {
                cmd.args(["--ro-bind", dir, dir]);
            }
        }
        for path in spec.read.iter().chain(spec.exec.iter()) {
            let c = canon(path);
            let s = c.to_string_lossy().into_owned();
            cmd.args(["--ro-bind", &s, &s]);
        }
        if let Some(dir) = exe.parent() {
            let s = canon(dir).to_string_lossy().into_owned();
            cmd.args(["--ro-bind", &s, &s]);
        }
        for path in &spec.write {
            let c = canon(path);
            let s = c.to_string_lossy().into_owned();
            cmd.args(["--bind", &s, &s]);
        }
        for (k, v) in &spec.env {
            cmd.args(["--setenv", k, v]);
        }
        cmd.arg(exe).args(args);
    }
    cmd.env_clear();
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    Ok(cmd)
}

/// Resource limits applied to the current process (called by helpers on themselves at startup).
/// Failures are ignored: these are belt and braces on top of the OS sandbox and the timeouts.
pub fn apply_self_limits(cpu_secs: u64, file_bytes: u64, open_files: u64) {
    fn set(resource: i32, value: u64) {
        let lim = libc::rlimit {
            rlim_cur: value as libc::rlim_t,
            rlim_max: value as libc::rlim_t,
        };
        // SAFETY: plain syscall with a valid, initialised struct.
        unsafe {
            libc::setrlimit(resource as _, &lim);
        }
    }
    set(libc::RLIMIT_CPU as i32, cpu_secs);
    set(libc::RLIMIT_FSIZE as i32, file_bytes);
    set(libc::RLIMIT_NOFILE as i32, open_files);
    set(libc::RLIMIT_CORE as i32, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_denies_by_default_and_lists_paths() {
        let spec = SandboxSpec {
            read: vec![PathBuf::from("/usr/lib")],
            write: vec![PathBuf::from("/tmp")],
            ..Default::default()
        };
        let p = macos_profile(&spec);
        assert!(p.contains("(deny default)"));
        assert!(!p.contains("network"));
        assert!(p.contains("file-write*"));
    }
}
