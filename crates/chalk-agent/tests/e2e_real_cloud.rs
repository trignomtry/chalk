//! Chalk Build Pro, end to end, with no stand-in for any Chalk component.
//!
//! Real: the `chalk` server process (its own sign-in data, admin API, client API, agent API,
//! watchdog and metered model proxy), the `chalk-agent` binary (paired with the exact command the
//! server prints, driven by its real daemon), and the native Rust coding engine built into the
//! agent. The only scripted
//! part is the upstream LLM provider behind Chalk's proxy (`common/mock_model.rs`), and a recording
//! TCP tap between the agent and the server so the test can see what really crossed the wire.
//!
//! Run (the server binary is needed; without it the tests print SKIPPED and pass):
//!
//! ```text
//! cargo build --locked                              # in the repo root: target/debug/chalk
//! [CHALK_SERVER_BIN=/path/to/chalk] [CHALK_E2E_KEEP=1] \
//!   cargo test --locked --test e2e_real_cloud -- --nocapture --test-threads=3
//! ```
//!
//! Three tests, each with its own server, agent and temp directory, so they run in parallel:
//! * `build_pro_end_to_end`: gates, pairing, tasks, verdicts, secrets, approvals, external change,
//!   freshness, isolation, usage, revoking the device.
//! * `suspending_pro_cuts_a_running_task_off_and_reinstating_lets_the_agent_resume`
//! * `a_killed_agent_is_reported_honestly_and_its_task_is_closed_when_it_returns`
//!
//! Two of the server's timers have no switch and are real here: the Pro cut-off waits for the
//! 90 s cancel deadline, and a silent computer goes offline after 60 s and "lost contact" at 90 s.
#![cfg(unix)]
#![allow(dead_code)]

#[path = "common/e2e_cloud.rs"]
mod e2e_cloud;
#[path = "common/mock_model.rs"]
mod mock_model;

use e2e_cloud::*;
use mock_model::Turn;
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const FINAL: &[&str] = &["succeeded", "completed_unverified", "failed", "cancelled", "interrupted", "rejected"];

fn is_final(t: &Value) -> bool {
    FINAL.contains(&t["state"].as_str().unwrap_or(""))
}

fn is_state(s: &'static str) -> impl Fn(&Value) -> bool {
    move |t| t["state"] == s
}

const FIXME_FILES: &[(&str, &str)] = &[
    ("greeting.txt", "hello wrold\n"),
    ("Makefile", "test:\n\t@sh check.sh\n"),
    ("check.sh", "if grep -q wrold greeting.txt; then echo typo-still-there; exit 1; fi\n"),
];

async fn start_task(w: &World, project: &Value, kind: &str, instruction: &str) -> String {
    let r = w.ada.post("/api/buildpro/tasks", json!({ "projectId": project["id"], "instruction": instruction, "kind": kind })).await;
    assert_eq!(r.status, 202, "starting a task: {} {}", r.status, r.text);
    r.body["task"]["id"].as_str().expect("a task id").to_string()
}

async fn finish(w: &World, id: &str) -> Value {
    w.ada.wait_task(id, "to reach a final state", Duration::from_secs(90), is_final).await
}

fn pending(t: &Value) -> Vec<Value> {
    t["pendingApprovals"].as_array().cloned().unwrap_or_default()
}

fn kinds(events: &[Value]) -> Vec<String> {
    events.iter().map(etype).collect()
}

fn position(kinds: &[String], what: &str) -> usize {
    kinds.iter().position(|k| k == what).unwrap_or_else(|| panic!("no `{what}` event in {kinds:?}"))
}

/// Everything that tells the story of the repository's refs and working tree, as the test left it.
fn repo_state(dir: &Path) -> String {
    [
        git(dir, &["branch", "--show-current"]),
        git(dir, &["rev-parse", "HEAD"]),
        git(dir, &["stash", "list"]),
        git(dir, &["status", "--porcelain", "--untracked-files=all"]),
        git(dir, &["reflog"]),
        git(dir, &["for-each-ref"]),
    ]
    .join("\n--\n")
}

fn walk_text(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(m) if m.is_file() && m.len() < 64 * 1024 * 1024 => {
                    out.push((p.display().to_string(), String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_default()).to_string()))
                }
                _ => {}
            }
        }
    }
    out
}

/// Every place a secret could end up: what the client API shows, what the server stored and logged,
/// what the agent sent and received, what the agent and the engine wrote to disk, and (when asked)
/// what reached the model provider.
async fn haystack(w: &mut World, ids: &[String], include_upstream: bool) -> Vec<(String, String)> {
    let mut hay = Vec::new();
    for id in ids {
        hay.push((format!("client API task {id}"), w.ada.task(id).await.to_string()));
        hay.push((format!("client API events {id}"), w.ada.events_replay(id).await.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")));
    }
    hay.extend(walk_text(&w.server.data.join("buildpro")));
    hay.push(("server log".into(), std::fs::read_to_string(&w.server.log).unwrap_or_default()));
    for e in w.tap.all() {
        hay.push((format!("wire request {} {}", e.method, e.path), String::from_utf8_lossy(&e.req_body).to_string()));
        hay.push((format!("wire response {} {}", e.method, e.path), e.resp_text()));
    }
    for (p, bytes) in w.agent.all_text_under_home() {
        hay.push((format!("agent/engine file {}", p.display()), String::from_utf8_lossy(&bytes).to_string()));
    }
    hay.push(("agent stderr".into(), std::fs::read_to_string(&w.agent.stderr_log).unwrap_or_default()));
    if include_upstream {
        for (i, r) in w.upstream.requests().iter().enumerate() {
            hay.push((format!("upstream request #{i}"), r.body.to_string()));
        }
    }
    hay
}

fn assert_absent(what: &str, needle: &str, hay: &[(String, String)]) {
    let hits: Vec<&str> = hay.iter().filter(|(_, text)| text.contains(needle)).map(|(label, _)| label.as_str()).collect();
    assert!(hits.is_empty(), "{what} was found in: {hits:#?}");
}

/// What the model provider saw and what the agent used, call by call.
fn check_the_wire(w: &World) {
    let up = w.upstream.requests();
    assert!(!up.is_empty(), "the model provider was never called");
    for (i, r) in up.iter().enumerate() {
        assert_eq!(r.bearer().as_deref(), Some(PROVIDER_KEY), "upstream call #{i} must carry the proxy's provider key and nothing else");
        let review = !r.has_tools() && r.prompt_text().contains("permission reviewer");
        let want = if review { SERVER_DEFAULT_MODEL } else { ROUTED_MODEL };
        assert_eq!(r.model().as_deref(), Some(want), "upstream call #{i} must name the model the route chose, not the agent's alias");
        let cap = r.body.get("max_tokens").or_else(|| r.body.get("max_completion_tokens")).and_then(Value::as_u64);
        let cap_limit = if review { 512 } else { 2048 };
        assert!(matches!(cap, Some(c) if c <= cap_limit), "upstream call #{i}: the route's output cap must apply, saw {cap:?}");
        assert!(!r.body.to_string().contains(ENV_SECRET), "upstream call #{i} carried the .env secret");
    }
    let calls = w.tap.llm_calls();
    assert_eq!(calls.len(), up.len(), "every model call the agent made went through Chalk's proxy, and nothing else did");
    for (i, c) in calls.iter().enumerate() {
        let bearer = c.bearer().unwrap_or_default();
        assert!(bearer.starts_with("ctt."), "agent call #{i} must use a short-lived task token, not {bearer:?}");
        assert_ne!(bearer, PROVIDER_KEY);
        let model = c.req_json()["model"].as_str().unwrap_or("").to_string();
        assert!(model == ALIAS || model == "chalk-safety", "agent call #{i} must use a Chalk alias, saw {model:?}");
    }
    for e in w.tap.all() {
        assert!(!String::from_utf8_lossy(&e.req_body).contains(PROVIDER_KEY), "the provider key was sent by the agent to {}", e.path);
        assert!(!e.resp_text().contains(PROVIDER_KEY), "the provider key reached the agent from {}", e.path);
    }
}

async fn freshness_of(w: &World, name: &str) -> Option<String> {
    w.ada.get("/api/buildpro/projects").await.ok()["projects"].as_array().and_then(|a| a.iter().find(|p| p["name"] == name).map(|p| p["freshness"].as_str().unwrap_or("").to_string()))
}

async fn wait_fresh(w: &World, name: &str, want: &str) {
    loop_until(&format!("{name} to be `{want}`"), Duration::from_secs(25), || async { (freshness_of(w, name).await.as_deref() == Some(want)).then_some(()) }).await;
}

// ───────────────────────────────────────────────────────────────────────────────────────────────
// The main scenario: items 1 to 6 and 8
// ───────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_pro_end_to_end() {
    let Some(p) = prereqs() else { return };
    let started = Instant::now();
    let mut w = World::start(&p).await;
    let mut ids: Vec<String> = Vec::new();

    // ── 1. People without Chalk Pro are refused everywhere ─────────────────────────────────────
    for who in [&w.bob, &w.ada] {
        let o = who.get("/api/buildpro").await.ok();
        assert_eq!(o["entitled"], false, "the overview says plainly that there is no access: {o}");
        for path in ["/api/buildpro/projects", "/api/buildpro/tasks", "/api/buildpro/devices"] {
            who.get(path).await.expect(403, "pro_required");
        }
        who.post_empty("/api/buildpro/devices/pair").await.expect(403, "pro_required");
        who.post("/api/buildpro/tasks", json!({ "projectId": "prj_0000000000000000", "instruction": "x", "kind": "edit" })).await.expect(403, "pro_required");
    }
    // The agent routes and the model proxy take no session, no made-up device token and no one's
    // session id in place of a token.
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = w.server.url.clone();
    for (method, path, bearer) in [
        ("GET", "/api/agent/commands?after=0&wait=0", None),
        ("GET", "/api/agent/commands?after=0&wait=0", Some("cdt.dev_0000000000000000.deadbeef".to_string())),
        ("GET", "/api/agent/commands?after=0&wait=0", Some(w.bob.sid.clone())),
        ("POST", "/api/agent/hello", Some("cdt.dev_0000000000000000.deadbeef".to_string())),
        ("POST", "/api/agent/events", Some(w.ada.sid.clone())),
        ("POST", "/api/agent/llm/v1/chat/completions", Some("ctt.tsk_0000000000000000.deadbeef".to_string())),
        ("POST", "/api/agent/llm/v1/chat/completions", Some(w.bob.sid.clone())),
    ] {
        let rb = if method == "GET" { http.get(format!("{base}{path}")) } else { http.post(format!("{base}{path}")).json(&json!({ "messages": [{ "role": "user", "content": "hi" }] })) };
        let rb = if let Some(b) = &bearer { rb.bearer_auth(b) } else { rb };
        let status = rb.send().await.unwrap().status();
        assert_eq!(status, 401, "{method} {path} with {bearer:?}");
    }
    assert!(w.upstream.requests().is_empty(), "none of that reached the model provider");

    // ── 2. Invite, pair with the real command, hello ──────────────────────────────────────────
    w.invite_ada().await;
    let o = w.ada.overview().await;
    assert_eq!(o["entitled"], true);
    assert_eq!(o["agent"]["state"], "none", "no computer yet, and it says so: {}", o["agent"]);
    w.bob.get("/api/buildpro/projects").await.expect(403, "pro_required"); // Pro is per person
    let device = w.pair_and_start_agent().await;
    assert_eq!(device["name"], "Test Laptop");
    assert_eq!(device["online"], true);
    assert!(!device["agentVersion"].as_str().unwrap_or("").is_empty());
    assert!(!device["platform"].as_str().unwrap_or("").is_empty());
    let engines = device["engines"].as_array().unwrap();
    assert!(engines.iter().any(|e| e["id"] == "native" && e["available"] == true && !e["version"].as_str().unwrap_or("").is_empty()), "{engines:?}");
    let ws = w.workspace.display().to_string();
    assert_eq!(device["authorizedRoots"], json!([ws]), "hello reports the folders the person authorised");
    let o = w.ada.overview().await;
    assert_eq!(o["agent"]["state"], "online");
    assert_eq!(o["projects"], json!([]), "nothing is connected until the person picks it");
    assert!(o["capabilities"].as_array().unwrap().iter().any(|c| c["id"] == "edit_files"));
    for meter in ["buildProTasks", "buildProMinutes", "buildProCommands", "buildProModelTokens"] {
        assert_eq!(w.meter(meter).await, 0, "{meter} starts at zero");
    }

    // ── 3. Repositories, found and connected through the client API ───────────────────────────
    let fixme = make_repo(&w.workspace, "fixme", FIXME_FILES);
    let plain = make_repo(&w.workspace, "plain", &[("README.md", "# plain\n")]);
    let broken = make_repo(
        &w.workspace,
        "broken",
        &[("notes.txt", "n\n"), ("Makefile", "test:\n\t@sh check.sh\n"), ("check.sh", "echo this check always fails; exit 1\n")],
    );
    let notes = make_repo(&w.workspace, "notes", &[("docs/guide.md", "# guide\n"), ("README.md", "# notes\n"), ("src/lib.txt", "x\n")]);
    git(&notes, &["branch", "side"]);
    let (fixme_p, plain_p, broken_p, notes_p) = (
        w.discover_and_connect("fixme").await,
        w.discover_and_connect("plain").await,
        w.discover_and_connect("broken").await,
        w.discover_and_connect("notes").await,
    );
    for pr in [&fixme_p, &plain_p, &broken_p, &notes_p] {
        assert_eq!(pr["online"], true);
        assert_eq!(pr["usable"], true);
        assert_eq!(pr["git"]["branch"], "main");
        assert_eq!(pr["grants"]["execute_commands"], "allow");
    }
    assert_eq!(fixme_p["deviceName"], "Test Laptop");

    // ── 4. A real edit task: the native Rust engine, scripted provider ──────────────────────────
    let head_before = git(&fixme, &["rev-parse", "HEAD"]);
    w.upstream.script(vec![
        Turn::read(".env"), // the model tries to read the secret file
        Turn::edit("greeting.txt", "wrold", "world"),
        Turn::text("Fixed the typo in greeting.txt."),
    ]);
    let id = start_task(&w, &fixme_p, "edit", "Fix the typo in greeting.txt and make the tests pass.").await;
    ids.push(id.clone());
    let follow = Follower::start(&w.ada, &id, 0);
    let (_, first) = follow.wait_for("the first event", Duration::from_secs(20), |_| true).await;
    assert_eq!(etype(&first), "task_state");
    // Reading .env now asks the person; deny it, so the secret never enters any model request.
    let waiting = w.ada.wait_task(&id, "the secret-file approval", Duration::from_secs(60), is_state("waiting_approval")).await;
    let ap = pending(&waiting);
    assert_eq!(ap.len(), 1, "{waiting}");
    assert_eq!(ap[0]["kind"], "sensitive_file");
    assert_eq!(ap[0]["paths"], json!([".env"]));
    let aid = ap[0]["id"].as_str().unwrap().to_string();
    w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{aid}"), json!({ "decision": "deny" })).await.ok();
    let task = finish(&w, &id).await;
    follow.wait_closed(Duration::from_secs(20)).await;
    let evs = follow.snapshot();
    let k = kinds(&evs);
    assert_eq!(task["state"], "succeeded", "{task}");
    assert_eq!(task["stateLabel"], "Done — verified");
    assert!(position(&k, "task_accepted") < position(&k, "file_changed"), "{k:?}");
    assert!(position(&k, "file_changed") < position(&k, "finished"), "{k:?}");
    assert_eq!(k.last().map(String::as_str), Some("finished"), "nothing follows the end: {k:?}");
    let changed = evs.iter().find(|e| etype(e) == "file_changed").unwrap();
    assert_eq!(changed["event"]["change"]["path"], "greeting.txt");
    assert_eq!(read(&fixme, "greeting.txt"), "hello world\n", "the file really changed on disk");
    assert_eq!(git(&fixme, &["rev-parse", "HEAD"]), head_before, "an edit is left uncommitted");
    assert_eq!(task["changedFiles"][0]["path"], "greeting.txt");
    let outcome = &task["outcome"];
    assert_eq!(outcome["verification"]["tests"]["status"], "passed", "the project's own check ran and passed: {outcome}");
    assert_eq!(outcome["verification"]["engineExitOk"], true);
    let patch = outcome["diff"]["patch"].as_str().unwrap_or("");
    assert!(patch.contains("-hello wrold") && patch.contains("+hello world"), "{patch}");
    assert_eq!(task["headBefore"], head_before.as_str());
    // The model asked to read `.env` and was refused: the secret never entered any model request.
    let results = w.upstream.tool_results();
    eprintln!("tool results the model saw: {results:?}");
    assert!(results.len() >= 2, "the model saw the results of its tool calls: {results:?}");
    assert!(results.iter().all(|r| !r.contains(ENV_SECRET)), "the .env contents reached the model: {results:?}");
    // Billing: one task, minutes, and the proxy's token count with the route's weight.
    assert_eq!(w.meter("buildProTasks").await, 1);
    let minutes = w.meter("buildProMinutes").await;
    assert!((1..=2).contains(&minutes), "minutes used: {minutes}");
    // Every Build Pro model call is counted at the route's weight; the small safety reviewer's
    // call uses the safety route (weight 1) but is recorded under the same Build Pro meter.
    let expected_tokens = |w: &World| -> u64 {
        let requests = w.upstream.requests();
        let engine = requests.iter().filter(|r| r.has_tools()).count() as u64;
        let review = requests.len() as u64 - engine;
        engine * MOCK_TOKENS_PER_CALL * TOKEN_WEIGHT + review * MOCK_TOKENS_PER_CALL
    };
    let tokens = loop_until("model tokens to be counted", Duration::from_secs(10), || async {
        let t = w.meter("buildProModelTokens").await;
        (t == expected_tokens(&w)).then_some(t)
    })
    .await;
    assert!(tokens > 0);
    check_the_wire(&w);
    // The start command carried a task token and the alias, and never the provider's key.
    let start = w.tap.start_command(&id).expect("the agent received the start command");
    assert!(start["command"]["llm"]["apiKey"].as_str().unwrap().starts_with("ctt."), "{start}");
    assert_eq!(start["command"]["llm"]["model"].as_str().unwrap_or(ALIAS), ALIAS);
    assert!(!w.tap.everything_the_agent_received().contains(PROVIDER_KEY));

    // ── Verdict rules: no check, a failing check, and a look-only task ────────────────────────
    w.upstream.script(vec![Turn::write("hello.txt", "hi\n"), Turn::text("Wrote hello.txt.")]);
    let id = start_task(&w, &plain_p, "edit", "Add hello.txt").await;
    ids.push(id.clone());
    let t = finish(&w, &id).await;
    assert_eq!((t["state"].as_str(), t["stateLabel"].as_str()), (Some("completed_unverified"), Some("Done — not verified")), "no check could run, so it is not called verified: {t}");
    assert_eq!(read(&plain, "hello.txt"), "hi\n");

    // A command the project allows runs once and is counted once (commands are metered).
    w.upstream.script(vec![Turn::shell("echo hello from the task"), Turn::text("Ran it.")]);
    let id = start_task(&w, &plain_p, "edit", "Run an echo").await;
    ids.push(id.clone());
    let t = finish(&w, &id).await;
    assert_eq!(t["commandsRun"], 1, "{t}");
    assert_eq!(w.meter("buildProCommands").await, 1, "one command, metered once");

    w.upstream.script(vec![Turn::edit("notes.txt", "n", "changed"), Turn::text("Updated the notes.")]);
    let id = start_task(&w, &broken_p, "edit", "Update notes.txt").await;
    ids.push(id.clone());
    let t = finish(&w, &id).await;
    assert_eq!(t["state"], "failed", "a failing check is never hidden: {t}");
    assert!(t["outcome"]["error"].as_str().unwrap_or("").contains("tests failed"), "{t}");
    assert_eq!(t["outcome"]["summary"], "Updated the notes.", "the failed task still carries its outcome");
    assert_eq!(t["changedFiles"][0]["path"], "notes.txt");
    let kept = broken.join(".chalk-worktrees").join(&id).join("notes.txt");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "changed\n", "the failed task's work is kept in its worktree");
    assert_eq!(read(&broken, "notes.txt"), "n\n", "an unfinished task never touches the project");

    w.upstream.script(vec![Turn::write("sneaky.txt", "x\n"), Turn::text("Tried to write.")]);
    let id = start_task(&w, &plain_p, "inspect", "Explain this project").await;
    ids.push(id.clone());
    let waiting = w.ada.wait_task(&id, "the read-only edit approval", Duration::from_secs(60), is_state("waiting_approval")).await;
    for a in pending(&waiting) {
        w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{}", a["id"].as_str().unwrap()), json!({ "decision": "deny" })).await.ok();
    }
    let t = finish(&w, &id).await;
    assert_eq!(t["state"], "succeeded", "{t}");
    assert!(!plain.join("sneaky.txt").exists(), "a look-only task cannot write without approval");
    assert_eq!(t["changedFiles"], json!([]));

    // ── 5. Approvals: a risky command waits for a person; deny means nothing runs ──────────────
    w.upstream.script(vec![Turn::shell("rm -rf docs"), Turn::text("I will leave docs alone.")]);
    let id = start_task(&w, &notes_p, "edit", "Remove the docs folder").await;
    ids.push(id.clone());
    let follow = Follower::start(&w.ada, &id, 0);
    let t = w.ada.wait_task(&id, "waiting for approval", Duration::from_secs(60), is_state("waiting_approval")).await;
    let ap = pending(&t);
    assert_eq!(ap.len(), 1, "{t}");
    assert_eq!(ap[0]["kind"], "destructive");
    assert_eq!(ap[0]["command"], "rm -rf docs");
    assert_eq!(ap[0]["canAlwaysAllow"], false, "a destructive command can never be pre-approved for good");
    assert!(t["needsAttention"] == true);
    follow.wait_for("approval_requested on the stream", Duration::from_secs(10), |e| etype(e) == "approval_requested").await;
    assert!(notes.join("docs/guide.md").exists(), "nothing runs while the person has not answered");
    let aid = ap[0]["id"].as_str().unwrap().to_string();
    w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{aid}"), json!({ "decision": "approve_always" })).await.expect(400, "cannot_always_allow");
    assert!(notes.join("docs/guide.md").exists());
    assert_eq!(w.ada.task(&id).await["state"], "waiting_approval", "a refused answer changes nothing");
    w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{aid}"), json!({ "decision": "deny" })).await.ok();
    let t = finish(&w, &id).await;
    follow.wait_closed(Duration::from_secs(20)).await;
    eprintln!("after deny: {} / {} / commandsRun={} / outcome={}", t["state"], t["stateLabel"], t["commandsRun"], t["outcome"]);
    assert!(notes.join("docs/guide.md").exists(), "a denied command is never executed");
    assert_eq!(t["commandsRun"], 0);
    assert_eq!(t["changedFiles"], json!([]));
    assert!(follow.snapshot().iter().any(|e| etype(e) == "approval_resolved" && e["event"]["decision"] == "deny"));
    assert_eq!(git(&notes, &["status", "--porcelain"]), "");

    // ── 6a. The branch changes under a waiting task ────────────────────────────────────────────
    w.upstream.script(vec![Turn::shell("rm -rf docs"), Turn::text("Leaving docs alone.")]);
    let id = start_task(&w, &notes_p, "edit", "Remove the docs folder").await;
    ids.push(id.clone());
    w.ada.wait_task(&id, "waiting for approval", Duration::from_secs(60), is_state("waiting_approval")).await;
    git(&notes, &["switch", "-q", "side"]); // the person (or another tool) switches branch
    // The task works in its own worktree, so the person's branch is not an external change to it.
    let t = w.ada.task(&id).await;
    assert_eq!(t["state"], "waiting_approval", "{t}");
    assert!(pending(&t).iter().all(|a| a["kind"] != "external_change"), "{t}");
    let left = repo_state(&notes);
    assert_eq!(git(&notes, &["branch", "--show-current"]), "side");
    assert!(notes.join("docs/guide.md").exists());
    for a in pending(&t) {
        if a["kind"] == "destructive" {
            w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{}", a["id"].as_str().unwrap()), json!({ "decision": "deny" })).await.ok();
        }
    }
    let t = finish(&w, &id).await;
    eprintln!("after the branch switch: {} / {}", t["state"], t["stateLabel"]);
    assert_eq!(repo_state(&notes), left, "no reset, stash, checkout or clean: the repository is exactly as the test left it");
    assert!(notes.join("docs/guide.md").exists());

    // ── 6b. A tracked file is edited by a person while the task waits; the person lets it go on ──
    git(&notes, &["switch", "-q", "main"]);
    let readme = "# notes\nthe person added this line while the task was waiting\n";
    w.upstream.script(vec![Turn::shell("rm -rf docs"), Turn::text("Leaving docs alone.")]);
    // The task is meant to touch `src/` only, so a person's edit to README.md is outside its scope.
    let r = w.ada.post("/api/buildpro/tasks", json!({ "projectId": notes_p["id"], "instruction": "Remove the docs folder, carefully", "kind": "edit", "intentPaths": ["src/"] })).await;
    assert_eq!(r.status, 202, "{}", r.text);
    let id = r.body["task"]["id"].as_str().unwrap().to_string();
    ids.push(id.clone());
    let _t = w.ada.wait_task(&id, "waiting for approval", Duration::from_secs(60), is_state("waiting_approval")).await;
    write(&notes, "README.md", readme);
    // A main-folder edit does not interrupt the task's own worktree; it is merged when the task ends.
    let t = w.ada.task(&id).await;
    assert_eq!(t["state"], "waiting_approval", "{t}");
    assert!(pending(&t).iter().all(|a| a["kind"] != "external_change"), "{t}");
    let left = repo_state(&notes);
    assert_eq!(read(&notes, "README.md"), readme);
    for a in pending(&t) {
        if a["kind"] == "destructive" {
            w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{}", a["id"].as_str().unwrap()), json!({ "decision": "deny" })).await.ok();
        }
    }
    // Carrying on: it either finishes or asks again; answer whatever it asks with "deny".
    let t = loop_until("the task to finish after the edit", Duration::from_secs(90), || async {
        let t = w.ada.task(&id).await;
        if is_final(&t) {
            return Some(t);
        }
        for a in pending(&t) {
            if a["kind"] == "destructive" {
                let _ = w.ada.post(&format!("/api/buildpro/tasks/{id}/approvals/{}", a["id"].as_str().unwrap()), json!({ "decision": "deny" })).await;
            }
        }
        None
    })
    .await;
    eprintln!("after the edit: {} / {} / {}", t["state"], t["stateLabel"], t["outcome"]["verification"]["externalChanges"]);
    assert_eq!(repo_state(&notes), left, "the person's own edit, the branch and the history are exactly as left");
    assert_eq!(read(&notes, "README.md"), readme);
    assert!(notes.join("docs/guide.md").exists());

    // ── 3b. Freshness of a connected project, as the repository changes under it ───────────────
    let walker = make_repo(&w.workspace, "walker", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let walker_p = w.discover_and_connect("walker").await;
    wait_fresh(&w, "walker", "current").await;
    // The agent starts watching a connected folder on its next tick; an edit made in the very first
    // moment is only noticed by the periodic sweep, so give the watcher a moment.
    tokio::time::sleep(Duration::from_secs(3)).await;
    write(&walker, "a.txt", "edited outside\n");
    wait_fresh(&w, "walker", "changes_detected").await;
    git(&walker, &["restore", "a.txt"]);
    wait_fresh(&w, "walker", "current").await;
    git(&walker, &["switch", "-q", "-c", "elsewhere"]);
    wait_fresh(&w, "walker", "stale").await;
    git(&walker, &["switch", "-q", "main"]);
    wait_fresh(&w, "walker", "current").await;
    // The folder moves away: after a refresh the project is unavailable and says so.
    std::fs::rename(&walker, w.workspace.join("walker-moved")).unwrap();
    w.ada.post_empty(&format!("/api/buildpro/projects/{}/refresh", walker_p["id"].as_str().unwrap())).await.ok();
    wait_fresh(&w, "walker", "unavailable").await;
    let pr = w.project("walker").await;
    assert_eq!(pr["usable"], false, "{pr}");
    assert!(!pr["freshnessNote"].as_str().unwrap_or("").is_empty());

    // ── Secrets and the wire, over everything that happened so far ────────────────────────────
    check_the_wire(&w);
    let hay = haystack(&mut w, &ids, true).await;
    assert_absent("the .env secret", ENV_SECRET, &hay);
    let hay = haystack(&mut w, &ids, false).await;
    assert_absent("the provider key", PROVIDER_KEY, &hay);
    let requests = w.upstream.requests();
    let engine_calls = requests.iter().filter(|r| r.has_tools()).count() as u64;
    let review_calls = requests.len() as u64 - engine_calls;
    assert_eq!(
        w.meter("buildProModelTokens").await,
        engine_calls * MOCK_TOKENS_PER_CALL * TOKEN_WEIGHT + review_calls * MOCK_TOKENS_PER_CALL,
        "tokens are counted from what the provider reported, once per call, with the route's weight"
    );
    assert_eq!(w.meter("buildProTasks").await, ids.len() as u64);
    assert_eq!(w.meter("buildProCommands").await, 1, "only the one command that ran was metered, not the denied one");

    // ── Another Pro person sees none of this ───────────────────────────────────────────────────
    let r = w.owner.post("/api/admin/pro/invite", json!({ "username": "bob", "note": "e2e" })).await;
    assert!(r.status / 100 == 2, "{}", r.text);
    let o = w.bob.overview().await;
    assert_eq!((o["devices"].clone(), o["projects"].clone(), o["tasks"].clone()), (json!([]), json!([]), json!([])), "{o}");
    assert_eq!(w.bob.get(&format!("/api/buildpro/tasks/{}", ids[0])).await.status, 404);
    assert_eq!(w.bob.get(&format!("/api/buildpro/tasks/{}/events", ids[0])).await.status, 404);
    assert_eq!(w.bob.post_empty(&format!("/api/buildpro/tasks/{}/cancel", ids[0])).await.status, 404);
    assert_eq!(w.bob.get(&format!("/api/buildpro/projects/{}", fixme_p["id"].as_str().unwrap())).await.status, 404);
    assert_eq!(w.bob.post_empty(&format!("/api/buildpro/devices/{}/discover", w.device_id)).await.status, 404);
    assert_eq!(w.bob.delete(&format!("/api/buildpro/devices/{}", w.device_id)).await.status, 404);
    assert_eq!(w.ada.overview().await["agent"]["state"], "online", "bob could not touch ada's device");

    // ── 8. Revoking the device from the client API stops the agent ────────────────────────────
    let device_token = w.agent.credentials().expect("the agent is paired")["token"].as_str().unwrap().to_string();
    w.ada.delete(&format!("/api/buildpro/devices/{}", w.device_id)).await.ok();
    let code = w.agent.wait_exit(Duration::from_secs(60)).await;
    assert_eq!(code, Some(3), "the agent stops with exit code 3 when its device is revoked\n{}", w.agent.log_tail(15));
    assert!(w.agent.credentials().is_none(), "the revoked credentials are removed from the computer");
    let saw_401 = w.tap.with_prefix("/api/agent").iter().any(|e| e.status() == Some(401) && e.resp_text().contains("device_revoked"));
    assert!(saw_401, "the agent was told `device_revoked` with a 401");
    let r = http.get(format!("{base}/api/agent/commands?after=0&wait=0")).bearer_auth(&device_token).send().await.unwrap();
    assert_eq!(r.status(), 401, "the old device token is dead");
    let o = w.ada.overview().await;
    assert_eq!((o["agent"]["state"].clone(), o["devices"].clone()), (json!("none"), json!([])));
    eprintln!("build_pro_end_to_end passed in {:.0}s", started.elapsed().as_secs_f64());
}

// ───────────────────────────────────────────────────────────────────────────────────────────────
// Item 7: the owner suspends the Pro person mid-task
// ───────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspending_pro_cuts_a_running_task_off_and_reinstating_lets_the_agent_resume() {
    let Some(p) = prereqs() else { return };
    let started = Instant::now();
    let mut w = World::start(&p).await;
    w.invite_ada().await;
    w.pair_and_start_agent().await;
    let fixme = make_repo(&w.workspace, "fixme", FIXME_FILES);
    let proj = w.discover_and_connect("fixme").await;

    // A task whose first model call never finishes: it is in the middle of a call when Pro ends.
    w.upstream.script(vec![Turn::Hang("Let me think about this for a while".into())]);
    let id = start_task(&w, &proj, "edit", "Fix the typo in greeting.txt").await;
    w.ada.wait_task(&id, "running", Duration::from_secs(30), is_state("running")).await;
    let open = loop_until("the model call to be in flight", Duration::from_secs(30), || async { w.tap.llm_calls().into_iter().find(|e| !e.is_done()) }).await;
    let task_token = w.tap.start_command(&id).unwrap()["command"]["llm"]["apiKey"].as_str().unwrap().to_string();
    let device_token = w.agent.credentials().unwrap()["token"].as_str().unwrap().to_string();
    let upstream_calls = w.upstream.requests().len();

    let r = w.owner.post_empty("/api/admin/pro/ada/suspend").await;
    assert!(r.status / 100 == 2, "{}", r.text);
    let t0 = Instant::now();

    // The refusals are immediate: the proxy, every agent route, and the person's own client API.
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = w.server.url.clone();
    let r = http.post(format!("{base}/api/agent/llm/v1/chat/completions")).bearer_auth(&task_token).json(&json!({ "model": ALIAS, "messages": [{ "role": "user", "content": "hi" }] })).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "pro_suspended");
    for (method, path) in [("GET", "/api/agent/commands?after=0&wait=0"), ("POST", "/api/agent/hello"), ("POST", "/api/agent/events")] {
        let rb = if method == "GET" { http.get(format!("{base}{path}")) } else { http.post(format!("{base}{path}")).json(&json!({})) };
        let r = rb.bearer_auth(&device_token).send().await.unwrap();
        assert_eq!(r.status(), 403, "{method} {path}");
        assert_eq!(r.json::<Value>().await.unwrap()["code"], "pro_suspended", "{method} {path}");
    }
    w.ada.get("/api/buildpro/tasks").await.expect(403, "pro_suspended");
    w.ada.post("/api/buildpro/tasks", json!({ "projectId": proj["id"], "instruction": "again", "kind": "edit" })).await.expect(403, "pro_suspended");
    assert_eq!(w.upstream.requests().len(), upstream_calls, "the refused call never reached the provider");

    // The call that was in flight is closed by the proxy itself, within seconds, although the
    // provider says nothing more.
    let closed = loop_until("the in-flight model call to be closed", Duration::from_secs(15), || async { open.finished_at() }).await;
    let closed_after = closed.duration_since(t0).as_secs_f64();
    eprintln!("the in-flight model call was closed {closed_after:.1}s after the suspension");
    assert!(closed_after < 5.0, "the stream stayed open {closed_after:.1}s after the cut-off");

    // The watchdog stops the task within its tick; the server cannot reach the agent (every agent
    // route is refused), so after the cancel deadline it closes the task itself, with the reason.
    let cancelling = loop_until("the task to be cancelling", Duration::from_secs(20), || async { (w.stored_task(&id)["state"] == "cancelling").then(|| t0.elapsed().as_secs_f64()) }).await;
    eprintln!("cancelling after {cancelling:.1}s");
    assert!(cancelling <= 15.0, "stopped within the watchdog interval, not {cancelling:.1}s");
    let rec = w.stored_task(&id);
    assert_eq!(rec["reason"], "pro_cutoff");
    assert!(rec["reasonDetail"].as_str().unwrap().contains("Chalk Pro access ended"));
    let interrupted = loop_until("the task to be interrupted", Duration::from_secs(120), || async { (w.stored_task(&id)["state"] == "interrupted").then(|| t0.elapsed().as_secs_f64()) }).await;
    eprintln!("interrupted after {interrupted:.1}s");
    assert!(interrupted <= 110.0, "{interrupted:.1}s");
    assert_eq!(w.stored_task(&id)["reason"], "pro_cutoff");
    assert!(w.agent.pid().is_some_and(process_alive), "the agent itself kept running (it only backs off)");

    // Reinstated: the person sees why it stopped; the agent reconnects by itself and is usable.
    let r = w.owner.post_empty("/api/admin/pro/ada/reinstate").await;
    assert!(r.status / 100 == 2, "{}", r.text);
    let t1 = Instant::now();
    let t = w.ada.task(&id).await;
    assert_eq!(t["stateLabel"], "Stopped: your Chalk Pro access ended");
    assert!(t["offlineNote"].as_str().unwrap_or("").contains("Chalk Pro access ended"), "{t}");
    let hello = loop_until("the agent to say hello again", Duration::from_secs(150), || async {
        w.tap.with_prefix("/api/agent/hello").into_iter().find(|e| e.started >= t1 && e.status() == Some(200))
    })
    .await;
    let back = hello.started.duration_since(t1).as_secs_f64();
    eprintln!("the agent reconnected {back:.1}s after the reinstatement");
    assert_eq!(w.ada.overview().await["agent"]["state"], "online");
    // It no longer runs the stopped task (or is told to stop it) and is free for work again.
    let t = w.ada.wait_task(&id, "the old task to settle", Duration::from_secs(60), is_final).await;
    eprintln!("old task after reinstatement: {} / {}", t["state"], t["stateLabel"]);
    assert_ne!(t["state"], "succeeded", "a task cut off mid-call is never reported as done");
    loop_until("the agent to run nothing", Duration::from_secs(60), || async {
        w.agent.status().filter(|s| s["runningTasks"].as_array().is_some_and(|a| a.is_empty())).map(|_| ())
    })
    .await;
    w.upstream.script(vec![Turn::edit("greeting.txt", "wrold", "world"), Turn::text("Fixed the typo.")]);
    let id2 = start_task(&w, &proj, "edit", "Fix the typo in greeting.txt").await;
    let t = finish(&w, &id2).await;
    assert_eq!(t["state"], "succeeded", "{t}");
    assert_eq!(read(&fixme, "greeting.txt"), "hello world\n");
    let token2 = w.tap.start_command(&id2).unwrap()["command"]["llm"]["apiKey"].as_str().unwrap().to_string();
    let calls2: Vec<_> = w.tap.llm_calls().into_iter().filter(|c| c.bearer().as_deref() == Some(token2.as_str())).collect();
    assert!(!calls2.is_empty() && calls2.iter().all(|c| c.status() == Some(200)), "the proxy serves the new task's model calls again");
    eprintln!("suspension test passed in {:.0}s", started.elapsed().as_secs_f64());
}

// ───────────────────────────────────────────────────────────────────────────────────────────────
// Item 7 (second half): the agent process dies mid-task
// ───────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_killed_agent_is_reported_honestly_and_its_task_is_closed_when_it_returns() {
    let Some(p) = prereqs() else { return };
    let started = Instant::now();
    let mut w = World::start(&p).await;
    w.invite_ada().await;
    w.pair_and_start_agent().await;
    let fixme = make_repo(&w.workspace, "fixme", FIXME_FILES);
    let proj = w.discover_and_connect("fixme").await;

    w.upstream.script(vec![Turn::Hang("Working on it".into())]);
    let id = start_task(&w, &proj, "edit", "Fix the typo in greeting.txt").await;
    w.ada.wait_task(&id, "running", Duration::from_secs(30), is_state("running")).await;
    loop_until("the model call to be in flight", Duration::from_secs(30), || async { w.tap.llm_calls().into_iter().find(|e| !e.is_done()) }).await;
    let agent_pid = w.agent.pid().unwrap();
    let engine_pids = descendants(agent_pid);
    // The native coding engine runs inside chalk-agent itself: there is no child engine process.
    for pid in &engine_pids {
        let comm = std::process::Command::new("ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase())
            .unwrap_or_default();
        assert!(!comm.contains("opencode"), "no OpenCode child process exists: {pid} {comm}");
    }

    // The computer dies: SIGKILL, no goodbye.
    w.agent.kill9();
    let t_kill = Instant::now();
    let last_seen = w.ada.overview().await["devices"][0]["lastSeenAt"].as_i64().unwrap();
    assert!(!process_alive(agent_pid));
    eprintln!("child processes left behind by the killed agent: {:?}", engine_pids.iter().map(|p| (*p, process_alive(*p))).collect::<Vec<_>>());

    // Right away the server cannot know: the task is still shown as running, not as finished.
    let t = w.ada.task(&id).await;
    assert_eq!(t["state"], "running", "{t}");
    assert_eq!(t["offlineNote"], Value::Null, "no claim yet about the computer");

    // After the online grace the device is reported offline, with the honest explanation, and the
    // project cannot be used.
    let ada = w.ada.clone();
    let offline = loop_until("the device to be reported offline", Duration::from_secs(100), || async {
        let o = ada.overview().await;
        (o["agent"]["state"] == "offline").then_some(o)
    })
    .await;
    let offline_after = t_kill.elapsed().as_secs_f64();
    let gap = offline["serverNow"].as_i64().unwrap() - last_seen;
    eprintln!("offline {offline_after:.1}s after the kill; {gap}s after the last contact");
    assert!((60..=63).contains(&gap), "online for 60 s after the last contact, not {gap}s");
    assert_eq!(offline["devices"][0]["online"], false);
    let explanation = offline["agent"]["explanation"].as_str().unwrap();
    assert!(explanation.contains("can't read, change or test the repository until the Chalk Desktop Agent is running on Test Laptop"), "{explanation}");
    let pr = w.project("fixme").await;
    assert_eq!((pr["online"].clone(), pr["usable"].clone()), (json!(false), json!(false)));
    w.ada.post("/api/buildpro/tasks", json!({ "projectId": proj["id"], "instruction": "another", "kind": "edit" })).await.expect(409, "agent_offline");
    assert_eq!(w.ada.task(&id).await["state"], "running", "still not claimed finished");

    // After the lost-contact threshold the task says so, without pretending to know more.
    let t = loop_until("the lost-contact notice", Duration::from_secs(60), || async {
        let t = w.ada.task(&id).await;
        t["offlineNote"].is_string().then_some(t)
    })
    .await;
    let note = t["offlineNote"].as_str().unwrap();
    eprintln!("lost contact noted {:.1}s after the kill: {note}", t_kill.elapsed().as_secs_f64());
    assert!(note.contains("Lost contact with Test Laptop") && note.contains("may still be running"), "{note}");
    assert_eq!(t["state"], "running", "the server does not guess: {t}");

    // The agent comes back: it says it runs nothing, so the server closes the task as interrupted
    // because of the restart.
    w.agent.run();
    let ada = w.ada.clone();
    loop_until("the agent to be online again", Duration::from_secs(60), || async { (ada.overview().await["agent"]["state"] == "online").then_some(()) }).await;
    let t = w.ada.wait_task(&id, "interrupted by the restart", Duration::from_secs(30), is_state("interrupted")).await;
    // Told by the server's hello reconciliation ("restarted") and then by the agent's own report of
    // the task it found interrupted ("stopped (or was restarted)"): either way, plainly.
    let said = format!("{} {} {}", t["stateLabel"], t["summary"], t["offlineNote"]);
    assert!(said.contains("restarted"), "the person is told the agent restarted: {t}");
    assert_ne!(t["outcome"]["state"], "succeeded");
    assert_eq!(read(&fixme, "greeting.txt"), "hello wrold\n", "nothing was changed");
    assert_eq!(git(&fixme, &["status", "--porcelain"]), "");
    eprintln!("child processes still alive after the agent restarted: {:?}", engine_pids.iter().map(|p| (*p, process_alive(*p))).collect::<Vec<_>>());

    // And it is usable again: the project is not stuck behind the dead task.
    w.upstream.script(vec![Turn::edit("greeting.txt", "wrold", "world"), Turn::text("Fixed the typo.")]);
    let id2 = start_task(&w, &proj, "edit", "Fix the typo in greeting.txt").await;
    let t = finish(&w, &id2).await;
    assert_eq!(t["state"], "succeeded", "{t}");
    assert_eq!(read(&fixme, "greeting.txt"), "hello world\n");
    eprintln!("kill test passed in {:.0}s", started.elapsed().as_secs_f64());
}



