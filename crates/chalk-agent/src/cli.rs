//! The command line of the Chalk Desktop Agent. Arguments are parsed by hand (no clap): the
//! command set is small and the error messages are written for people, not for programmers.
//!
//! [`parse_args`] turns arguments into a [`Cmd`]; [`execute`] carries it out against a [`CliEnv`]
//! (the development directory, the configured engines, the environment) and writes to a writer, so
//! everything can be tested without a terminal. Nothing here ever prints a token.
//!
//! Commands that **widen** what the agent may do (`roots add`, `grants set`, `project add`,
//! `project move --force`) exist only here: they are the local, human side of the rule that Chalk
//! Cloud may only narrow permissions. They take the [`LocalAuthority`] token that proves it.

use crate::daemon::{self, DaemonConfig, DaemonError, DaemonExit};
use crate::devdir::{Credentials, DevDir, HOME_ENV};
use crate::engine::opencode::ENV_BIN as OPENCODE_ENV;
use crate::policy::{AuthorizedRoots, LocalAuthority};
use crate::registry::{ConnectOptions, DiscoveryLimits, RefreshOutcome, Registry};
use crate::runner::{EngineSet, REGISTRY_LOCK_WAIT, RegistryFileLock, unfinished_tasks};
use crate::transport::{ClientConfig, CloudClient, DEFAULT_SERVER, SERVER_ENV, TransportError, default_device_name};
use crate::util::{display_path, home_dir, now_unix};
use chalk_protocol::{AgentEvent, Capability, ClaimRequest, GrantMode, PROTOCOL_VERSION};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What `chalk-agent help` prints.
pub fn usage() -> String {
    format!(
        "chalk-agent {version}: the Chalk Desktop Agent

Lets Chalk work on code projects on this computer. The agent only ever connects out to Chalk;
it opens no port. Chalk can ask it to read, change and test the projects you connected, within
the permissions you set here.

USAGE
    chalk-agent <command> [options]

GETTING STARTED
    pair <code> [--server URL] [--name NAME]
                              Connect this computer to your Chalk account with the one-time code
                              shown in Chalk (valid for 10 minutes).
    roots add <folder>        Allow Chalk to look for projects inside <folder> (for example ~/dev).
    project add <folder>      Connect the project in <folder>.
    run [--server URL]        Run the agent in the foreground (stop it with Ctrl-C).
    install-service [--enable] [--print]
                              Set up the agent to start when you log in (macOS LaunchAgent, Linux
                              systemd user unit). Nothing is switched on unless you pass --enable.

LOOKING AROUND
    status [--server URL]     Is this computer paired? Is the agent running and connected?
                              Projects, folders, running tasks and coding engines.
    roots list                Folders Chalk may search for projects.
    project list              Connected projects.
    project discover [folder] Find projects inside the folders you allowed (or inside <folder>).
    grants show [project]     What the agent may do in each project.

CHANGING THINGS (these only ever happen here, on this computer)
    roots remove <folder>     Stop allowing project discovery in <folder>.
    project move <project> <folder> [--force]
                              Point a project at its new folder (it must be the same repository;
                              --force allows a different one).
    project remove <project>  Disconnect a project (its files are not touched).
    project refresh [project] Re-read a project (or all) from its repository.
    grants set <project> <capability> <allow|ask|deny>
                              Change a permission. Capabilities: {caps}.
    revoke                    Forget this computer's pairing (the agent must be stopped).
    uninstall-service         Remove the login service file.

OTHER
    help, --help, -h          This text.
    version, --version, -V    The version.

A <project> is its id (prj_...), its name, or its folder.

ENVIRONMENT
    {home_env}   The agent's own folder (default ~/.chalk/build-pro).
    {server_env}        The Chalk server (default {server}). --server wins over it.
",
        version = crate::VERSION,
        caps = Capability::ALL.iter().map(|c| c.id()).collect::<Vec<_>>().join(", "),
        home_env = HOME_ENV,
        server_env = SERVER_ENV,
        server = DEFAULT_SERVER,
    )
}

// ───────────────────────────── errors ─────────────────────────────

/// A failure, ready to show. `code` is the process exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub message: String,
    pub code: i32,
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

fn fail(message: impl Into<String>) -> CliError {
    CliError { message: message.into(), code: 1 }
}

fn usage_error(message: impl Into<String>) -> CliError {
    CliError { message: format!("{}\nTry `chalk-agent help`.", message.into()), code: 2 }
}

// ───────────────────────────── parsing ─────────────────────────────

/// A parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    Help,
    Version,
    Pair { code: String, server: Option<String>, name: Option<String> },
    Run { server: Option<String>, max_tasks: Option<u32>, quiet: bool },
    Status { server: Option<String> },
    Revoke,
    RootsAdd { path: String },
    RootsList,
    RootsRemove { path: String },
    ProjectAdd { path: String, allow_copy: bool },
    ProjectList,
    ProjectMove { project: String, path: String, force: bool },
    ProjectRemove { project: String },
    ProjectRefresh { project: Option<String> },
    ProjectDiscover { path: Option<String> },
    GrantsShow { project: Option<String> },
    GrantsSet { project: String, capability: String, mode: String },
    InstallService { enable: bool, print: bool },
    UninstallService,
}

struct Parsed {
    positional: Vec<String>,
    values: Vec<(String, String)>,
    flags: Vec<String>,
}

impl Parsed {
    fn value(&self, name: &str) -> Option<String> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
}

/// Split `args` into positionals, `--name value` options and `--switch` flags. Anything else that
/// starts with `-` is an error.
fn split(command: &str, args: &[String], value_opts: &[&str], switches: &[&str]) -> Result<Parsed, CliError> {
    let mut out = Parsed { positional: Vec::new(), values: Vec::new(), flags: Vec::new() };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            out.positional.extend(args[i + 1..].iter().cloned());
            break;
        }
        if let Some(rest) = a.strip_prefix("--") {
            let (name, inline) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            if value_opts.contains(&name) {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        args.get(i).cloned().ok_or_else(|| usage_error(format!("`--{name}` needs a value (for `{command}`).")))?
                    }
                };
                out.values.push((name.to_string(), value));
            } else if switches.contains(&name) {
                if inline.is_some() {
                    return Err(usage_error(format!("`--{name}` does not take a value.")));
                }
                out.flags.push(name.to_string());
            } else {
                return Err(usage_error(format!("`{command}` does not know the option `--{name}`.")));
            }
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(usage_error(format!("`{command}` does not know the option `{a}`.")));
        } else {
            out.positional.push(a.clone());
        }
        i += 1;
    }
    Ok(out)
}

fn exactly(command: &str, p: &Parsed, names: &[&str]) -> Result<Vec<String>, CliError> {
    if p.positional.len() < names.len() {
        let missing = names[p.positional.len()];
        return Err(usage_error(format!("`{command}` needs {}: <{missing}> is missing.", if names.len() == 1 { "an argument" } else { "arguments" })));
    }
    if p.positional.len() > names.len() {
        return Err(usage_error(format!("`{command}` got an unexpected argument: {}.", p.positional[names.len()])));
    }
    Ok(p.positional.clone())
}

fn at_most(command: &str, p: &Parsed, n: usize) -> Result<(), CliError> {
    if p.positional.len() > n {
        return Err(usage_error(format!("`{command}` got an unexpected argument: {}.", p.positional[n])));
    }
    Ok(())
}

/// Parse the arguments after the program name.
pub fn parse_args(args: &[String]) -> Result<Cmd, CliError> {
    let Some(first) = args.first() else {
        return Ok(Cmd::Help);
    };
    let rest = &args[1..];
    match first.as_str() {
        "help" | "--help" | "-h" => Ok(Cmd::Help),
        "version" | "--version" | "-V" => Ok(Cmd::Version),
        "pair" => {
            let p = split("pair", rest, &["server", "name"], &[])?;
            let v = exactly("pair", &p, &["code"])?;
            Ok(Cmd::Pair { code: v[0].clone(), server: p.value("server"), name: p.value("name") })
        }
        "run" => {
            let p = split("run", rest, &["server", "max-tasks"], &["quiet"])?;
            at_most("run", &p, 0)?;
            let max_tasks = match p.value("max-tasks") {
                Some(v) => {
                    let n: u32 = v.parse().map_err(|_| usage_error("`--max-tasks` needs a whole number."))?;
                    if n == 0 {
                        return Err(usage_error("`--max-tasks` must be at least 1."));
                    }
                    Some(n)
                }
                None => None,
            };
            Ok(Cmd::Run { server: p.value("server"), max_tasks, quiet: p.flag("quiet") })
        }
        "status" => {
            let p = split("status", rest, &["server"], &[])?;
            at_most("status", &p, 0)?;
            Ok(Cmd::Status { server: p.value("server") })
        }
        "revoke" => {
            let p = split("revoke", rest, &[], &[])?;
            at_most("revoke", &p, 0)?;
            Ok(Cmd::Revoke)
        }
        "roots" => {
            let Some(sub) = rest.first() else {
                return Err(usage_error("`roots` needs a subcommand: add, list or remove."));
            };
            let tail = &rest[1..];
            match sub.as_str() {
                "add" => {
                    let p = split("roots add", tail, &[], &[])?;
                    Ok(Cmd::RootsAdd { path: exactly("roots add", &p, &["folder"])?.remove(0) })
                }
                "list" => {
                    let p = split("roots list", tail, &[], &[])?;
                    at_most("roots list", &p, 0)?;
                    Ok(Cmd::RootsList)
                }
                "remove" | "rm" => {
                    let p = split("roots remove", tail, &[], &[])?;
                    Ok(Cmd::RootsRemove { path: exactly("roots remove", &p, &["folder"])?.remove(0) })
                }
                other => Err(usage_error(format!("Unknown `roots` subcommand `{other}`: use add, list or remove."))),
            }
        }
        "project" | "projects" => {
            let Some(sub) = rest.first() else {
                return Err(usage_error("`project` needs a subcommand: add, list, move, remove, refresh or discover."));
            };
            let tail = &rest[1..];
            match sub.as_str() {
                "add" => {
                    let p = split("project add", tail, &[], &["allow-copy"])?;
                    Ok(Cmd::ProjectAdd { path: exactly("project add", &p, &["folder"])?.remove(0), allow_copy: p.flag("allow-copy") })
                }
                "list" | "ls" => {
                    let p = split("project list", tail, &[], &[])?;
                    at_most("project list", &p, 0)?;
                    Ok(Cmd::ProjectList)
                }
                "move" => {
                    let p = split("project move", tail, &[], &["force"])?;
                    let v = exactly("project move", &p, &["project", "folder"])?;
                    Ok(Cmd::ProjectMove { project: v[0].clone(), path: v[1].clone(), force: p.flag("force") })
                }
                "remove" | "rm" => {
                    let p = split("project remove", tail, &[], &[])?;
                    Ok(Cmd::ProjectRemove { project: exactly("project remove", &p, &["project"])?.remove(0) })
                }
                "refresh" => {
                    let p = split("project refresh", tail, &[], &[])?;
                    at_most("project refresh", &p, 1)?;
                    Ok(Cmd::ProjectRefresh { project: p.positional.first().cloned() })
                }
                "discover" => {
                    let p = split("project discover", tail, &[], &[])?;
                    at_most("project discover", &p, 1)?;
                    Ok(Cmd::ProjectDiscover { path: p.positional.first().cloned() })
                }
                other => Err(usage_error(format!("Unknown `project` subcommand `{other}`: use add, list, move, remove, refresh or discover."))),
            }
        }
        "grants" | "grant" => {
            let Some(sub) = rest.first() else {
                return Err(usage_error("`grants` needs a subcommand: show or set."));
            };
            let tail = &rest[1..];
            match sub.as_str() {
                "show" | "list" => {
                    let p = split("grants show", tail, &[], &[])?;
                    at_most("grants show", &p, 1)?;
                    Ok(Cmd::GrantsShow { project: p.positional.first().cloned() })
                }
                "set" => {
                    let p = split("grants set", tail, &[], &[])?;
                    let v = exactly("grants set", &p, &["project", "capability", "allow|ask|deny"])?;
                    Ok(Cmd::GrantsSet { project: v[0].clone(), capability: v[1].clone(), mode: v[2].clone() })
                }
                other => Err(usage_error(format!("Unknown `grants` subcommand `{other}`: use show or set."))),
            }
        }
        "install-service" => {
            let p = split("install-service", rest, &[], &["enable", "print"])?;
            at_most("install-service", &p, 0)?;
            Ok(Cmd::InstallService { enable: p.flag("enable"), print: p.flag("print") })
        }
        "uninstall-service" => {
            let p = split("uninstall-service", rest, &[], &[])?;
            at_most("uninstall-service", &p, 0)?;
            Ok(Cmd::UninstallService)
        }
        other => Err(usage_error(format!("Unknown command `{other}`."))),
    }
}

// ───────────────────────────── environment ─────────────────────────────

/// What a command runs against. [`CliEnv::from_process`] builds the real one.
pub struct CliEnv {
    pub dev: DevDir,
    /// The value of `CHALK_SERVER`, if set.
    pub server_env: Option<String>,
    /// The coding engines installed on this computer.
    pub engines: EngineSet,
    /// Settings for `run` (tests shorten the timers).
    pub daemon: DaemonConfig,
    /// The person's home folder (service files go below it).
    pub home: Option<PathBuf>,
    /// The program to put in a service file; the running executable when `None`.
    pub exe: Option<PathBuf>,
    /// Run `launchctl`/`systemctl` for `install-service --enable` (tests switch this off).
    pub run_service_manager: bool,
}

impl CliEnv {
    /// The real environment: the default development directory, `CHALK_SERVER`, OpenCode.
    pub fn from_process() -> Result<CliEnv, CliError> {
        let dev = DevDir::open_default().map_err(|e| fail(format!("The agent's folder could not be opened: {e}")))?;
        let engines = EngineSet::new().with(std::sync::Arc::new(crate::engine::opencode::OpenCodeEngine::new()));
        Ok(CliEnv {
            dev,
            server_env: std::env::var(SERVER_ENV).ok().filter(|s| !s.trim().is_empty()),
            engines,
            daemon: DaemonConfig::default(),
            home: home_dir(),
            exe: None,
            run_service_manager: true,
        })
    }
}

macro_rules! say {
    ($out:expr) => {{
        let _ = writeln!($out);
    }};
    ($out:expr, $($arg:tt)*) => {{
        let _ = writeln!($out, $($arg)*);
    }};
}

fn expand(path: &str, home: Option<&Path>) -> PathBuf {
    if path == "~" {
        return home.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(path));
    }
    if let (Some(rest), Some(home)) = (path.strip_prefix("~/"), home) {
        return home.join(rest);
    }
    PathBuf::from(path)
}

/// The project list, opened while holding the lock that makes the running agent and this command
/// take turns (see [`RegistryFileLock`]). The lock is released when this is dropped.
struct OpenRegistry {
    reg: Registry,
    _lock: Option<RegistryFileLock>,
}

impl std::ops::Deref for OpenRegistry {
    type Target = Registry;
    fn deref(&self) -> &Registry {
        &self.reg
    }
}

impl std::ops::DerefMut for OpenRegistry {
    fn deref_mut(&mut self) -> &mut Registry {
        &mut self.reg
    }
}

fn open_registry(env: &CliEnv) -> Result<OpenRegistry, CliError> {
    // Taken before reading, so what is read is what gets changed.
    let lock = RegistryFileLock::acquire_blocking(&env.dev, REGISTRY_LOCK_WAIT);
    let reg = Registry::open(&env.dev).map_err(|e| fail(format!("The project list could not be opened: {e}")))?;
    Ok(OpenRegistry { reg, _lock: lock })
}

/// Find a project by id, name (case-insensitive, must be unambiguous) or folder.
fn resolve_project(reg: &Registry, key: &str, home: Option<&Path>) -> Result<String, CliError> {
    if reg.get(key).is_some() {
        return Ok(key.to_string());
    }
    let by_name: Vec<&str> = reg.list().into_iter().filter(|p| p.name.eq_ignore_ascii_case(key)).map(|p| p.id.as_str()).collect();
    match by_name.len() {
        1 => return Ok(by_name[0].to_string()),
        n if n > 1 => {
            return Err(fail(format!("More than one project is called \"{key}\". Use its id instead ({}).", by_name.join(", "))));
        }
        _ => {}
    }
    let path = expand(key, home);
    if let Ok(canonical) = std::fs::canonicalize(&path)
        && let Some(p) = reg.find_by_path(&canonical)
    {
        return Ok(p.id.clone());
    }
    Err(fail(format!("No connected project matches \"{key}\". `chalk-agent project list` shows the connected ones.")))
}

fn parse_capability(text: &str) -> Result<Capability, CliError> {
    let wanted = text.trim().to_ascii_lowercase().replace('-', "_");
    Capability::ALL.into_iter().find(|c| c.id() == wanted).ok_or_else(|| {
        usage_error(format!(
            "\"{text}\" is not a permission. Choose one of: {}.",
            Capability::ALL.iter().map(|c| c.id()).collect::<Vec<_>>().join(", ")
        ))
    })
}

fn parse_mode(text: &str) -> Result<GrantMode, CliError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "allow" => Ok(GrantMode::Allow),
        "ask" => Ok(GrantMode::Ask),
        "deny" => Ok(GrantMode::Deny),
        _ => Err(usage_error(format!("\"{text}\" is not a mode. Choose allow, ask or deny."))),
    }
}

fn mode_word(mode: GrantMode) -> &'static str {
    match mode {
        GrantMode::Allow => "allow",
        GrantMode::Ask => "ask",
        GrantMode::Deny => "deny",
    }
}

fn ago(unix: i64) -> String {
    let secs = (now_unix() - unix).max(0);
    match secs {
        0..=4 => "just now".to_string(),
        5..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

// ───────────────────────────── execution ─────────────────────────────

/// Help and version need nothing from the machine, so they run without opening the agent's folder.
/// Returns whether `cmd` was one of them (and was handled).
pub fn execute_without_env(cmd: &Cmd, out: &mut dyn Write) -> bool {
    match cmd {
        Cmd::Help => {
            let _ = out.write_all(usage().as_bytes());
            true
        }
        Cmd::Version => {
            say!(out, "chalk-agent {}", crate::VERSION);
            true
        }
        _ => false,
    }
}

/// Carry out a command. Output goes to `out`; a returned error is for the caller to print (to
/// stderr) and turn into the exit code.
pub async fn execute(cmd: Cmd, env: &CliEnv, out: &mut (dyn Write + Send)) -> Result<(), CliError> {
    match cmd {
        Cmd::Help | Cmd::Version => {
            execute_without_env(&cmd, out);
            Ok(())
        }
        Cmd::Pair { code, server, name } => pair(env, out, &code, server, name).await,
        Cmd::Run { server, max_tasks, quiet } => run(env, out, server, max_tasks, quiet).await,
        Cmd::Status { server } => status(env, out, server).await,
        Cmd::Revoke => revoke(env, out).await,
        Cmd::RootsAdd { path } => roots_add(env, out, &path),
        Cmd::RootsList => roots_list(env, out),
        Cmd::RootsRemove { path } => roots_remove(env, out, &path),
        Cmd::ProjectAdd { path, allow_copy } => project_add(env, out, &path, allow_copy).await,
        Cmd::ProjectList => project_list(env, out),
        Cmd::ProjectMove { project, path, force } => project_move(env, out, &project, &path, force).await,
        Cmd::ProjectRemove { project } => project_remove(env, out, &project),
        Cmd::ProjectRefresh { project } => project_refresh(env, out, project).await,
        Cmd::ProjectDiscover { path } => project_discover(env, out, path).await,
        Cmd::GrantsShow { project } => grants_show(env, out, project),
        Cmd::GrantsSet { project, capability, mode } => grants_set(env, out, &project, &capability, &mode),
        Cmd::InstallService { enable, print } => install_service(env, out, enable, print),
        Cmd::UninstallService => uninstall_service(env, out),
    }
}

fn load_config(env: &CliEnv) -> Result<crate::devdir::AgentConfig, CliError> {
    env.dev.load_config().map_err(|e| fail(format!("The agent's settings could not be read: {e}")))
}

fn server_choice(env: &CliEnv, flag: Option<String>, stored: Option<&str>) -> String {
    flag.filter(|s| !s.trim().is_empty())
        .or_else(|| env.server_env.clone())
        .or_else(|| stored.map(str::to_string))
        .unwrap_or_else(|| DEFAULT_SERVER.to_string())
}

fn explain(e: &TransportError) -> String {
    e.user_message()
}

// ── pair / revoke ──

async fn pair(env: &CliEnv, out: &mut (dyn Write + Send), code: &str, server: Option<String>, name: Option<String>) -> Result<(), CliError> {
    let code = code.trim();
    if code.is_empty() {
        return Err(usage_error("The pairing code is empty."));
    }
    let mut config = load_config(env)?;
    let previous = env.dev.load_credentials().ok().flatten();
    let server = server_choice(env, server, config.server_url.as_deref());
    let client = CloudClient::new(&server, None).map_err(|e| fail(explain(&e)))?;
    let device_name =
        name.filter(|n| !n.trim().is_empty()).or_else(|| config.device_name.clone()).unwrap_or_else(default_device_name);
    let response = client
        .claim(&ClaimRequest {
            code: code.to_string(),
            device_name: device_name.clone(),
            platform: std::env::consts::OS.to_string(),
            agent_version: crate::VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
        })
        .await
        .map_err(|e| match e {
            TransportError::Rejected { message, .. } => fail(format!("Chalk did not accept that code: {message} Create a new code in Chalk and try again.")),
            other => fail(explain(&other)),
        })?;
    env.dev
        .save_credentials(&Credentials {
            device_id: response.device_id.clone(),
            token: response.token,
            username: Some(response.username.clone()),
            server_url: client.server_url().to_string(),
        })
        .map_err(|e| fail(format!("The pairing worked, but it could not be saved: {e}")))?;
    config.server_url = Some(client.server_url().to_string());
    config.device_name = Some(device_name.clone());
    env.dev.save_config(&config).map_err(|e| fail(format!("The settings could not be saved: {e}")))?;
    say!(out, "Paired this computer (\"{device_name}\") with {} at {}.", response.username, client.server_url());
    if let Some(p) = previous
        && p.device_id != response.device_id
    {
        say!(out, "The earlier pairing of this computer was replaced.");
    }
    if let Some(pid) = daemon::running_pid(&env.dev) {
        say!(out, "The agent is already running (process {pid}); restart it to use the new pairing.");
    } else {
        say!(out, "Next: `chalk-agent roots add <folder>` to let Chalk find your projects, then `chalk-agent run`.");
    }
    Ok(())
}

async fn revoke(env: &CliEnv, out: &mut (dyn Write + Send)) -> Result<(), CliError> {
    if let Some(pid) = daemon::running_pid(&env.dev) {
        return Err(fail(format!("The agent is running (process {pid}). Stop it first (Ctrl-C, or `launchctl bootout`/`systemctl --user stop chalk-agent`), then run `chalk-agent revoke`.")));
    }
    let Some(creds) = env.dev.load_credentials().map_err(|e| fail(format!("The pairing could not be read: {e}")))? else {
        say!(out, "This computer is not paired; nothing to forget.");
        return Ok(());
    };
    // A last word to the cloud, best effort and quick: the person can also remove the computer in Chalk.
    if let Ok(client) = CloudClient::with_config(
        &creds.server_url,
        Some(creds.token.clone()),
        ClientConfig { request_timeout: Duration::from_secs(4), connect_timeout: Duration::from_secs(3), ..ClientConfig::default() },
    ) {
        let notice = chalk_protocol::EventEnvelope {
            seq: 0,
            at: now_unix(),
            event: AgentEvent::Notice { text: "This computer was unpaired on the computer itself.".to_string() },
        };
        let _ = client.send_events(&[notice]).await;
    }
    env.dev.clear_credentials().map_err(|e| fail(format!("The pairing could not be removed: {e}")))?;
    say!(out, "Forgot this computer's pairing. Projects and permissions on this computer are unchanged.");
    say!(out, "To also remove the computer from your account, revoke it in Chalk.");
    Ok(())
}

// ── run ──

async fn run(env: &CliEnv, out: &mut (dyn Write + Send), server: Option<String>, max_tasks: Option<u32>, quiet: bool) -> Result<(), CliError> {
    let mut config = env.daemon.clone();
    let stored = env.dev.load_credentials().ok().flatten().map(|c| c.server_url);
    if config.server_url.is_none() {
        config.server_url = Some(server_choice(env, server, stored.as_deref()));
    }
    if let Some(n) = max_tasks {
        config.max_concurrent_tasks = n;
    }
    config.quiet = quiet || config.quiet;
    say!(out, "Starting the Chalk Desktop Agent. Press Ctrl-C to stop it.");
    let _ = out.flush();
    match daemon::run(env.dev.clone(), env.engines.clone(), config, daemon::shutdown_signal()).await {
        Ok(DaemonExit::Shutdown) => Ok(()),
        Ok(DaemonExit::Revoked(message)) => Err(CliError { message, code: 3 }),
        Ok(DaemonExit::Failed(message)) => Err(fail(message)),
        Err(e @ DaemonError::NotPaired) => Err(CliError { message: e.to_string(), code: 3 }),
        Err(e) => Err(fail(e.to_string())),
    }
}

// ── status ──

async fn status(env: &CliEnv, out: &mut (dyn Write + Send), server: Option<String>) -> Result<(), CliError> {
    let config = load_config(env)?;
    let creds = env.dev.load_credentials().ok().flatten();
    say!(out, "Chalk Desktop Agent {}", crate::VERSION);
    say!(out, "Folder:   {}", display_path(env.dev.root()));

    // Pairing and the server.
    match &creds {
        None => say!(out, "Paired:   no. Create a code in Chalk, then run `chalk-agent pair <code>`."),
        Some(c) => {
            say!(
                out,
                "Paired:   yes{} (computer \"{}\")",
                c.username.as_deref().map(|u| format!(", as {u}")).unwrap_or_default(),
                config.device_name.clone().unwrap_or_else(default_device_name)
            );
            let url = server_choice(env, server, Some(&c.server_url));
            match CloudClient::with_config(
                &url,
                Some(c.token.clone()),
                ClientConfig { request_timeout: Duration::from_secs(8), connect_timeout: Duration::from_secs(5), ..ClientConfig::default() },
            ) {
                Err(e) => say!(out, "Server:   {url}: {}", explain(&e)),
                Ok(client) => {
                    let started = Instant::now();
                    let after = crate::transport::CommandLog::open(&env.dev).map(|l| l.cursor()).unwrap_or(0);
                    match client.commands_waiting(after, Duration::ZERO).await {
                        Ok(_) => say!(out, "Server:   {url}: reachable ({} ms), this computer is recognised", started.elapsed().as_millis()),
                        Err(TransportError::Unauthorized(_)) => {
                            say!(out, "Server:   {url}: reachable, but this computer is no longer paired. Run `chalk-agent pair <code>` again.");
                        }
                        Err(e) => say!(out, "Server:   {url}: {}", explain(&e)),
                    }
                }
            }
        }
    }

    // The agent process.
    let pid = daemon::running_pid(&env.dev);
    let live = daemon::read_status(&env.dev).filter(|s| Some(s.pid) == pid);
    match (&pid, &live) {
        (None, _) => say!(out, "Agent:    not running. Start it with `chalk-agent run`."),
        (Some(pid), None) => say!(out, "Agent:    running (process {pid})"),
        (Some(pid), Some(s)) => {
            let contact = s.last_contact_at.map(|t| format!(", last contact {}", ago(t))).unwrap_or_default();
            say!(out, "Agent:    running (process {pid}), {}{contact}", s.state);
            if let Some(m) = &s.message {
                say!(out, "          {m}");
            }
            say!(out, "Online:   {}", if s.state == "connected" { "yes" } else { "no" });
        }
    }
    if pid.is_none() && creds.is_some() {
        say!(out, "Online:   no (the agent is not running)");
    }

    // Projects.
    let reg = open_registry(env)?;
    let projects = reg.list();
    say!(out, "Projects: {}", if projects.is_empty() { "none connected. Add one with `chalk-agent project add <folder>`.".to_string() } else { projects.len().to_string() });
    for p in &projects {
        say!(out, "  {}  {}  {}  {:?}", p.name, display_path(&p.path), p.id, p.freshness);
    }
    let roots = AuthorizedRoots::load(&env.dev).map_err(|e| fail(format!("The list of folders could not be read: {e}")))?;
    if roots.is_empty() {
        say!(out, "Folders:  none allowed for finding projects. Add one with `chalk-agent roots add <folder>`.");
    } else {
        say!(out, "Folders:  {}", roots.display().join(", "));
    }

    // Tasks.
    match (&pid, &live) {
        (Some(_), Some(s)) if !s.running_tasks.is_empty() => say!(out, "Tasks:    running: {}", s.running_tasks.join(", ")),
        (Some(_), _) => say!(out, "Tasks:    none running"),
        (None, _) => {
            let left = unfinished_tasks(&env.dev);
            if left.is_empty() {
                say!(out, "Tasks:    none running");
            } else {
                say!(out, "Tasks:    {} unfinished from the last run; they are reported as interrupted when the agent starts", left.len());
            }
        }
    }

    // Engines.
    let engines = env.engines.infos().await;
    if engines.is_empty() {
        say!(out, "Engines:  none set up");
    }
    for e in engines {
        let state = if e.available { "available" } else { "not available" };
        let version = e.version.map(|v| format!(" {v}")).unwrap_or_default();
        let note = e.note.map(|n| format!(": {n}")).unwrap_or_default();
        say!(out, "Engine:   {}{version}, {state}{note}", e.name);
    }
    Ok(())
}

// ── roots ──

fn roots_add(env: &CliEnv, out: &mut (dyn Write + Send), path: &str) -> Result<(), CliError> {
    let mut roots = AuthorizedRoots::load(&env.dev).map_err(|e| fail(format!("The list of folders could not be read: {e}")))?;
    let added = roots.add_local(&expand(path, env.home.as_deref()), LocalAuthority::assert_local()).map_err(|e| fail(e.to_string()))?;
    say!(out, "Chalk may now look for projects inside {}.", display_path(&added));
    say!(out, "It can only find them; connecting one on your behalf still needs the projects to be inside this folder.");
    Ok(())
}

fn roots_list(env: &CliEnv, out: &mut (dyn Write + Send)) -> Result<(), CliError> {
    let roots = AuthorizedRoots::load(&env.dev).map_err(|e| fail(format!("The list of folders could not be read: {e}")))?;
    if roots.is_empty() {
        say!(out, "No folders are allowed for finding projects. Add one with `chalk-agent roots add <folder>`.");
    }
    for r in roots.display() {
        say!(out, "{r}");
    }
    Ok(())
}

fn roots_remove(env: &CliEnv, out: &mut (dyn Write + Send), path: &str) -> Result<(), CliError> {
    let mut roots = AuthorizedRoots::load(&env.dev).map_err(|e| fail(format!("The list of folders could not be read: {e}")))?;
    let removed = roots.remove_local(&expand(path, env.home.as_deref()), LocalAuthority::assert_local()).map_err(|e| fail(e.to_string()))?;
    if removed {
        say!(out, "Chalk will no longer look for projects inside {path}. Projects already connected stay connected.");
        Ok(())
    } else {
        Err(fail(format!("{path} is not in the list. `chalk-agent roots list` shows the folders.")))
    }
}

// ── projects ──

async fn project_add(env: &CliEnv, out: &mut (dyn Write + Send), path: &str, allow_copy: bool) -> Result<(), CliError> {
    let mut reg = open_registry(env)?;
    let outcome = reg
        .connect_with(&expand(path, env.home.as_deref()), ConnectOptions { allow_same_repository_elsewhere: allow_copy })
        .await
        .map_err(|e| fail(e.to_string()))?;
    let id = outcome.id().to_string();
    let report = reg.report(&id);
    let verb = match outcome {
        crate::registry::ConnectOutcome::Connected { .. } => "Connected",
        crate::registry::ConnectOutcome::AlreadyConnected { .. } => "Already connected",
    };
    if let Some(r) = report {
        say!(out, "{verb}: {} ({})", r.name, r.display_path);
        if let Some(l) = &r.language {
            say!(out, "  Language: {l}{}", r.framework.as_deref().map(|f| format!(", {f}")).unwrap_or_default());
        }
        if let Some(b) = r.git.as_ref().and_then(|g| g.branch.as_deref()) {
            say!(out, "  Branch:   {b}");
        }
        for c in &r.build_commands {
            say!(out, "  Build:    {}", c.command);
        }
        for c in &r.test_commands {
            say!(out, "  Tests:    {}", c.command);
        }
        say!(out, "  Id:       {}", r.id);
        say!(out, "  What the agent may do here starts at the defaults; see `chalk-agent grants show {}`.", r.name);
    }
    Ok(())
}

fn project_list(env: &CliEnv, out: &mut (dyn Write + Send)) -> Result<(), CliError> {
    let reg = open_registry(env)?;
    let projects = reg.list();
    if projects.is_empty() {
        say!(out, "No projects are connected. Add one with `chalk-agent project add <folder>`.");
        return Ok(());
    }
    for p in projects {
        let branch = p.git.as_ref().and_then(|g| g.branch.clone()).unwrap_or_else(|| "-".to_string());
        say!(out, "{}  {}  {}  {}  {:?}", p.name, p.id, display_path(&p.path), branch, p.freshness);
    }
    Ok(())
}

async fn project_move(env: &CliEnv, out: &mut (dyn Write + Send), project: &str, path: &str, force: bool) -> Result<(), CliError> {
    let mut reg = open_registry(env)?;
    let id = resolve_project(&reg, project, env.home.as_deref())?;
    let target = expand(path, env.home.as_deref());
    if force {
        reg.force_update_location(&id, &target, LocalAuthority::assert_local()).await.map_err(|e| fail(e.to_string()))?;
    } else {
        reg.update_location(&id, &target).await.map_err(|e| fail(format!("{e} If it really is a different repository now, use --force.")))?;
    }
    let name = reg.get(&id).map(|p| p.name.clone()).unwrap_or_default();
    say!(out, "\"{name}\" now points at {}.", display_path(&std::fs::canonicalize(&target).unwrap_or(target)));
    Ok(())
}

fn project_remove(env: &CliEnv, out: &mut (dyn Write + Send), project: &str) -> Result<(), CliError> {
    let mut reg = open_registry(env)?;
    let id = resolve_project(&reg, project, env.home.as_deref())?;
    let removed = reg.disconnect(&id).map_err(|e| fail(e.to_string()))?;
    say!(out, "Disconnected \"{}\". Its files were not touched.", removed.name);
    Ok(())
}

async fn project_refresh(env: &CliEnv, out: &mut (dyn Write + Send), project: Option<String>) -> Result<(), CliError> {
    let mut reg = open_registry(env)?;
    let ids: Vec<String> = match project {
        Some(p) => vec![resolve_project(&reg, &p, env.home.as_deref())?],
        None => reg.list().into_iter().map(|p| p.id.clone()).collect(),
    };
    if ids.is_empty() {
        say!(out, "No projects are connected.");
    }
    for id in ids {
        let name = reg.get(&id).map(|p| p.name.clone()).unwrap_or_default();
        match reg.refresh(&id).await.map_err(|e| fail(e.to_string()))? {
            RefreshOutcome::Refreshed { summary_invalidated } => {
                let freshness = reg.get(&id).map(|p| format!("{:?}", p.freshness)).unwrap_or_default();
                say!(out, "{name}: refreshed ({freshness}){}", if summary_invalidated { "; the saved summary is out of date" } else { "" });
            }
            RefreshOutcome::Unavailable(why) => say!(out, "{name}: not available ({why:?}). Move it with `chalk-agent project move`."),
        }
    }
    Ok(())
}

async fn project_discover(env: &CliEnv, out: &mut (dyn Write + Send), path: Option<String>) -> Result<(), CliError> {
    let authorized = AuthorizedRoots::load(&env.dev).map_err(|e| fail(format!("The list of folders could not be read: {e}")))?;
    let mut reg = open_registry(env)?;
    let roots: Vec<PathBuf> = match path {
        Some(p) => {
            let expanded = expand(&p, env.home.as_deref());
            vec![std::fs::canonicalize(&expanded).unwrap_or(expanded)]
        }
        None => Vec::new(),
    };
    let found = reg.discover(&authorized, &roots, &DiscoveryLimits::default()).await.map_err(|e| fail(e.to_string()))?;
    if found.candidates.is_empty() {
        say!(out, "No projects found.");
    }
    for c in &found.candidates {
        let extra = c.matches_project.as_deref().map(|id| format!("  (the new home of {id})")).unwrap_or_default();
        say!(out, "{}  {}{}", c.name, c.display_path, extra);
    }
    if !found.candidates.is_empty() {
        say!(out, "Connect one with `chalk-agent project add <folder>`.");
    }
    if found.truncated {
        say!(out, "The search stopped early; narrow it with `chalk-agent project discover <folder>`.");
    }
    Ok(())
}

// ── grants ──

fn grants_show(env: &CliEnv, out: &mut (dyn Write + Send), project: Option<String>) -> Result<(), CliError> {
    let reg = open_registry(env)?;
    let ids: Vec<String> = match project {
        Some(p) => vec![resolve_project(&reg, &p, env.home.as_deref())?],
        None => reg.list().into_iter().map(|p| p.id.clone()).collect(),
    };
    if ids.is_empty() {
        say!(out, "No projects are connected.");
    }
    for id in ids {
        let Some(policy) = reg.policy(&id) else { continue };
        let name = reg.get(&id).map(|p| p.name.clone()).unwrap_or_default();
        say!(out, "{name} ({id})");
        for cap in Capability::ALL {
            let (label, about) = cap.describe();
            say!(out, "  {:<22} {:<6} {label}: {about}", cap.id(), mode_word(policy.mode(cap)));
        }
    }
    Ok(())
}

fn grants_set(env: &CliEnv, out: &mut (dyn Write + Send), project: &str, capability: &str, mode: &str) -> Result<(), CliError> {
    let cap = parse_capability(capability)?;
    let mode = parse_mode(mode)?;
    let mut reg = open_registry(env)?;
    let id = resolve_project(&reg, project, env.home.as_deref())?;
    let before = reg.policy(&id).map(|p| p.mode(cap));
    reg.set_grant_local(&id, cap, mode, LocalAuthority::assert_local()).map_err(|e| fail(e.to_string()))?;
    let (label, about) = cap.describe();
    let name = reg.get(&id).map(|p| p.name.clone()).unwrap_or_default();
    say!(out, "{name}: \"{label}\" is now {}{}.", mode_word(mode), before.filter(|b| *b != mode).map(|b| format!(" (was {})", mode_word(b))).unwrap_or_default());
    say!(out, "  {about}");
    match mode {
        GrantMode::Allow => say!(out, "  The agent will do this without asking. Destructive commands, pushes and deploys still always ask."),
        GrantMode::Ask => say!(out, "  The agent will ask you each time."),
        GrantMode::Deny => say!(out, "  The agent will refuse."),
    }
    Ok(())
}

// ── services ──

const SERVICE_LABEL: &str = "app.vortice.chalk-agent";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The `PATH` a login service should run with. launchd and systemd start services with a bare
/// `PATH`, which would hide the tools a project needs (`node`, `npm`, `cargo`, Homebrew's `git`),
/// so this keeps the installing shell's `PATH`, then the usual places, and puts the agent's own
/// folder first so the OpenCode that ships beside it is found.
pub fn service_path(exe: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut add = |p: String| {
        if !p.is_empty() && !parts.contains(&p) {
            parts.push(p);
        }
    };
    if let Some(dir) = exe.parent() {
        add(dir.to_string_lossy().into_owned());
    }
    if let Some(current) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&current) {
            add(p.to_string_lossy().into_owned());
        }
    }
    for p in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        add(p.to_string());
    }
    if let Some(home) = home_dir() {
        add(home.join(".cargo/bin").to_string_lossy().into_owned());
    }
    parts.join(":")
}

/// The macOS LaunchAgent that runs `chalk-agent run`. It only keeps the agent alive while the
/// credentials file exists, so an unpaired or revoked computer does not restart in a loop.
pub fn launchd_plist(exe: &Path, dev: &DevDir, home_override: bool) -> String {
    launchd_plist_with_opencode(exe, dev, home_override, None)
}

/// The LaunchAgent with an explicit OpenCode binary (the copy bundled inside Chalk.app).
pub fn launchd_plist_with_opencode(exe: &Path, dev: &DevDir, home_override: bool, opencode: Option<&Path>) -> String {
    let home_entry = if home_override {
        format!("        <key>{HOME_ENV}</key>\n        <string>{}</string>\n", xml_escape(&dev.root().to_string_lossy()))
    } else {
        String::new()
    };
    let opencode_entry = opencode
        .map(|p| format!("        <key>{OPENCODE_ENV}</key>\n        <string>{}</string>\n", xml_escape(&p.to_string_lossy())))
        .unwrap_or_default();
    let env_block = format!(
        "    <key>EnvironmentVariables</key>\n    <dict>\n        <key>PATH</key>\n        <string>{}</string>\n{home_entry}{opencode_entry}    </dict>\n",
        xml_escape(&service_path(exe))
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
    <key>Label</key>
    <string>{SERVICE_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>run</string>
        <string>--quiet</string>
    </array>
{env_block}    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>PathState</key>
        <dict>
            <key>{creds}</key>
            <true/>
        </dict>
    </dict>
    <key>ThrottleInterval</key>
    <integer>30</integer>
    <key>ProcessType</key>
    <string>Background</string>
</dict>
</plist>
",
        exe = xml_escape(&exe.to_string_lossy()),
        creds = xml_escape(&dev.credentials_path().to_string_lossy()),
    )
}

/// The Linux systemd *user* unit that runs `chalk-agent run`.
pub fn systemd_unit(exe: &Path, dev: &DevDir, home_override: bool) -> String {
    systemd_unit_with_opencode(exe, dev, home_override, None)
}

fn systemd_unit_with_opencode(exe: &Path, dev: &DevDir, home_override: bool, opencode: Option<&Path>) -> String {
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut env_lines = Vec::new();
    if home_override {
        env_lines.push(format!("Environment={}\n", quote(&format!("{HOME_ENV}={}", dev.root().to_string_lossy()))));
    }
    if let Some(opencode) = opencode {
        env_lines.push(format!("Environment={}\n", quote(&format!("{OPENCODE_ENV}={}", opencode.to_string_lossy()))));
    }
    let env_line = env_lines.concat();
    format!(
        "[Unit]
Description=Chalk Desktop Agent
After=network-online.target
Wants=network-online.target
ConditionPathExists={creds}

[Service]
ExecStart={exe} run --quiet
{env_line}Restart=on-failure
RestartSec=30
RestartPreventExitStatus=3

[Install]
WantedBy=default.target
",
        creds = dev.credentials_path().to_string_lossy(),
        exe = quote(&exe.to_string_lossy()),
    )
}

/// Where the service file goes below `home` on this operating system, if it is supported.
pub fn service_file(home: &Path, os: &str) -> Option<PathBuf> {
    match os {
        "macos" => Some(home.join("Library/LaunchAgents").join(format!("{SERVICE_LABEL}.plist"))),
        "linux" => Some(home.join(".config/systemd/user/chalk-agent.service")),
        _ => None,
    }
}

fn service_text(env: &CliEnv, os: &str) -> Result<String, CliError> {
    let exe = match &env.exe {
        Some(e) => e.clone(),
        None => std::env::current_exe().map_err(|e| fail(format!("The path of this program could not be found: {e}")))?,
    };
    let home_override = std::env::var(HOME_ENV).is_ok() || DevDir::default_path().map(|d| d != env.dev.root()).unwrap_or(true);
    let opencode = std::env::var_os(OPENCODE_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
    match os {
        "macos" => Ok(launchd_plist_with_opencode(&exe, &env.dev, home_override, opencode.as_deref())),
        "linux" => Ok(systemd_unit_with_opencode(&exe, &env.dev, home_override, opencode.as_deref())),
        other => Err(fail(format!("Starting the agent automatically is not set up for {other} yet. Run `chalk-agent run` yourself."))),
    }
}

fn install_service(env: &CliEnv, out: &mut (dyn Write + Send), enable: bool, print: bool) -> Result<(), CliError> {
    let os = std::env::consts::OS;
    let text = service_text(env, os)?;
    if print {
        let _ = out.write_all(text.as_bytes());
        return Ok(());
    }
    let home = env.home.clone().ok_or_else(|| fail("The home folder could not be found."))?;
    let path = service_file(&home, os).ok_or_else(|| fail("Starting the agent automatically is not set up for this system."))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| fail(format!("{} could not be created: {e}", display_path(parent))))?;
    }
    std::fs::write(&path, text).map_err(|e| fail(format!("{} could not be written: {e}", display_path(&path))))?;
    say!(out, "Wrote {}.", display_path(&path));
    let (enable_cmd, disable_cmd) = match os {
        "macos" => (
            format!("launchctl bootstrap gui/$(id -u) {}", path.display()),
            format!("launchctl bootout gui/$(id -u) {}", path.display()),
        ),
        _ => ("systemctl --user daemon-reload && systemctl --user enable --now chalk-agent.service".to_string(), "systemctl --user disable --now chalk-agent.service".to_string()),
    };
    if enable {
        if !env.run_service_manager {
            say!(out, "Not started here. To switch it on: {enable_cmd}");
            return Ok(());
        }
        let status = if os == "macos" {
            let uid = unsafe_uid();
            // Re-running setup must work: take any earlier copy of the service out first (it is
            // an error if there is none, which does not matter), so the new one starts fresh with
            // the current program and pairing.
            let _ = std::process::Command::new("launchctl").args(["bootout", &format!("gui/{uid}/{SERVICE_LABEL}")]).output();
            std::process::Command::new("launchctl").args(["bootstrap", &format!("gui/{uid}"), &path.to_string_lossy()]).status()
        } else {
            std::process::Command::new("sh").args(["-c", &enable_cmd]).status()
        };
        match status {
            Ok(s) if s.success() => say!(out, "The agent starts now and whenever you log in."),
            Ok(s) => return Err(fail(format!("The service manager said no ({s}). You can try it yourself: {enable_cmd}"))),
            Err(e) => return Err(fail(format!("The service manager could not be run ({e}). You can try it yourself: {enable_cmd}"))),
        }
    } else {
        say!(out, "It is not switched on yet. To start the agent now and at every login:\n    {enable_cmd}");
    }
    say!(out, "To switch it off again:\n    {disable_cmd}");
    Ok(())
}

fn unsafe_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn uninstall_service(env: &CliEnv, out: &mut (dyn Write + Send)) -> Result<(), CliError> {
    let home = env.home.clone().ok_or_else(|| fail("The home folder could not be found."))?;
    let path = service_file(&home, std::env::consts::OS).ok_or_else(|| fail("Starting the agent automatically is not set up for this system."))?;
    if !path.exists() {
        say!(out, "No service file is installed ({}).", display_path(&path));
        return Ok(());
    }
    std::fs::remove_file(&path).map_err(|e| fail(format!("{} could not be removed: {e}", display_path(&path))))?;
    say!(out, "Removed {}. If the agent is switched on, stop it with:", display_path(&path));
    if std::env::consts::OS == "macos" {
        say!(out, "    launchctl bootout gui/$(id -u) {SERVICE_LABEL}");
    } else {
        say!(out, "    systemctl --user disable --now chalk-agent.service");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn commands_are_parsed() {
        assert_eq!(parse_args(&[]).unwrap(), Cmd::Help);
        assert_eq!(parse_args(&args("--version")).unwrap(), Cmd::Version);
        assert_eq!(
            parse_args(&args("pair ABC-123 --server https://x.test --name Laptop")).unwrap(),
            Cmd::Pair { code: "ABC-123".into(), server: Some("https://x.test".into()), name: Some("Laptop".into()) }
        );
        assert_eq!(
            parse_args(&args("pair --server=https://x.test ABC")).unwrap(),
            Cmd::Pair { code: "ABC".into(), server: Some("https://x.test".into()), name: None }
        );
        assert_eq!(parse_args(&args("run --max-tasks 2 --quiet")).unwrap(), Cmd::Run { server: None, max_tasks: Some(2), quiet: true });
        assert_eq!(parse_args(&args("roots add ~/dev")).unwrap(), Cmd::RootsAdd { path: "~/dev".into() });
        assert_eq!(parse_args(&args("project move site ~/new --force")).unwrap(), Cmd::ProjectMove { project: "site".into(), path: "~/new".into(), force: true });
        assert_eq!(parse_args(&args("project refresh")).unwrap(), Cmd::ProjectRefresh { project: None });
        assert_eq!(parse_args(&args("project discover")).unwrap(), Cmd::ProjectDiscover { path: None });
        assert_eq!(
            parse_args(&args("grants set site edit_files deny")).unwrap(),
            Cmd::GrantsSet { project: "site".into(), capability: "edit_files".into(), mode: "deny".into() }
        );
        assert_eq!(parse_args(&args("install-service --enable")).unwrap(), Cmd::InstallService { enable: true, print: false });
    }

    #[test]
    fn mistakes_get_helpful_errors() {
        let e = parse_args(&args("pair")).unwrap_err();
        assert!(e.message.contains("<code>") && e.message.contains("chalk-agent help"), "{e}");
        assert_eq!(e.code, 2);
        assert!(parse_args(&args("pair x --bogus")).unwrap_err().message.contains("--bogus"));
        assert!(parse_args(&args("pair x --server")).unwrap_err().message.contains("needs a value"));
        assert!(parse_args(&args("run --max-tasks zero")).unwrap_err().message.contains("whole number"));
        assert!(parse_args(&args("roots")).unwrap_err().message.contains("subcommand"));
        assert!(parse_args(&args("roots frobnicate")).unwrap_err().message.contains("frobnicate"));
        assert!(parse_args(&args("grants set a b")).unwrap_err().message.contains("allow|ask|deny"));
        assert!(parse_args(&args("frobnicate")).unwrap_err().message.contains("Unknown command"));
        assert!(parse_args(&args("status extra")).unwrap_err().message.contains("unexpected argument"));
    }

    #[test]
    fn capabilities_and_modes_are_understood() {
        assert_eq!(parse_capability("edit-files").unwrap(), Capability::EditFiles);
        assert_eq!(parse_capability("GIT_PUBLISH").unwrap(), Capability::GitPublish);
        assert!(parse_capability("fly").unwrap_err().message.contains("edit_files"));
        assert_eq!(parse_mode("Ask").unwrap(), GrantMode::Ask);
        assert!(parse_mode("maybe").is_err());
    }

    #[test]
    fn usage_mentions_every_command() {
        let text = usage();
        for word in [
            "pair", "run", "status", "revoke", "roots add", "roots list", "roots remove", "project add", "project list", "project move",
            "project remove", "project refresh", "project discover", "grants show", "grants set", "install-service", DEFAULT_SERVER,
        ] {
            assert!(text.contains(word), "usage does not mention {word}");
        }
    }

    #[test]
    fn service_files_run_the_agent_and_name_the_credentials() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = DevDir::open(tmp.path().join("dev & co")).unwrap();
        let plist = launchd_plist(Path::new("/opt/chalk agent/chalk-agent"), &dev, true);
        assert!(plist.contains("<string>run</string>") && plist.contains("/opt/chalk agent/chalk-agent"));
        assert!(plist.contains("dev &amp; co"), "paths must be escaped");
        assert!(plist.contains("PathState") && plist.contains("credentials.json"));
        let unit = systemd_unit(Path::new("/opt/chalk-agent"), &dev, false);
        assert!(unit.contains("ExecStart=\"/opt/chalk-agent\" run") && unit.contains("RestartPreventExitStatus=3"));
        let plist = launchd_plist_with_opencode(Path::new("/opt/chalk-agent"), &dev, false, Some(Path::new("/Applications/Chalk & Co.app/Contents/Helpers/opencode")));
        assert!(plist.contains("<key>CHALK_OPENCODE_BIN</key>") && plist.contains("/Applications/Chalk &amp; Co.app/Contents/Helpers/opencode"), "{plist}");
        assert_eq!(service_file(Path::new("/home/a"), "linux").unwrap(), PathBuf::from("/home/a/.config/systemd/user/chalk-agent.service"));
        assert!(service_file(Path::new("/home/a"), "windows").is_none());
    }
}
