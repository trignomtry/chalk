//! What is known about the result when the engine is done.
//!
//! Chalk doesn't run a build or test of its own after a task: the coding assistant checks its own
//! work, the way a person would, and is told to. What Chalk does is *watch*. It sees every command
//! that really ran and how it ended, so [`Checks`] knows whether the last build and the last test run
//! passed and whether the code changed afterwards. That becomes the task's verification, and
//! [`decide`] turns it into the final [`TaskState`]. The assistant's own claims play no part in it.

use crate::registry::CommandKind;
use chalk_protocol::{CheckResult, CheckStatus, TaskKind, TaskState};

/// The facts [`decide`] needs.
#[derive(Debug, Clone)]
pub struct Facts<'a> {
    pub kind: TaskKind,
    /// The engine reported that it finished (not failed, cancelled or interrupted).
    pub engine_ok: bool,
    /// The task changed the project.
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

/// * engine did not finish: `Failed`.
/// * **Inspect**: `Succeeded` unless the task changed the project.
/// * **Edit**: `Succeeded` when a build or test run passed and none failed; otherwise the work is
///   done but nothing confirms it (`CompletedUnverified`). A failing check doesn't undo a finished
///   task: the changes are there, and the result says what fails.
pub fn decide(facts: &Facts<'_>) -> Decision {
    if !facts.engine_ok {
        return Decision { state: TaskState::Failed, error: Some("The coding assistant did not finish the task.".to_string()) };
    }
    let checks = [facts.build, facts.tests];
    let state = match facts.kind {
        TaskKind::Inspect if facts.repo_changed => {
            return Decision {
                state: TaskState::Failed,
                error: Some(format!(
                    "This was a read-only task, but it changed the project{}, so it is not reported as a success. Nothing was undone.",
                    list_paths(facts.changed)
                )),
            };
        }
        TaskKind::Inspect => TaskState::Succeeded,
        TaskKind::Edit if checks.contains(&CheckStatus::Passed) && !checks.contains(&CheckStatus::Failed) => TaskState::Succeeded,
        TaskKind::Edit => TaskState::CompletedUnverified,
    };
    Decision { state, error: None }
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

// ───────────────────────────── recognising checks ─────────────────────────────

/// Is this command a build or a test run whose exit code says whether it passed? A pipeline or a
/// list with `;` or `||` ends with the status of something else, so those don't count.
pub fn check_kind(command: &str) -> Option<CommandKind> {
    let plain = command.trim().replace("2>&1", "").replace("&>", ">");
    if plain.contains(['|', ';', '\n', '`']) || plain.replace("&&", "").contains('&') {
        return None;
    }
    let kinds: Vec<CommandKind> = plain.split("&&").filter_map(|part| segment_kind(part.trim())).collect();
    if kinds.contains(&CommandKind::Test) { Some(CommandKind::Test) } else { kinds.first().copied() }
}

fn segment_kind(segment: &str) -> Option<CommandKind> {
    use CommandKind::{Build, Test};
    let mut words: Vec<&str> = segment.split_whitespace().collect();
    let is_assignment = |w: &str| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    while words.first().is_some_and(|w| is_assignment(w) || matches!(*w, "env" | "time" | "nice" | "npx" | "bunx" | "command")) {
        words.remove(0);
    }
    if words.iter().any(|w| matches!(*w, "--help" | "--version" | "--list" | "--no-run")) {
        return None;
    }
    let program = words.first()?.rsplit('/').next()?;
    let args: Vec<&str> = words.iter().skip(1).copied().filter(|w| !w.starts_with(['-', '+'])).collect();
    let first = args.first().copied().unwrap_or("");
    let has = |w: &str| words.contains(&w);
    match program {
        "cargo" => match first {
            "test" | "nextest" => Some(Test),
            "build" | "check" | "clippy" => Some(Build),
            _ => None,
        },
        "npm" | "pnpm" | "yarn" | "bun" | "deno" => {
            let script = if first == "run" { args.get(1).copied().unwrap_or("") } else { first };
            if script == "t" || script.starts_with("test") {
                Some(Test)
            } else if script.starts_with("build") || matches!(script, "check" | "typecheck" | "type-check" | "tsc") {
                Some(Build)
            } else {
                None
            }
        }
        "pytest" | "vitest" | "jest" | "mocha" | "rspec" | "phpunit" | "tox" | "ctest" => Some(Test),
        "python" | "python3" if has("pytest") || has("unittest") => Some(Test),
        "python" | "python3" if has("py_compile") || has("compileall") => Some(Build),
        "uv" | "poetry" if first == "run" && has("pytest") => Some(Test),
        "node" if has("--test") => Some(Test),
        "node" if has("--check") => Some(Build),
        "tsc" => Some(Build),
        "vite" | "next" if first == "build" => Some(Build),
        "go" | "swift" | "dotnet" | "mix" | "xcodebuild" | "make" | "just" | "mvn" | "gradle" | "gradlew" => {
            if args.iter().any(|a| *a == "test" || a.starts_with("test:") || a.ends_with(":test")) {
                Some(Test)
            } else if args.iter().any(|a| matches!(*a, "build" | "vet" | "compile" | "package" | "assemble" | "check" | "all")) || (program == "make" && args.is_empty()) {
                Some(Build)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Could a change to this file alter the outcome of a check? Text and pictures don't.
fn matters(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    !matches!(ext.as_str(), "md" | "mdx" | "txt" | "rst" | "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico")
}

#[derive(Debug, Clone)]
struct Seen {
    command: String,
    passed: bool,
    /// How many edits had been made when it started.
    edits: usize,
}

/// The builds and test runs that really happened in a task.
#[derive(Debug, Default)]
pub struct Checks {
    /// The project's own build and test commands, whatever they look like.
    known: Vec<(String, CommandKind)>,
    edits: usize,
    started: Vec<(String, usize)>,
    build: Option<Seen>,
    tests: Option<Seen>,
}

impl Checks {
    pub fn new(known: Vec<(String, CommandKind)>) -> Self {
        Checks { known, ..Checks::default() }
    }

    fn kind(&self, command: &str) -> Option<CommandKind> {
        self.known.iter().find(|(c, _)| c == command.trim()).map(|(_, k)| *k).or_else(|| check_kind(command))
    }

    pub fn edited(&mut self, path: &str) {
        if matters(path) {
            self.edits += 1;
        }
    }

    pub fn started(&mut self, command: &str) {
        if self.kind(command).is_some() {
            self.started.push((command.to_string(), self.edits));
        }
    }

    /// A command ended. Returns what kind of check it was, if it was one and said something.
    pub fn finished(&mut self, command: &str, exit_code: Option<i32>) -> Option<(CommandKind, bool)> {
        let kind = self.kind(command)?;
        let edits = match self.started.iter().position(|(c, _)| c == command) {
            Some(i) => self.started.remove(i).1,
            None => self.edits,
        };
        // Stopped, or not found: neither passed nor failed.
        let passed = match exit_code {
            Some(126 | 127) | None => return None,
            Some(code) => code == 0,
        };
        let seen = Some(Seen { command: command.to_string(), passed, edits });
        match kind {
            CommandKind::Build => self.build = seen,
            CommandKind::Test => self.tests = seen,
        }
        Some((kind, passed))
    }

    /// The results as they stand, build first. A check from before the last edit says nothing about
    /// the result any more; that is explained in `notes`.
    pub fn results(&self, notes: &mut Vec<String>) -> (CheckResult, CheckResult) {
        // Tests that ran on the final code also show that it builds.
        let current = |s: &Option<Seen>| s.as_ref().is_some_and(|s| s.edits == self.edits);
        let mut one = |seen: &Option<Seen>, word: &str, covered: bool| {
            let Some(s) = seen else { return CheckResult { command: None, status: CheckStatus::NotRun, output_tail: None } };
            if s.edits < self.edits {
                if !covered {
                    notes.push(format!("The code changed after the last {word} (`{}`), which had {}.", s.command, if s.passed { "passed" } else { "failed" }));
                }
                return CheckResult { command: Some(s.command.clone()), status: CheckStatus::NotRun, output_tail: None };
            }
            if !s.passed {
                notes.push(format!("The last {word} (`{}`) failed. The assistant's message should say why.", s.command));
            }
            CheckResult { command: Some(s.command.clone()), status: if s.passed { CheckStatus::Passed } else { CheckStatus::Failed }, output_tail: None }
        };
        let build = one(&self.build, "build", current(&self.tests));
        let tests = one(&self.tests, "test run", false);
        (build, tests)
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

    fn state(kind: TaskKind, engine_ok: bool, repo_changed: bool, build: CheckStatus, tests: CheckStatus) -> TaskState {
        decide(&Facts { kind, engine_ok, repo_changed, changed: &[], build, tests }).state
    }

    #[test]
    fn the_verification_matrix() {
        use TaskKind::*;
        use TaskState as S;
        assert_eq!(state(Edit, true, true, Passed, Passed), S::Succeeded);
        assert_eq!(state(Edit, true, true, NotRun, Passed), S::Succeeded);
        assert_eq!(state(Edit, true, true, Passed, NotRun), S::Succeeded);
        assert_eq!(state(Edit, true, true, NotRun, NotRun), S::CompletedUnverified);
        assert_eq!(state(Edit, true, true, Passed, Failed), S::CompletedUnverified);
        assert_eq!(state(Edit, false, true, Passed, Passed), S::Failed);
        assert_eq!(state(Inspect, true, false, NotAvailable, NotAvailable), S::Succeeded);
        assert_eq!(state(Inspect, false, false, NotAvailable, NotAvailable), S::Failed);
        let changed = vec!["a.txt".to_string()];
        let d = decide(&Facts { kind: Inspect, engine_ok: true, repo_changed: true, changed: &changed, build: NotAvailable, tests: NotAvailable });
        assert_eq!(d.state, S::Failed);
        assert!(d.error.unwrap().contains("a.txt"));
    }

    #[test]
    fn checks_are_recognised_only_when_their_exit_code_counts() {
        let test = Some(CommandKind::Test);
        let build = Some(CommandKind::Build);
        for c in ["cargo test", "cargo +nightly test --all", "cd 'crates/a' && cargo test foo 2>&1", "RUST_LOG=x cargo nextest run", "npm test", "npm run test:unit", "npx vitest run", "python3 -m pytest -q", "go test ./...", "./gradlew test", "cargo build && cargo test", "node --test"] {
            assert_eq!(check_kind(c), test, "{c}");
        }
        for c in ["cargo check", "cargo clippy --all-targets", "npm run build", "npx tsc --noEmit", "make", "node --check a.js"] {
            assert_eq!(check_kind(c), build, "{c}");
        }
        for c in ["cargo test | tail -5", "cargo test; echo done", "cargo test || true", "cargo test &", "cargo test --help", "git status", "ls test", "npm install", "echo cargo test"] {
            assert_eq!(check_kind(c), None, "{c}");
        }
    }

    #[test]
    fn only_the_last_run_on_the_final_code_counts() {
        let mut c = Checks::default();
        let run = |c: &mut Checks, cmd: &str, code: i32| {
            c.started(cmd);
            c.finished(cmd, Some(code));
        };
        c.edited("src/a.rs");
        run(&mut c, "cargo test", 101);
        assert_eq!(c.results(&mut vec![]).1.status, Failed);
        c.edited("src/a.rs");
        run(&mut c, "cargo test", 0);
        assert_eq!(c.results(&mut vec![]).1.status, Passed);
        c.edited("README.md");
        assert_eq!(c.results(&mut vec![]).1.status, Passed, "text files don't change a result");
        c.edited("src/a.rs");
        let mut notes = vec![];
        assert_eq!(c.results(&mut notes).1.status, NotRun);
        assert!(notes[0].contains("changed after the last test run"), "{notes:?}");
        // An edit made while the tests ran makes their result old, too.
        c.started("cargo test");
        c.edited("src/a.rs");
        c.finished("cargo test", Some(0));
        assert_eq!(c.results(&mut vec![]).1.status, NotRun);
        assert_eq!(c.finished("cargo test", None), None, "a stopped command says nothing");
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail_chars("short", 100), "short");
        let long = (0..100).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let t = tail_chars(&long, 60);
        assert!(t.starts_with('…') && t.ends_with("line 99"), "{t}");
        assert!(t.chars().count() <= 62);
    }
}
