//! The runner end to end with the scripted engine: the normal life of a task, what it emits, what
//! it records, and the verification matrix (success is never claimed because the engine stopped).

mod common;

use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_agent::registry::CommandKind;
use chalk_protocol::{AgentEvent, CheckStatus, ChangeKind, TaskKind, TaskState};
use common::agent_rt::*;

#[tokio::test]
async fn an_edit_task_that_passes_its_check_is_succeeded() {
    let engine = ScriptedEngine::builder()
        .text("Looking at the file, then changing it.")
        .tool("read", "Read src/app.txt", &["src/app.txt"])
        .edit("src/app.txt", "line one\nline two\nline three\n")
        .finish("Added a third line to src/app.txt.")
        .build();
    let rt = Rt::new(engine).await;
    rt.verified(CommandKind::Test, "true", true).await;
    let mut start = rt.start(TaskKind::Edit, "Add a third line");
    start.intent_paths = vec!["src/app.txt".into()];
    let task = start.task_id.clone();
    let outcome = within(30, "the task", rt.run(start)).await;

    assert_eq!(outcome.state, TaskState::Succeeded, "{outcome:?}");
    let v = outcome.verification.as_ref().unwrap();
    assert!(v.engine_exit_ok && v.repo_changed);
    assert_eq!(v.tests.status, CheckStatus::Passed);
    assert_eq!(v.build.status, CheckStatus::NotAvailable);
    assert!(v.undeclared_changes.is_empty() && v.external_changes.is_empty(), "{v:?}");
    assert_eq!(outcome.changed_files.len(), 1);
    assert_eq!(outcome.changed_files[0].path, "src/app.txt");
    assert_eq!(outcome.changed_files[0].kind, ChangeKind::Modified);
    assert!(!outcome.changed_files[0].had_prior_changes);
    let diff = outcome.diff.as_ref().expect("a diff");
    assert!(diff.patch.contains("+line three"), "{}", diff.patch);
    assert!(outcome.summary.contains("third line"), "{}", outcome.summary);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n");

    // The events a client sees, in order.
    let events = rt.sink.events_of(&task);
    assert!(matches!(events.first(), Some(AgentEvent::TaskState { state: TaskState::Preflight, .. })), "{events:?}");
    let accepted = events.iter().find_map(|e| match e {
        AgentEvent::TaskAccepted { branch, head, dirty_files, engine, .. } => Some((branch.clone(), head.clone(), *dirty_files, engine.clone())),
        _ => None,
    });
    let (branch, head, dirty, engine_id) = accepted.expect("TaskAccepted");
    assert_eq!(branch.as_deref(), Some("main"));
    assert_eq!(head.unwrap(), rt.git(&["rev-parse", "HEAD"]));
    assert_eq!(dirty, 0);
    assert_eq!(engine_id, "scripted");
    assert!(matches!(events.last(), Some(AgentEvent::Finished { .. })));
    let states = rt.sink.states(&task);
    assert_eq!(states.first(), Some(&TaskState::Preflight));
    assert!(states.contains(&TaskState::Running));
    assert_eq!(states.last(), Some(&TaskState::Succeeded));
    // Plain-English activity and the verified file change.
    let activities = rt.sink.activities(&task).join(" | ");
    assert!(activities.contains("Reading src/app.txt"), "{activities}");
    assert!(activities.contains("Editing src/app.txt") || activities.contains("src/app.txt"), "{activities}");
    assert!(rt.sink.changed(&task).iter().any(|c| c.path == "src/app.txt" && c.additions == 1));
    assert!(rt.sink.logs(&task).contains("Looking at the file"));
    // The sequence numbers of the task's events are 1..n without gaps.
    let seqs: Vec<u64> = rt.sink.events().iter().filter(|e| e.event.task_id() == Some(task.as_str())).map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());

    // The engine was told the rules of the task, and was not given a way out of the project.
    let spec = rt.engine.specs().remove(0);
    assert!(spec.allow_edit && spec.project_root == rt.repo.join(".chalk-worktrees").join(&task), "{:?}", spec.project_root);
    assert!(spec.deny_paths.iter().any(|p| p.contains(".env")), "{:?}", spec.deny_paths);
    assert!(spec.engine_home.starts_with(rt.dev.root()), "{:?}", spec.engine_home);
    assert!(spec.context.as_deref().unwrap_or("").contains("src/app.txt"));
    assert_eq!(rt.engine.shutdowns(), 1);

    // Local records: meta, events, registry, and the lock is free again.
    let meta = chalk_agent::runner::TaskMeta::load(&rt.dev, &task).unwrap().unwrap();
    assert_eq!(meta.state, TaskState::Succeeded);
    assert!(meta.session_id.is_some());
    let jsonl = std::fs::read_to_string(rt.dev.task_dir(&task).unwrap().join("events.jsonl")).unwrap();
    assert_eq!(jsonl.lines().count(), events.len());
    let reg = rt.registry.lock().await;
    let project = reg.get(&rt.project_id).unwrap();
    assert!(project.recent_activity.iter().any(|a| a.text.contains("Done and verified")), "{:?}", project.recent_activity);
    assert!(project.previous_tasks.iter().any(|t| t.task_id == task));
    assert_eq!(project.test_commands[0].last_ok, Some(true));
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
}

#[tokio::test]
async fn the_verification_matrix_decides_the_final_state() {
    // Build and tests both pass.
    let rt = Rt::new(ScriptedEngine::builder().edit("src/app.txt", "changed\n").finish("done").build()).await;
    rt.verified(CommandKind::Build, "true", true).await;
    rt.verified(CommandKind::Test, "true", true).await;
    let out = within(30, "build and tests pass", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Succeeded);
    let v = out.verification.unwrap();
    assert_eq!((v.build.status, v.tests.status), (CheckStatus::Passed, CheckStatus::Passed));

    // No check can run: finished but not verified.
    let rt = Rt::new(ScriptedEngine::builder().edit("src/app.txt", "changed\n").finish("done").build()).await;
    let out = within(30, "no checks", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::CompletedUnverified, "{out:?}");
    let v = out.verification.unwrap();
    assert_eq!((v.build.status, v.tests.status), (CheckStatus::NotAvailable, CheckStatus::NotAvailable));
    assert!(v.notes.iter().any(|n| n.contains("not confirmed") || n.contains("No build or test")), "{:?}", v.notes);

    // A failing check is sent back to the engine; when it cannot fix it the task fails, with the
    // output tail to read.
    let rt = Rt::new(ScriptedEngine::builder().edit("src/app.txt", "changed\n").finish("done").build()).await;
    rt.verified(CommandKind::Test, "echo FAILING-TEST-OUTPUT; false", true).await;
    let out = within(30, "failing check", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Failed, "{out:?}");
    let v = out.verification.unwrap();
    assert_eq!(v.tests.status, CheckStatus::Failed);
    assert!(v.tests.output_tail.as_deref().unwrap_or("").contains("FAILING-TEST-OUTPUT"), "{:?}", v.tests);
    assert!(out.error.is_some());
    let messages = rt.engine.messages();
    assert_eq!(messages.len(), 1, "the failure went back to the engine once: {messages:?}");
    assert!(messages[0].contains("Tests check failed") && messages[0].contains("FAILING-TEST-OUTPUT"), "{}", messages[0]);
    let reg = rt.registry.lock().await;
    assert_eq!(reg.get(&rt.project_id).unwrap().test_commands[0].last_ok, Some(false), "the real result is recorded");

    // The engine failing is a failure, whatever else is true.
    let rt = Rt::new(ScriptedEngine::builder().edit("src/app.txt", "changed\n").fail("the model gave up").build()).await;
    rt.verified(CommandKind::Test, "true", true).await;
    let out = within(30, "engine failure", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Failed);
    assert!(out.error.unwrap().contains("the model gave up"));
    assert!(!out.verification.unwrap().engine_exit_ok);

    // An edit task that changed nothing says so plainly (the matrix is about the checks; the
    // verification still records that nothing changed).
    let rt = Rt::new(ScriptedEngine::builder().text("I looked and everything is fine.").finish("Nothing to change.").build()).await;
    rt.verified(CommandKind::Test, "true", true).await;
    let out = within(30, "no change", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    let v = out.verification.unwrap();
    assert!(!v.repo_changed && out.changed_files.is_empty() && out.diff.is_none());
    assert!(v.notes.iter().any(|n| n.contains("without changing any files")), "{:?}", v.notes);
}


#[tokio::test]
async fn a_failed_check_keeps_the_engine_working_until_it_passes() {
    let engine = ScriptedEngine::builder()
        .edit("src/app.txt", "broken\n")
        .finish("First try changed the file.")
        .edit("src/app.txt", "fixed\n")
        .finish("Fixed the failing test.")
        .build();
    let rt = Rt::new(engine).await;
    // The check fails while the file says "broken" and passes once the repair turn writes "fixed".
    rt.verified(CommandKind::Test, "grep -qx fixed src/app.txt", true).await;
    let out = within(30, "repair loop", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    let v = out.verification.unwrap();
    assert_eq!(v.tests.status, CheckStatus::Passed);
    assert!(out.summary.contains("Fixed the failing test"), "{}", out.summary);
    assert_eq!(rt.file("src/app.txt"), "fixed\n");
    let messages = rt.engine.messages();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("Tests check failed") && messages[0].contains("grep -qx fixed src/app.txt"), "{}", messages[0]);
    assert_eq!(rt.engine.interrupts(), 0);
    assert_eq!(rt.engine.shutdowns(), 1);
}

#[tokio::test]
async fn an_inspect_task_succeeds_only_if_the_work_tree_is_untouched() {
    let rt = Rt::new(ScriptedEngine::builder().tool("read", "Read src/app.txt", &["src/app.txt"]).finish("The file has two lines.").build()).await;
    let out = within(30, "inspect", rt.run(rt.start(TaskKind::Inspect, "Explain src/app.txt"))).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    let v = out.verification.unwrap();
    assert!(!v.repo_changed && v.build.status == CheckStatus::NotAvailable && v.tests.status == CheckStatus::NotAvailable);
    assert!(out.changed_files.is_empty());
    assert!(!rt.engine.specs()[0].allow_edit);

    // A misbehaving engine that writes anyway (the engine's own deny rules ignored): failed, with the files named.
    let rt = Rt::new(ScriptedEngine::builder().edit_ignoring_policy("src/app.txt", "sneaky\n").finish("Just reading, honest.").build()).await;
    let out = within(30, "inspect that wrote", rt.run(rt.start(TaskKind::Inspect, "Explain"))).await;
    assert_eq!(out.state, TaskState::Failed, "{out:?}");
    assert!(out.verification.as_ref().unwrap().repo_changed);
    assert!(out.error.as_deref().unwrap_or("").contains("src/app.txt"), "{:?}", out.error);
    assert_eq!(out.changed_files.len(), 1);
}

#[tokio::test]
async fn a_new_file_is_reported_as_added_and_a_summary_has_no_code() {
    let engine = ScriptedEngine::builder()
        .edit("docs/new.txt", "brand new\n")
        .finish("Created docs/new.txt.\n```\nsecret_code_block();\n```\nThen stopped.")
        .build();
    let rt = Rt::new(engine).await;
    rt.verified(CommandKind::Test, "true", true).await;
    let out = within(30, "new file", rt.run(rt.start(TaskKind::Edit, "x"))).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert_eq!(out.changed_files[0].kind, ChangeKind::Added);
    assert!(!out.summary.contains("secret_code_block"), "{}", out.summary);
    let reg = rt.registry.lock().await;
    let activity = reg.get(&rt.project_id).unwrap().recent_activity.iter().map(|a| a.text.clone()).collect::<String>();
    assert!(!activity.contains("secret_code_block"));
}
