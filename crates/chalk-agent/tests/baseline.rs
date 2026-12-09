//! Baselines and the change monitor against real repositories.

mod common;

use chalk_agent::baseline::{Baseline, ChangeMonitor, ExternalSignal, ReportOptions};
use chalk_protocol::ChangeKind;
use common::*;

fn s(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

async fn report(b: &Baseline) -> chalk_agent::baseline::AfterReport {
    b.report_after(&ReportOptions::default()).await.unwrap()
}

#[tokio::test]
async fn baseline_records_branch_head_and_prior_dirty_files_with_hashes() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn mine() {}\n"); // the person's uncommitted edit
    write(&r.path, "notes.txt", "my scratch notes\n"); // untracked
    let head = git(&r.path, &["rev-parse", "HEAD"]);
    let b = Baseline::capture(&r.path).await.unwrap();
    assert_eq!(b.branch(), Some("main"));
    assert_eq!(b.head(), Some(head.as_str()));
    assert_eq!(b.dirty_count(), 2);
    assert!(b.had_prior_changes("src/lib.rs") && b.had_prior_changes("notes.txt") && !b.had_prior_changes("src/main.rs"));
    let fp = &b.snapshot.files["notes.txt"].fingerprint;
    assert_eq!(fp, &format!("sha256:{}", chalk_agent::util::sha256_hex(b"my scratch notes\n")));
    // It survives a restart.
    let t = tmp();
    let d = dev(&t);
    b.save(&d, "task_1").unwrap();
    assert_eq!(Baseline::load(&d, "task_1").unwrap().unwrap(), b);
    assert!(Baseline::load(&d, "task_none").unwrap().is_none());
}

#[tokio::test]
async fn a_task_on_top_of_uncommitted_work_preserves_it_and_marks_it() {
    let r = init_repo();
    // The person's own, unfinished work.
    write(&r.path, "src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n// person: half-finished idea\n");
    write(&r.path, "notes.txt", "do not lose me\n");
    write(&r.path, "src/other.rs", "// also mine\n");
    let b = Baseline::capture(&r.path).await.unwrap();

    // The task: edits main.rs, builds on the person's lib.rs edit, adds a file, and touches .env.
    write(&r.path, "src/main.rs", "fn main() {\n    println!(\"task was here\");\n}\n");
    write(&r.path, "src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n// person: half-finished idea\npub fn sub(a: i32, b: i32) -> i32 {\n    a - b\n}\n");
    write(&r.path, "src/new.rs", "pub fn new_thing() {}\n");
    write(&r.path, ".env", "API_KEY=top-secret-value\n");

    let rep = report(&b).await;
    let by = |p: &str| rep.changed_files.iter().find(|c| c.path == p).unwrap_or_else(|| panic!("{p} not in {:?}", rep.changed_files));
    assert!(!by("src/main.rs").had_prior_changes && by("src/main.rs").kind == ChangeKind::Modified);
    assert!(by("src/lib.rs").had_prior_changes, "built on top of the person's edit");
    assert_eq!(by("src/lib.rs").additions, 4, "diff against the base commit includes the person's line: 1 + 3");
    assert!(!by("src/new.rs").had_prior_changes && by("src/new.rs").kind == ChangeKind::Added);
    let env = by(".env");
    assert!(env.redacted && env.additions == 0 && env.deletions == 0);
    // Files the task never touched are the person's own, listed separately and not as changes.
    assert!(rep.changed_files.iter().all(|c| c.path != "notes.txt" && c.path != "src/other.rs"));
    assert_eq!(rep.untouched_prior_changes, s(&["notes.txt", "src/other.rs"]));
    assert!(!rep.branch_changed && !rep.head_moved && !rep.history_diverged);

    // The sanitised patch: no secrets, redacted file listed as omitted.
    let patch = rep.patch.unwrap();
    assert!(patch.patch.contains("task was here") && patch.patch.contains("+pub fn sub"));
    assert!(!patch.patch.contains("top-secret-value") && !patch.patch.contains("API_KEY"), "{}", patch.patch);
    assert!(patch.omitted_paths.contains(&".env".to_string()));
    assert!(!patch.patch.contains("do not lose me"), "files the task did not touch are not in the patch");

    // Nothing was reset, stashed, cleaned or overwritten by reporting.
    assert_eq!(read(&r.path, "notes.txt"), "do not lose me\n");
    assert_eq!(read(&r.path, "src/other.rs"), "// also mine\n");
    assert!(read(&r.path, "src/lib.rs").contains("half-finished idea"));
    assert_eq!(git(&r.path, &["stash", "list"]), "");
}

#[tokio::test]
async fn reverted_or_committed_prior_work_is_reported_not_hidden() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn mine() {}\n");
    write(&r.path, "wip.txt", "wip\n");
    let b = Baseline::capture(&r.path).await.unwrap();
    // Somebody reverts one prior edit and the task commits the other file.
    git(&r.path, &["checkout", "--", "src/lib.rs"]);
    let new_head = commit_all(&r.path, "task commit");
    let rep = report(&b).await;
    assert!(rep.head_moved && !rep.history_diverged);
    assert_eq!(rep.head_after.as_deref(), Some(new_head.as_str()));
    let by = |p: &str| rep.changed_files.iter().find(|c| c.path == p).unwrap_or_else(|| panic!("{p} missing: {:?}", rep.changed_files));
    assert!(by("src/lib.rs").had_prior_changes, "the person's edit vanished: say so");
    assert!(by("wip.txt").had_prior_changes && by("wip.txt").kind == ChangeKind::Added, "committed prior work is attributed, not swallowed");
    assert!(rep.notes.iter().any(|n| n.contains("clean now")), "{:?}", rep.notes);
    assert!(rep.notes.iter().any(|n| n.contains("New commits")));
}

#[tokio::test]
async fn commits_during_a_task_are_listed_and_patched() {
    let r = init_repo();
    let b = Baseline::capture(&r.path).await.unwrap();
    write(&r.path, "feature.rs", "pub fn feature() {}\n");
    commit_all(&r.path, "add feature");
    write(&r.path, "src/main.rs", "fn main() { feature(); }\n"); // plus an uncommitted change
    let rep = report(&b).await;
    assert!(rep.head_moved && !rep.history_diverged && !rep.branch_changed);
    let paths: Vec<&str> = rep.changed_files.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, vec!["feature.rs", "src/main.rs"]);
    let patch = rep.patch.unwrap().patch;
    assert!(patch.contains("+pub fn feature") && patch.contains("feature();"), "{patch}");
    assert_eq!(rep.head_before.as_deref(), b.head());
}

#[tokio::test]
async fn branch_switches_and_resets_are_reported_honestly() {
    let r = init_repo();
    git(&r.path, &["branch", "other"]);
    let b = Baseline::capture(&r.path).await.unwrap();
    git(&r.path, &["checkout", "-q", "other"]);
    let rep = report(&b).await;
    assert!(rep.branch_changed);
    assert_eq!((rep.branch_before.as_deref(), rep.branch_after.as_deref()), (Some("main"), Some("other")));
    assert!(rep.notes.iter().any(|n| n.contains("main") && n.contains("other")));
    git(&r.path, &["checkout", "-q", "main"]);

    // A history rewrite shows up as diverged, without pretending to list commits.
    write(&r.path, "later.txt", "x");
    commit_all(&r.path, "later");
    let b2 = Baseline::capture(&r.path).await.unwrap();
    git(&r.path, &["reset", "-q", "--hard", "HEAD~1"]);
    let rep = report(&b2).await;
    assert!(rep.head_moved && rep.history_diverged, "{rep:?}");
}

#[tokio::test]
async fn nothing_changed_means_an_empty_report() {
    let r = init_repo();
    write(&r.path, "wip.txt", "wip\n");
    let b = Baseline::capture(&r.path).await.unwrap();
    let rep = report(&b).await;
    assert!(rep.changed_files.is_empty() && rep.patch.is_none());
    assert_eq!(rep.untouched_prior_changes, s(&["wip.txt"]));
}

#[tokio::test]
async fn plain_folders_are_compared_by_content() {
    let t = tmp();
    write(&t.path, "a.txt", "a\n");
    write(&t.path, "b.txt", "b\n");
    write(&t.path, "node_modules/x/y.js", "ignored\n");
    let b = Baseline::capture(&t.path).await.unwrap();
    assert!(!b.snapshot.is_git);
    write(&t.path, "a.txt", "changed\n");
    std::fs::remove_file(t.join("b.txt")).unwrap();
    write(&t.path, "c.txt", "new\n");
    write(&t.path, ".env", "SECRET=1\n");
    write(&t.path, "node_modules/x/z.js", "ignored too\n");
    let rep = report(&b).await;
    let kinds: Vec<(&str, ChangeKind, bool)> = rep.changed_files.iter().map(|c| (c.path.as_str(), c.kind, c.redacted)).collect();
    assert_eq!(
        kinds,
        vec![(".env", ChangeKind::Added, true), ("a.txt", ChangeKind::Modified, false), ("b.txt", ChangeKind::Deleted, false), ("c.txt", ChangeKind::Added, false)]
    );
    assert!(rep.patch.is_none());
    assert!(rep.notes.iter().any(|n| n.contains("not a git repository")));
}

// ───────────────────────────── ChangeMonitor ─────────────────────────────

#[tokio::test]
async fn monitor_reports_a_branch_switch_once() {
    let r = init_repo();
    git(&r.path, &["branch", "feature"]);
    let b = Baseline::capture(&r.path).await.unwrap();
    let mut m = ChangeMonitor::new(&b, &s(&["src/"]));
    assert!(m.poll().await.unwrap().is_empty());
    git(&r.path, &["checkout", "-q", "feature"]);
    let sig = m.poll().await.unwrap();
    assert_eq!(sig, vec![ExternalSignal::BranchChanged { from: Some("main".into()), to: Some("feature".into()) }]);
    assert!(m.poll().await.unwrap().is_empty(), "each change is reported once");
    // Detaching HEAD is a branch change to "no branch".
    let head = git(&r.path, &["rev-parse", "HEAD"]);
    git(&r.path, &["checkout", "-q", &head]);
    assert_eq!(m.poll().await.unwrap(), vec![ExternalSignal::BranchChanged { from: Some("feature".into()), to: None }]);
}

#[tokio::test]
async fn monitor_distinguishes_runtime_approved_commits_from_other_head_moves() {
    let r = init_repo();
    let b = Baseline::capture(&r.path).await.unwrap();
    let mut m = ChangeMonitor::new(&b, &s(&["src/"]));
    // The runtime itself approves and makes a commit: expected.
    m.note_engine_edit("src/main.rs");
    write(&r.path, "src/main.rs", "fn main() { /* task */ }\n");
    let engine_head = commit_all(&r.path, "task commit");
    m.expect_head(&engine_head);
    assert!(m.poll().await.unwrap().is_empty());
    // Somebody else commits afterwards: HEAD moved without the task accounting for it.
    write(&r.path, "elsewhere.txt", "x");
    let their_head = commit_all(&r.path, "their commit");
    let sig = m.poll().await.unwrap();
    assert_eq!(sig, vec![ExternalSignal::HeadMoved { from: Some(engine_head), to: Some(their_head) }]);
}

#[tokio::test]
async fn monitor_classifies_changes_the_task_did_not_account_for() {
    let r = init_repo();
    write(&r.path, "docs/guide.md", "person's draft\n"); // already dirty at the start
    let b = Baseline::capture(&r.path).await.unwrap();
    let mut m = ChangeMonitor::new(&b, &s(&["src/"]));
    assert!(m.poll().await.unwrap().is_empty());

    // The task announces and makes its own edit: no signal.
    m.note_engine_edit("src/main.rs");
    write(&r.path, "src/main.rs", "fn main() { /* task */ }\n");
    assert!(m.poll().await.unwrap().is_empty());

    // Unannounced change inside the scope, a change outside the scope, and one of the person's prior files.
    write(&r.path, "src/surprise.rs", "// who wrote this?\n");
    write(&r.path, "README.md", "# changed outside the scope\n");
    write(&r.path, "docs/guide.md", "person's draft, edited again\n");
    let sig = m.poll().await.unwrap();
    assert!(sig.contains(&ExternalSignal::PriorDirtyFileChanged("docs/guide.md".into())), "{sig:?}");
    assert!(sig.contains(&ExternalSignal::ChangedOutsideScope(s(&["README.md"]))), "{sig:?}");
    assert!(sig.contains(&ExternalSignal::UnattributedChange(s(&["src/surprise.rs"]))), "{sig:?}");
    assert_eq!(sig.len(), 3, "{sig:?}");
    assert!(m.poll().await.unwrap().is_empty());

    // The engine edits a prior-dirty file after announcing it: built on top, not an external signal.
    m.note_engine_edit("docs/guide.md");
    write(&r.path, "docs/guide.md", "person's draft, plus the task's addition\n");
    assert!(m.poll().await.unwrap().is_empty());
    // Absolute paths are accepted for announcements.
    m.note_engine_edit(r.path.join("src/lib.rs").to_str().unwrap());
    write(&r.path, "src/lib.rs", "pub fn x() {}\n");
    assert!(m.poll().await.unwrap().is_empty());
    assert!(m.engine_paths().contains(&"src/lib.rs".to_string()));
    // The task's own undeclared edits can be listed at the end.
    m.note_engine_edit("Cargo.toml");
    assert_eq!(m.engine_edits_outside_scope(), s(&["Cargo.toml", "docs/guide.md"]));
}

#[tokio::test]
async fn monitor_can_attribute_what_the_tasks_own_command_changed() {
    let r = init_repo();
    let b = Baseline::capture(&r.path).await.unwrap();
    let mut m = ChangeMonitor::new(&b, &[]);
    // `npm install` style side effects: files the engine never announced.
    write(&r.path, "package-lock.json", "{}\n");
    write(&r.path, "generated/out.txt", "x\n");
    let absorbed = m.absorb_changes_as_engine().await.unwrap();
    assert_eq!(absorbed, s(&["generated/out.txt", "package-lock.json"]));
    assert!(m.poll().await.unwrap().is_empty());
    // With an unknown scope, an unannounced change is "unattributed", not "outside scope".
    write(&r.path, "stray.txt", "x\n");
    assert_eq!(m.poll().await.unwrap(), vec![ExternalSignal::UnattributedChange(s(&["stray.txt"]))]);
}

#[tokio::test]
async fn monitoring_and_reporting_never_modify_the_work_tree() {
    let r = init_repo();
    write(&r.path, "src/lib.rs", "pub fn mine() {}\n");
    write(&r.path, "notes.txt", "keep\n");
    let _ = git(&r.path, &["--no-optional-locks", "status"]);
    let before = git_state_fingerprint(&r.path);
    let b = Baseline::capture(&r.path).await.unwrap();
    let mut m = ChangeMonitor::new(&b, &s(&["src/"]));
    for _ in 0..3 {
        m.poll().await.unwrap();
        report(&b).await;
    }
    assert_eq!(git_state_fingerprint(&r.path), before);
    assert_eq!(read(&r.path, "notes.txt"), "keep\n");
    assert_eq!(read(&r.path, "src/lib.rs"), "pub fn mine() {}\n");
    assert_eq!(git(&r.path, &["stash", "list"]), "");
    assert_eq!(git(&r.path, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
}
