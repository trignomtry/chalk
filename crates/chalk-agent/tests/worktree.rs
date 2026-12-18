//! Worktrees: a task sees the person's uncommitted work, edits a separate copy, and its changes are
//! applied back without losing the person's own edits.

use chalk_agent::worktree::Worktree;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[tokio::test]
async fn a_worktree_copies_uncommitted_work_and_applies_its_own_changes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    git(repo, &["init", "-q"]);
    std::fs::write(repo.join("app.txt"), "one\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "base\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", "base"]);

    // The person is halfway through an edit and has a new file.
    std::fs::write(repo.join("app.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("draft.txt"), "uncommitted draft\n").unwrap();

    let wt = Worktree::create(repo, "tsk_0123456789abcdef").await.unwrap();
    assert_eq!(std::fs::read_to_string(wt.path.join("app.txt")).unwrap(), "one\ntwo\n");
    assert_eq!(std::fs::read_to_string(wt.path.join("draft.txt")).unwrap(), "uncommitted draft\n");

    // The task edits the project (on top of the person's work) and adds a file.
    std::fs::write(wt.path.join("app.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(wt.path.join("new.txt"), "from the task\n").unwrap();

    let patch = wt.patch().await.unwrap();
    assert!(!patch.is_empty());
    let result = chalk_agent::worktree::apply_patch(repo, &patch).await.unwrap();
    assert!(result.applied, "{result:?}");
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "one\ntwo\nthree\n");
    assert_eq!(std::fs::read_to_string(repo.join("new.txt")).unwrap(), "from the task\n");
    assert_eq!(std::fs::read_to_string(repo.join("draft.txt")).unwrap(), "uncommitted draft\n", "the person's file is untouched");

    // `.chalk-worktrees` never shows up in the person's git status.
    let status = Command::new("git").args(["status", "--porcelain"]).current_dir(repo).output().unwrap();
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(!text.contains(".chalk-worktrees"), "{text}");
    assert!(text.contains("app.txt") && text.contains("new.txt"));

    wt.remove().await;
    assert!(!wt.path.exists());
}

#[tokio::test]
async fn ignored_build_caches_are_shared_from_the_main_project_and_stay_out_of_the_patch() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    git(repo, &["init", "-q"]);
    std::fs::write(repo.join(".gitignore"), "target/\napp/node_modules/\n").unwrap();
    std::fs::write(repo.join("app.txt"), "one\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", "base"]);
    std::fs::create_dir_all(repo.join("target/debug")).unwrap();
    std::fs::write(repo.join("target/debug/cached.bin"), "prebuilt\n").unwrap();
    std::fs::create_dir_all(repo.join("app/node_modules/pkg")).unwrap();
    std::fs::write(repo.join("app/node_modules/pkg/index.js"), "module.exports = 1\n").unwrap();

    let wt = Worktree::create(repo, "tsk_abcdef0123456789").await.unwrap();
    for rel in ["target", "app/node_modules"] {
        let meta = std::fs::symlink_metadata(wt.path.join(rel)).unwrap();
        assert!(meta.file_type().is_symlink(), "{rel} should be linked to the main project's cache");
    }
    assert_eq!(std::fs::read_to_string(wt.path.join("target/debug/cached.bin")).unwrap(), "prebuilt\n");
    assert_eq!(std::fs::read_to_string(wt.path.join("app/node_modules/pkg/index.js")).unwrap(), "module.exports = 1\n");
    // The caches are ignored, so they never show up as the task's changes.
    assert!(wt.patch().await.unwrap().is_empty());
    wt.remove().await;
}
