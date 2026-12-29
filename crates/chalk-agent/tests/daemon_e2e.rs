//! The daemon end to end against a mock cloud with the scripted engine: connect, hello, commands,
//! task events, the project mirror, discovery limits, narrowing-only grants, revocation, outages and
//! a clean shutdown.

mod common;

use chalk_agent::daemon::{self, DaemonError, DaemonExit};
use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_agent::policy::{AuthorizedRoots, LocalAuthority};
use chalk_agent::registry::{CommandKind, Registry};
use chalk_agent::runner::TaskMeta;
use chalk_protocol::{
    AgentEvent, ApprovalKind, Capability, Command, ContinueTask, Decision, DiscoveredProject, GrantMode, ProjectReport, TaskKind,
    TaskLimits, TaskState, default_grants,
};
use common::agent_rt::*;
use std::time::Duration;

fn quick() -> ScriptedEngine {
    ScriptedEngine::builder().finish("done").build()
}

fn long() -> ScriptedEngine {
    ScriptedEngine::builder().edit("src/app.txt", "line one\nline two\nline three\n").delay_ms(20_000).finish("never").build()
}

fn updated(rt: &DaemonRt) -> Vec<ProjectReport> {
    rt.cloud.find(|e| match e {
        AgentEvent::ProjectUpdated { project } => Some((**project).clone()),
        _ => None,
    })
}

fn authorise(rt: &DaemonRt, folder: &std::path::Path) {
    let mut roots = AuthorizedRoots::load(&rt.dev).unwrap();
    roots.add_local(folder, LocalAuthority::assert_local()).unwrap();
}

/// Ask for discovery and return the candidates of the result that arrives.
async fn discover(rt: &DaemonRt) -> Vec<DiscoveredProject> {
    let count = |rt: &DaemonRt| rt.cloud.count(|e| matches!(e, AgentEvent::DiscoveryResult { .. }));
    let before = count(rt);
    rt.cloud.push(Command::DiscoverProjects);
    rt.until("a discovery result", || count(rt) > before).await;
    rt.cloud
        .find(|e| match e {
            AgentEvent::DiscoveryResult { candidates } => Some(candidates.clone()),
            _ => None,
        })
        .pop()
        .unwrap()
}

#[tokio::test]
async fn hello_reports_the_real_state_of_this_computer() {
    let mut rt = DaemonRt::prepare(quick()).await;
    let code = rt.tmp.path.join("code");
    authorise(&rt, &code);
    rt.start();
    rt.connected().await;
    let hello = rt.cloud.hellos().remove(0);
    assert_eq!(hello.protocol, chalk_protocol::PROTOCOL_VERSION);
    assert_eq!(hello.agent_version, chalk_agent::VERSION);
    assert_eq!(hello.capabilities.features, vec!["git".to_string(), "watch".to_string()]);
    assert_eq!(hello.capabilities.max_concurrent_tasks, 3);
    assert_eq!(hello.capabilities.engines.len(), 1);
    assert_eq!(hello.capabilities.engines[0].id, "scripted");
    assert!(hello.capabilities.engines[0].available);
    assert_eq!(hello.authorized_roots, vec![chalk_agent::util::display_path(&std::fs::canonicalize(&code).unwrap())]);
    assert!(hello.running_tasks.is_empty());
    assert_eq!(hello.projects.len(), 1);
    assert_eq!(hello.projects[0].id, rt.project_id);
    assert_eq!(hello.projects[0].name, "alpha");
    assert_eq!(hello.projects[0].grants, default_grants());
    assert!(!hello.device_name.is_empty());

    // The agent says what it is doing, for `chalk-agent status`.
    rt.until("status connected", || daemon::read_status(&rt.dev).is_some_and(|s| s.state == "connected")).await;
    let status = daemon::read_status(&rt.dev).unwrap();
    assert_eq!(status.pid, std::process::id());
    assert!(status.last_contact_at.is_some());
    assert!(!serde_json::to_string(&status).unwrap().contains(DEVICE_TOKEN));
    assert_eq!(daemon::running_pid(&rt.dev), Some(std::process::id()));
    rt.stop().await.unwrap();
    assert_eq!(daemon::read_status(&rt.dev).unwrap().state, "stopped");
}

#[tokio::test]
async fn a_start_command_streams_events_and_ends_with_a_verified_outcome() {
    let engine = ScriptedEngine::builder()
        .text("Working on it.")
        .tool("read", "Read src/app.txt", &["src/app.txt"])
        .edit("src/app.txt", "line one\nline two\nline three\n")
        .finish("Added a line.")
        .build();
    let mut rt = DaemonRt::prepare(engine).await;
    {
        let mut reg = rt.registry();
        reg.record_command_result(&rt.project_id, CommandKind::Test, "true", true).unwrap();
    }
    rt.start();
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    let command = rt.cloud.push(Command::StartTask(start));

    let outcome = rt.finished(&task).await;
    assert_eq!(outcome.state, TaskState::Succeeded, "{outcome:?}");
    assert_eq!(outcome.changed_files.len(), 1);
    assert_eq!(std::fs::read_to_string(rt.repo.join("src/app.txt")).unwrap(), "line one\nline two\nline three\n");

    // The cloud received an ordered, gap-free event stream for the task.
    let events = rt.cloud.events_of(&task);
    let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(matches!(events.first().unwrap().event, AgentEvent::TaskState { state: TaskState::Preflight, .. }));
    assert!(matches!(events.last().unwrap().event, AgentEvent::Finished { .. }));
    assert!(events.iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. })));
    assert!(events.iter().any(|e| matches!(&e.event, AgentEvent::FileChanged { change, .. } if change.path == "src/app.txt")));
    assert!(!serde_json::to_string(&events).unwrap().contains("task-token-SECRET"), "the model token never leaves the agent");

    // The command was acknowledged, and the project mirror followed the task.
    rt.until("the command to be acknowledged", || rt.cloud.state().polls.last().is_some_and(|p| *p >= command.seq)).await;
    rt.until("the mirror to show the task", || {
        updated(&rt).iter().any(|p| p.id == rt.project_id && p.last_activity_at.is_some() && p.test_commands.iter().any(|c| c.last_ok == Some(true)))
    })
    .await;
    assert!(rt.rejections().is_empty(), "{:?}", rt.rejections());
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn a_command_delivered_twice_runs_once_even_across_a_restart() {
    let mut rt = DaemonRt::new(quick()).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Inspect, &[]);
    let task = start.task_id.clone();
    let first = rt.cloud.push(Command::StartTask(start));
    assert_eq!(rt.finished(&task).await.state, TaskState::Succeeded);
    let accepted = |rt: &DaemonRt| rt.cloud.count(|e| matches!(e, AgentEvent::TaskAccepted { task_id, .. } if *task_id == task));
    assert_eq!(accepted(&rt), 1);

    // The server delivers it again (same id, new sequence number).
    let again = rt.cloud.redeliver(first.seq);
    rt.until("the repeat to be acknowledged", || rt.cloud.state().polls.last().is_some_and(|p| *p >= again.seq)).await;
    assert_eq!(accepted(&rt), 1, "not run twice");
    assert_eq!(rt.engine.specs().len(), 1);

    // After a restart the handled ids are still known.
    rt.stop().await.unwrap();
    let third = rt.cloud.redeliver(first.seq);
    rt.start();
    rt.until("the repeat after the restart to be acknowledged", || rt.cloud.state().polls.last().is_some_and(|p| *p >= third.seq)).await;
    assert_eq!(accepted(&rt), 1);
    assert_eq!(rt.engine.specs().len(), 1);
    assert!(rt.rejections().is_empty(), "a repeat is ignored quietly: {:?}", rt.rejections());
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn approvals_and_cancellation_are_routed_to_the_task() {
    let engine = ScriptedEngine::builder().ask_shell("git reset --hard HEAD", "").finish("done").build();
    let mut rt = DaemonRt::new(engine).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &[]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("an approval request at the cloud", || rt.cloud.count(|e| matches!(e, AgentEvent::ApprovalRequested { .. })) == 1).await;
    let approval = rt
        .cloud
        .find(|e| match e {
            AgentEvent::ApprovalRequested { approval, .. } => Some(approval.clone()),
            _ => None,
        })
        .remove(0);
    assert_eq!(approval.kind, ApprovalKind::Destructive);

    // An answer for a task that is not running is refused, with the reason.
    let stray = rt.cloud.push(Command::ResolveApproval { task_id: "tsk_nope".into(), approval_id: "apr_x".into(), decision: Decision::Approve, answer: None });
    rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == stray.id)).await;
    assert!(rt.engine.replies().is_empty(), "the real approval is still waiting");

    rt.cloud.push(Command::ResolveApproval { task_id: task.clone(), approval_id: approval.id.clone(), decision: Decision::Approve, answer: None });
    assert_ne!(rt.finished(&task).await.state, TaskState::Rejected);
    assert!(rt.engine.replies()[0].allow);
    assert!(rt.cloud.events_of(&task).iter().any(|e| matches!(&e.event, AgentEvent::ApprovalResolved { decision: Decision::Approve, .. })));
    rt.stop().await.unwrap();

    // Cancel.
    let mut rt = DaemonRt::new(long()).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the first edit", || rt.cloud.events_of(&task).iter().any(|e| matches!(e.event, AgentEvent::FileChanged { .. }))).await;
    rt.cloud.push(Command::CancelTask { task_id: task.clone() });
    assert_eq!(rt.finished(&task).await.state, TaskState::Cancelled);
    let unknown = rt.cloud.push(Command::CancelTask { task_id: task.clone() });
    rt.until("a rejection of the late cancel", || rt.rejections().iter().any(|(id, _)| *id == unknown.id)).await;
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn messages_steer_a_live_task_and_continue_it_after_it_ended() {
    let engine = ScriptedEngine::builder().text("Waiting for a message.").await_message().finish("Turn done.").build();
    let mut rt = DaemonRt::new(engine).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Inspect, &[]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the task running", || {
        rt.cloud
            .events_of(&task)
            .iter()
            .any(|e| matches!(e.event, AgentEvent::TaskState { state: TaskState::Running, .. }))
    })
    .await;
    rt.cloud.push(Command::SteerTask { task_id: task.clone(), message: "Steer the first turn".into() });
    rt.until("the first turn to end", || {
        rt.cloud.events_of(&task).iter().filter(|e| matches!(e.event, AgentEvent::Finished { .. })).count() == 1
    })
    .await;
    assert_eq!(rt.engine.messages(), vec!["Steer the first turn".to_string()]);

    let cont = ContinueTask {
        task_id: task.clone(),
        project_id: rt.project_id.clone(),
        kind: TaskKind::Inspect,
        message: "Keep going in the same chat.".into(),
        context: None,
        intent_paths: vec![],
        expected_branch: None,
        engine: Some("scripted".into()),
        llm: Some(llm()),
        limits: TaskLimits { max_minutes: 5, max_commands: 100 },
    };
    rt.cloud.push(Command::ContinueTask(cont));
    rt.until("the continuation to start", || {
        rt.cloud
            .events_of(&task)
            .iter()
            .filter(|e| matches!(e.event, AgentEvent::TaskState { state: TaskState::Running, .. }))
            .count()
            >= 2
    })
    .await;
    rt.cloud.push(Command::SteerTask { task_id: task.clone(), message: "Steer the second turn".into() });
    rt.until("the second turn to end", || {
        rt.cloud.events_of(&task).iter().filter(|e| matches!(e.event, AgentEvent::Finished { .. })).count() == 2
    })
    .await;
    assert_eq!(
        rt.engine.messages(),
        vec!["Steer the first turn".to_string(), "Steer the second turn".to_string()]
    );
    // The second engine run resumed the session id the first one reported.
    let ids = rt.engine.session_ids();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1], "continuation resumed the same coding session");
    assert!(rt.rejections().is_empty(), "{:?}", rt.rejections());
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn the_concurrency_cap_and_duplicate_task_ids_are_enforced() {
    let engine = ScriptedEngine::builder().delay_ms(1200).finish("done").build();
    let mut rt = DaemonRt::prepare(engine).await;
    rt.config.max_concurrent_tasks = 1;
    rt.config.max_waiting_tasks = 0;
    rt.start();
    rt.connected().await;
    let first = rt.start_command(TaskKind::Inspect, &[]);
    let first_id = first.task_id.clone();
    rt.cloud.push(Command::StartTask(first.clone()));
    rt.until("the first task to run", || rt.cloud.events_of(&first_id).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. }))).await;

    // A second task does not fit: it is refused with an explanation (a Rejected task, not silence).
    let second = rt.start_command(TaskKind::Inspect, &[]);
    let second_id = second.task_id.clone();
    rt.cloud.push(Command::StartTask(second));
    let outcome = rt.finished(&second_id).await;
    assert_eq!(outcome.state, TaskState::Rejected);
    assert!(outcome.error.unwrap().contains("already running 1 task"), "{:?}", outcome.summary);

    // The same task id while it runs: refused as a command, the running task is untouched.
    let dup = rt.cloud.push(Command::StartTask(first.clone()));
    rt.until("the duplicate to be rejected", || rt.rejections().iter().any(|(id, _)| *id == dup.id)).await;
    assert!(rt.rejections().iter().any(|(_, r)| r.contains("already running")));
    assert_eq!(rt.finished(&first_id).await.state, TaskState::Succeeded);

    // And after it finished, a new command reusing its id is also refused.
    let late = rt.cloud.push(Command::StartTask(first));
    rt.until("the late duplicate to be rejected", || rt.rejections().iter().any(|(id, _)| *id == late.id)).await;
    assert!(rt.rejections().iter().any(|(id, r)| *id == late.id && r.contains("already handled")), "{:?}", rt.rejections());
    assert_eq!(rt.cloud.count(|e| matches!(e, AgentEvent::TaskAccepted { task_id, .. } if *task_id == first_id)), 1);
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn a_task_beyond_the_cap_waits_its_turn_and_can_be_cancelled_while_it_waits() {
    let engine = ScriptedEngine::builder().delay_ms(1500).finish("done").build();
    let mut rt = DaemonRt::prepare(engine).await;
    rt.config.max_concurrent_tasks = 1;
    rt.config.max_waiting_tasks = 2;
    rt.start();
    rt.connected().await;
    let first = rt.start_command(TaskKind::Inspect, &[]);
    let first_id = first.task_id.clone();
    rt.cloud.push(Command::StartTask(first));
    rt.until("the first task to run", || rt.cloud.events_of(&first_id).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. }))).await;

    // The second waits (reported as queued, not started) and runs once the first is done.
    let second = rt.start_command(TaskKind::Inspect, &[]);
    let second_id = second.task_id.clone();
    rt.cloud.push(Command::StartTask(second));
    rt.until("the second task to be queued", || {
        rt.cloud.events_of(&second_id).iter().any(|e| matches!(e.event, AgentEvent::TaskState { state: TaskState::Queued, .. }))
    })
    .await;
    assert!(!rt.cloud.events_of(&second_id).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. })));

    // A third waits too, and is cancelled before it starts.
    let third = rt.start_command(TaskKind::Inspect, &[]);
    let third_id = third.task_id.clone();
    rt.cloud.push(Command::StartTask(third));
    rt.until("the third task to be queued", || {
        rt.cloud.events_of(&third_id).iter().any(|e| matches!(e.event, AgentEvent::TaskState { state: TaskState::Queued, .. }))
    })
    .await;
    rt.cloud.push(Command::CancelTask { task_id: third_id.clone() });
    let cancelled = rt.finished(&third_id).await;
    assert_eq!(cancelled.state, TaskState::Rejected);
    assert!(cancelled.summary.contains("Cancelled before it started"), "{cancelled:?}");

    assert_eq!(rt.finished(&first_id).await.state, TaskState::Succeeded);
    assert_eq!(rt.finished(&second_id).await.state, TaskState::Succeeded);
    assert_eq!(rt.cloud.count(|e| matches!(e, AgentEvent::TaskAccepted { task_id, .. } if *task_id == third_id)), 0);
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn a_finished_task_frees_its_slot_before_the_cloud_hears_it_ended() {
    // Chalk treats `Finished` as "this computer is free again" and may send the next command at
    // once: with room for one task at a time, none of these follow-ups may be turned away, and the
    // project can be disconnected right after its last task ended.
    let mut rt = DaemonRt::prepare(quick()).await;
    rt.config.max_concurrent_tasks = 1;
    rt.start();
    rt.connected().await;
    for round in 0..8 {
        let start = rt.start_command(TaskKind::Inspect, &[]);
        let task = start.task_id.clone();
        rt.cloud.push(Command::StartTask(start));
        let outcome = rt.finished(&task).await;
        assert_eq!(outcome.state, TaskState::Succeeded, "round {round}: {outcome:?}");
    }
    assert!(rt.rejections().is_empty(), "{:?}", rt.rejections());
    rt.cloud.push(Command::DisconnectProject { project_id: rt.project_id.clone() });
    rt.until("ProjectRemoved", || rt.cloud.count(|e| matches!(e, AgentEvent::ProjectRemoved { .. })) >= 1).await;
    assert!(rt.rejections().is_empty(), "{:?}", rt.rejections());
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn discovery_stays_inside_the_folders_the_person_authorised() {
    let mut rt = DaemonRt::prepare(quick()).await;
    plain_repo(&rt.tmp.path.join("code/nested"), "beta");
    plain_repo(&rt.tmp.path.join("elsewhere"), "gamma");
    rt.start();
    rt.connected().await;

    // Nothing authorised yet: refused, and nothing was scanned.
    let first = rt.cloud.push(Command::DiscoverProjects);
    rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == first.id)).await;
    assert!(rt.rejections()[0].1.contains("No folders are authorised"), "{:?}", rt.rejections());
    assert_eq!(rt.cloud.count(|e| matches!(e, AgentEvent::DiscoveryResult { .. })), 0);

    // The person authorises ~/code on the computer (the CLI's job); the cloud cannot.
    authorise(&rt, &rt.tmp.path.join("code"));
    let before = rt.cloud.state().claims.len();
    let candidates = discover(&rt).await;
    let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"beta"), "{names:?}");
    assert!(!names.contains(&"gamma"), "a repository outside the authorised folders is never reported: {names:?}");
    assert_eq!(rt.cloud.state().claims.len(), before);
    assert!(candidates.iter().all(|c| c.candidate_id != c.display_path && !c.candidate_id.contains('/')), "ids are opaque: {candidates:?}");

    // Connecting works only through a candidate id of that scan, never through a path.
    let gamma_path = rt.tmp.path.join("elsewhere/gamma").to_string_lossy().into_owned();
    for bad in [gamma_path.clone(), "cand_made_up".to_string(), "../elsewhere/gamma".to_string()] {
        let command = rt.cloud.push(Command::ConnectDiscovered { candidate_id: bad.clone() });
        rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == command.id)).await;
    }
    assert_eq!(rt.registry().len(), 1, "nothing was connected");
    let beta = candidates.iter().find(|c| c.name == "beta").unwrap();
    rt.cloud.push(Command::ConnectDiscovered { candidate_id: beta.candidate_id.clone() });
    rt.until("beta in the mirror", || updated(&rt).iter().any(|p| p.name == "beta")).await;
    let reg = rt.registry();
    assert_eq!(reg.len(), 2);
    assert!(reg.list().iter().all(|p| !p.path.to_string_lossy().contains("gamma")));
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn the_cloud_can_tighten_a_grant_but_never_widen_it() {
    let mut rt = DaemonRt::new(quick()).await;
    rt.connected().await;
    let grants = |rt: &DaemonRt| rt.registry().get(&rt.project_id).unwrap().grants.clone();
    assert_eq!(grants(&rt)[&Capability::Network], GrantMode::Ask);

    // Widening is refused with a notice; the grant stays.
    rt.cloud.push(Command::SetGrant { project_id: rt.project_id.clone(), capability: Capability::Network, mode: GrantMode::Allow });
    rt.until("a notice", || !rt.notices().is_empty()).await;
    assert!(rt.notices()[0].contains("only make permissions stricter"), "{:?}", rt.notices());
    assert_eq!(grants(&rt)[&Capability::Network], GrantMode::Ask);

    // Tightening works and the mirror shows it.
    rt.cloud.push(Command::SetGrant { project_id: rt.project_id.clone(), capability: Capability::EditFiles, mode: GrantMode::Deny });
    rt.until("the mirror to show the new grant", || {
        updated(&rt).iter().any(|p| p.grants.get(&Capability::EditFiles) == Some(&GrantMode::Deny))
    })
    .await;
    assert_eq!(grants(&rt)[&Capability::EditFiles], GrantMode::Deny);

    // Loosening it again is ignored too, and an Edit task is now refused.
    rt.cloud.push(Command::SetGrant { project_id: rt.project_id.clone(), capability: Capability::EditFiles, mode: GrantMode::Allow });
    rt.until("a second notice", || rt.notices().len() >= 2).await;
    assert_eq!(grants(&rt)[&Capability::EditFiles], GrantMode::Deny);
    let start = rt.start_command(TaskKind::Edit, &[]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    let out = rt.finished(&task).await;
    assert_eq!(out.state, TaskState::Rejected);
    assert!(out.error.unwrap().contains("Editing files is turned off"));

    // A grant for a project that does not exist is a rejection, not a crash.
    let bogus = rt.cloud.push(Command::SetGrant { project_id: "prj_nope".into(), capability: Capability::Deploy, mode: GrantMode::Deny });
    rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == bogus.id)).await;
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn relocating_works_only_to_a_discovered_candidate_with_the_same_identity() {
    let mut rt = DaemonRt::prepare(quick()).await;
    plain_repo(&rt.tmp.path.join("code"), "gamma"); // a different repository, also in the authorised folder
    authorise(&rt, &rt.tmp.path.join("code"));
    rt.start();
    rt.connected().await;

    // The project moves on disk.
    let moved = rt.tmp.path.join("code/alpha-moved");
    std::fs::rename(&rt.repo, &moved).unwrap();
    rt.cloud.push(Command::RefreshProject { project_id: rt.project_id.clone() });
    rt.until("the project to be unavailable", || {
        rt.registry().get(&rt.project_id).unwrap().freshness == chalk_protocol::Freshness::Unavailable
    })
    .await;

    // A made-up candidate, a path, and a candidate of a different repository are all refused.
    let candidates = discover(&rt).await;
    let home = candidates.iter().find(|c| c.name == "alpha-moved").expect("the moved folder is found");
    assert_eq!(home.matches_project.as_deref(), Some(rt.project_id.as_str()));
    let gamma = candidates.iter().find(|c| c.name == "gamma").unwrap();
    assert_eq!(gamma.matches_project, None);
    for bad in ["cand_made_up".to_string(), moved.to_string_lossy().into_owned(), gamma.candidate_id.clone()] {
        let command = rt.cloud.push(Command::RelocateProject { project_id: rt.project_id.clone(), candidate_id: bad });
        rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == command.id)).await;
    }
    assert_eq!(rt.registry().get(&rt.project_id).unwrap().path, std::fs::canonicalize(&rt.repo).unwrap_or(rt.repo.clone()), "still pointing at the old place");

    // The right candidate works.
    rt.cloud.push(Command::RelocateProject { project_id: rt.project_id.clone(), candidate_id: home.candidate_id.clone() });
    rt.until("the project to be found again", || {
        let reg = rt.registry();
        let p = reg.get(&rt.project_id).unwrap();
        p.path == std::fs::canonicalize(&moved).unwrap() && p.freshness != chalk_protocol::Freshness::Unavailable
    })
    .await;
    rt.until("the mirror to show the new place", || {
        updated(&rt).iter().any(|p| p.id == rt.project_id && p.display_path.ends_with("alpha-moved"))
    })
    .await;
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn refresh_and_disconnect_commands_keep_the_mirror_in_step() {
    let mut rt = DaemonRt::new(long()).await;
    rt.connected().await;
    let unknown = rt.cloud.push(Command::RefreshProject { project_id: "prj_nope".into() });
    rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == unknown.id)).await;

    // A change on disk shows up after a refresh.
    rt.cloud.push(Command::RefreshProject { project_id: rt.project_id.clone() });
    chalk_agent_git(&rt.repo, &["checkout", "-q", "-b", "feature"]);
    rt.until("the new branch in the mirror", || {
        updated(&rt).iter().any(|p| p.git.as_ref().and_then(|g| g.branch.as_deref()) == Some("feature"))
    })
    .await;
    chalk_agent_git(&rt.repo, &["checkout", "-q", "main"]);

    // A running task blocks disconnecting its project.
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the task to run", || rt.cloud.events_of(&task).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. }))).await;
    let blocked = rt.cloud.push(Command::DisconnectProject { project_id: rt.project_id.clone() });
    rt.until("a rejection", || rt.rejections().iter().any(|(id, _)| *id == blocked.id)).await;
    assert_eq!(rt.registry().len(), 1);
    rt.cloud.push(Command::CancelTask { task_id: task.clone() });
    rt.finished(&task).await;

    rt.cloud.push(Command::DisconnectProject { project_id: rt.project_id.clone() });
    rt.until("ProjectRemoved", || rt.cloud.count(|e| matches!(e, AgentEvent::ProjectRemoved { project_id } if *project_id == rt.project_id)) >= 1).await;
    assert_eq!(rt.registry().len(), 0);
    assert!(rt.repo.join("README.md").exists(), "disconnecting never touches the files");
    rt.stop().await.unwrap();
}

fn chalk_agent_git(dir: &std::path::Path, args: &[&str]) {
    common::git(dir, args);
}

#[tokio::test]
async fn changes_made_by_the_local_cli_reach_the_cloud() {
    let mut rt = DaemonRt::new(quick()).await;
    rt.connected().await;
    // Another process (the CLI) connects a second project, widens a grant and later removes it.
    let second = plain_repo(&rt.tmp.path.join("code"), "second");
    let id = {
        let (_lock, mut reg) = cli_registry(&rt.dev).await;
        reg.connect(&second).await.unwrap().id().to_string()
    };
    rt.until("the new project in the mirror", || updated(&rt).iter().any(|p| p.id == id)).await;
    {
        let (_lock, mut reg) = cli_registry(&rt.dev).await;
        reg.set_grant_local(&id, Capability::Network, GrantMode::Allow, LocalAuthority::assert_local()).unwrap();
    }
    rt.until("the widened grant in the mirror", || {
        updated(&rt).iter().any(|p| p.id == id && p.grants.get(&Capability::Network) == Some(&GrantMode::Allow))
    })
    .await;
    {
        let (_lock, mut reg) = cli_registry(&rt.dev).await;
        reg.disconnect(&id).unwrap();
    }
    rt.until("ProjectRemoved", || rt.cloud.count(|e| matches!(e, AgentEvent::ProjectRemoved { project_id } if *project_id == id)) >= 1).await;
    // The daemon's own writes did not undo the local ones.
    let reg = Registry::open(&rt.dev).unwrap();
    assert!(reg.get(&id).is_none() && reg.get(&rt.project_id).is_some());
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn a_revoked_token_stops_the_agent_with_a_clear_message() {
    let mut rt = DaemonRt::prepare(quick()).await;
    rt.cloud.faults().revoked = true;
    rt.start();
    let exit = rt.wait_exit().await.unwrap();
    match exit {
        DaemonExit::Revoked(message) => {
            assert!(message.contains("no longer paired") && message.contains("chalk-agent pair"), "{message}");
            assert!(!message.contains(DEVICE_TOKEN));
        }
        other => panic!("{other:?}"),
    }
    assert!(rt.dev.load_credentials().unwrap().is_none(), "the dead token was forgotten");
    assert_eq!(daemon::read_status(&rt.dev).unwrap().state, "revoked");
    let log = std::fs::read_to_string(rt.dev.logs_dir().join("agent.log")).unwrap();
    assert!(!log.contains(DEVICE_TOKEN), "the token never reaches the log");
    assert!(log.contains("no longer paired"));

    // Revoked while running: the next contact stops it, and running tasks are wound down first.
    let mut rt = DaemonRt::new(long()).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the task to run", || rt.cloud.events_of(&task).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. }))).await;
    rt.cloud.faults().revoked = true;
    assert!(matches!(rt.wait_exit().await.unwrap(), DaemonExit::Revoked(_)));
    let meta = TaskMeta::load(&rt.dev, &task).unwrap().unwrap();
    assert_eq!(meta.state, TaskState::Interrupted, "the task was stopped cleanly, its work kept");
    let kept = rt.repo.join(".chalk-worktrees").join(&task).join("src/app.txt");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "line one\nline two\nline three\n", "the work stays in its worktree");
    assert_eq!(std::fs::read_to_string(rt.repo.join("src/app.txt")).unwrap(), "line one\nline two\n", "the project was not touched by an unfinished task");
}

#[tokio::test]
async fn a_pro_problem_slows_the_agent_down_and_shows_the_servers_message() {
    let mut rt = DaemonRt::prepare(quick()).await;
    let message = "Your Chalk Pro subscription is paused.";
    rt.cloud.faults().pro = Some(("pro_suspended".into(), message.into()));
    rt.start();
    rt.until("the waiting state", || {
        daemon::read_status(&rt.dev).is_some_and(|s| s.state == "waiting" && s.message.as_deref() == Some(message))
    })
    .await;
    rt.until("repeated attempts", || rt.cloud.state().bearers.len() >= 3).await;
    assert!(rt.cloud.hellos().is_empty());
    assert_eq!(daemon::running_pid(&rt.dev), Some(std::process::id()), "the agent keeps running");
    let log = std::fs::read_to_string(rt.dev.logs_dir().join("agent.log")).unwrap();
    assert!(log.contains(message));

    // When the subscription is back the agent connects by itself.
    rt.cloud.faults().pro = None;
    rt.connected().await;
    rt.until("connected", || daemon::read_status(&rt.dev).is_some_and(|s| s.state == "connected")).await;
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn an_outage_during_a_task_loses_nothing_and_the_agent_says_hello_again() {
    let engine = ScriptedEngine::builder().text("Starting.").delay_ms(900).edit("src/app.txt", "line one\nline two\nline three\n").finish("Done.").build();
    let mut rt = DaemonRt::new(engine).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the task to start", || rt.cloud.events_of(&task).iter().any(|e| matches!(e.event, AgentEvent::TaskAccepted { .. }))).await;

    rt.cloud.stop();
    // The task carries on and finishes while the cloud is unreachable.
    rt.until("the task to finish locally", || {
        TaskMeta::load(&rt.dev, &task).unwrap().is_some_and(|m| m.state.is_final())
    })
    .await;
    assert!(rt.cloud.finished(&task).is_none(), "nothing could be delivered yet");
    rt.until("the agent to notice", || daemon::read_status(&rt.dev).is_some_and(|s| s.state == "offline")).await;
    assert!(daemon::read_status(&rt.dev).unwrap().queued_events > 0);

    rt.cloud.restart().await;
    let outcome = rt.finished(&task).await;
    assert_ne!(outcome.state, TaskState::Rejected);
    let seqs: Vec<u64> = rt.cloud.events_of(&task).iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>(), "no gaps, no reordering, no duplicates");
    assert_eq!(rt.cloud.state().duplicates, 0);
    assert!(rt.cloud.hellos().len() >= 2, "hello is sent again on every reconnect");
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn a_graceful_shutdown_interrupts_running_tasks_and_flushes_the_outbox() {
    let mut rt = DaemonRt::new(long()).await;
    rt.connected().await;
    let start = rt.start_command(TaskKind::Edit, &["src/app.txt"]);
    let task = start.task_id.clone();
    rt.cloud.push(Command::StartTask(start));
    rt.until("the first edit", || rt.cloud.events_of(&task).iter().any(|e| matches!(e.event, AgentEvent::FileChanged { .. }))).await;

    let exit = rt.stop().await.unwrap();
    assert_eq!(exit, DaemonExit::Shutdown);
    let outcome = rt.cloud.finished(&task).expect("the interruption reached the cloud before the agent exited");
    assert_eq!(outcome.state, TaskState::Interrupted);
    assert_eq!(outcome.changed_files.len(), 1, "the work so far is reported");
    let kept = rt.repo.join(".chalk-worktrees").join(&task).join("src/app.txt");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "line one\nline two\nline three\n", "the work stays in its worktree");
    assert_eq!(std::fs::read_to_string(rt.repo.join("src/app.txt")).unwrap(), "line one\nline two\n", "the project was not touched by an unfinished task");
    assert_eq!(rt.engine.shutdowns(), 1);
    assert!(chalk_agent::tasklock::LockManager::new(&rt.dev).active(&rt.project_id).is_empty());
}

#[tokio::test]
async fn tasks_left_running_by_a_previous_process_are_reported_interrupted_on_start() {
    let mut rt = DaemonRt::prepare(quick()).await;
    let mut meta = TaskMeta::new("tsk_left_behind", &rt.project_id, TaskKind::Edit, "an old task");
    meta.state = TaskState::Running;
    meta.save(&rt.dev).unwrap();
    rt.start();
    let outcome = rt.finished("tsk_left_behind").await;
    assert_eq!(outcome.state, TaskState::Interrupted);
    assert!(rt.cloud.hellos()[0].running_tasks.is_empty(), "the hello does not claim tasks that are not running");
    rt.stop().await.unwrap();
}

#[tokio::test]
async fn one_agent_per_directory_and_pairing_is_required() {
    let mut rt = DaemonRt::new(quick()).await;
    rt.connected().await;
    let second = daemon::run(rt.dev.clone(), chalk_agent::runner::EngineSet::new(), common::agent_rt::fast_daemon_config(), async {}).await;
    assert!(matches!(second, Err(DaemonError::AlreadyRunning(Some(pid))) if pid == std::process::id()), "{second:?}");
    rt.stop().await.unwrap();

    let tmp = common::tmp();
    let dev = chalk_agent::devdir::DevDir::open(tmp.path.join("unpaired")).unwrap();
    let result = daemon::run(dev, chalk_agent::runner::EngineSet::new(), common::agent_rt::fast_daemon_config(), async {}).await;
    assert!(matches!(result, Err(DaemonError::NotPaired)), "{result:?}");
    let _ = Duration::from_secs(0);
}
