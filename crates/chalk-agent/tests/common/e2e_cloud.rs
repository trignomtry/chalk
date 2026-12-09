//! Harness for the real-components Build Pro end-to-end test (`tests/e2e_real_cloud.rs`).
//!
//! Nothing here stands in for a Chalk component. It starts the **real `chalk` server binary** on a
//! loopback port with an isolated data directory, drives it through its public HTTP API with
//! sessions that live in the server's own data file, runs the **real `chalk-agent` binary** (its
//! own process, its own `CHALK_AGENT_HOME`) and lets the **real OpenCode** be the coding engine.
//! The only invented parts are
//!
//! * the upstream LLM provider (`mock_model::MockModel`, an OpenAI-compatible scripted server the
//!   Chalk server's metered proxy forwards to), and
//! * a transparent recording **wire tap** between the agent and the server (a plain HTTP
//!   forwarder, `PUBLIC_URL` of the server points at it) so a test can say what the agent really
//!   sent and received: the task token, the model alias, and that the provider key never came back.
#![allow(dead_code)]

use crate::mock_model::MockModel;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Request, StatusCode};
use axum::response::Response;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

pub const OWNER: &str = "trignomtry";
/// The "provider key" the Chalk server holds for the upstream. It must never reach the agent side.
pub const PROVIDER_KEY: &str = "sk-e2e-provider-key-never-on-the-computer-7f3a9c";
/// What `routing.json` maps Chalk's `chalk-build-pro` alias to for Pro people.
pub const ROUTED_MODEL: &str = "mock-pro-coder";
pub const FREE_MODEL: &str = "mock-free-model";
/// What the server would use if no route named a model.
pub const SERVER_DEFAULT_MODEL: &str = "mock-server-default";
/// `routing.json` gives Build Pro a `tokenWeight` of 2.
pub const TOKEN_WEIGHT: u64 = 2;
/// The mock provider reports 11 + 7 tokens per call.
pub const MOCK_TOKENS_PER_CALL: u64 = 18;
pub const ALIAS: &str = "chalk-build-pro";
/// A secret that lives in `.env` of the test repositories. It must appear nowhere.
pub const ENV_SECRET: &str = "sk-live-ENV-SECRET-do-not-leak-4242";

// ───────────────────────────── prerequisites ─────────────────────────────

pub struct Prereqs {
    pub server_bin: PathBuf,
    pub agent_bin: PathBuf,
    pub opencode: PathBuf,
}

/// The binaries this test needs, or `None` (after saying so loudly) when they are not there.
pub fn prereqs() -> Option<Prereqs> {
    let skip = |why: String| -> Option<Prereqs> {
        eprintln!("SKIPPED (e2e_real_cloud): {why}");
        None
    };
    let Some(opencode) = std::env::var_os("CHALK_OPENCODE_BIN").filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return skip("set CHALK_OPENCODE_BIN to a real OpenCode 2.x binary".into());
    };
    if !opencode.exists() {
        return skip(format!("CHALK_OPENCODE_BIN={} does not exist", opencode.display()));
    }
    let server_bin = std::env::var_os("CHALK_SERVER_BIN")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/chalk"));
    let Ok(server_bin) = std::fs::canonicalize(&server_bin) else {
        return skip(format!(
            "the Chalk server binary {} is missing: run `cargo build --locked` in the repository root, or set CHALK_SERVER_BIN",
            server_bin.display()
        ));
    };
    Some(Prereqs { server_bin, agent_bin: PathBuf::from(env!("CARGO_BIN_EXE_chalk-agent")), opencode })
}

// ───────────────────────────── small helpers ─────────────────────────────

pub fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    l.local_addr().unwrap().port()
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("os randomness");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn tail_of(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Run the real `git` with the person's global configuration out of the way.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(out.status.success(), "git {args:?} failed in {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Chalk E2E",
            "-c",
            "user.email=e2e@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git is installed")
}

pub fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, content).unwrap();
}

pub fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap_or_else(|e| panic!("reading {rel} in {}: {e}", dir.display()))
}

/// A git repository named `name` under `parent`, committed on `main`, with `files` tracked and
/// `.env` (holding [`ENV_SECRET`]) ignored, the way a real project keeps its secrets.
pub fn make_repo(parent: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    for (rel, content) in files {
        write(&path, rel, content);
    }
    write(&path, ".gitignore", ".env\ntarget/\nnode_modules/\n");
    write(&path, ".env", &format!("API_KEY={ENV_SECRET}\n"));
    // A distinct first commit per repository (discovery tells repositories apart by it).
    write(&path, ".seed", &format!("{name} {}\n", random_hex(6)));
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", &format!("initial commit of {name}")]);
    std::fs::canonicalize(&path).unwrap()
}

/// `kill -9 pid` / `kill pid`; false when the process was already gone.
pub fn signal(pid: u32, sig: i32) -> bool {
    // SAFETY: plain kill(2) with a pid we started or discovered under our own agent.
    unsafe { libc::kill(pid as i32, sig) == 0 }
}

pub fn process_alive(pid: u32) -> bool {
    signal(pid, 0)
}

/// Every descendant of `root` (children, grandchildren, ...), from one `ps`.
pub fn descendants(root: u32) -> Vec<u32> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().ok();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let mut kids: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace().filter_map(|x| x.parse::<u32>().ok());
        if let (Some(pid), Some(ppid)) = (it.next(), it.next()) {
            kids.entry(ppid).or_default().push(pid);
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        for k in kids.get(&p).cloned().unwrap_or_default() {
            out.push(k);
            stack.push(k);
        }
    }
    out
}

/// Poll `f` every 250 ms until it returns `Some`, or panic with `what` after `timeout`.
pub async fn eventually<T, F: FnMut() -> Option<T>>(what: &str, timeout: Duration, mut f: F) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        if Instant::now() >= deadline {
            panic!("timed out after {timeout:?} waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

// ───────────────────────────── the wire tap ─────────────────────────────

const KEEP_BODY: usize = 4 * 1024 * 1024;

/// One request/response pair that crossed the tap.
pub struct Exchange {
    pub n: u64,
    pub started: Instant,
    pub method: String,
    /// Path and query.
    pub path: String,
    pub req_headers: BTreeMap<String, String>,
    pub req_body: Vec<u8>,
    status: Mutex<Option<u16>>,
    resp_body: Mutex<Vec<u8>>,
    finished: Mutex<Option<Instant>>,
    errored: AtomicBool,
}

impl Exchange {
    pub fn bearer(&self) -> Option<String> {
        self.req_headers.get("authorization").map(|v| v.trim_start_matches("Bearer ").trim().to_string())
    }
    pub fn req_json(&self) -> Value {
        serde_json::from_slice(&self.req_body).unwrap_or(Value::Null)
    }
    pub fn status(&self) -> Option<u16> {
        *self.status.lock().unwrap()
    }
    pub fn resp_text(&self) -> String {
        String::from_utf8_lossy(&self.resp_body.lock().unwrap()).to_string()
    }
    pub fn resp_json(&self) -> Value {
        serde_json::from_slice(&self.resp_body.lock().unwrap()).unwrap_or(Value::Null)
    }
    pub fn finished_at(&self) -> Option<Instant> {
        *self.finished.lock().unwrap()
    }
    pub fn is_done(&self) -> bool {
        self.finished_at().is_some()
    }
    /// The response ended with a transport error instead of a clean end.
    pub fn ended_badly(&self) -> bool {
        self.errored.load(Ordering::Relaxed)
    }
    fn finish(&self) {
        let mut f = self.finished.lock().unwrap();
        if f.is_none() {
            *f = Some(Instant::now());
        }
    }
}

struct TapState {
    target: u16,
    http: reqwest::Client,
    log: Mutex<Vec<Arc<Exchange>>>,
    counter: AtomicU64,
}

pub struct Tap {
    pub port: u16,
    state: Arc<TapState>,
    _stop: tokio::sync::oneshot::Sender<()>,
}

struct Tee {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    rec: Arc<Exchange>,
}

impl Stream for Tee {
    type Item = Result<Bytes, reqwest::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = self.inner.as_mut().poll_next(cx);
        match &polled {
            Poll::Ready(Some(Ok(b))) => {
                let mut body = self.rec.resp_body.lock().unwrap();
                if body.len() < KEEP_BODY {
                    body.extend_from_slice(b);
                }
            }
            Poll::Ready(Some(Err(_))) => {
                self.rec.errored.store(true, Ordering::Relaxed);
                self.rec.finish();
            }
            Poll::Ready(None) => self.rec.finish(),
            Poll::Pending => {}
        }
        polled
    }
}

impl Drop for Tee {
    fn drop(&mut self) {
        // Dropped before the end: the reader (the agent) hung up, or the connection broke.
        if !self.rec.is_done() {
            self.rec.errored.store(true, Ordering::Relaxed);
        }
        self.rec.finish();
    }
}

fn hop_by_hop(name: &str) -> bool {
    matches!(name, "host" | "connection" | "keep-alive" | "transfer-encoding" | "content-length" | "upgrade" | "te" | "trailer")
}

async fn forward(State(t): State<Arc<TapState>>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, 16 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return status_only(StatusCode::BAD_REQUEST),
    };
    let path = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let mut req_headers = BTreeMap::new();
    for (k, v) in parts.headers.iter() {
        req_headers.insert(k.as_str().to_lowercase(), v.to_str().unwrap_or("").to_string());
    }
    let rec = Arc::new(Exchange {
        n: t.counter.fetch_add(1, Ordering::SeqCst) + 1,
        started: Instant::now(),
        method: parts.method.to_string(),
        path: path.clone(),
        req_headers,
        req_body: body.to_vec(),
        status: Mutex::new(None),
        resp_body: Mutex::new(Vec::new()),
        finished: Mutex::new(None),
        errored: AtomicBool::new(false),
    });
    t.log.lock().unwrap().push(rec.clone());
    let url = format!("http://127.0.0.1:{}{}", t.target, path);
    let mut rb = t.http.request(parts.method.clone(), url);
    for (k, v) in parts.headers.iter() {
        if !hop_by_hop(k.as_str()) {
            rb = rb.header(k, v);
        }
    }
    let resp = match rb.body(body).send().await {
        Ok(r) => r,
        Err(_) => {
            rec.errored.store(true, Ordering::Relaxed);
            rec.finish();
            return status_only(StatusCode::BAD_GATEWAY);
        }
    };
    *rec.status.lock().unwrap() = Some(resp.status().as_u16());
    let mut out = Response::builder().status(resp.status());
    for (k, v) in resp.headers().iter() {
        if hop_by_hop(k.as_str()) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (HeaderName::from_bytes(k.as_str().as_bytes()), HeaderValue::from_bytes(v.as_bytes())) {
            out = out.header(name, val);
        }
    }
    let tee = Tee { inner: Box::pin(resp.bytes_stream()), rec };
    out.body(Body::from_stream(tee)).unwrap_or_else(|_| status_only(StatusCode::BAD_GATEWAY))
}

fn status_only(code: StatusCode) -> Response {
    Response::builder().status(code).body(Body::empty()).unwrap()
}

impl Tap {
    /// Listens on a fresh loopback port and forwards everything to `127.0.0.1:target`.
    pub async fn start(target: u16) -> Tap {
        let state = Arc::new(TapState {
            target,
            http: reqwest::Client::builder().no_proxy().build().expect("tap client"),
            log: Mutex::new(Vec::new()),
            counter: AtomicU64::new(0),
        });
        let app = Router::new().fallback(forward).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the tap");
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
        });
        Tap { port, state, _stop: stop }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn all(&self) -> Vec<Arc<Exchange>> {
        self.state.log.lock().unwrap().clone()
    }

    /// Exchanges whose path starts with `prefix`.
    pub fn with_prefix(&self, prefix: &str) -> Vec<Arc<Exchange>> {
        self.all().into_iter().filter(|e| e.path.starts_with(prefix)).collect()
    }

    /// The model calls of the agent (what OpenCode sent to Chalk's proxy).
    pub fn llm_calls(&self) -> Vec<Arc<Exchange>> {
        self.with_prefix("/api/agent/llm/v1/chat/completions")
    }

    /// The `start_task` command the server delivered for `task_id` (as the agent received it).
    pub fn start_command(&self, task_id: &str) -> Option<Value> {
        for e in self.with_prefix("/api/agent/commands") {
            let v = e.resp_json();
            for c in v["commands"].as_array().cloned().unwrap_or_default() {
                if c["command"]["type"] == "start_task" && c["command"]["taskId"] == task_id {
                    return Some(c);
                }
            }
        }
        None
    }

    /// Every byte the agent received from the server.
    pub fn everything_the_agent_received(&self) -> String {
        self.all().iter().map(|e| e.resp_text()).collect::<Vec<_>>().join("\n")
    }
}

// ───────────────────────────── the Chalk server ─────────────────────────────

pub struct Server {
    child: Child,
    pub port: u16,
    pub url: String,
    pub data: PathBuf,
    pub log: PathBuf,
}

/// `chalk.json` in the server's own format: accounts that have completed a sign-in, and live
/// sessions for them. This is the data the server itself writes when someone signs in.
fn seed_accounts(path: &Path, users: &[(&str, &str)]) {
    let now = now_unix();
    let mut u = serde_json::Map::new();
    let mut s = serde_json::Map::new();
    for (name, sid) in users {
        u.insert(
            (*name).into(),
            json!({ "username": name, "display_name": name, "vortice_sub": format!("sub-{name}"), "created_at": now, "last_login": now }),
        );
        s.insert((*sid).into(), json!({ "username": name, "expires_at": now + 86_400 }));
    }
    let db = json!({ "users": u, "sessions": s, "auth_version": 2 });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec_pretty(&db).unwrap()).unwrap();
}

impl Server {
    pub async fn start(p: &Prereqs, root: &Path, port: u16, public_url: &str, upstream_url: &str, users: &[(&str, &str)]) -> Server {
        let data = root.join("server-data");
        std::fs::create_dir_all(&data).unwrap();
        seed_accounts(&data.join("chalk.json"), users);
        // Build Pro's model route, in the server's own routing file: Pro people get a named model
        // and a quota weight, free people a different model. Everything else keeps its default.
        std::fs::write(
            data.join("routing.json"),
            serde_json::to_vec_pretty(&json!({
                "routes": { "buildPro": {
                    "pro":  { "model": ROUTED_MODEL, "maxTokens": 2048, "tokenWeight": TOKEN_WEIGHT },
                    "free": { "model": FREE_MODEL }
                } }
            }))
            .unwrap(),
        )
        .unwrap();
        let log = root.join("server.log");
        let logf = std::fs::File::create(&log).unwrap();
        let mut cmd = Command::new(&p.server_bin);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", root.join("server-home"))
            .env("PORT", port.to_string())
            .env("BIND", "127.0.0.1")
            .env("PUBLIC_URL", public_url)
            .env("CHALK_DATA", data.join("chalk.json"))
            .env("MISTRALRS_MODELS", root.join("server-models"))
            // The model the server's metered proxy talks to: the scripted mock, with a key that
            // only the server knows.
            .env("OPENCODE_URL", upstream_url)
            .env("OPENCODE_API_KEY", PROVIDER_KEY)
            .env("OPENCODE_MODEL", SERVER_DEFAULT_MODEL)
            // No Playwright bridge to wait for at start-up (the existing "external bridge" switch).
            .env("CHALK_BROWSER_URL", "http://127.0.0.1:1")
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(logf.try_clone().unwrap())
            .stderr(logf);
        std::fs::create_dir_all(root.join("server-home")).unwrap();
        let child = cmd.spawn().unwrap_or_else(|e| panic!("could not start {}: {e}", p.server_bin.display()));
        let mut server = Server { child, port, url: format!("http://127.0.0.1:{port}"), data, log };
        let probe = reqwest::Client::builder().no_proxy().build().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(Some(status)) = server.child.try_wait() {
                panic!("the Chalk server exited at start-up ({status}):\n{}", tail_of(&server.log, 40));
            }
            if let Ok(r) = probe.get(format!("{}/api/buildpro/plan", server.url)).timeout(Duration::from_secs(2)).send().await {
                if r.status() == 401 {
                    break;
                }
            }
            if Instant::now() > deadline {
                panic!("the Chalk server did not start listening in 60 s:\n{}", tail_of(&server.log, 40));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        server
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ───────────────────────────── the client API ─────────────────────────────

pub struct Resp {
    pub status: u16,
    pub body: Value,
    pub text: String,
}

impl Resp {
    /// The `code` of an error body (`pro_required`, `agent_offline`, ...).
    pub fn code(&self) -> String {
        self.body["code"].as_str().unwrap_or("").to_string()
    }
    #[track_caller]
    pub fn ok(self) -> Value {
        assert!(self.status / 100 == 2, "expected success, got {}: {}", self.status, self.text);
        self.body
    }
    #[track_caller]
    pub fn expect(self, status: u16, code: &str) -> Resp {
        assert_eq!(self.status, status, "wanted {status} {code}, got {}: {}", self.status, self.text);
        if !code.is_empty() {
            assert_eq!(self.code(), code, "wanted code {code}: {}", self.text);
        }
        self
    }
}

/// A signed-in person talking to the server (session id as a Bearer token, as native clients do).
#[derive(Clone)]
pub struct Api {
    pub http: reqwest::Client,
    pub base: String,
    pub sid: String,
}

impl Api {
    pub fn new(base: &str, sid: &str) -> Api {
        Api { http: reqwest::Client::builder().no_proxy().build().unwrap(), base: base.to_string(), sid: sid.to_string() }
    }

    pub async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Resp {
        let mut rb = self.http.request(method, format!("{}{}", self.base, path)).timeout(Duration::from_secs(30));
        if !self.sid.is_empty() {
            rb = rb.bearer_auth(&self.sid);
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap_or_else(|e| panic!("request to {path} failed: {e}"));
        let status = r.status().as_u16();
        let text = r.text().await.unwrap_or_default();
        Resp { status, body: serde_json::from_str(&text).unwrap_or(Value::Null), text }
    }
    pub async fn get(&self, path: &str) -> Resp {
        self.send(reqwest::Method::GET, path, None).await
    }
    pub async fn post(&self, path: &str, body: Value) -> Resp {
        self.send(reqwest::Method::POST, path, Some(body)).await
    }
    pub async fn post_empty(&self, path: &str) -> Resp {
        self.send(reqwest::Method::POST, path, None).await
    }
    pub async fn delete(&self, path: &str) -> Resp {
        self.send(reqwest::Method::DELETE, path, None).await
    }

    /// The Build Pro overview.
    pub async fn overview(&self) -> Value {
        self.get("/api/buildpro").await.ok()
    }

    pub async fn task(&self, id: &str) -> Value {
        self.get(&format!("/api/buildpro/tasks/{id}")).await.ok()["task"].clone()
    }

    /// Polls a task until `pred` holds; panics (with the task and its events) after `timeout`.
    pub async fn wait_task(&self, id: &str, what: &str, timeout: Duration, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let t = self.task(id).await;
            if pred(&t) {
                return t;
            }
            if Instant::now() >= deadline {
                let events = self.events_replay(id).await;
                panic!(
                    "timed out after {timeout:?} waiting for task {id}: {what}\nlast task state:\n{}\nevents:\n{}",
                    serde_json::to_string_pretty(&t).unwrap(),
                    events.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("\n")
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// The whole stored event stream of a task (the stream is replayed and, if the task is final,
    /// closed; for a live task this returns what exists now).
    pub async fn events_replay(&self, id: &str) -> Vec<Value> {
        let mut out = Vec::new();
        let r = self
            .http
            .get(format!("{}/api/buildpro/tasks/{id}/events?offset=0", self.base))
            .bearer_auth(&self.sid)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        let Ok(r) = r else { return out };
        let mut stream = r.bytes_stream();
        let mut buf = String::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Ok(Some(chunk)) = tokio::time::timeout_at(deadline.into(), stream.next()).await {
            let Ok(chunk) = chunk else { break };
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(i) = buf.find('\n') {
                let line: String = buf.drain(..=i).collect();
                if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                    let resume = v["type"] == "resume";
                    out.push(v);
                    if resume {
                        return out; // the replay is complete; do not wait for the live part
                    }
                }
            }
        }
        out
    }
}

// ───────────────────────────── following a task's event stream live ─────────────────────────────

pub fn etype(line: &Value) -> String {
    line["event"]["type"].as_str().or_else(|| line["type"].as_str()).unwrap_or("").to_string()
}

pub struct Follower {
    pub lines: Arc<Mutex<Vec<(Instant, Value)>>>,
    pub closed: Arc<AtomicBool>,
    pub connect_error: Arc<Mutex<Option<String>>>,
}

impl Follower {
    /// Opens `/events?offset=<offset>` and keeps reading until the server closes it.
    pub fn start(api: &Api, task_id: &str, offset: usize) -> Follower {
        let f = Follower { lines: Default::default(), closed: Default::default(), connect_error: Default::default() };
        let (lines, closed, err) = (f.lines.clone(), f.closed.clone(), f.connect_error.clone());
        let (http, url, sid) = (api.http.clone(), format!("{}/api/buildpro/tasks/{task_id}/events?offset={offset}", api.base), api.sid.clone());
        tokio::spawn(async move {
            let r = match http.get(url).bearer_auth(sid).send().await {
                Ok(r) if r.status().is_success() => r,
                Ok(r) => {
                    *err.lock().unwrap() = Some(format!("HTTP {}", r.status()));
                    closed.store(true, Ordering::SeqCst);
                    return;
                }
                Err(e) => {
                    *err.lock().unwrap() = Some(e.to_string());
                    closed.store(true, Ordering::SeqCst);
                    return;
                }
            };
            let mut stream = r.bytes_stream();
            let mut buf = String::new();
            while let Some(Ok(chunk)) = stream.next().await {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(i) = buf.find('\n') {
                    let line: String = buf.drain(..=i).collect();
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                        lines.lock().unwrap().push((Instant::now(), v));
                    }
                }
            }
            closed.store(true, Ordering::SeqCst);
        });
        f
    }

    pub fn snapshot(&self) -> Vec<Value> {
        self.lines.lock().unwrap().iter().map(|(_, v)| v.clone()).collect()
    }

    pub fn dump(&self) -> String {
        self.snapshot().iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n")
    }

    pub fn first(&self, pred: impl Fn(&Value) -> bool) -> Option<(Instant, Value)> {
        self.lines.lock().unwrap().iter().find(|(_, v)| pred(v)).cloned()
    }

    pub async fn wait_for(&self, what: &str, timeout: Duration, pred: impl Fn(&Value) -> bool) -> (Instant, Value) {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(x) = self.first(&pred) {
                return x;
            }
            if Instant::now() >= deadline {
                panic!("timed out after {timeout:?} waiting for event: {what}\nevents so far:\n{}", self.dump());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn wait_closed(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.closed.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                panic!("the event stream did not close within {timeout:?}\n{}", self.dump());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

// ───────────────────────────── the desktop agent ─────────────────────────────

pub struct Agent {
    pub home: PathBuf,
    user_home: PathBuf,
    bin: PathBuf,
    opencode: PathBuf,
    child: Option<Child>,
    pub stderr_log: PathBuf,
    orphans: Vec<u32>,
}

impl Agent {
    pub fn new(p: &Prereqs, root: &Path, name: &str) -> Agent {
        let user_home = root.join(format!("{name}-user-home"));
        std::fs::create_dir_all(&user_home).unwrap();
        Agent {
            home: root.join(format!("{name}-agent-home")),
            user_home,
            bin: p.agent_bin.clone(),
            opencode: p.opencode.clone(),
            child: None,
            stderr_log: root.join(format!("{name}-agent.stderr")),
            orphans: Vec::new(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.user_home)
            .env("CHALK_AGENT_HOME", &self.home)
            .env("CHALK_OPENCODE_BIN", &self.opencode)
            .args(args)
            .stdin(Stdio::null());
        c
    }

    /// Runs one `chalk-agent` command to completion: (exit code, stdout, stderr).
    pub fn cli(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.command(args).output().expect("chalk-agent runs");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    }

    /// Starts `chalk-agent run` in its own process group.
    pub fn run(&mut self) {
        assert!(self.child.is_none() || self.exit_code().is_some(), "the agent is already running");
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&self.stderr_log).unwrap();
        let mut c = self.command(&["run"]);
        c.stdout(log.try_clone().unwrap()).stderr(log).process_group(0);
        self.child = Some(c.spawn().expect("chalk-agent run starts"));
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    /// `Some(code)` once the process has exited (a signal is reported as 128 + signal).
    pub fn exit_code(&mut self) -> Option<i32> {
        use std::os::unix::process::ExitStatusExt;
        let st = self.child.as_mut()?.try_wait().ok()??;
        Some(st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0)))
    }

    pub async fn wait_exit(&mut self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(c) = self.exit_code() {
                return Some(c);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Simulates the computer crashing or the process being killed: SIGKILL, no clean shutdown.
    /// The coding engine it started is orphaned; remember it so the test can clean up.
    pub fn kill9(&mut self) {
        if let Some(pid) = self.pid() {
            self.orphans.extend(descendants(pid));
            signal(pid, libc::SIGKILL);
            if let Some(c) = self.child.as_mut() {
                let _ = c.wait();
            }
        }
    }

    /// A normal stop (SIGTERM), as a service manager or Ctrl-C would do.
    pub async fn stop(&mut self) -> Option<i32> {
        if let Some(pid) = self.pid() {
            signal(pid, libc::SIGTERM);
        }
        self.wait_exit(Duration::from_secs(40)).await
    }

    pub fn credentials(&self) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(self.home.join("credentials.json")).ok()?).ok()
    }

    pub fn status(&self) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(self.home.join("status.json")).ok()?).ok()
    }

    pub fn log_tail(&self, n: usize) -> String {
        tail_of(&self.home.join("logs/agent.log"), n)
    }

    /// Every file under the agent's own folder and the engine's home directory: what could leak a
    /// secret on the computer.
    pub fn all_text_under_home(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        // The agent's own folder and the home directory the coding engine runs with.
        let mut stack = vec![self.home.clone(), self.user_home.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
                if md.is_dir() {
                    stack.push(p);
                } else if md.is_file() && md.len() < 64 * 1024 * 1024 {
                    out.push((p.clone(), std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        out
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Some(pid) = self.pid() {
            let kids = descendants(pid);
            if self.exit_code().is_none() {
                signal(pid, libc::SIGKILL);
            }
            for k in kids {
                signal(k, libc::SIGKILL);
            }
            if let Some(c) = self.child.as_mut() {
                let _ = c.wait();
            }
        }
        for k in std::mem::take(&mut self.orphans) {
            signal(k, libc::SIGKILL);
        }
    }
}

// ───────────────────────────── the whole world ─────────────────────────────

pub struct World {
    // Fields drop in this order: the processes first, the scratch directory last.
    pub agent: Agent,
    pub server: Server,
    pub tap: Tap,
    pub upstream: MockModel,
    pub root: PathBuf,
    pub owner: Api,
    pub ada: Api,
    pub bob: Api,
    /// The folder the person authorises for project discovery.
    pub workspace: PathBuf,
    pub device_id: String,
    pub tmp: tempfile::TempDir,
}

impl World {
    /// The real server (nobody is Pro yet but the owner), the mock upstream and the tap.
    pub async fn start(p: &Prereqs) -> World {
        let tmp = tempfile::Builder::new().prefix("chalk-e2e-").tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let upstream = MockModel::start().await;
        let port = free_port();
        let tap = Tap::start(port).await;
        let (owner_sid, ada_sid, bob_sid) = (random_hex(24), random_hex(24), random_hex(24));
        let server = Server::start(
            p,
            &root,
            port,
            &tap.url(),
            &format!("http://127.0.0.1:{}", upstream.addr.port()),
            &[(OWNER, &owner_sid), ("ada", &ada_sid), ("bob", &bob_sid)],
        )
        .await;
        let base = server.url.clone();
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let agent = Agent::new(p, &root, "laptop");
        World {
            tmp,
            root,
            upstream,
            tap,
            server,
            owner: Api::new(&base, &owner_sid),
            ada: Api::new(&base, &ada_sid),
            bob: Api::new(&base, &bob_sid),
            workspace,
            agent,
            device_id: String::new(),
        }
    }

    /// The owner invites `ada` (the real admin API).
    pub async fn invite_ada(&self) {
        let r = self.owner.post("/api/admin/pro/invite", json!({ "username": "ada", "note": "e2e" })).await;
        assert!(r.status / 100 == 2, "invite failed: {} {}", r.status, r.text);
    }

    /// Pairs the real agent with `ada`'s account through the exact command the server hands out,
    /// authorises the workspace, starts the agent and waits until the server sees it.
    pub async fn pair_and_start_agent(&mut self) -> Value {
        let pair = self.ada.post_empty("/api/buildpro/devices/pair").await.ok();
        let command = pair["command"].as_str().expect("a shell line").to_string();
        let mut words: Vec<&str> = command.split_whitespace().collect();
        assert_eq!(words.remove(0), "chalk-agent", "the command starts with the program name: {command}");
        words.extend(["--name", "Test Laptop"]);
        let (code, out, err) = self.agent.cli(&words);
        assert_eq!(code, 0, "`chalk-agent pair` failed: {out}\n{err}");
        let ws = self.workspace.display().to_string();
        let (code, out, err) = self.agent.cli(&["roots", "add", &ws]);
        assert_eq!(code, 0, "`chalk-agent roots add` failed: {out}\n{err}");
        self.agent.run();
        let ada = self.ada.clone();
        let device = loop_until("the device to show up online", Duration::from_secs(40), || async {
            let o = ada.overview().await;
            let d = o["devices"].as_array().and_then(|a| a.first().cloned())?;
            (d["online"] == true && o["agent"]["state"] == "online" && !d["engines"].as_array()?.is_empty()).then_some(d)
        })
        .await;
        self.device_id = device["id"].as_str().unwrap().to_string();
        device
    }

    /// Asks the agent (through the server) to scan its authorised folders and connects the
    /// repository called `name`, the way a phone would. Returns the project as the client sees it.
    pub async fn discover_and_connect(&self, name: &str) -> Value {
        let before = self.ada.overview().await["serverNow"].as_i64().unwrap();
        self.ada.post_empty(&format!("/api/buildpro/devices/{}/discover", self.device_id)).await.expect(202, "");
        let ada = self.ada.clone();
        let path = format!("/api/buildpro/devices/{}/candidates", self.device_id);
        let cand = loop_until(&format!("the scan to find {name}"), Duration::from_secs(30), || async {
            let c = ada.get(&path).await.ok();
            if c["at"].as_i64()? < before {
                return None;
            }
            c["candidates"].as_array()?.iter().find(|x| x["name"] == name).cloned()
        })
        .await;
        let id = cand["candidateId"].as_str().unwrap().to_string();
        self.ada.post(&format!("/api/buildpro/devices/{}/connect", self.device_id), json!({ "candidateId": id })).await.expect(202, "");
        let ada = self.ada.clone();
        loop_until(&format!("project {name} to be connected"), Duration::from_secs(30), || async {
            ada.get("/api/buildpro/projects").await.ok()["projects"].as_array()?.iter().find(|p| p["name"] == name).cloned()
        })
        .await
    }

    pub async fn project(&self, name: &str) -> Value {
        self.ada.get("/api/buildpro/projects").await.ok()["projects"]
            .as_array()
            .and_then(|a| a.iter().find(|p| p["name"] == name).cloned())
            .unwrap_or_else(|| panic!("no project {name}"))
    }

    /// The server's own stored record of a task (`<data>/buildpro/tasks/<id>.json`, written through
    /// before each change is visible). Readable even while the person is suspended and the client
    /// API refuses them, which is what makes the cut-off observable from outside.
    pub fn stored_task(&self, id: &str) -> Value {
        let path = self.server.data.join("buildpro/tasks").join(format!("{id}.json"));
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_default()).unwrap_or(Value::Null)
    }

    /// A meter's `used` from the overview's Build Pro usage.
    pub async fn meter(&self, id: &str) -> u64 {
        let o = self.ada.overview().await;
        o["usage"].as_array().and_then(|a| a.iter().find(|m| m["id"] == id)).map(|m| m["used"].as_u64().unwrap_or(0)).unwrap_or_else(|| {
            panic!("no meter {id} in {}", o["usage"])
        })
    }

    /// What went wrong, for a failing test: the tails of the server and agent logs.
    pub fn diagnostics(&mut self) -> String {
        format!(
            "---- server log (tail) ----\n{}\n---- agent log (tail) ----\n{}\n---- agent stderr (tail) ----\n{}\n---- agent status ----\n{}\n---- upstream requests: {} ({} with tools); agent/server exchanges: {} ----",
            tail_of(&self.server.log, 60),
            self.agent.log_tail(60),
            tail_of(&self.agent.stderr_log, 20),
            self.agent.status().map(|v| v.to_string()).unwrap_or_default(),
            self.upstream.requests().len(),
            self.upstream.turn_requests().len(),
            self.tap.all().len(),
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let d = self.diagnostics();
            eprintln!("\n===== e2e diagnostics (workdir {}) =====\n{d}", self.root.display());
            if std::env::var_os("CHALK_E2E_KEEP").is_some() {
                // Leave the temporary directory for inspection.
                let keep = self.root.clone();
                std::mem::forget(std::mem::replace(&mut self.tmp, tempfile::tempdir().unwrap()));
                eprintln!("kept {}", keep.display());
            }
        }
    }
}

/// Polls an async condition every 250 ms until it yields `Some`.
pub async fn loop_until<T, Fut: std::future::Future<Output = Option<T>>>(what: &str, timeout: Duration, mut f: impl FnMut() -> Fut) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f().await {
            return v;
        }
        if Instant::now() >= deadline {
            panic!("timed out after {timeout:?} waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
