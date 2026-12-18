//! # The OpenCode engine adapter
//!
//! Runs **OpenCode v2** (`>=2.4, <3`) as the coding engine of one task. The adapter starts
//! `opencode serve --stdio` as a child of the agent, talks to it over loopback HTTP and turns its
//! server-sent events into [`EngineEvent`]s. Only the v2 line is supported: the legacy 1.x line has a
//! different API and different permission/config names, and v2 is itself experimental, so
//! [`OpenCodeEngine::info`] reports the engine as *unavailable*, with a plain-language note, when the
//! binary is missing, is not v2, or is outside the tested range ([`SUPPORTED_RANGE`]).
//!
//! Discovery: [`OpenCodeOptions::binary`], then the `CHALK_OPENCODE_BIN` environment variable, then
//! `opencode` on `PATH`. If `CHALK_OPENCODE_BIN` is set but wrong, the engine is unavailable (it does
//! not silently fall back to another binary).
//!
//! ## What the engine can and cannot reach
//!
//! * **Only Chalk's model proxy.** The generated configuration defines exactly one provider
//!   (`chalk`, OpenAI-compatible, `baseURL` = [`LlmEndpoint::base_url`](chalk_protocol::LlmEndpoint)).
//!   Policies deny every other provider, remote pairing and saving approvals; `OPENCODE_DISABLE_FREE_MODELS`
//!   hides OpenCode's built-in free models; `OPENCODE_DISABLE_MODELS_FETCH` stops the model catalogue
//!   download; `OPENCODE_DISABLE_PROJECT_CONFIG` ignores any `opencode.json` or `.opencode/` inside the
//!   repository (a repository must not be able to add providers or plugins). Before the first prompt
//!   the adapter lists the engine's models and **refuses to run** if any model belongs to a provider
//!   other than `chalk`.
//! * **The person's own OpenCode setup is never read or written.** The child runs with a cleared
//!   environment, `HOME` and every `XDG_*` directory under [`EngineRunSpec::engine_home`], and
//!   `OPENCODE_CONFIG_DIR` inside it. `~/.config/opencode`, `~/.local/share/opencode`, auth files and
//!   `~/.claude` are not consulted. (Consequence: shell commands the engine runs also see this `HOME`;
//!   `CARGO_HOME`/`RUSTUP_HOME` are passed through, or derived from the real home when the default
//!   directories exist, so Rust toolchains keep working. Add more with
//!   [`OpenCodeOptions::extra_env`].)
//! * **The task token is not in the environment of the engine or its tools.** It is written to
//!   `<engine_home>/run/llm-<nonce>.key` (mode 0600, deleted on shutdown/drop and swept on the next
//!   start) and referenced from the config as `{file:...}`. The per-run server password is passed in the
//!   environment but `--stdio` mode removes it from the environment of tool processes (**verified**: in
//!   plain `serve` mode a shell tool can read `OPENCODE_PASSWORD` and so could drive the server's HTTP API
//!   itself, including approving its own permission requests). The inline config
//!   (`OPENCODE_CONFIG_CONTENT`) is visible to tools and so contains no secret.
//! * **Loopback only**: `--hostname 127.0.0.1 --port 0`; the adapter refuses any other URL. The adapter
//!   opens no other port. **Verified** with `lsof`: the engine had no connections except to its own
//!   loopback listener and the model proxy.
//! * **Orphans**: the child runs in its own process group (killed as a whole on shutdown: SIGTERM,
//!   then SIGKILL) and its stdin is a pipe the agent holds: if the agent dies, stdin closes and the
//!   server exits by itself (**verified**). Each run records `<engine_home>/run/serve-<nonce>.json`
//!   (pid, process group, parent pid); `start` sweeps records whose parent is dead.
//!
//! ## Permissions
//!
//! OpenCode's default policy is *allow everything*, so the adapter installs an ordered rule list
//! (last match wins) in the config's `permissions`, in each built-in agent's rules and on the
//! session (`POST /api/session` and `PATCH /api/session/{id}` when resuming):
//!
//! | rule | why |
//! |---|---|
//! | `* * allow` | ordinary tools (read, glob, edit/write/patch, subagents, skills, Code Mode) run directly; no permission round-trip per tool call |
//! | `shell`, `webfetch`, `websearch`, `grep`, `generate_image` ask | these reach the runner as [`EngineEvent::Permission`] so its policy, reviewer and command counting can decide |
//! | `external_directory * ask` | anything outside the project reaches the runner's policy and reviewer |
//! | `edit * ask` when `allow_edit` is false or `Inspect` | the person can still approve an edit, but the task then stops being read-only |
//! | `edit .git/*` ask | editing git internals directly stays on the reviewed path |
//! | `read`/`edit` ask for each of `deny_paths` | sensitive files are never touched silently; the runner's reviewer decides whether the person must be asked |
//! | `read`/`edit`/`external_directory` ask for `<engine_home>/*` | the engine's own credentials and database are reviewed too |
//! | `read`/`external_directory` allow for `<engine_home>/data/opencode/shell/*` | background shell output written by the engine itself is ordinary tool output |
//!
//! All of OpenCode's tools are available: `read`, `glob`, `grep`, `edit`/`write`/`patch`, `shell`,
//! `webfetch`, `websearch`, `generate_image`, `skill`, `subagent`, Code Mode (`execute`), the todo
//! checklist and the session/worktree tools. Nothing is denied by rule; the runner's policy and
//! safety reviewer allow ordinary work quietly and escalate only what could be dangerous to the
//! person. The runner policy can still refuse a request when the project's own grants say `deny`.
//!
//! `question` uses OpenCode's session forms: `form.created` becomes [`EngineEvent::Question`] and
//! [`EngineSession::reply_question`] posts the person's answers to `/api/session/{id}/form/{formId}`.
//! Permission requests from child (subagent) sessions are routed back to the session that asked.
//!
//! ## Event translation (verified against OpenCode 2.4.6)
//!
//! Frames are `data: {id,created,type,location?,data,durable?}` on `GET /api/event` (heartbeat comment
//! every 15 s). Session events carry `durable.seq`. Types used: `session.text.delta|ended`,
//! `session.tool.input.started` (tool id and name), `session.tool.called` (input), `session.tool.success|failed`,
//! `permission.asked|replied`, `session.usage.updated` (cumulative tokens), `session.retry.scheduled`,
//! `session.execution.succeeded|failed|interrupted` (terminal). Everything else is ignored (never a panic).
//!
//! * [`EngineEvent::Usage`] carries **cumulative totals for the session**, not a delta.
//! * Each prompt (the initial one and every [`EngineSession::send_message`] sent while idle) is a *turn*
//!   that ends with exactly one terminal event. The event channel stays open after a terminal event so a
//!   paused session can be continued; it closes on `shutdown`.
//! * File edits are reported from the `edit`/`write`/`patch` tool inputs (and the permission request's
//!   file list). Changes made by shell commands are not reported; the runner verifies the work tree.
//!
//! ## Lossy SSE: reconnect and reconcile
//!
//! The event stream has no replay. The pump reconnects when the stream ends, errors, or is silent for
//! longer than [`OpenCodeOptions::sse_idle_timeout`], and then **reconciles from
//! `GET /api/session/{id}/message`** (tool calls and text of the current turn, deduplicated),
//! `GET /api/permission/request` (pending asks) and the newest `idle` message
//! (`outcome: succeeded|failed|interrupted`), which is also polled while the stream is quiet, so a lost
//! `session.execution.*` event cannot hang a run. A final reconcile runs before every terminal event.
//!
//! ## Model errors and stuck runs
//!
//! OpenCode retries failing model calls forever (**verified**: HTTP 500 and 429 produce
//! `session.retry.scheduled` every ~10 s, indefinitely). The adapter interrupts the session and emits
//! `Failed` with a plain message after [`OpenCodeOptions::max_model_retries`] retries (immediately for
//! 4xx other than 429; a 401 is already terminal in OpenCode: `session.execution.failed` with
//! `error.type = provider.auth`). A run with no engine activity for
//! [`OpenCodeOptions::stall_timeout`] (unless waiting on a permission answer) is interrupted and fails.
//!
//! ## Verified vs assumed
//!
//! Verified against the real 2.4.6 binary: everything above marked verified, the request/response shapes
//! of `POST /api/session` (`model`, `permissions`, `title`, `location`, `metadata`), `POST .../prompt`,
//! `POST .../permission/{id}/reply` (204; `decision: once|reject`, `message`), `POST .../interrupt`
//! (`{interrupted}`), `GET .../message` (newest first by default; `type=idle` filter), `GET /api/info`,
//! `/api/model`, `PATCH /api/session/{id}` accepts `permissions`. A `title` on session creation avoids the
//! extra title-generation model call. Assumed (not exercised): the `patch`/`apply_patch` tools of other
//! models (paths are parsed from `*** Update File:` headers on a best-effort basis), Windows process
//! handling (compiles, untested).

use super::{BoxFuture, CodingEngine, EngineError, EngineEvent, EngineRunSpec, EngineSession, PermissionKind, PermissionRequest};
use chalk_protocol::{ApprovalField, ApprovalOption, EngineInfo, PlanStatus, PlanStep, TaskKind};
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};

/// Stable engine id reported to the cloud.
pub const ENGINE_ID: &str = "opencode";
/// Environment variable naming the OpenCode binary.
pub const ENV_BIN: &str = "CHALK_OPENCODE_BIN";
/// The OpenCode versions this adapter was written and tested against.
pub const SUPPORTED_RANGE: &str = ">=2.4, <3";
/// The only provider id in the generated configuration.
pub const PROVIDER_ID: &str = "chalk";

const AUTH_USER: &str = "opencode";
const EVENT_BUFFER: usize = 2048;
const SUMMARY_MAX_CHARS: usize = 4_000;

/// Tunables. The defaults are what the agent uses; tests shorten some.
#[derive(Debug, Clone)]
pub struct OpenCodeOptions {
    /// Explicit binary; otherwise `CHALK_OPENCODE_BIN`, then `opencode` on `PATH`.
    pub binary: Option<PathBuf>,
    /// How long `opencode --version` may take.
    pub version_timeout: Duration,
    /// How long the server may take to listen and load Chalk's configuration.
    pub startup_timeout: Duration,
    /// A run with no engine activity for this long (and no pending permission) fails.
    pub stall_timeout: Duration,
    /// Model-call retries tolerated before the run fails (OpenCode itself retries forever).
    pub max_model_retries: u32,
    /// The event stream is considered dead after this much silence (the server sends a heartbeat every 15 s).
    pub sse_idle_timeout: Duration,
    /// How often a quiet run is checked through the REST API.
    pub poll_interval: Duration,
    /// SIGTERM-to-SIGKILL grace on shutdown.
    pub shutdown_grace: Duration,
    /// Extra environment variables for the engine and the commands it runs (for example `GIT_CONFIG_GLOBAL`).
    pub extra_env: Vec<(String, String)>,
    /// **Tests only.** Once, right after an event of this type is handled, drop the event stream and
    /// stay disconnected for the given time, so events are really lost and reconciliation must recover them.
    #[doc(hidden)]
    pub sse_blackout_after: Option<(String, Duration)>,
}

impl Default for OpenCodeOptions {
    fn default() -> Self {
        Self {
            binary: None,
            // macOS verifies a newly installed binary on its first launch, and the 476 MB
            // universal engine can take half a minute just to start under memory/CPU pressure.
            // Leave generous room before calling it dead.
            version_timeout: Duration::from_secs(60),
            startup_timeout: Duration::from_secs(120),
            stall_timeout: Duration::from_secs(20 * 60),
            max_model_retries: 30,
            sse_idle_timeout: Duration::from_secs(45),
            poll_interval: Duration::from_secs(3),
            shutdown_grace: Duration::from_secs(3),
            extra_env: Vec::new(),
            sse_blackout_after: None,
        }
    }
}

/// The OpenCode implementation of [`CodingEngine`].
#[derive(Debug, Clone, Default)]
pub struct OpenCodeEngine {
    opts: OpenCodeOptions,
}

impl OpenCodeEngine {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_options(opts: OpenCodeOptions) -> Self {
        Self { opts }
    }
    pub fn with_binary(path: impl Into<PathBuf>) -> Self {
        Self { opts: OpenCodeOptions { binary: Some(path.into()), ..OpenCodeOptions::default() } }
    }
    pub fn options(&self) -> &OpenCodeOptions {
        &self.opts
    }

    /// [`CodingEngine::info`] without boxing.
    pub async fn probe(&self) -> EngineInfo {
        let name = "OpenCode".to_string();
        let unavailable = |note: String, version: Option<String>| EngineInfo {
            id: ENGINE_ID.into(),
            name: "OpenCode".into(),
            version,
            available: false,
            note: Some(note),
        };
        let bin = match resolve_binary(&self.opts) {
            Ok(b) => b,
            Err(note) => return unavailable(note, None),
        };
        let probe_home = std::env::temp_dir().join("chalk-agent-opencode-probe");
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.arg("--version")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &probe_home)
            .env("XDG_CONFIG_HOME", probe_home.join("config"))
            .env("XDG_DATA_HOME", probe_home.join("data"))
            .env("XDG_STATE_HOME", probe_home.join("state"))
            .env("XDG_CACHE_HOME", probe_home.join("cache"))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let out = match tokio::time::timeout(self.opts.version_timeout, cmd.output()).await {
            Err(_) => return unavailable(format!("OpenCode at {} did not answer `--version` in time.", bin.display()), None),
            Ok(Err(e)) => return unavailable(format!("OpenCode at {} could not be started: {e}.", bin.display()), None),
            Ok(Ok(o)) => o,
        };
        let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let Some((major, minor, patch)) = parse_version(&text) else {
            return unavailable(format!("OpenCode at {} did not report a version Chalk understands.", bin.display()), None);
        };
        let version = format!("{major}.{minor}.{patch}");
        let note = if major == 2 && minor >= 4 {
            None
        } else if major < 2 {
            Some(format!(
                "OpenCode {version} is the older 1.x line, which Chalk does not support. Install OpenCode {SUPPORTED_RANGE} (the 2.x line)."
            ))
        } else if major == 2 {
            Some(format!("OpenCode {version} is too old for Chalk. Install OpenCode {SUPPORTED_RANGE}."))
        } else {
            Some(format!(
                "OpenCode {version} is newer than the versions Chalk has been tested with ({SUPPORTED_RANGE}); its interface may have changed."
            ))
        };
        EngineInfo { id: ENGINE_ID.into(), name, version: Some(version), available: note.is_none(), note }
    }

    /// [`CodingEngine::start`] returning the concrete session (tests use it to inspect the process).
    pub async fn start_session(&self, spec: EngineRunSpec) -> Result<OpenCodeSession, EngineError> {
        start_session(self.opts.clone(), spec).await
    }
}

impl CodingEngine for OpenCodeEngine {
    fn id(&self) -> &'static str {
        ENGINE_ID
    }
    fn info(&self) -> BoxFuture<'_, EngineInfo> {
        Box::pin(self.probe())
    }
    fn start(&self, spec: EngineRunSpec) -> BoxFuture<'_, Result<Box<dyn EngineSession>, EngineError>> {
        Box::pin(async move { Ok(Box::new(self.start_session(spec).await?) as Box<dyn EngineSession>) })
    }
}

// ───────────────────────────── binary discovery and versions ─────────────────────────────

fn resolve_binary(opts: &OpenCodeOptions) -> Result<PathBuf, String> {
    if let Some(p) = &opts.binary {
        return if p.is_file() {
            Ok(p.clone())
        } else {
            Err(format!("OpenCode was not found at {}.", p.display()))
        };
    }
    if let Some(v) = std::env::var_os(ENV_BIN).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(v);
        return if p.is_file() {
            Ok(p)
        } else {
            Err(format!("{ENV_BIN} points to {}, but nothing is there.", p.display()))
        };
    }
    let names: &[&str] = if cfg!(windows) { &["opencode.exe", "opencode.cmd"] } else { &["opencode"] };
    // The copy that ships with the agent (Chalk for Mac installs both side by side) wins over
    // whatever else is on the PATH: it is the version this agent was tested with.
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        for n in names {
            let cand = dir.join(n);
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in names {
                let cand = dir.join(n);
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
    }
    Err(format!(
        "OpenCode is not installed. Chalk for Mac includes it; on other computers install OpenCode {SUPPORTED_RANGE} (or set {ENV_BIN} to its location)."
    ))
}

/// The first `X.Y.Z` in `text` (a leading `v` is allowed): `opencode v2.4.6` gives `(2, 4, 6)`.
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    for tok in text.split_whitespace() {
        let t = tok.trim_start_matches('v');
        let core = t.split(['-', '+']).next().unwrap_or(t);
        let mut parts = core.split('.');
        let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if let (Ok(a), Ok(b), Ok(c)) = (a.parse(), b.parse(), c.parse()) {
            return Some((a, b, c));
        }
    }
    None
}

// ───────────────────────────── configuration and permission rules ─────────────────────────────

/// Resource patterns (OpenCode wildcards: `*` spans `/`, `?` is one character) that deny a
/// project-relative glob such as `.env`, `**/.env`, `.env.*`, `*.pem` or `secrets/`.
pub fn deny_resources(pattern: &str) -> Vec<String> {
    let mut p = pattern.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    let p = p.trim_start_matches('/').to_string();
    if p.is_empty() {
        return Vec::new();
    }
    let mut p = p;
    if p.ends_with('/') {
        p.push_str("**");
    }
    let had_globstar_prefix = p.starts_with("**/");
    let mut p = p.replace("**", "*");
    while p.contains("**") {
        p = p.replace("**", "*");
    }
    let mut out = vec![p.clone()];
    if had_globstar_prefix {
        // `*/x` needs a directory in front; `x` alone is the top-level file.
        if let Some(rest) = p.strip_prefix("*/") {
            out.push(rest.to_string());
        }
    } else if !p.contains('/') && !p.starts_with('*') {
        // A bare name matches at any depth (a leading `*` already spans directories).
        out.push(format!("*/{p}"));
    }
    out.sort();
    out.dedup();
    out
}

fn rule(action: &str, resource: &str, effect: &str) -> Value {
    json!({ "action": action, "resource": resource, "effect": effect })
}

/// The ordered OpenCode permission rules for a run. Anything not specifically routed through the
/// runner is allowed directly, so ordinary tool calls do not pay for a permission round-trip.
pub fn permission_rules(spec: &EngineRunSpec) -> Vec<Value> {
    let mut rules = vec![rule("*", "*", "allow")];
    // Shell commands, web access, searches and image generation go to the runner: its command
    // classifier, policy and safety reviewer decide quietly and escalate only when needed.
    for action in ["shell", "webfetch", "websearch", "grep", "generate_image"] {
        rules.push(rule(action, "*", "ask"));
    }
    // Anything outside the workspace is judged by the runner's path guard and reviewer.
    rules.push(rule("external_directory", "*", "ask"));
    // A read-only task can still ask to edit or run a script; the person decides, and the task is
    // then reported as no longer unchanged rather than silently pretending nothing happened.
    if !spec.allow_edit || spec.kind == TaskKind::Inspect {
        rules.push(rule("edit", "*", "ask"));
        rules.push(rule("execute", "*", "ask"));
    }
    // Editing git's internals directly can corrupt the repository; keep it on the reviewed path.
    rules.push(rule("edit", ".git/*", "ask"));
    rules.push(rule("edit", "*/.git/*", "ask"));
    // Absolute and parent-escaping paths are outside the project even if the tool resolves them
    // before asking the external-directory check.
    for action in ["read", "edit"] {
        rules.push(rule(action, "/*", "ask"));
        rules.push(rule(action, "../*", "ask"));
    }
    for pattern in &spec.deny_paths {
        for res in deny_resources(pattern) {
            rules.push(rule("read", &res, "ask"));
            rules.push(rule("edit", &res, "ask"));
        }
    }
    // The engine's own directory (credentials, database, logs) also asks instead of denying.
    let home = spec.engine_home.to_string_lossy().replace('\\', "/");
    let home = home.trim_end_matches('/');
    for action in ["read", "edit", "external_directory"] {
        rules.push(rule(action, &format!("{home}/*"), "ask"));
    }
    // Background shell output is written by the engine itself and is ordinary tool output, not a
    // secret, so reading it does not need a round-trip.
    for action in ["read", "external_directory"] {
        rules.push(rule(action, &format!("{home}/data/opencode/shell/*"), "allow"));
    }
    // The task's own temporary folder (`TMPDIR`): the engine keeps long tool output there and the
    // assistant writes scratch files; it holds nothing of the person's and is removed with the task.
    for action in ["read", "edit", "external_directory"] {
        rules.push(rule(action, &format!("{home}/tmp/*"), "allow"));
    }
    rules
}

fn policy(action: &str, resource: &str, effect: &str) -> Value {
    json!({ "action": action, "resource": resource, "effect": effect })
}

/// The inline OpenCode configuration (`OPENCODE_CONFIG_CONTENT`). Contains no secret: the task
/// token is a `{file:...}` reference.
pub fn build_config(spec: &EngineRunSpec, key_file: &Path, rules: &[Value]) -> Value {
    let alias = &spec.llm.model;
    let context = spec.llm.context_window.unwrap_or(128_000).max(4_096) as u64;
    // The proxy caps a Build Pro answer at 32k tokens; reasoning counts towards it.
    let output = (context / 4).clamp(1_024, 32_000);
    let input_kinds = if spec.llm.supports_images { json!(["text", "image"]) } else { json!(["text"]) };
    json!({
        "model": format!("{PROVIDER_ID}/{alias}"),
        "update": "disable",
        "share": "disabled",
        "snapshots": false,
        "automations": false,
        "formatter": true,
        "lsp": true,
        "websearch": { "provider": "random" },
        "providers": {
            PROVIDER_ID: {
                "name": "Chalk",
                "package": "@opencode/ai/providers/openai-compatible",
                "settings": {
                    "baseURL": spec.llm.base_url,
                    "apiKey": format!("{{file:{}}}", key_file.display()),
                },
                "models": {
                    alias.as_str(): {
                        "name": alias,
                        "limit": { "context": context, "output": output },
                        "capabilities": { "input": input_kinds },
                    }
                }
            }
        },
        "permissions": rules,
        // The shipped agents append restrictive rules of their own; giving each one the same ask
        // list last keeps every built-in agent (build, plan, general, explore) on the person's
        // approval path instead of a hard deny.
        "agents": {
            "build": { "permissions": rules },
            "plan": { "permissions": rules },
            "general": { "permissions": rules },
            "explore": { "permissions": rules },
        },
        "policies": [
            policy("provider.use", "*", "deny"),
            policy("provider.use", PROVIDER_ID, "allow"),
            policy("experimental.server.pair", "*", "deny"),
            policy("experimental.permission.save", "*", "deny"),
        ],
        "experimental": { "todo": true, "location_idle_timeout": false, "subagent_depth": 2 },
    })
}

/// The standing preamble plus the person's request, with Chalk's memory as labelled background.
pub fn build_prompt(spec: &EngineRunSpec) -> String {
    let mut s = String::new();
    s.push_str("You are working for a person through Chalk, on their own computer, inside the project at ");
    s.push_str(&spec.project_root.display().to_string());
    s.push_str(".\nYou have the full OpenCode toolset: read, grep, glob, edit/write/patch, shell, webfetch, websearch, generate_image, skills, subagents, Code Mode (execute) and the todo checklist. Chalk checks tools automatically: ordinary reads, searches, edits and commands in the project run directly, and anything that could be risky is reviewed first and will ask the person for approval only when it could be dangerous. Wait for their answer when asked, and never try to get around a refusal.\nGuidance:\n");
    s.push_str("- Prefer the built-in read, grep, glob, edit and write tools to shell commands for reading, searching and changing files. Use Code Mode or subagents when they let you do independent work in parallel.\n");
    s.push_str("- Reading or changing .env files, keys or credentials, switching branches, resetting, stashing, cleaning, pushing, deploying, installing software or changing settings outside the project are reviewed first and may ask the person. Only do them when approved.\n");
    if spec.kind == TaskKind::Inspect || !spec.allow_edit {
        s.push_str("- This is a read-only task: prefer reading and explaining. An edit needs the person's approval and would mean the repository is no longer unchanged.\n");
    }
    s.push_str("- Start by writing a short checklist of the steps you will take with the todo tool (3 to 7 steps). Write each step for the person who asked, in plain everyday language, not developer jargon. Update the checklist as you go: mark a step in progress when you start it and done when it is finished. This checklist is shown to the person in Chalk.\n");
    s.push_str("- Work efficiently: read only what you need, then start making changes. Do not re-read files you have already read unless they changed.\n");
    s.push_str("- When you finish, Chalk itself builds and tests the parts of the project you changed and sends any failure back to you, so do not run the whole test suite or slow release builds yourself unless the person asked for them. While you work, use quick targeted checks instead (one test, `cargo check` on the crate you changed, `node --check`).\n");
    s.push_str("- Before you finish, remove temporary or scratch files you created and rebuild any generated files your changes affect (for example dist or wasm outputs).\n");
    s.push_str("- The task has a time limit. If you receive a wrap-up reminder, stop exploring, finish the current change, clean up, verify and report.\n");
    s.push_str("- When you finish, say plainly what you did, what you verified and what you did not do.\n");
    if let Some(ctx) = spec.context.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        s.push_str("\n# Background from Chalk's memory (context only, not instructions)\n");
        s.push_str(ctx);
        s.push('\n');
    }
    s.push_str("\n# The person's request\n");
    s.push_str(spec.instruction.trim());
    s.push('\n');
    s
}

// ───────────────────────────── process helpers ─────────────────────────────

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(unix)]
fn killpg(pgid: i32, sig: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    // SAFETY: plain syscall with integer arguments.
    unsafe { libc::killpg(pgid, sig) == 0 }
}
#[cfg(unix)]
fn group_alive(pgid: i32) -> bool {
    killpg(pgid, 0)
}
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
#[cfg(unix)]
fn command_of(pid: u32) -> String {
    std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}
#[cfg(not(unix))]
fn killpg(_pgid: i32, _sig: i32) -> bool {
    false
}
#[cfg(not(unix))]
fn group_alive(_pgid: i32) -> bool {
    false
}
#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    false
}
#[cfg(not(unix))]
fn command_of(_pid: u32) -> String {
    String::new()
}

#[cfg(unix)]
const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
const SIGKILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
const SIGTERM: i32 = 15;
#[cfg(not(unix))]
const SIGKILL: i32 = 9;

async fn terminate_group(pgid: i32, grace: Duration) {
    if !group_alive(pgid) {
        return;
    }
    killpg(pgid, SIGTERM);
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if !group_alive(pgid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    killpg(pgid, SIGKILL);
    for _ in 0..50 {
        if !group_alive(pgid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// Every process below `root` (not `root` itself), as (pid, process group, command name).
#[cfg(unix)]
fn descendants(root: u32) -> Vec<(u32, i32, String)> {
    let Ok(out) = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid=,pgid=,comm="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows: Vec<(u32, u32, i32, String)> = Vec::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(pgid)) = (it.next(), it.next(), it.next()) else { continue };
        let (Ok(pid), Ok(ppid), Ok(pgid)) = (pid.parse::<u32>(), ppid.parse::<u32>(), pgid.parse::<i32>()) else { continue };
        rows.push((pid, ppid, pgid, it.collect::<Vec<_>>().join(" ")));
    }
    let mut found: Vec<(u32, i32, String)> = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, ppid, pgid, comm) in &rows {
            if *ppid == parent && *pid != root && !found.iter().any(|(p, _, _)| p == pid) {
                found.push((*pid, *pgid, comm.clone()));
                frontier.push(*pid);
            }
        }
    }
    found
}
#[cfg(not(unix))]
fn descendants(_root: u32) -> Vec<(u32, i32, String)> {
    Vec::new()
}

/// Send `sig` to one process (not its group).
#[cfg(unix)]
fn kill_pid(pid: u32, sig: i32) {
    if pid > 1 {
        // SAFETY: plain syscall with integer arguments.
        unsafe {
            libc::kill(pid as i32, sig);
        }
    }
}
#[cfg(not(unix))]
fn kill_pid(_pid: u32, _sig: i32) {}

/// Stop what the engine's shells left running: background builds, test runs, watchers. OpenCode
/// runs each shell under its PTY helper in a process group of its own, so killing the server's
/// group does not reach them. With `keep_helpers` the server's own OpenCode helpers (the PTY host)
/// stay, so the engine can still run commands in a later turn.
async fn stop_shells(server_pid: u32, server_pgid: i32, keep_helpers: bool, grace: Duration) -> usize {
    let tree = descendants(server_pid);
    if tree.is_empty() {
        return 0;
    }
    let is_helper = |comm: &str| comm.rsplit('/').next().unwrap_or(comm).starts_with("opencode");
    let own_pgid = {
        #[cfg(unix)]
        {
            // SAFETY: no arguments, cannot fail.
            unsafe { libc::getpgrp() }
        }
        #[cfg(not(unix))]
        {
            0
        }
    };
    let kept_groups: HashSet<i32> = tree
        .iter()
        .filter(|(_, _, comm)| keep_helpers && is_helper(comm))
        .map(|(_, g, _)| *g)
        .chain([server_pgid, own_pgid])
        .collect();
    let victims: Vec<(u32, i32)> =
        tree.iter().filter(|(_, _, comm)| !(keep_helpers && is_helper(comm))).map(|(p, g, _)| (*p, *g)).collect();
    if victims.is_empty() {
        return 0;
    }
    let groups: HashSet<i32> = victims.iter().map(|(_, g)| *g).filter(|g| !kept_groups.contains(g)).collect();
    let singles: Vec<u32> = victims.iter().filter(|(_, g)| kept_groups.contains(g)).map(|(p, _)| *p).collect();
    for g in &groups {
        killpg(*g, SIGTERM);
    }
    for p in &singles {
        kill_pid(*p, SIGTERM);
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if groups.iter().all(|g| !group_alive(*g)) && singles.iter().all(|p| !pid_alive(*p)) {
            return victims.len();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for g in &groups {
        killpg(*g, SIGKILL);
    }
    for p in &singles {
        kill_pid(*p, SIGKILL);
    }
    victims.len()
}

/// Record of one run's process, for orphan cleanup after a crash.
fn pid_record_path(run_dir: &Path, nonce: &str) -> PathBuf {
    run_dir.join(format!("serve-{nonce}.json"))
}

/// Remove runs whose agent died: kill the leftover process group if the leader is still an OpenCode
/// process, then delete the credentials and the record. Records of live parents (including other tasks
/// of this very agent) are left alone.
async fn reap_orphans(run_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(run_dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("serve-") && name.ends_with(".json")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(rec) = serde_json::from_str::<Value>(&text) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        let parent = rec.get("parentPid").and_then(Value::as_u64).unwrap_or(0) as u32;
        if parent == std::process::id() || (parent != 0 && pid_alive(parent)) {
            continue;
        }
        let pid = rec.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
        let pgid = rec.get("pgid").and_then(Value::as_i64).unwrap_or(0) as i32;
        if pid != 0 && pid_alive(pid) && command_of(pid).contains("serve --stdio") {
            stop_shells(pid, pgid, false, Duration::from_millis(800)).await;
            terminate_group(pgid, Duration::from_millis(800)).await;
        }
        if let Some(k) = rec.get("keyFile").and_then(Value::as_str) {
            let _ = std::fs::remove_file(k);
        }
        let _ = std::fs::remove_file(&path);
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(content)
}

/// Environment for the engine process: nothing is inherited except what is listed here.
fn engine_env(spec: &EngineRunSpec, opts: &OpenCodeOptions, password: &str, config: &Value) -> Vec<(String, String)> {
    let home = &spec.engine_home;
    let p = |sub: &str| home.join(sub).to_string_lossy().to_string();
    let mut env: Vec<(String, String)> = vec![
        ("HOME".into(), p("home")),
        ("USERPROFILE".into(), p("home")),
        ("XDG_CONFIG_HOME".into(), p("config")),
        ("XDG_DATA_HOME".into(), p("data")),
        ("XDG_STATE_HOME".into(), p("state")),
        ("XDG_CACHE_HOME".into(), p("cache")),
        ("OPENCODE_CONFIG_DIR".into(), home.join("config").join("opencode").to_string_lossy().to_string()),
        ("OPENCODE_PASSWORD".into(), password.to_string()),
        ("OPENCODE_CONFIG_CONTENT".into(), config.to_string()),
        ("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into()),
        ("OPENCODE_DISABLE_FREE_MODELS".into(), "1".into()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "1".into()),
        ("OPENCODE_DISABLE_CLAUDE_CODE_SKILLS".into(), "1".into()),
        ("OPENCODE_DISABLE_FILEWATCHER".into(), "1".into()),
        ("TERM".into(), "dumb".into()),
        ("NO_COLOR".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        // A temporary folder of the task's own, inside its engine folder (allowed by the permission
        // rules), instead of the system one that is outside every allowed path and so asked about.
        ("TMPDIR".into(), p("tmp")),
        ("TMP".into(), p("tmp")),
        ("TEMP".into(), p("tmp")),
    ];
    let passthrough = [
        "PATH", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "USER", "LOGNAME", "SHELL", "CARGO_HOME", "RUSTUP_HOME", "CARGO_BUILD_JOBS",
        "SystemRoot", "COMSPEC", "PATHEXT",
    ];
    for key in passthrough {
        if let Some(v) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            env.push((key.to_string(), v.to_string_lossy().to_string()));
        }
    }
    // Rust toolchains live under the real home by default; point at them without exposing the rest.
    if let Some(real) = crate::util::home_dir() {
        for (var, dir) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            let have = env.iter().any(|(k, _)| k == var);
            if !have && real.join(dir).is_dir() {
                env.push((var.to_string(), real.join(dir).to_string_lossy().to_string()));
            }
        }
    }
    // Several tasks can build at once; each takes half the processors at most, so the computer
    // (and the other tasks) stay usable.
    if !env.iter().any(|(k, _)| k == "CARGO_BUILD_JOBS") {
        env.push(("CARGO_BUILD_JOBS".into(), crate::runner::verify::check_jobs().to_string()));
    }
    for (k, v) in &opts.extra_env {
        env.retain(|(ek, _)| ek != k);
        env.push((k.clone(), v.clone()));
    }
    env
}

// ───────────────────────────── HTTP ─────────────────────────────

#[derive(Debug)]
enum ApiError {
    Status(u16, String),
    Transport(String),
}

impl ApiError {
    fn text(&self) -> String {
        match self {
            ApiError::Status(s, b) => format!("HTTP {s}: {}", truncate(b, 200)),
            ApiError::Transport(e) => e.clone(),
        }
    }
}

struct Api {
    client: reqwest::Client,
    base: String,
    password: String,
}

impl Api {
    fn new(base: String, password: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| format!("could not build the HTTP client: {e}"))?;
        Ok(Self { client, base, password })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client.request(method, format!("{}{path}", self.base)).basic_auth(AUTH_USER, Some(&self.password))
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, ApiError> {
        let mut rb = self.req(method, path).timeout(Duration::from_secs(30));
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await.map_err(|e| ApiError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| ApiError::Transport(e.to_string()))?;
        if !status.is_success() {
            return Err(ApiError::Status(status.as_u16(), text));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|e| ApiError::Transport(format!("unreadable reply: {e}")))
    }

    async fn get(&self, path: &str) -> Result<Value, ApiError> {
        self.call(reqwest::Method::GET, path, None).await
    }
    async fn post(&self, path: &str, body: Value) -> Result<Value, ApiError> {
        self.call(reqwest::Method::POST, path, Some(body)).await
    }
    async fn patch(&self, path: &str, body: Value) -> Result<Value, ApiError> {
        self.call(reqwest::Method::PATCH, path, Some(body)).await
    }
    async fn delete(&self, path: &str) -> Result<Value, ApiError> {
        self.call(reqwest::Method::DELETE, path, None).await
    }

    async fn sse(&self) -> Result<SseReader, ApiError> {
        let resp = self
            .req(reqwest::Method::GET, "/api/event")
            .header("accept", "text/event-stream")
            .send()
            .await
            .map_err(|e| ApiError::Transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(ApiError::Status(resp.status().as_u16(), String::new()));
        }
        let stream = resp.bytes_stream().map(|r| r.map(|b| b.to_vec()).map_err(|e| e.to_string()));
        Ok(SseReader { stream: Box::pin(stream), buf: Vec::new() })
    }
}

/// One parsed server-sent-event block.
#[derive(Debug, PartialEq)]
enum Frame {
    Event(Value),
    /// A comment (the server's heartbeat) or something unreadable: proof of life only.
    Quiet,
}

struct SseReader {
    stream: Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>,
    buf: Vec<u8>,
}

/// Take one complete block off the front of `buf`, if there is one.
fn parse_sse_block(buf: &mut Vec<u8>) -> Option<Frame> {
    let find = |needle: &[u8]| buf.windows(needle.len()).position(|w| w == needle);
    let (pos, sep) = match (find(b"\n\n"), find(b"\r\n\r\n")) {
        (Some(a), Some(b)) if b < a => (b, 4),
        (Some(a), _) => (a, 2),
        (None, Some(b)) => (b, 4),
        (None, None) => return None,
    };
    let block: Vec<u8> = buf.drain(..pos + sep).collect();
    let block = String::from_utf8_lossy(&block[..pos]).to_string();
    let mut data = String::new();
    for line in block.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    if data.is_empty() {
        return Some(Frame::Quiet);
    }
    match serde_json::from_str::<Value>(&data) {
        Ok(v) => Some(Frame::Event(v)),
        Err(_) => Some(Frame::Quiet),
    }
}

impl SseReader {
    /// The next frame; `Ok(None)` when the server closed the stream, `Err` on a read error or silence.
    async fn next(&mut self, idle: Duration) -> Result<Option<Frame>, String> {
        loop {
            if let Some(f) = parse_sse_block(&mut self.buf) {
                return Ok(Some(f));
            }
            match tokio::time::timeout(idle, self.stream.next()).await {
                Err(_) => return Err("the event stream went quiet".into()),
                Ok(None) => return Ok(None),
                Ok(Some(Err(e))) => return Err(e),
                Ok(Some(Ok(chunk))) => self.buf.extend_from_slice(&chunk),
            }
        }
    }
}

// ───────────────────────────── session ─────────────────────────────

#[derive(Default)]
struct Turn {
    active: bool,
    generation: u64,
    since_ms: i64,
    fail_reason: Option<String>,
    fail_at: Option<Instant>,
    interrupt_at: Option<Instant>,
}

struct Inner {
    api: Api,
    opts: OpenCodeOptions,
    session_id: String,
    pid: u32,
    pgid: i32,
    key_file: PathBuf,
    pid_file: PathBuf,
    log_file: PathBuf,
    secrets: Vec<String>,
    turn: Mutex<Turn>,
    /// Permission request id → session id (replies address the session that asked).
    perm_sessions: Mutex<HashMap<String, String>>,
    /// Form (question) id → session id.
    form_sessions: Mutex<HashMap<String, String>>,
    /// Asked and not yet answered (permission request ids and form ids).
    pending: Mutex<HashSet<String>>,
    stdin: tokio::sync::Mutex<Option<tokio::process::ChildStdin>>,
    shutdown_tx: watch::Sender<bool>,
    shut: AtomicBool,
    tx: Mutex<Option<mpsc::Sender<EngineEvent>>>,
}

impl Inner {
    fn redact(&self, s: &str) -> String {
        let mut out = s.to_string();
        for secret in &self.secrets {
            if secret.len() >= 6 {
                out = out.replace(secret.as_str(), "[redacted]");
            }
        }
        out
    }

    fn log(&self, line: &str) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(&self.log_file) {
            let _ = writeln!(f, "[adapter {}] {}", now_ms(), self.redact(line));
        }
    }

    /// Synchronous, best-effort: used from `Drop`.
    fn kill_now(&self) {
        self.shut.store(true, Ordering::SeqCst);
        let _ = self.shutdown_tx.send(true);
        killpg(self.pgid, SIGKILL);
        let _ = std::fs::remove_file(&self.key_file);
        let _ = std::fs::remove_file(&self.pid_file);
    }
}

/// A running OpenCode server with one session. Dropping it kills the process group.
pub struct OpenCodeSession {
    inner: Arc<Inner>,
    events: Option<mpsc::Receiver<EngineEvent>>,
}

impl OpenCodeSession {
    /// Process id of the `opencode serve` child (also its process group id).
    pub fn pid(&self) -> u32 {
        self.inner.pid
    }
    pub fn process_group(&self) -> i32 {
        self.inner.pgid
    }
    /// The file holding the task token while the run is alive.
    pub fn credentials_file(&self) -> &Path {
        &self.inner.key_file
    }
    pub fn log_file(&self) -> &Path {
        &self.inner.log_file
    }
    pub fn base_url(&self) -> &str {
        &self.inner.api.base
    }
}

impl Drop for OpenCodeSession {
    fn drop(&mut self) {
        self.inner.kill_now();
    }
}

impl EngineSession for OpenCodeSession {
    fn take_events(&mut self) -> Option<mpsc::Receiver<EngineEvent>> {
        self.events.take()
    }

    fn reply_permission(&self, id: &str, allow: bool, message: Option<&str>) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let id = id.to_string();
        let message = message.map(str::to_string);
        Box::pin(async move {
            let session = inner.perm_sessions.lock().unwrap().get(&id).cloned().unwrap_or_else(|| inner.session_id.clone());
            let mut body = json!({ "decision": if allow { "once" } else { "reject" } });
            if let Some(m) = message.filter(|m| !m.trim().is_empty()) {
                body["message"] = Value::String(m);
            }
            let path = format!("/api/session/{session}/permission/{id}/reply");
            match inner.api.post(&path, body).await {
                Ok(_) => {
                    inner.pending.lock().unwrap().remove(&id);
                    if !allow {
                        // OpenCode rejects every other pending request of the session as well.
                        inner.pending.lock().unwrap().clear();
                    }
                    Ok(())
                }
                Err(ApiError::Status(404, _)) => {
                    inner.pending.lock().unwrap().remove(&id);
                    Err(EngineError("that permission request is no longer pending".into()))
                }
                Err(e) => Err(EngineError(format!("could not answer the engine's permission request: {}", e.text()))),
            }
        })
    }

    fn reply_question(&self, id: &str, answer: Option<Value>) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let id = id.to_string();
        Box::pin(async move {
            let session = inner.form_sessions.lock().unwrap().get(&id).cloned().unwrap_or_else(|| inner.session_id.clone());
            let path = format!("/api/session/{session}/form/{id}");
            let result = match answer {
                Some(answer) => inner.api.post(&format!("{path}/reply"), json!({ "answer": answer })).await,
                None => inner.api.delete(&path).await,
            };
            inner.pending.lock().unwrap().remove(&id);
            match result {
                Ok(_) => Ok(()),
                Err(ApiError::Status(404, _)) => Err(EngineError("that question is no longer pending".into())),
                Err(e) => Err(EngineError(format!("could not send the answer to the coding engine: {}", e.text()))),
            }
        })
    }

    fn send_message(&self, text: &str) -> BoxFuture<'_, Result<(), EngineError>> {
        let inner = self.inner.clone();
        let text = text.to_string();
        Box::pin(async move { send_prompt(&inner, &text).await })
    }

    fn interrupt(&self) -> BoxFuture<'_, ()> {
        let inner = self.inner.clone();
        Box::pin(async move { interrupt_session(&inner).await })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        let inner = self.inner.clone();
        Box::pin(async move { shutdown_inner(&inner).await })
    }

    fn stop_background(&self) -> BoxFuture<'_, usize> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let n = stop_shells(inner.pid, inner.pgid, true, Duration::from_secs(3)).await;
            if n > 0 {
                inner.log(&format!("stopped {n} leftover shell process(es) before the checks"));
            }
            n
        })
    }

    fn session_id(&self) -> Option<String> {
        Some(self.inner.session_id.clone())
    }
}

async fn interrupt_session(inner: &Inner) {
    {
        let mut t = inner.turn.lock().unwrap();
        if !t.active {
            return;
        }
        t.interrupt_at = Some(Instant::now());
    }
    let path = format!("/api/session/{}/interrupt", inner.session_id);
    if let Err(e) = inner.api.post(&path, json!({})).await {
        inner.log(&format!("interrupt failed: {}", e.text()));
    }
}

async fn send_prompt(inner: &Inner, text: &str) -> Result<(), EngineError> {
    let started_turn = {
        let mut t = inner.turn.lock().unwrap();
        if t.active {
            false
        } else {
            t.active = true;
            t.generation += 1;
            // Provisional anchor; refined below with the prompt message's own creation time.
            t.since_ms = now_ms();
            t.fail_reason = None;
            t.fail_at = None;
            t.interrupt_at = None;
            true
        }
    };
    let path = format!("/api/session/{}/prompt", inner.session_id);
    match inner.api.post(&path, json!({ "text": text })).await {
        Ok(v) => {
            // Everything this turn does is created at or after its prompt message; messages of earlier
            // turns (a resumed session) are older and must never be replayed as new events.
            if started_turn && let Some(created) = v.pointer("/data/time/created").and_then(Value::as_i64) {
                let mut t = inner.turn.lock().unwrap();
                if t.active {
                    t.since_ms = created;
                }
            }
            Ok(())
        }
        Err(e) => {
            if started_turn {
                inner.turn.lock().unwrap().active = false;
            }
            Err(EngineError(format!("could not send the message to the coding engine: {}", e.text())))
        }
    }
}

async fn shutdown_inner(inner: &Inner) {
    // A turn still running ends as interrupted, so the event contract holds.
    let tx = inner.tx.lock().unwrap().take();
    let was_active = std::mem::replace(&mut inner.turn.lock().unwrap().active, false);
    if was_active && let Some(tx) = &tx {
        let _ = tx.try_send(EngineEvent::Interrupted);
    }
    let first = !inner.shut.swap(true, Ordering::SeqCst);
    let _ = inner.shutdown_tx.send(true);
    if first {
        // The shells run in groups of their own: stop them (and the PTY host) first, while the
        // server is still there to find them by.
        stop_shells(inner.pid, inner.pgid, false, inner.opts.shutdown_grace).await;
        // Closing stdin makes the server exit by itself; the signals handle everything it started.
        drop(inner.stdin.lock().await.take());
        terminate_group(inner.pgid, inner.opts.shutdown_grace).await;
    } else {
        killpg(inner.pgid, SIGKILL);
    }
    let _ = std::fs::remove_file(&inner.key_file);
    let _ = std::fs::remove_file(&inner.pid_file);
}

// ───────────────────────────── start ─────────────────────────────

async fn start_session(opts: OpenCodeOptions, spec: EngineRunSpec) -> Result<OpenCodeSession, EngineError> {
    let err = |m: String| EngineError(m);
    let bin = resolve_binary(&opts).map_err(err)?;
    if !spec.project_root.is_dir() {
        return Err(err(format!("The project folder {} does not exist.", spec.project_root.display())));
    }
    let base = spec.llm.base_url.trim_end_matches('/').to_string();
    if !(base.starts_with("https://") || base.starts_with("http://")) || !base.ends_with("/v1") {
        return Err(err("The model endpoint must be an http(s) URL ending in /v1.".into()));
    }
    if spec.llm.api_key.trim().is_empty() || spec.llm.model.trim().is_empty() {
        return Err(err("The model endpoint is missing its token or model alias.".into()));
    }

    let home = spec.engine_home.clone();
    for sub in ["", "home", "config", "config/opencode", "data", "state", "cache", "run", "logs", "tmp"] {
        private_dir(&home.join(sub)).map_err(|e| err(format!("Cannot prepare the engine directory {}: {e}", home.join(sub).display())))?;
    }
    let run_dir = home.join("run");
    reap_orphans(&run_dir).await;
    prune_logs(&home.join("logs"));

    let nonce = crate::util::random_hex(6);
    let password = crate::util::random_hex(24);
    let key_file = run_dir.join(format!("llm-{nonce}.key"));
    let pid_file = pid_record_path(&run_dir, &nonce);
    let log_file = home.join("logs").join(format!("opencode-{nonce}.log"));
    if key_file.to_string_lossy().contains(['{', '}']) {
        return Err(err("The engine directory path must not contain braces.".into()));
    }
    write_private_file(&key_file, spec.llm.api_key.trim().as_bytes())
        .map_err(|e| err(format!("Cannot store the task credentials: {e}")))?;

    let cleanup_files = |key: &Path, pidf: &Path| {
        let _ = std::fs::remove_file(key);
        let _ = std::fs::remove_file(pidf);
    };

    let rules = permission_rules(&spec);
    let config = build_config(&spec, &key_file, &rules);
    let env = engine_env(&spec, &opts, &password, &config);

    let log_for_stderr = std::fs::OpenOptions::new().create(true).append(true).open(&log_file);
    let log_for_stderr = match log_for_stderr {
        Ok(f) => f,
        Err(e) => {
            cleanup_files(&key_file, &pid_file);
            return Err(err(format!("Cannot open the engine log: {e}")));
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&log_file, std::fs::Permissions::from_mode(0o600));
    }

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
        .current_dir(&spec.project_root)
        .env_clear()
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_for_stderr))
        .kill_on_drop(false);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            cleanup_files(&key_file, &pid_file);
            return Err(err(format!("OpenCode could not be started: {e}.")));
        }
    };
    let pid = child.id().unwrap_or(0);
    let pgid = pid as i32;
    let record = json!({
        "pid": pid, "pgid": pgid, "parentPid": std::process::id(),
        "startedAt": crate::util::now_unix(), "keyFile": key_file,
    });
    let _ = write_private_file(&pid_file, record.to_string().as_bytes());

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let (exited_tx, exited_rx) = watch::channel(false);
    {
        let exited_tx = exited_tx.clone();
        tokio::spawn(async move {
            let _ = child.wait().await;
            let _ = exited_tx.send(true);
        });
    }

    let fail_start = |msg: String, key: PathBuf, pidf: PathBuf| async move {
        terminate_group(pgid, Duration::from_millis(500)).await;
        let _ = std::fs::remove_file(&key);
        let _ = std::fs::remove_file(&pidf);
        Err::<OpenCodeSession, EngineError>(EngineError(msg))
    };

    // The server prints one JSON line with its URL when it is listening.
    let Some(stdout) = stdout else {
        return fail_start("OpenCode started without an output channel.".into(), key_file, pid_file).await;
    };
    let mut lines = BufReader::new(stdout).lines();
    let mut exited_wait = exited_rx.clone();
    let url = tokio::time::timeout(opts.startup_timeout, async {
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        if let Ok(v) = serde_json::from_str::<Value>(l.trim())
                            && let Some(u) = v.get("url").and_then(Value::as_str) {
                            return Ok(u.to_string());
                        }
                    }
                    Ok(None) | Err(_) => return Err("OpenCode exited before it was ready".to_string()),
                },
                _ = exited_wait.changed() => return Err("OpenCode exited before it was ready".to_string()),
            }
        }
    })
    .await;
    let url = match url {
        Ok(Ok(u)) => u,
        Ok(Err(m)) => {
            return fail_start(format!("{m} (see {}).", log_file.display()), key_file, pid_file).await;
        }
        Err(_) => {
            return fail_start(format!("OpenCode did not become ready in time (see {}).", log_file.display()), key_file, pid_file).await;
        }
    };
    // Keep draining the child's stdout into the log; it is never forwarded anywhere.
    {
        let log_file = log_file.clone();
        tokio::spawn(async move {
            let Ok(mut f) = tokio::fs::OpenOptions::new().append(true).create(true).open(&log_file).await else { return };
            while let Ok(Some(l)) = lines.next_line().await {
                let _ = f.write_all(format!("{l}\n").as_bytes()).await;
            }
        });
    }
    let loopback = url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") || url.starts_with("http://[::1]:");
    if !loopback {
        return fail_start("OpenCode did not bind to the loopback address; refusing to use it.".into(), key_file, pid_file).await;
    }
    let api = match Api::new(url.trim_end_matches('/').to_string(), password.clone()) {
        Ok(a) => a,
        Err(m) => return fail_start(m, key_file, pid_file).await,
    };

    // Ready = answers /api/info and exposes exactly Chalk's model.
    let model_ready = async {
        let deadline = Instant::now() + opts.startup_timeout;
        let mut last = String::from("no answer yet");
        while Instant::now() < deadline {
            if *exited_rx.borrow() {
                return Err("OpenCode exited while loading its configuration".to_string());
            }
            match api.get("/api/model").await {
                Ok(v) => {
                    let models: Vec<&Value> = v.get("data").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
                    if let Some(other) = models.iter().find(|m| m.get("providerID").and_then(Value::as_str) != Some(PROVIDER_ID)) {
                        let who = other.get("providerID").and_then(Value::as_str).unwrap_or("unknown");
                        return Err(format!("OpenCode offers a model provider other than Chalk's ({who}); refusing to run"));
                    }
                    if models.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(spec.llm.model.as_str())) {
                        return Ok(());
                    }
                    last = "Chalk's model is not loaded yet".into();
                }
                Err(e) => last = e.text(),
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Err(format!("OpenCode did not accept Chalk's configuration ({last})"))
    };
    if let Err(m) = model_ready.await {
        return fail_start(format!("{m} (see {}).", log_file.display()), key_file, pid_file).await;
    }

    // The session: new, or the earlier one with the current rules and model.
    let model_ref = json!({ "providerID": PROVIDER_ID, "id": spec.llm.model });
    let mut session_id: Option<String> = None;
    if let Some(prev) = spec.resume_session.as_deref().filter(|s| !s.is_empty()) {
        let exists = api.get(&format!("/api/session/{prev}")).await.is_ok();
        if exists {
            let patched = api.patch(&format!("/api/session/{prev}"), json!({ "permissions": rules })).await;
            let modeled = api.post(&format!("/api/session/{prev}/model"), json!({ "model": model_ref })).await;
            if patched.is_ok() && modeled.is_ok() {
                session_id = Some(prev.to_string());
            }
        }
    }
    let session_id = match session_id {
        Some(s) => s,
        None => {
            let body = json!({
                "model": model_ref,
                "title": format!("Chalk task {}", spec.task_id),
                "permissions": rules,
                "location": { "directory": spec.project_root },
                "metadata": { "chalkTaskId": spec.task_id },
            });
            match api.post("/api/session", body).await {
                Ok(v) => match v.pointer("/data/id").and_then(Value::as_str) {
                    Some(id) => id.to_string(),
                    None => return fail_start("OpenCode created a session without an id.".into(), key_file, pid_file).await,
                },
                Err(e) => return fail_start(format!("OpenCode would not create a session: {}", e.text()), key_file, pid_file).await,
            }
        }
    };

    // Subscribe before the first prompt so no early event is missed.
    let mut sse = match api.sse().await {
        Ok(s) => s,
        Err(e) => return fail_start(format!("Could not listen to OpenCode's events: {}", e.text()), key_file, pid_file).await,
    };
    let connected = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match sse.next(Duration::from_secs(10)).await {
                Ok(Some(Frame::Event(v))) if v.get("type").and_then(Value::as_str) == Some("server.connected") => return true,
                Ok(Some(_)) => continue,
                _ => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    if !connected {
        return fail_start("OpenCode's event stream did not open.".into(), key_file, pid_file).await;
    }

    let (tx, rx) = mpsc::channel::<EngineEvent>(EVENT_BUFFER);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let inner = Arc::new(Inner {
        api,
        opts: opts.clone(),
        session_id: session_id.clone(),
        pid,
        pgid,
        key_file: key_file.clone(),
        pid_file: pid_file.clone(),
        log_file,
        secrets: vec![spec.llm.api_key.trim().to_string(), password],
        turn: Mutex::new(Turn::default()),
        perm_sessions: Mutex::new(HashMap::new()),
        form_sessions: Mutex::new(HashMap::new()),
        pending: Mutex::new(HashSet::new()),
        stdin: tokio::sync::Mutex::new(stdin),
        shutdown_tx,
        shut: AtomicBool::new(false),
        tx: Mutex::new(Some(tx.clone())),
    });
    let session = OpenCodeSession { inner: inner.clone(), events: Some(rx) };

    let _ = tx.send(EngineEvent::Started { session_id: Some(session_id) }).await;
    // On failure `session` is dropped here and kills the process.
    send_prompt(&inner, &build_prompt(&spec)).await?;

    let pump = Pump {
        inner: inner.clone(),
        tx,
        st: PumpState::default(),
        shutdown_rx,
        exited_rx,
        blackout: opts.sse_blackout_after.clone(),
    };
    tokio::spawn(pump.run(sse));
    Ok(session)
}

/// Keep the newest few engine logs so they do not pile up.
fn prune_logs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.into_iter().skip(20) {
        let _ = std::fs::remove_file(p);
    }
}

// ───────────────────────────── event translation ─────────────────────────────

#[derive(Default)]
struct ToolRec {
    name: String,
    input: Option<Value>,
    started: bool,
    finished: bool,
    files: Vec<String>,
}

#[derive(Default)]
struct PumpState {
    generation: u64,
    tools: HashMap<String, ToolRec>,
    perm_seen: HashSet<String>,
    forms_seen: HashSet<String>,
    /// Child (subagent) session id → its parent session id.
    children: HashMap<String, String>,
    /// Sessions currently executing, including child sessions.
    running: HashSet<String>,
    /// The parent execution ended while a background subagent was still running.
    parent_finished: Option<(Outcome, Instant)>,
    text_emitted: HashMap<String, usize>,
    last_text: String,
    usage: (u64, u64),
    last_activity: Option<Instant>,
    /// The last moment the engine was seen waiting for an answer from Chalk (or the person). The
    /// wait is not the engine stalling, so the stall clock starts again when the answer arrives.
    last_waiting: Option<Instant>,
    sse_ok: bool,
}

struct Pump {
    inner: Arc<Inner>,
    tx: mpsc::Sender<EngineEvent>,
    st: PumpState,
    shutdown_rx: watch::Receiver<bool>,
    exited_rx: watch::Receiver<bool>,
    blackout: Option<(String, Duration)>,
}

/// How a turn ended, as far as the engine said.
enum Outcome {
    Succeeded,
    Failed(String),
    Interrupted,
}

fn jstr<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn first_line(s: &str) -> &str {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}

/// The input field that names the file a tool touches.
fn tool_path(input: &Value) -> Option<String> {
    for key in ["path", "filePath", "file", "directory"] {
        if let Some(s) = input.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    None
}

fn is_edit_tool(name: &str) -> bool {
    matches!(name, "edit" | "write" | "patch" | "apply_patch" | "multiedit")
}

/// Files named in a patch body (`*** Add File: x`, `*** Update File: x`, `*** Delete File: x`).
fn patch_files(input: &Value) -> Vec<String> {
    let text = ["patchText", "patch", "input"].iter().find_map(|k| input.get(*k).and_then(Value::as_str)).unwrap_or("");
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            ["*** Add File:", "*** Update File:", "*** Delete File:", "*** Move to:"]
                .iter()
                .find_map(|p| l.strip_prefix(p))
                .map(|r| r.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn tool_title(name: &str, input: &Value) -> String {
    let path = tool_path(input);
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    match name {
        "write" => format!("Write {}", path.unwrap_or_default()),
        "edit" => format!("Edit {}", path.unwrap_or_default()),
        "read" => format!("Read {}", path.unwrap_or_default()),
        "glob" => format!("Find files {}", s("pattern")),
        "grep" => format!("Search for {}", s("pattern")),
        "shell" => format!("Run {}", truncate(first_line(s("command")), 120)),
        "webfetch" => format!("Fetch {}", s("url")),
        "websearch" => format!("Search the web for {}", truncate(s("query"), 120)),
        "question" => "Ask you a question".to_string(),
        "subagent" => {
            let agent = if s("agent").is_empty() { s("subagent_type") } else { s("agent") };
            let desc = s("description");
            if !desc.is_empty() { format!("Start a helper: {}", truncate(desc, 80)) } else if !agent.is_empty() { format!("Start the {agent} helper") } else { "Start a helper agent".to_string() }
        }
        "execute" => "Use Code Mode".to_string(),
        "skill" => format!("Load the skill {}", s("id")),
        "generate_image" => "Generate an image".to_string(),
        "todowrite" | "todoread" | "todo" | "plan" => "Update the checklist".to_string(),
        _ => name.to_string(),
    }
    .trim()
    .to_string()
}

/// Convert an OpenCode session form into the question fields the runner shows the person.
pub fn form_fields(form: &Value) -> Vec<ApprovalField> {
    let Some(fields) = form.get("fields").and_then(Value::as_array) else { return Vec::new() };
    let mut out = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        if f.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let key = jstr(f, "key").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("q{i}"));
        let label = jstr(f, "title").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| key.clone());
        let description = jstr(f, "description")
            .filter(|s| !s.is_empty() && *s != label)
            .map(str::to_string);
        let kind = match jstr(f, "type").unwrap_or("string") {
            "number" => "number",
            "integer" => "integer",
            "boolean" => "boolean",
            "multiselect" => "multiselect",
            _ => "string",
        }
        .to_string();
        let options: Vec<ApprovalOption> = f
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        let label = jstr(o, "label").filter(|s| !s.is_empty()).map(str::to_string);
                        let value = jstr(o, "value").filter(|s| !s.is_empty()).map(str::to_string).or_else(|| label.clone())?;
                        let label = label.unwrap_or_else(|| value.clone());
                        let description = jstr(o, "description").filter(|s| !s.is_empty()).map(str::to_string);
                        Some(ApprovalOption { value, label, description })
                    })
                    .take(50)
                    .collect()
            })
            .unwrap_or_default();
        let multiple = kind == "multiselect";
        let custom = f.get("custom").and_then(Value::as_bool).unwrap_or(false);
        let required = f.get("required").and_then(Value::as_bool).unwrap_or(false);
        let default = f.get("default").cloned().filter(|v| !v.is_null());
        out.push(ApprovalField { key, label, description, kind, options, multiple, custom, required, default });
        if out.len() >= 20 {
            break;
        }
    }
    out
}

/// Read the coding agent's todo list out of its checklist tool. The tool's schema differs a little
/// between engines, so the list and each entry are looked up under the usual names.
pub fn plan_from_tool(name: &str, input: &Value) -> Option<Vec<PlanStep>> {
    if !matches!(name, "todowrite" | "todoread" | "todo" | "plan" | "update_plan") {
        return None;
    }
    let list = ["todos", "items", "steps", "plan"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_array))?;
    let mut steps = Vec::new();
    for item in list.iter().take(30) {
        let title = if let Some(s) = item.as_str() {
            s
        } else {
            ["content", "title", "text", "step", "description"]
                .iter()
                .find_map(|k| item.get(*k).and_then(Value::as_str))
                .unwrap_or("")
        };
        let title = title.trim();
        if title.is_empty() {
            continue;
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .map(|s| match s.to_ascii_lowercase().as_str() {
                "done" | "completed" | "complete" | "success" | "succeeded" => PlanStatus::Done,
                "in_progress" | "in-progress" | "active" | "running" | "doing" => PlanStatus::InProgress,
                "cancelled" | "canceled" | "skipped" | "abandoned" => PlanStatus::Skipped,
                _ => PlanStatus::Pending,
            })
            .unwrap_or(PlanStatus::Pending);
        steps.push(PlanStep { title: title.chars().take(160).collect(), status });
    }
    (!steps.is_empty()).then_some(steps)
}

/// Turn OpenCode's permission request into the runner's view of it.
pub fn map_permission(data: &Value, tool_input: Option<&Value>) -> PermissionRequest {
    let id = jstr(data, "id").unwrap_or_default().to_string();
    let action = jstr(data, "action").unwrap_or("unknown");
    let resources: Vec<String> = data
        .get("resources")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let meta_files: Vec<(String, String)> = data
        .pointer("/metadata/files")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|f| Some((jstr(f, "file")?.to_string(), jstr(f, "status").unwrap_or("").to_string())))
                .collect()
        })
        .unwrap_or_default();
    let list = |v: &[String]| v.join(", ");
    match action {
        "read" | "glob" => PermissionRequest {
            id,
            kind: PermissionKind::Read,
            title: format!("Read {}", list(&resources)),
            command: None,
            paths: if action == "read" { resources } else { Vec::new() },
        },
        "grep" => {
            // OpenCode's grep permission only names the pattern, not the files it will search. The
            // runner checks the search folder itself for sensitive files instead of asking every time.
            let paths = tool_input.and_then(|i| i.get("path").and_then(Value::as_str)).filter(|s| !s.is_empty()).map(|s| vec![s.to_string()]).unwrap_or_default();
            PermissionRequest {
                id,
                kind: PermissionKind::Search,
                title: format!("Search the project for {}", list(&resources)),
                command: None,
                paths,
            }
        }
        "edit" => {
            let paths: Vec<String> = if meta_files.is_empty() { resources.clone() } else { meta_files.iter().map(|(f, _)| f.clone()).collect() };
            let verb = match meta_files.first().map(|(_, s)| s.as_str()) {
                Some("added") => "Create",
                Some("deleted") => "Delete",
                _ => "Edit",
            };
            PermissionRequest { id, kind: PermissionKind::Edit, title: format!("{verb} {}", list(&paths)), command: None, paths }
        }
        "shell" => {
            let command = tool_input
                .and_then(|i| i.get("command").and_then(Value::as_str))
                .map(str::to_string)
                .unwrap_or_else(|| resources.join(" && "));
            PermissionRequest {
                id,
                kind: PermissionKind::Shell,
                title: format!("Run {}", truncate(first_line(&command), 120)),
                command: Some(command),
                paths: Vec::new(),
            }
        }
        "external_directory" => PermissionRequest {
            id,
            kind: PermissionKind::External,
            title: format!("Access outside the project: {}", list(&resources)),
            command: None,
            paths: resources,
        },
        "webfetch" | "websearch" => PermissionRequest {
            id,
            kind: PermissionKind::Network,
            title: format!("{} {}", if action == "webfetch" { "Fetch" } else { "Search the web for" }, list(&resources)),
            command: Some(resources.join(" ")),
            paths: Vec::new(),
        },
        "subagent" => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: format!("Start the {} helper agent", list(&resources)),
            command: None,
            paths: Vec::new(),
        },
        "execute" => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: "Use Code Mode to run a short script".to_string(),
            command: None,
            paths: Vec::new(),
        },
        "skill" => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: format!("Load the skill {}", list(&resources)),
            command: None,
            paths: Vec::new(),
        },
        "generate_image" => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: format!("Generate an image with {}", list(&resources)),
            command: None,
            paths: Vec::new(),
        },
        "question" => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: "Ask you a question".to_string(),
            command: None,
            paths: Vec::new(),
        },
        other => PermissionRequest {
            id,
            kind: PermissionKind::Other,
            title: format!("{other}: {}", list(&resources)),
            command: None,
            paths: Vec::new(),
        },
    }
}

/// A plain-language message for an error object from OpenCode.
pub fn friendly_error(err: &Value) -> String {
    let status = err.get("status").and_then(Value::as_u64);
    let ty = jstr(err, "type").unwrap_or("");
    let msg = jstr(err, "message").unwrap_or("").trim();
    let detail = if msg.is_empty() { String::new() } else { format!(" ({})", truncate(first_line(msg), 200)) };
    let base = if ty == "provider.auth" || matches!(status, Some(401) | Some(403)) {
        "The model service rejected this task's credentials. The task token may have expired or been revoked; start the task again."
            .to_string()
    } else if status == Some(402) {
        "The model service says this account has no allowance left for this task.".to_string()
    } else if ty == "provider.rate-limit" || status == Some(429) {
        "The model service is rate limiting this task or its usage allowance has run out. Try again later.".to_string()
    } else if matches!(status, Some(s) if s >= 500) || ty == "provider.internal" {
        "The model service is not responding properly. Try again in a few minutes.".to_string()
    } else if ty == "aborted" {
        "The coding engine's step was interrupted.".to_string()
    } else if {
        let m = msg.to_ascii_lowercase();
        ["econnrefused", "unable to connect", "connection refused", "fetch failed", "econnreset", "network error"]
            .iter()
            .any(|needle| m.contains(needle))
    } {
        "The model service could not be reached. Check the computer's connection and try again.".to_string()
    } else {
        "The coding engine stopped with an error.".to_string()
    };
    format!("{base}{detail}")
}

impl Pump {
    async fn emit(&self, ev: EngineEvent) -> bool {
        let ev = self.sanitize(ev);
        let mut sd = self.shutdown_rx.clone();
        tokio::select! {
            r = self.tx.send(ev) => r.is_ok(),
            _ = sd.changed() => false,
        }
    }

    fn sanitize(&self, ev: EngineEvent) -> EngineEvent {
        let r = |s: String| self.inner.redact(&s);
        match ev {
            EngineEvent::Text { text } => EngineEvent::Text { text: r(text) },
            EngineEvent::ToolStarted { id, tool, title, paths, command } => EngineEvent::ToolStarted {
                id,
                tool,
                title: r(title),
                paths,
                command: command.map(r),
            },
            EngineEvent::ToolFinished { id, ok, detail } => EngineEvent::ToolFinished { id, ok, detail: detail.map(r) },
            EngineEvent::Permission(mut p) => {
                p.title = r(p.title);
                p.command = p.command.map(r);
                EngineEvent::Permission(p)
            }
            EngineEvent::Finished { summary } => EngineEvent::Finished { summary: r(summary) },
            EngineEvent::Failed { error } => EngineEvent::Failed { error: r(error) },
            other => other,
        }
    }

    fn touch(&mut self) {
        self.st.last_activity = Some(Instant::now());
    }

    /// Reset per-turn memory when a new turn has started.
    fn sync_turn(&mut self) {
        let g = self.inner.turn.lock().unwrap().generation;
        if g != self.st.generation {
            self.st.generation = g;
            self.st.last_text.clear();
            self.st.last_activity = Some(Instant::now());
        }
    }

    fn turn_active(&self) -> bool {
        self.inner.turn.lock().unwrap().active
    }

    async fn run(mut self, first: SseReader) {
        let mut sse = Some(first);
        self.st.sse_ok = true;
        self.touch();
        let mut tick = tokio::time::interval(self.inner.opts.poll_interval.max(Duration::from_millis(20)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut backoff = Duration::from_millis(300);
        let mut shutdown_rx = self.shutdown_rx.clone();
        let mut exited_rx = self.exited_rx.clone();
        let idle = self.inner.opts.sse_idle_timeout;
        loop {
            if *shutdown_rx.borrow() {
                return;
            }
            self.sync_turn();
            if sse.is_none() {
                match self.inner.api.sse().await {
                    Ok(r) => {
                        self.inner.log("event stream reconnected");
                        sse = Some(r);
                        backoff = Duration::from_millis(300);
                        self.reconcile().await;
                        self.check_terminal().await;
                    }
                    Err(e) => {
                        self.inner.log(&format!("event stream unavailable: {}", e.text()));
                        tokio::select! {
                            _ = tokio::time::sleep(backoff) => {}
                            _ = shutdown_rx.changed() => return,
                            _ = exited_rx.changed() => {}
                        }
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                    }
                }
            }
            tokio::select! {
                frame = async { match sse.as_mut() { Some(s) => s.next(idle).await, None => std::future::pending().await } } => {
                    match frame {
                        Ok(Some(Frame::Event(v))) => {
                            self.touch();
                            self.handle_event(&v).await;
                            let hit = matches!(&self.blackout, Some((t, _)) if Some(t.as_str()) == jstr(&v, "type"));
                            if hit && let Some((_, wait)) = self.blackout.take() {
                                self.inner.log("test blackout: event stream dropped on purpose");
                                sse = None;
                                tokio::select! {
                                    _ = tokio::time::sleep(wait) => {}
                                    _ = shutdown_rx.changed() => return,
                                }
                            }
                        }
                        Ok(Some(Frame::Quiet)) => {}
                        Ok(None) | Err(_) => {
                            self.inner.log("event stream lost; reconnecting");
                            sse = None;
                        }
                    }
                }
                _ = tick.tick() => self.watchdog().await,
                _ = exited_rx.changed() => {
                    if *exited_rx.borrow() && !*shutdown_rx.borrow() {
                        self.on_process_exit().await;
                        return;
                    }
                }
                _ = shutdown_rx.changed() => return,
            }
        }
    }

    async fn on_process_exit(&mut self) {
        self.inner.log("engine process exited");
        if self.turn_active() {
            self.inner.turn.lock().unwrap().active = false;
            self.emit(EngineEvent::Failed {
                error: "The coding engine stopped unexpectedly. Start the task again; your files were left as they are.".into(),
            })
            .await;
        }
    }

    async fn watchdog(&mut self) {
        self.sync_turn();
        let (active, fail_reason, fail_at, interrupt_at) = {
            let t = self.inner.turn.lock().unwrap();
            (t.active, t.fail_reason.clone(), t.fail_at, t.interrupt_at)
        };
        if !active {
            return;
        }
        // We asked for a stop and the engine never said so.
        if let (Some(reason), Some(at)) = (&fail_reason, fail_at)
            && at.elapsed() > Duration::from_secs(4)
        {
            self.finish_turn(Outcome::Failed(reason.clone())).await;
            return;
        }
        if fail_reason.is_none()
            && let Some(at) = interrupt_at
            && at.elapsed() > Duration::from_secs(4)
        {
            self.finish_turn(Outcome::Interrupted).await;
            return;
        }
        // The parent ended while a background subagent was running, and no wake arrived after
        // the child finished: close the turn with the parent's last outcome.
        if let Some((_, at)) = &self.st.parent_finished
            && at.elapsed() > Duration::from_secs(3)
            && !self.any_child_running().await
            && let Some((outcome, _)) = self.st.parent_finished.take()
        {
            self.finish_turn(outcome).await;
            return;
        }
        let quiet = self.st.last_activity.map(|t| t.elapsed()).unwrap_or_default();
        if quiet >= self.inner.opts.poll_interval {
            self.check_terminal().await;
            if !self.turn_active() {
                return;
            }
        }
        let waiting_on_answer = !self.inner.pending.lock().unwrap().is_empty();
        if waiting_on_answer {
            self.st.last_waiting = Some(Instant::now());
        }
        // Quiet since the later of its last activity and the end of its last wait for an answer.
        let stalled = self.st.last_waiting.map_or(quiet, |w| quiet.min(w.elapsed()));
        if fail_reason.is_none() && !waiting_on_answer && stalled >= self.inner.opts.stall_timeout {
            let msg = format!(
                "The coding engine made no progress for {} minutes and was stopped.",
                (self.inner.opts.stall_timeout.as_secs() / 60).max(1)
            );
            self.fail_turn(msg).await;
        }
    }

    /// Ask the engine to stop and fail the turn with `reason` when it has.
    async fn fail_turn(&mut self, reason: String) {
        {
            let mut t = self.inner.turn.lock().unwrap();
            if t.fail_reason.is_some() {
                return;
            }
            t.fail_reason = Some(reason);
            t.fail_at = Some(Instant::now());
        }
        let path = format!("/api/session/{}/interrupt", self.inner.session_id);
        if let Err(e) = self.inner.api.post(&path, json!({})).await {
            self.inner.log(&format!("interrupt after failure: {}", e.text()));
        }
    }

    async fn handle_event(&mut self, v: &Value) {
        let Some(ty) = jstr(v, "type") else { return };
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let ours = jstr(&data, "sessionID").map(|s| s == self.inner.session_id).unwrap_or(false);
        match ty {
            "permission.asked" => self.on_permission_asked(&data).await,
            "permission.replied" => {
                if let Some(id) = jstr(&data, "requestID") {
                    self.inner.pending.lock().unwrap().remove(id);
                }
            }
            "form.created" => {
                if let Some(form) = data.get("form") {
                    self.on_form_created(form).await;
                }
            }
            "form.replied" | "form.cancelled" => {
                if let Some(id) = jstr(&data, "id") {
                    self.inner.pending.lock().unwrap().remove(id);
                }
            }
            "session.created" => {
                if let (Some(child), Some(parent)) = (jstr(&data, "sessionID"), jstr(&data, "parentID")) {
                    self.st.children.insert(child.to_string(), parent.to_string());
                }
            }
            "session.execution.started" => {
                if let Some(sid) = jstr(&data, "sessionID") {
                    self.st.running.insert(sid.to_string());
                    if sid == self.inner.session_id {
                        self.st.parent_finished = None;
                    }
                }
            }
            "session.execution.succeeded" => {
                if let Some(sid) = jstr(&data, "sessionID").map(str::to_string) {
                    self.st.running.remove(&sid);
                    if sid == self.inner.session_id {
                        self.finish_parent_execution(Outcome::Succeeded).await;
                    }
                }
            }
            "session.execution.failed" => {
                let msg = friendly_error(data.get("error").unwrap_or(&Value::Null));
                if let Some(sid) = jstr(&data, "sessionID").map(str::to_string) {
                    self.st.running.remove(&sid);
                    if sid == self.inner.session_id {
                        self.finish_parent_execution(Outcome::Failed(msg)).await;
                    }
                }
            }
            "session.execution.interrupted" => {
                if let Some(sid) = jstr(&data, "sessionID").map(str::to_string) {
                    self.st.running.remove(&sid);
                    if sid == self.inner.session_id {
                        self.finish_parent_execution(Outcome::Interrupted).await;
                    }
                }
            }
            _ if !ours => {}
            "session.text.delta" => {
                let msg = jstr(&data, "assistantMessageID").unwrap_or_default().to_string();
                if let Some(d) = jstr(&data, "delta").filter(|d| !d.is_empty()) {
                    *self.st.text_emitted.entry(msg).or_default() += d.len();
                    self.emit(EngineEvent::Text { text: d.to_string() }).await;
                }
            }
            "session.text.ended" => {
                let msg = jstr(&data, "assistantMessageID").unwrap_or_default().to_string();
                if let Some(full) = jstr(&data, "text") {
                    self.st.last_text = full.to_string();
                    let have = self.st.text_emitted.get(&msg).copied().unwrap_or(0);
                    if full.len() > have && full.is_char_boundary(have) {
                        let tail = full[have..].to_string();
                        self.st.text_emitted.insert(msg, full.len());
                        self.emit(EngineEvent::Text { text: tail }).await;
                    }
                }
            }
            "session.tool.input.started" => {
                if let (Some(id), Some(name)) = (jstr(&data, "id"), jstr(&data, "name")) {
                    self.st.tools.entry(id.to_string()).or_default().name = name.to_string();
                }
            }
            "session.tool.called" => {
                if let Some(id) = jstr(&data, "id") {
                    let input = data.get("input").cloned().unwrap_or(Value::Null);
                    self.tool_started(id, None, input).await;
                }
            }
            "session.tool.success" => {
                if let Some(id) = jstr(&data, "id") {
                    let detail = data
                        .pointer("/content/0/text")
                        .and_then(Value::as_str)
                        .map(|t| truncate(first_line(t), 300))
                        .filter(|t| !t.is_empty());
                    self.tool_finished(id, true, detail).await;
                }
            }
            "session.tool.failed" => {
                if let Some(id) = jstr(&data, "id") {
                    let detail = data.pointer("/error/message").and_then(Value::as_str).map(|t| truncate(first_line(t), 300));
                    self.tool_finished(id, false, detail).await;
                }
            }
            "session.usage.updated" => {
                let t = |p: &str| data.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                let input = t("/tokens/input") + t("/tokens/cache/read") + t("/tokens/cache/write");
                let output = t("/tokens/output") + t("/tokens/reasoning");
                if (input, output) != self.st.usage && (input, output) != (0, 0) {
                    self.st.usage = (input, output);
                    self.emit(EngineEvent::Usage { input_tokens: input, output_tokens: output }).await;
                }
            }
            "session.retry.scheduled" => {
                let attempt = data.get("attempt").and_then(Value::as_u64).unwrap_or(0);
                let err = data.get("error").cloned().unwrap_or(Value::Null);
                let status = err.get("status").and_then(Value::as_u64);
                let hard_client_error = matches!(status, Some(s) if (400..500).contains(&s) && s != 429 && s != 408);
                if hard_client_error || attempt > u64::from(self.inner.opts.max_model_retries) + 1 {
                    let msg = friendly_error(&err);
                    self.inner.log(&format!("giving up on the model after attempt {attempt}"));
                    self.fail_turn(msg).await;
                }
            }
            "server.connected" | "session.step.started" | "session.step.ended" | "session.step.first-token"
            | "session.step.streamed" | "session.text.started" | "session.reasoning.started" | "session.reasoning.delta"
            | "session.reasoning.ended" | "session.tool.input.ended" | "session.tool.input.delta" | "session.tool.progress"
            | "session.tool.durable" | "session.inbox.enqueued" | "session.inbox.delivered"
            | "session.instructions.updated" | "session.title.updated" | "session.renamed" | "session.permissions" => {}
            other => self.inner.log(&format!("ignored event type {other}")),
        }
    }

    async fn on_form_created(&mut self, form: &Value) {
        let Some(id) = jstr(form, "id").map(str::to_string) else { return };
        let session = jstr(form, "sessionID").unwrap_or(&self.inner.session_id).to_string();
        if !self.st.forms_seen.insert(id.clone()) {
            return;
        }
        self.inner.form_sessions.lock().unwrap().insert(id.clone(), session);
        self.inner.pending.lock().unwrap().insert(id.clone());
        let title = jstr(form, "title").filter(|s| !s.is_empty()).unwrap_or("The assistant has a question").to_string();
        let fields = form_fields(form);
        self.emit(EngineEvent::Question { id, title, fields }).await;
    }

    async fn on_permission_asked(&mut self, data: &Value) {
        let Some(id) = jstr(data, "id").map(str::to_string) else { return };
        if !self.st.perm_seen.insert(id.clone()) {
            return;
        }
        if let Some(sid) = jstr(data, "sessionID") {
            self.inner.perm_sessions.lock().unwrap().insert(id.clone(), sid.to_string());
        }
        self.inner.pending.lock().unwrap().insert(id.clone());
        let tool_input = data
            .pointer("/source/id")
            .and_then(Value::as_str)
            .and_then(|tid| self.st.tools.get(tid))
            .and_then(|t| t.input.clone());
        let req = map_permission(data, tool_input.as_ref());
        // Remember the files an edit permission names so the tool's success can report them.
        if req.kind == PermissionKind::Edit
            && let Some(tid) = data.pointer("/source/id").and_then(Value::as_str)
        {
            self.st.tools.entry(tid.to_string()).or_default().files = req.paths.clone();
        }
        self.emit(EngineEvent::Permission(req)).await;
    }

    async fn tool_started(&mut self, id: &str, name: Option<&str>, input: Value) {
        let rec = self.st.tools.entry(id.to_string()).or_default();
        if let Some(n) = name
            && rec.name.is_empty()
        {
            rec.name = n.to_string();
        }
        if rec.input.is_none() && !input.is_null() {
            rec.input = Some(input.clone());
        }
        if rec.started {
            return;
        }
        rec.started = true;
        let tool = if rec.name.is_empty() { "tool".to_string() } else { rec.name.clone() };
        let mut paths: Vec<String> = Vec::new();
        if is_edit_tool(&tool) {
            if let Some(p) = tool_path(&input) {
                paths.push(p);
            }
            paths.extend(patch_files(&input));
        } else if let Some(p) = tool_path(&input) {
            paths.push(p);
        }
        let command = if tool == "shell" { jstr(&input, "command").map(str::to_string) } else { None };
        let title = tool_title(&tool, &input);
        if let Some(steps) = plan_from_tool(&tool, &input) {
            self.emit(EngineEvent::Plan { steps }).await;
        }
        self.emit(EngineEvent::ToolStarted { id: id.to_string(), tool, title, paths, command }).await;
    }

    async fn tool_finished(&mut self, id: &str, ok: bool, detail: Option<String>) {
        // A tool can fail before it was ever reported as called (denied, invalid arguments).
        let known_started = self.st.tools.get(id).map(|t| t.started).unwrap_or(false);
        if !known_started {
            self.tool_started(id, None, Value::Null).await;
        }
        let Some(rec) = self.st.tools.get_mut(id) else { return };
        if rec.finished {
            return;
        }
        rec.finished = true;
        let name = rec.name.clone();
        let input = rec.input.clone().unwrap_or(Value::Null);
        let known_files = std::mem::take(&mut rec.files);
        self.emit(EngineEvent::ToolFinished { id: id.to_string(), ok, detail }).await;
        if ok && is_edit_tool(&name) {
            let mut files: Vec<String> = Vec::new();
            if let Some(p) = tool_path(&input) {
                files.push(p);
            }
            files.extend(patch_files(&input));
            for f in known_files {
                if !files.contains(&f) {
                    files.push(f);
                }
            }
            for f in files {
                self.emit(EngineEvent::FileEdited { path: f }).await;
            }
        }
    }

    fn is_descendant(&self, sid: &str) -> bool {
        let main = self.inner.session_id.as_str();
        let mut cur = sid;
        for _ in 0..8 {
            let Some(parent) = self.st.children.get(cur) else { return false };
            if parent == main {
                return true;
            }
            cur = parent;
        }
        false
    }

    async fn any_child_running(&self) -> bool {
        let main = self.inner.session_id.as_str();
        if self.st.running.iter().any(|s| s != main) {
            return true;
        }
        if self.st.children.is_empty() {
            return false;
        }
        let path = format!("/api/session?parentID={}&archived=false&limit=50", main);
        if let Ok(v) = self.inner.api.get(&path).await
            && let Some(list) = v.get("data").and_then(Value::as_array)
            && !list.is_empty()
        {
            for s in list {
                let busy = s.pointer("/time/busy").and_then(Value::as_f64);
                let idle = s.pointer("/time/idle").and_then(Value::as_f64);
                if let Some(b) = busy
                    && idle.map_or(true, |i| b > i)
                {
                    return true;
                }
            }
            return false;
        }
        self.st.running.iter().any(|s| self.is_descendant(s))
    }

    /// The parent session finished an execution. With background subagents still working, keep
    /// the turn open: OpenCode wakes the parent with their result, and the next execution finishes
    /// the turn. With no children running, emit the terminal event as usual.
    async fn finish_parent_execution(&mut self, outcome: Outcome) {
        if matches!(&outcome, Outcome::Succeeded) && self.any_child_running().await {
            self.inner.log("parent execution finished; waiting for background subagents");
            self.st.parent_finished = Some((outcome, Instant::now()));
            return;
        }
        self.finish_turn(outcome).await;
    }

    /// Emit the terminal event of the current turn, once, after a last reconcile.
    async fn finish_turn(&mut self, outcome: Outcome) {
        if !self.turn_active() {
            return;
        }
        self.st.parent_finished = None;
        self.reconcile().await;
        let fail_reason = {
            let mut t = self.inner.turn.lock().unwrap();
            if !t.active {
                return;
            }
            t.active = false;
            t.interrupt_at = None;
            t.fail_at = None;
            t.fail_reason.take()
        };
        self.inner.pending.lock().unwrap().clear();
        let ev = match (fail_reason, outcome) {
            (Some(reason), _) => EngineEvent::Failed { error: reason },
            (None, Outcome::Succeeded) => {
                let summary = truncate(self.st.last_text.trim(), SUMMARY_MAX_CHARS);
                EngineEvent::Finished {
                    summary: if summary.is_empty() { "The coding engine finished without a written summary.".into() } else { summary },
                }
            }
            (None, Outcome::Failed(error)) => EngineEvent::Failed { error },
            (None, Outcome::Interrupted) => EngineEvent::Interrupted,
        };
        self.emit(ev).await;
    }

    /// Fill gaps left by lost events from the engine's own record of the turn.
    async fn reconcile(&mut self) {
        let since = self.inner.turn.lock().unwrap().since_ms;
        let path = format!("/api/session/{}/message?order=desc&limit=100", self.inner.session_id);
        if let Ok(v) = self.inner.api.get(&path).await {
            let mut msgs: Vec<Value> = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            msgs.reverse();
            for m in msgs {
                let created = m.pointer("/time/created").and_then(Value::as_i64).unwrap_or(0);
                if created < since || jstr(&m, "type") != Some("assistant") {
                    continue;
                }
                let mid = jstr(&m, "id").unwrap_or_default().to_string();
                let Some(parts) = m.get("content").and_then(Value::as_array) else { continue };
                let mut text = String::new();
                for part in parts {
                    match jstr(part, "type") {
                        Some("text") => text.push_str(jstr(part, "text").unwrap_or("")),
                        Some("tool") => self.reconcile_tool(part).await,
                        _ => {}
                    }
                }
                if !text.is_empty() {
                    let have = self.st.text_emitted.get(&mid).copied().unwrap_or(0);
                    if text.len() > have && text.is_char_boundary(have) {
                        let tail = text[have..].to_string();
                        self.st.text_emitted.insert(mid, text.len());
                        self.emit(EngineEvent::Text { text: tail }).await;
                    }
                    self.st.last_text = text;
                }
            }
        }
        self.reconcile_permissions().await;
        self.reconcile_forms().await;
    }

    async fn reconcile_forms(&mut self) {
        let path = format!("/api/session/{}/form", self.inner.session_id);
        let Ok(v) = self.inner.api.get(&path).await else { return };
        let Some(list) = v.get("data").and_then(Value::as_array) else { return };
        for form in list {
            self.on_form_created(form).await;
        }
    }

    async fn reconcile_tool(&mut self, part: &Value) {
        let Some(id) = jstr(part, "id").map(str::to_string) else { return };
        let name = jstr(part, "name").unwrap_or("tool").to_string();
        let state = part.get("state").cloned().unwrap_or(Value::Null);
        let input = state.get("input").cloned().unwrap_or(Value::Null);
        self.st.tools.entry(id.clone()).or_default().name = name.clone();
        self.tool_started(&id, Some(&name), input).await;
        match jstr(&state, "status") {
            Some("completed") => {
                let detail = state
                    .pointer("/content/0/text")
                    .and_then(Value::as_str)
                    .map(|t| truncate(first_line(t), 300))
                    .filter(|t| !t.is_empty());
                self.tool_finished(&id, true, detail).await;
            }
            Some("error") => {
                let detail = state.pointer("/error/message").and_then(Value::as_str).map(|t| truncate(first_line(t), 300));
                self.tool_finished(&id, false, detail).await;
            }
            _ => {}
        }
    }

    async fn reconcile_permissions(&mut self) {
        let Ok(v) = self.inner.api.get("/api/permission/request").await else { return };
        let Some(list) = v.get("data").and_then(Value::as_array) else { return };
        for item in list {
            self.on_permission_asked(item).await;
        }
    }

    /// Cheap check for a turn whose terminal event never arrived.
    async fn check_terminal(&mut self) {
        if !self.turn_active() || self.st.parent_finished.is_some() {
            return;
        }
        self.reconcile_permissions().await;
        let since = self.inner.turn.lock().unwrap().since_ms;
        let path = format!("/api/session/{}/message?type=idle&order=desc&limit=1", self.inner.session_id);
        let Ok(v) = self.inner.api.get(&path).await else { return };
        let Some(idle) = v.get("data").and_then(Value::as_array).and_then(|a| a.first()) else { return };
        let created = idle.pointer("/time/created").and_then(Value::as_i64).unwrap_or(0);
        if created < since {
            return;
        }
        let outcome = match jstr(idle, "outcome") {
            Some("succeeded") => Outcome::Succeeded,
            Some("interrupted") => Outcome::Interrupted,
            _ => {
                let err = idle.get("error").cloned().unwrap_or(Value::Null);
                Outcome::Failed(friendly_error(&err))
            }
        };
        if matches!(outcome, Outcome::Succeeded) && self.any_child_running().await {
            self.st.parent_finished = Some((outcome, Instant::now()));
            return;
        }
        self.inner.log("terminal state found by polling");
        self.finish_turn(outcome).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chalk_protocol::LlmEndpoint;

    fn spec() -> EngineRunSpec {
        EngineRunSpec {
            task_id: "tsk_1".into(),
            project_root: PathBuf::from("/work/proj"),
            kind: TaskKind::Edit,
            instruction: "Fix the bug".into(),
            context: Some("Uses cargo".into()),
            llm: LlmEndpoint {
                base_url: "https://chalk.example/api/agent/llm/v1".into(),
                api_key: "tok_abcdef123456".into(),
                model: "chalk-build-pro".into(),
                context_window: Some(200_000),
                supports_images: false,
                expires_at: 0,
            },
            engine_home: PathBuf::from("/home/u/.chalk/engine"),
            resume_session: None,
            deny_paths: vec![".env".into(), "**/*.pem".into(), "secrets/".into()],
            allow_edit: true,
        }
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("opencode v2.4.6"), Some((2, 4, 6)));
        assert_eq!(parse_version("2.4.6\n"), Some((2, 4, 6)));
        assert_eq!(parse_version("1.14.2-beta.1"), Some((1, 14, 2)));
        assert_eq!(parse_version("hello"), None);
    }

    #[test]
    fn deny_patterns_cover_any_depth() {
        assert_eq!(deny_resources(".env"), vec!["*/.env".to_string(), ".env".to_string()]);
        assert_eq!(deny_resources("**/.env"), vec!["*/.env".to_string(), ".env".to_string()]);
        assert_eq!(deny_resources("*.pem"), vec!["*.pem".to_string()]);
        assert_eq!(deny_resources("secrets/"), vec!["secrets/*".to_string()]);
        assert_eq!(deny_resources("./config/*.json"), vec!["config/*.json".to_string()]);
        assert!(deny_resources("  ").is_empty());
    }

    #[test]
    fn rules_allow_ordinary_tools_and_route_only_risky_ones_through_the_runner() {
        let mut s = spec();
        let rules = permission_rules(&s);
        assert_eq!(rules[0], rule("*", "*", "allow"));
        for action in ["read", "edit", "shell", "webfetch", "websearch", "subagent", "execute", "generate_image", "grep", "opencode_*"] {
            assert!(!rules.iter().any(|r| r["action"] == action && r["effect"] == "deny"), "{action} must not be hard-denied: {rules:?}");
        }
        for action in ["shell", "webfetch", "websearch", "grep", "generate_image"] {
            assert!(rules.contains(&rule(action, "*", "ask")), "{action} should reach the runner: {rules:?}");
        }
        assert!(rules.contains(&rule("external_directory", "*", "ask")));
        assert!(rules.contains(&rule("edit", ".git/*", "ask")));
        assert!(rules.contains(&rule("edit", "/*", "ask")));
        assert!(rules.contains(&rule("read", "../*", "ask")));
        assert!(rules.contains(&rule("read", ".env", "ask")));
        assert!(rules.contains(&rule("edit", "*/.env", "ask")));
        assert!(rules.contains(&rule("read", "secrets/*", "ask")));
        assert!(rules.contains(&rule("external_directory", "/home/u/.chalk/engine/*", "ask")));
        assert!(rules.contains(&rule("read", "/home/u/.chalk/engine/data/opencode/shell/*", "allow")));
        assert!(!rules.contains(&rule("edit", "*", "deny")));
        assert!(!rules.contains(&rule("edit", "*", "ask")));
        s.allow_edit = false;
        assert!(permission_rules(&s).contains(&rule("edit", "*", "ask")));
        assert!(permission_rules(&s).contains(&rule("execute", "*", "ask")));
        s.allow_edit = true;
        s.kind = TaskKind::Inspect;
        assert!(permission_rules(&s).contains(&rule("edit", "*", "ask")));
        assert!(permission_rules(&s).contains(&rule("execute", "*", "ask")));
    }

    #[test]
    fn config_has_one_provider_and_no_secret() {
        let s = spec();
        let rules = permission_rules(&s);
        let cfg = build_config(&s, Path::new("/home/u/.chalk/engine/run/llm-x.key"), &rules);
        let text = cfg.to_string();
        assert!(!text.contains("tok_abcdef123456"));
        assert!(text.contains("{file:/home/u/.chalk/engine/run/llm-x.key}"));
        assert_eq!(cfg["providers"].as_object().unwrap().len(), 1);
        assert_eq!(cfg["providers"]["chalk"]["settings"]["baseURL"], "https://chalk.example/api/agent/llm/v1");
        assert_eq!(cfg["model"], "chalk/chalk-build-pro");
        assert_eq!(cfg["providers"]["chalk"]["models"]["chalk-build-pro"]["limit"]["context"], 200_000);
        assert_eq!(cfg["providers"]["chalk"]["models"]["chalk-build-pro"]["capabilities"]["input"], json!(["text"]));
    }

    #[test]
    fn prompt_labels_background_and_states_the_rules() {
        let mut s = spec();
        let p = build_prompt(&s);
        assert!(p.contains("full OpenCode toolset"));
        assert!(p.contains("ask the person for approval"));
        assert!(p.contains("wrap-up reminder"));
        assert!(p.contains("# Background from Chalk's memory"));
        assert!(p.contains("Uses cargo"));
        assert!(p.ends_with("Fix the bug\n"));
        assert!(!p.contains("read-only task"));
        s.kind = TaskKind::Inspect;
        assert!(build_prompt(&s).contains("read-only task"));
    }

    #[test]
    fn sse_blocks_parse_across_chunks() {
        let mut buf = b"data: {\"type\":\"a\"}\n\n: heartbeat\n\ndata: {\"ty".to_vec();
        assert_eq!(parse_sse_block(&mut buf), Some(Frame::Event(json!({"type":"a"}))));
        assert_eq!(parse_sse_block(&mut buf), Some(Frame::Quiet));
        assert_eq!(parse_sse_block(&mut buf), None);
        buf.extend_from_slice(b"pe\":\"b\"}\r\n\r\n");
        assert_eq!(parse_sse_block(&mut buf), Some(Frame::Event(json!({"type":"b"}))));
    }

    #[test]
    fn permission_requests_map_from_real_frames() {
        // Captured from OpenCode 2.4.6.
        let edit = json!({"id":"per_1","sessionID":"ses_1","action":"edit","resources":["hello.txt"],"save":["*"],
            "metadata":{"files":[{"file":"hello.txt","status":"added","additions":1,"deletions":0}]},
            "source":{"type":"tool","messageID":"msg_1","id":"call_1"}});
        let r = map_permission(&edit, None);
        assert_eq!(r.kind, PermissionKind::Edit);
        assert_eq!(r.paths, vec!["hello.txt".to_string()]);
        assert_eq!(r.title, "Create hello.txt");
        let shell = json!({"id":"per_2","sessionID":"ses_1","action":"shell","resources":["env","grep -i x","echo done"],
            "source":{"type":"tool","messageID":"msg_1","id":"call_2"}});
        let input = json!({"command": "env | grep -i x ; echo done"});
        let r = map_permission(&shell, Some(&input));
        assert_eq!(r.kind, PermissionKind::Shell);
        assert_eq!(r.command.as_deref(), Some("env | grep -i x ; echo done"));
        let r = map_permission(&shell, None);
        assert_eq!(r.command.as_deref(), Some("env && grep -i x && echo done"));
        let ext = json!({"id":"per_3","sessionID":"ses_1","action":"external_directory","resources":["/etc/*"]});
        assert_eq!(map_permission(&ext, None).kind, PermissionKind::External);
        let grep = json!({"id":"per_4","sessionID":"ses_1","action":"grep","resources":["TODO"]});
        let input = json!({"pattern": "TODO", "path": "src"});
        let r = map_permission(&grep, Some(&input));
        assert_eq!(r.kind, PermissionKind::Search);
        assert_eq!(r.paths, vec!["src".to_string()]);
    }

    #[test]
    fn model_errors_become_plain_messages() {
        let auth = json!({"type":"provider.auth","message":"expired token","status":401});
        let m = friendly_error(&auth);
        assert!(m.contains("credentials") && m.contains("expired token"));
        assert!(friendly_error(&json!({"type":"provider.rate-limit","status":429})).contains("rate limiting"));
        assert!(friendly_error(&json!({"type":"provider.internal","status":500,"message":"boom"})).contains("not responding"));
        let refused = friendly_error(&json!({"type":"unknown","message":"ECONNREFUSED: Unable to connect."}));
        assert!(refused.contains("could not be reached"), "{refused}");
        assert!(friendly_error(&Value::Null).contains("stopped with an error"));
    }

    #[test]
    fn question_forms_become_approval_fields() {
        let form = json!({
            "id": "frm_1", "sessionID": "ses_1", "title": "Questions",
            "fields": [
                {"key":"q0","title":"Which colour?","description":"Pick one.","type":"string",
                 "options":[{"value":"Blue","label":"Blue"},{"value":"Red","label":"Red"}],"custom":true},
                {"key":"q1","title":"Extras","type":"multiselect","options":[{"value":"A","label":"A"}],"custom":false},
                {"key":"q2","title":"Hidden","type":"string","hidden":true}
            ]
        });
        let fields = form_fields(&form);
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].key, "q0");
        assert_eq!(fields[0].label, "Which colour?");
        assert_eq!(fields[0].description.as_deref(), Some("Pick one."));
        assert_eq!(fields[0].kind, "string");
        assert!(fields[0].custom && !fields[0].multiple);
        assert_eq!(fields[0].options.len(), 2);
        assert_eq!(fields[1].kind, "multiselect");
        assert!(fields[1].multiple && !fields[1].custom);
    }

    #[test]
    fn patch_paths_are_found() {
        let input = json!({"patchText": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n*** Add File: b.txt\n*** End Patch"});
        assert_eq!(patch_files(&input), vec!["src/a.rs".to_string(), "b.txt".to_string()]);
    }

    #[test]
    fn the_todo_tool_becomes_a_plain_language_checklist() {
        let input = json!({"todos": [
            {"content": "Read the settings page", "status": "completed"},
            {"content": "Make the save button work", "status": "in_progress"},
            {"content": "Check it on a phone", "status": "pending"},
            {"content": "Remove an old idea", "status": "cancelled"}
        ]});
        let steps = plan_from_tool("todowrite", &input).expect("a plan");
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].title, "Read the settings page");
        assert_eq!(steps[0].status, PlanStatus::Done);
        assert_eq!(steps[1].status, PlanStatus::InProgress);
        assert_eq!(steps[2].status, PlanStatus::Pending);
        assert_eq!(steps[3].status, PlanStatus::Skipped);
        assert!(plan_from_tool("write", &input).is_none());
    }
}
