//! Preflight: the runner never trusts the registry. Every refusal is `Rejected` with the reason in
//! plain words, nothing is started, and nothing in the repository is touched.

mod common;

use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_protocol::{AgentEvent, Capability, GrantMode, TaskKind, TaskState};
use common::agent_rt::*;

fn quick() -> ScriptedEngine {
    ScriptedEngine::builder().finish("done").build()
}

fn assert_rejected(rt: &Rt, task: &str, outcome: &chalk_protocol::Outcome, needles: &[&str]) {
    assert_eq!(outcome.state, TaskState::Rejected, "{outcome:?}");
    let text = outcome.error.clone().unwrap_or_default();
    for n in needles {
        assert!(text.contains(n), "the reason {text:?} should mention {n:?}");
    }
    assert_eq!(outcome.summary, text);
    assert!(outcome.verification.is_none() && outcome.changed_files.is_empty());
    let states = rt.sink.states(task);
    assert_eq!(states.last(), Some(&TaskState::Rejected), "{states:?}");
    assert!(!states.contains(&TaskState::Running), "a rejected task never runs: {states:?}");
    let events = rt.sink.events_of(task);
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::TaskAccepted { .. })), "no TaskAccepted for a rejected task");
    assert!(matches!(events.last(), Some(AgentEvent::Finished { .. })));
    assert!(rt.engine.specs().is_empty(), "the engine was never started");
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty(), "no lock is left behind");
}

#[tokio::test]
async fn a_missing_folder_is_rejected() {
    let rt = Rt::new(quick()).await;
    let moved = rt.tmp.path.join("moved-away");
    std::fs::rename(&rt.repo, &moved).unwrap();
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "preflight", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["missing"]);
    // The registry remembers what it learned.
    let reg = rt.registry.lock().await;
    assert_eq!(reg.get(&rt.project_id).unwrap().previous_tasks.last().unwrap().state, Some(TaskState::Rejected));
}

#[tokio::test]
async fn a_different_repository_at_the_path_is_rejected_and_left_alone() {
    let rt = Rt::new(quick()).await;
    std::fs::remove_dir_all(&rt.repo).unwrap();
    plain_repo(&rt.tmp.path, "project"); // new history at the same path
    let before = rt.git(&["rev-parse", "HEAD"]);
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "preflight", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["different repository"]);
    assert_eq!(rt.git(&["rev-parse", "HEAD"]), before);
    assert!(rt.git(&["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn an_unexpected_branch_is_rejected_and_never_switched() {
    let rt = Rt::new(quick()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.expected_branch = Some("release".into());
    let task = start.task_id.clone();
    let out = within(30, "preflight", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["main", "release", "never switches"]);
    assert_eq!(rt.git(&["branch", "--show-current"]), "main", "the branch was not changed");

    // The right branch is accepted.
    let mut start = rt.start(TaskKind::Edit, "x");
    start.expected_branch = Some("main".into());
    let out = within(30, "accepted", rt.run(start)).await;
    assert_ne!(out.state, TaskState::Rejected, "{out:?}");

    // Detached HEAD is a mismatch too.
    rt.git(&["checkout", "-q", "--detach"]);
    let mut start = rt.start(TaskKind::Edit, "x");
    start.expected_branch = Some("main".into());
    let out = within(30, "detached", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Rejected);
    assert!(out.error.unwrap().contains("not on a branch"));
}

#[tokio::test]
async fn denied_grants_reject_the_task_that_needs_them() {
    // Editing denied: an Edit task is refused, an Inspect task still runs.
    let rt = Rt::new(quick()).await;
    rt.set_grant(Capability::EditFiles, GrantMode::Deny).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "edit denied", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["Editing files is turned off"]);
    let out = within(30, "inspect allowed", rt.run(rt.start(TaskKind::Inspect, "look"))).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");

    // Running commands denied: editing without building or testing is refused.
    let rt = Rt::new(quick()).await;
    rt.set_grant(Capability::ExecuteCommands, GrantMode::Deny).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "commands denied", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["Running commands is turned off"]);

    // Reading denied: nothing can run.
    let rt = Rt::new(quick()).await;
    rt.set_grant(Capability::ReadFiles, GrantMode::Deny).await;
    let start = rt.start(TaskKind::Inspect, "look");
    let task = start.task_id.clone();
    let out = within(30, "read denied", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["Reading files is turned off"]);
}

#[tokio::test]
async fn overlapping_edits_run_together() {
    let engine = ScriptedEngine::builder().delay_ms(800).finish("done").build();
    let rt = Rt::new(engine).await;
    // A second, unrelated project.
    let second_repo = plain_repo(&rt.tmp.path, "second");
    let second_id = {
        let mut reg = rt.registry.lock().await;
        reg.connect(&second_repo).await.unwrap().id().to_string()
    };

    let mut first = rt.start(TaskKind::Edit, "first");
    first.intent_paths = vec!["src/app.txt".into()];
    let first_id = first.task_id.clone();
    let (_h, first_join) = rt.spawn(first);
    rt.wait_state(&first_id, TaskState::Running).await;

    // The same file, the whole project, an inspection, a disjoint folder and another project all
    // run beside each other: an edit that would get in the way of another works in its own worktree.
    let mut clash = rt.start(TaskKind::Edit, "clash");
    clash.intent_paths = vec!["src/app.txt".into()];
    let (_h2, clash_join) = rt.spawn(clash);
    let (_h3, unknown_join) = rt.spawn(rt.start(TaskKind::Edit, "unknown scope"));
    let (_h4, inspect_join) = rt.spawn(rt.start(TaskKind::Inspect, "look"));
    let mut disjoint = rt.start(TaskKind::Edit, "docs");
    disjoint.intent_paths = vec!["docs/".into()];
    let (_h5, disjoint_join) = rt.spawn(disjoint);
    let mut other = rt.start(TaskKind::Edit, "elsewhere");
    other.project_id = second_id;
    other.intent_paths = vec!["src/app.txt".into()];
    let (_h6, other_join) = rt.spawn(other);

    for (name, join) in [("clash", clash_join), ("unknown scope", unknown_join), ("inspect", inspect_join), ("disjoint edit", disjoint_join), ("other project", other_join)] {
        let out = within(30, name, join).await.unwrap();
        assert!(!matches!(out.state, TaskState::Rejected | TaskState::Failed), "{name}: {out:?}");
    }
    let roots: Vec<_> = rt.engine.specs().iter().map(|s| (s.instruction.clone(), s.project_root.starts_with(rt.repo.join(".chalk-worktrees")))).collect();
    for (name, own_copy) in [("first", false), ("clash", true), ("unknown scope", true), ("look", false), ("docs", false), ("elsewhere", false)] {
        assert!(roots.contains(&(name.to_string(), own_copy)), "{name}: {roots:?}");
    }
    let first_out = within(30, "first", first_join).await.unwrap();
    assert_ne!(first_out.state, TaskState::Rejected);
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
    // The worktree folders are cleaned up after success.
    let left = std::fs::read_dir(rt.repo.join(".chalk-worktrees")).map(|rd| rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("tsk_")).count()).unwrap_or(0);
    assert_eq!(left, 0, "applied worktrees are removed");
}

#[tokio::test]
async fn an_unavailable_or_unknown_engine_is_rejected_honestly() {
    let rt = Rt::new(ScriptedEngine::builder().unavailable("the engine is not installed on this computer").finish("x").build()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "unavailable", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["not available", "not installed"]);

    let rt = Rt::new(quick()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.engine = Some("does-not-exist".into());
    let task = start.task_id.clone();
    let out = within(30, "unknown", rt.run(start)).await;
    assert_rejected(&rt, &task, &out, &["does-not-exist"]);

    // An engine that cannot even start is a failed task, not a hang.
    let rt = Rt::new(ScriptedEngine::builder().fail_start("the binary crashed at launch").finish("x").build()).await;
    let out = within(30, "fail start", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Failed, "{out:?}");
    assert!(out.error.unwrap().contains("binary crashed"));
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
}

#[tokio::test]
async fn unknown_projects_missing_models_and_bad_ids_are_rejected() {
    let rt = Rt::new(quick()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.project_id = "prj_unknown".into();
    let task = start.task_id.clone();
    let out = within(30, "unknown project", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Rejected);
    assert!(out.error.unwrap().contains("not connected"));
    assert!(rt.sink.has_state(&task, TaskState::Rejected));

    let mut start = rt.start(TaskKind::Edit, "x");
    start.llm = None;
    let out = within(30, "no model", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Rejected);
    assert!(out.error.unwrap().contains("model"));

    let mut start = rt.start(TaskKind::Edit, "x");
    start.task_id = "../../etc/passwd".into();
    let out = within(30, "bad id", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Rejected);
    assert!(!rt.dev.root().join("../etc").exists());
    assert!(rt.engine.specs().is_empty());
}
