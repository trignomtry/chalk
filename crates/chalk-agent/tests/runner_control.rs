//! Stopping a task (cancel, limits, agent shutdown, a restart) and what is preserved when it stops,
//! including the person's own uncommitted work.

mod common;

use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_agent::runner::{RunnerContext, TaskMeta, continue_task_with_control, recover_interrupted, task_channel};
use chalk_protocol::{AgentEvent, ContinueTask, Decision, TaskKind, TaskLimits, TaskState};
use common::agent_rt::*;
use std::sync::Arc;
use std::time::Duration;

fn long_engine() -> ScriptedEngine {
    ScriptedEngine::builder().edit("src/app.txt", "line one\nline two\nline three\n").text("Halfway there.").delay_ms(15_000).finish("never reached").build()
}

#[tokio::test]
async fn cancelling_interrupts_the_engine_and_keeps_the_changes_so_far() {
    let rt = Rt::new(long_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let sink = rt.sink.clone();
    let tid = task.clone();
    expect_within(LONG, "the first edit", move || sink.changed(&tid).iter().any(|c| c.path == "src/app.txt")).await;

    handle.cancel();
    let out = within(30, "cancel", join).await.unwrap();
    assert_eq!(out.state, TaskState::Cancelled, "{out:?}");
    assert!(out.summary.contains("Cancelled") && out.summary.contains("are in your project"), "{}", out.summary);
    assert!(rt.engine.interrupts() >= 1 && rt.engine.shutdowns() == 1, "interrupt, then shutdown");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the work so far stays in the project");
    assert_eq!(out.changed_files.len(), 1, "the work so far is reported");
    assert!(out.diff.is_some());
    let states = rt.sink.states(&task);
    assert_eq!(states.last(), Some(&TaskState::Cancelled), "{states:?}");
    assert!(matches!(rt.sink.events_of(&task).last(), Some(AgentEvent::Finished { .. })));
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
    // The registry records it, and the next task can start at once.
    let out = within(30, "next", Rt::new_task_on(&rt)).await;
    assert_ne!(out, TaskState::Rejected);
}

impl Rt {
    /// Another quick task in the same project (proves the lock was released).
    async fn new_task_on(&self) -> TaskState {
        let mut start = self.start(TaskKind::Inspect, "look");
        start.engine = Some("scripted".into());
        // The shared script is long; cancel straight away.
        let (handle, join) = self.spawn(start);
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.cancel();
        join.await.unwrap().state
    }
}

#[tokio::test]
async fn cancelling_while_an_approval_is_pending_refuses_it_and_stops() {
    let engine = ScriptedEngine::builder().ask_shell("git reset --hard HEAD", "").finish("done").build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let _approval = rt.approval(&task).await;
    handle.cancel();
    let out = within(30, "cancel", join).await.unwrap();
    assert_eq!(out.state, TaskState::Cancelled);
    assert_eq!(rt.engine.replies().len(), 1);
    assert!(!rt.engine.replies()[0].allow, "the pending request was refused, never approved");
    assert!(rt.git(&["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn an_agent_shutdown_leaves_the_task_interrupted() {
    let rt = Rt::new(long_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let sink = rt.sink.clone();
    let tid = task.clone();
    expect_within(LONG, "the first edit", move || sink.changed(&tid).iter().any(|c| c.path == "src/app.txt")).await;
    handle.shutdown();
    let out = within(30, "shutdown", join).await.unwrap();
    assert_eq!(out.state, TaskState::Interrupted, "{out:?}");
    assert!(out.summary.contains("stopped while this task was running"), "{}", out.summary);
    assert_eq!(out.changed_files.len(), 1);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the work so far stays in the project");
    assert_eq!(TaskMeta::load(&rt.dev, &task).unwrap().unwrap().state, TaskState::Interrupted);
}

#[tokio::test]
async fn a_wrap_up_reminder_is_sent_before_the_time_limit() {
    let engine = ScriptedEngine::builder().await_message().finish("Wrapped up cleanly.").build();
    let mut rt = Rt::new(engine).await;
    rt.config(|c| {
        c.minute = Duration::from_millis(1200);
        c.wrap_up_before = Duration::from_millis(400);
    });
    let mut start = rt.start(TaskKind::Edit, "x");
    start.limits.max_minutes = 1;
    let out = within(30, "wrap up", rt.run(start)).await;
    assert_ne!(out.state, TaskState::Failed, "{out:?}");
    let messages = rt.engine.messages();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("minute(s) of working time are left"), "{}", messages[0]);
    assert!(messages[0].contains("temporary files"), "{}", messages[0]);
    assert_eq!(rt.engine.interrupts(), 0, "the engine finished on its own after the reminder");
}

#[tokio::test]
async fn the_time_limit_stops_a_task() {
    let mut rt = Rt::new(long_engine()).await;
    rt.config(|c| c.minute = Duration::from_millis(400));
    let mut start = rt.start(TaskKind::Edit, "x");
    start.limits.max_minutes = 1;
    let out = within(30, "limit", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Failed, "{out:?}");
    assert!(out.error.as_deref().unwrap_or("").contains("time limit"), "{:?}", out.error);
    assert!(out.summary.contains("are in your project"), "{}", out.summary);
    assert!(rt.engine.interrupts() >= 1);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the work so far stays in the project");
}

#[tokio::test]
async fn the_command_limit_stops_a_task() {
    let mut builder = ScriptedEngine::builder();
    for _ in 0..6 {
        builder = builder.ask_shell("ls src", "app.txt");
    }
    let rt = Rt::new(builder.finish("done").build()).await;
    let mut start = rt.start(TaskKind::Edit, "x");
    start.limits.max_commands = 2;
    let out = within(30, "limit", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Failed, "{out:?}");
    assert!(out.error.as_deref().unwrap_or("").contains("limit of 2 commands"), "{:?}", out.error);
    assert_eq!(out.commands_run, 2);
    let replies = rt.engine.replies();
    assert!(replies[0].allow && replies[1].allow && !replies[2].allow, "{replies:?}");
}

#[tokio::test]
async fn the_persons_uncommitted_work_is_preserved_and_flagged() {
    let engine = ScriptedEngine::builder().append("src/app.txt", "added by the task\n").shell("true", true, "").finish("Appended a line.").build();
    let rt = Rt::new(engine).await;
    rt.write("src/app.txt", "line one\nline two\nMY OWN UNSAVED LINE\n");
    rt.write("src/other.txt", "my other unsaved change\n");
    rt.verified(chalk_agent::registry::CommandKind::Test, "true", true).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;

    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nMY OWN UNSAVED LINE\nadded by the task\n", "built on top, not replaced");
    assert_eq!(rt.file("src/other.txt"), "my other unsaved change\n");
    let accepted = rt.sink.events_of(&task).into_iter().find_map(|e| match e {
        AgentEvent::TaskAccepted { dirty_files, .. } => Some(dirty_files),
        _ => None,
    });
    assert_eq!(accepted, Some(2), "the starting state is on the record");
    let change = out.changed_files.iter().find(|c| c.path == "src/app.txt").expect("listed");
    assert!(change.had_prior_changes, "{change:?}");
    assert!(!out.changed_files.iter().any(|c| c.path == "src/other.txt" && !c.had_prior_changes));
    let v = out.verification.unwrap();
    assert!(v.notes.iter().any(|n| n.contains("already had uncommitted changes")), "{:?}", v.notes);
    assert!(v.external_changes.is_empty(), "{v:?}");
    assert!(rt.git(&["stash", "list"]).is_empty());
    assert!(rt.sink.changed(&task).iter().any(|c| c.path == "src/app.txt" && c.had_prior_changes));
}

#[tokio::test]
async fn a_restart_reports_running_tasks_as_interrupted() {
    let rt = Rt::new(long_engine()).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (_handle, join) = rt.spawn(start);
    let sink = rt.sink.clone();
    let tid = task.clone();
    expect_within(LONG, "the first edit", move || sink.changed(&tid).iter().any(|c| c.path == "src/app.txt")).await;
    assert_eq!(TaskMeta::load(&rt.dev, &task).unwrap().unwrap().state, TaskState::Running);

    // The process dies: the task future is simply gone, nothing finishes it.
    join.abort();
    let _ = join.await;

    // A new process starts with the same directory and an empty sink.
    let fresh_sink = Arc::new(CollectSink::default());
    let registry = Arc::new(chalk_agent::runner::SharedRegistry::open(&rt.dev).unwrap());
    let ctx = RunnerContext::new(rt.dev.clone(), registry, rt.ctx.engines.clone(), fresh_sink.clone() as Arc<dyn chalk_agent::transport::EventSink>);
    let recovered = recover_interrupted(&ctx).await;
    assert_eq!(recovered, vec![task.clone()]);
    let out = fresh_sink.outcome(&task).expect("a Finished event");
    assert_eq!(out.state, TaskState::Interrupted);
    assert!(out.summary.contains("stopped (or was restarted)"), "{}", out.summary);
    assert_eq!(out.changed_files.len(), 1, "what was done so far is reported: {out:?}");
    assert!(out.diff.as_ref().unwrap().patch.contains("+line three"));
    assert_eq!(fresh_sink.states(&task), vec![TaskState::Interrupted]);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nline three\n", "the work so far stays in the project");
    assert_eq!(TaskMeta::load(&rt.dev, &task).unwrap().unwrap().state, TaskState::Interrupted);
    let reg = ctx.registry.lock().await;
    assert_eq!(reg.get(&rt.project_id).unwrap().previous_tasks.last().unwrap().state, Some(TaskState::Interrupted));
    drop(reg);

    // Reported once only; finished tasks are never touched.
    assert!(recover_interrupted(&ctx).await.is_empty());
    let done = Rt::new(ScriptedEngine::builder().finish("done").build()).await;
    let start = done.start(TaskKind::Inspect, "look");
    done.run(start).await;
    assert!(recover_interrupted(&done.ctx).await.is_empty());
}

#[tokio::test]
async fn a_message_from_the_person_steers_a_running_task() {
    let engine = ScriptedEngine::builder().text("Starting.").await_message().finish("Finished after steering.").build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Inspect, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    handle.send_message("Also rename the variable to total.");
    let out = within(30, "steered task", join).await.unwrap();
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert!(out.summary.contains("steering"), "{}", out.summary);
    let messages = rt.engine.messages();
    assert!(messages.iter().any(|m| m.contains("rename the variable")), "{messages:?}");
    assert!(rt.ctx.locks.active(&rt.project_id).is_empty());
}

#[tokio::test]
async fn a_transient_engine_failure_is_retried_automatically() {
    let engine = ScriptedEngine::builder()
        .fail("The model service could not be reached. Check the computer's connection and try again.")
        .finish("Recovered after a retry.")
        .build();
    let mut rt = Rt::new(engine).await;
    rt.config(|c| c.retry_base = Duration::from_millis(1));
    let start = rt.start(TaskKind::Inspect, "x");
    let task = start.task_id.clone();
    let out = within(30, "retried task", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert!(out.summary.contains("Recovered"), "{}", out.summary);
    let messages = rt.engine.messages();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("automatic retry") && messages[0].to_lowercase().contains("could not be reached"), "{}", messages[0]);
    let retries = rt
        .sink
        .events_of(&task)
        .into_iter()
        .filter(|e| matches!(e, AgentEvent::Activity { label, .. } if label.contains("Retrying automatically")))
        .count();
    assert_eq!(retries, 1, "the retry is visible to the person");
}

#[tokio::test]
async fn an_ended_task_can_be_continued_in_the_same_session() {
    // Inspect continuation: succeeds, keeps the session id, and sends the follow-up as a new turn.
    let engine = ScriptedEngine::builder().finish("Looked around.").build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Inspect, "Explain the project.");
    let task = start.task_id.clone();
    let first = within(30, "first turn", rt.run(start)).await;
    assert_eq!(first.state, TaskState::Succeeded, "{first:?}");
    let meta = TaskMeta::load(&rt.dev, &task).unwrap().unwrap();
    let sid = meta.session_id.clone().expect("a session id");
    let cont = ContinueTask {
        task_id: task.clone(),
        project_id: rt.project_id.clone(),
        kind: TaskKind::Inspect,
        message: "Now explain src/app.txt too.".into(),
        context: Some("Project notes.".into()),
        intent_paths: vec![],
        expected_branch: None,
        engine: Some("scripted".into()),
        llm: Some(llm()),
        limits: TaskLimits { max_minutes: 5, max_commands: 100 },
    };
    let (_handle, rx) = task_channel();
    let second = within(30, "continued turn", continue_task_with_control(&rt.ctx, cont, rx)).await;
    assert_eq!(second.state, TaskState::Succeeded, "{second:?}");
    let specs = rt.engine.specs();
    assert_eq!(specs.len(), 2, "a second engine run handled the message");
    assert_eq!(specs[1].resume_session.as_deref(), Some(sid.as_str()), "it resumed the earlier conversation");
    assert!(specs[1].instruction.contains("Now explain src/app.txt too."), "{}", specs[1].instruction);
    let finished = rt.sink.events_of(&task).into_iter().filter(|e| matches!(e, AgentEvent::Finished { .. })).count();
    assert_eq!(finished, 2, "both turns reported an outcome on the same task");

    // Edit continuation: a turn that broke off left its changes in the project; the next one builds
    // on them, and they still count as the task's.
    let engine = ScriptedEngine::builder().append("src/app.txt", "extra line\n").fail("the model gave up").build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Edit, "Append a line.");
    let task = start.task_id.clone();
    let first = within(30, "failed turn", rt.run(start)).await;
    assert_eq!(first.state, TaskState::Failed, "{first:?}");
    let second = within(30, "continued edit", continue_task_with_control(&rt.ctx, continue_edit(&rt, &task), task_channel().1)).await;
    let specs = rt.engine.specs();
    assert_eq!(specs[1].project_root, rt.repo);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nextra line\nextra line\n", "built on, not discarded");
    assert_eq!(second.changed_files[0].additions, 2, "both turns' changes are the task's: {second:?}");
    assert!(second.verification.unwrap().external_changes.is_empty());
}

fn continue_edit(rt: &Rt, task: &str) -> ContinueTask {
    ContinueTask {
        task_id: task.to_string(),
        project_id: rt.project_id.clone(),
        kind: TaskKind::Edit,
        message: "Keep going.".into(),
        context: None,
        intent_paths: vec![],
        expected_branch: None,
        engine: Some("scripted".into()),
        llm: Some(llm()),
        limits: TaskLimits { max_minutes: 5, max_commands: 100 },
    }
}

/// Start a task that keeps the project busy, so the next one gets a copy of its own.
async fn busy(rt: &Rt) -> (chalk_agent::runner::TaskHandle, tokio::task::JoinHandle<chalk_protocol::Outcome>) {
    let start = rt.start(TaskKind::Edit, "the first task");
    let task = start.task_id.clone();
    let running = rt.spawn(start);
    rt.wait_state(&task, TaskState::Running).await;
    let sink = rt.sink.clone();
    expect_within(LONG, "the first edit", move || sink.changed(&task).iter().any(|c| c.path == "src/app.txt")).await;
    running
}

#[tokio::test]
async fn a_second_task_works_in_a_copy_and_its_unfinished_work_can_be_picked_up() {
    let rt = Rt::new(ScriptedEngine::builder().append("src/app.txt", "more\n").delay_ms(15_000).finish("never reached").build()).await;
    let (first, first_join) = busy(&rt).await;
    let start = rt.start(TaskKind::Edit, "the second task");
    let task = start.task_id.clone();
    let (second, second_join) = rt.spawn(start);
    let (sink, tid) = (rt.sink.clone(), task.clone());
    expect_within(LONG, "the second task's edit", move || sink.changed(&tid).iter().any(|c| c.path == "src/app.txt")).await;
    let copy = rt.repo.join(".chalk-worktrees").join(&task);
    assert_eq!(rt.engine.specs()[1].project_root, copy);
    second.cancel();
    let out = within(30, "cancel", second_join).await.unwrap();
    assert!(out.summary.contains("separate copy"), "{}", out.summary);
    assert!(out.changed_files[0].had_prior_changes, "it started from the first task's unfinished work: {out:?}");
    first.cancel();
    within(30, "cancel", first_join).await.unwrap();
    assert!(copy.join("src/app.txt").is_file(), "unfinished work is kept");
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\nmore\n", "the first task's work only");

    // Follow up on it with a new task. The file has changed too much since, so the copy no longer
    // fits; the assistant is told where it is and nothing is lost.
    rt.write("src/app.txt", "something else entirely\n");
    follow_up(&rt, &task, 3).await;
    assert!(rt.engine.specs()[2].context.as_deref().unwrap().contains(&copy.display().to_string()));
    assert!(copy.is_dir());

    // With the file back as it was, the unfinished work goes straight into the project.
    rt.write("src/app.txt", "line one\nline two\nmore\n");
    follow_up(&rt, &task, 4).await;
    assert!(rt.engine.specs()[3].context.as_deref().unwrap().contains("already in the files"), "{:?}", rt.engine.specs()[3].context);
    assert!(!copy.exists(), "its work is in the project, so the copy is gone");
    assert!(rt.file("src/app.txt").starts_with("line one\nline two\nmore\nmore\n"), "{}", rt.file("src/app.txt"));
}

/// Start a task that follows up on `parent`, wait until the engine has it (as run number `n`), stop it.
async fn follow_up(rt: &Rt, parent: &str, n: usize) {
    let mut start = rt.start(TaskKind::Edit, "go on");
    start.parent_task_id = Some(parent.to_string());
    let (handle, join) = rt.spawn(start);
    let engine = rt.engine.clone();
    expect_within(LONG, "the follow-up", move || engine.specs().len() == n).await;
    handle.cancel();
    within(30, "cancel", join).await.unwrap();
}

#[tokio::test]
async fn resolving_an_approval_for_the_wrong_task_state_is_harmless() {
    // An answer that arrives after the task ended is simply dropped by the sender (the channel is closed).
    let rt = Rt::new(ScriptedEngine::builder().finish("done").build()).await;
    let (handle, rx) = chalk_agent::runner::task_channel();
    let out = chalk_agent::runner::run_task_with_control(&rt.ctx, rt.start(TaskKind::Inspect, "look"), rx).await;
    assert_eq!(out.state, TaskState::Succeeded);
    handle.resolve("apr_late", Decision::Approve);
    handle.cancel();
}

#[tokio::test]
async fn a_change_made_by_the_cli_while_the_registry_is_in_use_is_noticed_not_overwritten() {
    use chalk_agent::policy::LocalAuthority;
    use chalk_agent::registry::Registry;
    use chalk_protocol::{Capability, GrantMode};

    let rt = Rt::new(ScriptedEngine::builder().finish("done").build()).await;

    // Nothing changed behind our back: our own saves are not mistaken for somebody else's.
    {
        let mut reg = rt.ctx.registry.lock().await;
        reg.set_grant_local(&rt.project_id, Capability::Deploy, GrantMode::Deny, LocalAuthority::assert_local()).unwrap();
    }
    assert!(!rt.ctx.registry.sync().await, "a process's own write is not a reload");

    // Another process (the CLI) writes while the agent holds the registry.
    {
        let reg = rt.ctx.registry.lock().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut cli = Registry::open(&rt.dev).unwrap();
        cli.set_grant_local(&rt.project_id, Capability::Network, GrantMode::Allow, LocalAuthority::assert_local()).unwrap();
        assert_eq!(reg.get(&rt.project_id).unwrap().grants[&Capability::Network], GrantMode::Ask, "the held copy is stale");
    }
    assert!(rt.ctx.registry.sync().await, "the write made while the lock was held is picked up afterwards");
    let reg = rt.ctx.registry.lock().await;
    assert_eq!(reg.get(&rt.project_id).unwrap().grants[&Capability::Network], GrantMode::Allow);
    assert_eq!(reg.get(&rt.project_id).unwrap().grants[&Capability::Deploy], GrantMode::Deny, "and nothing else was lost");
}

#[tokio::test]
async fn the_agent_and_the_command_line_take_turns_on_the_registry() {
    use chalk_agent::runner::RegistryFileLock;

    let rt = Rt::new(ScriptedEngine::builder().finish("done").build()).await;
    {
        let _held = rt.ctx.registry.lock().await;
        assert!(RegistryFileLock::try_acquire(&rt.dev).unwrap().is_none(), "the command line has to wait while the agent changes the registry");
    }
    // flock release is immediate, but other tests run in parallel: give the OS a moment to see it.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let free = loop {
        if let Some(lock) = RegistryFileLock::try_acquire(&rt.dev).unwrap() {
            break lock;
        }
        assert!(std::time::Instant::now() < deadline, "and may go once the agent is done");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    drop(free);

    // The other way round: the agent waits for the command line, then carries on with what it left.
    let cli = RegistryFileLock::acquire_blocking(&rt.dev, Duration::from_secs(1)).expect("free");
    assert!(RegistryFileLock::acquire_blocking(&rt.dev, Duration::from_millis(100)).is_none(), "one holder at a time");
    let ctx = rt.ctx.clone();
    let id = rt.project_id.clone();
    let waiting = tokio::spawn(async move { ctx.registry.lock().await.get(&id).is_some() });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "the agent is waiting its turn");
    drop(cli);
    assert!(within(10, "the agent's turn", waiting).await.unwrap());
}
