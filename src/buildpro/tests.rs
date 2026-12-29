//! Build Pro end to end: the real handlers over a real loopback server (the approach of the
//! entitlement tests), a fake OpenAI-compatible upstream on loopback for the proxy, and the hub's
//! controllable clock for everything that depends on time. No sleeps are used to move time (the one
//! long-poll timeout test waits one real second), and nothing leaves the machine.

use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use chalk_protocol::{
    AgentEvent, Approval, ApprovalKind, Capabilities, ChangeKind, CheckResult, CheckStatus, DiffPayload,
    DiscoveredProject, EngineInfo, EventEnvelope, FileChange, Freshness, GitInfo, Hello, LogStream, Outcome,
    PROTOCOL_VERSION, PlanStatus, PlanStep, ProjectReport, TaskState, Verification, default_grants,
};
use serde_json::{Value, json};

use super::{BuildProHub, ALIAS};
use crate::{
    AppState,
    build::{BuildHub, test_state},
    entitlements::OWNER_USERNAME,
    model::{ModelClient, Provider},
    routing::{Operation, Route, Routing, RoutingTable},
    usage::{Limits, Metric},
};

// ---- fake upstream ------------------------------------------------------------------------------------

#[derive(Clone)]
enum UpMode {
    Json { usage: bool },
    Sse { usage: bool },
    /// One chunk, then silence for as long as the connection lives (a provider that hangs).
    Stall,
    Fail { status: u16 },
}

#[derive(Clone)]
struct Seen {
    headers: Vec<(String, String)>,
    body: Value,
}

#[derive(Clone)]
struct Upstream {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    mode: Arc<Mutex<UpMode>>,
}

const UPSTREAM_KEY: &str = "sk-UPSTREAM-SECRET-0001";

async fn up_chat(State(u): State<Upstream>, headers: HeaderMap, body: Bytes) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    u.seen.lock().unwrap().push(Seen {
        headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string())).collect(),
        body: parsed,
    });
    let mode = u.mode.lock().unwrap().clone();
    match mode {
        UpMode::Json { usage } => {
            let mut v = json!({
                "id": "chatcmpl-1", "object": "chat.completion", "model": "real-model",
                "choices": [{ "index": 0, "message": { "role": "assistant", "content": "hello" }, "finish_reason": "stop" }],
            });
            if usage {
                v["usage"] = json!({ "prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18 });
            }
            (StatusCode::OK, [("content-type", "application/json"), ("x-upstream-internal", "db1.corp")], v.to_string()).into_response()
        }
        UpMode::Sse { usage } => {
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::convert::Infallible>>(8);
            tokio::spawn(async move {
                let mut chunks = vec![
                    json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "he" } }] }),
                    json!({ "choices": [{ "index": 0, "delta": { "content": "llo" } }] }),
                ];
                if usage {
                    chunks.push(json!({ "choices": [], "usage": { "prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18 } }));
                }
                for c in chunks {
                    let _ = tx.send(Ok(Bytes::from(format!("data: {c}\n\n")))).await;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                let _ = tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n"))).await;
            });
            Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)))
                .unwrap()
        }
        UpMode::Stall => {
            let first = Bytes::from(format!("data: {}\n\n", json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "he" } }] })));
            let head = tokio_stream::iter([Ok::<Bytes, std::convert::Infallible>(first)]);
            let tail = tokio_stream::pending::<Result<Bytes, std::convert::Infallible>>();
            use tokio_stream::StreamExt;
            Response::builder().status(200).header("content-type", "text/event-stream").body(Body::from_stream(head.chain(tail))).unwrap()
        }
        UpMode::Fail { status } => (
            StatusCode::from_u16(status).unwrap(),
            [("content-type", "application/json"), ("x-upstream-internal", "db1.corp")],
            format!("{{\"error\":{{\"message\":\"invalid api key {UPSTREAM_KEY} at http://10.0.0.7:8080/internal\"}}}}"),
        )
            .into_response(),
    }
}

async fn fake_upstream() -> Upstream {
    let u = Upstream { addr: "127.0.0.1:0".parse().unwrap(), seen: Arc::default(), mode: Arc::new(Mutex::new(UpMode::Json { usage: true })) };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(up_chat))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(u.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Upstream { addr, ..u }
}

// ---- harness ------------------------------------------------------------------------------------------

struct H {
    st: Arc<AppState>,
    base: String,
    http: reqwest::Client,
    dir: PathBuf,
    up: Upstream,
}

impl Drop for H {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chalk-buildpro-{tag}-{}", crate::learner::new_id("t")));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn now() -> i64 {
    crate::store::now()
}

async fn harness() -> H {
    harness_with(Limits::default()).await
}

async fn harness_with(limits: Limits) -> H {
    let dir = temp_dir("h");
    let up = fake_upstream().await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut st = test_state(&dir, BuildHub::for_tests(&dir), limits);
    {
        let s = Arc::get_mut(&mut st).unwrap();
        s.http = http.clone();
        let mut table = RoutingTable::default();
        let route = Route { model: Some("real-model".into()), max_tokens: Some(1024), token_weight: Some(2.0), ..Route::default() };
        table.routes.get_mut(Operation::BuildPro.id()).unwrap().insert("pro".into(), route);
        s.routing = Arc::new(Routing::in_memory(table));
        let mut client = ModelClient::from_env(http.clone()).with_api_key(UPSTREAM_KEY);
        client.provider = Provider::OpenAi;
        client.base_url = format!("http://{}", up.addr);
        client.model = "server-default".into();
        *s.model.write().unwrap() = client;
    }
    let app = Router::new().merge(super::routes()).with_state(st.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    st.buildpro.set_public_url(&format!("http://{addr}"));
    // Time stands still until a test moves it, so every time-based rule is exact.
    st.buildpro.clock.freeze();
    H { st, base: format!("http://{addr}"), http, dir, up }
}

impl H {
    fn sign_in(&self, user: &str) -> String {
        self.st.store.link_vortice_user(&format!("sub-{user}"), user, user).unwrap_or_else(|_| panic!("account {user}"));
        self.st.store.start_session(user).unwrap()
    }

    fn make_pro(&self, user: &str, overrides: Option<Value>) {
        self.st.entitlements.invite(OWNER_USERNAME, user, "", None, overrides).unwrap();
    }

    async fn call(&self, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let (status, _, value) = self.call_full(method, path, token, body, &[]).await;
        (status, value)
    }

    async fn call_full(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> (u16, HeaderMap, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let text = resp.text().await.unwrap();
        (status, headers, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    fn tick(&self) {
        let _ = self.st.buildpro.tick(&self.st);
    }

    fn advance(&self, secs: i64) {
        self.st.buildpro.clock.advance(secs);
    }

    fn task_state(&self, id: &str) -> TaskState {
        self.st.buildpro.read(|c, _| c.tasks[id].rec.state)
    }

    fn used(&self, user: &str, m: Metric) -> u64 {
        self.st.usage.used_today(user, m)
    }

    /// Every file under the Build Pro directory, as text.
    fn all_files(&self) -> Vec<(PathBuf, String)> {
        fn walk(dir: &std::path::Path, out: &mut Vec<(PathBuf, String)>) {
            for e in fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push((p.clone(), fs::read_to_string(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.dir.join("buildpro"), &mut out);
        out
    }
}

/// A Chalk Pro person with one paired, online computer and one connected project (`prj_site`).
struct Fx {
    session: String,
    device_id: String,
    token: String,
    project: String,
    acked: AtomicU64,
}

fn proj(id: &str, name: &str) -> ProjectReport {
    ProjectReport {
        id: id.into(),
        name: name.into(),
        display_path: format!("~/dev/{name}"),
        description: "A project".into(),
        language: Some("Rust".into()),
        framework: None,
        git: Some(GitInfo { branch: Some("main".into()), head: Some("abc123".into()), ..GitInfo::default() }),
        freshness: Freshness::Current,
        freshness_note: None,
        entry_points: vec!["src/main.rs".into()],
        build_commands: vec![],
        test_commands: vec![],
        summary: Some("Prose summary.".into()),
        grants: default_grants(),
        last_activity_at: None,
        updated_at: now(),
    }
}

fn hello_body(projects: Vec<ProjectReport>, running: &[&str]) -> Value {
    serde_json::to_value(Hello {
        agent_version: "0.3.1".into(),
        protocol: PROTOCOL_VERSION,
        device_name: "Test Mac".into(),
        capabilities: Capabilities {
            engines: vec![EngineInfo { id: "native".into(), name: "Chalk Native".into(), version: Some("1".into()), available: true, note: None }],
            features: vec!["git".into()],
            os: "macos".into(),
            arch: "arm64".into(),
            max_concurrent_tasks: 2,
        },
        projects,
        running_tasks: running.iter().map(|s| s.to_string()).collect(),
        authorized_roots: vec!["~/dev".into()],
    })
    .unwrap()
}

impl H {
    /// Pairs a computer for `user` (already Pro and signed in) through the real endpoints.
    async fn pair(&self, session: &str, name: &str) -> (String, String) {
        let (s, v) = self.call(Method::POST, "/api/buildpro/devices/pair", Some(session), None).await;
        assert_eq!(s, 200, "{v}");
        let code = v["code"].as_str().unwrap().to_string();
        let (s, v) = self
            .call(
                Method::POST,
                "/api/agent/claim",
                None,
                Some(json!({ "code": code, "deviceName": name, "platform": "macos-arm64", "agentVersion": "0.3.1", "protocol": PROTOCOL_VERSION })),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        (v["deviceId"].as_str().unwrap().into(), v["token"].as_str().unwrap().into())
    }

    async fn fx(&self, user: &str) -> Fx {
        self.fx_with(user, None).await
    }

    async fn fx_with(&self, user: &str, overrides: Option<Value>) -> Fx {
        self.make_pro(user, overrides);
        let session = self.sign_in(user);
        let (device_id, token) = self.pair(&session, "Test Mac").await;
        let fx = Fx { session, device_id, token, project: "prj_site".into(), acked: AtomicU64::new(0) };
        let (s, v) = self.call(Method::POST, "/api/agent/hello", Some(&fx.token), Some(hello_body(vec![proj("prj_site", "Bakery Site")], &[]))).await;
        assert_eq!(s, 200, "{v}");
        fx
    }

    async fn hello(&self, fx: &Fx, running: &[&str]) -> (u16, Value) {
        self.call(Method::POST, "/api/agent/hello", Some(&fx.token), Some(hello_body(vec![proj("prj_site", "Bakery Site")], running))).await
    }

    /// One poll that returns at once; also the heartbeat. Everything up to `acked` is acknowledged.
    async fn poll(&self, fx: &Fx) -> Vec<Value> {
        let after = fx.acked.load(Ordering::SeqCst);
        let (s, v) = self.call(Method::GET, &format!("/api/agent/commands?after={after}&wait=0"), Some(&fx.token), None).await;
        assert_eq!(s, 200, "{v}");
        v["commands"].as_array().unwrap().clone()
    }

    /// Polls and acknowledges what it got (the agent has handled it).
    async fn take(&self, fx: &Fx) -> Vec<Value> {
        let cmds = self.poll(fx).await;
        if let Some(last) = cmds.last() {
            fx.acked.store(last["seq"].as_u64().unwrap(), Ordering::SeqCst);
        }
        cmds
    }

    async fn start(&self, fx: &Fx, body: Value) -> (u16, Value) {
        let mut b = json!({ "projectId": fx.project, "instruction": "Add a price formatter" });
        for (k, v) in body.as_object().unwrap() {
            b[k] = v.clone();
        }
        self.call(Method::POST, "/api/buildpro/tasks", Some(&fx.session), Some(b)).await
    }

    /// Starts a task and has the agent take the command; returns the task id and the `StartTask`.
    async fn run_task(&self, fx: &Fx, body: Value) -> (String, Value) {
        let (s, v) = self.start(fx, body).await;
        assert_eq!(s, 202, "{v}");
        let id = v["task"]["id"].as_str().unwrap().to_string();
        let cmds = self.take(fx).await;
        let start = cmds
            .iter()
            .find(|c| c["command"]["type"] == "start_task" && c["command"]["taskId"] == id)
            .unwrap_or_else(|| panic!("no StartTask for {id} in {cmds:?}"))
            .clone();
        (id, start)
    }

    async fn events(&self, fx: &Fx, events: Vec<EventEnvelope>) -> Value {
        let (s, v) = self.call(Method::POST, "/api/agent/events", Some(&fx.token), Some(json!({ "events": events }))).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    /// Accepted + running, as an agent that began the task would report it.
    async fn begin(&self, fx: &Fx, id: &str) {
        let v = self
            .events(
                fx,
                vec![
                    e(1, AgentEvent::TaskState { task_id: id.into(), state: TaskState::Preflight, message: None }),
                    e(2, AgentEvent::TaskAccepted { task_id: id.into(), branch: Some("main".into()), head: Some("abc123".into()), dirty_files: 0, engine: "native".into() }),
                    e(3, AgentEvent::TaskState { task_id: id.into(), state: TaskState::Running, message: None }),
                ],
            )
            .await;
        assert_eq!(v["accepted"], 3, "{v}");
    }

    async fn task(&self, fx: &Fx, id: &str) -> Value {
        let (s, v) = self.call(Method::GET, &format!("/api/buildpro/tasks/{id}"), Some(&fx.session), None).await;
        assert_eq!(s, 200, "{v}");
        v["task"].clone()
    }
}

fn e(seq: u64, event: AgentEvent) -> EventEnvelope {
    EventEnvelope { seq, at: now(), event }
}

fn check(status: CheckStatus) -> CheckResult {
    CheckResult { command: None, status, output_tail: None }
}

fn outcome(state: TaskState, repo_changed: bool, build: CheckStatus, tests: CheckStatus) -> Outcome {
    Outcome {
        state,
        summary: "Added a price formatter to the menu page.".into(),
        error: None,
        verification: Some(Verification {
            engine_exit_ok: true,
            repo_changed,
            build: check(build),
            tests: check(tests),
            undeclared_changes: vec![],
            external_changes: vec![],
            notes: vec![],
        }),
        changed_files: vec![],
        diff: None,
        commands_run: 5,
        duration_secs: 40,
        branch: Some("main".into()),
        head_before: Some("abc123".into()),
        head_after: Some("def456".into()),
    }
}

fn finished(id: &str, o: Outcome) -> AgentEvent {
    AgentEvent::Finished { task_id: id.into(), outcome: Box::new(o) }
}

fn file(path: &str) -> FileChange {
    FileChange { path: path.into(), kind: ChangeKind::Modified, additions: 2, deletions: 1, redacted: false, had_prior_changes: false }
}

fn approval(id: &str, kind: ApprovalKind) -> Approval {
    Approval { id: id.into(), kind, capability: None, title: format!("Approval {id}"), detail: "Needs a person.".into(), command: Some("npm install".into()), paths: vec![], form: None }
}

/// A fresh Pro person on a fresh harness, with a running task.
async fn running_task() -> (H, Fx, String) {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &id).await;
    (h, fx, id)
}

fn contains_secret(files: &[(PathBuf, String)], secret: &str) -> bool {
    files.iter().any(|(_, text)| text.contains(secret))
}

// ======================================================================================================
// pairing, devices, authentication
// ======================================================================================================

#[tokio::test]
async fn a_pairing_code_is_single_use_hashed_and_expires() {
    let h = harness().await;
    h.make_pro("pat", None);
    let session = h.sign_in("pat");
    let (s, v) = h.call(Method::POST, "/api/buildpro/devices/pair", Some(&session), None).await;
    assert_eq!(s, 200, "{v}");
    let code = v["code"].as_str().unwrap().to_string();
    let plain: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    assert!(plain.len() >= 8, "at least 8 characters from the alphabet");
    assert!(!plain.contains(['0', 'O', '1', 'I']), "the alphabet leaves out look-alikes");
    assert!(v["command"].as_str().unwrap().contains(&code) && v["command"].as_str().unwrap().contains(&h.base));
    assert_eq!(v["expiresAt"].as_i64().unwrap() - h.st.buildpro.now(), 600);
    assert!(!contains_secret(&h.all_files(), &plain), "only a hash of the code is stored");

    let claim = |c: &str| {
        json!({ "code": c, "deviceName": "Mac", "platform": "macos", "agentVersion": "1", "protocol": PROTOCOL_VERSION })
    };
    let (s, v) = h.call(Method::POST, "/api/agent/claim", None, Some(claim(&code.to_lowercase()))).await;
    assert_eq!(s, 200, "case and the dash do not matter: {v}");
    let (s, v) = h.call(Method::POST, "/api/agent/claim", None, Some(claim(&code))).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_code")), "a code works once");

    // An unused code stops working after ten minutes.
    let (_, v) = h.call(Method::POST, "/api/buildpro/devices/pair", Some(&session), None).await;
    let late = v["code"].as_str().unwrap().to_string();
    h.advance(601);
    let (s, v) = h.call(Method::POST, "/api/agent/claim", None, Some(claim(&late))).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_code")));
}

#[tokio::test]
async fn wrong_codes_are_rejected_alike_and_claims_are_rate_limited() {
    let h = harness().await;
    let body = json!({ "code": "ABCDE-FGHJK", "deviceName": "Mac", "platform": "macos", "agentVersion": "1", "protocol": PROTOCOL_VERSION });
    for _ in 0..10 {
        let (s, v) = h.call(Method::POST, "/api/agent/claim", None, Some(body.clone())).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("invalid_code")));
    }
    let (s, headers, v) = h.call_full(Method::POST, "/api/agent/claim", None, Some(body), &[]).await;
    assert_eq!((s, v["code"].as_str()), (429, Some("rate_limited")), "{v}");
    assert!(headers.get("retry-after").is_some());
    // Garbage is a clean 400, not a crash.
    let (s, _) = h.call(Method::POST, "/api/agent/claim", None, Some(json!({ "nope": 1 }))).await;
    assert!(s == 400 || s == 429);
}

#[tokio::test]
async fn a_code_needs_its_owner_to_still_be_pro_when_it_is_claimed() {
    let h = harness().await;
    h.make_pro("pat", None);
    let session = h.sign_in("pat");
    let (_, v) = h.call(Method::POST, "/api/buildpro/devices/pair", Some(&session), None).await;
    let code = v["code"].as_str().unwrap().to_string();
    h.st.entitlements.suspend(OWNER_USERNAME, "pat", "").unwrap();
    let (s, v) = h
        .call(Method::POST, "/api/agent/claim", None, Some(json!({ "code": code, "deviceName": "Mac", "platform": "x", "agentVersion": "1", "protocol": PROTOCOL_VERSION })))
        .await;
    assert_eq!((s, v["code"].as_str()), (403, Some("pro_suspended")), "{v}");
}

#[tokio::test]
async fn device_tokens_authenticate_only_their_own_computer_and_only_hashes_are_stored() {
    let h = harness().await;
    let a = h.fx("pat").await;
    let b = h.fx("sam").await;
    // Unknown, malformed and missing tokens.
    for t in ["", "nope", "cdt.dev_0000000000000000.", &format!("cdt.{}.{}", a.device_id, "0".repeat(64)), &a.token.replace("cdt.", "ctt.")] {
        let (s, v) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(t), None).await;
        assert_eq!((s, v["code"].as_str()), (401, Some("invalid_token")), "{t}");
    }
    let (s, _) = h.call(Method::GET, "/api/agent/commands?wait=0", None, None).await;
    assert_eq!(s, 401);
    // A session cookie/token is not a device token, and a device token is not a session.
    let (s, _) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(&a.session), None).await;
    assert_eq!(s, 401);
    let (s, _) = h.call(Method::GET, "/api/buildpro/devices", Some(&a.token), None).await;
    assert_eq!(s, 401);
    // Each token is its own computer's.
    assert_eq!(h.call(Method::GET, "/api/agent/commands?wait=0", Some(&a.token), None).await.0, 200);
    assert_eq!(h.call(Method::GET, "/api/agent/commands?wait=0", Some(&b.token), None).await.0, 200);
    // The secret of a token is nowhere on disk.
    let secret_of = |t: &str| t.rsplit('.').next().unwrap().to_string();
    let files = h.all_files();
    assert!(!files.is_empty());
    assert!(!contains_secret(&files, &secret_of(&a.token)) && !contains_secret(&files, &secret_of(&b.token)));
    assert!(files.iter().any(|(p, t)| p.ends_with("hub.json") && t.contains(&a.device_id)));
}

#[tokio::test]
async fn people_cannot_see_or_touch_each_others_devices_projects_or_tasks() {
    let h = harness().await;
    let a = h.fx("pat").await;
    let b = h.fx("sam").await;
    let (task, _) = h.run_task(&a, json!({})).await;
    // Lists hold only your own.
    let (_, v) = h.call(Method::GET, "/api/buildpro/devices", Some(&b.session), None).await;
    assert_eq!(v["devices"].as_array().unwrap().len(), 1);
    assert_eq!(v["devices"][0]["id"], b.device_id.as_str());
    let (_, v) = h.call(Method::GET, "/api/buildpro/tasks", Some(&b.session), None).await;
    assert!(v["tasks"].as_array().unwrap().is_empty());
    // By id, another account's things do not exist.
    let id = &a.device_id;
    for (m, p, body) in [
        (Method::PATCH, format!("/api/buildpro/devices/{id}"), Some(json!({ "name": "mine" }))),
        (Method::POST, format!("/api/buildpro/devices/{id}/discover"), None),
        (Method::GET, format!("/api/buildpro/devices/{id}/candidates"), None),
        (Method::POST, format!("/api/buildpro/devices/{id}/connect"), Some(json!({ "candidateId": "c1" }))),
        (Method::DELETE, format!("/api/buildpro/devices/{id}"), None),
        (Method::GET, "/api/buildpro/projects/prj_site".into(), None),
        (Method::POST, "/api/buildpro/projects/prj_site/refresh".into(), None),
        (Method::POST, "/api/buildpro/projects/prj_site/grants".into(), Some(json!({ "capability": "network", "mode": "deny" }))),
        (Method::GET, format!("/api/buildpro/tasks/{task}"), None),
        (Method::GET, format!("/api/buildpro/tasks/{task}/events"), None),
        (Method::POST, format!("/api/buildpro/tasks/{task}/cancel"), None),
        (Method::POST, format!("/api/buildpro/tasks/{task}/approvals/a1"), Some(json!({ "decision": "approve" }))),
    ] {
        let (s, v) = h.call(m.clone(), &p, Some(&b.session), body).await;
        // Sam has a project with the same id on his own computer, so project routes answer for *his*.
        if p.contains("/projects/") {
            assert!(s == 200 || s == 202, "{m} {p}: {s} {v}");
        } else {
            assert_eq!(s, 404, "{m} {p}: {v}");
        }
    }
    // Pat's computer and task are untouched: nothing of Sam's reached Pat's queue, and Sam's
    // project routes went to Sam's own computer.
    assert_eq!(h.task_state(&task), TaskState::Queued);
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&a.device_id].queue.len()), 1, "only Pat's own start command");
    assert!(h.st.buildpro.read(|c, _| c.devices[&b.device_id].queue.len()) >= 2, "Sam's refresh and grant went to Sam's computer");
    let (s, _) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(&a.token), None).await;
    assert_eq!(s, 200);
    // A task on a project only Pat has cannot be started by Sam.
    h.hello(&a, &[]).await;
    let (s, v) = h
        .call(Method::POST, "/api/buildpro/tasks", Some(&b.session), Some(json!({ "projectId": "prj_unknown", "instruction": "x" })))
        .await;
    assert_eq!((s, v["code"].as_str()), (404, Some("not_found")));
}

#[tokio::test]
async fn people_without_chalk_pro_are_refused_on_every_route_and_cannot_spoof_a_tier() {
    let h = harness().await;
    let a = h.fx("pat").await;
    let (task, _) = h.run_task(&a, json!({})).await;
    h.sign_in("free");
    let free = h.st.store.start_session("free").unwrap();
    h.sign_in("sus");
    h.make_pro("sus", None);
    let sus = h.st.store.start_session("sus").unwrap();
    h.st.entitlements.suspend(OWNER_USERNAME, "sus", "").unwrap();
    h.sign_in("gone");
    h.make_pro("gone", None);
    let gone = h.st.store.start_session("gone").unwrap();
    h.st.entitlements.revoke(OWNER_USERNAME, "gone", "").unwrap();

    let routes: Vec<(Method, String, Option<Value>)> = vec![
        (Method::POST, "/api/buildpro/devices/pair".into(), None),
        (Method::GET, "/api/buildpro/devices".into(), None),
        (Method::PATCH, "/api/buildpro/devices/dev_0000000000000000".into(), Some(json!({ "name": "x" }))),
        (Method::DELETE, "/api/buildpro/devices/dev_0000000000000000".into(), None),
        (Method::POST, "/api/buildpro/devices/dev_0000000000000000/discover".into(), None),
        (Method::GET, "/api/buildpro/devices/dev_0000000000000000/candidates".into(), None),
        (Method::POST, "/api/buildpro/devices/dev_0000000000000000/connect".into(), Some(json!({ "candidateId": "c" }))),
        (Method::GET, "/api/buildpro/projects".into(), None),
        (Method::GET, "/api/buildpro/projects/prj_site".into(), None),
        (Method::POST, "/api/buildpro/projects/prj_site/refresh".into(), None),
        (Method::POST, "/api/buildpro/projects/prj_site/disconnect".into(), None),
        (Method::POST, "/api/buildpro/projects/prj_site/relocate".into(), Some(json!({ "candidateId": "c" }))),
        (Method::POST, "/api/buildpro/projects/prj_site/grants".into(), Some(json!({ "capability": "network", "mode": "deny" }))),
        (Method::GET, "/api/buildpro/tasks".into(), None),
        (Method::POST, "/api/buildpro/tasks".into(), Some(json!({ "projectId": "prj_site", "instruction": "x", "tier": "pro" }))),
        (Method::GET, format!("/api/buildpro/tasks/{task}"), None),
        (Method::GET, format!("/api/buildpro/tasks/{task}/events"), None),
        (Method::POST, format!("/api/buildpro/tasks/{task}/cancel"), None),
        (Method::POST, format!("/api/buildpro/tasks/{task}/approvals/a1"), Some(json!({ "decision": "approve" }))),
    ];
    for (who, token, code) in [("free", &free, "pro_required"), ("suspended", &sus, "pro_suspended"), ("revoked", &gone, "pro_required")] {
        for (m, p, body) in &routes {
            let (s, _, v) = h
                .call_full(m.clone(), p, Some(token), body.clone(), &[("x-chalk-tier", "pro"), ("x-tier", "pro"), ("x-chalk-plan", "pro")])
                .await;
            assert_eq!((s, v["code"].as_str()), (403, Some(code)), "{who} {m} {p}: {v}");
            let (s, v) = h.call(m.clone(), &format!("{p}{}tier=pro&plan=pro", if p.contains('?') { "&" } else { "?" }), Some(token), body.clone()).await;
            assert_eq!(s, 403, "{who} {m} {p} with a tier in the query: {v}");
        }
        // The overview and plan explain, honestly, instead of refusing.
        let (s, v) = h.call(Method::GET, "/api/buildpro", Some(token), None).await;
        assert_eq!(s, 200);
        assert_eq!(v["entitled"], false);
        assert_eq!(v["inviteOnly"], true);
        assert!(!v["message"].as_str().unwrap().is_empty());
        for k in ["devices", "projects", "tasks", "capabilities", "usage"] {
            assert!(v[k].as_array().unwrap().is_empty(), "{who} {k}");
        }
        let (s, v) = h.call(Method::GET, "/api/buildpro/plan", Some(token), None).await;
        assert_eq!((s, v["entitled"].clone()), (200, json!(false)));
    }
    // Signed out is 401 everywhere.
    for (m, p, body) in &routes {
        let (s, _) = h.call(m.clone(), p, None, body.clone()).await;
        assert_eq!(s, 401, "{m} {p}");
    }
    assert_eq!(h.call(Method::GET, "/api/buildpro", None, None).await.0, 401);
    // And nothing was created for the refused.
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks.len()), 1);
}

#[tokio::test]
async fn agents_of_cut_off_owners_are_refused_with_a_message_they_can_show() {
    let (h, fx, id) = running_task().await;
    h.st.entitlements.suspend(OWNER_USERNAME, "pat", "").unwrap();
    for (m, p, body) in [
        (Method::POST, "/api/agent/hello", Some(hello_body(vec![], &[]))),
        (Method::GET, "/api/agent/commands?wait=0", None),
        (Method::POST, "/api/agent/events", Some(json!({ "events": [] }))),
    ] {
        let (s, v) = h.call(m, p, Some(&fx.token), body).await;
        assert_eq!((s, v["code"].as_str()), (403, Some("pro_suspended")), "{p}: {v}");
        assert!(v["error"].as_str().unwrap().contains("Pro"));
    }
    h.st.entitlements.reinstate(OWNER_USERNAME, "pat", "").unwrap();
    assert_eq!(h.call(Method::GET, "/api/agent/commands?wait=0", Some(&fx.token), None).await.0, 200);
    h.st.entitlements.revoke(OWNER_USERNAME, "pat", "").unwrap();
    let (s, v) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(&fx.token), None).await;
    assert_eq!((s, v["code"].as_str()), (403, Some("pro_required")));
    // An agent cannot make itself Pro by sending a tier.
    let (s, _, _) = h.call_full(Method::GET, "/api/agent/commands?wait=0&tier=pro", Some(&fx.token), None, &[("x-chalk-tier", "pro")]).await;
    assert_eq!(s, 403);
    let _ = id;
}

#[tokio::test]
async fn revoking_a_device_ends_its_token_interrupts_its_tasks_and_drops_its_queue() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (running, start) = h.run_task(&fx, json!({ "kind": "inspect" })).await;
    h.begin(&fx, &running).await;
    // A second task whose command is still queued.
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202);
    let queued = v["task"]["id"].as_str().unwrap().to_string();
    let task_token = start["command"]["llm"]["apiKey"].as_str().unwrap().to_string();

    let (s, _) = h.call(Method::DELETE, &format!("/api/buildpro/devices/{}", fx.device_id), Some(&fx.session), None).await;
    assert_eq!(s, 200);
    // The token is dead at once, with a message that says why.
    let (s, v) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(&fx.token), None).await;
    assert_eq!((s, v["code"].as_str()), (401, Some("device_revoked")));
    for id in [&running, &queued] {
        assert_eq!(h.task_state(id), TaskState::Interrupted, "{id}");
    }
    let t = h.task(&fx, &running).await;
    assert!(t["stateLabel"].as_str().unwrap().contains("disconnected"));
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&fx.device_id].queue.len()), 0);
    // It is gone from the lists, and the model proxy token of its task is dead too.
    let (_, v) = h.call(Method::GET, "/api/buildpro/devices", Some(&fx.session), None).await;
    assert!(v["devices"].as_array().unwrap().is_empty());
    let (s, _) = h
        .call(Method::POST, "/api/agent/llm/v1/chat/completions", Some(&task_token), Some(json!({ "messages": [{ "role": "user", "content": "hi" }] })))
        .await;
    assert_eq!(s, 401);
    // Nothing can be started on it any more.
    let (s, _) = h.start(&fx, json!({})).await;
    assert_eq!(s, 404);
    // Revoking again is harmless.
    let (s, _) = h.call(Method::DELETE, &format!("/api/buildpro/devices/{}", fx.device_id), Some(&fx.session), None).await;
    assert_eq!(s, 200);
}

#[tokio::test]
async fn devices_can_be_renamed_and_report_what_they_can_do() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (s, v) = h.call(Method::PATCH, &format!("/api/buildpro/devices/{}", fx.device_id), Some(&fx.session), Some(json!({ "name": "  Studio\u{7} Mac  " }))).await;
    assert_eq!((s, v["device"]["name"].as_str()), (200, Some("Studio Mac")), "{v}");
    let (s, _) = h.call(Method::PATCH, &format!("/api/buildpro/devices/{}", fx.device_id), Some(&fx.session), Some(json!({ "name": "  " }))).await;
    assert_eq!(s, 400);
    let (_, v) = h.call(Method::GET, "/api/buildpro/devices", Some(&fx.session), None).await;
    let d = &v["devices"][0];
    for k in ["id", "name", "platform", "agentVersion", "online", "lastSeenAt", "createdAt", "engines", "authorizedRoots"] {
        assert!(d.get(k).is_some(), "Device.{k}");
    }
    assert_eq!((d["online"].clone(), d["engines"][0]["id"].clone(), d["authorizedRoots"][0].clone()), (json!(true), json!("native"), json!("~/dev")));
    assert!(d.get("revokedAt").is_none());
    // Offline after a minute of silence.
    h.advance(61);
    let (_, v) = h.call(Method::GET, "/api/buildpro/devices", Some(&fx.session), None).await;
    assert_eq!(v["devices"][0]["online"], false);
}

#[tokio::test]
async fn protocol_mismatch_gives_a_clear_error_and_does_not_spend_the_code() {
    let h = harness().await;
    h.make_pro("pat", None);
    let session = h.sign_in("pat");
    let (_, v) = h.call(Method::POST, "/api/buildpro/devices/pair", Some(&session), None).await;
    let code = v["code"].as_str().unwrap().to_string();
    for protocol in [PROTOCOL_VERSION + 1, 0] {
        let (s, v) = h
            .call(Method::POST, "/api/agent/claim", None, Some(json!({ "code": code, "deviceName": "Mac", "platform": "x", "agentVersion": "1", "protocol": protocol })))
            .await;
        assert_eq!((s, v["code"].as_str()), (426, Some("protocol_mismatch")), "{v}");
        assert_eq!(v["serverProtocol"], PROTOCOL_VERSION);
        assert!(v["error"].as_str().unwrap().len() > 20);
    }
    // The same code still works for an agent that speaks the right protocol.
    let (s, v) = h
        .call(Method::POST, "/api/agent/claim", None, Some(json!({ "code": code, "deviceName": "Mac", "platform": "x", "agentVersion": "1", "protocol": PROTOCOL_VERSION })))
        .await;
    assert_eq!(s, 200, "{v}");
    let token = v["token"].as_str().unwrap();
    let mut hello = hello_body(vec![], &[]);
    hello["protocol"] = json!(PROTOCOL_VERSION + 1);
    let (s, v) = h.call(Method::POST, "/api/agent/hello", Some(token), Some(hello)).await;
    assert_eq!((s, v["code"].as_str()), (426, Some("protocol_mismatch")));
}

// ======================================================================================================
// commands: the long-poll
// ======================================================================================================

#[tokio::test]
async fn the_long_poll_returns_queued_commands_honours_acks_wakes_and_times_out_empty() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (s, v) = h.start(&fx, json!({})).await;
    assert_eq!(s, 202);
    let id = v["task"]["id"].as_str().unwrap().to_string();

    // At least once: the command is delivered again until it is acknowledged.
    let first = h.poll(&fx).await;
    assert_eq!(first.len(), 1);
    assert_eq!((first[0]["seq"].as_u64(), first[0]["command"]["type"].as_str()), (Some(1), Some("start_task")));
    assert!(first[0]["id"].as_str().unwrap().starts_with("cmd_"));
    let again = h.poll(&fx).await;
    assert_eq!(again[0]["id"], first[0]["id"], "same command, redelivered");
    // Delivery is recorded on the task.
    assert!(h.st.buildpro.read(|c, _| c.tasks[&id].rec.delivered_at.is_some()));
    // `after` acknowledges it and it is gone, also from disk.
    let (_, v) = h.call(Method::GET, "/api/agent/commands?after=1&wait=0", Some(&fx.token), None).await;
    assert!(v["commands"].as_array().unwrap().is_empty());
    assert!(v["serverTime"].as_i64().unwrap() > 0);
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&fx.device_id].queue.len()), 0);
    // An `after` ahead of the server cannot skip commands queued later.
    let (_, v) = h.call(Method::GET, "/api/agent/commands?after=999&wait=0", Some(&fx.token), None).await;
    assert!(v["commands"].as_array().unwrap().is_empty());
    let (s, _) = h.call(Method::POST, &format!("/api/buildpro/devices/{}/discover", fx.device_id), Some(&fx.session), None).await;
    assert_eq!(s, 202);
    let (_, v) = h.call(Method::GET, "/api/agent/commands?after=999&wait=0", Some(&fx.token), None).await;
    assert_eq!(v["commands"].as_array().unwrap().len(), 1, "sequence numbers continue: {v}");
    assert_eq!(v["commands"][0]["seq"], 2);

    // It times out empty (one real second).
    let started = std::time::Instant::now();
    let (_, v) = h.call(Method::GET, "/api/agent/commands?after=2&wait=1", Some(&fx.token), None).await;
    assert!(v["commands"].as_array().unwrap().is_empty());
    assert!(started.elapsed() >= Duration::from_millis(900) && started.elapsed() < Duration::from_secs(5));

    // It wakes as soon as a command is queued.
    let base = h.base.clone();
    let token = fx.token.clone();
    let http = h.http.clone();
    let waiting = tokio::spawn(async move {
        let t = std::time::Instant::now();
        let v: Value = http.get(format!("{base}/api/agent/commands?after=2&wait=20")).bearer_auth(token).send().await.unwrap().json().await.unwrap();
        (v, t.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (s, _) = h.call(Method::POST, &format!("/api/buildpro/devices/{}/discover", fx.device_id), Some(&fx.session), None).await;
    assert_eq!(s, 202);
    let (v, took) = waiting.await.unwrap();
    assert_eq!(v["commands"][0]["command"]["type"], "discover_projects", "{v}");
    assert!(took < Duration::from_secs(5), "woken, not timed out: {took:?}");
    let _ = id;
}

#[tokio::test]
async fn a_long_poll_in_flight_ends_with_an_error_when_the_computer_is_disconnected() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (base, token, http) = (h.base.clone(), fx.token.clone(), h.http.clone());
    let waiting = tokio::spawn(async move { http.get(format!("{base}/api/agent/commands?wait=20")).bearer_auth(token).send().await.unwrap().status().as_u16() });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (s, _) = h.call(Method::DELETE, &format!("/api/buildpro/devices/{}", fx.device_id), Some(&fx.session), None).await;
    assert_eq!(s, 200);
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap(), 401);
}

// ======================================================================================================
// events
// ======================================================================================================

#[tokio::test]
async fn event_batches_apply_in_order_and_duplicates_change_nothing() {
    let (h, fx, id) = running_task().await;
    let batch = vec![
        e(4, AgentEvent::Activity {
            task_id: id.clone(),
            label: "Updated the checklist".into(),
            tool: Some("plan".into()),
            detail: None,
            plan: Some(vec![
                PlanStep { title: "Read the settings page".into(), status: PlanStatus::Done },
                PlanStep { title: "Fix the save button".into(), status: PlanStatus::InProgress },
                PlanStep { title: "Check it on a phone".into(), status: PlanStatus::Pending },
            ]),
        }),
        e(5, AgentEvent::FileChanged { task_id: id.clone(), change: file("src/app.js") }),
        e(6, AgentEvent::Progress { task_id: id.clone(), commands_run: 3, elapsed_secs: 12, limit_secs: None }),
        e(7, AgentEvent::Log { task_id: id.clone(), stream: LogStream::Stdout, text: "ok".into() }),
    ];
    let v = h.events(&fx, batch.clone()).await;
    assert_eq!((v["accepted"].as_u64(), v["duplicates"].as_u64(), v["rejected"].as_u64()), (Some(4), Some(0), Some(0)), "{v}");
    let t = h.task(&fx, &id).await;
    assert_eq!(t["state"], "running");
    assert_eq!(t["activity"]["label"], "Updated the checklist");
    assert_eq!(t["plan"][0]["title"], "Read the settings page");
    assert_eq!(t["plan"][1]["status"], "in_progress");
    assert_eq!(t["changedFiles"][0]["path"], "src/app.js");
    assert_eq!(t["commandsRun"], 3);
    assert_eq!(h.used("pat", Metric::BuildProCommands), 3);
    let lines = h.st.buildpro.read(|c, _| c.tasks[&id].lines.clone().unwrap().len());

    // Replaying the batch is acknowledged and changes nothing, including usage.
    let v = h.events(&fx, batch.clone()).await;
    assert_eq!((v["accepted"].as_u64(), v["duplicates"].as_u64()), (Some(0), Some(4)), "{v}");
    assert_eq!(h.used("pat", Metric::BuildProCommands), 3, "not counted twice");
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks[&id].lines.clone().unwrap().len()), lines);
    // Old and new in one batch: only the new applies.
    let mut mixed = batch;
    mixed.push(e(8, AgentEvent::Progress { task_id: id.clone(), commands_run: 4, elapsed_secs: 15, limit_secs: None }));
    let v = h.events(&fx, mixed).await;
    assert_eq!((v["accepted"].as_u64(), v["duplicates"].as_u64()), (Some(1), Some(4)), "{v}");
    assert_eq!(h.used("pat", Metric::BuildProCommands), 4);
    // The watermark is per task and survives a restart.
    let reopened = BuildProHub::open(h.dir.join("buildpro"), "http://x").unwrap();
    assert_eq!(reopened.read(|c, _| c.tasks[&id].rec.last_seq), 8);
}

#[tokio::test]
async fn events_for_tasks_of_other_computers_or_unknown_tasks_are_rejected() {
    let h = harness().await;
    let a = h.fx("pat").await;
    let b = h.fx("sam").await;
    let (task, _) = h.run_task(&a, json!({})).await;
    h.begin(&a, &task).await;
    // Sam's computer cannot write into Pat's task; neither can Pat's own other computer.
    let (_, other_token) = h.pair(&a.session, "Second Mac").await;
    for token in [&b.token, &other_token] {
        let (s, v) = h
            .call(
                Method::POST,
                "/api/agent/events",
                Some(token),
                Some(json!({ "events": [e(50, AgentEvent::TaskState { task_id: task.clone(), state: TaskState::Failed, message: Some("x".into()) })] })),
            )
            .await;
        assert_eq!(s, 200);
        assert_eq!((v["accepted"].as_u64(), v["rejected"].as_u64()), (Some(0), Some(1)), "{v}");
    }
    let v = h
        .events(&a, vec![e(1, AgentEvent::Notice { text: "hi".into() }), e(1, AgentEvent::Log { task_id: "tsk_ffffffffffffffff".into(), stream: LogStream::System, text: "x".into() })])
        .await;
    assert_eq!((v["accepted"].as_u64(), v["rejected"].as_u64()), (Some(1), Some(1)), "{v}");
    assert_eq!(h.task_state(&task), TaskState::Running);
    // Sequence 0 and invalid ids are refused; an oversized batch is refused whole.
    let v = h.events(&a, vec![e(0, AgentEvent::Log { task_id: task.clone(), stream: LogStream::System, text: "x".into() })]).await;
    assert_eq!(v["rejected"], 1);
    let big: Vec<EventEnvelope> = (0..201).map(|i| e(100 + i, AgentEvent::Log { task_id: task.clone(), stream: LogStream::System, text: "x".into() })).collect();
    let (s, v) = h.call(Method::POST, "/api/agent/events", Some(&a.token), Some(json!({ "events": big }))).await;
    assert_eq!((s, v["code"].as_str()), (413, Some("batch_too_large")));
}

#[tokio::test]
async fn sensitive_paths_and_secrets_are_stripped_from_what_agents_send() {
    let (h, fx, id) = running_task().await;
    let patch = "diff --git a/src/menu.rs b/src/menu.rs\n--- a/src/menu.rs\n+++ b/src/menu.rs\n@@ -1 +1 @@\n-a\n+b\n\
diff --git a/.env b/.env\n--- a/.env\n+++ b/.env\n@@ -1 +1 @@\n-KEY=old\n+KEY=hunter2-secret\n\
diff --git a/deploy/id_rsa b/deploy/id_rsa\nnew file mode 100644\n--- /dev/null\n+++ b/deploy/id_rsa\n@@ -0,0 +1 @@\n+-----BEGIN OPENSSH PRIVATE KEY-----\n";
    let mut o = outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable);
    o.diff = Some(DiffPayload { patch: patch.into(), truncated: false, omitted_paths: vec![] });
    o.changed_files = vec![file("src/menu.rs"), file(".env")];
    o.summary = "Done.\n-----BEGIN RSA PRIVATE KEY-----\nMIIsecretkeybody\n-----END RSA PRIVATE KEY-----".into();
    let v = h
        .events(
            &fx,
            vec![
                e(4, AgentEvent::FileChanged { task_id: id.clone(), change: file("../../etc/passwd") }),
                e(5, AgentEvent::FileChanged { task_id: id.clone(), change: file("/etc/shadow") }),
                e(6, AgentEvent::FileChanged { task_id: id.clone(), change: file("config/.env.production") }),
                e(7, AgentEvent::Log { task_id: id.clone(), stream: LogStream::Stdout, text: "key: -----BEGIN PRIVATE KEY-----\nAAAAsecret\n-----END PRIVATE KEY-----".into() }),
                e(8, finished(&id, o)),
            ],
        )
        .await;
    assert_eq!((v["accepted"].as_u64(), v["rejected"].as_u64()), (Some(3), Some(2)), "{v}");
    let t = h.task(&fx, &id).await;
    let patch = t["outcome"]["diff"]["patch"].as_str().unwrap();
    assert!(patch.contains("src/menu.rs") && patch.contains("+b"));
    for leaked in ["hunter2", "PRIVATE KEY", ".env", "id_rsa"] {
        assert!(!patch.contains(leaked), "{leaked} must not be in the diff");
    }
    let omitted: Vec<&str> = t["outcome"]["diff"]["omittedPaths"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(omitted.contains(&".env") && omitted.contains(&"deploy/id_rsa"), "{omitted:?}");
    let files: Vec<(&str, bool)> = t["changedFiles"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap(), f["redacted"].as_bool().unwrap())).collect();
    assert!(files.contains(&(".env", true)), "a sensitive file is listed but marked content-hidden: {files:?}");
    assert!(!files.iter().any(|(p, _)| p.contains("passwd") || p.contains("shadow")));
    assert!(t["outcome"]["summary"].as_str().unwrap().contains("a private key was removed"));
    // The stream's `finished` line carries the metadata only: the diff text is served with the task.
    let mut lines = h.stream(&fx, &id, 0).await;
    let replay = lines.until_resume().await;
    let fin = replay.iter().find(|l| l["event"]["type"] == "finished").expect("a finished line");
    assert_eq!(fin["event"]["outcome"]["diff"]["patch"], "");
    assert!(fin["event"]["outcome"]["diff"]["omittedPaths"].as_array().unwrap().iter().any(|p| p == ".env"));
    let stored = h.all_files();
    for leaked in ["hunter2", "MIIsecretkeybody", "AAAAsecret", "etc/passwd"] {
        assert!(!contains_secret(&stored, leaked), "{leaked} reached the disk");
    }
}

#[tokio::test]
async fn the_server_does_not_repeat_a_verdict_the_evidence_does_not_support() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    // An Inspect task that changed files is not a success.
    let (inspect, _) = h.run_task(&fx, json!({ "kind": "inspect" })).await;
    h.begin(&fx, &inspect).await;
    h.events(&fx, vec![e(4, finished(&inspect, outcome(TaskState::Succeeded, true, CheckStatus::NotAvailable, CheckStatus::NotAvailable)))]).await;
    let t = h.task(&fx, &inspect).await;
    assert_eq!(t["state"], "failed");
    assert!(t["outcome"]["error"].as_str().unwrap().contains("look-only"));
    // An Edit task with nothing that could check it is unverified, not verified.
    let (edit, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &edit).await;
    h.events(&fx, vec![e(4, finished(&edit, outcome(TaskState::Succeeded, true, CheckStatus::NotAvailable, CheckStatus::NotRun)))]).await;
    let t = h.task(&fx, &edit).await;
    assert_eq!((t["state"].as_str(), t["stateLabel"].as_str()), (Some("completed_unverified"), Some("Done")));
    assert!(t["outcome"]["verification"]["notes"][0].as_str().unwrap().contains("changed the result"));
    // A passing check earns "verified"; a failing one cannot be hidden.
    let (ok, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &ok).await;
    h.events(&fx, vec![e(4, finished(&ok, outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable)))]).await;
    assert_eq!(h.task(&fx, &ok).await["stateLabel"], "Done — verified");
    let (bad, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &bad).await;
    h.events(&fx, vec![e(4, finished(&bad, outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::Failed)))]).await;
    let t = h.task(&fx, &bad).await;
    assert_eq!(t["state"], "completed_unverified");
    assert_eq!(t["outcome"]["verification"]["tests"]["status"], "failed");
    // A task cannot be declared done by a plain state event.
    let (sneaky, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &sneaky).await;
    let v = h.events(&fx, vec![e(4, AgentEvent::TaskState { task_id: sneaky.clone(), state: TaskState::Succeeded, message: None })]).await;
    assert_eq!(v["rejected"], 1);
    assert_eq!(h.task_state(&sneaky), TaskState::Running);
}

#[tokio::test]
async fn final_states_are_sticky_except_that_a_late_finished_replaces_interrupted() {
    let (h, fx, id) = running_task().await;
    // The agent restarts and no longer reports the task.
    let (s, _) = h.hello(&fx, &[]).await;
    assert_eq!(s, 200);
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    let t = h.task(&fx, &id).await;
    assert!(t["stateLabel"].as_str().unwrap().contains("restarted"), "{t}");
    // Events other than a final report do not reopen an interruption caused by a restart.
    h.events(&fx, vec![e(4, AgentEvent::Log { task_id: id.clone(), stream: LogStream::System, text: "late".into() })]).await;
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    // But a late Finished replaces it.
    h.events(&fx, vec![e(5, finished(&id, outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable)))]).await;
    assert_eq!(h.task_state(&id), TaskState::Succeeded);
    let t = h.task(&fx, &id).await;
    assert_eq!(t["stateLabel"], "Done — verified");
    // A closed task stays closed.
    h.events(&fx, vec![e(6, AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Running, message: None }), e(7, finished(&id, outcome(TaskState::Failed, true, CheckStatus::Failed, CheckStatus::Failed)))]).await;
    assert_eq!(h.task_state(&id), TaskState::Succeeded);
}

/// The agent announces every end with a plain `task_state` right before `Finished`. The plain one is
/// refused (docs/BUILD_PRO.md), so the `Finished` that follows still carries the outcome: the summary,
/// the verification and the diff of a failed or cancelled task must not be lost.
#[tokio::test]
async fn a_plain_final_task_state_is_refused_so_the_finished_event_still_delivers_the_outcome() {
    for end in [TaskState::Failed, TaskState::Cancelled] {
        let (h, fx, id) = running_task().await;
        let mut o = outcome(end, true, CheckStatus::Failed, CheckStatus::Failed);
        o.summary = "It stopped half way.".into();
        let v = h
            .events(
                &fx,
                vec![
                    e(4, AgentEvent::TaskState { task_id: id.clone(), state: end, message: Some("stopped".into()) }),
                    e(5, finished(&id, o)),
                ],
            )
            .await;
        assert_eq!((v["accepted"].as_u64(), v["rejected"].as_u64()), (Some(1), Some(1)), "{v}");
        assert_eq!(h.task_state(&id), end);
        let t = h.task(&fx, &id).await;
        assert_eq!(t["outcome"]["summary"], "It stopped half way.", "{t}");
    }
}

#[tokio::test]
async fn hello_interrupts_tasks_the_agent_no_longer_reports_and_leaves_the_rest() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (kept, _) = h.run_task(&fx, json!({ "kind": "inspect" })).await;
    h.begin(&fx, &kept).await;
    let (gone, _) = h.run_task(&fx, json!({ "kind": "inspect" })).await;
    h.begin(&fx, &gone).await;
    // Not delivered yet: the agent cannot be expected to know it.
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202);
    let queued = v["task"]["id"].as_str().unwrap().to_string();
    let (s, v) = h.hello(&fx, &[&kept]).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["deviceId"], fx.device_id.as_str());
    assert_eq!(v["latestCommandSeq"], 3);
    assert_eq!(h.task_state(&kept), TaskState::Running);
    assert_eq!(h.task_state(&gone), TaskState::Interrupted);
    assert_eq!(h.task_state(&queued), TaskState::Queued);
    // The mirror is replaced by what the agent says it has now.
    let mut hello = hello_body(vec![proj("prj_other", "Other")], &[&kept]);
    hello["authorizedRoots"] = json!(["~/work"]);
    h.call(Method::POST, "/api/agent/hello", Some(&fx.token), Some(hello)).await;
    let (_, v) = h.call(Method::GET, "/api/buildpro/projects", Some(&fx.session), None).await;
    let ids: Vec<&str> = v["projects"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["prj_other"]);
}

// ======================================================================================================
// streaming the task's events
// ======================================================================================================

struct Lines {
    resp: reqwest::Response,
    buf: String,
}

impl Lines {
    async fn next(&mut self) -> Option<String> {
        loop {
            if let Some(i) = self.buf.find('\n') {
                let line = self.buf[..i].to_string();
                self.buf.drain(..=i);
                return Some(line);
            }
            match tokio::time::timeout(Duration::from_secs(5), self.resp.chunk()).await.expect("the stream stalled") {
                Ok(Some(c)) => self.buf.push_str(&String::from_utf8_lossy(&c)),
                _ => return None,
            }
        }
    }

    async fn until_resume(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        while let Some(l) = self.next().await {
            let v: Value = serde_json::from_str(&l).unwrap();
            if v["type"] == "resume" {
                return out;
            }
            out.push(v);
        }
        panic!("the stream ended before the resume marker");
    }
}

impl H {
    async fn stream(&self, fx: &Fx, id: &str, offset: usize) -> Lines {
        let resp = self
            .http
            .get(format!("{}/api/buildpro/tasks/{id}/events?offset={offset}", self.base))
            .bearer_auth(&fx.session)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert!(resp.headers()["content-type"].to_str().unwrap().contains("ndjson"));
        Lines { resp, buf: String::new() }
    }
}

#[tokio::test]
async fn the_event_stream_replays_from_an_offset_resumes_follows_live_and_ends_when_the_task_does() {
    let (h, fx, id) = running_task().await;
    h.events(&fx, vec![e(4, AgentEvent::Activity { task_id: id.clone(), label: "Reading".into(), tool: None, detail: None, plan: None })]).await;
    // Replay everything: the server's own "queued" line, the three agent events, the activity.
    let mut s = h.stream(&fx, &id, 0).await;
    let replay = s.until_resume().await;
    assert_eq!(replay.len(), 5, "{replay:?}");
    assert_eq!(replay[0]["event"]["type"], "task_state");
    assert_eq!(replay[0]["seq"], 0, "server-made lines have no agent sequence");
    assert_eq!((replay[4]["seq"].as_u64(), replay[4]["event"]["type"].as_str()), (Some(4), Some("activity")));
    assert_eq!(replay[4]["event"]["taskId"], id.as_str());
    // Live: a new event arrives on the open stream.
    h.events(&fx, vec![e(5, AgentEvent::Log { task_id: id.clone(), stream: LogStream::Stdout, text: "building".into() })]).await;
    let live: Value = serde_json::from_str(&s.next().await.unwrap()).unwrap();
    assert_eq!((live["seq"].as_u64(), live["event"]["text"].as_str()), (Some(5), Some("building")));
    // Reconnecting with the number of events received replays nothing old; the marker is not counted.
    let mut again = h.stream(&fx, &id, 6).await;
    assert!(again.until_resume().await.is_empty());
    // The task ends: the stream delivers the last events and closes.
    h.events(&fx, vec![e(6, finished(&id, outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable)))]).await;
    let last: Value = serde_json::from_str(&s.next().await.unwrap()).unwrap();
    assert_eq!(last["event"]["type"], "finished");
    assert!(s.next().await.is_none(), "closed when the task is final");
    assert!(again.next().await.map(|l| l.contains("finished")).unwrap_or(false));
    assert!(again.next().await.is_none());
    // A finished task: replay, marker, end. Offsets past the end are clamped.
    let mut done = h.stream(&fx, &id, 0).await;
    let all = done.until_resume().await;
    assert_eq!(all.len(), 7);
    assert!(done.next().await.is_none());
    let mut beyond = h.stream(&fx, &id, 999).await;
    assert!(beyond.until_resume().await.is_empty());
    assert!(beyond.next().await.is_none());
    // Other accounts' streams do not exist.
    h.make_pro("sam", None);
    let sam = h.sign_in("sam");
    let (s, _) = h.call(Method::GET, &format!("/api/buildpro/tasks/{id}/events"), Some(&sam), None).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn messages_steer_live_tasks_and_reopen_finished_ones_as_continuations() {
    let (h, fx, id) = running_task().await;
    // A live task takes a steering message: the agent gets a steer_task command and the chat log
    // records the person's message right away.
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&fx.session), Some(json!({ "message": "Also add tests for the prices." }))).await;
    assert_eq!(s, 202, "{v}");
    assert_eq!(v["task"]["state"], "running");
    let cmds = h.take(&fx).await;
    let steer = cmds.iter().find(|c| c["command"]["type"] == "steer_task").expect("steer command");
    assert_eq!(steer["command"], json!({ "type": "steer_task", "taskId": id, "message": "Also add tests for the prices." }));
    let lines = h.st.buildpro.read(|c, _| c.tasks[&id].lines.clone().unwrap());
    assert!(lines.iter().any(|l| l.contains("\"type\":\"user_message\"") && l.contains("Also add tests")), "{lines:?}");

    // Offline is refused honestly and queues nothing new.
    h.advance(61);
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&fx.session), Some(json!({ "message": "hello?" }))).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("agent_offline")), "{v}");
    assert!(h.poll(&fx).await.iter().all(|c| c["command"]["type"] != "steer_task"), "the offline message was not queued");

    // Empty messages, other accounts' tasks and bad ids are refused.
    assert_eq!(h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&fx.session), Some(json!({ "message": "   " }))).await.0, 400);
    assert_eq!(h.call(Method::POST, "/api/buildpro/tasks/tsk_0000000000000000/messages", Some(&fx.session), Some(json!({ "message": "x" }))).await.0, 404);
    h.make_pro("sam", None);
    let sam = h.sign_in("sam");
    assert_eq!(h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&sam), Some(json!({ "message": "x" }))).await.0, 404);

    // Finish the first turn, then message again: the task reopens in place with a new token,
    // the same event history/sequence watermark and a continue_task command.
    let first = outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable);
    h.events(&fx, vec![e(4, finished(&id, first.clone()))]).await;
    assert_eq!(h.task_state(&id), TaskState::Succeeded);
    let old_turns = h.task(&fx, &id).await["turnCount"].clone();
    assert_eq!(old_turns, json!(1));
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&fx.session), Some(json!({ "message": "Now tweak the wording." }))).await;
    assert_eq!(s, 202, "{v}");
    assert_eq!((v["task"]["state"].as_str(), v["task"]["turnCount"].clone()), (Some("queued"), json!(2)), "{v}");
    assert!(v["task"].get("outcome").is_none(), "the previous outcome is cleared while the next turn runs");
    let cmds = h.take(&fx).await;
    let cont = cmds.iter().find(|c| c["command"]["type"] == "continue_task").expect("continue command");
    assert_eq!(cont["command"]["taskId"], id.as_str());
    assert_eq!(cont["command"]["message"], "Now tweak the wording.");
    assert_eq!(cont["command"]["kind"], "edit");
    assert!(cont["command"]["llm"]["apiKey"].as_str().unwrap().starts_with("ctt."));
    assert_eq!(cont["command"]["llm"]["model"], super::ALIAS);

    // New events continue the sequence after the old finish; old sequence numbers stay deduped.
    h.events(&fx, vec![e(4, finished(&id, first))]).await;
    h.events(&fx, vec![
        e(5, AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Preflight, message: None }),
        e(6, AgentEvent::TaskAccepted { task_id: id.clone(), branch: Some("main".into()), head: Some("abc123".into()), dirty_files: 0, engine: "native".into() }),
        e(7, AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Running, message: None }),
    ]).await;
    assert_eq!(h.task_state(&id), TaskState::Running);
    let second = outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable);
    h.events(&fx, vec![e(8, finished(&id, second))]).await;
    let t = h.task(&fx, &id).await;
    assert_eq!((t["state"].as_str(), t["turnCount"].clone()), (Some("succeeded"), json!(2)), "{t}");
    assert!(t["outcome"]["summary"].as_str().unwrap().contains("price formatter"));
    // Continuing the same chat does not count as another task, only the work it does.
    assert_eq!(h.used("pat", Metric::BuildProTasks), 1);
}

#[tokio::test]
async fn a_continuation_the_agent_refuses_ends_the_turn_with_its_reason() {
    let (h, fx, id) = running_task().await;
    h.events(&fx, vec![e(4, finished(&id, outcome(TaskState::Failed, true, CheckStatus::Failed, CheckStatus::NotRun)))]).await;
    let (s, _) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/messages"), Some(&fx.session), Some(json!({ "message": "Try again" }))).await;
    assert_eq!(s, 202);
    let cmd = h.take(&fx).await.into_iter().find(|c| c["command"]["type"] == "continue_task").expect("continue command");
    h.events(&fx, vec![e(0, AgentEvent::CommandRejected { command_id: cmd["id"].as_str().unwrap().into(), reason: "no saved session for this task".into() })]).await;
    let t = h.task(&fx, &id).await;
    assert_eq!(t["state"], "failed", "{t}");
    assert!(t["offlineNote"].as_str().unwrap_or("").contains("no saved session"), "{t}");
}

// ======================================================================================================
// creating tasks: offline, queueing, locks, unavailable projects, limits
// ======================================================================================================

#[tokio::test]
async fn an_offline_agent_refuses_the_task_honestly_and_nothing_is_queued() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    h.advance(120); // no contact for two minutes
    let (s, v) = h.start(&fx, json!({})).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("agent_offline")), "{v}");
    let text = v["error"].as_str().unwrap();
    assert!(text.contains("can still talk about the project") && text.contains("can't read, change or test") && text.contains("Test Mac"), "{text}");
    assert_eq!(h.st.buildpro.read(|c, _| (c.tasks.len(), c.devices[&fx.device_id].queue.len())), (0, 0));
    assert_eq!(h.used("pat", Metric::BuildProTasks), 0, "a refusal costs nothing");
    // The overview says the same thing.
    let (_, v) = h.call(Method::GET, "/api/buildpro", Some(&fx.session), None).await;
    assert_eq!(v["agent"]["state"], "offline");
    assert!(v["agent"]["explanation"].as_str().unwrap().contains("can't read, change or test"));
    assert_eq!(v["projects"][0]["online"], false);
    assert_eq!(v["projects"][0]["usable"], false);
}

#[tokio::test]
async fn queue_if_offline_waits_up_to_thirty_minutes_then_gives_up() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    h.advance(120);
    let (s, v) = h.start(&fx, json!({ "queueIfOffline": true })).await;
    assert_eq!(s, 202, "{v}");
    let t = &v["task"];
    let id = t["id"].as_str().unwrap().to_string();
    assert_eq!((t["state"].as_str(), t["stateLabel"].as_str()), (Some("queued"), Some("Waiting for your computer")));
    assert!(t["offlineNote"].as_str().unwrap().contains("30 minutes"), "{t}");
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&fx.device_id].queue.len()), 1);
    // Nothing happens while it waits.
    h.advance(20 * 60);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Queued);
    // Past thirty minutes it is given up on, and the command is gone.
    h.advance(11 * 60);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Rejected);
    let t = h.task(&fx, &id).await;
    assert!(t["stateLabel"].as_str().unwrap().starts_with("Couldn't start"), "{t}");
    assert!(t["offlineNote"].as_str().unwrap().contains("30 minutes"));
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&fx.device_id].queue.len()), 0);
    assert!(h.poll(&fx).await.is_empty());
}

#[tokio::test]
async fn a_queued_task_starts_when_the_computer_comes_back_in_time() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    h.advance(120);
    let (_, v) = h.start(&fx, json!({ "queueIfOffline": true })).await;
    let id = v["task"]["id"].as_str().unwrap().to_string();
    h.advance(10 * 60);
    h.tick();
    let cmds = h.take(&fx).await;
    assert_eq!(cmds[0]["command"]["taskId"], id.as_str(), "the agent got it when it came back");
    h.begin(&fx, &id).await;
    h.advance(31 * 60 - 600);
    h.poll(&fx).await;
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Running, "past the old deadline, but it had started");
    // Time spent waiting is not working time.
    assert!(h.used("pat", Metric::BuildProMinutes) <= 5, "{}", h.used("pat", Metric::BuildProMinutes));
}

#[tokio::test]
async fn an_unreachable_start_is_dropped_after_two_minutes_when_not_queued() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (s, v) = h.start(&fx, json!({})).await;
    assert_eq!(s, 202);
    let id = v["task"]["id"].as_str().unwrap().to_string();
    // The agent drops off before it takes the command.
    h.advance(130);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Rejected);
    assert_eq!(h.st.buildpro.read(|c, _| c.devices[&fx.device_id].queue.len()), 0);
}

#[tokio::test]
async fn edits_run_beside_each_other() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (s, v) = h.start(&fx, json!({})).await;
    assert_eq!(s, 202);
    // Overlapping work is allowed now: the agent gives the second one its own worktree.
    let (s, v) = h.start(&fx, json!({})).await;
    assert_eq!(s, 202, "{v}");
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202, "{v}");
    assert_eq!(v["task"]["kind"], "inspect");
    let (s, _) = h.start(&fx, json!({ "intentPaths": ["src/"] })).await;
    assert_eq!(s, 202);
    let (s, _) = h.start(&fx, json!({ "intentPaths": ["src/main.rs"] })).await;
    assert_eq!(s, 202, "same file or folder does not block another task");
    // Another person's project with the same id on another computer is independent.
    let other = h.fx("sam").await;
    let (s, _) = h.start(&other, json!({})).await;
    assert_eq!(s, 202);
}

#[tokio::test]
async fn unavailable_projects_and_bad_input_are_refused_before_anything_is_queued() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let mut gone = proj("prj_gone", "Old");
    gone.freshness = Freshness::Unavailable;
    h.call(Method::POST, "/api/agent/hello", Some(&fx.token), Some(hello_body(vec![proj("prj_site", "Bakery Site"), gone], &[]))).await;
    let (s, v) = h.call(Method::POST, "/api/buildpro/tasks", Some(&fx.session), Some(json!({ "projectId": "prj_gone", "instruction": "x" }))).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("project_unavailable")), "{v}");
    let (_, v) = h.call(Method::GET, "/api/buildpro/projects", Some(&fx.session), None).await;
    let gone = v["projects"].as_array().unwrap().iter().find(|p| p["id"] == "prj_gone").unwrap().clone();
    assert_eq!((gone["usable"].clone(), gone["online"].clone()), (json!(false), json!(true)));
    for (body, what) in [
        (json!({ "projectId": "prj_site", "instruction": "   " }), "empty instruction"),
        (json!({ "projectId": "prj_site", "instruction": "x", "intentPaths": ["../../etc"] }), "path escape"),
        (json!({ "projectId": "prj_site", "instruction": "x", "intentPaths": ["/etc/passwd"] }), "absolute path"),
        (json!({ "projectId": "prj_site", "instruction": "x", "kind": "delete_everything" }), "unknown kind"),
        (json!({ "projectId": "prj_site", "instruction": "x", "parentTaskId": "tsk_0000000000000000" }), "unknown parent"),
        (json!({ "instruction": "x" }), "no project"),
    ] {
        let (s, v) = h.call(Method::POST, "/api/buildpro/tasks", Some(&fx.session), Some(body)).await;
        assert!(s == 400 || s == 404, "{what}: {s} {v}");
    }
    let long = "x".repeat(20_000);
    let (s, v) = h.start(&fx, json!({ "instruction": long })).await;
    assert_eq!(s, 202);
    assert!(v["task"]["instruction"].as_str().unwrap().chars().count() <= 8_000, "capped, not refused");
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks.len()), 1);
}

#[tokio::test]
async fn a_usage_limit_answers_429_and_queues_nothing() {
    let h = harness().await;
    let fx = h.fx_with("pat", Some(json!({ "daily": { "buildProTasks": 1 } }))).await;
    let (s, _) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202);
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!((s, v["code"].as_str(), v["metric"].as_str()), (429, Some("usage_limit"), Some("buildProTasks")), "{v}");
    assert!(v["resetsAt"].as_i64().unwrap() > 0 && v["limit"] == 1);
    assert_eq!(h.st.buildpro.read(|c, _| (c.tasks.len(), c.devices[&fx.device_id].queue.len())), (1, 1));
    assert_eq!(h.used("pat", Metric::BuildProTasks), 1);
    // The other meters stop a start too, before anything is created.
    let h2 = harness().await;
    let fx2 = h2.fx_with("pat", Some(json!({ "daily": { "buildProModelTokens": 1 } }))).await;
    h2.st.usage.record("pat", Metric::BuildProModelTokens, 5);
    let (s, v) = h2.start(&fx2, json!({})).await;
    assert_eq!((s, v["metric"].as_str()), (429, Some("buildProModelTokens")), "{v}");
}

#[tokio::test]
async fn a_start_command_carries_a_scoped_task_token_and_never_one_that_stays_on_disk() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, start) = h.run_task(&fx, json!({ "instruction": "Fix the footer", "intentPaths": ["src/footer.rs"], "kind": "edit" })).await;
    let c = &start["command"];
    assert_eq!((c["instruction"].as_str(), c["projectId"].as_str(), c["kind"].as_str()), (Some("Fix the footer"), Some("prj_site"), Some("edit")));
    assert_eq!(c["intentPaths"], json!(["src/footer.rs"]));
    assert_eq!(c["expectedBranch"], "main");
    assert_eq!(c["limits"], json!({ "maxMinutes": 90, "maxCommands": 800 }));
    let llm = &c["llm"];
    assert_eq!(llm["model"], ALIAS);
    assert_eq!(llm["baseUrl"].as_str().unwrap(), format!("{}/api/agent/llm/v1", h.base));
    let token = llm["apiKey"].as_str().unwrap();
    assert!(token.starts_with(&format!("ctt.{id}.")), "scoped to its task");
    assert!(llm["expiresAt"].as_i64().unwrap() > now() + 3_000, "valid for the task's duration");
    // Acknowledged, so the queue no longer holds the token; no file ever holds it.
    h.call(Method::GET, &format!("/api/agent/commands?after={}&wait=0", start["seq"]), Some(&fx.token), None).await;
    let secret = token.rsplit('.').next().unwrap();
    assert!(!contains_secret(&h.all_files(), secret), "only the hash of a task token is stored");
    // The token works for the proxy and for nothing else.
    let (s, _) = h.call(Method::GET, "/api/agent/commands?wait=0", Some(token), None).await;
    assert_eq!(s, 401);
    let (s, _) = h.call(Method::GET, "/api/buildpro/devices", Some(token), None).await;
    assert_eq!(s, 401);
    let (s, v) = h.call(Method::GET, "/api/agent/llm/v1/models", Some(token), None).await;
    assert_eq!((s, v["data"][0]["id"].as_str()), (200, Some(ALIAS)));
}

// ======================================================================================================
// approvals and cancelling
// ======================================================================================================

#[tokio::test]
async fn approvals_are_relayed_to_the_agent_and_always_is_refused_for_destructive_kinds() {
    let (h, fx, id) = running_task().await;
    h.events(
        &fx,
        vec![
            e(4, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a_install", ApprovalKind::Install) }),
            e(5, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a_rm", ApprovalKind::Destructive) }),
            e(6, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a_push", ApprovalKind::Push) }),
        ],
    )
    .await;
    let t = h.task(&fx, &id).await;
    assert_eq!((t["state"].as_str(), t["needsAttention"].clone()), (Some("waiting_approval"), json!(true)));
    assert_eq!(t["stateLabel"], "Waiting for your OK");
    let can: Vec<(&str, bool)> = t["pendingApprovals"].as_array().unwrap().iter().map(|a| (a["id"].as_str().unwrap(), a["canAlwaysAllow"].as_bool().unwrap())).collect();
    assert_eq!(can, vec![("a_install", true), ("a_rm", false), ("a_push", false)]);
    let url = |a: &str| format!("/api/buildpro/tasks/{id}/approvals/{a}");
    // Never "always" for destructive, push or deploy: refused, and nothing is sent to the agent.
    for a in ["a_rm", "a_push"] {
        let (s, v) = h.call(Method::POST, &url(a), Some(&fx.session), Some(json!({ "decision": "approve_always" }))).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("cannot_always_allow")), "{a}: {v}");
    }
    assert!(h.poll(&fx).await.iter().all(|c| c["command"]["type"] != "resolve_approval"));
    // An install can be remembered. The agent receives exactly one ResolveApproval, however often asked.
    for _ in 0..3 {
        let (s, v) = h.call(Method::POST, &url("a_install"), Some(&fx.session), Some(json!({ "decision": "approve_always" }))).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["task"]["pendingApprovals"].as_array().unwrap().len(), 2, "answered ones are no longer pending");
    }
    let resolves: Vec<Value> = h.poll(&fx).await.into_iter().filter(|c| c["command"]["type"] == "resolve_approval").collect();
    assert_eq!(resolves.len(), 1);
    assert_eq!(resolves[0]["command"], json!({ "type": "resolve_approval", "taskId": id, "approvalId": "a_install", "decision": "approve_always" }));
    // A different answer to the same question is a conflict; unknown approvals and bad decisions are refused.
    let (s, v) = h.call(Method::POST, &url("a_install"), Some(&fx.session), Some(json!({ "decision": "deny" }))).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("already_answered")));
    assert_eq!(h.call(Method::POST, &url("nope"), Some(&fx.session), Some(json!({ "decision": "approve" }))).await.0, 404);
    assert_eq!(h.call(Method::POST, &url("a_rm"), Some(&fx.session), Some(json!({ "decision": "maybe" }))).await.0, 400);
    // Once approved or denied just this once, it relays too, and the agent's confirmation closes it.
    let (s, _) = h.call(Method::POST, &url("a_rm"), Some(&fx.session), Some(json!({ "decision": "deny" }))).await;
    assert_eq!(s, 200);
    h.events(&fx, vec![e(7, AgentEvent::ApprovalResolved { task_id: id.clone(), approval_id: "a_install".into(), decision: chalk_protocol::Decision::ApproveAlways })]).await;
    let t = h.task(&fx, &id).await;
    assert_eq!(t["pendingApprovals"].as_array().unwrap().len(), 1);
    // Another person cannot answer, and a finished task cannot be answered.
    h.make_pro("sam", None);
    let sam = h.sign_in("sam");
    assert_eq!(h.call(Method::POST, &url("a_push"), Some(&sam), Some(json!({ "decision": "approve" }))).await.0, 404);
    h.events(&fx, vec![e(8, finished(&id, outcome(TaskState::Cancelled, true, CheckStatus::NotRun, CheckStatus::NotRun)))]).await;
    let (s, v) = h.call(Method::POST, &url("a_push"), Some(&fx.session), Some(json!({ "decision": "approve" }))).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("task_finished")));
}

#[tokio::test]
async fn a_question_approval_needs_an_answer_and_relays_it_to_the_agent() {
    let (h, fx, id) = running_task().await;
    let mut q = approval("a_q", ApprovalKind::Question);
    q.form = Some(chalk_protocol::ApprovalForm {
        fields: vec![chalk_protocol::ApprovalField {
            key: "q0".into(),
            label: "Which colour?".into(),
            description: None,
            kind: "string".into(),
            options: vec![],
            multiple: false,
            custom: true,
            required: false,
            default: None,
        }],
    });
    h.events(&fx, vec![e(4, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: q })]).await;
    let url = format!("/api/buildpro/tasks/{id}/approvals/a_q");
    let t = h.task(&fx, &id).await;
    assert_eq!(t["pendingApprovals"][0]["form"]["fields"][0]["label"], "Which colour?");
    assert_eq!(t["pendingApprovals"][0]["canAlwaysAllow"], false);
    // Approving without an answer object is refused and queues nothing.
    let (s, v) = h.call(Method::POST, &url, Some(&fx.session), Some(json!({ "decision": "approve" }))).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("missing_answer")), "{v}");
    assert!(h.poll(&fx).await.iter().all(|c| c["command"]["type"] != "resolve_approval"));
    // With an answer it is relayed.
    let (s, _) = h.call(Method::POST, &url, Some(&fx.session), Some(json!({ "decision": "approve", "answer": { "q0": "Blue" } }))).await;
    assert_eq!(s, 200);
    let cmd = h.poll(&fx).await.into_iter().find(|c| c["command"]["type"] == "resolve_approval").unwrap();
    assert_eq!(cmd["command"]["answer"], json!({ "q0": "Blue" }));
}

#[tokio::test]
async fn a_rejected_answer_can_be_given_again() {
    let (h, fx, id) = running_task().await;
    h.events(&fx, vec![e(4, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a1", ApprovalKind::Network) })]).await;
    h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/approvals/a1"), Some(&fx.session), Some(json!({ "decision": "approve" }))).await;
    let cmd = h.take(&fx).await.into_iter().find(|c| c["command"]["type"] == "resolve_approval").unwrap();
    assert_eq!(h.task(&fx, &id).await["pendingApprovals"].as_array().unwrap().len(), 0);
    // The agent could not apply it.
    h.events(&fx, vec![e(0, AgentEvent::CommandRejected { command_id: cmd["id"].as_str().unwrap().into(), reason: "that approval is gone".into() })]).await;
    assert_eq!(h.task(&fx, &id).await["pendingApprovals"].as_array().unwrap().len(), 1, "asking again is possible");
}

#[tokio::test]
async fn cancel_asks_the_agent_to_stop_and_is_idempotent() {
    let (h, fx, id) = running_task().await;
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/cancel"), Some(&fx.session), None).await;
    assert_eq!((s, v["task"]["state"].as_str(), v["task"]["stateLabel"].as_str()), (200, Some("cancelling"), Some("Stopping…")), "{v}");
    let cmds = h.take(&fx).await;
    assert_eq!(cmds.iter().filter(|c| c["command"] == json!({ "type": "cancel_task", "taskId": id })).count(), 1);
    // Asking again does not queue a second stop.
    h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/cancel"), Some(&fx.session), None).await;
    assert!(h.poll(&fx).await.is_empty());
    // A late "running" from the agent does not undo the stop.
    h.events(&fx, vec![e(4, AgentEvent::TaskState { task_id: id.clone(), state: TaskState::Running, message: None })]).await;
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
    h.events(&fx, vec![e(5, finished(&id, outcome(TaskState::Cancelled, true, CheckStatus::NotRun, CheckStatus::NotRun)))]).await;
    let t = h.task(&fx, &id).await;
    assert_eq!((t["state"].as_str(), t["stateLabel"].as_str()), (Some("cancelled"), Some("Cancelled")));
    // On a finished task it is a no-op that still answers.
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/cancel"), Some(&fx.session), None).await;
    assert_eq!((s, v["task"]["state"].as_str()), (200, Some("cancelled")));
    assert_eq!(h.call(Method::POST, "/api/buildpro/tasks/tsk_0000000000000000/cancel", Some(&fx.session), None).await.0, 404);
}

#[tokio::test]
async fn a_cancel_the_agent_never_confirms_still_ends_the_task() {
    let (h, fx, id) = running_task().await;
    h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/cancel"), Some(&fx.session), None).await;
    h.advance(100);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Cancelled);
    let _ = fx;
}

// ======================================================================================================
// the watchdog
// ======================================================================================================

#[tokio::test]
async fn the_watchdog_cancels_a_task_that_runs_past_its_maximum_duration() {
    // The limit is working time as the agent reports it: waiting for the person does not count.
    let (h, fx, id) = running_task().await;
    h.st.buildpro.run(|c, _| c.tasks.get_mut(&id).unwrap().rec.max_minutes = 2);
    let step = |n: usize| {
        let (h, fx) = (&h, &fx);
        async move {
            for _ in 0..n {
                h.advance(30);
                h.poll(fx).await;
                h.tick();
            }
        }
    };
    step(5).await;
    assert_eq!(h.task_state(&id), TaskState::Running, "past the limit by the clock, but the agent stops it itself first");
    h.events(&fx, vec![e(4, AgentEvent::Progress { task_id: id.clone(), commands_run: 3, elapsed_secs: 150, limit_secs: Some(40) })]).await;
    step(4).await;
    assert_eq!(h.task_state(&id), TaskState::Running, "most of the time went to waiting for the person: {:?}", h.task(&fx, &id).await);
    h.events(&fx, vec![e(5, AgentEvent::Progress { task_id: id.clone(), commands_run: 3, elapsed_secs: 270, limit_secs: Some(245) })]).await;
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
    let cmds = h.take(&fx).await;
    assert!(cmds.iter().any(|c| c["command"]["type"] == "cancel_task"), "the agent is asked to stop: {cmds:?}");
    h.events(&fx, vec![e(6, finished(&id, outcome(TaskState::Cancelled, true, CheckStatus::NotRun, CheckStatus::NotRun)))]).await;
    let t = h.task(&fx, &id).await;
    assert_eq!(t["stateLabel"], "Stopped: it reached the time limit");
    assert!(t["offlineNote"].as_str().unwrap().contains("time limit"));

    // An agent that reports no working time: the server's own active time counts, after the grace.
    // Had the agent not answered, the server closes it itself.
    let (h, fx, id) = running_task().await;
    h.st.buildpro.run(|c, _| c.tasks.get_mut(&id).unwrap().rec.max_minutes = 1);
    for _ in 0..3 {
        h.advance(30);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.task_state(&id), TaskState::Running, "within the grace after the limit");
    for _ in 0..3 {
        h.advance(30);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
    h.advance(91);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    assert_eq!(h.task(&fx, &id).await["stateLabel"], "Stopped: it reached the time limit");

    // Whatever the agent reports, three times the limit by the clock is the end.
    let (h, fx, id) = running_task().await;
    h.st.buildpro.run(|c, _| c.tasks.get_mut(&id).unwrap().rec.max_minutes = 1);
    h.events(&fx, vec![e(4, AgentEvent::Progress { task_id: id.clone(), commands_run: 1, elapsed_secs: 5, limit_secs: Some(5) })]).await;
    for _ in 0..5 {
        h.advance(30);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.task_state(&id), TaskState::Running);
    h.advance(31);
    h.poll(&fx).await;
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
}

#[tokio::test]
async fn a_task_the_agent_holds_in_its_queue_is_kept_and_counts_no_time() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    // Delivered but not started: the agent reports that it waits for another task to finish.
    let (queued, _) = h.run_task(&fx, json!({})).await;
    h.events(&fx, vec![e(1, AgentEvent::TaskState { task_id: queued.clone(), state: TaskState::Queued, message: Some("Waiting".into()) })]).await;
    for _ in 0..20 {
        h.advance(60);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.task_state(&queued), TaskState::Queued, "held past the normal pick-up window");
    let ((expires, started), _) = h.st.buildpro.run(|c, _| {
        let r = &c.tasks.get(&queued).unwrap().rec;
        (r.token_expires_at, r.started_at)
    });
    assert!(started.is_none());
    // Once it starts, its token lives from the real start.
    h.events(&fx, vec![e(2, AgentEvent::TaskState { task_id: queued.clone(), state: TaskState::Running, message: None })]).await;
    let ((expires_after, started), _) = h.st.buildpro.run(|c, _| {
        let r = &c.tasks.get(&queued).unwrap().rec;
        (r.token_expires_at, r.started_at)
    });
    assert!(started.is_some());
    assert!(expires_after > expires, "{expires_after} > {expires}");
}

#[tokio::test]
async fn the_command_limit_of_a_task_stops_it() {
    let (h, fx, id) = running_task().await;
    h.events(&fx, vec![e(4, AgentEvent::Progress { task_id: id.clone(), commands_run: 800, elapsed_secs: 10, limit_secs: None })]).await;
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
    h.events(&fx, vec![e(5, finished(&id, outcome(TaskState::Cancelled, true, CheckStatus::NotRun, CheckStatus::NotRun)))]).await;
    assert_eq!(h.task(&fx, &id).await["stateLabel"], "Stopped: it reached the command limit");
}

#[tokio::test]
async fn a_silent_computer_gets_a_notice_then_an_interruption_and_a_notice_when_it_returns() {
    let (h, fx, id) = running_task().await;
    h.advance(100);
    h.tick();
    // The task is not declared dead while the agent may still be running it.
    assert_eq!(h.task_state(&id), TaskState::Running);
    let t = h.task(&fx, &id).await;
    assert!(t["offlineNote"].as_str().unwrap().contains("Lost contact"), "{t}");
    assert_eq!(t["stateLabel"], "Working… (lost contact)");
    let lines = |h: &H| h.st.buildpro.read(|c, _| c.tasks[&id].lines.clone().unwrap());
    assert!(lines(&h).iter().any(|l| l.contains("Lost contact with Test Mac")));
    h.tick();
    assert_eq!(lines(&h).iter().filter(|l| l.contains("Lost contact")).count(), 1, "said once");
    // It comes back.
    h.poll(&fx).await;
    assert!(lines(&h).iter().any(|l| l.contains("Contact with Test Mac is back")));
    assert!(h.task(&fx, &id).await.get("offlineNote").is_none());
    assert_eq!(h.task_state(&id), TaskState::Running);
    // Ten silent minutes close it, with the reason.
    h.advance(601);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    let t = h.task(&fx, &id).await;
    assert_eq!(t["stateLabel"], "Stopped: your computer went offline");
    assert!(t["finishedAt"].is_number());
    // The agent turns out to still have been running it: it is picked up again.
    let (s, _) = h.hello(&fx, &[&id]).await;
    assert_eq!(s, 200);
    assert_eq!(h.task_state(&id), TaskState::Running);
    assert!(lines(&h).iter().any(|l| l.contains("The task was still running")));
    // ...and its token works again.
    assert!(h.st.buildpro.read(|c, now| c.tasks[&id].rec.token_expires_at > now));
}

#[tokio::test]
async fn events_from_a_computer_thought_to_be_gone_revive_an_interrupted_task() {
    let (h, fx, id) = running_task().await;
    h.advance(601);
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    h.events(&fx, vec![e(4, AgentEvent::Activity { task_id: id.clone(), label: "Still going".into(), tool: None, detail: None, plan: None })]).await;
    assert_eq!(h.task_state(&id), TaskState::Running);
}

#[tokio::test]
async fn suspending_chalk_pro_cuts_off_live_tasks_within_a_tick_and_the_proxy_refuses_at_once() {
    let (h, fx, id) = running_task().await;
    let token = h.st.buildpro.read(|_, _| ());
    let _ = token;
    // A task token for the proxy.
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202);
    let second = v["task"]["id"].as_str().unwrap().to_string();
    let start = h.take(&fx).await.into_iter().find(|c| c["command"]["taskId"] == second.as_str()).unwrap();
    h.begin_with(&fx, &second, 1).await;
    let task_token = start["command"]["llm"]["apiKey"].as_str().unwrap().to_string();
    let chat = json!({ "messages": [{ "role": "user", "content": "hi" }] });
    assert_eq!(h.call(Method::POST, "/api/agent/llm/v1/chat/completions", Some(&task_token), Some(chat.clone())).await.0, 200);

    h.st.entitlements.suspend(OWNER_USERNAME, "pat", "").unwrap();
    // The proxy does not wait for the watchdog.
    let (s, v) = h.call(Method::POST, "/api/agent/llm/v1/chat/completions", Some(&task_token), Some(chat.clone())).await;
    assert_eq!((s, v["code"].as_str()), (403, Some("pro_suspended")), "{v}");
    let (s, _) = h.call(Method::GET, "/api/agent/llm/v1/models", Some(&task_token), None).await;
    assert_eq!(s, 403);
    // One tick later both live tasks are being stopped, for the right reason.
    h.tick();
    for t in [&id, &second] {
        assert_eq!(h.task_state(t), TaskState::Cancelling, "{t}");
    }
    h.advance(91);
    h.tick();
    for t in [&id, &second] {
        assert_eq!(h.task_state(t), TaskState::Interrupted, "{t}");
    }
    h.st.entitlements.reinstate(OWNER_USERNAME, "pat", "").unwrap();
    let t = h.task(&fx, &id).await;
    assert_eq!(t["stateLabel"], "Stopped: your Chalk Pro access ended");
    // Reinstated, a stopped task stays stopped (and its token stays dead).
    let (s, _) = h.call(Method::POST, "/api/agent/llm/v1/chat/completions", Some(&task_token), Some(chat)).await;
    assert_eq!(s, 401);
    // The agent that is still running the old task is told to stop when it says hello.
    h.hello(&fx, &[&id]).await;
    let cmds = h.poll(&fx).await;
    assert!(cmds.iter().any(|c| c["command"] == json!({ "type": "cancel_task", "taskId": id })), "{cmds:?}");
}

impl H {
    async fn begin_with(&self, fx: &Fx, id: &str, _first: u64) {
        self.begin(fx, id).await;
    }
}

#[tokio::test]
async fn cutting_off_an_unreachable_computer_interrupts_at_once() {
    let (h, fx, id) = running_task().await;
    h.advance(100);
    h.st.entitlements.revoke(OWNER_USERNAME, "pat", "").unwrap();
    h.tick();
    assert_eq!(h.task_state(&id), TaskState::Interrupted);
    // The owner is no longer Pro, so the routes refuse to show it.
    let (s, _) = h.call(Method::GET, &format!("/api/buildpro/tasks/{id}"), Some(&fx.session), None).await;
    assert_eq!(s, 403);
    // Reinstated, the person sees why it stopped.
    h.st.entitlements.invite(OWNER_USERNAME, "pat", "", None, None).unwrap();
    let t = h.task(&fx, &id).await;
    assert_eq!(t["stateLabel"], "Stopped: your Chalk Pro access ended");
}

#[tokio::test]
async fn usage_is_metered_from_the_servers_clock_and_from_progress_without_double_counting() {
    let (h, fx, id) = running_task().await;
    for _ in 0..5 {
        h.advance(60);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.used("pat", Metric::BuildProMinutes), 5, "five active minutes");
    h.tick();
    assert_eq!(h.used("pat", Metric::BuildProMinutes), 5, "ticking again adds nothing");
    // Waiting for a person is not working time.
    h.events(&fx, vec![e(4, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a1", ApprovalKind::Install) })]).await;
    for _ in 0..3 {
        h.advance(60);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.used("pat", Metric::BuildProMinutes), 5);
    // Commands come from what the agent reports, once.
    h.events(&fx, vec![e(5, AgentEvent::Progress { task_id: id.clone(), commands_run: 7, elapsed_secs: 400, limit_secs: None })]).await;
    h.events(&fx, vec![e(5, AgentEvent::Progress { task_id: id.clone(), commands_run: 7, elapsed_secs: 400, limit_secs: None })]).await;
    assert_eq!(h.used("pat", Metric::BuildProCommands), 7);
    h.events(&fx, vec![e(6, finished(&id, outcome(TaskState::Cancelled, true, CheckStatus::NotRun, CheckStatus::NotRun)))]).await;
    assert_eq!(h.used("pat", Metric::BuildProCommands), 7, "the final report (5 commands) does not add to the 7 already counted");
    assert_eq!(h.used("pat", Metric::BuildProMinutes), 5);
    // A started task counts as a task.
    assert_eq!(h.used("pat", Metric::BuildProTasks), 1);
}

#[tokio::test]
async fn running_out_of_minutes_stops_the_task() {
    let h = harness().await;
    let fx = h.fx_with("pat", Some(json!({ "daily": { "buildProMinutes": 2 } }))).await;
    let (id, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &id).await;
    for _ in 0..2 {
        h.advance(60);
        h.poll(&fx).await;
        h.tick();
    }
    assert_eq!(h.used("pat", Metric::BuildProMinutes), 2);
    assert_eq!(h.task_state(&id), TaskState::Cancelling);
    let t = h.task(&fx, &id).await;
    assert!(t["offlineNote"].as_str().unwrap().to_lowercase().contains("limit"), "{t}");
}

// ======================================================================================================
// the model proxy
// ======================================================================================================

impl H {
    async fn proxy(&self, token: Option<&str>, body: Value) -> (u16, HeaderMap, Value) {
        self.call_full(Method::POST, "/api/agent/llm/v1/chat/completions", token, Some(body), &[]).await
    }

    /// A running task and its task token.
    async fn task_token(&self, fx: &Fx) -> (String, String) {
        let (id, start) = self.run_task(fx, json!({ "kind": "inspect" })).await;
        self.begin(fx, &id).await;
        (id, start["command"]["llm"]["apiKey"].as_str().unwrap().to_string())
    }
}

fn chat() -> Value {
    json!({ "model": "gpt-9000", "messages": [{ "role": "user", "content": "hello there" }] })
}

#[tokio::test]
async fn the_proxy_needs_a_valid_task_token_and_nothing_else_will_do() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    for bad in [None, Some(""), Some("nope"), Some(fx.token.as_str()), Some(fx.session.as_str()), Some(&token[..token.len() - 1]), Some("ctt.tsk_0000000000000000.00")] {
        let (s, _, v) = h.proxy(bad, chat()).await;
        assert_eq!(s, 401, "{bad:?}: {v}");
        assert_eq!(v["error"]["code"], "invalid_token", "OpenAI-shaped errors");
    }
    assert!(h.up.seen.lock().unwrap().is_empty(), "nothing reached the provider");
    let (s, _, v) = h.proxy(Some(&token), chat()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["choices"][0]["message"]["content"], "hello");
}

#[tokio::test]
async fn the_proxy_rewrites_the_model_clamps_tokens_drops_unlisted_fields_and_meters_the_usage_block() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    let before = h.used("pat", Metric::BuildProModelTokens);
    let (s, headers, v) = h
        .proxy(
            Some(&token),
            json!({
                "model": "gpt-9000", "messages": [{ "role": "user", "content": "hello there" }],
                "max_tokens": 999_999, "temperature": 0.1, "tools": [{ "type": "function", "function": { "name": "f", "parameters": {} } }],
                "user": "someone@example.com", "logit_bias": { "5": 100 }, "n": 5, "store": true, "metadata": { "a": "b" },
                "base_url": "http://169.254.169.254/", "api_key": "sk-evil", "stream_options": { "include_usage": false },
            }),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let seen = h.up.seen.lock().unwrap().last().unwrap().clone();
    let body = seen.body.as_object().unwrap();
    assert_eq!(body["model"], "real-model", "the route chooses the model");
    assert_eq!(body["max_tokens"], 1024, "clamped to the route's cap");
    assert_eq!(body["temperature"], 0.1);
    assert!(body.contains_key("tools") && body.contains_key("messages"));
    for dropped in ["user", "logit_bias", "n", "store", "metadata", "base_url", "api_key", "stream_options"] {
        assert!(!body.contains_key(dropped), "{dropped} was forwarded");
    }
    // The provider key goes upstream only.
    let auth = seen.headers.iter().find(|(k, _)| k == "authorization").unwrap();
    assert_eq!(auth.1, format!("Bearer {UPSTREAM_KEY}"), "the server's key, not the task token");
    assert!(!seen.headers.iter().any(|(_, v)| v.contains("ctt.")), "the task token is not passed on");
    assert!(!headers.iter().any(|(k, v)| k.as_str().contains("authorization") || v.to_str().unwrap_or("").contains("sk-")));
    assert!(!headers.contains_key("x-upstream-internal"), "provider headers are not forwarded");
    assert!(!v.to_string().contains(UPSTREAM_KEY));
    // 11 + 7 tokens from the provider's usage block, times the route's weight of 2.
    assert_eq!(h.used("pat", Metric::BuildProModelTokens) - before, 36);
}

#[tokio::test]
async fn the_proxy_streams_through_forces_usage_on_and_meters_when_the_stream_ends() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    *h.up.mode.lock().unwrap() = UpMode::Sse { usage: true };
    let before = h.used("pat", Metric::BuildProModelTokens);
    let mut body = chat();
    body["stream"] = json!(true);
    body["stream_options"] = json!({ "include_usage": false });
    let mut resp = h.http.post(format!("{}/api/agent/llm/v1/chat/completions", h.base)).bearer_auth(&token).json(&body).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers()["content-type"].to_str().unwrap().contains("text/event-stream"));
    let mut text = String::new();
    let mut chunks = 0;
    while let Some(c) = resp.chunk().await.unwrap() {
        chunks += 1;
        text.push_str(&String::from_utf8_lossy(&c));
    }
    assert!(chunks >= 2, "passed through as it arrived, not in one piece");
    assert!(text.contains("\"he\"") && text.contains("llo") && text.trim_end().ends_with("data: [DONE]"), "{text}");
    assert!(!text.contains(UPSTREAM_KEY));
    let seen = h.up.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(seen.body["stream"], true);
    assert_eq!(seen.body["stream_options"], json!({ "include_usage": true }), "usage is always asked for");
    for _ in 0..50 {
        if h.used("pat", Metric::BuildProModelTokens) > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.used("pat", Metric::BuildProModelTokens) - before, 36);
}

/// A provider that stalls mid-answer must not keep a cut-off task's call open: the stream is
/// re-checked every second even when nothing arrives (docs/BUILD_PRO.md).
#[tokio::test]
async fn a_stream_that_stalls_is_closed_within_seconds_of_the_owner_losing_pro() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    *h.up.mode.lock().unwrap() = UpMode::Stall;
    let mut body = chat();
    body["stream"] = json!(true);
    let mut resp = h.http.post(format!("{}/api/agent/llm/v1/chat/completions", h.base)).bearer_auth(&token).json(&body).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let first = resp.chunk().await.unwrap().expect("the first chunk is forwarded");
    assert!(String::from_utf8_lossy(&first).contains("\"he\""));
    h.st.entitlements.suspend(OWNER_USERNAME, "pat", "").unwrap();
    // The provider says nothing more; the proxy ends the stream by itself.
    let ended = tokio::time::timeout(Duration::from_secs(5), resp.chunk()).await;
    assert!(matches!(ended, Ok(Ok(None)) | Ok(Err(_))), "the stalled stream was still open 5 s after the cut-off: {ended:?}");
}

#[tokio::test]
async fn the_proxy_estimates_tokens_when_the_provider_sends_no_usage() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    *h.up.mode.lock().unwrap() = UpMode::Json { usage: false };
    let before = h.used("pat", Metric::BuildProModelTokens);
    let request = chat();
    let prompt_chars = request["messages"].to_string().len();
    let (s, _, _) = h.proxy(Some(&token), request).await;
    assert_eq!(s, 200);
    // Four characters a token, for what was sent ("hello there") and what came back ("hello"), doubled.
    let expected = (crate::usage::estimate_tokens(prompt_chars) + crate::usage::estimate_tokens(5)) * 2;
    assert_eq!(h.used("pat", Metric::BuildProModelTokens) - before, expected);
    // Same for a stream that ends without a usage chunk.
    *h.up.mode.lock().unwrap() = UpMode::Sse { usage: false };
    let before = h.used("pat", Metric::BuildProModelTokens);
    let mut body = chat();
    body["stream"] = json!(true);
    let resp = h.http.post(format!("{}/api/agent/llm/v1/chat/completions", h.base)).bearer_auth(&token).json(&body).send().await.unwrap();
    let _ = resp.text().await.unwrap();
    for _ in 0..50 {
        if h.used("pat", Metric::BuildProModelTokens) > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.used("pat", Metric::BuildProModelTokens) - before, expected);
}

#[tokio::test]
async fn upstream_failures_never_leak_keys_headers_or_internal_addresses() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    let before = h.used("pat", Metric::BuildProModelTokens);
    for (status, expect) in [(401, 502), (403, 502), (500, 502), (503, 502), (429, 429), (400, 400), (404, 400)] {
        *h.up.mode.lock().unwrap() = UpMode::Fail { status };
        let (s, headers, v) = h.proxy(Some(&token), chat()).await;
        assert_eq!(s, expect, "upstream {status}: {v}");
        let text = v.to_string();
        for leaked in [UPSTREAM_KEY, "10.0.0.7", "internal", "db1.corp", &h.up.addr.to_string()] {
            assert!(!text.contains(leaked), "upstream {status} leaked {leaked}: {text}");
        }
        assert!(!headers.contains_key("x-upstream-internal"));
        assert!(v["error"]["message"].as_str().unwrap().len() > 10);
    }
    assert_eq!(h.used("pat", Metric::BuildProModelTokens), before, "failed calls cost nothing");
    // An unreachable provider is a generic 502 too.
    {
        let st = &h.st;
        let mut c = st.current_model();
        c.base_url = "http://127.0.0.1:1".into();
        *st.model.write().unwrap() = c;
    }
    let (s, _, v) = h.proxy(Some(&token), chat()).await;
    assert_eq!(s, 502);
    assert!(!v.to_string().contains("127.0.0.1"));
}

#[tokio::test]
async fn the_task_token_dies_when_the_task_ends() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, token) = h.task_token(&fx).await;
    assert_eq!(h.proxy(Some(&token), chat()).await.0, 200);
    h.events(&fx, vec![e(4, finished(&id, outcome(TaskState::Succeeded, false, CheckStatus::NotAvailable, CheckStatus::NotAvailable)))]).await;
    assert_eq!(h.task_state(&id), TaskState::Succeeded);
    let (s, _, v) = h.proxy(Some(&token), chat()).await;
    assert_eq!((s, v["code"].as_str()), (401, Some("invalid_token")), "{v}");
    // A token past its expiry is dead too, even while the task is live. It lives until the clock
    // backstop (three times the 90-minute limit) plus ten minutes.
    let (id2, token2) = h.task_token(&fx).await;
    h.advance(3 * 90 * 60 + 600 + 700);
    let (s, _, _) = h.proxy(Some(&token2), chat()).await;
    assert_eq!(s, 401);
    let _ = id2;
}

#[tokio::test]
async fn the_proxy_refuses_oversized_bodies_non_json_and_bad_requests() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    let url = format!("{}/api/agent/llm/v1/chat/completions", h.base);
    // Over 4 MB.
    let big = json!({ "messages": [{ "role": "user", "content": "x".repeat(4 * 1024 * 1024 + 100) }] });
    let resp = h.http.post(&url).bearer_auth(&token).json(&big).send().await.unwrap();
    assert_eq!(resp.status(), 413);
    // Not JSON by type, and not an object by content.
    let resp = h.http.post(&url).bearer_auth(&token).header("content-type", "text/plain").body("{\"messages\":[]}").send().await.unwrap();
    assert_eq!(resp.status(), 415);
    let resp = h.http.post(&url).bearer_auth(&token).header("content-type", "application/json").body("[1,2]").send().await.unwrap();
    assert_eq!(resp.status(), 400);
    let resp = h.http.post(&url).bearer_auth(&token).header("content-type", "application/json").body("not json").send().await.unwrap();
    assert_eq!(resp.status(), 400);
    for body in [json!({ "prompt": "x" }), json!({ "messages": [] }), json!({ "messages": "x" })] {
        assert_eq!(h.proxy(Some(&token), body).await.0, 400);
    }
    assert!(h.up.seen.lock().unwrap().is_empty());
    // Under the cap is fine (3 MB).
    let ok = json!({ "messages": [{ "role": "user", "content": "x".repeat(3 * 1024 * 1024) }] });
    assert_eq!(h.proxy(Some(&token), ok).await.0, 200);
}

#[tokio::test]
async fn the_proxy_refuses_a_call_that_starts_over_quota_before_forwarding_anything() {
    let h = harness().await;
    let fx = h.fx_with("pat", Some(json!({ "daily": { "buildProModelTokens": 100 } }))).await;
    let (_, token) = h.task_token(&fx).await;
    let big = json!({ "messages": [{ "role": "user", "content": "x".repeat(4_000) }] });
    let (s, _, v) = h.proxy(Some(&token), big).await;
    assert_eq!((s, v["code"].as_str(), v["metric"].as_str()), (429, Some("usage_limit"), Some("buildProModelTokens")), "{v}");
    assert!(h.up.seen.lock().unwrap().is_empty());
    // A small one still goes, and then the quota is used up.
    assert_eq!(h.proxy(Some(&token), chat()).await.0, 200);
    h.st.usage.record("pat", Metric::BuildProModelTokens, 200);
    assert_eq!(h.proxy(Some(&token), chat()).await.0, 429);
}

#[tokio::test]
async fn providers_that_cannot_be_proxied_get_a_clear_503() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (_, token) = h.task_token(&fx).await;
    {
        let mut c = h.st.current_model();
        c.provider = Provider::MistralRs;
        *h.st.model.write().unwrap() = c;
    }
    let (s, _, v) = h.proxy(Some(&token), chat()).await;
    assert_eq!((s, v["code"].as_str()), (503, Some("provider_unsupported")), "{v}");
    // And a task cannot even be started on such a server.
    let (s, v) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!((s, v["code"].as_str()), (503, Some("model_unavailable")), "{v}");
}

#[tokio::test]
async fn too_many_model_calls_of_one_task_at_once_are_refused() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, token) = h.task_token(&fx).await;
    let guards: Vec<_> = (0..super::proxy::MAX_INFLIGHT).map(|_| h.st.buildpro.enter_inflight(&id, super::proxy::MAX_INFLIGHT).unwrap()).collect();
    let (s, _, v) = h.proxy(Some(&token), chat()).await;
    assert_eq!((s, v["code"].as_str()), (429, Some("too_many_requests")), "{v}");
    drop(guards);
    assert_eq!(h.proxy(Some(&token), chat()).await.0, 200);
}

// ======================================================================================================
// the client API's shapes, projects, devices, memory, restart
// ======================================================================================================

#[tokio::test]
async fn the_overview_and_task_views_have_the_shapes_the_clients_expect() {
    let (h, fx, id) = running_task().await;
    h.events(
        &fx,
        vec![
            e(4, AgentEvent::Activity { task_id: id.clone(), label: "Editing".into(), tool: Some("edit".into()), detail: None, plan: None }),
            e(5, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a1", ApprovalKind::Install) }),
            e(6, AgentEvent::FileChanged { task_id: id.clone(), change: file("src/a.rs") }),
        ],
    )
    .await;
    let (s, v) = h.call(Method::GET, "/api/buildpro", Some(&fx.session), None).await;
    assert_eq!(s, 200);
    for k in ["entitled", "inviteOnly", "message", "plan", "agent", "devices", "projects", "tasks", "capabilities", "usage", "serverNow"] {
        assert!(v.get(k).is_some(), "overview.{k}");
    }
    assert_eq!((v["entitled"].clone(), v["plan"]["tier"].clone(), v["agent"]["state"].clone()), (json!(true), json!("pro"), json!("online")));
    assert_eq!(v["agent"]["deviceName"], "Test Mac");
    assert_eq!(v["capabilities"].as_array().unwrap().len(), 9);
    assert!(v["capabilities"][0].get("label").is_some() && v["capabilities"][0].get("description").is_some());
    let meters: Vec<&str> = v["usage"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert!(meters.contains(&"buildProTasks") && meters.contains(&"buildProMinutes") && meters.iter().all(|m| m.starts_with("buildPro")), "{meters:?}");
    let p = &v["projects"][0];
    for k in ["id", "name", "displayPath", "description", "language", "git", "freshness", "entryPoints", "buildCommands", "testCommands", "summary", "grants", "updatedAt", "deviceId", "deviceName", "online", "usable", "lastSeenAt", "activeTaskId"] {
        assert!(p.get(k).is_some(), "ProjectView.{k}");
    }
    assert_eq!((p["usable"].clone(), p["activeTaskId"].as_str(), p["grants"]["git_publish"].as_str()), (json!(true), Some(id.as_str()), Some("ask")));
    let t = &v["tasks"][0];
    for k in ["id", "projectId", "projectName", "deviceId", "deviceName", "kind", "instruction", "state", "stateLabel", "needsAttention", "createdAt", "updatedAt", "changedFileCount"] {
        assert!(t.get(k).is_some(), "TaskSummary.{k}");
    }
    assert_eq!((t["state"].as_str(), t["needsAttention"].clone(), t["changedFileCount"].clone()), (Some("waiting_approval"), json!(true), json!(1)));
    assert!(t.get("finishedAt").is_none() && t.get("summary").is_none(), "optional fields are absent, not null");
    let full = h.task(&fx, &id).await;
    for k in ["instruction", "activity", "pendingApprovals", "changedFiles", "branch", "headBefore", "commandsRun", "elapsedSecs"] {
        assert!(full.get(k).is_some(), "Task.{k}");
    }
    assert_eq!((full["activity"]["label"].as_str(), full["activity"]["tool"].as_str()), (Some("Editing"), Some("edit")));
    assert!(full["activity"]["at"].is_number());
    assert_eq!(full["branch"], "main");
    // A long instruction is cut in summaries only.
    let long = "word ".repeat(100);
    let (_, vv) = h.start(&fx, json!({ "kind": "inspect", "instruction": long })).await;
    let second = vv["task"]["id"].as_str().unwrap();
    let (_, list) = h.call(Method::GET, "/api/buildpro/tasks?limit=5", Some(&fx.session), None).await;
    let row = list["tasks"].as_array().unwrap().iter().find(|t| t["id"] == second).unwrap();
    assert!(row["instruction"].as_str().unwrap().chars().count() <= 200);
    assert!(vv["task"]["instruction"].as_str().unwrap().chars().count() > 200);
}

#[tokio::test]
async fn task_lists_filter_by_project_page_by_created_at_and_come_newest_first() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    h.call(Method::POST, "/api/agent/hello", Some(&fx.token), Some(hello_body(vec![proj("prj_site", "Site"), proj("prj_api", "Api")], &[]))).await;
    let mut ids = Vec::new();
    for (i, p) in ["prj_site", "prj_api", "prj_site"].iter().enumerate() {
        h.advance(10);
        h.poll(&fx).await;
        let (s, v) = h.call(Method::POST, "/api/buildpro/tasks", Some(&fx.session), Some(json!({ "projectId": p, "instruction": format!("task {i}"), "kind": "inspect" }))).await;
        assert_eq!(s, 202, "{v}");
        ids.push((v["task"]["id"].as_str().unwrap().to_string(), v["task"]["createdAt"].as_i64().unwrap()));
    }
    let (_, v) = h.call(Method::GET, "/api/buildpro/tasks", Some(&fx.session), None).await;
    let got: Vec<&str> = v["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(got, vec![ids[2].0.as_str(), ids[1].0.as_str(), ids[0].0.as_str()]);
    let (_, v) = h.call(Method::GET, "/api/buildpro/tasks?projectId=prj_site", Some(&fx.session), None).await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 2);
    let (_, v) = h.call(Method::GET, &format!("/api/buildpro/tasks?before={}", ids[2].1), Some(&fx.session), None).await;
    let got: Vec<&str> = v["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(got, vec![ids[1].0.as_str(), ids[0].0.as_str()], "strictly older, unix seconds");
    let (_, v) = h.call(Method::GET, "/api/buildpro/tasks?limit=1", Some(&fx.session), None).await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 1);
    let (_, v) = h.call(Method::GET, "/api/buildpro/projects/prj_site", Some(&fx.session), None).await;
    assert_eq!(v["tasks"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn discovery_connect_relocate_refresh_disconnect_and_tightening_grants_become_agent_commands() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let dev = &fx.device_id;
    // Before any scan there is nothing, and `at` says so.
    let (_, v) = h.call(Method::GET, &format!("/api/buildpro/devices/{dev}/candidates"), Some(&fx.session), None).await;
    assert_eq!((v["candidates"].as_array().unwrap().len(), v["at"].clone()), (0, Value::Null));
    let (s, v) = h.call(Method::POST, &format!("/api/buildpro/devices/{dev}/discover"), Some(&fx.session), None).await;
    assert_eq!((s, v["ok"].clone()), (202, json!(true)));
    // The agent reports what it found.
    let cands = vec![
        DiscoveredProject { candidate_id: "cand_1".into(), name: "garden".into(), display_path: "~/dev/garden".into(), remote: None, language: None, matches_project: None },
        DiscoveredProject { candidate_id: "cand_2".into(), name: "old".into(), display_path: "~/dev/old".into(), remote: None, language: None, matches_project: Some("prj_site".into()) },
    ];
    h.events(&fx, vec![e(0, AgentEvent::DiscoveryResult { candidates: cands })]).await;
    let (_, v) = h.call(Method::GET, &format!("/api/buildpro/devices/{dev}/candidates"), Some(&fx.session), None).await;
    assert_eq!(v["candidates"].as_array().unwrap().len(), 2);
    assert!(v["at"].as_i64().unwrap() >= now() - 5);
    assert_eq!(v["candidates"][1]["matchesProject"], "prj_site");
    // Only a candidate from the scan can be connected or relocated to.
    let (s, _) = h.call(Method::POST, &format!("/api/buildpro/devices/{dev}/connect"), Some(&fx.session), Some(json!({ "candidateId": "cand_1" }))).await;
    assert_eq!(s, 202);
    let (s, _) = h.call(Method::POST, &format!("/api/buildpro/devices/{dev}/connect"), Some(&fx.session), Some(json!({ "candidateId": "~/.ssh" }))).await;
    assert_eq!(s, 404, "an arbitrary path is not a candidate");
    let (s, _) = h.call(Method::POST, "/api/buildpro/projects/prj_site/relocate", Some(&fx.session), Some(json!({ "candidateId": "cand_2" }))).await;
    assert_eq!(s, 202);
    let (s, _) = h.call(Method::POST, "/api/buildpro/projects/prj_site/relocate", Some(&fx.session), Some(json!({ "candidateId": "nope" }))).await;
    assert_eq!(s, 404);
    let (s, _) = h.call(Method::POST, "/api/buildpro/projects/prj_site/refresh", Some(&fx.session), None).await;
    assert_eq!(s, 202);
    // Tighten only.
    let grant = |cap: &str, mode: &str| json!({ "capability": cap, "mode": mode });
    let g = |b: Value| h.call(Method::POST, "/api/buildpro/projects/prj_site/grants", Some(&fx.session), Some(b));
    assert_eq!(g(grant("network", "deny")).await.0, 202);
    assert_eq!(g(grant("read_files", "ask")).await.0, 202);
    for (b, what) in [(grant("network", "allow"), "allow"), (grant("network", "yes"), "unknown mode"), (grant("flying", "deny"), "unknown capability")] {
        let (s, v) = g(b).await;
        assert_eq!(s, 400, "{what}: {v}");
    }
    let cmds = h.take(&fx).await;
    let types: Vec<&str> = cmds.iter().map(|c| c["command"]["type"].as_str().unwrap()).collect();
    assert_eq!(types, vec!["discover_projects", "connect_discovered", "relocate_project", "refresh_project", "set_grant", "set_grant"]);
    assert_eq!(cmds[4]["command"], json!({ "type": "set_grant", "projectId": "prj_site", "capability": "network", "mode": "deny" }));
    // A permission that is off cannot be turned back on to "ask" from here either.
    let mut p = proj("prj_site", "Bakery Site");
    p.grants.insert(chalk_protocol::Capability::Deploy, chalk_protocol::GrantMode::Deny);
    h.events(&fx, vec![e(0, AgentEvent::ProjectUpdated { project: Box::new(p) })]).await;
    let (s, v) = g(grant("deploy", "ask")).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("cannot_widen")), "{v}");
    // Disconnect is refused while a task works on the project, and allowed after.
    let (id, _) = h.run_task(&fx, json!({})).await;
    let (s, v) = h.call(Method::POST, "/api/buildpro/projects/prj_site/disconnect", Some(&fx.session), None).await;
    assert_eq!((s, v["code"].as_str(), v["holderTaskId"].as_str()), (409, Some("project_busy"), Some(id.as_str())));
    h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/cancel"), Some(&fx.session), None).await;
    h.advance(100);
    h.poll(&fx).await;
    h.tick();
    let (s, _) = h.call(Method::POST, "/api/buildpro/projects/prj_site/disconnect", Some(&fx.session), None).await;
    assert_eq!(s, 202);
    // Offline: these are refused rather than queued for later.
    h.advance(120);
    for p in [format!("/api/buildpro/devices/{dev}/discover"), "/api/buildpro/projects/prj_site/refresh".to_string()] {
        let (s, v) = h.call(Method::POST, &p, Some(&fx.session), None).await;
        assert_eq!((s, v["code"].as_str()), (409, Some("agent_offline")), "{p}");
    }
    // The agent's own removal of a project updates the mirror.
    h.poll(&fx).await;
    h.events(&fx, vec![e(0, AgentEvent::ProjectRemoved { project_id: "prj_site".into() })]).await;
    let (_, v) = h.call(Method::GET, "/api/buildpro/projects", Some(&fx.session), None).await;
    assert!(v["projects"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn finished_tasks_leave_prose_notes_that_come_back_as_context_and_memory() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &id).await;
    let mut o = outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable);
    o.summary = "Prices on the menu page are formatted in dollars.\n```js\nconst secret = 1;\n```".into();
    let v = h.events(&fx, vec![e(4, finished(&id, o))]).await;
    assert_eq!(v["accepted"], 1);
    // Written through the memory seam, as one line of prose and no code.
    let file = crate::memory::view(&h.st.learners, "pat", &super::memory::scope("prj_site"));
    assert!(file.contains("## project / buildpro") && file.contains("- Bakery Site: Prices on the menu page are formatted in dollars."), "{file}");
    assert!(!file.contains("const secret") && !file.contains("```"));
    // Not in the main thread's memory.
    assert!(!crate::memory::view(&h.st.learners, "pat", "general").contains("Bakery Site"));
    // It is shown with the project...
    let (_, v) = h.call(Method::GET, "/api/buildpro/projects/prj_site", Some(&fx.session), None).await;
    let memory = v["memory"].as_array().unwrap();
    assert_eq!(memory.len(), 1);
    assert!(memory[0]["text"].as_str().unwrap().contains("formatted in dollars"));
    assert_eq!(memory[0]["category"], "project");
    assert!(memory[0]["id"].as_str().unwrap().starts_with("mem_") && memory[0]["at"].is_number());
    // ...and handed to the next task as background.
    let (_, start) = h.run_task(&fx, json!({ "instruction": "Change the menu prices" })).await;
    let context = start["command"]["context"].as_str().unwrap();
    assert!(context.contains("formatted in dollars") && context.contains("Bakery Site"), "{context}");
    // Other people's memory is their own.
    h.make_pro("sam", None);
    let sam = h.sign_in("sam");
    let (s, _) = h.call(Method::GET, "/api/buildpro/projects/prj_site", Some(&sam), None).await;
    assert_eq!(s, 404);
    // A continuation carries what the earlier task did.
    let (_, v) = h.start(&fx, json!({ "kind": "inspect", "parentTaskId": id })).await;
    assert!(v["task"]["parentTaskId"] == id.as_str(), "{v}");
    let cmds = h.take(&fx).await;
    let ctx = cmds.iter().find(|c| c["command"]["taskId"] == v["task"]["id"]).unwrap()["command"]["context"].as_str().unwrap().to_string();
    assert!(ctx.contains("continues an earlier task"), "{ctx}");
}

#[tokio::test]
async fn state_survives_a_restart_and_is_stored_privately() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (id, _) = h.run_task(&fx, json!({})).await;
    h.begin(&fx, &id).await;
    h.events(&fx, vec![e(4, AgentEvent::ApprovalRequested { task_id: id.clone(), approval: approval("a1", ApprovalKind::Install) })]).await;
    h.call(Method::POST, &format!("/api/buildpro/tasks/{id}/approvals/a1"), Some(&fx.session), Some(json!({ "decision": "approve" }))).await;
    let (s, _) = h.start(&fx, json!({ "kind": "inspect" })).await;
    assert_eq!(s, 202);
    let before_lines = h.st.buildpro.read(|c, _| c.tasks[&id].lines.clone().unwrap());

    // A second hub opened on the same directory sees everything.
    let reopened = BuildProHub::open(h.dir.join("buildpro"), "http://x").unwrap();
    let device_id = reopened.read(|c, _| c.authenticate(&fx.token)).expect("the token still works after a restart");
    assert_eq!(device_id, fx.device_id);
    reopened.read(|c, _| {
        let t = &c.tasks[&id].rec;
        assert_eq!((t.state, t.last_seq, t.approvals.len()), (TaskState::WaitingApproval, 4, 1));
        assert!(t.decisions.contains_key("a1"), "the answer already given is remembered");
        assert_eq!(c.tasks[&id].lines.as_ref().unwrap(), &before_lines, "the event log is on disk");
        let dev = &c.devices[&device_id];
        assert_eq!(dev.queue.len(), 3, "start + resolve + the second start are still queued");
        assert_eq!(dev.last_seq, 3);
        assert_eq!(c.mirrors[&device_id].projects[0].id, "prj_site");
        assert_eq!(c.tasks.len(), 2);
    });
    // The sequence keeps counting from where it was.
    let (cmd, _) = reopened.run(|c, now| c.queue_command(&device_id, chalk_protocol::Command::DiscoverProjects, now, 60, None).unwrap().seq);
    assert_eq!(cmd, 4);

    // Everything is private to the server's user.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root = h.dir.join("buildpro");
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        for (path, _) in h.all_files() {
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "{}", path.display());
        }
    }
}

#[tokio::test]
async fn a_finished_task_is_evicted_from_memory_and_still_streams_from_disk() {
    let (h, fx, id) = running_task().await;
    h.events(&fx, vec![e(4, finished(&id, outcome(TaskState::Succeeded, true, CheckStatus::Passed, CheckStatus::NotAvailable)))]).await;
    h.advance(400);
    h.poll(&fx).await;
    h.tick();
    assert!(h.st.buildpro.read(|c, _| c.tasks[&id].lines.is_none()), "log left memory");
    let mut s = h.stream(&fx, &id, 0).await;
    let all = s.until_resume().await;
    assert_eq!(all.len(), 5, "queued, 3 agent events, finished");
    assert_eq!(all.last().unwrap()["event"]["type"], "finished");
}

// ======================================================================================================
// the chat tools
// ======================================================================================================

fn tool_ctx(h: &H, user: &str) -> crate::life_tools::ToolCtx {
    crate::life_tools::ToolCtx {
        st: h.st.clone(),
        username: user.into(),
        thread_id: "general".into(),
        user_text: String::new(),
        internal: false,
        notify_allowed: false,
        tz_offset: None,
    }
}

fn names(defs: &[Value]) -> Vec<String> {
    defs.iter().filter_map(|d| d["function"]["name"].as_str().map(str::to_string)).collect()
}

#[tokio::test]
async fn chat_tools_are_offered_only_to_pro_and_rechecked_on_every_call() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    h.sign_in("free");
    let want = ["buildpro_projects", "buildpro_project_context", "buildpro_start_task", "buildpro_task_status", "buildpro_send_message", "buildpro_cancel_task"];
    let pro = names(&crate::life_tools::definitions(&tool_ctx(&h, "pat")));
    for w in want {
        assert!(pro.contains(&w.to_string()), "{w} missing from {pro:?}");
    }
    for who in ["free", "nobody"] {
        let defs = names(&crate::life_tools::definitions(&tool_ctx(&h, who)));
        assert!(!defs.iter().any(|n| n.starts_with("buildpro_")), "{who} must not be offered Build Pro tools");
    }
    let mut internal = tool_ctx(&h, "pat");
    internal.internal = true;
    assert!(!names(&crate::life_tools::definitions(&internal)).iter().any(|n| n.starts_with("buildpro_")), "never in background runs");
    // A model naming a tool it was not shown reaches nothing.
    let out = crate::life_tools::execute(&tool_ctx(&h, "free"), "buildpro_start_task", &json!({ "project": "prj_site", "instruction": "x" })).await;
    assert!(!out.ok && out.model.contains("Chalk Pro"), "{}", out.model);
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks.len()), 0);
    // Pro lost mid-conversation: refused, even though the tools were offered a moment ago.
    h.st.entitlements.suspend(OWNER_USERNAME, "pat", "").unwrap();
    let out = crate::life_tools::execute(&tool_ctx(&h, "pat"), "buildpro_projects", &json!({})).await;
    assert!(!out.ok);
    let out = crate::life_tools::execute(&internal, "buildpro_start_task", &json!({ "project": "x", "instruction": "x" })).await;
    assert!(!out.ok);
    h.st.entitlements.reinstate(OWNER_USERNAME, "pat", "").unwrap();
    let out = crate::life_tools::execute(&internal, "buildpro_start_task", &json!({ "project": "Bakery", "instruction": "x" })).await;
    assert!(!out.ok && out.model.contains("only started or stopped when the person asks"), "{}", out.model);
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks.len()), 0);
    let _ = fx;
}

#[tokio::test]
async fn the_chat_tools_start_report_and_stop_tasks_through_the_same_path_as_the_route() {
    let h = harness().await;
    let fx = h.fx("pat").await;
    let ctx = tool_ctx(&h, "pat");
    let run = |name: &'static str, args: Value| {
        let ctx = ctx.clone();
        async move { crate::life_tools::execute(&ctx, name, &args).await }
    };
    let out = run("buildpro_projects", json!({})).await;
    assert!(out.ok && out.model.contains("Bakery Site") && out.model.contains("online"), "{}", out.model);
    let out = run("buildpro_project_context", json!({ "project": "bakery" })).await;
    assert!(out.ok && out.model.contains("src/main.rs") == false && out.model.contains("Prose summary."), "{}", out.model);
    let out = run("buildpro_project_context", json!({ "project": "nonexistent" })).await;
    assert!(!out.ok);

    // Started: a chat artifact opens it in Build.
    let out = run("buildpro_start_task", json!({ "project": "Bakery Site", "instruction": "Show prices in dollars", "kind": "inspect" })).await;
    assert!(out.ok, "{}", out.model);
    let art = out.ui.iter().find(|u| u["kind"] == "buildpro_task").expect("a buildpro_task artifact");
    assert_eq!(art["type"], "artifact");
    let id = art["id"].as_str().unwrap().to_string();
    assert!(art["title"].as_str().unwrap().contains("Show prices") && !art["subtitle"].as_str().unwrap().is_empty());
    assert!(h.st.buildpro.read(|c, _| c.tasks.contains_key(&id)));
    // Overlapping work is allowed: the agent keeps the edits apart.
    let out = run("buildpro_start_task", json!({ "project": "prj_site", "instruction": "Change things" })).await;
    assert!(out.ok);
    let out = run("buildpro_start_task", json!({ "project": "prj_site", "instruction": "Change other things" })).await;
    assert!(out.ok, "{}", out.model);
    let out = run("buildpro_start_task", json!({ "project": "prj_site", "instruction": "x", "files": ["../../etc/passwd"] })).await;
    assert!(!out.ok);
    let out = run("buildpro_task_status", json!({ "task_id": id })).await;
    assert!(out.ok && out.model.contains(&id) && out.model.contains("Waiting"), "{}", out.model);
    let out = run("buildpro_task_status", json!({})).await;
    assert!(out.ok && out.model.lines().count() >= 2);
    let out = run("buildpro_cancel_task", json!({ "task_id": id })).await;
    assert!(out.ok);
    assert_eq!(h.task_state(&id), TaskState::Cancelled);
    assert!(!run("buildpro_cancel_task", json!({ "task_id": "tsk_0000000000000000" })).await.ok);
    // Another person's task does not exist for the tool either.
    h.make_pro("sam", None);
    let sam = tool_ctx(&h, "sam");
    let out = crate::life_tools::execute(&sam, "buildpro_task_status", &json!({ "task_id": id })).await;
    assert!(!out.ok);

    // Offline, the tool is honest and starts nothing.
    h.advance(200);
    let before = h.st.buildpro.read(|c, _| c.tasks.len());
    let out = run("buildpro_start_task", json!({ "project": "prj_site", "instruction": "Fix it", "kind": "inspect" })).await;
    assert!(!out.ok);
    assert!(out.model.contains("can't read, change or test the repository") && out.model.contains("Nothing was started"), "{}", out.model);
    assert_eq!(h.st.buildpro.read(|c, _| c.tasks.len()), before);
    let out = run("buildpro_start_task", json!({ "project": "prj_site", "instruction": "Fix it", "kind": "inspect", "wait_if_offline": true })).await;
    assert!(out.ok && out.model.contains("offline") && out.model.contains("30 minutes"), "{}", out.model);
    let _ = fx;
}

#[tokio::test]
async fn every_documented_read_route_is_mounted_and_unknown_ones_are_404() {
    // Guards a forgotten `.route` in `routes()`.
    let h = harness().await;
    let fx = h.fx("pat").await;
    let (task, _) = h.run_task(&fx, json!({})).await;
    let paths = [
        (Method::GET, "/api/buildpro".to_string()),
        (Method::GET, "/api/buildpro/plan".to_string()),
        (Method::GET, "/api/buildpro/devices".to_string()),
        (Method::GET, "/api/buildpro/projects".to_string()),
        (Method::GET, "/api/buildpro/projects/prj_site".to_string()),
        (Method::GET, "/api/buildpro/tasks".to_string()),
        (Method::GET, format!("/api/buildpro/tasks/{task}")),
    ];
    for (m, p) in paths {
        let (s, _) = h.call(m.clone(), &p, Some(&fx.session), None).await;
        assert_eq!(s, 200, "{m} {p}");
    }
    // An unknown route is still a 404 (not swallowed by a catch-all).
    assert_eq!(h.call(Method::GET, "/api/buildpro/nope", Some(&fx.session), None).await.0, 404);
    let _ = StatusCode::OK;
}
