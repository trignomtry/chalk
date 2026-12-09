//! Guarded reads and writes: the person's concurrent edits are never silently overwritten.

mod common;

use chalk_agent::edit::{EditError, EditLimits, Expect, file_version, guarded_delete, guarded_write, guarded_write_with, read_file, read_file_with};
use chalk_agent::policy::{PathError, PathGuard};
use common::*;

fn project() -> (Tmp, PathGuard) {
    let t = tmp();
    let root = t.join("proj");
    write(&root, "src/main.rs", "fn main() {}\n");
    write(&root, ".env", "SECRET=1\n");
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    std::fs::write(root.join("logo.png"), [0x89u8, b'P', b'N', b'G', 0, 1, 2]).unwrap();
    std::fs::write(root.join("latin1.txt"), [b'c', b'a', b'f', 0xe9]).unwrap();
    let g = PathGuard::new(&root).unwrap();
    (t, g)
}

fn leftovers(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("chalk-tmp"))
        .collect()
}

#[test]
fn read_returns_text_and_a_version() {
    let (_t, g) = project();
    let f = read_file(&g, "src/main.rs").unwrap();
    assert_eq!(f.text, "fn main() {}\n");
    assert_eq!(f.relative, "src/main.rs");
    assert_eq!(f.version, chalk_agent::util::sha256_hex(b"fn main() {}\n"));
    assert_eq!(file_version(&g, "src/main.rs").unwrap().as_deref(), Some(f.version.as_str()));
    assert_eq!(file_version(&g, "src/nope.rs").unwrap(), None);
}

#[test]
fn read_refuses_with_clear_reasons() {
    let (t, g) = project();
    assert!(matches!(read_file(&g, ".env"), Err(EditError::Sensitive { .. })));
    assert!(matches!(file_version(&g, ".env"), Err(EditError::Sensitive { .. })));
    assert!(matches!(read_file(&g, "logo.png"), Err(EditError::Binary { .. })));
    assert!(matches!(read_file(&g, "latin1.txt"), Err(EditError::NotUtf8 { .. })));
    assert!(matches!(read_file(&g, "missing.rs"), Err(EditError::NotFound { .. })));
    assert!(matches!(read_file(&g, "src"), Err(EditError::NotAFile { .. })));
    assert!(matches!(read_file(&g, "../outside"), Err(EditError::Path(PathError::OutsideProject { .. }))));
    write(&t.join("proj"), "big.txt", &"x".repeat(5000));
    let small = EditLimits { max_read_bytes: 1000, ..EditLimits::default() };
    match read_file_with(&g, "big.txt", &small) {
        Err(e @ EditError::TooLarge { .. }) => assert!(e.to_string().contains("5000"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(read_file(&g, "big.txt").is_ok());
    // Every refusal message is readable.
    for e in [read_file(&g, ".env").unwrap_err(), read_file(&g, "logo.png").unwrap_err()] {
        assert!(e.to_string().contains("'"), "{e}");
    }
}

#[test]
fn writes_create_and_update_files_atomically() {
    let (t, g) = project();
    let root = t.join("proj");
    // New file in new directories.
    let r = guarded_write(&g, "src/new/deep/mod.rs", Expect::Absent, b"pub mod x;\n").unwrap();
    assert!(r.created);
    assert_eq!(read(&root, "src/new/deep/mod.rs"), "pub mod x;\n");
    assert_eq!(r.version, chalk_agent::util::sha256_hex(b"pub mod x;\n"));
    // Update with the version we read.
    let f = read_file(&g, "src/main.rs").unwrap();
    let r = guarded_write(&g, "src/main.rs", Expect::Version(f.version.clone()), b"fn main() { run(); }\n").unwrap();
    assert!(!r.created);
    assert_eq!(read(&root, "src/main.rs"), "fn main() { run(); }\n");
    assert_eq!(read_file(&g, "src/main.rs").unwrap().version, r.version);
    // A chain of edits using each receipt's version works.
    let r2 = guarded_write(&g, "src/main.rs", Expect::Version(r.version), b"// third\n").unwrap();
    assert_eq!(read(&root, "src/main.rs"), "// third\n");
    assert_ne!(r2.version, f.version);
    assert!(leftovers(&root.join("src")).is_empty() && leftovers(&root).is_empty());
}

#[cfg(unix)]
#[test]
fn file_mode_is_preserved() {
    use std::os::unix::fs::PermissionsExt;
    let (t, g) = project();
    let root = t.join("proj");
    write(&root, "run.sh", "#!/bin/sh\necho hi\n");
    std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let f = read_file(&g, "run.sh").unwrap();
    guarded_write(&g, "run.sh", Expect::Version(f.version), b"#!/bin/sh\necho changed\n").unwrap();
    let mode = std::fs::metadata(root.join("run.sh")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
}

#[test]
fn a_file_changed_between_read_and_write_is_not_overwritten() {
    let (t, g) = project();
    let root = t.join("proj");
    let seen = read_file(&g, "src/main.rs").unwrap();
    // The person saves the file in their editor after the agent read it.
    write(&root, "src/main.rs", "fn main() { /* the person's own edit */ }\n");
    let err = guarded_write(&g, "src/main.rs", Expect::Version(seen.version.clone()), b"fn main() { /* agent */ }\n").unwrap_err();
    match &err {
        EditError::Changed { path, expected, actual } => {
            assert_eq!(path, "src/main.rs");
            assert_eq!(expected, &seen.version);
            assert_eq!(actual.as_deref(), Some(chalk_agent::util::sha256_hex(b"fn main() { /* the person's own edit */ }\n").as_str()));
        }
        other => panic!("{other:?}"),
    }
    assert!(err.to_string().contains("Read it again"), "{err}");
    assert_eq!(read(&root, "src/main.rs"), "fn main() { /* the person's own edit */ }\n", "their work is untouched");
    assert!(leftovers(&root.join("src")).is_empty(), "no temporary file left behind");
    // After re-reading, the edit can be redone on top of their version.
    let again = read_file(&g, "src/main.rs").unwrap();
    guarded_write(&g, "src/main.rs", Expect::Version(again.version), b"merged\n").unwrap();
    assert_eq!(read(&root, "src/main.rs"), "merged\n");
}

#[test]
fn deleted_or_appeared_files_are_changes_too() {
    let (t, g) = project();
    let root = t.join("proj");
    let seen = read_file(&g, "src/main.rs").unwrap();
    std::fs::remove_file(root.join("src/main.rs")).unwrap();
    match guarded_write(&g, "src/main.rs", Expect::Version(seen.version), b"x").unwrap_err() {
        EditError::Changed { actual, .. } => assert_eq!(actual, None),
        other => panic!("{other:?}"),
    }
    assert!(!root.join("src/main.rs").exists(), "a deleted file is not resurrected");
    // The file was expected to be new, but the person created it first.
    write(&root, "src/created.rs", "theirs\n");
    match guarded_write(&g, "src/created.rs", Expect::Absent, b"agent\n").unwrap_err() {
        EditError::Changed { actual, .. } => assert!(actual.is_some()),
        other => panic!("{other:?}"),
    }
    assert_eq!(read(&root, "src/created.rs"), "theirs\n");
    // Expect::Absent on an existing path is refused even when the content is identical.
    assert!(guarded_write(&g, "src/created.rs", Expect::Absent, b"theirs\n").is_err());
    assert!(leftovers(&root.join("src")).is_empty());
}

#[test]
fn writes_refuse_git_sensitive_escapes_and_oversize_content() {
    let (t, g) = project();
    let root = t.join("proj");
    assert!(matches!(guarded_write(&g, ".git/HEAD", Expect::Absent, b"x"), Err(EditError::Path(PathError::GitInternal { .. }))));
    assert!(matches!(guarded_write(&g, ".git/hooks/pre-commit", Expect::Absent, b"#!/bin/sh\nrm -rf ~\n"), Err(EditError::Path(PathError::GitInternal { .. }))));
    assert!(matches!(guarded_write(&g, ".env", Expect::Absent, b"x"), Err(EditError::Sensitive { .. })));
    assert!(matches!(guarded_write(&g, "config/prod.env", Expect::Absent, b"x"), Err(EditError::Sensitive { .. })));
    assert!(matches!(guarded_write(&g, "deploy/server.pem", Expect::Absent, b"x"), Err(EditError::Sensitive { .. })));
    assert!(matches!(guarded_write(&g, "../escape.txt", Expect::Absent, b"x"), Err(EditError::Path(PathError::OutsideProject { .. }))));
    assert!(matches!(guarded_write(&g, "/tmp/chalk-escape.txt", Expect::Absent, b"x"), Err(EditError::Path(_))));
    assert!(matches!(guarded_write(&g, "src", Expect::Version("x".into()), b"x"), Err(EditError::NotAFile { .. })));
    let small = EditLimits { max_write_bytes: 10, ..EditLimits::default() };
    assert!(matches!(guarded_write_with(&g, "big.txt", Expect::Absent, b"0123456789ab", &small), Err(EditError::TooLarge { .. })));
    assert_eq!(read(&root, ".env"), "SECRET=1\n");
    assert_eq!(read(&root, ".git/HEAD"), "ref: refs/heads/main\n");
    assert!(!t.join("escape.txt").exists());
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_be_used_to_write_outside_the_project() {
    use std::os::unix::fs::symlink;
    let (t, g) = project();
    let root = t.join("proj");
    write(&t.path, "outside.txt", "outside\n");
    symlink(t.join("outside.txt"), root.join("evil-link")).unwrap();
    symlink(&t.path, root.join("evil-dir")).unwrap();
    assert!(matches!(guarded_write(&g, "evil-link", Expect::Version("x".into()), b"pwn"), Err(EditError::Path(PathError::SymlinkEscape { .. }))));
    assert!(matches!(guarded_write(&g, "evil-dir/new.txt", Expect::Absent, b"pwn"), Err(EditError::Path(PathError::SymlinkEscape { .. }))));
    assert!(matches!(guarded_delete(&g, "evil-link", "x"), Err(EditError::Path(PathError::SymlinkEscape { .. }))));
    assert_eq!(std::fs::read_to_string(t.join("outside.txt")).unwrap(), "outside\n");
    assert!(!t.join("new.txt").exists());
    // A link that stays inside is written through to its target; the link itself survives.
    symlink(root.join("src/main.rs"), root.join("alias.rs")).unwrap();
    let f = read_file(&g, "alias.rs").unwrap();
    guarded_write(&g, "alias.rs", Expect::Version(f.version), b"// via alias\n").unwrap();
    assert!(std::fs::symlink_metadata(root.join("alias.rs")).unwrap().file_type().is_symlink());
    assert_eq!(read(&root, "src/main.rs"), "// via alias\n");
}

#[test]
fn guarded_delete_checks_the_version_too() {
    let (t, g) = project();
    let root = t.join("proj");
    write(&root, "scratch.txt", "temp\n");
    let seen = read_file(&g, "scratch.txt").unwrap();
    write(&root, "scratch.txt", "temp, but the person kept working on it\n");
    assert!(matches!(guarded_delete(&g, "scratch.txt", &seen.version), Err(EditError::Changed { .. })));
    assert!(root.join("scratch.txt").exists());
    let now = read_file(&g, "scratch.txt").unwrap();
    guarded_delete(&g, "scratch.txt", &now.version).unwrap();
    assert!(!root.join("scratch.txt").exists());
    assert!(matches!(guarded_delete(&g, "scratch.txt", &now.version), Err(EditError::NotFound { .. })));
    assert!(matches!(guarded_delete(&g, "src", "x"), Err(EditError::NotAFile { .. })));
    assert!(matches!(guarded_delete(&g, ".env", "x"), Err(EditError::Sensitive { .. })));
    assert!(matches!(guarded_delete(&g, ".git/HEAD", "x"), Err(EditError::Path(PathError::GitInternal { .. }))));
    assert!(root.join(".env").exists() && root.join(".git/HEAD").exists());
}
