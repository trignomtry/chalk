//! `shell`: commands in the person's own environment.
//!
//! A command writes straight to a file, so nothing is lost whatever happens to it: not when it
//! leaves a child behind that keeps the output open, not when it runs into a time limit. A command
//! that takes longer than its foreground time is not killed. It moves to the background, the model
//! goes on, and it is told the result as soon as there is one.

use super::super::util::{self, GroupGuard, floor_boundary, truncate_chars};
use super::super::{Inner, shell_env};
use super::{Outcome, Tool, bool_arg, define, files, num_arg, str_arg};
use crate::engine::{EngineEvent, PermissionKind};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Longer than this and the command goes on in the background: calls made together return together,
/// so one long command would hold up the results of all the others.
const MAX_FOREGROUND: Duration = Duration::from_secs(2 * 60);
/// A command that writes more than this is stuck in a loop.
const MAX_OUTPUT: u64 = 512 * 1024 * 1024;
const SHOWN_HEAD: usize = 8 * 1024;
const SHOWN_TAIL: usize = 22 * 1024;

pub(super) fn definition(inner: &Inner) -> Value {
    let secs = inner.opts.shell_foreground.as_secs();
    define(
        "shell",
        &format!(
            "Run a command with {} in the user's own environment. Use it for builds, tests, git and other programs; use read, grep, glob and edit for files.\n\n- Each call starts a fresh shell in the working directory; use `workdir` instead of `cd`. Nothing can be typed into a running command.\n- After `timeout` milliseconds (default {}, at most {}) a command that is still running moves to the background: it is not stopped, and you receive its result in a `<background-result>` message when it ends. Go on with other work, or end your response to wait for it: you are called again with the result. Never write a loop or `sleep` that waits for it.\n- Set `background: true` only for something that should keep running, such as a dev server. It is stopped when the task ends. Start builds, tests and installs normally, not with this.\n- Long output is shortened and saved to a file, so don't pipe builds or tests through head, tail or grep: that also hides whether they failed.\n- Quote paths that contain spaces. Chain dependent commands with `&&`; run independent ones as parallel calls.",
            inner.shell.name,
            secs * 1000,
            MAX_FOREGROUND.as_millis()
        ),
        json!({
            "command": { "type": "string", "description": "The command to run" },
            "workdir": { "type": "string", "description": "Directory to run it in (default: the working directory)" },
            "timeout": { "type": "integer", "description": "Milliseconds to wait before the command moves to the background" },
            "background": { "type": "boolean", "description": "Start it in the background right away, for servers and watchers" }
        }),
        &["command"],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    Code(i32),
    /// Ended by a signal.
    Signal,
    TooMuchOutput,
    /// Stopped by Chalk.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A tool call is waiting for it.
    Foreground,
    /// It took longer than its foreground time: the model expects its result.
    Promoted,
    /// Meant to keep running.
    Background,
}

struct Job {
    id: String,
    command: String,
    group: i32,
    output: PathBuf,
    started: Instant,
    place: Mutex<Place>,
    exit: watch::Receiver<Option<Exit>>,
}

/// Every command this session started that may still be running.
#[derive(Default)]
pub(crate) struct Jobs {
    list: Mutex<Vec<Arc<Job>>>,
}

impl Jobs {
    fn all(&self) -> Vec<Arc<Job>> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Process groups that are still alive (a command's children can outlive it).
    pub(crate) fn groups(&self) -> Vec<i32> {
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        // Forget finished ones right away: the system may give their number to someone else.
        list.retain(|j| j.exit.borrow().is_none() || util::group_alive(j.group));
        list.iter().map(|j| j.group).filter(|g| util::group_alive(*g)).collect()
    }

    pub(crate) fn kill_all(&self) {
        for g in self.groups() {
            util::killpg(g, util::SIGKILL);
        }
    }

    /// Ask everything to stop, then make it. Returns how many commands were running.
    pub(crate) async fn stop_all(&self) -> usize {
        let groups = self.groups();
        for g in &groups {
            util::killpg(*g, util::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline && groups.iter().any(|g| util::group_alive(*g)) {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        for g in groups.iter().filter(|g| util::group_alive(**g)) {
            util::killpg(*g, util::SIGKILL);
        }
        groups.len()
    }
}

pub(super) async fn run(inner: &Arc<Inner>, args: &Value) -> Tool {
    let command = str_arg(args, &["command", "cmd"]).filter(|c| !c.trim().is_empty()).ok_or("shell needs a `command`.")?.to_string();
    let background = bool_arg(args, &["background", "run_in_background"]).unwrap_or(false);
    let asked = num_arg(args, &["timeout"]).filter(|t| *t > 0).map(|t| {
        // Small numbers were meant as seconds: nobody gives a command 300 milliseconds.
        Duration::from_millis(if t < 1_000 { t * 1_000 } else { t })
    });
    let foreground = asked.unwrap_or(inner.opts.shell_foreground).min(MAX_FOREGROUND);
    let dir = match str_arg(args, &["workdir", "cwd"]).map(str::trim).filter(|d| !d.is_empty() && *d != ".") {
        Some(d) => {
            let target = files::open(inner, d).await?;
            if !target.absolute.is_dir() {
                return Err(format!("The working directory {} does not exist.", target.shown));
            }
            target.absolute
        }
        None => inner.project_root.clone(),
    };
    if let Some(job) = inner.jobs.all().into_iter().find(|j| j.exit.borrow().is_none() && waits_for(&command, j.group)) {
        // From now on the end of the model's answer waits for it, also if it was started as a server.
        let mut place = job.place.lock().unwrap_or_else(|e| e.into_inner());
        if job.exit.borrow().is_none() {
            *place = Place::Promoted;
            return Ok(Outcome::ok(format!(
                "This waiting loop was not run, because it isn't needed: {} has been running for {} and its result is sent to you when it ends. If there is other work to do, do it now. If not, end your response with one short sentence, and you are called again with the result. Output so far:\n{}",
                job.id,
                human(job.started.elapsed()),
                shown_output(&job)
            ))
            .detail("Waiting for the running command"));
        }
    }
    let judged = announced(args);
    let title = format!("Run {}", truncate_chars(util::first_line(&command), 120));
    inner.request_permission(PermissionKind::Shell, title, Some(judged.clone()), Vec::new()).await?;

    let place = if background { Place::Background } else { Place::Foreground };
    let job = start(inner, &command, judged, &dir, place).await?;
    if background {
        // Long enough to notice a server that fails to start.
        let mut exit = job.exit.clone();
        let _ = tokio::time::timeout(Duration::from_millis(1_500), exit.wait_for(Option::is_some)).await;
        if job.exit.borrow().is_none() {
            let so_far = shown_output(&job);
            return Ok(Outcome::ok(format!(
                "Started in the background as {} (process group {}). Output goes to {}.\n{so_far}",
                job.id,
                job.group,
                job.output.display()
            ))
            .detail("Started in the background"));
        }
    }
    // Interrupting the task drops this future, and that must end the command.
    let mut guard = GroupGuard::new(job.group);
    let mut exit = job.exit.clone();
    let waited = tokio::time::timeout(foreground, exit.wait_for(Option::is_some)).await.is_ok();
    guard.disarm();
    if !waited {
        let mut place = job.place.lock().unwrap_or_else(|e| e.into_inner());
        if job.exit.borrow().is_none() {
            *place = Place::Promoted;
            return Ok(Outcome::ok(format!(
                "The command is still running after {} and continues in the background as {}. You will receive its result when it ends; don't poll for it. Its output so far is in {}:\n{}",
                human(foreground),
                job.id,
                job.output.display(),
                shown_output(&job)
            ))
            .detail("Still running; continuing in the background"));
        }
    }
    let ended = (*job.exit.borrow()).unwrap_or(Exit::Stopped);
    let (ok, text) = result_text(&job, ended);
    let output = std::fs::read(&job.output).unwrap_or_default();
    let last = String::from_utf8_lossy(&output[output.len().saturating_sub(600)..]).lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string);
    if output.len() <= SHOWN_HEAD + SHOWN_TAIL {
        // Everything is in the result; the file is of no further use (unless a child still writes).
        if !util::group_alive(job.group) {
            let _ = std::fs::remove_file(&job.output);
        }
    }
    let detail = match (ended, last) {
        (Exit::Code(0), Some(l)) => l,
        (Exit::Code(0), None) => "Done".into(),
        (Exit::Code(n), Some(l)) => format!("exit code {n}: {l}"),
        (Exit::Code(n), None) => format!("exit code {n}"),
        _ => "The command was stopped".into(),
    };
    Ok(if ok { Outcome::ok(text) } else { Outcome::fail(text) }.detail(detail))
}

/// Is this command nothing but a loop that waits for that job to end? (A loop that waits for a
/// server to say it is ready is something else.)
fn waits_for(command: &str, group: i32) -> bool {
    let words: Vec<&str> = command.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    let group = group.to_string();
    let has = |w: &str| words.contains(&w);
    let loops = matches!(words.first(), Some(&"while" | &"until")) && has("sleep") && has("done");
    loops && (has("kill") || has("ps")) && has(&group)
}

fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// The command as the runner sees it, everywhere: with the folder it runs in, because the runner
/// judges it from the project root.
pub(super) fn announced(args: &Value) -> String {
    let command = str_arg(args, &["command", "cmd"]).unwrap_or("");
    match str_arg(args, &["workdir", "cwd"]).map(str::trim).filter(|d| !d.is_empty() && *d != ".") {
        Some(dir) => format!("cd {} && {command}", quote(&files::expand(dir))),
        None => command.to_string(),
    }
}

fn human(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 { format!("{}m {}s", s / 60, s % 60) } else { format!("{s}s") }
}

async fn start(inner: &Arc<Inner>, command: &str, announced: String, dir: &Path, place: Place) -> Result<Arc<Job>, String> {
    let id = format!("sh_{}", crate::util::random_hex(4));
    let output = inner.engine_home.join("tmp").join(format!("{id}.txt"));
    let fail = |e: std::io::Error| format!("Could not start the command: {e}");
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&output).map_err(fail)?;
    let errors = file.try_clone().map_err(fail)?;
    let mut cmd = tokio::process::Command::new(&inner.shell.path);
    cmd.args(["-c", command])
        .current_dir(dir)
        .env_clear()
        .envs(shell_env::environment(&inner.shell, &inner.opts.extra_env).await)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(errors));
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(fail)?;
    drop(cmd);
    let group = child.id().unwrap_or(0) as i32;
    let (tx, rx) = watch::channel(None);
    let job = Arc::new(Job { id, command: announced, group, output, started: Instant::now(), place: Mutex::new(place), exit: rx });
    inner.jobs.list.lock().unwrap_or_else(|e| e.into_inner()).push(job.clone());
    // The watcher must not keep the session alive.
    let session = Arc::downgrade(inner);
    let watched = job.clone();
    tokio::spawn(async move {
        let mut check = tokio::time::interval(Duration::from_secs(2));
        let mut flooded = false;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                _ = check.tick() => {
                    if !flooded && std::fs::metadata(&watched.output).is_ok_and(|m| m.len() > MAX_OUTPUT) {
                        flooded = true;
                        util::killpg(watched.group, util::SIGKILL);
                    }
                }
            }
        };
        let session = session.upgrade();
        let exit = match status {
            _ if flooded => Exit::TooMuchOutput,
            Ok(s) => s.code().map(Exit::Code).unwrap_or(Exit::Signal),
            Err(_) => Exit::Stopped,
        };
        let place = {
            // Together with the waiting call: either it sees the exit, or this sees the promotion.
            let place = watched.place.lock().unwrap_or_else(|e| e.into_inner());
            let _ = tx.send(Some(exit));
            *place
        };
        let Some(inner) = session.filter(|i| !i.stopping()) else { return };
        let exit_code = if let Exit::Code(n) = exit { Some(n) } else { None };
        inner.emit(EngineEvent::CommandFinished { command: watched.command.clone(), exit_code }).await;
        if place != Place::Foreground {
            inner.push_notice(notice(&inner, &watched, exit));
        }
    });
    Ok(job)
}

fn notice(inner: &Inner, job: &Job, exit: Exit) -> String {
    let (_, text) = result_text(job, exit);
    format!(
        "<background-result id=\"{}\" command=\"{}\">\n{}\n</background-result>",
        job.id,
        truncate_chars(util::first_line(&job.command), 200).replace('"', "'"),
        inner.redact(&text)
    )
}

/// The output as the model gets it: whole, or its beginning and its end.
fn shown_output(job: &Job) -> String {
    let bytes = std::fs::read(&job.output).unwrap_or_default();
    let text = clean(&String::from_utf8_lossy(&bytes));
    let text = text.trim_end();
    if text.len() <= SHOWN_HEAD + SHOWN_TAIL {
        return if text.is_empty() { "(no output)".into() } else { text.to_string() };
    }
    let head = floor_boundary(text, SHOWN_HEAD);
    let head = text[..head].rfind('\n').unwrap_or(head);
    let tail = floor_boundary(text, text.len() - SHOWN_TAIL);
    let tail = text[tail..].find('\n').map(|i| tail + i + 1).unwrap_or(tail);
    format!(
        "{}\n\n[… {} lines left out. The full output is in {}; use grep or read with offset and limit on it. …]\n\n{}",
        &text[..head],
        text[head..tail].matches('\n').count(),
        job.output.display(),
        &text[tail..]
    )
}

/// Without colour codes, and with progress bars reduced to their last state.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut line_start = 0;
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
                }
                Some(']') => while chars.next().is_some_and(|c| c != '\u{7}' && c != '\u{1b}') {},
                _ => {
                    chars.next();
                }
            },
            '\r' if chars.peek() != Some(&'\n') => out.truncate(line_start),
            '\r' => {}
            '\n' => {
                out.push('\n');
                line_start = out.len();
            }
            c => out.push(c),
        }
    }
    out
}

fn result_text(job: &Job, exit: Exit) -> (bool, String) {
    let output = shown_output(job);
    let after = human(job.started.elapsed());
    match exit {
        Exit::Code(0) => (true, output),
        Exit::Code(n) => (false, format!("{output}\n\nThe command failed with exit code {n}.")),
        Exit::Signal => (false, format!("{output}\n\nThe command was ended by a signal after {after}.")),
        Exit::TooMuchOutput => (false, format!("{output}\n\nThe command was stopped because it wrote more than {} MB.", MAX_OUTPUT / 1_048_576)),
        Exit::Stopped => (false, format!("{output}\n\nThe command was stopped after {after}.")),
    }
}

impl Inner {
    /// The model ended its answer while commands it expects a result from are still running: wait
    /// for them. Returns whether there is something new to tell it.
    pub(crate) async fn wait_for_promoted_jobs(self: &Arc<Self>) -> bool {
        let waiting: Vec<Arc<Job>> = self
            .jobs
            .all()
            .into_iter()
            .filter(|j| *j.place.lock().unwrap_or_else(|e| e.into_inner()) == Place::Promoted && j.exit.borrow().is_none())
            .collect();
        if waiting.is_empty() {
            return false;
        }
        let names = waiting.iter().map(|j| truncate_chars(util::first_line(&j.command), 80)).collect::<Vec<_>>().join(", ");
        self.note(&format!("Waiting for {names}")).await;
        let mut exits: Vec<_> = waiting.iter().map(|j| j.exit.clone()).collect();
        let any = futures_util::future::select_all(exits.iter_mut().map(|e| Box::pin(e.wait_for(Option::is_some))));
        if tokio::time::timeout(self.opts.background_wait, any).await.is_err() {
            for job in &waiting {
                self.log(&format!("stopped {} after waiting for it: {}", job.id, truncate_chars(&job.command, 200)));
                util::killpg(job.group, util::SIGKILL);
            }
        }
        // The notice is queued right after the exit is known.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && self.no_notices() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        !self.no_notices()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_noise_is_removed() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\r\n10%\r50%\r100%\ndone"), "red\n100%\ndone");
        assert_eq!(clean("\u{1b}]0;title\u{7}x"), "x");
    }

    #[test]
    fn loops_that_wait_for_a_job_are_recognised() {
        assert!(waits_for("while kill -0 12279 2>/dev/null; do sleep 5; done; echo done; tail -80 /x/tmp/sh_7b55d8c3.txt", 12279));
        for other in ["until grep -q ready /x/tmp/sh_7b55d8c3.txt; do sleep 2; done", "tail -3 /x/tmp/sh_7b55d8c3.txt", "kill 12279", "while kill -0 122790; do sleep 5; done", "make && while kill -0 12279; do sleep 1; done", "until curl -s localhost:3000; do sleep 1; done"] {
            assert!(!waits_for(other, 12279), "{other}");
        }
    }

    #[test]
    fn paths_are_quoted_for_the_shell() {
        assert_eq!(quote("/a b/it's"), "'/a b/it'\\''s'");
    }
}
