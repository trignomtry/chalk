//! Starts the isolated builder and the isolated runner as child processes.
//!
//! The Chalk server uses this to compile and run applications without ever executing a compiler
//! or untrusted code in its own process. Every child gets a cleared environment (so no API keys,
//! tokens or session secrets), an OS sandbox with no network and no access to Chalk's data, and
//! hard time limits.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::os::{self, SandboxSpec};
use crate::policy::{BuildKind, BuildLimits};
use crate::protocol::{BuildRequest, BuildResponse};

/// Where the pinned Rust toolchain lives.
#[derive(Clone, Debug)]
pub struct Toolchain {
    pub rustc: PathBuf,
    pub sysroot: PathBuf,
}

impl Toolchain {
    /// Finds the toolchain once, in a trusted context (never while handling application code).
    /// `CHALK_BUILD_SYSROOT` pins it explicitly; otherwise `rustc --print sysroot` is asked from
    /// `project_dir`, so the repository's `rust-toolchain.toml` decides.
    pub fn discover(project_dir: &Path) -> Result<Toolchain, String> {
        let sysroot = match std::env::var("CHALK_BUILD_SYSROOT").ok().filter(|v| !v.trim().is_empty()) {
            Some(s) => PathBuf::from(s),
            None => {
                let out = Command::new("rustc")
                    .arg("--print")
                    .arg("sysroot")
                    .current_dir(project_dir)
                    .output()
                    .map_err(|e| format!("rustc not found: {e}"))?;
                if !out.status.success() {
                    return Err("`rustc --print sysroot` failed".into());
                }
                PathBuf::from(String::from_utf8_lossy(&out.stdout).trim())
            }
        };
        let rustc = sysroot.join("bin").join("rustc");
        if !rustc.is_file() {
            return Err(format!("{} does not exist", rustc.display()));
        }
        if !sysroot
            .join("lib/rustlib/wasm32-unknown-unknown/lib")
            .is_dir()
        {
            return Err(format!(
                "the Rust toolchain at {} has no wasm32-unknown-unknown target; run `rustup target add wasm32-unknown-unknown`",
                sysroot.display()
            ));
        }
        Ok(Toolchain { rustc, sysroot })
    }
}

/// The local, OS-sandboxed builder.
#[derive(Clone, Debug)]
pub struct LocalBuilder {
    /// The `chalk-sandbox` binary.
    pub exe: PathBuf,
    pub toolchain: Toolchain,
    /// Compiled SDK libraries (read-only for application builds).
    pub sdk_dir: PathBuf,
    /// Parent of the per-build scratch directories.
    pub work_dir: PathBuf,
}

fn sandbox_env(home: &Path) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), home.display().to_string()),
        ("TMPDIR".into(), home.display().to_string()),
        ("LC_ALL".into(), "C".into()),
    ]
}

/// Runs `cmd` with `input` on stdin, collecting at most `cap` bytes of stdout, within `timeout`.
pub fn run_collect(
    mut cmd: Command,
    input: &[u8],
    cap: usize,
    timeout: Duration,
) -> Result<(Vec<u8>, String, bool), String> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A new process group lets the whole tree (rustc → lld) be killed together.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start the isolated process: {e}"))?;
    let pid = child.id();
    if let Some(mut stdin) = child.stdin.take() {
        let data = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(cap as u64).read_to_end(&mut buf);
        // Keep draining so the child never blocks on a full pipe.
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        buf
    });
    let err_t = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        String::from_utf8_lossy(&buf).into_owned()
    });
    let started = Instant::now();
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > timeout {
                    timed_out = true;
                    #[cfg(unix)]
                    // SAFETY: signalling the child's own process group.
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    Ok((out, err, timed_out))
}

impl LocalBuilder {
    fn spec(&self, scratch: &Path, write_sdk: bool) -> SandboxSpec {
        let mut spec = SandboxSpec {
            exec: vec![self.toolchain.sysroot.clone()],
            env: sandbox_env(scratch),
            ..Default::default()
        };
        if write_sdk {
            spec.write.push(self.sdk_dir.clone());
        } else {
            spec.read.push(self.sdk_dir.clone());
        }
        spec.write.push(scratch.to_path_buf());
        spec
    }

    /// Paths are handed to the sandboxed child in their canonical form: the sandbox matches real
    /// paths, and a symlinked prefix (`/tmp`, `/var/folders`) would otherwise be refused.
    fn common_args(&self, scratch: &Path) -> Vec<String> {
        let c = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).display().to_string();
        vec![
            "--rustc".into(),
            c(&self.toolchain.rustc),
            "--sysroot".into(),
            c(&self.toolchain.sysroot),
            "--sdk-dir".into(),
            c(&self.sdk_dir),
            "--scratch".into(),
            c(scratch),
        ]
    }

    /// Whether this machine can run the builder under an OS sandbox.
    pub fn sandbox_available() -> Result<&'static str, String> {
        os::available().map_err(|e| e.to_string())
    }

    /// Makes sure the SDK libraries are compiled. Safe to call at every start; it is a no-op when
    /// they are current. This compiles only the SDK that ships with Chalk, inside the sandbox.
    pub fn prepare(&self) -> Result<String, String> {
        std::fs::create_dir_all(&self.sdk_dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.work_dir).map_err(|e| e.to_string())?;
        let scratch = self.work_dir.join("prepare");
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let mut args = vec!["prepare-sdk".to_string()];
        args.extend(self.common_args(&scratch));
        let mut cmd = os::command(&self.spec(&scratch, true), &self.exe, &args).map_err(|e| e.to_string())?;
        // The sandbox cannot see the caller's directory, so start inside the scratch directory.
        cmd.current_dir(std::fs::canonicalize(&scratch).unwrap_or(scratch.clone()));
        let (out, err, timed_out) = run_collect(cmd, b"", 1 << 20, Duration::from_secs(600))?;
        if timed_out {
            return Err("preparing the SDK took too long".into());
        }
        let text = String::from_utf8_lossy(&out).trim().to_string();
        if text.is_empty() {
            return Err(format!("preparing the SDK failed: {}", err.trim()));
        }
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if v["ok"].as_bool() == Some(true) {
            Ok(v["message"].as_str().unwrap_or("ready").to_string())
        } else {
            Err(v["error"].as_str().unwrap_or("unknown error").to_string())
        }
    }

    /// Compiles one application. Blocks; call from `spawn_blocking`.
    pub fn build(&self, mut request: BuildRequest) -> BuildResponse {
        let limits = request.limits.clone().unwrap_or_default();
        request.limits = Some(limits.clone());
        let id = format!("{:016x}", rand_u64());
        let scratch = self.work_dir.join(format!("build-{id}"));
        if let Err(e) = std::fs::create_dir_all(&scratch) {
            return BuildResponse::failure(format!("could not create a build directory: {e}"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700));
        }
        let result = (|| -> Result<BuildResponse, String> {
            let mut args = vec!["build".to_string()];
            args.extend(self.common_args(&scratch));
            let mut cmd = os::command(&self.spec(&scratch, false), &self.exe, &args)
                .map_err(|e| format!("no OS sandbox is available for building: {e}"))?;
            cmd.current_dir(std::fs::canonicalize(&scratch).unwrap_or(scratch.clone()));
            let body = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
            let (out, err, timed_out) = run_collect(
                cmd,
                &body,
                16 * 1024 * 1024,
                Duration::from_secs(limits.compile_secs + 60),
            )?;
            if timed_out {
                return Ok(BuildResponse::failure("The build took too long and was stopped."));
            }
            match serde_json::from_slice::<BuildResponse>(&out) {
                Ok(r) => Ok(r),
                Err(_) => Ok(BuildResponse::failure(format!(
                    "The isolated builder did not return a result. {}",
                    err.lines().next().unwrap_or("").trim()
                ))),
            }
        })();
        let _ = std::fs::remove_dir_all(&scratch);
        result.unwrap_or_else(BuildResponse::failure)
    }
}

fn rand_u64() -> u64 {
    // Not security sensitive: only names a scratch directory.
    let mut buf = [0u8; 8];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut buf);
    }
    u64::from_le_bytes(buf) ^ (std::process::id() as u64) << 32
}

/// A builder that runs elsewhere, reached over HTTP (`chalk-sandbox serve`).
#[derive(Clone, Debug)]
pub struct RemoteBuilder {
    pub url: String,
    pub token: String,
}

/// Convenience so both kinds can be limited the same way.
pub fn default_build_limits() -> BuildLimits {
    BuildLimits::default()
}

// ---- running -------------------------------------------------------------------------------

use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::protocol::{FailKind, RunStart, RunnerMsg, ServerMsg};

/// The server's side of a privileged call. Implemented by Chalk; the runner never decides.
pub enum BrokerReply {
    /// The operation succeeded.
    Ok(Value),
    /// The operation failed in a way the application can handle.
    Err(String),
    /// The operation violates policy; the run is stopped.
    Deny(String),
}

pub trait Broker {
    fn call(&mut self, op: &str, args: &Value) -> BrokerReply;
}

#[derive(Debug, Clone)]
pub struct RunFailure {
    pub kind: FailKind,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    /// The JSON text the application returned, or why it did not.
    pub result: Result<String, RunFailure>,
    pub fuel_used: u64,
    pub logs: Vec<String>,
}

impl RunOutcome {
    fn failed(kind: FailKind, message: impl Into<String>) -> Self {
        RunOutcome {
            result: Err(RunFailure {
                kind,
                message: message.into(),
            }),
            fuel_used: 0,
            logs: Vec::new(),
        }
    }
}

/// Runs one application invocation in an isolated runner process.
///
/// * the child has an empty environment and, where the platform has one, an OS sandbox with no
///   network and no filesystem access beyond its own binary;
/// * `wall` is the overall deadline (including time spent in `broker`); the child is killed when
///   it passes;
/// * every privileged call is answered by `broker`.
///
/// Blocking: call from `spawn_blocking`.
pub fn run_component(
    exe: &Path,
    start: &RunStart,
    wall: Duration,
    broker: &mut dyn Broker,
    require_os_sandbox: bool,
) -> RunOutcome {
    let args = vec!["run".to_string()];
    let spec = SandboxSpec {
        env: vec![("PATH".into(), "/usr/bin:/bin".into()), ("LC_ALL".into(), "C".into())],
        ..Default::default()
    };
    let mut cmd = match os::command(&spec, exe, &args) {
        Ok(c) => c,
        Err(e) => {
            if require_os_sandbox {
                return RunOutcome::failed(FailKind::Invalid, format!("no OS sandbox for the runner: {e}"));
            }
            let mut c = Command::new(exe);
            c.args(&args).env_clear();
            c
        }
    };
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd.current_dir(std::env::temp_dir());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunOutcome::failed(FailKind::Invalid, format!("could not start the runner: {e}")),
    };
    let pid = child.id();
    let timed_out = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    {
        let (timed_out, finished) = (timed_out.clone(), finished.clone());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while t0.elapsed() < wall {
                if finished.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if !finished.load(Ordering::Relaxed) {
                timed_out.store(true, Ordering::SeqCst);
                #[cfg(unix)]
                // SAFETY: signalling the runner's own process group.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
        });
    }
    let mut stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let mut reader = BufReader::new(stdout.take(64 * 1024 * 1024));
    let mut line = match serde_json::to_string(start) {
        Ok(l) => l,
        Err(e) => return RunOutcome::failed(FailKind::Invalid, e.to_string()),
    };
    line.push('\n');
    if stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).is_err() {
        finished.store(true, Ordering::SeqCst);
        return RunOutcome::failed(FailKind::Invalid, "the runner exited before the run started");
    }
    let outcome = loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) | Err(_) => {
                break if timed_out.load(Ordering::SeqCst) {
                    RunOutcome::failed(FailKind::Time, "The application ran for too long and was stopped.")
                } else {
                    RunOutcome::failed(FailKind::Trap, "The application's sandbox ended unexpectedly.")
                };
            }
            Ok(_) => {}
        }
        match serde_json::from_str::<RunnerMsg>(&buf) {
            Ok(RunnerMsg::Call { id, op, args }) => {
                let reply = match broker.call(&op, &args) {
                    BrokerReply::Ok(ok) => ServerMsg::Ret { id, ok },
                    BrokerReply::Err(message) => ServerMsg::Err { id, message },
                    BrokerReply::Deny(message) => ServerMsg::Deny { id, message },
                };
                let mut out = serde_json::to_string(&reply).unwrap_or_default();
                out.push('\n');
                if stdin.write_all(out.as_bytes()).and_then(|_| stdin.flush()).is_err() {
                    break RunOutcome::failed(FailKind::Trap, "the runner stopped responding");
                }
            }
            Ok(RunnerMsg::Done { output, fuel_used, logs }) => {
                break RunOutcome {
                    result: Ok(output),
                    fuel_used,
                    logs,
                };
            }
            Ok(RunnerMsg::Fail { kind, message, logs }) => {
                break RunOutcome {
                    result: Err(RunFailure { kind, message }),
                    fuel_used: 0,
                    logs,
                };
            }
            Err(_) => break RunOutcome::failed(FailKind::Trap, "the runner sent an unreadable message"),
        }
    };
    finished.store(true, Ordering::SeqCst);
    drop(stdin);
    #[cfg(unix)]
    // SAFETY: the runner's own process group; makes sure nothing outlives the run.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

// ---- validating ------------------------------------------------------------------------------

use crate::protocol::ValidateResponse;

/// Validates a compiled component in an isolated `chalk-sandbox validate` process. The server
/// uses this on whatever a builder hands back, so it never has to trust a builder's own report.
/// `kind` is what the program is for (`--kind app|tool`): it decides which capabilities the
/// component may import, so an app that imports `network` or a tool that imports `notify` is
/// refused here even if a builder produced it.
pub fn validate_component(
    exe: &Path,
    component: &[u8],
    require_os_sandbox: bool,
    kind: BuildKind,
) -> Result<ValidateResponse, String> {
    let spec = SandboxSpec {
        env: vec![("PATH".into(), "/usr/bin:/bin".into()), ("LC_ALL".into(), "C".into())],
        ..Default::default()
    };
    let args = vec!["validate".to_string(), "--kind".to_string(), kind.id().to_string()];
    let mut cmd = match os::command(&spec, exe, &args) {
        Ok(c) => c,
        Err(e) => {
            if require_os_sandbox {
                return Err(format!("no OS sandbox for validation: {e}"));
            }
            let mut c = Command::new(exe);
            c.args(&args).env_clear();
            c
        }
    };
    cmd.current_dir(std::env::temp_dir());
    let (out, err, timed_out) = run_collect(cmd, component, 1 << 20, Duration::from_secs(60))?;
    if timed_out {
        return Err("validation took too long".into());
    }
    serde_json::from_slice::<ValidateResponse>(&out)
        .map_err(|_| format!("the validator returned no result. {}", err.lines().next().unwrap_or("")))
}
