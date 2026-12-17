//! Changes to the person's project while a task runs. Editing tasks work in their own worktree, so
//! a branch switch, a commit or an edit in the real folder no longer interrupts them; the worktree
//! is applied on top when it is done. The runner still notices changes the task itself did not
//! account for inside its worktree.

mod common;

use chalk_agent::engine::PermissionKind;
use chalk_agent::engine::scripted::{ScriptedEngine, Step};
use chalk_protocol::{TaskKind, TaskState};
use common::agent_rt::*;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// An engine that works for a while (interruptible), then edits `src/app.txt` and finishes.
fn working_engine() -> ScriptedEngine {
    ScriptedEngine::builder()
        .text("Starting to work.")
        .delay_ms(15_000)
        .edit("src/app.txt", "line one\nline two\nline three\n")
        .finish("Added a line.")
        .build()
}

fn git_at(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn worktree(rt: &Rt, task: &str) -> std::path::PathBuf {
    rt.repo.join(".chalk-worktrees").join(task)
}

/// The state of the repository that must survive a task untouched.
fn nothing_was_cleaned(rt: &Rt) {
    assert!(rt.git(&["stash", "list"]).is_empty(), "nothing was stashed");
}

#[tokio::test]
async fn a_branch_switch_in_the_project_does_not_disturb_a_worktree_task() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The person switches branch in their own terminal while the task works in its own copy.
    rt.git(&["checkout", "-q", "-b", "feature"]);
    let head_on_feature = rt.git(&["rev-parse", "HEAD"]);
    let out = within(30, "task", join).await.unwrap();
    drop(handle);

    assert!(!rt.sink.states(&task).contains(&TaskState::Paused), "{:?}", rt.sink.states(&task));
    assert!(rt.sink.approvals(&task).is_empty(), "no approval for the person's own branch switch");
    assert_eq!(rt.engine.interrupts(), 0, "the task was never interrupted");
    assert_eq!(rt.git(&["branch", "--show-current"]), "feature", "the person's branch was not switched back");
    assert_eq!(rt.git(&["rev-parse", "HEAD"]), head_on_feature);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the finished work was applied");
    assert_eq!(out.branch.as_deref(), Some("main"), "the work started on main");
    nothing_was_cleaned(&rt);
}

#[tokio::test]
async fn the_persons_uncommitted_edit_during_the_task_is_preserved() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (_handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The person types in another file while the task runs. It is not part of the task's patch.
    rt.write("src/other.txt", "the person's own unsaved edit\n");
    let out = within(30, "task", join).await.unwrap();

    assert!(!rt.sink.states(&task).contains(&TaskState::Paused), "{:?}", rt.sink.states(&task));
    assert_eq!(rt.file("src/other.txt"), "the person's own unsaved edit\n", "never overwritten");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");
    assert_ne!(out.state, TaskState::Rejected);
    nothing_was_cleaned(&rt);
}

#[tokio::test]
async fn a_commit_made_elsewhere_during_the_task_is_left_alone() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (_handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.git(&["commit", "-q", "--allow-empty", "-m", "made elsewhere"]);
    let head = rt.git(&["rev-parse", "HEAD"]);
    let out = within(30, "task", join).await.unwrap();

    assert!(!rt.sink.states(&task).contains(&TaskState::Paused), "{:?}", rt.sink.states(&task));
    assert_eq!(rt.git(&["rev-parse", "HEAD"]), head, "the person's new commit is untouched");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");
    assert_eq!(out.head_after.as_deref(), Some(head.as_str()));
    nothing_was_cleaned(&rt);
}

#[tokio::test]
async fn an_unrelated_edit_outside_the_declared_scope_is_preserved_and_not_blamed_on_the_task() {
    let rt = Rt::new(working_engine()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.intent_paths = vec!["src/app.txt".into()];
    let task = start.task_id.clone();
    let (_handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.write("docs/guide.txt", "edited by something else\n");
    let out = within(30, "task", join).await.unwrap();
    let v = out.verification.unwrap();
    assert!(v.external_changes.is_empty(), "the worktree never saw it: {v:?}");
    assert!(v.undeclared_changes.is_empty(), "{v:?}");
    assert_eq!(rt.file("docs/guide.txt"), "edited by something else\n", "preserved");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");
}

#[tokio::test]
async fn the_tasks_own_edits_and_approved_commits_are_not_flagged() {
    // The engine edits inside its scope and runs an approved git command that commits in its worktree.
    let commit = Step::Permission {
        kind: PermissionKind::Shell,
        title: "Run git commit".into(),
        command: Some("git commit -am wip".into()),
        paths: vec![],
        on_allow: vec![
            Step::ToolStart { id: "t_commit".into(), tool: "shell".into(), title: "Run git commit".into(), paths: vec![], command: Some("git commit -am wip".into()) },
            Step::Delay(Duration::from_millis(500)),
            Step::ToolFinish { id: "t_commit".into(), ok: true, detail: Some("committed".into()) },
        ],
        on_deny: vec![],
    };
    let engine = ScriptedEngine::builder().edit("src/app.txt", "line one\nline two\nline three\n").step(commit).delay_ms(500).finish("Committed.").build();
    let rt = Rt::new(engine).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.intent_paths = vec!["src/app.txt".into()];
    let task = start.task_id.clone();
    let before = rt.git(&["rev-parse", "HEAD"]);
    let (_handle, join) = rt.spawn(start);

    // While the approved command is "running", it makes the commit in the task's own worktree.
    let sink = rt.sink.clone();
    let tid = task.clone();
    expect_within(LONG, "the commit command to start", move || sink.activities(&tid).iter().any(|a| a.contains("Committing"))).await;
    let wt = worktree(&rt, &task);
    git_at(&wt, &["add", "-A"]);
    git_at(&wt, &["-c", "user.email=test@example.com", "-c", "user.name=Test", "commit", "-q", "-m", "wip"]);
    let out = within(30, "task", join).await.unwrap();

    assert!(!rt.sink.states(&task).contains(&TaskState::Paused), "{:?}", rt.sink.states(&task));
    assert!(rt.sink.approvals(&task).is_empty(), "{:?}", rt.sink.approvals(&task));
    assert_ne!(out.state, TaskState::Failed, "{out:?}");
    let v = out.verification.unwrap();
    assert!(v.external_changes.is_empty() && v.undeclared_changes.is_empty(), "{v:?}");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the committed change was applied");
    assert_eq!(rt.git(&["rev-parse", "HEAD"]), before, "the project's own history is unchanged");
}

#[tokio::test]
async fn an_edit_beyond_the_declared_scope_is_noted_not_refused() {
    let engine = ScriptedEngine::builder().ask_edit("docs/guide.txt", "also changed\n").finish("done").build();
    let rt = Rt::new(engine).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.intent_paths = vec!["src/app.txt".into()];
    let out = within(30, "free", rt.run(start)).await;
    assert!(rt.engine.replies()[0].allow);
    let v = out.verification.unwrap();
    assert_eq!(v.undeclared_changes, vec!["docs/guide.txt".to_string()], "{v:?}");
    assert!(v.notes.iter().any(|n| n.contains("beyond the ones declared")), "{:?}", v.notes);
    assert_eq!(rt.file("docs/guide.txt"), "also changed\n", "the work was applied");
}
