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
