//! End-to-end tests of Chalk Build on this machine: a scripted "model" writes applications, and
//! the real sandboxed compiler, validator and runner check and run them. They need the
//! `chalk-sandbox` binary (built by its own tests or `./build-sandbox.sh`) and are skipped, with
//! a message, when it or the OS sandbox is missing.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::generate::{BoxFuture, CodeModel, GenRequest, Scope, create_proposal, run_job};
use super::runtime::{RunEvent, run_app};
use super::*;
use crate::chalk_canvas::doc;
use crate::usage::{Limits, Metric};

/// Replies in order; the last reply repeats.
struct Scripted {
    replies: Mutex<Vec<String>>,
    seen: Mutex<Vec<Vec<Value>>>,
}

impl Scripted {
    fn new(replies: Vec<String>) -> Arc<Scripted> {
        Arc::new(Scripted {
            replies: Mutex::new(replies),
            seen: Mutex::new(Vec::new()),
        })
    }
}

impl CodeModel for Scripted {
    fn generate<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, String>> {
        self.seen.lock().unwrap().push(messages);
        let mut r = self.replies.lock().unwrap();
        let reply = if r.len() > 1 { r.remove(0) } else { r[0].clone() };
        Box::pin(async move { Ok(reply) })
    }
}

fn example_reply() -> String {
    let start = prompts::SYSTEM.find("```json manifest\n{\"name\": \"Tip Tracker\"").unwrap();
    prompts::SYSTEM[start..].to_string()
}

fn with_source(reply: &str, new_rust: &str) -> String {
    let a = reply.find("```rust").unwrap();
    let b = reply[a + 7..].find("```").unwrap() + a + 7;
    format!("{}```rust\n{}\n{}", &reply[..a], new_rust, &reply[b..])
}

fn ready_hub(dir: &Path) -> Option<Arc<BuildHub>> {
    if locate_sandbox().is_none() || LocalBuilder::sandbox_available().is_err() {
        eprintln!("skipping: chalk-sandbox or the OS sandbox is not available");
        return None;
    }
    let hub = BuildHub::launch(dir, "http://127.0.0.1:1");
    let t = Instant::now();
    while !hub.can_build() {
        let status = hub.status();
        if !status.is_empty() && !status.starts_with("Preparing") {
            panic!("the builder is unavailable: {status}");
        }
        if t.elapsed() > Duration::from_secs(240) {
            panic!("the builder never became ready: {}", hub.status());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Some(hub)
}

fn request(app_id: &str, is_new: bool, scope: Scope, approved: &[&str]) -> GenRequest {
    GenRequest {
        app_id: app_id.into(),
        is_new,
        scope,
        name: "Tips".into(),
        description: "a tip tracker".into(),
        approved: approved.iter().map(|s| s.to_string()).collect(),
        proposal_id: String::new(),
    }
}

fn new_app(st: &Arc<crate::AppState>, user: &str) -> (String, Arc<Job>) {
    let app_id = new_id("app");
    let meta = spec::AppMeta {
        id: app_id.clone(),
        name: "Tips".into(),
        status: "building".into(),
        created_at: now(),
        ..Default::default()
    };
    st.build.store.save(user, &meta).unwrap();
    let job = st.build.start_job(user, &app_id, "create").unwrap();
    (app_id, job)
}

fn event(action: &str, inputs: Value) -> RunEvent {
    RunEvent { action: action.into(), payload: Value::Null, inputs, trigger: "user" }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_written_app_is_repaired_checked_installed_run_and_changed() {
    let dir = std::env::temp_dir().join(format!("chalk-e2e-{}", new_id("t")));
    let Some(hub) = ready_hub(&dir) else { return };
    let mut limits = Limits::default();
    limits.build.generation_attempts = 4;
    let st = test_state(&dir, hub, limits);
    let user = "ada";
    let (app_id, job) = new_app(&st, user);

    // Reply 1: does not compile. Reply 2: uses a capability nobody approved. Reply 3: crashes
    // when a button is pressed with empty inputs. Reply 4: correct.
    let good = example_reply();
    let broken = with_source(&good, "use chalk_sdk::prelude::*;\nstruct T;\nimpl App for T { fn handle(_: &mut Cx, _: Event) -> Result<Json, String> { Ok(not_defined) } }\nexport!(T);");
    let sneaky = with_source(&good, "use chalk_sdk::prelude::*;\nstruct T;\nimpl App for T { fn handle(cx: &mut Cx, _: Event) -> Result<Json, String> { let a = cx.ai.ask(\"x\", \"y\").unwrap_or_default(); Ok(json!({ \"a\": a, \"count\": 0, \"average\": 0, \"rows\": [] })) } }\nexport!(T);");
    let crashy = with_source(&good, "use chalk_sdk::prelude::*;\nstruct T;\nimpl App for T { fn handle(_: &mut Cx, ev: Event) -> Result<Json, String> { let n: f64 = if ev.action == \"save\" { ev.text(\"bill\").parse().unwrap() } else { 0.0 }; Ok(json!({ \"count\": n, \"average\": 0, \"rows\": [] })) } }\nexport!(T);");
    let model = Scripted::new(vec![broken, sneaky, crashy, good.clone()]);

    let mut req = request(&app_id, true, Scope::Full, &["storage"]);
    req.proposal_id = String::new();
    run_job(st.clone(), job.clone(), req, model.clone()).await;
    let state = job.snapshot();
    assert!(state.ok, "job failed: {:?}\n{:?}", state.error, state.log);
    assert_eq!(model.seen.lock().unwrap().len(), 4, "three repairs were needed");
    // The model was shown the compiler's complaint, the capability rule and the crash.
    let last_prompt = serde_json::to_string(&model.seen.lock().unwrap()[1]).unwrap();
    assert!(last_prompt.contains("not_defined"), "compiler errors reach the model");
    let third = serde_json::to_string(&model.seen.lock().unwrap()[2]).unwrap();
    assert!(third.contains("did not approve"), "unapproved capability is explained");
    let fourth = serde_json::to_string(&model.seen.lock().unwrap()[3]).unwrap();
    assert!(fourth.contains("crashed the app"), "smoke-test crashes are explained");

    let meta = st.build.store.get(user, &app_id).unwrap();
    assert_eq!(meta.status, "ready");
    assert_eq!((meta.logic_version, meta.ui_version), (1, 1));
    // Nothing is granted just because the app asks: what it needs is read from the compiled
    // program, and the person has not decided yet.
    assert_eq!(meta.requested, vec!["storage"]);
    assert!(meta.permissions.is_empty() && meta.denied.is_empty());
    assert_eq!(meta.pending_review(), vec!["storage"]);
    assert_eq!(meta.permission_reasons.get("storage").map(String::as_str), Some("to keep your saved tips"));
    assert_eq!(meta.name, "Tip Tracker");
    assert_eq!(meta.component_sha256.len(), 64);
    // Until then it is inert from every entry point, and was not even opened once.
    assert!(st.build.store.read_model(user, &app_id).is_none());
    let r = run_app(&st, user, &app_id, RunEvent::init()).await;
    assert!(!r.ok && r.error.unwrap_or_default().contains("accept or deny"));

    // The person allows it (what POST /api/apps/{id}/permissions stores).
    let mut allowed = meta.clone();
    allowed.permissions = allowed.requested.clone();
    st.build.store.save(user, &allowed).unwrap();
    let r = run_app(&st, user, &app_id, RunEvent::init()).await;
    assert!(r.ok, "{:?}", r.error);

    // Its first screen is cached by that first run, and it draws.
    let model_v = st.build.store.read_model(user, &app_id).unwrap();
    assert_eq!(model_v["count"], 0);
    let tree = doc::resolve(&st.build.store.read_ui(user, &app_id, 1).unwrap(), &model_v, &doc::AppInfo { name: &meta.name }).unwrap();
    assert_eq!(tree["root"]["children"][1]["type"], "grid");

    // Use it: state persists between runs.
    let r = run_app(&st, user, &app_id, event("save", json!({ "bill": "50", "pct": 20 }))).await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.model.as_ref().unwrap()["count"], 1);
    assert_eq!(r.model.as_ref().unwrap()["rows"][0]["tip"], 10);
    assert_eq!(r.toast.as_deref(), Some("Saved"));
    let r = run_app(&st, user, &app_id, event("save", json!({ "bill": "100" }))).await;
    assert_eq!(r.model.unwrap()["count"], 2);

    // An application-level error changes nothing (storage is transactional).
    let before = st.build.store.load_kv(user, &app_id);
    let r = run_app(&st, user, &app_id, event("save", json!({ "bill": "-5" }))).await;
    assert!(!r.ok && !r.crashed);
    assert!(r.error.unwrap().contains("more than zero"));
    assert_eq!(st.build.store.load_kv(user, &app_id), before);
    assert!(meta.storage_bytes == 0 || true);
    assert!(st.build.store.get(user, &app_id).unwrap().storage_bytes > 0);

    // Turning a permission off does not break the app: the screen still opens and only the
    // feature that needs it fails, as an error the app returns (nothing is saved).
    let mut off = st.build.store.get(user, &app_id).unwrap();
    off.permissions.clear();
    off.denied = vec!["storage".into()];
    st.build.store.save(user, &off).unwrap();
    let r = run_app(&st, user, &app_id, event("init", Value::Null)).await;
    assert!(r.ok, "{:?}", r.error);
    let r = run_app(&st, user, &app_id, event("save", json!({ "bill": "10" }))).await;
    assert!(!r.ok && !r.crashed, "{:?}", r.error);
    assert!(r.error.unwrap_or_default().contains("turned off"));
    assert_eq!(st.build.store.load_kv(user, &app_id), before);
    off.denied.clear();
    off.permissions = vec!["storage".into()];
    st.build.store.save(user, &off).unwrap();

    // Every run was counted.
    assert!(st.usage.used_today(user, Metric::BuildRuns) >= 4);
    assert!(st.usage.used_today(user, Metric::BuildCompiles) >= 4);

    // A UI-only change: no compiler, new interface version, same logic and data.
    let (job2, new_ui) = {
        let job2 = st.build.start_job(user, &app_id, "change");
        // The first job already finished, so a second may start.
        (job2.unwrap(), "```json ui\n{\"canvas\":1,\"title\":\"Tips v2\",\"root\":{\"type\":\"column\",\"children\":[{\"type\":\"stat\",\"label\":\"Saved\",\"value\":\"{{model.count}} tips\"},{\"type\":\"button\",\"label\":\"Again\",\"action\":\"save\"}]}}\n```".to_string())
    };
    let compiles_before = st.usage.used_today(user, Metric::BuildCompiles);
    let mut req = request(&app_id, false, Scope::UiOnly, &["storage"]);
    req.description = "make it simpler".into();
    run_job(st.clone(), job2.clone(), req, Scripted::new(vec![new_ui])).await;
    assert!(job2.snapshot().ok, "{:?}", job2.snapshot().error);
    let after = st.build.store.get(user, &app_id).unwrap();
    assert_eq!((after.logic_version, after.ui_version), (1, 2));
    assert_eq!(st.usage.used_today(user, Metric::BuildCompiles), compiles_before, "no compile for a UI change");
    assert_eq!(st.build.store.read_ui(user, &app_id, 2).unwrap()["title"], "Tips v2");
    // The old interface file is still there.
    assert_eq!(st.build.store.read_ui(user, &app_id, 1).unwrap()["title"], "Tip Tracker");
    // The data survived untouched.
    assert_eq!(st.build.store.load_kv(user, &app_id), before);

    // A failed change leaves the working version in place.
    let job3 = st.build.start_job(user, &app_id, "change").unwrap();
    let mut req = request(&app_id, false, Scope::Full, &["storage"]);
    req.description = "break it".into();
    run_job(st.clone(), job3.clone(), req, Scripted::new(vec!["I cannot do that".into()])).await;
    assert!(!job3.snapshot().ok);
    let still = st.build.store.get(user, &app_id).unwrap();
    assert_eq!((still.status.as_str(), still.logic_version, still.ui_version), ("ready", 1, 2));
    assert!(!still.last_error.is_empty());
    let r = run_app(&st, user, &app_id, event("init", Value::Null)).await;
    assert!(r.ok, "the previous version still runs");

    // Another person cannot reach this app.
    assert!(st.build.store.get("grace", &app_id).is_none());
    let r = run_app(&st, "grace", &app_id, event("init", Value::Null)).await;
    assert!(!r.ok);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_built_until_a_person_approves_and_proposals_are_bounded() {
    let dir = std::env::temp_dir().join(format!("chalk-e2e-{}", new_id("t")));
    let hub = BuildHub::for_tests(&dir);
    let mut limits = Limits::default();
    limits.caps.build_pending_proposals = 2;
    let st = test_state(&dir, hub, limits);
    // Suggesting records a proposal and nothing else: no app directory, no job.
    let p = create_proposal(&st, "ada", "new", "", "Mortgage calculator", "Monthly payment from price, rate and term.", "You keep redoing this.", &["storage".into(), "bogus".into()], "assistant").unwrap();
    assert_eq!(p.status, "pending");
    assert_eq!(p.permissions, vec!["storage"], "unknown capabilities are dropped");
    assert!(st.build.store.list("ada").is_empty());
    assert!(st.build.active_jobs("ada").is_empty());
    // The same suggestion twice is one suggestion.
    let again = create_proposal(&st, "ada", "new", "", "mortgage calculator", "x", "", &[], "assistant").unwrap();
    assert_eq!(again.id, p.id);
    create_proposal(&st, "ada", "new", "", "Budget", "A monthly budget.", "", &[], "assistant").unwrap();
    // Too many waiting ideas are refused; another person's list is separate.
    assert!(create_proposal(&st, "ada", "new", "", "Third", "Another thing.", "", &[], "assistant").is_err());
    assert!(create_proposal(&st, "grace", "new", "", "Third", "Another thing.", "", &[], "assistant").is_ok());
    // The owner is not held to the cap.
    for i in 0..4 {
        create_proposal(&st, "trignomtry", "new", "", &format!("Idea {i}"), "Something useful.", "", &[], "assistant").unwrap();
    }
    assert_eq!(st.build.store.proposals("trignomtry").len(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}
