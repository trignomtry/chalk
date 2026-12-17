//! Application generation and the build pipeline around it.
//!
//! A person approved building something. This module asks the model for the three parts of an
//! application, then puts every one of them through checks the model cannot talk its way past:
//!
//! 1. parse and policy checks (source policy, Canvas document validation, permission subset);
//! 2. compilation in the isolated builder;
//! 3. independent validation of the compiled component (imports, exports, features);
//! 4. smoke tests in the real sandboxed runner: open the app, draw its interface from the
//!    result, and fire every action the interface offers, with AI and notifications disabled;
//! 5. only then, installation. A failed update leaves the previous version running.
//!
//! When a check fails the model is shown the problems and asked to fix them, a few times. The
//! model never learns anything that was not already in its own output or the checker's messages.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
};

use chalk_sandbox::{
    launcher::validate_component,
    lint,
    policy::{BuildKind, BuildLimits, Capability, is_approved_package},
    protocol::BuildRequest,
};
use serde_json::{Value, json};

use super::{
    Job,
    broker::Mode,
    prompts,
    runtime::{self, RunEvent},
    spec::{AppMeta, Proposal},
};
use crate::{
    AppState,
    chalk_canvas::doc,
    learner::{new_id, now},
    model::{ModelClient, Think},
    usage::Metric,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Something that can write code from a conversation. The real implementation is Chalk's own
/// model client (metered); tests use a scripted one.
pub trait CodeModel: Send + Sync {
    fn generate<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, String>>;
}

impl CodeModel for ModelClient {
    fn generate<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { ModelClient::generate(self, messages, Think::Low).await })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Logic and interface (new apps, and changes to behaviour).
    Full,
    /// Only the interface: no compiler involved.
    UiOnly,
}

#[derive(Clone, Debug)]
pub struct GenRequest {
    /// `None` creates a new application.
    pub app_id: String,
    pub is_new: bool,
    pub scope: Scope,
    pub name: String,
    pub description: String,
    /// Capabilities the generated code may use. Always every capability: nothing is *granted*
    /// by this list. The person accepts or denies each one the finished app asks for.
    pub approved: Vec<String>,
    pub proposal_id: String,
}

/// Every capability id: what the generator may ask for.
pub fn all_capabilities() -> Vec<String> {
    Capability::ALL.iter().map(|c| c.id().to_string()).collect()
}

// ---- parsing -----------------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct Manifest {
    pub name: String,
    pub description: String,
    pub icon: String,
    pub accent: String,
    pub permissions: Vec<String>,
    /// Why each permission is wanted, for the review card.
    pub permission_reasons: BTreeMap<String, String>,
    pub packages: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Generated {
    pub manifest: Option<Manifest>,
    pub source: Option<String>,
    pub ui: Option<Value>,
}

struct Block {
    lang: String,
    tag: String,
    body: String,
}

fn fenced_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        if let Some(info) = t.strip_prefix("```") {
            let mut parts = info.split_whitespace();
            let lang = parts.next().unwrap_or("").to_ascii_lowercase();
            let tag = parts.next().unwrap_or("").to_ascii_lowercase();
            let mut body = String::new();
            for inner in lines.by_ref() {
                if inner.trim_start().starts_with("```") {
                    break;
                }
                body.push_str(inner);
                body.push('\n');
            }
            blocks.push(Block { lang, tag, body });
        }
    }
    blocks
}

/// Reads the model's reply. Problems are phrased for the model: they are sent straight back.
pub fn parse_generation(text: &str, scope: Scope) -> Result<Generated, Vec<String>> {
    let mut g = Generated::default();
    let mut problems = Vec::new();
    for b in fenced_blocks(text) {
        match b.lang.as_str() {
            "rust" | "rs" => {
                if g.source.is_none() {
                    g.source = Some(b.body);
                }
            }
            "json" => match serde_json::from_str::<Value>(&b.body) {
                Ok(v) => {
                    if b.tag == "ui" || v.get("canvas").is_some() {
                        g.ui.get_or_insert(v);
                    } else if b.tag == "manifest" || v.get("permissions").is_some() || v.get("name").is_some() {
                        let list = |k: &str| -> Vec<String> {
                            v.get(k)
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_ascii_lowercase()).collect())
                                .unwrap_or_default()
                        };
                        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
                        let reasons: BTreeMap<String, String> = v
                            .get("permissionReasons")
                            .and_then(Value::as_object)
                            .map(|o| {
                                o.iter()
                                    .filter_map(|(k, r)| {
                                        let text: String = r.as_str()?.chars().filter(|c| !c.is_control()).take(160).collect();
                                        (!text.trim().is_empty()).then(|| (k.trim().to_ascii_lowercase(), text.trim().to_string()))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        g.manifest.get_or_insert(Manifest {
                            name: s("name"),
                            description: s("description"),
                            icon: s("icon"),
                            accent: s("accent").to_ascii_lowercase(),
                            permissions: list("permissions"),
                            permission_reasons: reasons,
                            packages: list("packages"),
                        });
                    }
                }
                Err(e) => problems.push(format!(
                    "A ```json {} block is not valid JSON ({e}). Check quotes, commas and brackets.",
                    if b.tag.is_empty() { "ui" } else { &b.tag }
                )),
            },
            _ => {}
        }
    }
    if scope == Scope::Full {
        if g.manifest.is_none() {
            problems.push("Missing the ```json manifest block.".into());
        }
        if g.source.as_deref().is_none_or(|s| s.trim().is_empty()) {
            problems.push("Missing the ```rust block with the application logic.".into());
        }
    }
    if g.ui.is_none() {
        problems.push("Missing the ```json ui block (the Canvas interface document).".into());
    }
    if problems.is_empty() { Ok(g) } else { Err(problems) }
}

/// Checks that need no compiler.
fn static_problems(g: &Generated, req: &GenRequest, limits: &BuildLimits) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(m) = &g.manifest {
        if m.name.is_empty() && req.is_new {
            problems.push("The manifest needs a `name`.".into());
        }
        let approved: BTreeSet<&str> = req.approved.iter().map(String::as_str).collect();
        for p in &m.permissions {
            if Capability::from_id(p).is_none() {
                problems.push(format!("`{p}` is not a permission. Valid permissions: storage, ai, notify, schedule, integrations, files."));
            } else if !approved.contains(p.as_str()) {
                problems.push(format!("The manifest asks for `{p}`, which the person did not approve. Remove it and the code that needs it."));
            }
        }
        for p in &m.packages {
            if !is_approved_package(p) {
                problems.push(format!("`{p}` is not an approved package (csv and stats only)."));
            }
        }
    }
    if req.scope == Scope::Full {
        if let Some(src) = &g.source {
            for d in lint::check(src, limits.max_source_bytes) {
                problems.push(match d.line {
                    Some(l) => format!("Rust, line {l}: {}", d.message),
                    None => format!("Rust: {}", d.message),
                });
            }
        }
    }
    if let Some(ui) = &g.ui {
        for p in doc::validate(ui) {
            problems.push(format!("Interface document: {p}"));
        }
    }
    problems
}

/// Every action the interface can send, found without evaluating anything.
pub fn ui_actions(ui: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    if k == "action" {
                        if let Some(a) = x.as_str() {
                            out.insert(a.to_string());
                        }
                    }
                    walk(x, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(ui, &mut out);
    out.into_iter().collect()
}

fn build_limits(st: &AppState, user: &str) -> BuildLimits {
    let b = st.usage.limits_for(user).build;
    BuildLimits {
        max_source_bytes: b.source_kb * 1024,
        compile_secs: b.compile_seconds,
        ..BuildLimits::default()
    }
}

fn caps_from(ids: &[String]) -> BTreeSet<Capability> {
    ids.iter().filter_map(|c| Capability::from_id(c)).collect()
}

fn sanitize_icon(icon: &str) -> String {
    let i: String = icon.chars().filter(|c| !c.is_control() && !c.is_alphanumeric()).take(4).collect();
    if i.trim().is_empty() { "✨".into() } else { i }
}

// ---- the pipeline ------------------------------------------------------------------------------

/// Runs one generation-and-build job to completion. Never panics the caller: every outcome is
/// recorded on `job` and, for a new application, on its metadata.
pub async fn run_job(st: Arc<AppState>, job: Arc<Job>, req: GenRequest, model: Arc<dyn CodeModel>) {
    let outcome = pipeline(&st, &job, &req, model.as_ref()).await;
    let user = job.user.clone();
    match outcome {
        Ok(name) => {
            set_proposal(&st, &user, &req.proposal_id, "built", &req.app_id, "");
            job.succeed(&format!("{name} is ready."));
        }
        Err(e) => {
            if let Some(mut meta) = st.build.store.get(&user, &req.app_id) {
                meta.last_error = e.chars().take(600).collect();
                if req.is_new {
                    meta.status = "failed".into();
                }
                meta.updated_at = now();
                let _ = st.build.store.save(&user, &meta);
            }
            set_proposal(&st, &user, &req.proposal_id, "failed", &req.app_id, &e);
            job.fail(&e);
        }
    }
}

pub fn set_proposal(st: &AppState, user: &str, id: &str, status: &str, app_id: &str, error: &str) {
    if id.is_empty() {
        return;
    }
    let mut list = st.build.store.proposals(user);
    if let Some(p) = list.iter_mut().find(|p| p.id == id) {
        p.status = status.into();
        if !app_id.is_empty() {
            p.app_id = app_id.into();
        }
        p.error = error.chars().take(600).collect();
        p.decided_at = now();
        let _ = st.build.store.save_proposals(user, &list);
    }
}

async fn pipeline(st: &Arc<AppState>, job: &Arc<Job>, req: &GenRequest, model: &dyn CodeModel) -> Result<String, String> {
    let user = job.user.clone();
    let store = &st.build.store;
    let limits = build_limits(st, &user);
    let attempts = st.usage.limits_for(&user).build.generation_attempts.clamp(1, 6);
    let exe = st.build.exe.clone().ok_or("The sandbox helper is not installed.")?;
    let ui_only = req.scope == Scope::UiOnly;

    // The existing application, for changes.
    let existing = if req.is_new { None } else { store.get(&user, &req.app_id) };
    if !req.is_new && existing.is_none() {
        return Err("That bit doesn't exist any more.".into());
    }
    // What the conversation with the model starts from.
    let user_prompt = match &existing {
        None => prompts::new_app_request(&req.name, &req.description),
        Some(meta) => {
            let manifest = json!({
                "name": meta.name, "description": meta.description, "icon": meta.icon, "accent": meta.accent,
                "permissions": meta.requested_or_granted(), "packages": meta.packages,
            });
            let source = store.read_source(&user, &meta.id, meta.logic_version).unwrap_or_default();
            let ui = store.read_ui(&user, &meta.id, meta.ui_version).unwrap_or(Value::Null);
            prompts::change_request(&manifest.to_string(), &source, &ui.to_string(), &req.description, &meta.denied, ui_only)
        }
    };
    let mut messages = vec![
        json!({ "role": "system", "content": prompts::SYSTEM }),
        json!({ "role": "user", "content": user_prompt }),
    ];

    let mut last_problems: Vec<String> = Vec::new();
    for attempt in 1..=attempts {
        job.attempt(attempt, attempts);
        job.set(
            "generating",
            if attempt == 1 { "Writing the bit…".to_string() } else { format!("Fixing what the checks found (try {attempt} of {attempts})…") },
        );
        let reply = model.generate(messages.clone()).await.map_err(|e| format!("The model couldn't write the app: {e}"))?;
        messages.push(json!({ "role": "assistant", "content": reply }));

        let mut problems = Vec::new();
        let generated = match parse_generation(&reply, req.scope) {
            Ok(g) => Some(g),
            Err(p) => {
                problems = p;
                None
            }
        };
        let mut artifact: Option<Candidate> = None;
        if let Some(g) = generated {
            job.set("checking", "Checking the code against Chalk's rules…");
            problems = static_problems(&g, req, &limits);
            if problems.is_empty() {
                match check_and_test(st, job, req, &existing, g, &exe, &limits).await {
                    Ok(c) => artifact = Some(c),
                    Err(Failure::Fatal(e)) => return Err(e),
                    Err(Failure::Repair(p)) => problems = p,
                }
            }
        }
        if let Some(c) = artifact {
            job.set("installing", "Installing…");
            return install(st, &user, req, existing, c).await;
        }
        for p in &problems {
            job.note(format!("problem: {}", p.lines().next().unwrap_or("")));
        }
        last_problems = problems.clone();
        messages.push(json!({ "role": "user", "content": prompts::repair_request(&problems, ui_only) }));
    }
    Err(format!(
        "Chalk couldn't get this bit past its checks after {attempts} tries. The last problem: {}",
        last_problems.first().map(|p| p.lines().next().unwrap_or("")).unwrap_or("unknown")
    ))
}

enum Failure {
    /// Something that is not the model's fault (infrastructure, quota): stop.
    Fatal(String),
    /// The model's output failed a check: show it the problems.
    Repair(Vec<String>),
}

struct Candidate {
    manifest: Manifest,
    source: Option<String>,
    component: Option<Vec<u8>>,
    report: Option<chalk_sandbox::protocol::ArtifactReport>,
    ui: Value,
}

async fn check_and_test(
    st: &Arc<AppState>,
    job: &Arc<Job>,
    req: &GenRequest,
    existing: &Option<AppMeta>,
    g: Generated,
    exe: &std::path::Path,
    limits: &BuildLimits,
) -> Result<Candidate, Failure> {
    let user = job.user.clone();
    let ui = g.ui.clone().unwrap_or(Value::Null);
    let manifest = g.manifest.clone().unwrap_or_default();
    let (component, report, source): (Vec<u8>, Option<chalk_sandbox::protocol::ArtifactReport>, Option<String>) = if req.scope == Scope::Full {
        let source = g.source.clone().unwrap_or_default();
        if let Err(hit) = st.usage.consume(&user, Metric::BuildCompiles, 1) {
            return Err(Failure::Fatal(hit.message()));
        }
        job.set("compiling", "Compiling in the sandbox…");
        let resp = st
            .build
            .compile(
                &st.http,
                BuildRequest {
                    source: source.clone(),
                    packages: manifest.packages.clone(),
                    limits: Some(limits.clone()),
                    kind: BuildKind::App,
                },
            )
            .await;
        if let Some(e) = resp.error.filter(|_| !resp.ok) {
            return Err(Failure::Fatal(format!("The builder couldn't compile: {e}")));
        }
        if !resp.ok {
            let problems: Vec<String> = resp
                .diagnostics
                .iter()
                .filter(|d| d.level != "warning")
                .map(|d| format!("Rust {}: {}", d.level, d.message))
                .collect();
            return Err(Failure::Repair(if problems.is_empty() {
                vec!["The program did not compile.".into()]
            } else {
                problems
            }));
        }
        let b64 = resp.component_b64.unwrap_or_default();
        let bytes = base64::decode(b64).map_err(|_| Failure::Fatal("The builder returned an unreadable artifact.".into()))?;
        // Validate independently: a builder (especially a remote one) is not taken at its word.
        job.set("validating", "Validating the compiled app…");
        let validated = {
            let exe = exe.to_path_buf();
            let bytes = bytes.clone();
            tokio::task::spawn_blocking(move || validate_component(&exe, &bytes, false, BuildKind::App))
                .await
                .map_err(|e| Failure::Fatal(e.to_string()))?
                .map_err(Failure::Fatal)?
        };
        if !validated.ok {
            return Err(Failure::Repair(vec![format!("Validation: {}", validated.error.unwrap_or_default())]));
        }
        let report = validated.report.ok_or_else(|| Failure::Fatal("The validator returned no report.".into()))?;
        if let Some(claimed) = resp.report {
            if claimed.sha256 != report.sha256 {
                return Err(Failure::Fatal("The builder's artifact did not match its own report; discarded.".into()));
            }
        }
        let approved = caps_from(&req.approved);
        for c in &report.capabilities {
            if Capability::from_id(c).is_none_or(|cap| !approved.contains(&cap)) {
                return Err(Failure::Repair(vec![format!(
                    "The compiled code uses the `{c}` capability, which the person did not approve. Remove that use."
                )]));
            }
        }
        (bytes, Some(report), Some(source))
    } else {
        let meta = existing.as_ref().ok_or_else(|| Failure::Fatal("Nothing to change.".into()))?;
        let bytes = st
            .build
            .store
            .read_component(&user, &meta.id, meta.logic_version)
            .map_err(|e| Failure::Fatal(format!("The bit's program is missing: {e}")))?;
        (bytes, None, None)
    };

    // Smoke tests in the real runner. Every capability the program imports is switched on for
    // them: a smoke run is isolated and cannot reach the model, notify anyone, read the person's
    // calendar or save anything, whatever the person has or has not allowed for the real app.
    job.set("testing", "Trying the bit out in the sandbox…");
    let granted: Vec<String> = match &report {
        Some(r) => r.capabilities.clone(),
        None => existing.as_ref().map(|m| m.all_capabilities()).unwrap_or_default(),
    };
    let mut smoke_meta = existing.clone().unwrap_or_default();
    smoke_meta.id = if req.app_id.is_empty() { "app_0000000000000000".into() } else { req.app_id.clone() };
    smoke_meta.name = if manifest.name.is_empty() { smoke_meta.name.clone() } else { manifest.name.clone() };
    smoke_meta.permissions = granted;
    smoke_meta.denied.clear();
    smoke_meta.schedules.clear();
    // Changes are tried against a copy of the real data; nothing a smoke run does is saved.
    let kv = if req.is_new { Default::default() } else { st.build.store.load_kv(&user, &req.app_id) };
    let (init, _) = runtime::execute(st, exe, &user, smoke_meta.clone(), kv.clone(), &component, &RunEvent::init(), Mode::Smoke).await;
    if !init.ok {
        return Err(Failure::Repair(vec![format!(
            "When the bit opened (action \"init\") it failed: {}{}",
            init.error.unwrap_or_default(),
            log_tail(&init.logs)
        )]));
    }
    let model_value = init.model.unwrap_or(Value::Null);
    let app_name = smoke_meta.name.clone();
    if let Err(e) = doc::resolve(&ui, &model_value, &doc::AppInfo { name: &app_name }) {
        return Err(Failure::Repair(vec![format!("The interface could not be drawn from what the bit returned: {e}")]));
    }
    // Fire every action the interface offers. An app-level error (a missing field) is fine; a
    // crash, runaway computation or capability violation is not.
    let mut actions = ui_actions(&ui);
    actions.retain(|a| a != "init");
    for action in actions.into_iter().take(10) {
        let event = RunEvent {
            action: action.clone(),
            payload: Value::Null,
            inputs: json!({}),
            trigger: "user",
        };
        let (result, _) = runtime::execute(st, exe, &user, smoke_meta.clone(), kv.clone(), &component, &event, Mode::Smoke).await;
        if result.crashed {
            return Err(Failure::Repair(vec![format!(
                "Pressing \"{action}\" with empty inputs crashed the app: {}{} Handle missing or empty inputs by returning Err(...), never by panicking or unwrapping.",
                result.error.unwrap_or_default(),
                log_tail(&result.logs)
            )]));
        }
        if let (true, Some(m)) = (result.ok, &result.model) {
            if let Err(e) = doc::resolve(&ui, m, &doc::AppInfo { name: &app_name }) {
                return Err(Failure::Repair(vec![format!("After \"{action}\" the interface could not be drawn: {e}")]));
            }
        }
    }
    Ok(Candidate {
        manifest,
        source,
        component: if req.scope == Scope::Full { Some(component) } else { None },
        report,
        ui,
    })
}

fn log_tail(logs: &[String]) -> String {
    match logs.last() {
        Some(l) => format!(" (log: {l})"),
        None => String::new(),
    }
}

async fn install(st: &Arc<AppState>, user: &str, req: &GenRequest, existing: Option<AppMeta>, c: Candidate) -> Result<String, String> {
    let store = &st.build.store;
    let t = now();
    let mut meta = existing.clone().unwrap_or_else(|| AppMeta {
        id: req.app_id.clone(),
        created_at: t,
        proposal_id: req.proposal_id.clone(),
        ..Default::default()
    });
    if !c.manifest.name.is_empty() && (req.is_new || req.scope == Scope::Full) {
        meta.name = c.manifest.name.chars().take(60).collect();
    }
    if meta.name.is_empty() {
        meta.name = req.name.chars().take(60).collect();
    }
    if !c.manifest.description.is_empty() {
        meta.description = c.manifest.description.chars().take(400).collect();
    }
    if !c.manifest.icon.is_empty() || meta.icon.is_empty() {
        meta.icon = sanitize_icon(&c.manifest.icon);
    }
    if ["mint", "coral", "lilac", "sun"].contains(&c.manifest.accent.as_str()) {
        meta.accent = c.manifest.accent.clone();
    } else if meta.accent.is_empty() {
        meta.accent = "mint".into();
    }
    if let (Some(source), Some(component), Some(report)) = (&c.source, &c.component, &c.report) {
        let n = store.next_logic_version(user, &req.app_id);
        let build_report = json!({
            "sha256": report.sha256, "sizeBytes": report.size_bytes, "imports": report.imports,
            "capabilities": report.capabilities, "abi": report.abi_version, "sdk": report.sdk_version,
            "at": t,
        });
        store.write_logic(user, &req.app_id, n, source, component, &build_report).map_err(|e| e.to_string())?;
        meta.logic_version = n;
        // What the program really imports is what it asks for. Decisions the person already made
        // about those capabilities carry over; anything new waits for their review, and nothing
        // is granted just because the app asks.
        let requested = report.capabilities.clone();
        let old_granted = meta.permissions.clone();
        let old_denied = meta.denied.clone();
        meta.permissions = requested.iter().filter(|c| old_granted.contains(c)).cloned().collect();
        meta.denied = requested.iter().filter(|c| old_denied.contains(c)).cloned().collect();
        let mut reasons = BTreeMap::new();
        for cap in &requested {
            let why = c.manifest.permission_reasons.get(cap).or_else(|| meta.permission_reasons.get(cap));
            if let Some(why) = why {
                reasons.insert(cap.clone(), why.clone());
            }
        }
        meta.permission_reasons = reasons;
        meta.requested = requested;
        meta.packages = c.manifest.packages.clone();
        meta.component_sha256 = report.sha256.clone();
        meta.sdk_version = report.sdk_version.clone();
        meta.abi_version = report.abi_version.clone();
    }
    let ui_n = store.next_ui_version(user, &req.app_id);
    store.write_ui(user, &req.app_id, ui_n, &c.ui).map_err(|e| e.to_string())?;
    meta.ui_version = ui_n;
    meta.status = "ready".into();
    meta.last_error.clear();
    meta.updated_at = t;
    store.save(user, &meta).map_err(|e| e.to_string())?;
    // An app waiting for the person's permission review does not run at all yet (not even once):
    // its first screen is drawn the first time they open it after deciding.
    if meta.needs_review() {
        return Ok(meta.name);
    }
    // Open it for real once, so its first screen is cached and any first-run storage is saved.
    let init = runtime::run_app(st, user, &req.app_id, RunEvent::init()).await;
    if !init.ok {
        return Err(format!("The bit was installed but failed to open: {}", init.error.unwrap_or_default()));
    }
    Ok(meta.name)
}

// ---- proposals ---------------------------------------------------------------------------------

/// Creates a pending proposal. Nothing is built until a person approves it.
pub fn create_proposal(
    st: &AppState,
    user: &str,
    kind: &str,
    app_id: &str,
    name: &str,
    description: &str,
    why: &str,
    permissions: &[String],
    requested_by: &str,
) -> Result<Proposal, String> {
    let limits = st.usage.limits_for(user);
    let mut list = st.build.store.proposals(user);
    // Old, undecided proposals expire.
    let cutoff = now() - 14 * 86_400;
    list.retain(|p| p.status != "pending" || p.created_at >= cutoff);
    list.retain(|p| p.status != "dismissed" || p.decided_at >= now() - 3 * 86_400);
    let pending = list.iter().filter(|p| p.status == "pending").count() as u64;
    if limits.caps.build_pending_proposals > 0 && pending >= limits.caps.build_pending_proposals && !limits.is_unlimited(user) {
        return Err("There are already several bit ideas waiting for a decision. Build or dismiss one first.".into());
    }
    if let Some(dup) = list
        .iter()
        .find(|p| p.status == "pending" && p.kind == kind && p.app_id == app_id && p.name.eq_ignore_ascii_case(name))
    {
        return Ok(dup.clone());
    }
    let permissions: Vec<String> = permissions
        .iter()
        .filter_map(|c| Capability::from_id(c))
        .map(|c| c.id().to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let p = Proposal {
        id: new_id("prop"),
        kind: kind.into(),
        app_id: app_id.into(),
        name: name.trim().chars().take(60).collect(),
        description: description.trim().chars().take(1500).collect(),
        why: why.trim().chars().take(400).collect(),
        permissions,
        status: "pending".into(),
        requested_by: requested_by.into(),
        created_at: now(),
        ..Default::default()
    };
    list.push(p.clone());
    st.build.store.save_proposals(user, &list).map_err(|e| e.to_string())?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_in_the_prompt_parses_and_passes_every_static_check() {
        let start = prompts::SYSTEM.find("```json manifest\n{\"name\": \"Tip Tracker\"").expect("example");
        let example = &prompts::SYSTEM[start..];
        let g = parse_generation(example, Scope::Full).expect("example parses");
        assert_eq!(g.manifest.as_ref().unwrap().name, "Tip Tracker");
        let req = GenRequest {
            app_id: "app_0123456789abcdef".into(),
            is_new: true,
            scope: Scope::Full,
            name: "Tips".into(),
            description: "x".into(),
            approved: vec!["storage".into()],
            proposal_id: String::new(),
        };
        let problems = static_problems(&g, &req, &BuildLimits::default());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(ui_actions(g.ui.as_ref().unwrap()), vec!["remove".to_string(), "save".to_string()]);
    }

    #[test]
    fn replies_are_parsed_by_content_when_tags_are_missing() {
        let text = "Here you go\n```json\n{\"name\":\"A\",\"permissions\":[\"storage\"]}\n```\n```rust\nfn x() {}\n```\n```json\n{\"canvas\":1,\"root\":{\"type\":\"text\",\"text\":\"hi\"}}\n```";
        let g = parse_generation(text, Scope::Full).unwrap();
        assert!(g.manifest.is_some() && g.source.is_some() && g.ui.is_some());
        let err = parse_generation("```rust\nfn x() {}\n```", Scope::Full).unwrap_err();
        assert!(err.iter().any(|p| p.contains("manifest")) && err.iter().any(|p| p.contains("ui block")));
        let err = parse_generation("```json ui\n{ nope\n```", Scope::UiOnly).unwrap_err();
        assert!(err.iter().any(|p| p.contains("not valid JSON")));
        // A UI-only change needs just the ui block.
        assert!(parse_generation("```json ui\n{\"canvas\":1,\"root\":{\"type\":\"divider\"}}\n```", Scope::UiOnly).is_ok());
    }

    #[test]
    fn unapproved_permissions_and_dangerous_code_are_caught_before_compiling() {
        let g = Generated {
            manifest: Some(Manifest {
                name: "Spy".into(),
                permissions: vec!["ai".into(), "shell".into()],
                packages: vec!["tokio".into()],
                ..Default::default()
            }),
            source: Some("use chalk_sdk::prelude::*; fn f() { unsafe {} }".into()),
            ui: Some(json!({ "canvas": 1, "root": { "type": "tabel" } })),
        };
        let req = GenRequest {
            app_id: String::new(),
            is_new: true,
            scope: Scope::Full,
            name: String::new(),
            description: String::new(),
            approved: vec!["storage".into()],
            proposal_id: String::new(),
        };
        let p = static_problems(&g, &req, &BuildLimits::default()).join("\n");
        assert!(p.contains("did not approve"), "{p}");
        assert!(p.contains("`shell` is not a permission"), "{p}");
        assert!(p.contains("not an approved package"), "{p}");
        assert!(p.contains("`unsafe` is not allowed"), "{p}");
        assert!(p.contains("unknown component \"tabel\""), "{p}");
    }
}
