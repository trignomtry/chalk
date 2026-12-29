//! The command line: argument parsing, exit codes, and each command run against a temporary
//! agent folder and the mock cloud. Nothing here touches the real `~/.chalk`, a real service
//! manager or the network beyond loopback.

mod common;

use chalk_agent::cli::{self, Cmd, CliEnv, CliError, execute, parse_args};
use chalk_agent::devdir::DevDir;
use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_agent::registry::Registry;
use chalk_agent::runner::EngineSet;
use chalk_protocol::{Capability, GrantMode};
use common::agent_rt::*;
use common::tmp;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_string).collect()
}

/// A command line run against a temporary agent folder. Everything printed (or refused) is kept so
/// a test can assert that no token ever appears in it.
struct Cli {
    env: CliEnv,
    home: PathBuf,
    dev: DevDir,
    transcript: Arc<Mutex<String>>,
}

impl Cli {
    fn new(root: &Path) -> Cli {
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let dev = DevDir::open(root.join("agent")).unwrap();
        let env = CliEnv {
            dev: dev.clone(),
            server_env: None,
            engines: EngineSet::new().with(Arc::new(ScriptedEngine::builder().finish("done").build())),
            daemon: fast_daemon_config(),
            home: Some(home.clone()),
            exe: Some(PathBuf::from("/opt/chalk/chalk-agent")),
            run_service_manager: false,
        };
        Cli { env, home, dev, transcript: Arc::new(Mutex::new(String::new())) }
    }

    /// Run one command line; the text it printed, or the error it ended with.
    async fn run(&self, line: &str) -> Result<String, CliError> {
        let cmd = parse_args(&args(line)).unwrap_or_else(|e| panic!("`{line}` did not parse: {e}"));
        let mut out: Vec<u8> = Vec::new();
        let result = execute(cmd, &self.env, &mut out).await;
        let text = String::from_utf8(out).unwrap();
        let mut t = self.transcript.lock().unwrap();
        t.push_str(&text);
        if let Err(e) = &result {
            t.push_str(&e.message);
        }
        result.map(|()| text)
    }

    /// `run`, and it must succeed.
    async fn ok(&self, line: &str) -> String {
        self.run(line).await.unwrap_or_else(|e| panic!("`{line}` failed: {e}"))
    }

    /// `run`, and it must fail; the error.
    async fn err(&self, line: &str) -> CliError {
        self.run(line).await.expect_err(&format!("`{line}` should have failed"))
    }

    fn registry(&self) -> Registry {
        Registry::open(&self.dev).unwrap()
    }

    fn never_printed(&self, secret: &str) {
        assert!(!self.transcript.lock().unwrap().contains(secret), "a secret was printed:\n{}", self.transcript.lock().unwrap());
    }
}

// ───────────────────────────── parsing ─────────────────────────────

#[test]
fn every_command_form_parses() {
    let table: Vec<(&str, Cmd)> = vec![
        ("", Cmd::Help),
        ("help", Cmd::Help),
        ("--help", Cmd::Help),
        ("-V", Cmd::Version),
        ("pair ABC", Cmd::Pair { code: "ABC".into(), server: None, name: None }),
        (
            "pair ABC --server http://127.0.0.1:9 --name Laptop",
            Cmd::Pair { code: "ABC".into(), server: Some("http://127.0.0.1:9".into()), name: Some("Laptop".into()) },
        ),
        ("pair ABC --server=http://x.test", Cmd::Pair { code: "ABC".into(), server: Some("http://x.test".into()), name: None }),
        ("run", Cmd::Run { server: None, max_tasks: None, quiet: false }),
        ("run --quiet --max-tasks 2 --server https://c.example", Cmd::Run { server: Some("https://c.example".into()), max_tasks: Some(2), quiet: true }),
        ("status", Cmd::Status { server: None }),
        ("revoke", Cmd::Revoke),
        ("roots add ~/dev", Cmd::RootsAdd { path: "~/dev".into() }),
        ("roots list", Cmd::RootsList),
        ("roots remove ~/dev", Cmd::RootsRemove { path: "~/dev".into() }),
        ("project add ~/dev/app", Cmd::ProjectAdd { path: "~/dev/app".into(), allow_copy: false }),
        ("project add ~/dev/app --allow-copy", Cmd::ProjectAdd { path: "~/dev/app".into(), allow_copy: true }),
        ("project list", Cmd::ProjectList),
        ("project move app ~/new", Cmd::ProjectMove { project: "app".into(), path: "~/new".into(), force: false }),
        ("project move app ~/new --force", Cmd::ProjectMove { project: "app".into(), path: "~/new".into(), force: true }),
        ("project remove app", Cmd::ProjectRemove { project: "app".into() }),
        ("project refresh", Cmd::ProjectRefresh { project: None }),
        ("project refresh app", Cmd::ProjectRefresh { project: Some("app".into()) }),
        ("project discover", Cmd::ProjectDiscover { path: None }),
        ("project discover ~/dev", Cmd::ProjectDiscover { path: Some("~/dev".into()) }),
        ("grants show", Cmd::GrantsShow { project: None }),
        ("grants show app", Cmd::GrantsShow { project: Some("app".into()) }),
        ("grants set app network allow", Cmd::GrantsSet { project: "app".into(), capability: "network".into(), mode: "allow".into() }),
        ("install-service", Cmd::InstallService { enable: false, print: false }),
        ("install-service --enable --print", Cmd::InstallService { enable: true, print: true }),
        ("uninstall-service", Cmd::UninstallService),
    ];
    for (line, expected) in table {
        assert_eq!(parse_args(&args(line)).unwrap_or_else(|e| panic!("`{line}`: {e}")), expected, "`{line}`");
    }
}

#[test]
fn mistakes_get_a_plain_message_and_the_usage_exit_code() {
    for line in [
        "frobnicate",
        "pair",
        "pair a b",
        "pair ABC --server",
        "pair ABC --nonsense",
        "run --max-tasks 0",
        "run --max-tasks many",
        "roots",
        "roots add",
        "roots sideways x",
        "project",
        "project move onlyone",
        "project add a b",
        "grants",
        "grants set app network",
        "status extra",
        "install-service --enable=yes",
    ] {
        let e = parse_args(&args(line)).expect_err(line);
        assert_eq!(e.code, 2, "`{line}`: {e}");
        assert!(e.message.contains("chalk-agent help") || e.message.contains("needs") || e.message.contains("Unknown"), "`{line}`: {}", e.message);
    }
}

#[test]
fn the_usage_text_covers_every_command_and_prints_no_secrets() {
    let u = cli::usage();
    for needle in [
        "pair <code> [--server URL] [--name NAME]",
        "run [--server URL]",
        "status",
        "revoke",
        "roots add <folder>",
        "roots list",
        "roots remove <folder>",
        "project add <folder>",
        "project list",
        "project move <project> <folder> [--force]",
        "project remove <project>",
        "project refresh [project]",
        "project discover [folder]",
        "grants show [project]",
        "grants set <project> <capability> <allow|ask|deny>",
        "install-service [--enable] [--print]",
        "uninstall-service",
        "https://chalk.vortice.app",
    ] {
        assert!(u.contains(needle), "the usage text is missing `{needle}`:\n{u}");
    }
    for cap in Capability::ALL {
        assert!(u.contains(cap.id()), "capability {} not listed", cap.id());
    }
}

// ───────────────────────────── pairing ─────────────────────────────

#[tokio::test]
async fn pair_stores_the_token_privately_and_never_prints_it() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let cli = Cli::new(&tmp.path);

    // A wrong code is refused and nothing is stored.
    let e = cli.err(&format!("pair WRONG --server {} --name Laptop", cloud.url())).await;
    assert_eq!(e.code, 1);
    assert!(e.message.contains("did not accept that code") && e.message.contains("invalid or has expired"), "{}", e.message);
    assert!(cli.dev.load_credentials().unwrap().is_none());

    let out = cli.ok(&format!("pair {GOOD_CODE} --server {} --name Test-Laptop", cloud.url())).await;
    assert!(out.contains("Paired this computer (\"Test-Laptop\")") && out.contains("chalk-agent run"), "{out}");
    let creds = cli.dev.load_credentials().unwrap().expect("credentials");
    assert_eq!(creds.token, DEVICE_TOKEN);
    assert_eq!(creds.device_id, DEVICE_ID);
    assert_eq!(creds.server_url, cloud.url());
    let config = cli.dev.load_config().unwrap();
    assert_eq!(config.device_name.as_deref(), Some("Test-Laptop"));
    assert_eq!(config.server_url.as_deref(), Some(cloud.url().as_str()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(cli.dev.credentials_path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the token file is private to the user");
        let dir_mode = std::fs::metadata(cli.dev.root()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode & 0o077, 0, "the agent folder is private: {dir_mode:o}");
    }
    let claims = cloud.state().claims.clone();
    assert_eq!(claims.len(), 2);
    assert_eq!(claims[1].device_name, "Test-Laptop");
    assert_eq!(claims[1].protocol, chalk_protocol::PROTOCOL_VERSION);

    // The token stays out of everything the person can see, including the status screen.
    cli.ok("status").await;
    cli.never_printed(DEVICE_TOKEN);
    cli.never_printed(GOOD_CODE.to_lowercase().as_str());
    // ...and out of the agent's settings file.
    assert!(!std::fs::read_to_string(cli.dev.root().join("config.json")).unwrap().contains(DEVICE_TOKEN));
}

#[tokio::test]
async fn pairing_needs_a_usable_server() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    let e = cli.err("pair CODE --server http://chalk.example.com").await;
    assert!(e.message.to_lowercase().contains("https"), "{}", e.message);
    let cloud = MockCloud::start().await;
    let url = cloud.url();
    cloud.stop();
    let e = cli.err(&format!("pair {GOOD_CODE} --server {url}")).await;
    assert_eq!(e.code, 1);
    assert!(cli.dev.load_credentials().unwrap().is_none(), "nothing was stored after a failure");
}

// ───────────────────────────── status / revoke / run ─────────────────────────────

#[tokio::test]
async fn status_says_what_is_going_on_in_plain_words() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let cli = Cli::new(&tmp.path);

    let out = cli.ok("status").await;
    assert!(out.contains("Paired:   no") && out.contains("chalk-agent pair <code>"), "{out}");
    assert!(out.contains("Agent:    not running"), "{out}");
    assert!(out.contains("Projects: none connected") && out.contains("Folders:  none allowed"), "{out}");
    assert!(out.contains("Engine:   "), "{out}");

    pair_with(&cli.dev, &cloud);
    let repo = plain_repo(&cli.home.join("code"), "alpha");
    cli.ok(&format!("project add {}", repo.display())).await;
    cli.ok("roots add ~/code").await;
    let out = cli.ok("status").await;
    assert!(out.contains("Paired:   yes, as tester"), "{out}");
    assert!(out.contains("reachable") && out.contains("this computer is recognised"), "{out}");
    assert!(out.contains("Agent:    not running") && out.contains("Online:   no"), "{out}");
    assert!(out.contains("Projects: 1") && out.contains("alpha"), "{out}");
    assert!(out.contains("Folders:  ") && out.contains("code"), "{out}");

    // A token the server no longer knows is reported as such, not as a network error.
    cloud.faults().revoked = true;
    let out = cli.ok("status").await;
    assert!(out.contains("no longer paired") && out.contains("chalk-agent pair"), "{out}");

    // A server that cannot be reached does not make `status` fail.
    let url = cloud.url();
    cloud.stop();
    cloud.faults().revoked = false;
    let out = cli.ok(&format!("status --server {url}")).await;
    assert!(out.contains("Server:"), "{out}");
    cli.never_printed(DEVICE_TOKEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_and_revoke_know_whether_the_agent_is_running() {
    let mut rt = DaemonRt::new(ScriptedEngine::builder().finish("done").build()).await;
    rt.connected().await;
    let cli = Cli::new(&rt.tmp.path.join("cli"));
    // The CLI looks at the daemon's own folder.
    let env = CliEnv { dev: rt.dev.clone(), ..Cli::new(&rt.tmp.path.join("cli")).env };
    let mut out: Vec<u8> = Vec::new();
    expect_within(LONG, "the agent to report connected", || {
        chalk_agent::daemon::read_status(&rt.dev).is_some_and(|s| s.state == "connected")
    })
    .await;
    execute(parse_args(&args("status")).unwrap(), &env, &mut out).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&format!("Agent:    running (process {})", std::process::id())) && out.contains("connected"), "{out}");
    assert!(out.contains("Online:   yes") && out.contains("Projects: 1") && out.contains("alpha"), "{out}");
    assert!(!out.contains(DEVICE_TOKEN));

    // Revoking is refused while the agent runs, and nothing changes.
    let mut sink: Vec<u8> = Vec::new();
    let e = execute(parse_args(&args("revoke")).unwrap(), &env, &mut sink).await.expect_err("refused");
    assert_eq!(e.code, 1);
    assert!(e.message.contains("The agent is running") && e.message.contains("Stop it first"), "{}", e.message);
    assert!(rt.dev.load_credentials().unwrap().is_some());
    drop(cli);
    rt.stop().await.unwrap();
    // (A `git` child forked by another test in this process can hold the lock's file description for
    // a moment after the agent closed it.)
    expect_within(LONG, "the single-instance lock to be released", || chalk_agent::daemon::running_pid(&rt.dev).is_none()).await;

    // Stopped: now it works. The cloud hears about it (best effort), the token is forgotten, and the
    // projects and permissions stay.
    let mut sink: Vec<u8> = Vec::new();
    execute(parse_args(&args("revoke")).unwrap(), &env, &mut sink).await.unwrap();
    let text = String::from_utf8(sink).unwrap();
    assert!(text.contains("Forgot this computer's pairing") && text.contains("unchanged"), "{text}");
    assert!(!text.contains(DEVICE_TOKEN));
    assert!(rt.dev.load_credentials().unwrap().is_none());
    assert!(rt.notices().iter().any(|n| n.contains("unpaired")), "{:?}", rt.notices());
    assert_eq!(Registry::open(&rt.dev).unwrap().len(), 1);

    // Again: nothing to forget.
    let mut sink: Vec<u8> = Vec::new();
    execute(parse_args(&args("revoke")).unwrap(), &env, &mut sink).await.unwrap();
    assert!(String::from_utf8(sink).unwrap().contains("not paired"));
}

#[tokio::test]
async fn run_refuses_to_start_unpaired_or_with_a_revoked_token_using_exit_code_three() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let cli = Cli::new(&tmp.path);
    let e = cli.err("run --quiet").await;
    assert_eq!(e.code, 3, "{e}");
    assert!(e.message.contains("pair"), "{}", e.message);

    pair_with(&cli.dev, &cloud);
    cloud.faults().revoked = true;
    let e = cli.err("run --quiet").await;
    assert_eq!(e.code, 3, "a revoked token is exit code 3 so a service manager does not restart it: {e}");
    assert!(e.message.contains("no longer paired"), "{}", e.message);
    assert!(cli.dev.load_credentials().unwrap().is_none(), "the dead token was forgotten");
    cli.never_printed(DEVICE_TOKEN);
}

// ───────────────────────────── roots, projects, grants ─────────────────────────────

#[tokio::test]
async fn roots_are_added_listed_and_removed_on_this_computer() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    std::fs::create_dir_all(cli.home.join("code")).unwrap();
    assert!(cli.ok("roots list").await.contains("No folders are allowed"));
    let out = cli.ok("roots add ~/code").await;
    assert!(out.contains("Chalk may now look for projects inside"), "{out}");
    let listed = cli.ok("roots list").await;
    assert!(listed.contains("code") && !listed.contains("No folders"), "{listed}");
    // A folder that does not exist cannot be authorised; neither can the filesystem root.
    assert_eq!(cli.err("roots add ~/nope").await.code, 1);
    assert_eq!(cli.err("roots add /").await.code, 1);
    let out = cli.ok("roots remove ~/code").await;
    assert!(out.contains("no longer look for projects"), "{out}");
    assert!(cli.ok("roots list").await.contains("No folders are allowed"));
    let e = cli.err("roots remove ~/code").await;
    assert!(e.message.contains("is not in the list"), "{}", e.message);
}

#[tokio::test]
async fn projects_can_be_added_listed_refreshed_moved_and_removed() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    let alpha = plain_repo(&cli.home.join("code"), "alpha");
    let _beta = plain_repo(&cli.home.join("code"), "beta");

    assert!(cli.ok("project list").await.contains("No projects"));
    let out = cli.ok("project add ~/code/alpha").await;
    assert!(out.contains("Connected") && out.contains("alpha"), "{out}");
    assert!(cli.ok("project add ~/code/alpha").await.contains("Already connected"));
    assert_eq!(cli.err("project add ~/missing").await.code, 1);
    cli.ok("project add ~/code/beta").await;
    let listed = cli.ok("project list").await;
    assert!(listed.contains("alpha") && listed.contains("beta") && listed.contains("prj_"), "{listed}");
    assert_eq!(cli.registry().len(), 2);

    // The same repository cloned elsewhere is a different thing, so it needs --allow-copy.
    let copy = cli.home.join("code/alpha-copy");
    common::git(&cli.home.join("code"), &["clone", "-q", alpha.to_str().unwrap(), copy.to_str().unwrap()]);
    let e = cli.err("project add ~/code/alpha-copy").await;
    assert!(e.message.to_lowercase().contains("already connected") || e.message.contains("--allow-copy") || e.message.contains("same"), "{}", e.message);
    assert_eq!(cli.registry().len(), 2);
    cli.ok("project add ~/code/alpha-copy --allow-copy").await;
    assert_eq!(cli.registry().len(), 3);
    cli.ok("project remove alpha-copy").await;
    assert!(copy.join("README.md").exists(), "removing a project never deletes files");

    // Refresh by name, id and for all.
    assert!(cli.ok("project refresh alpha").await.contains("alpha: refreshed"));
    assert!(cli.ok("project refresh").await.contains("beta: refreshed"));
    let ambiguous = cli.err("project refresh nosuchproject").await;
    assert!(ambiguous.message.contains("nosuchproject"), "{}", ambiguous.message);

    // Move: the same repository at a new place works, a different one needs --force.
    let moved = cli.home.join("code/alpha-new-home");
    std::fs::rename(&alpha, &moved).unwrap();
    let out = cli.ok("project refresh alpha").await;
    assert!(out.contains("not available") && out.contains("project move"), "{out}");
    let out = cli.ok("project move alpha ~/code/alpha-new-home").await;
    assert!(out.contains("\"alpha\" now points at") && out.contains("alpha-new-home"), "{out}");
    assert!(cli.ok("project refresh alpha").await.contains("refreshed"));
    plain_repo(&cli.home.join("code"), "gamma"); // a different repository, not connected
    let e = cli.err("project move alpha ~/code/gamma").await;
    assert!(e.message.contains("--force"), "{}", e.message);
    cli.ok("project move alpha ~/code/gamma --force").await;
    cli.ok("project move alpha ~/code/alpha-new-home --force").await;
    // Another connected project's folder is never taken over, forced or not.
    assert_eq!(cli.err("project move alpha ~/code/beta --force").await.code, 1);

    // Remove.
    let out = cli.ok("project remove beta").await;
    assert!(out.contains("Disconnected \"beta\"") && out.contains("not touched"), "{out}");
    assert_eq!(cli.registry().len(), 1);
    assert!(cli.home.join("code/beta/README.md").exists());
}

#[tokio::test]
async fn discovery_lists_only_projects_inside_the_allowed_folders() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    plain_repo(&cli.home.join("code"), "inside");
    plain_repo(&cli.home.join("elsewhere"), "outside");
    let e = cli.err("project discover").await;
    assert!(e.message.contains("No folders are authorised") || e.message.contains("roots add"), "{}", e.message);
    cli.ok("roots add ~/code").await;
    let out = cli.ok("project discover").await;
    assert!(out.contains("inside") && !out.contains("outside"), "{out}");
    // Naming a folder does not get around the list.
    let e = cli.err("project discover ~/elsewhere").await;
    assert!(!e.message.is_empty());
    assert_eq!(cli.registry().len(), 0, "finding is not connecting");
}

#[tokio::test]
async fn grants_are_shown_and_only_changed_here() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    plain_repo(&cli.home.join("code"), "alpha");
    cli.ok("project add ~/code/alpha").await;
    let id = cli.registry().list()[0].id.clone();

    let shown = cli.ok("grants show alpha").await;
    for cap in Capability::ALL {
        assert!(shown.contains(cap.id()), "{} missing:\n{shown}", cap.id());
    }
    assert!(shown.contains("network") && shown.contains("ask") && shown.contains("read_files") && shown.contains("allow"), "{shown}");
    assert_eq!(cli.ok("grants show").await, shown, "no argument shows every project");

    // Widening and tightening both work from here, by name or id, and say what changed.
    let out = cli.ok("grants set alpha network allow").await;
    assert!(out.contains("is now allow") && out.contains("(was ask)") && out.contains("without asking"), "{out}");
    assert_eq!(cli.registry().get(&id).unwrap().grants[&Capability::Network], GrantMode::Allow);
    let out = cli.ok(&format!("grants set {id} edit_files deny")).await;
    assert!(out.contains("is now deny") && out.contains("refuse"), "{out}");
    assert_eq!(cli.registry().get(&id).unwrap().grants[&Capability::EditFiles], GrantMode::Deny);
    let out = cli.ok("grants set alpha network ask").await;
    assert!(out.contains("will ask you each time"), "{out}");

    // Mistakes are explained, and nothing is changed.
    let before = cli.registry().get(&id).unwrap().grants.clone();
    let e = cli.err("grants set alpha teleport allow").await;
    assert!(e.message.contains("teleport") && e.message.contains("network"), "{}", e.message);
    let e = cli.err("grants set alpha network maybe").await;
    assert!(e.message.contains("allow") && e.message.contains("deny"), "{}", e.message);
    assert_eq!(cli.err("grants set ghost network allow").await.code, 1);
    assert_eq!(cli.registry().get(&id).unwrap().grants, before);
}

// ───────────────────────────── services ─────────────────────────────

#[tokio::test]
async fn install_service_writes_the_file_and_does_not_enable_it_unless_asked() {
    let tmp = tmp();
    let cli = Cli::new(&tmp.path);
    let os = std::env::consts::OS;
    let Some(file) = cli::service_file(&cli.home, os) else {
        eprintln!("no service file on {os}; skipped");
        return;
    };

    // --print shows the text and writes nothing.
    let printed = cli.ok("install-service --print").await;
    assert!(printed.contains("/opt/chalk/chalk-agent") && printed.contains("--quiet"), "{printed}");
    assert!(!file.exists());

    let out = cli.ok("install-service").await;
    assert!(out.contains("Wrote"), "{out}");
    assert!(out.contains(if os == "macos" { "launchctl bootstrap" } else { "systemctl --user" }), "how to switch it on is explained: {out}");
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(text, printed, "the file is what --print showed");
    assert!(text.contains("/opt/chalk/chalk-agent") && text.contains("run"));
    assert!(text.contains(cli.dev.credentials_path().to_str().unwrap()) || text.contains("credentials.json"), "{text}");
    assert!(!text.contains(DEVICE_TOKEN));
    // The folder is not the default, so the service is told where the agent's folder is.
    assert!(text.contains("CHALK_BUILD_PRO_HOME") || text.contains(chalk_agent::devdir::HOME_ENV), "{text}");

    // --enable without a service manager (as in tests) explains instead of running anything.
    let out = cli.ok("install-service --enable").await;
    assert!(out.contains("Not started here"), "{out}");

    let out = cli.ok("uninstall-service").await;
    assert!(!file.exists(), "{out}");
    let again = cli.ok("uninstall-service").await;
    assert!(again.to_lowercase().contains("no service") || again.to_lowercase().contains("not installed") || again.contains("nothing"), "{again}");
}

#[test]
fn service_files_keep_the_agent_from_restarting_in_a_loop_after_unpairing() {
    let tmp = tmp();
    let dev = DevDir::open(tmp.path.join("agent")).unwrap();
    let exe = Path::new("/usr/local/bin/chalk-agent");
    let plist = cli::launchd_plist(exe, &dev, false);
    assert!(plist.contains("<key>PathState</key>") && plist.contains(dev.credentials_path().to_str().unwrap()), "{plist}");
    assert!(plist.contains("<key>ThrottleInterval</key>") && plist.contains("<string>--quiet</string>"), "{plist}");
    assert!(!plist.contains(chalk_agent::devdir::HOME_ENV), "the default folder needs no override");
    // A login service starts with a bare PATH; the plist gives it the agent's own folder and
    // the usual places projects keep their tools.
    assert!(plist.contains("<key>PATH</key>") && plist.contains("/usr/local/bin") && plist.contains("/opt/homebrew/bin"), "{plist}");
    assert!(plist.contains("<key>ProcessType</key>\n    <string>Interactive</string>"), "builds must not run throttled: {plist}");
    assert!(cli::launchd_plist(exe, &dev, true).contains(chalk_agent::devdir::HOME_ENV));
    let unit = cli::systemd_unit(exe, &dev, false);
    assert!(unit.contains("Restart=on-failure") && unit.contains("RestartPreventExitStatus=3"), "{unit}");
    assert!(unit.contains("ConditionPathExists=") && unit.contains("WantedBy=default.target"), "{unit}");
    assert!(cli::service_file(Path::new("/h"), "macos").unwrap().ends_with("Library/LaunchAgents/app.vortice.chalk-agent.plist"));
    assert!(cli::service_file(Path::new("/h"), "linux").unwrap().ends_with(".config/systemd/user/chalk-agent.service"));
    assert!(cli::service_file(Path::new("/h"), "plan9").is_none());
    // Paths with awkward characters cannot break out of the file.
    let nasty = Path::new("/tmp/a b/<x>&\"y\"/chalk-agent");
    let plist = cli::launchd_plist(nasty, &dev, false);
    assert!(plist.contains("&lt;x&gt;&amp;&quot;y&quot;") && !plist.contains("<x>"), "{plist}");
}

#[test]
fn version_and_help_need_no_agent_folder() {
    let mut out: Vec<u8> = Vec::new();
    assert!(cli::execute_without_env(&Cmd::Version, &mut out));
    assert!(String::from_utf8(out).unwrap().contains(chalk_agent::VERSION));
    let mut out: Vec<u8> = Vec::new();
    assert!(cli::execute_without_env(&Cmd::Help, &mut out));
    assert!(String::from_utf8(out).unwrap().contains("USAGE"));
    let mut out: Vec<u8> = Vec::new();
    assert!(!cli::execute_without_env(&Cmd::Status { server: None }, &mut out), "other commands need the folder");
    assert!(out.is_empty());
}
