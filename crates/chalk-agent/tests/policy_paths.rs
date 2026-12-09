//! Path guard, sensitive files, grants and authorised roots against a real filesystem.

mod common;

use chalk_agent::devdir::DevDir;
use chalk_agent::policy::{
    Access, AuthorizedRoots, LocalAuthority, PathError, PathGuard, Policy, RootError, TightenOutcome, is_sensitive,
};
use chalk_protocol::{Capability, GrantMode};
use common::*;

fn guard_with_files() -> (Tmp, PathGuard) {
    let t = tmp();
    let root = t.join("proj");
    write(&root, "src/main.rs", "fn main() {}");
    write(&root, ".env", "SECRET=1");
    write(&root, ".env.example", "SECRET=");
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, ".git/config", "[remote \"origin\"]\n url = https://tok@example.com/x.git\n");
    write(&t.path, "outside.txt", "outside");
    let g = PathGuard::new(&root).unwrap();
    (t, g)
}

#[test]
fn relative_and_absolute_paths_inside_the_project_resolve() {
    let (t, g) = guard_with_files();
    let r = g.resolve("src/main.rs", Access::Read).unwrap();
    assert_eq!(r.relative, "src/main.rs");
    assert_eq!(r.absolute, t.join("proj/src/main.rs"));
    assert!(r.exists && !r.sensitive);
    // Absolute path inside the project.
    let abs = t.join("proj/src/main.rs");
    assert_eq!(g.resolve(abs.to_str().unwrap(), Access::Read).unwrap().relative, "src/main.rs");
    // `..` that stays inside is fine, and is resolved by the OS.
    assert_eq!(g.resolve("src/../src/main.rs", Access::Read).unwrap().relative, "src/main.rs");
    assert_eq!(g.resolve("./src/./main.rs", Access::Read).unwrap().relative, "src/main.rs");
}

#[test]
fn escapes_are_rejected() {
    let (t, g) = guard_with_files();
    for bad in ["../outside.txt", "src/../../outside.txt", "../../../../etc/passwd"] {
        assert!(matches!(g.resolve(bad, Access::Read), Err(PathError::OutsideProject { .. })), "{bad}");
    }
    let abs_outside = t.join("outside.txt");
    assert!(matches!(g.resolve(abs_outside.to_str().unwrap(), Access::Read), Err(PathError::OutsideProject { .. })));
    assert!(matches!(g.resolve("/etc/passwd", Access::Write), Err(PathError::OutsideProject { .. })));
    // A nonexistent directory followed by `..` cannot be resolved honestly.
    assert!(matches!(g.resolve("nope/../src/main.rs", Access::Read), Err(PathError::Invalid(_))));
    assert!(matches!(g.resolve("", Access::Read), Err(PathError::Invalid(_))));
    assert!(matches!(g.resolve("~/x", Access::Read), Err(PathError::Invalid(_))));
    assert!(matches!(g.resolve("a\0b", Access::Read), Err(PathError::Invalid(_))));
    // A sibling directory that merely shares the project's name prefix is outside.
    std::fs::create_dir_all(t.join("proj-evil")).unwrap();
    std::fs::write(t.join("proj-evil/x"), "x").unwrap();
    let evil = t.join("proj-evil/x");
    assert!(matches!(g.resolve(evil.to_str().unwrap(), Access::Read), Err(PathError::OutsideProject { .. })));
}

#[cfg(unix)]
#[test]
fn symlinks_pointing_outside_are_rejected() {
    use std::os::unix::fs::symlink;
    let (t, g) = guard_with_files();
    let root = t.join("proj");
    symlink(t.join("outside.txt"), root.join("link-to-file")).unwrap();
    symlink(&t.path, root.join("link-to-dir")).unwrap();
    symlink(root.join("src/main.rs"), root.join("link-inside")).unwrap();
    symlink(t.join("does-not-exist"), root.join("dangling")).unwrap();
    assert!(matches!(g.resolve("link-to-file", Access::Read), Err(PathError::SymlinkEscape { .. })));
    assert!(matches!(g.resolve("link-to-file", Access::Write), Err(PathError::SymlinkEscape { .. })));
    assert!(matches!(g.resolve("link-to-dir/outside.txt", Access::Read), Err(PathError::SymlinkEscape { .. })));
    // A *new* file below a symlinked directory would be created outside the project.
    assert!(matches!(g.resolve("link-to-dir/new.txt", Access::Write), Err(PathError::SymlinkEscape { .. })));
    // `link/..` is resolved by the kernel, not lexically.
    assert!(g.resolve("link-to-dir/../outside.txt", Access::Read).is_err());
    // A symlink that stays inside is fine and resolves to its target.
    let ok = g.resolve("link-inside", Access::Read).unwrap();
    assert_eq!(ok.relative, "src/main.rs");
    // Dangling links could create a file anywhere on write.
    assert!(matches!(g.resolve("dangling", Access::Write), Err(PathError::DanglingSymlink { .. })));
}

#[test]
fn new_files_resolve_through_their_existing_parent() {
    let (t, g) = guard_with_files();
    let r = g.resolve("src/new_module.rs", Access::Write).unwrap();
    assert!(!r.exists);
    assert_eq!(r.relative, "src/new_module.rs");
    assert_eq!(r.absolute, t.join("proj/src/new_module.rs"));
    // Several missing levels.
    let r = g.resolve("brand/new/dir/file.txt", Access::Write).unwrap();
    assert_eq!(r.relative, "brand/new/dir/file.txt");
    assert!(!r.exists);
    // Missing levels cannot be used to climb out.
    assert!(g.resolve("brand/new/../../../outside.txt", Access::Write).is_err());
}

#[test]
fn writes_under_dot_git_are_refused_but_reads_are_not() {
    let (_t, g) = guard_with_files();
    for p in [".git/HEAD", ".git/hooks/pre-commit", ".git/config", ".GIT/HEAD", "src/../.git/HEAD"] {
        assert!(matches!(g.resolve(p, Access::Write), Err(PathError::GitInternal { .. })), "{p}");
    }
    assert!(g.resolve(".git/HEAD", Access::Read).is_ok());
    // .git/config may hold credentials in remote URLs: sensitive even for reading.
    assert!(g.resolve(".git/config", Access::Read).unwrap().sensitive);
    assert!(!g.resolve(".git/HEAD", Access::Read).unwrap().sensitive);
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_sensitive_file_is_sensitive() {
    use std::os::unix::fs::symlink;
    let (t, g) = guard_with_files();
    symlink(t.join("proj/.env"), t.join("proj/innocent.txt")).unwrap();
    let r = g.resolve("innocent.txt", Access::Read).unwrap();
    assert!(r.sensitive, "{r:?}");
    assert_eq!(r.relative, ".env");
}

#[test]
fn sensitive_files_are_recognised() {
    let (_t, g) = guard_with_files();
    assert!(g.resolve(".env", Access::Read).unwrap().sensitive);
    assert!(!g.resolve(".env.example", Access::Read).unwrap().sensitive);
    assert!(g.is_sensitive("config/production.env"));
    assert!(g.is_sensitive("~/.ssh/id_rsa"));
    assert!(g.is_sensitive("deploy/prod.tfvars"));
    assert!(!g.is_sensitive("src/environment.rs"));
    assert!(is_sensitive(".git/config") && !is_sensitive(".gitignore"));
}

#[test]
fn grants_can_only_be_tightened_from_the_cloud() {
    let mut p = Policy::default();
    assert_eq!(p.mode(Capability::GitPublish), GrantMode::Ask);
    assert_eq!(
        p.tighten(Capability::GitPublish, GrantMode::Allow),
        TightenOutcome::IgnoredWidening { current: GrantMode::Ask, requested: GrantMode::Allow }
    );
    assert_eq!(p.mode(Capability::GitPublish), GrantMode::Ask);
    assert!(matches!(p.tighten(Capability::ExecuteCommands, GrantMode::Ask), TightenOutcome::Applied { .. }));
    assert!(matches!(p.tighten(Capability::ExecuteCommands, GrantMode::Deny), TightenOutcome::Applied { .. }));
    assert_eq!(p.mode(Capability::ExecuteCommands), GrantMode::Deny);
    // Deny cannot be relaxed to Ask or Allow remotely.
    for m in [GrantMode::Ask, GrantMode::Allow] {
        assert!(matches!(p.tighten(Capability::ExecuteCommands, m), TightenOutcome::IgnoredWidening { .. }));
    }
    assert_eq!(p.mode(Capability::ExecuteCommands), GrantMode::Deny);
    // Only local code can widen.
    p.set_local(Capability::ExecuteCommands, GrantMode::Allow, LocalAuthority::assert_local());
    assert_eq!(p.mode(Capability::ExecuteCommands), GrantMode::Allow);
}

#[test]
fn authorised_roots_are_local_only_persistent_and_never_too_broad() {
    let t = tmp();
    let dev = DevDir::open(t.join("home")).unwrap();
    let local = LocalAuthority::assert_local();
    let mut roots = AuthorizedRoots::load(&dev).unwrap();
    assert!(roots.is_empty());

    let code = t.join("code");
    std::fs::create_dir_all(code.join("app")).unwrap();
    let canonical = roots.add_local(&code, local).unwrap();
    assert_eq!(canonical, code);
    assert!(roots.contains(&code.join("app")));
    assert!(roots.contains(&code));
    assert!(!roots.contains(&t.path));
    assert!(!roots.contains(&t.join("code-other")));

    // Persisted for the next start.
    let reloaded = AuthorizedRoots::load(&dev).unwrap();
    assert_eq!(reloaded.roots(), roots.roots());

    // The filesystem root and top-level folders are refused; so are non-folders.
    assert!(matches!(roots.add_local(std::path::Path::new("/"), local), Err(RootError::TooBroad(_))));
    assert!(matches!(roots.add_local(&t.join("nope"), local), Err(RootError::NotADirectory(_))));

    assert!(roots.remove_local(&code, local).unwrap());
    assert!(!roots.contains(&code));
    assert!(AuthorizedRoots::load(&dev).unwrap().is_empty());
}

#[test]
fn devdir_layout_permissions_and_atomic_json() {
    let t = tmp();
    let dev = DevDir::open(t.join("agent")).unwrap();
    for d in ["tasks", "logs", "tmp", "locks", "outbox", "projects", "index"] {
        assert!(dev.root().join(d).is_dir(), "{d}");
    }
    dev.save_credentials(&chalk_agent::devdir::Credentials {
        device_id: "dev_1".into(),
        token: "secret-token".into(),
        username: Some("me".into()),
        server_url: "https://chalk.example".into(),
    })
    .unwrap();
    assert_eq!(dev.load_credentials().unwrap().unwrap().token, "secret-token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dev.credentials_path()), 0o600);
        assert_eq!(mode(dev.root()), 0o700);
        assert_eq!(mode(&dev.locks_dir()), 0o700);
    }
    // Overwrite atomically, leaving no temporary files behind.
    for i in 0..5 {
        dev.write_json_atomic(&dev.root().join("x.json"), &serde_json::json!({ "n": i })).unwrap();
    }
    let v: serde_json::Value = dev.read_json(&dev.root().join("x.json")).unwrap().unwrap();
    assert_eq!(v["n"], 4);
    let leftovers: Vec<_> = std::fs::read_dir(dev.root())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty());
    assert!(dev.read_json::<serde_json::Value>(&dev.root().join("missing.json")).unwrap().is_none());
    // Task directories reject ids that could escape.
    assert!(dev.task_dir("../evil").is_err());
    assert!(dev.task_dir("task_01").unwrap().is_dir());
    assert!(dev.index_dir("prj_abc").unwrap().is_dir());
    // Config keeps unknown keys.
    std::fs::write(dev.config_path(), r#"{"serverUrl":"https://x","futureSetting":{"a":1}}"#).unwrap();
    let cfg = dev.load_config().unwrap();
    dev.save_config(&cfg).unwrap();
    let raw = std::fs::read_to_string(dev.config_path()).unwrap();
    assert!(raw.contains("futureSetting") && raw.contains("https://x"));
}
