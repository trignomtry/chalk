//! The read-only git wrappers against real repositories.

mod common;

use chalk_agent::git::{self, ChangeClass};
use chalk_protocol::ChangeKind;
use common::*;

#[tokio::test]
async fn basics_branch_head_toplevel_and_root_commits() {
    let r = init_repo();
    assert!(git::is_repo(&r.path).await);
    assert!(git::is_repo(&r.path.join("src")).await);
    assert_eq!(git::toplevel(&r.path.join("src")).await.unwrap(), r.path);
    assert_eq!(git::branch(&r.path).await.unwrap().as_deref(), Some("main"));
    let head = git::head(&r.path).await.unwrap().unwrap();
    assert_eq!(head, git(&r.path, &["rev-parse", "HEAD"]));
    let roots = git::root_commits(&r.path).await.unwrap();
    assert_eq!(roots, vec![head.clone()]);

    // More commits do not change the root; a detached HEAD has no branch.
    write(&r.path, "a.txt", "a");
    let second = commit_all(&r.path, "second");
    assert_eq!(git::root_commits(&r.path).await.unwrap(), roots);
    git(&r.path, &["checkout", "-q", &second]);
    assert_eq!(git::branch(&r.path).await.unwrap(), None);
    let st = git::status(&r.path).await.unwrap();
    assert!(st.detached && st.branch.is_none());
    assert_eq!(st.head.as_deref(), Some(second.as_str()));

    let plain = tmp();
    assert!(!git::is_repo(&plain.path).await);
    assert!(matches!(git::status(&plain.path).await, Err(git::GitError::NotARepo(_))));
}

#[tokio::test]
async fn repository_without_commits_is_handled() {
    let t = tmp();
    git(&t.path, &["init", "-q", "-b", "trunk"]);
    assert!(git::is_repo(&t.path).await);
    assert_eq!(git::head(&t.path).await.unwrap(), None);
    assert_eq!(git::branch(&t.path).await.unwrap().as_deref(), Some("trunk"));
    assert!(git::root_commits(&t.path).await.unwrap().is_empty());
    write(&t.path, "new.txt", "hello\nworld\n");
    let st = git::status(&t.path).await.unwrap();
    assert_eq!(st.head, None);
    assert_eq!(st.branch.as_deref(), Some("trunk"));
    assert_eq!(st.changed.len(), 1);
    // Diffs against the empty tree still work.
    let files = git::diff_files(&t.path, None, &[]).await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].kind, files[0].additions), (ChangeKind::Added, 2));
}

#[tokio::test]
async fn status_lists_every_kind_of_change() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b + 1\n}\n"); // modified, unstaged
    write(&r.path, "staged.txt", "new\n");
    git(&r.path, &["add", "staged.txt"]); // added, staged
    git(&r.path, &["rm", "-q", "README.md"]); // deleted, staged
    write(&r.path, "untracked/deep/file.txt", "x\n"); // untracked, nested
    write(&r.path, "target/ignored.txt", "ignored\n"); // ignored: not listed
    let st = git::status(&r.path).await.unwrap();
    let by = |p: &str| st.changed.iter().find(|c| c.path == p).unwrap_or_else(|| panic!("{p} missing in {:?}", st.changed));
    assert_eq!(by("src/lib.rs").class, ChangeClass::Modified);
    assert_eq!(by("src/lib.rs").xy(), ".M");
    assert_eq!(by("staged.txt").class, ChangeClass::Added);
    assert_eq!(by("README.md").class, ChangeClass::Deleted);
    assert_eq!(by("untracked/deep/file.txt").class, ChangeClass::Untracked);
    assert!(st.changed.iter().all(|c| !c.path.starts_with("target/")));
    assert!(st.dirty());
    assert_eq!(st.changed.len(), 4);
}

#[tokio::test]
async fn status_fingerprint_notices_edits_to_already_dirty_files() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn a() {}\n");
    let before = git::status(&r.path).await.unwrap();
    let h1 = before.fingerprint(&r.path);
    assert_eq!(h1, git::status(&r.path).await.unwrap().fingerprint(&r.path));
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    write(&r.path, "src/lib.rs", "pub fn a() {}\npub fn b() {}\n");
    let h2 = git::status(&r.path).await.unwrap().fingerprint(&r.path);
    assert_ne!(h1, h2, "same porcelain code, different file");
}

#[tokio::test]
async fn ahead_behind_with_an_upstream() {
    let r = init_repo();
    let remote = tmp();
    git(&remote.path, &["init", "-q", "--bare", "-b", "main"]);
    git(&r.path, &["remote", "add", "origin", remote.path.to_str().unwrap()]);
    git(&r.path, &["push", "-q", "-u", "origin", "main"]);
    write(&r.path, "x.txt", "x");
    commit_all(&r.path, "local only");
    let st = git::status(&r.path).await.unwrap();
    assert_eq!(st.upstream.as_deref(), Some("origin/main"));
    assert_eq!((st.ahead, st.behind), (Some(1), Some(0)));
}

#[tokio::test]
async fn remote_urls_are_normalised_and_credentials_stripped() {
    let r = init_repo();
    assert_eq!(git::remote_url(&r.path).await.unwrap(), None);
    git(&r.path, &["remote", "add", "origin", "https://x-access-token:ghp_SECRET@github.com/acme/widgets.git"]);
    let url = git::remote_url(&r.path).await.unwrap().unwrap();
    assert_eq!(url, "https://github.com/acme/widgets");
    assert!(!url.contains("SECRET"));
    git(&r.path, &["remote", "set-url", "origin", "git@github.com:acme/widgets.git"]);
    assert_eq!(git::remote_url(&r.path).await.unwrap().unwrap(), "https://github.com/acme/widgets");

    // The first remote is used when there is no `origin`.
    let r2 = init_repo();
    git(&r2.path, &["remote", "add", "upstream", "ssh://git@gitlab.com/g/p.git"]);
    assert_eq!(git::remote_url(&r2.path).await.unwrap().unwrap(), "https://gitlab.com/g/p");

    let info = git::git_info(&r.path).await.unwrap();
    assert_eq!(info.remote.as_deref(), Some("https://github.com/acme/widgets"));
    assert_eq!(info.root_commits.len(), 1);
    assert_eq!(info.branch.as_deref(), Some("main"));
    assert!(!info.dirty);
}

#[tokio::test]
async fn numstat_and_patch_include_untracked_files_as_additions() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\npub fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n");
    write(&r.path, "notes.txt", "one\ntwo\nthree\n");
    std::fs::write(r.path.join("logo.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();
    git(&r.path, &["rm", "-q", "README.md"]);

    let files = git::diff_files(&r.path, None, &[]).await.unwrap();
    let f = |p: &str| files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p}: {files:?}"));
    assert_eq!((f("src/lib.rs").kind, f("src/lib.rs").additions, f("src/lib.rs").deletions), (ChangeKind::Modified, 3, 0));
    assert_eq!((f("notes.txt").kind, f("notes.txt").additions), (ChangeKind::Added, 3));
    assert_eq!(f("README.md").kind, ChangeKind::Deleted);
    assert!(f("logo.bin").binary);

    let patch = git::diff_patch(&r.path, None, &[], 100_000).await.unwrap();
    assert!(!patch.truncated, "{:?}", patch.omitted_paths);
    assert!(patch.text.contains("diff --git a/src/lib.rs b/src/lib.rs"));
    assert!(patch.text.contains("+pub fn sub"));
    assert!(patch.text.contains("diff --git a/notes.txt b/notes.txt"), "{}", patch.text);
    assert!(patch.text.contains("new file mode"));
    assert!(patch.text.contains("+three"));
    assert!(patch.text.contains("-# project") || patch.text.contains("deleted file mode"));

    // Binary files appear as a one-line "differ" note (no blob data is ever dumped).
    assert!(patch.text.contains("Binary files"));
    // The text part applies cleanly to a pristine checkout of the original commit.
    let text_only: Vec<String> = ["src/lib.rs", "notes.txt", "README.md"].iter().map(|s| s.to_string()).collect();
    let patch = git::diff_patch(&r.path, None, &text_only, 100_000).await.unwrap();
    let clone = tmp();
    git(&clone.path, &["clone", "-q", r.path.to_str().unwrap(), "copy"]);
    let copy = clone.join("copy");
    std::fs::write(clone.join("task.patch"), &patch.text).unwrap();
    let out = git_output(&copy, &["apply", "--check", clone.join("task.patch").to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[tokio::test]
async fn patch_never_contains_sensitive_files_even_when_asked() {
    let r = init_repo();
    write(&r.path, ".env", "DATABASE_PASSWORD=hunter2\n");
    write(&r.path, "deploy/key.pem", "-----BEGIN PRIVATE KEY-----\nabc\n");
    write(&r.path, "src/app.rs", "pub fn app() {}\n");
    // Asking explicitly for sensitive paths does not leak them.
    let asked = vec![".env".to_string(), "deploy/key.pem".to_string(), "src/app.rs".to_string()];
    let patch = git::diff_patch(&r.path, None, &asked, 100_000).await.unwrap();
    assert!(patch.text.contains("src/app.rs"));
    assert!(!patch.text.contains("hunter2") && !patch.text.contains("PRIVATE KEY"), "{}", patch.text);
    assert!(patch.omitted_paths.contains(&".env".to_string()));
    assert!(patch.omitted_paths.contains(&"deploy/key.pem".to_string()));
    // And the default (everything changed) is filtered the same way.
    let all = git::diff_patch(&r.path, None, &[], 100_000).await.unwrap();
    assert!(!all.text.contains("hunter2"));
    assert!(all.omitted_paths.contains(&".env".to_string()));
    // Tracked and modified later: still filtered.
    git(&r.path, &["add", "-f", ".env"]);
    git(&r.path, &["commit", "-q", "-m", "oops tracked env"]);
    write(&r.path, ".env", "DATABASE_PASSWORD=hunter3\n");
    let again = git::diff_patch(&r.path, None, &[], 100_000).await.unwrap();
    assert!(!again.text.contains("hunter"), "{}", again.text);
}

#[tokio::test]
async fn patch_is_cut_at_file_boundaries_when_too_large() {
    let r = init_repo();
    for i in 0..5 {
        write(&r.path, &format!("big{i}.txt"), &"line of text\n".repeat(400));
    }
    let patch = git::diff_patch(&r.path, None, &[], 12_000).await.unwrap();
    assert!(patch.truncated);
    assert!(patch.text.len() <= 12_000);
    assert!(!patch.omitted_paths.is_empty());
    // Every included file is complete: each header is followed by its whole hunk.
    for chunk in patch.text.split("diff --git ").filter(|c| !c.is_empty()) {
        assert_eq!(chunk.matches("\n+line of text").count(), 400, "{}", &chunk[..80.min(chunk.len())]);
    }
    let included = patch.text.matches("diff --git ").count();
    assert_eq!(included + patch.omitted_paths.len(), 5);
}

#[tokio::test]
async fn read_only_calls_never_change_the_repository() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn changed() {}\n");
    write(&r.path, "new.txt", "new\n");
    let _ = git(&r.path, &["--no-optional-locks", "status"]); // settle anything git itself refreshes
    let before = git_state_fingerprint(&r.path);
    let tree_before = (read(&r.path, "src/lib.rs"), read(&r.path, "new.txt"));
    for _ in 0..3 {
        git::status(&r.path).await.unwrap();
        git::head(&r.path).await.unwrap();
        git::branch(&r.path).await.unwrap();
        git::root_commits(&r.path).await.unwrap();
        git::remote_url(&r.path).await.unwrap();
        git::diff_files(&r.path, None, &[]).await.unwrap();
        git::diff_patch(&r.path, None, &[], 50_000).await.unwrap();
        git::list_files(&r.path).await.unwrap();
    }
    assert_eq!(git_state_fingerprint(&r.path), before);
    assert_eq!((read(&r.path, "src/lib.rs"), read(&r.path, "new.txt")), tree_before);
    assert!(!r.path.join(".git/index.lock").exists());
}

#[tokio::test]
async fn paths_with_glob_characters_are_literal_and_quotes_in_names_survive() {
    let r = init_repo();
    write(&r.path, "weird [name] *.txt", "x\n");
    write(&r.path, "plain.txt", "y\n");
    let patch = git::diff_patch(&r.path, None, &["weird [name] *.txt".to_string()], 50_000).await.unwrap();
    assert!(patch.text.contains("weird [name] *.txt"));
    assert!(!patch.text.contains("plain.txt"), "pathspec magic must not expand: {}", patch.text);
    let listed = git::untracked_files(&r.path, &["*.txt".to_string()]).await.unwrap();
    assert!(listed.is_empty(), "'*.txt' is a literal file name, not a glob: {listed:?}");
}

#[tokio::test]
async fn is_ancestor_and_committed_changes() {
    let r = init_repo();
    let first = git::head(&r.path).await.unwrap().unwrap();
    write(&r.path, "a.txt", "a\n");
    git(&r.path, &["rm", "-q", "README.md"]);
    let second = commit_all(&r.path, "second");
    assert!(git::is_ancestor(&r.path, &first, &second).await.unwrap());
    assert!(!git::is_ancestor(&r.path, &second, &first).await.unwrap());
    let changes = git::committed_changes(&r.path, &first, &second).await.unwrap();
    assert!(changes.iter().any(|c| c.path == "a.txt" && c.status == 'A'));
    assert!(changes.iter().any(|c| c.path == "README.md" && c.status == 'D'));
    assert!(git::commit_exists(&r.path, &first).await);
    assert!(!git::commit_exists(&r.path, "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef").await);
    assert!(!git::commit_exists(&r.path, "--help").await);
}
