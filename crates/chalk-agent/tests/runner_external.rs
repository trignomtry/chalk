//! Changes that happen to the repository while a task runs and that the task did not cause: the
//! runner pauses, asks, and never resets, stashes or cleans anything.

mod common;

use chalk_agent::engine::PermissionKind;
use chalk_agent::engine::scripted::{ScriptedEngine, Step};
use chalk_protocol::{ApprovalKind, Decision, TaskKind, TaskState};
use common::agent_rt::*;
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

async fn paused_approval(rt: &Rt, task: &str) -> chalk_protocol::Approval {
    let approval = rt.approval(task).await;
    assert_eq!(approval.kind, ApprovalKind::ExternalChange, "{approval:?}");
    rt.wait_state(task, TaskState::Paused).await;
    approval
}

/// The state of the repository that must survive a pause untouched.
fn nothing_was_cleaned(rt: &Rt) {
    assert!(rt.git(&["stash", "list"]).is_empty(), "nothing was stashed");
}

#[tokio::test]
async fn a_branch_switch_pauses_the_task_without_touching_the_work_tree() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The person switches branch in their own terminal.
    rt.git(&["checkout", "-q", "-b", "feature"]);
    let head_on_feature = rt.git(&["rev-parse", "HEAD"]);
    let approval = paused_approval(&rt, &task).await;

    assert!(approval.title.to_lowercase().contains("changed"), "{approval:?}");
    assert!(approval.detail.contains("branch") && approval.detail.contains("\"main\"") && approval.detail.contains("\"feature\""), "{}", approval.detail);
    assert!(approval.detail.contains("nothing was reset, stashed or removed"), "{}", approval.detail);
    let lower = approval.detail.to_lowercase();
    assert!(!lower.contains("you switched") && !lower.contains("someone") && !lower.contains("user"), "never claim who did it: {}", approval.detail);
    assert_eq!(rt.engine.interrupts(), 1, "the engine was told to stop");
    assert_eq!(rt.git(&["branch", "--show-current"]), "feature", "the branch was not switched back");
    assert_eq!(rt.git(&["rev-parse", "HEAD"]), head_on_feature);
    nothing_was_cleaned(&rt);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\n", "the engine did not carry on while paused");

    // Approve: the engine is told to re-read and revalidate, and the task carries on.
    handle.resolve(approval.id.clone(), Decision::Approve);
    assert!(rt.engine.wait_for_messages(1, LONG).await, "the engine was sent a message");
    let message = rt.engine.messages().remove(0);
    assert!(message.contains("re-read") && message.contains("revalidate"), "{message}");
    assert!(message.contains("Do not overwrite changes you did not make"), "{message}");
    let out = within(30, "task", join).await.unwrap();

    assert_eq!(rt.sink.resolved(&task), vec![(approval.id.clone(), Decision::Approve)]);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");
    assert_eq!(out.branch.as_deref(), Some("feature"));
    assert_ne!(out.state, TaskState::Rejected);
    let v = out.verification.unwrap();
    assert!(v.notes.iter().any(|n| n.contains("did not account for")), "{:?}", v.notes);
    let states = rt.sink.states(&task);
    let paused_at = states.iter().position(|s| *s == TaskState::Paused).unwrap();
    assert!(states[paused_at + 1..].contains(&TaskState::Running), "back to running after approval: {states:?}");
    nothing_was_cleaned(&rt);
    assert_eq!(rt.git(&["branch", "--show-current"]), "feature");
}

#[tokio::test]
async fn denying_a_pause_ends_the_task_cancelled_with_everything_preserved() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.git(&["checkout", "-q", "-b", "feature"]);
    rt.write("src/other.txt", "the person's own unsaved edit\n");
    let approval = paused_approval(&rt, &task).await;

    handle.resolve(approval.id.clone(), Decision::Deny);
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(out.state, TaskState::Cancelled, "{out:?}");
    assert!(out.summary.contains("exactly as they are"), "{}", out.summary);
    assert_eq!(rt.sink.resolved(&task), vec![(approval.id, Decision::Deny)]);
    assert_eq!(rt.git(&["branch", "--show-current"]), "feature");
    assert_eq!(rt.file("src/other.txt"), "the person's own unsaved edit\n");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\n");
    nothing_was_cleaned(&rt);
    assert!(rt.engine.messages().is_empty(), "the engine was never told to carry on");
    assert_eq!(rt.engine.shutdowns(), 1);
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
}

#[tokio::test]
async fn cancelling_while_paused_also_cancels() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.git(&["commit", "-q", "--allow-empty", "-m", "made elsewhere"]);
    let approval = paused_approval(&rt, &task).await;
    assert!(approval.detail.contains("commit"), "a moved HEAD is described: {}", approval.detail);
    handle.cancel();
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(out.state, TaskState::Cancelled);
    assert_eq!(out.head_after, Some(rt.git(&["rev-parse", "HEAD"])));
    assert_ne!(out.head_before, out.head_after);
    nothing_was_cleaned(&rt);
}

#[tokio::test]
async fn a_head_move_the_task_did_not_cause_pauses_and_resumes() {
    let rt = Rt::new(working_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.git(&["commit", "-q", "--allow-empty", "-m", "made elsewhere"]);
    let approval = paused_approval(&rt, &task).await;
    handle.resolve(approval.id, Decision::Approve);
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");
    assert!(out.verification.unwrap().repo_changed);
    assert_eq!(out.head_after.unwrap(), rt.git(&["rev-parse", "HEAD"]));
}

#[tokio::test]
async fn a_change_to_a_file_the_person_already_had_modified_pauses() {
    let rt = Rt::new(working_engine()).await;
    rt.write("src/other.txt", "the person's edit, before the task\n"); // uncommitted before the task starts
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.write("src/other.txt", "the person's edit, changed again while the task runs\n");
    let approval = paused_approval(&rt, &task).await;
    assert_eq!(approval.paths, vec!["src/other.txt".to_string()], "{approval:?}");
    assert!(approval.detail.contains("src/other.txt"));
    assert_eq!(rt.file("src/other.txt"), "the person's edit, changed again while the task runs\n", "never overwritten");
    handle.resolve(approval.id, Decision::Approve);
    let out = within(30, "task", join).await.unwrap();
    let v = out.verification.unwrap();
    assert_eq!(v.external_changes, vec!["src/other.txt".to_string()], "{v:?}");
    assert!(v.undeclared_changes.is_empty(), "not the task's doing: {v:?}");
    assert_eq!(rt.file("src/other.txt"), "the person's edit, changed again while the task runs\n");
}

#[tokio::test]
async fn an_unrelated_edit_outside_the_declared_scope_is_flagged_not_blamed_on_the_task() {
    let rt = Rt::new(working_engine()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.intent_paths = vec!["src/app.txt".into()];
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    rt.write("docs/guide.txt", "edited by something else\n");
    let approval = paused_approval(&rt, &task).await;
    assert!(approval.paths.contains(&"docs/guide.txt".to_string()), "{approval:?}");
    handle.resolve(approval.id, Decision::Approve);
    let out = within(30, "task", join).await.unwrap();
    let v = out.verification.unwrap();
    assert_eq!(v.external_changes, vec!["docs/guide.txt".to_string()], "{v:?}");
    assert!(v.undeclared_changes.is_empty(), "{v:?}");
    assert_eq!(rt.file("docs/guide.txt"), "edited by something else\n");
}

#[tokio::test]
async fn the_tasks_own_edits_and_approved_commits_are_not_flagged() {
    // The engine edits inside its scope and runs an approved git command that moves HEAD.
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

    // While the approved command is "running", it makes the commit.
    let sink = rt.sink.clone();
    let tid = task.clone();
    expect_within(LONG, "the commit command to start", move || sink.activities(&tid).iter().any(|a| a.contains("Committing"))).await;
    rt.git(&["add", "-A"]);
    rt.git(&["commit", "-q", "-m", "wip"]);
    let out = within(30, "task", join).await.unwrap();

    assert!(!rt.sink.states(&task).contains(&TaskState::Paused), "{:?}", rt.sink.states(&task));
    assert!(rt.sink.approvals(&task).is_empty(), "{:?}", rt.sink.approvals(&task));
    assert_ne!(out.state, TaskState::Failed, "{out:?}");
    let v = out.verification.unwrap();
    assert!(v.external_changes.is_empty() && v.undeclared_changes.is_empty(), "{v:?}");
    assert_ne!(out.head_after.unwrap(), before, "the commit is in the report");
}

#[tokio::test]
async fn an_edit_beyond_the_declared_scope_widens_the_lock_or_is_refused() {
    // Free: the task may reach beyond what it declared, and is told on the record.
    let engine = ScriptedEngine::builder().ask_edit("docs/guide.txt", "also changed\n").finish("done").build();
    let rt = Rt::new(engine).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.intent_paths = vec!["src/app.txt".into()];
    let out = within(30, "free", rt.run(start)).await;
    assert!(rt.engine.replies()[0].allow);
    let v = out.verification.unwrap();
    assert_eq!(v.undeclared_changes, vec!["docs/guide.txt".to_string()], "{v:?}");
    assert!(v.notes.iter().any(|n| n.contains("beyond the ones declared")), "{:?}", v.notes);

    // Held by another running task: refused with the lock's explanation, and nothing is written.
    let engine = ScriptedEngine::builder().ask_edit("docs/guide.txt", "also changed\n").finish("done").build();
    let rt = Rt::new(engine).await;
    let mut holder = rt.start(TaskKind::Edit, "holder");
    holder.intent_paths = vec!["docs/".into()];
    let holder_task = holder.task_id.clone();
    let lease = rt.ctx.locks.acquire(&rt.project_id, &holder_task, TaskKind::Edit, &["docs/".to_string()]).unwrap();
    let mut task = rt.start(TaskKind::Edit, "x");
    task.intent_paths = vec!["src/app.txt".into()];
    let id = task.task_id.clone();
    let out = within(30, "held", rt.run(task)).await;
    drop(lease);
    assert!(!rt.engine.replies()[0].allow, "{:?}", rt.engine.replies());
    assert_eq!(rt.file("docs/guide.txt"), "a guide\n");
    assert!(rt.sink.logs(&id).contains("Refused"), "{}", rt.sink.logs(&id));
    assert!(out.verification.unwrap().undeclared_changes.is_empty());
}
