//! The scripted engine: the test double the runner's tests are built on.

mod common;

use chalk_agent::engine::scripted::{ScriptedEngine, Step};
use chalk_agent::engine::{CodingEngine, EngineEvent, EngineRunSpec, PermissionKind};
use chalk_protocol::{LlmEndpoint, TaskKind};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc::Receiver;

fn spec(root: &Path, kind: TaskKind, allow_edit: bool, deny: &[&str]) -> EngineRunSpec {
    EngineRunSpec {
        task_id: "tsk_test".into(),
        project_root: root.to_path_buf(),
        kind,
        instruction: "do it".into(),
        context: None,
        llm: LlmEndpoint {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "tok".into(),
            model: "alias".into(),
            context_window: None,
            supports_images: false,
            expires_at: 0,
        },
        engine_home: root.join(".engine-home"),
        resume_session: None,
        deny_paths: deny.iter().map(|s| s.to_string()).collect(),
        allow_edit,
    }
}

async fn next(rx: &mut Receiver<EngineEvent>) -> EngineEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("an event in time").expect("channel open")
}

async fn until_terminal(rx: &mut Receiver<EngineEvent>) -> Vec<EngineEvent> {
    let mut out = Vec::new();
    loop {
        let ev = next(rx).await;
        let done = ev.is_terminal();
        out.push(ev);
        if done {
            return out;
        }
    }
}

#[tokio::test]
async fn plays_a_script_and_writes_real_files() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder()
        .text("Starting")
        .tool("read", "Read src/lib.rs", &["src/lib.rs"])
        .edit("src/new.rs", "pub fn x() {}\n")
        .usage(100, 20)
        .finish("All done")
        .build();
    assert_eq!(engine.id(), "scripted");
    assert!(engine.info().await.available);
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    assert!(session.take_events().is_none(), "events are taken once");
    let events = until_terminal(&mut rx).await;
    assert!(matches!(&events[0], EngineEvent::Started { session_id: Some(s) } if s == "scripted-session-1"));
    assert!(events.iter().any(|e| matches!(e, EngineEvent::Text { text } if text == "Starting")));
    assert!(events.iter().any(|e| matches!(e, EngineEvent::FileEdited { path } if path == "src/new.rs")));
    assert!(events.iter().any(|e| matches!(e, EngineEvent::Usage { input_tokens: 100, output_tokens: 20 })));
    assert!(matches!(events.last().unwrap(), EngineEvent::Finished { summary } if summary == "All done"));
    assert_eq!(events.iter().filter(|e| e.is_terminal()).count(), 1);
    assert_eq!(common::read(&repo.path, "src/new.rs"), "pub fn x() {}\n");
    assert_eq!(session.session_id().as_deref(), Some("scripted-session-1"));
    session.shutdown().await;
    assert_eq!(engine.handle().shutdowns(), 1);
    // After shutdown the channel closes.
    assert!(tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().is_none());
}

#[tokio::test]
async fn script_without_terminal_step_finishes() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().text("hi").build();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    let events = until_terminal(&mut rx).await;
    assert!(matches!(events.last().unwrap(), EngineEvent::Finished { summary } if summary == "scripted run complete"));
}

#[tokio::test]
async fn permission_blocks_until_replied_and_records_the_answer() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder()
        .ask_shell("cargo test", "3 passed")
        .ask_edit("a.txt", "hello\n")
        .finish("ok")
        .build();
    let handle = engine.handle();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    assert!(matches!(next(&mut rx).await, EngineEvent::Started { .. }));
    let EngineEvent::Permission(p) = next(&mut rx).await else { panic!("expected a permission request") };
    assert_eq!(p.kind, PermissionKind::Shell);
    assert_eq!(p.command.as_deref(), Some("cargo test"));
    // Nothing happens until the runner answers.
    assert!(tokio::time::timeout(Duration::from_millis(200), rx.recv()).await.is_err());
    session.reply_permission(&p.id, true, None).await.unwrap();
    // Answering twice, or an unknown id, is an error like the real engine.
    assert!(session.reply_permission(&p.id, true, None).await.is_err());
    assert!(session.reply_permission("nope", true, None).await.is_err());
    // The shell tool ran, then the edit asks.
    let mut finished_ok = false;
    let p2 = loop {
        match next(&mut rx).await {
            EngineEvent::ToolFinished { ok: true, detail, .. } => finished_ok = detail.as_deref() == Some("3 passed"),
            EngineEvent::Permission(p) => break p,
            _ => {}
        }
    };
    assert!(finished_ok);
    assert_eq!(p2.kind, PermissionKind::Edit);
    session.reply_permission(&p2.id, false, Some("not allowed here")).await.unwrap();
    let rest = until_terminal(&mut rx).await;
    // Denied: the tool call fails, nothing is written, the run still finishes.
    assert!(rest.iter().any(|e| matches!(e, EngineEvent::ToolFinished { ok: false, .. })));
    assert!(!rest.iter().any(|e| matches!(e, EngineEvent::FileEdited { .. })));
    assert!(matches!(rest.last().unwrap(), EngineEvent::Finished { .. }));
    assert!(!repo.path.join("a.txt").exists());
    let replies = handle.replies();
    assert_eq!(replies.len(), 2);
    assert!(replies[0].allow && !replies[1].allow);
    assert_eq!(replies[1].message.as_deref(), Some("not allowed here"));
    assert!(handle.wait_for_replies(2, Duration::from_millis(100)).await);
}

#[tokio::test]
async fn allowed_edit_writes_the_file() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().ask_edit("docs/a.txt", "hello\n").build();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    loop {
        if let EngineEvent::Permission(p) = next(&mut rx).await {
            session.reply_permission(&p.id, true, None).await.unwrap();
            break;
        }
    }
    let events = until_terminal(&mut rx).await;
    assert!(events.iter().any(|e| matches!(e, EngineEvent::FileEdited { path } if path == "docs/a.txt")));
    assert_eq!(common::read(&repo.path, "docs/a.txt"), "hello\n");
}

#[tokio::test]
async fn engine_side_policy_blocks_inspect_denied_and_escaping_paths() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder()
        .edit("src/changed.rs", "x")
        .edit(".env", "SECRET=1")
        .edit("../escape.txt", "x")
        .build();
    // Inspect: nothing is written.
    let mut s = engine.start(spec(&repo.path, TaskKind::Inspect, false, &[])).await.unwrap();
    let mut rx = s.take_events().unwrap();
    let events = until_terminal(&mut rx).await;
    assert!(!events.iter().any(|e| matches!(e, EngineEvent::FileEdited { .. })));
    assert!(!repo.path.join("src/changed.rs").exists());
    // Edit with deny_paths: only the allowed file lands; escapes never do.
    let mut s = engine.start(spec(&repo.path, TaskKind::Edit, true, &[".env"])).await.unwrap();
    let mut rx = s.take_events().unwrap();
    let events = until_terminal(&mut rx).await;
    let edited: Vec<_> = events.iter().filter_map(|e| if let EngineEvent::FileEdited { path } = e { Some(path.clone()) } else { None }).collect();
    assert_eq!(edited, vec!["src/changed.rs".to_string()]);
    assert!(!repo.path.join(".env").exists());
    assert!(!repo.path.parent().unwrap().join("escape.txt").exists());
}

#[tokio::test]
async fn a_misbehaving_engine_can_ignore_the_policy() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().edit_ignoring_policy("README.md", "hijacked\n").build();
    let mut s = engine.start(spec(&repo.path, TaskKind::Inspect, false, &[])).await.unwrap();
    let mut rx = s.take_events().unwrap();
    let _ = until_terminal(&mut rx).await;
    assert_eq!(common::read(&repo.path, "README.md"), "hijacked\n");
}

#[tokio::test]
async fn interrupt_then_message_resumes_with_the_remaining_steps() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder()
        .text("before")
        .delay(Duration::from_secs(30))
        .text("after the pause")
        .finish("resumed and done")
        .build();
    let handle = engine.handle();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    loop {
        if matches!(next(&mut rx).await, EngineEvent::Text { .. }) {
            break;
        }
    }
    session.interrupt().await;
    assert!(matches!(next(&mut rx).await, EngineEvent::Interrupted));
    assert_eq!(handle.interrupts(), 1);
    assert_eq!(session.session_id().as_deref(), Some("scripted-session-1"), "session survives an interrupt");
    session.send_message("the repository changed; re-read before continuing").await.unwrap();
    assert!(handle.wait_for_messages(1, Duration::from_secs(1)).await);
    assert_eq!(handle.messages(), vec!["the repository changed; re-read before continuing".to_string()]);
    // The 30 s delay was consumed by the interrupt; the rest runs now.
    let events = until_terminal(&mut rx).await;
    assert!(events.iter().any(|e| matches!(e, EngineEvent::Text { text } if text == "after the pause")));
    assert!(matches!(events.last().unwrap(), EngineEvent::Finished { summary } if summary == "resumed and done"));
}

#[tokio::test]
async fn interrupt_during_a_permission_wait() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().ask_shell("make", "ok").finish("never").build();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    let id = loop {
        if let EngineEvent::Permission(p) = next(&mut rx).await {
            break p.id;
        }
    };
    session.interrupt().await;
    assert!(matches!(next(&mut rx).await, EngineEvent::Interrupted));
    // The request is gone.
    assert!(session.reply_permission(&id, true, None).await.is_err());
}

#[tokio::test]
async fn await_message_parks_until_a_message() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().text("paused").await_message().finish("continued").build();
    let handle = engine.handle();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    loop {
        if matches!(next(&mut rx).await, EngineEvent::Text { .. }) {
            break;
        }
    }
    assert!(tokio::time::timeout(Duration::from_millis(200), rx.recv()).await.is_err());
    session.send_message("go on").await.unwrap();
    let events = until_terminal(&mut rx).await;
    assert!(matches!(events.last().unwrap(), EngineEvent::Finished { summary } if summary == "continued"));
    assert_eq!(handle.messages(), vec!["go on".to_string()]);
}

#[tokio::test]
async fn failure_unavailable_and_failed_start() {
    let repo = common::init_repo();
    let failing = ScriptedEngine::builder().text("x").fail("model unreachable").build();
    let mut s = failing.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = s.take_events().unwrap();
    let events = until_terminal(&mut rx).await;
    assert!(matches!(events.last().unwrap(), EngineEvent::Failed { error } if error == "model unreachable"));

    let missing = ScriptedEngine::builder().unavailable("not installed").build();
    let info = missing.info().await;
    assert!(!info.available);
    assert_eq!(info.note.as_deref(), Some("not installed"));

    let broken = ScriptedEngine::builder().fail_start("cannot start").build();
    let Err(err) = broken.start(spec(&repo.path, TaskKind::Edit, true, &[])).await else { panic!("expected a start error") };
    assert_eq!(err.0, "cannot start");
}

#[tokio::test]
async fn shutdown_during_a_turn_ends_interrupted_and_records_specs() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder().delay(Duration::from_secs(30)).build();
    let handle = engine.handle();
    let mut sp = spec(&repo.path, TaskKind::Edit, true, &[".env"]);
    sp.resume_session = Some("earlier-session".into());
    let mut session = engine.start(sp).await.unwrap();
    let mut rx = session.take_events().unwrap();
    assert!(matches!(next(&mut rx).await, EngineEvent::Started { session_id: Some(s) } if s == "earlier-session"));
    session.shutdown().await;
    session.shutdown().await; // idempotent
    assert!(matches!(next(&mut rx).await, EngineEvent::Interrupted));
    assert_eq!(handle.shutdowns(), 1);
    assert_eq!(handle.specs().len(), 1);
    assert_eq!(handle.specs()[0].deny_paths, vec![".env".to_string()]);
    assert_eq!(handle.session_ids(), vec!["earlier-session".to_string()]);
}

#[tokio::test]
async fn custom_steps_can_be_composed() {
    let repo = common::init_repo();
    let engine = ScriptedEngine::builder()
        .step(Step::Permission {
            kind: PermissionKind::Network,
            title: "Download docs".into(),
            command: Some("curl https://example.com".into()),
            paths: vec![],
            on_allow: vec![Step::Text("downloaded".into())],
            on_deny: vec![Step::Text("skipped".into())],
        })
        .finish("end")
        .build();
    let mut session = engine.start(spec(&repo.path, TaskKind::Edit, true, &[])).await.unwrap();
    let mut rx = session.take_events().unwrap();
    loop {
        if let EngineEvent::Permission(p) = next(&mut rx).await {
            assert_eq!(p.kind, PermissionKind::Network);
            session.reply_permission(&p.id, false, None).await.unwrap();
            break;
        }
    }
    let events = until_terminal(&mut rx).await;
    assert!(events.iter().any(|e| matches!(e, EngineEvent::Text { text } if text == "skipped")));
    assert!(!events.iter().any(|e| matches!(e, EngineEvent::Text { text } if text == "downloaded")));
}
