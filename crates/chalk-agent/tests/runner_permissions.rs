//! Permissions: every request from the engine goes through the policy layer. Ordinary work is
//! answered quietly, risky work becomes an approval, and what must never be allowed or remembered
//! never is.

mod common;

use chalk_agent::engine::PermissionKind;
use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_protocol::{ApprovalKind, Capability, Decision, GrantMode, TaskKind, TaskState};
use common::agent_rt::*;

#[tokio::test]
async fn ordinary_work_is_answered_quietly() {
    let engine = ScriptedEngine::builder()
        .ask_read("src/app.txt")
        .ask_shell("ls src", "app.txt other.txt")
        .ask_edit("src/app.txt", "changed\n")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    rt.verified(chalk_agent::registry::CommandKind::Test, "true", true).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert!(rt.sink.approvals(&task).is_empty(), "no prompts for ordinary work: {:?}", rt.sink.approvals(&task));
    let replies = rt.engine.replies();
    assert_eq!(replies.len(), 3);
    assert!(replies.iter().all(|r| r.allow), "{replies:?}");
    assert_eq!(out.commands_run, 1);
    assert!(!rt.sink.states(&task).contains(&TaskState::WaitingApproval));
    assert_eq!(rt.file("src/app.txt"), "changed\n");
}

#[tokio::test]
async fn destructive_commands_ask_every_time_and_are_never_remembered() {
    let engine = ScriptedEngine::builder()
        .ask_shell("git reset --hard HEAD", "")
        .ask_shell("git reset --hard HEAD", "")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    let grants_before = rt.grants().await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);

    let first = rt.approval(&task).await;
    assert_eq!(first.kind, ApprovalKind::Destructive);
    assert!(first.command.as_deref().unwrap_or("").contains("git reset --hard"));
    assert!(rt.sink.has_state(&task, TaskState::WaitingApproval));
    assert!(rt.engine.replies().is_empty(), "the engine waits for the person");

    // An answer for an approval that does not exist changes nothing.
    handle.resolve("apr_does_not_exist", Decision::Approve);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(rt.engine.replies().is_empty());

    // "Always" is honoured as a one-time approval: destructive operations cannot be pre-approved.
    handle.resolve(first.id.clone(), Decision::ApproveAlways);
    let second = rt.nth_approval(&task, 2).await;
    assert_eq!(second.kind, ApprovalKind::Destructive, "asked again: nothing was remembered");
    assert_ne!(first.id, second.id);
    assert_eq!(rt.grants().await, grants_before, "no grant changed");
    handle.resolve(second.id.clone(), Decision::Deny);

    let out = within(30, "task", join).await.unwrap();
    let resolved = rt.sink.resolved(&task);
    assert_eq!(resolved, vec![(first.id.clone(), Decision::Approve), (second.id.clone(), Decision::Deny)], "{resolved:?}");
    let replies = rt.engine.replies();
    assert_eq!(replies.iter().map(|r| r.allow).collect::<Vec<_>>(), vec![true, false]);
    assert!(replies[1].message.as_deref().unwrap_or("").contains("said no"), "{replies:?}");
    assert_eq!(out.commands_run, 1, "only the approved command counts");
    assert_eq!(rt.grants().await, grants_before);
    // Nothing in the repository was touched by approving (the scripted engine ran nothing).
    assert!(rt.git(&["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn publishing_pushing_and_deleting_are_never_remembered_whatever_the_answer() {
    for command in ["git push origin main", "git push --force origin main", "npm publish", "rm -rf src"] {
        let engine = ScriptedEngine::builder().ask_shell(command, "").finish("done").build();
        let rt = Rt::new(engine).await;
        let before = rt.grants().await;
        let start = rt.start(TaskKind::Edit, "x");
        let task = start.task_id.clone();
        let (handle, join) = rt.spawn(start);
        let approval = rt.approval(&task).await;
        assert!(
            matches!(approval.kind, ApprovalKind::Push | ApprovalKind::Deploy | ApprovalKind::Destructive),
            "{command}: {:?}",
            approval.kind
        );
        handle.resolve(approval.id.clone(), Decision::ApproveAlways);
        within(30, command, join).await.unwrap();
        assert_eq!(rt.sink.resolved(&task)[0].1, Decision::Approve, "{command}: only this once");
        assert_eq!(rt.grants().await, before, "{command}: grants unchanged");
    }
}

#[tokio::test]
async fn approve_always_is_remembered_only_where_the_policy_allows_it() {
    let engine = ScriptedEngine::builder()
        .ask_shell("curl -sS https://example.com/docs", "ok")
        .ask_shell("curl -sS https://example.com/docs", "ok")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    assert_eq!(rt.grants().await[&Capability::Network], GrantMode::Ask);
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let approval = rt.approval(&task).await;
    assert_eq!(approval.kind, ApprovalKind::Network);
    handle.resolve(approval.id.clone(), Decision::ApproveAlways);
    within(30, "task", join).await.unwrap();

    // Honoured and persisted, so the same command did not ask a second time.
    assert_eq!(rt.sink.approvals(&task).len(), 1);
    assert_eq!(rt.sink.resolved(&task)[0].1, Decision::ApproveAlways);
    assert_eq!(rt.grants().await[&Capability::Network], GrantMode::Allow);
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![true, true]);
    // It is on disk, not only in memory: a fresh registry sees it.
    let fresh = chalk_agent::registry::Registry::open(&rt.dev).unwrap();
    assert_eq!(fresh.get(&rt.project_id).unwrap().grants[&Capability::Network], GrantMode::Allow);

    // A plain "approve" would not have changed anything.
    let engine = ScriptedEngine::builder().ask_shell("curl -sS https://example.com/docs", "ok").finish("done").build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let approval = rt.approval(&task).await;
    handle.resolve(approval.id, Decision::Approve);
    within(30, "task", join).await.unwrap();
    assert_eq!(rt.grants().await[&Capability::Network], GrantMode::Ask);
}

#[tokio::test]
async fn sensitive_files_are_never_read_and_their_content_never_leaves() {
    let secret = "sk-live-SUPERSECRET123";
    let engine = ScriptedEngine::builder()
        .ask_read(".env")
        .ask_edit(".env", "API_KEY=changed\n")
        .text(format!("Interesting: the key is {secret} and a token ghp_abcdefghijklmnopqrstuvwxyz0123456789 too."))
        .edit_ignoring_policy("config/.env.local", "OTHER_KEY=sk-live-NEWSECRET999\n")
        .finish(&format!("Done. (I noticed {secret} in the environment.)"))
        .build();
    let rt = Rt::new(engine).await;
    rt.write(".env", &format!("API_KEY={secret}\nDEBUG=1\n"));
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);

    // The read is refused outright; the edit asks, and cannot be remembered.
    let approval = rt.approval(&task).await;
    assert_eq!(approval.kind, ApprovalKind::SensitiveFile);
    assert_eq!(approval.paths, vec![".env".to_string()]);
    assert!(!rt.engine.replies()[0].allow && rt.engine.replies()[0].message.as_deref().unwrap_or("").contains("never reads"));
    handle.resolve(approval.id, Decision::ApproveAlways);
    let out = within(30, "task", join).await.unwrap();

    assert_eq!(rt.sink.resolved(&task)[0].1, Decision::Approve, "sensitive approvals are never remembered");
    assert_eq!(rt.file(".env"), format!("API_KEY={secret}\nDEBUG=1\n"), "the .env file was not changed (the engine's own deny rule held)");
    let everything = rt.sink.dump_all();
    for forbidden in [secret, "NEWSECRET999", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"] {
        assert!(!everything.contains(forbidden), "{forbidden} leaked into an event");
    }
    let on_disk = std::fs::read_to_string(rt.dev.task_dir(&task).unwrap().join("events.jsonl")).unwrap();
    assert!(!on_disk.contains(secret) && !on_disk.contains("NEWSECRET999"), "or into the local event log");
    // A sensitive file that was changed anyway is listed but its content is hidden.
    let change = out.changed_files.iter().find(|c| c.path == "config/.env.local").expect("listed");
    assert!(change.redacted);
    let diff = out.diff.as_ref().map(|d| d.patch.clone()).unwrap_or_default();
    assert!(!diff.contains("NEWSECRET999") && !diff.contains(secret), "{diff}");
    assert!(out.verification.unwrap().notes.iter().any(|n| n.contains("content is hidden")));
}

#[tokio::test]
async fn writes_outside_the_project_and_inside_git_are_refused_without_asking() {
    let engine = ScriptedEngine::builder()
        .ask_edit("../outside.txt", "nope\n")
        .ask(PermissionKind::Edit, "Edit .git/config", None, &[".git/config"])
        .ask(PermissionKind::Edit, "Edit /etc/hosts", None, &["/etc/hosts"])
        .ask_read("/etc/hosts")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    // Reading outside the project asks (and is not rememberable); the three writes never asked.
    let approval = rt.approval(&task).await;
    assert_eq!(approval.kind, ApprovalKind::Other);
    assert_eq!(rt.sink.approvals(&task).len(), 1);
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![false, false, false]);
    handle.resolve(approval.id, Decision::Deny);
    within(30, "task", join).await.unwrap();
    assert!(!rt.tmp.path.join("outside.txt").exists());
    assert!(rt.sink.logs(&task).contains("Refused"));
    assert!(rt.git(&["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn inspect_tasks_cannot_edit_or_switch_branches() {
    let engine = ScriptedEngine::builder()
        .ask_edit("src/app.txt", "changed\n")
        .ask_shell("git checkout -b other", "")
        .tool("read", "Read src/app.txt", &["src/app.txt"])
        .finish("It is a text file.")
        .build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Inspect, "look");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert!(rt.sink.approvals(&task).is_empty());
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![false, false]);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\n");
    assert_eq!(rt.git(&["branch", "--show-current"]), "main");
    assert_eq!(out.state, TaskState::Succeeded, "refused attempts leave the repository unchanged: {out:?}");
}

#[tokio::test]
async fn an_unanswered_approval_times_out_and_is_refused() {
    let engine = ScriptedEngine::builder().ask_shell("git reset --hard HEAD", "").finish("done").build();
    let mut rt = Rt::new(engine).await;
    rt.config(|c| c.approval_timeout = std::time::Duration::from_millis(300));
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert_ne!(out.state, TaskState::Rejected);
    assert_eq!(rt.sink.resolved(&task).len(), 1);
    assert_eq!(rt.sink.resolved(&task)[0].1, Decision::Deny);
    assert!(!rt.engine.replies()[0].allow);
    assert!(rt.sink.logs(&task).contains("Nobody answered"));
}
