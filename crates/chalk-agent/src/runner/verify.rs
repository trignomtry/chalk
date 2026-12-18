//! Verification: what the agent *established* after the engine stopped.
//!
//! The cloud never reports success because a process ended. [`decide`] turns the facts the runner
//! collected (did the engine finish, did the work tree change, did the project's own build and
//! tests pass) into the final [`TaskState`]; [`run_shell`] runs a check command with a timeout and
//! captures the tail of its output.

use chalk_protocol::{CheckStatus, TaskKind, TaskState, VerifiedCommand};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// The facts [`decide`] needs.
#[derive(Debug, Clone)]
pub struct Facts<'a> {
    pub kind: TaskKind,
    /// The engine reported that it finished (not failed, cancelled or interrupted).
    pub engine_ok: bool,
    /// The work tree, HEAD or branch differ from where the task started.
    pub repo_changed: bool,
    /// The paths that differ (for the explanation).
    pub changed: &'a [String],
    pub build: CheckStatus,
    pub tests: CheckStatus,
}

/// The final state and, when it is not a success, why in plain words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub state: TaskState,
    pub error: Option<String>,
}

/// The verification matrix.
///
/// * engine did not finish: `Failed`.
/// * **Inspect**: `Succeeded` only when the repository is verifiably unchanged, else `Failed`.
/// * **Edit**: a failed check is `Failed`; at least one passed check (and none failed) is
///   `Succeeded`; no check could run is `CompletedUnverified`.
pub fn decide(facts: &Facts<'_>) -> Decision {
    if !facts.engine_ok {
        return Decision { state: TaskState::Failed, error: Some("The coding assistant did not finish the task.".to_string()) };
    }
    match facts.kind {
        TaskKind::Inspect => {
            if facts.repo_changed {
                let list = list_paths(facts.changed);
                Decision {
                    state: TaskState::Failed,
                    error: Some(format!(
                        "This was a read-only task, but the project is different from when it started{list}. It can't be confirmed as unchanged, so it is not reported as a success. Nothing was undone."
                    )),
                }
            } else {
                Decision { state: TaskState::Succeeded, error: None }
            }
        }
        TaskKind::Edit => {
            if facts.build == CheckStatus::Failed || facts.tests == CheckStatus::Failed {
                let what = match (facts.build == CheckStatus::Failed, facts.tests == CheckStatus::Failed) {
                    (true, true) => "The build and the tests failed",
                    (true, false) => "The build failed",
                    _ => "The tests failed",
                };
                Decision { state: TaskState::Failed, error: Some(format!("{what} after the changes. The work is kept so you can look at it.")) }
            } else if facts.build == CheckStatus::Passed || facts.tests == CheckStatus::Passed {
                Decision { state: TaskState::Succeeded, error: None }
            } else {
                Decision { state: TaskState::CompletedUnverified, error: None }
            }
        }
    }
}

fn list_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let shown: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
    let more = paths.len().saturating_sub(5);
    let mut s = format!(" ({}", shown.join(", "));
    if more > 0 {
        s.push_str(&format!(" and {more} more"));
    }
    s.push(')');
    s
}

/// Pick the command to run from a project's detected/verified list: one that passed before, else
/// one not tried yet, else (as a last resort) one that failed before.
pub fn pick_command(list: &[VerifiedCommand]) -> Option<String> {
    let rank = |c: &VerifiedCommand| match c.last_ok {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    };
    list.iter().enumerate().min_by_key(|(i, c)| (rank(c), *i)).map(|(_, c)| c.command.clone())
}

/// What to run for one check, after looking at what the task changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckPlan {
    /// Run these commands in order (stop at the first failure).
    Run(Vec<String>),
    /// Nothing the command covers changed; the reason, in plain words.
    Skip(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ecosystem {
    Rust,
    Js,
    Python,
    Go,
    Unknown,
}

fn ecosystem(command: &str) -> Ecosystem {
    match command.split_whitespace().next().unwrap_or("") {
        "cargo" => Ecosystem::Rust,
        "npm" | "pnpm" | "yarn" | "bun" | "npx" | "node" | "deno" => Ecosystem::Js,
        "pytest" | "python" | "python3" | "uv" | "poetry" | "tox" | "hatch" => Ecosystem::Python,
        "go" => Ecosystem::Go,
        _ => Ecosystem::Unknown,
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn ext(path: &str) -> &str {
    let name = file_name(path);
    name.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
}

fn touches(eco: Ecosystem, path: &str) -> bool {
    let name = file_name(path);
    match eco {
        Ecosystem::Rust => {
            matches!(ext(path), "rs" | "wit")
                || matches!(name, "Cargo.toml" | "Cargo.lock" | "build.rs")
                || name.starts_with("rust-toolchain")
                || path.starts_with(".cargo/")
                || path.contains("/.cargo/")
        }
        Ecosystem::Js => {
            matches!(
                ext(path),
                "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "vue" | "svelte" | "astro" | "json" | "css" | "scss" | "html"
            ) || name.starts_with(".babelrc")
                || name.starts_with(".eslintrc")
        }
        Ecosystem::Python => {
            matches!(ext(path), "py" | "pyi" | "cfg" | "toml" | "ini") || name.starts_with("requirements")
        }
        Ecosystem::Go => matches!(ext(path), "go") || matches!(name, "go.mod" | "go.sum"),
        Ecosystem::Unknown => true,
    }
}

fn language(eco: Ecosystem) -> &'static str {
    match eco {
        Ecosystem::Rust => "Rust",
        Ecosystem::Js => "JavaScript or web",
        Ecosystem::Python => "Python",
        Ecosystem::Go => "Go",
        Ecosystem::Unknown => "",
    }
}

/// The folder (relative to `root`, `""` for the root) of the Cargo package that owns `path`.
fn cargo_package_of(root: &Path, path: &str) -> Option<String> {
    let mut dir = Path::new(path).parent();
    while let Some(d) = dir {
        let rel = d.to_string_lossy().replace('\\', "/");
        if root.join(d).join("Cargo.toml").is_file() {
            return Some(rel);
        }
        if rel.is_empty() {
            break;
        }
        dir = d.parent();
    }
    None
}

/// Decide what one check runs. A task that changed nothing has nothing to check, edits that cannot
/// affect a command's language skip it (a CSS change does not need `cargo test`), and the
/// project's own `cargo build` / `cargo test` are narrowed to the Cargo packages the task changed,
/// each by its own manifest, so a change to a helper crate builds and tests that crate instead of
/// the whole application. A plain `cargo build` becomes `cargo check`: it finds the same compile
/// errors without generating code, and the tests that follow compile the code anyway.
pub fn plan_check(command: &str, word: &str, root: &Path, changed: &[String]) -> CheckPlan {
    let eco = ecosystem(command);
    // Nothing changed: the task did not touch the project, so there is nothing of its own to check
    // (and a full build of an unchanged project only takes time).
    if changed.is_empty() {
        return CheckPlan::Skip(format!("The task did not change any files, so the {word} check was not run."));
    }
    let relevant: Vec<&String> = changed.iter().filter(|p| touches(eco, p)).collect();
    if relevant.is_empty() {
        return CheckPlan::Skip(format!("No {} files changed, so the {word} check was not run.", language(eco)));
    }
    let trimmed = command.trim();
    if eco != Ecosystem::Rust || !matches!(trimmed, "cargo build" | "cargo test") {
        return CheckPlan::Run(vec![command.to_string()]);
    }
    let mut packages: Vec<String> = Vec::new();
    for p in &relevant {
        match cargo_package_of(root, p) {
            Some(pkg) => {
                if !packages.contains(&pkg) {
                    packages.push(pkg);
                }
            }
            // A Rust file outside any package (or a root-level Cargo file): check everything.
            None => return CheckPlan::Run(vec![command.to_string()]),
        }
    }
    // The root package also depends on path crates; changing one can break the root's build.
    if trimmed == "cargo build" && !packages.iter().any(String::is_empty) && root.join("Cargo.toml").is_file() {
        let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
        if packages.iter().any(|p| manifest.contains(&format!("path = \"{p}\""))) {
            packages.push(String::new());
        }
    }
    packages.sort();
    let run = if trimmed == "cargo build" { "cargo check" } else { trimmed };
    let mut commands = Vec::new();
    for pkg in packages {
        if pkg.is_empty() {
            commands.push(run.to_string());
        } else if pkg.contains(['\'', '"', '\\', '$', '`']) {
            return CheckPlan::Run(vec![command.to_string()]);
        } else {
            commands.push(format!("{run} --manifest-path '{pkg}/Cargo.toml'"));
        }
    }
    CheckPlan::Run(commands)
}

/// What running a shell command produced.
#[derive(Debug, Clone)]
pub struct ShellResult {
    pub ok: bool,
    pub code: Option<i32>,
    /// The last part of stdout and stderr together (raw: scrub before showing).
    pub tail: String,
    pub timed_out: bool,
    /// The command was killed by a signal (for example by the system when memory ran out) rather
    /// than exiting with a status of its own: its result says nothing about the change.
    pub killed: bool,
    /// The command could not be started at all.
    pub spawn_error: Option<String>,
}

/// How many parallel compile jobs a check may use: half the processors, so a check leaves room for
/// the rest of the computer (and for other tasks' coding assistants).
pub fn check_jobs() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).div_ceil(2).max(1)
}

/// `nice` where it exists, so checks run below the person's own work.
fn nice_binary() -> Option<&'static str> {
    ["/usr/bin/nice", "/bin/nice"].into_iter().find(|p| Path::new(p).is_file())
}

const TAIL_BYTES: usize = 64 * 1024;

struct Tail {
    buf: Vec<u8>,
}

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
        if self.buf.len() > TAIL_BYTES * 2 {
            let cut = self.buf.len() - TAIL_BYTES;
            self.buf.drain(..cut);
        }
    }
}

/// Kills the whole process group of a check command when dropped (cancel, timeout, panic).
struct GroupKill {
    #[cfg(unix)]
    pid: Option<u32>,
}

impl GroupKill {
    fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pid = None;
        }
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.take()
            && pid > 1
            && pid <= i32::MAX as u32
        {
            // SAFETY: signalling the process group we created for this command.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
    }
}

/// Run `command` through the shell in `cwd` with a time limit (`Duration::ZERO` waits until it
/// finishes). stdin is closed, the environment is told to be non-interactive and offline-minded,
/// and the whole process group is killed on timeout or when the returned future is dropped.
pub async fn run_shell(command: &str, cwd: &Path, timeout: Duration) -> ShellResult {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = match nice_binary() {
        Some(nice) => {
            let mut c = tokio::process::Command::new(nice);
            c.args(["-n", "10", "sh", "-c"]).arg(command);
            c
        }
        None => {
            let mut c = tokio::process::Command::new("sh");
            c.arg("-c").arg(command);
            c
        }
    };
    cmd.current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env("CI", "1")
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("GIT_TERMINAL_PROMPT", "0")
        // Best effort "no network": the common package managers are told to stay offline.
        .env("CARGO_NET_OFFLINE", "true")
        .env("npm_config_offline", "true")
        .env("YARN_ENABLE_NETWORK", "0")
        .env("PIP_NO_INDEX", "1")
        .env("GOPROXY", "off");
    // Leave processors for the rest of the computer unless the project chose a number itself.
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        cmd.env("CARGO_BUILD_JOBS", check_jobs().to_string());
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ShellResult { ok: false, code: None, tail: String::new(), timed_out: false, killed: false, spawn_error: Some(e.to_string()) };
        }
    };
    let mut guard = GroupKill {
        #[cfg(unix)]
        pid: child.id(),
    };
    let tail = Arc::new(Mutex::new(Tail { buf: Vec::new() }));
    let mut readers = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        let t = tail.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            while let Ok(n) = out.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                t.lock().unwrap_or_else(|e| e.into_inner()).push(&buf[..n]);
            }
        }));
    }
    if let Some(mut err) = child.stderr.take() {
        let t = tail.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                t.lock().unwrap_or_else(|e| e.into_inner()).push(&buf[..n]);
            }
        }));
    }
    let (status, timed_out) = if timeout.is_zero() {
        match child.wait().await {
            Ok(status) => (Some(status), false),
            Err(_) => (None, false),
        }
    } else {
        match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => (Some(status), false),
            Ok(Err(_)) => (None, false),
            Err(_) => {
                drop(guard); // kills the group
                let _ = child.kill().await;
                guard = GroupKill {
                    #[cfg(unix)]
                    pid: None,
                };
                (None, true)
            }
        }
    };
    guard.disarm();
    // Pipes close once every process of the group has gone; do not wait forever for stragglers.
    for r in readers {
        let _ = tokio::time::timeout(Duration::from_secs(2), r).await;
    }
    let bytes = tail.lock().unwrap_or_else(|e| e.into_inner()).buf.clone();
    let start = bytes.len().saturating_sub(TAIL_BYTES);
    ShellResult {
        ok: status.is_some_and(|s| s.success()) && !timed_out,
        code: status.and_then(|s| s.code()),
        killed: !timed_out && status.is_some_and(|s| s.code().is_none()),
        tail: String::from_utf8_lossy(&bytes[start..]).into_owned(),
        timed_out,
        spawn_error: None,
    }
}

/// The last `max` characters of `text`, starting at a line boundary when one is close.
pub fn tail_chars(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.trim_end().to_string();
    }
    let skipped: String = text.chars().skip(n - max).collect();
    let trimmed = match skipped.find('\n') {
        Some(i) if i < 200 => skipped[i + 1..].to_string(),
        _ => skipped,
    };
    format!("…{}", trimmed.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chalk_protocol::CheckStatus::*;

    fn facts(kind: TaskKind, engine_ok: bool, repo_changed: bool, build: CheckStatus, tests: CheckStatus) -> Facts<'static> {
        Facts { kind, engine_ok, repo_changed, changed: &[], build, tests }
    }

    #[test]
    fn the_verification_matrix() {
        use TaskKind::*;
        use TaskState as S;
        // Edit tasks.
        assert_eq!(decide(&facts(Edit, true, true, Passed, Passed)).state, S::Succeeded);
        assert_eq!(decide(&facts(Edit, true, true, NotAvailable, Passed)).state, S::Succeeded);
        assert_eq!(decide(&facts(Edit, true, true, Passed, NotAvailable)).state, S::Succeeded);
        assert_eq!(decide(&facts(Edit, true, true, NotAvailable, NotAvailable)).state, S::CompletedUnverified);
        assert_eq!(decide(&facts(Edit, true, true, NotRun, NotRun)).state, S::CompletedUnverified);
        assert_eq!(decide(&facts(Edit, true, true, Passed, Failed)).state, S::Failed);
        assert_eq!(decide(&facts(Edit, true, true, Failed, NotAvailable)).state, S::Failed);
        assert_eq!(decide(&facts(Edit, false, true, Passed, Passed)).state, S::Failed);
        // Inspect tasks.
        assert_eq!(decide(&facts(Inspect, true, false, NotAvailable, NotAvailable)).state, S::Succeeded);
        let changed = vec!["a.txt".to_string()];
        let d = decide(&Facts { changed: &changed, ..facts(Inspect, true, true, NotAvailable, NotAvailable) });
        assert_eq!(d.state, S::Failed);
        assert!(d.error.unwrap().contains("a.txt"));
        assert_eq!(decide(&facts(Inspect, false, false, NotAvailable, NotAvailable)).state, S::Failed);
    }

    #[test]
    fn commands_that_passed_before_are_preferred() {
        let c = |cmd: &str, ok: Option<bool>| VerifiedCommand { label: "x".into(), command: cmd.into(), verified_at: ok.map(|_| 1), last_ok: ok };
        assert_eq!(pick_command(&[]), None);
        assert_eq!(pick_command(&[c("a", None), c("b", Some(true)), c("c", Some(false))]).as_deref(), Some("b"));
        assert_eq!(pick_command(&[c("a", Some(false)), c("b", None)]).as_deref(), Some("b"));
        assert_eq!(pick_command(&[c("a", Some(false))]).as_deref(), Some("a"));
        assert_eq!(pick_command(&[c("a", None), c("b", None)]).as_deref(), Some("a"));
    }

    #[test]
    fn checks_only_cover_what_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"app\"\n[dependencies]\nproto = { path = \"crates/proto\" }\n").unwrap();
        for c in ["crates/proto", "crates/agent"] {
            std::fs::create_dir_all(root.join(c).join("src")).unwrap();
            std::fs::write(root.join(c).join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        }
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // Web files only: no Rust check.
        assert!(matches!(plan_check("cargo build", "build", root, &s(&["src/app.js", "src/style.css"])), CheckPlan::Skip(_)));
        // Nothing changed: nothing of the task's to check.
        assert!(matches!(plan_check("cargo test", "tests", root, &[]), CheckPlan::Skip(_)));
        // A helper crate with its own manifest is checked on its own.
        assert_eq!(
            plan_check("cargo test", "tests", root, &s(&["crates/agent/src/lib.rs", "README.md"])),
            CheckPlan::Run(s(&["cargo test --manifest-path 'crates/agent/Cargo.toml'"]))
        );
        // A path dependency of the root also rebuilds the root; a plain build only needs `cargo check`.
        assert_eq!(
            plan_check("cargo build", "build", root, &s(&["crates/proto/src/lib.rs"])),
            CheckPlan::Run(s(&["cargo check", "cargo check --manifest-path 'crates/proto/Cargo.toml'"]))
        );
        assert_eq!(plan_check("cargo test", "tests", root, &s(&["src/main.rs"])), CheckPlan::Run(s(&["cargo test"])));
        // Commands Chalk does not understand still run whenever anything changed.
        assert_eq!(plan_check("make check", "tests", root, &s(&["src/app.js"])), CheckPlan::Run(s(&["make check"])));
        assert!(matches!(plan_check("npm test", "tests", root, &s(&["src/main.rs"])), CheckPlan::Skip(_)));
        assert_eq!(plan_check("cargo build --release", "build", root, &s(&["src/main.rs"])), CheckPlan::Run(s(&["cargo build --release"])));
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail_chars("short", 100), "short");
        let long = (0..100).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let t = tail_chars(&long, 60);
        assert!(t.starts_with('…') && t.ends_with("line 99"), "{t}");
        assert!(t.chars().count() <= 62);
    }

    #[tokio::test]
    async fn shell_results_capture_output_exit_status_and_timeouts() {
        let tmp = tempfile::tempdir().unwrap();
        let r = run_shell("echo out; echo err 1>&2; exit 0", tmp.path(), Duration::from_secs(10)).await;
        assert!(r.ok && r.tail.contains("out") && r.tail.contains("err"), "{r:?}");
        let r = run_shell("echo boom; exit 3", tmp.path(), Duration::from_secs(10)).await;
        assert!(!r.ok && r.code == Some(3) && r.tail.contains("boom") && !r.killed, "{r:?}");
        // Killed by a signal: not a failure of the change, and told apart from one.
        #[cfg(unix)]
        {
            let r = run_shell("kill -9 $$", tmp.path(), Duration::from_secs(10)).await;
            assert!(!r.ok && r.killed && !r.timed_out && r.code.is_none(), "{r:?}");
        }
        // Checks leave processors for the rest of the computer.
        let r = run_shell("echo jobs=$CARGO_BUILD_JOBS", tmp.path(), Duration::from_secs(10)).await;
        if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
            assert!(r.tail.contains(&format!("jobs={}", check_jobs())), "{r:?}");
        }
        let started = std::time::Instant::now();
        let r = run_shell("sleep 30", tmp.path(), Duration::from_millis(300)).await;
        assert!(r.timed_out && !r.ok, "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        // stdin is closed: a command that waits for input does not hang.
        let r = run_shell("cat", tmp.path(), Duration::from_secs(10)).await;
        assert!(r.ok, "{r:?}");
        // A zero timeout means no time limit, not an immediate timeout.
        let r = run_shell("sleep 0.1; echo finished", tmp.path(), Duration::ZERO).await;
        assert!(r.ok && !r.timed_out && r.tail.contains("finished"), "{r:?}");
    }
}
