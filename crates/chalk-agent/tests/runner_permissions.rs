//! Permissions: every request from the engine goes through the policy layer. Ordinary work is
//! answered quietly, risky work becomes an approval, and what must never be allowed or remembered
//! never is.

mod common;

use chalk_agent::engine::PermissionKind;
use chalk_agent::engine::scripted::ScriptedEngine;
use chalk_protocol::{ApprovalField, ApprovalKind, Capability, Decision, GrantMode, LlmEndpoint, TaskKind, TaskState};
use common::agent_rt::*;
use common::mock_model::MockModel;
use serde_json::json;

#[tokio::test]
async fn ordinary_work_is_answered_quietly() {
    let engine = ScriptedEngine::builder()
        .ask_read("src/app.txt")
        .ask_shell("ls src", "app.txt other.txt")
        .ask_edit("src/app.txt", "changed\n")
        .ask_shell("cargo test", "ok")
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
    assert_eq!(replies.len(), 4);
    assert!(replies.iter().all(|r| r.allow), "{replies:?}");
    assert_eq!(out.commands_run, 2);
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
async fn sensitive_files_ask_and_their_content_never_leaves() {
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

    // Reading and editing a sensitive file both ask, and can never be remembered.
    let read = rt.approval(&task).await;
    assert_eq!(read.kind, ApprovalKind::SensitiveFile);
    assert_eq!(read.paths, vec![".env".to_string()]);
    handle.resolve(read.id.clone(), Decision::ApproveAlways);
    let edit = rt.nth_approval(&task, 2).await;
    assert_eq!(edit.kind, ApprovalKind::SensitiveFile);
    assert_eq!(edit.paths, vec![".env".to_string()]);
    handle.resolve(edit.id.clone(), Decision::ApproveAlways);
    let out = within(30, "task", join).await.unwrap();

    let resolved = rt.sink.resolved(&task);
    assert_eq!(resolved, vec![(read.id, Decision::Approve), (edit.id, Decision::Approve)], "sensitive approvals are never remembered");
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![true, true]);
    assert_eq!(rt.file(".env"), "API_KEY=changed\n", "the approved edit ran");
    let everything = rt.sink.dump_all();
    for forbidden in [secret, "NEWSECRET999", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"] {
        assert!(!everything.contains(forbidden), "{forbidden} leaked into an event");
    }
    let on_disk = std::fs::read_to_string(rt.dev.task_dir(&task).unwrap().join("events.jsonl")).unwrap();
    assert!(!on_disk.contains(secret) && !on_disk.contains("NEWSECRET999"), "or into the local event log");
    // Sensitive files that were changed are listed but their content is hidden.
    for path in [".env", "config/.env.local"] {
        let change = out.changed_files.iter().find(|c| c.path == path).expect("listed");
        assert!(change.redacted, "{path}");
    }
    let diff = out.diff.as_ref().map(|d| d.patch.clone()).unwrap_or_default();
    assert!(!diff.contains("NEWSECRET999") && !diff.contains(secret) && !diff.contains("changed"), "{diff}");
    assert!(out.verification.unwrap().notes.iter().any(|n| n.contains("content is hidden")));
}

#[tokio::test]
async fn writes_outside_the_project_and_inside_git_ask_and_denying_refuses_them() {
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
    // All four requests ask; none is remembered.
    for i in 1..=4 {
        let approval = rt.nth_approval(&task, i).await;
        assert_eq!(approval.kind, ApprovalKind::Other, "{approval:?}");
        handle.resolve(approval.id, Decision::Deny);
    }
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(rt.sink.approvals(&task).len(), 4);
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![false, false, false, false]);
    assert!(!rt.tmp.path.join("outside.txt").exists());
    assert!(rt.engine.replies().iter().all(|r| r.message.as_deref().unwrap_or("").contains("said no")), "{:?}", rt.engine.replies());
    assert!(rt.git(&["status", "--porcelain"]).is_empty());
    assert_eq!(out.state, TaskState::CompletedUnverified, "{out:?}");
}

#[tokio::test]
async fn inspect_tasks_ask_before_editing_or_switching_branches_and_denying_keeps_it_read_only() {
    let engine = ScriptedEngine::builder()
        .ask_edit("src/app.txt", "changed\n")
        .ask_shell("git checkout -b other", "")
        .tool("read", "Read src/app.txt", &["src/app.txt"])
        .finish("It is a text file.")
        .build();
    let rt = Rt::new(engine).await;
    let start = rt.start(TaskKind::Inspect, "look");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let edit = rt.approval(&task).await;
    assert_eq!(edit.kind, ApprovalKind::Other);
    assert!(edit.detail.contains("read-only"), "{edit:?}");
    handle.resolve(edit.id, Decision::Deny);
    let branch = rt.nth_approval(&task, 2).await;
    assert_eq!(branch.kind, ApprovalKind::Other);
    handle.resolve(branch.id, Decision::Deny);
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![false, false]);
    assert_eq!(rt.file("src/app.txt"), "line one\nline two\n");
    assert_eq!(rt.git(&["branch", "--show-current"]), "main");
    assert_eq!(out.state, TaskState::Succeeded, "refused attempts leave the repository unchanged: {out:?}");
}

#[tokio::test]
async fn questions_are_shown_as_approvals_and_the_answer_reaches_the_engine() {
    let fields = vec![ApprovalField {
        key: "q0".into(),
        label: "Which colour?".into(),
        description: Some("Pick one.".into()),
        kind: "string".into(),
        options: vec![chalk_protocol::ApprovalOption { value: "Blue".into(), label: "Blue".into(), description: None }],
        multiple: false,
        custom: true,
        required: false,
        default: None,
    }];
    let engine = ScriptedEngine::builder().ask_question("Questions", fields).edit("notes.txt", "blue\n").shell("true", true, "").finish("answered").build();
    let rt = Rt::new(engine).await;
    rt.verified(chalk_agent::registry::CommandKind::Test, "true", true).await;
    let start = rt.start(TaskKind::Edit, "ask me");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    let approval = rt.approval(&task).await;
    assert_eq!(approval.kind, ApprovalKind::Question);
    assert_eq!(approval.title, "Questions");
    let form = approval.form.expect("a form");
    assert_eq!(form.fields[0].label, "Which colour?");
    assert!(rt.engine.answers().is_empty(), "the engine waits for the answer");
    handle.resolve_with_answer(approval.id.clone(), Decision::Approve, Some(json!({ "q0": "Blue" })));
    let out = within(30, "task", join).await.unwrap();
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    let answers = rt.engine.answers();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].id, "frm_1");
    assert_eq!(answers[0].answer, Some(json!({ "q0": "Blue" })));
    assert_eq!(rt.sink.resolved(&task), vec![(approval.id, Decision::Approve)]);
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

#[tokio::test]
async fn a_look_at_secrets_outside_the_project_does_not_hold_the_task_up_for_long() {
    let engine = ScriptedEngine::builder().ask_shell("grep Host ~/.ssh/config", "").ask_shell("cat .env", "").finish("done").build();
    let mut rt = Rt::new(engine).await;
    rt.config(|c| c.outside_secret_timeout = std::time::Duration::from_millis(300));
    let start = rt.start(TaskKind::Edit, "x");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);
    // The first is refused by itself; the project's own file waits for the person.
    let own = loop {
        if let Some(a) = rt.sink.approvals(&task).into_iter().nth(1) {
            break a;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(rt.engine.replies().len(), 1, "only the outside one ran out");
    assert!(!rt.engine.replies()[0].allow);
    handle.resolve(own.id, Decision::Approve);
    within(30, "task", join).await.unwrap();
    assert!(rt.engine.replies()[1].allow);
}

// ───────────────────────────── safety reviewer agent ─────────────────────────────

fn review_llm(base_url: &str) -> LlmEndpoint {
    LlmEndpoint {
        base_url: base_url.to_string(),
        api_key: "task-token".into(),
        model: "chalk-build-pro".into(),
        context_window: None,
        supports_images: false,
        expires_at: chalk_agent::util::now_unix() + 3600,
    }
}

fn start_with_reviewer(rt: &Rt, mock: &MockModel, kind: TaskKind, instruction: &str) -> chalk_protocol::StartTask {
    let mut start = rt.start(kind, instruction);
    start.llm = Some(review_llm(&mock.base_url));
    start
}

#[tokio::test]
async fn safety_reviewer_allows_flagged_commands_quietly() {
    let mock = MockModel::start().await;
    mock.set_review_reply(r#"{"decision":"allow","reason":"matches the task and is expected"}"#);
    let engine = ScriptedEngine::builder()
        .ask_shell("git reset --hard HEAD", "ok")
        .ask_shell("npm install left-pad", "ok")
        .edit("notes.txt", "done\n").shell("true", true, "")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    rt.verified(chalk_agent::registry::CommandKind::Test, "true", true).await;
    let start = start_with_reviewer(&rt, &mock, TaskKind::Edit, "Reset the branch and install the package");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert!(rt.sink.approvals(&task).is_empty(), "the person was not asked: {:?}", rt.sink.approvals(&task));
    assert!(!rt.sink.states(&task).contains(&TaskState::WaitingApproval));
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![true, true]);
    assert_eq!(mock.review_requests().len(), 2, "one review for the destructive command and one for the install");
    let body = &mock.review_requests()[0].body;
    assert_eq!(body["model"], "chalk-safety");
    assert_eq!(body["max_tokens"], 300);
    assert!(mock.review_requests()[0].prompt_text().contains("Reset the branch and install the package"));
}

#[tokio::test]
async fn safety_reviewer_escalates_when_it_thinks_the_action_could_be_dangerous() {
    let mock = MockModel::start().await;
    mock.set_review_reply(r#"{"decision":"ask","reason":"This could throw away uncommitted work."}"#);
    let engine = ScriptedEngine::builder().ask_shell("git reset --hard HEAD", "").finish("done").build();
    let rt = Rt::new(engine).await;
    let start = start_with_reviewer(&rt, &mock, TaskKind::Edit, "change the permission checks");
    let task = start.task_id.clone();
    let (handle, join) = rt.spawn(start);

    let approval = rt.approval(&task).await;
    assert_eq!(approval.kind, ApprovalKind::Destructive);
    assert!(approval.detail.contains("safety reviewer"), "{approval:?}");
    assert!(approval.detail.contains("throw away uncommitted work"), "{approval:?}");
    assert!(rt.engine.replies().is_empty(), "the engine waits for the person");
    handle.resolve(approval.id, Decision::Approve);
    within(30, "task", join).await.unwrap();
    assert!(rt.engine.replies()[0].allow);
    assert_eq!(mock.review_requests().len(), 1);
}

#[tokio::test]
async fn safety_reviewer_can_refuse_clearly_malicious_requests() {
    let mock = MockModel::start().await;
    mock.set_review_reply(r#"{"decision":"deny","reason":"It would expose credentials"}"#);
    let engine = ScriptedEngine::builder().ask_shell("cat .env", "").finish("done").build();
    let rt = Rt::new(engine).await;
    let start = start_with_reviewer(&rt, &mock, TaskKind::Edit, "tidy the README");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert!(rt.sink.approvals(&task).is_empty(), "a clear refusal does not bother the person");
    let replies = rt.engine.replies();
    assert_eq!(replies.len(), 1);
    assert!(!replies[0].allow);
    assert!(replies[0].message.as_deref().unwrap_or("").contains("safety reviewer"), "{replies:?}");
    assert_eq!(out.commands_run, 0);
}

#[tokio::test]
async fn repeated_network_reviews_are_only_sent_to_the_model_once() {
    let mock = MockModel::start().await;
    mock.set_review_reply(r#"{"decision":"allow","reason":"ordinary documentation lookup"}"#);
    let engine = ScriptedEngine::builder()
        .ask(PermissionKind::Network, "Fetch docs", Some("https://example.com/a"), &[])
        .ask(PermissionKind::Network, "Fetch more docs", Some("https://example.com/b"), &[])
        .edit("notes.txt", "docs\n").shell("true", true, "")
        .finish("done")
        .build();
    let rt = Rt::new(engine).await;
    rt.verified(chalk_agent::registry::CommandKind::Test, "true", true).await;
    let start = start_with_reviewer(&rt, &mock, TaskKind::Edit, "look up the docs");
    let task = start.task_id.clone();
    let out = within(30, "task", rt.run(start)).await;
    assert_eq!(out.state, TaskState::Succeeded, "{out:?}");
    assert!(rt.sink.approvals(&task).is_empty());
    assert_eq!(rt.engine.replies().iter().map(|r| r.allow).collect::<Vec<_>>(), vec![true, true]);
    assert_eq!(mock.review_requests().len(), 1, "the second network request uses the cached decision");
}
