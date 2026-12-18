mod agent;
mod auth;
mod browser;
mod browser_api;
mod build;
mod buildpro;
mod calendar_ics;
mod chalk_canvas;
mod computer;
#[allow(dead_code)]
mod instructure;
#[allow(dead_code)]
mod instructure_tools;
mod daily;
#[allow(dead_code)]
mod docs;
mod entitlements;
mod feed;
mod focus;
#[allow(dead_code)]
mod guides;
mod gentools;
mod heartbeat;
mod hotfile;
#[allow(dead_code)]
mod intent;
mod learner;
mod life_tools;
#[allow(dead_code)]
mod materials;
mod memory;
mod memstore;
mod model;
mod models;
#[allow(dead_code)]
mod organize;
mod pair;
mod push;
#[allow(dead_code)]
mod resources;
mod routing;
mod runtime;
#[allow(dead_code)]
mod scheduler;
mod store;
#[allow(dead_code)]
mod study;
#[allow(dead_code)]
mod today_live;
mod tools;
mod turn;
mod usage;
mod web;
#[allow(dead_code)]
mod worker;
#[allow(dead_code)]
mod workspace;

use std::{
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path as AxumPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    agent::AgentCtx,
    instructure::Canvas,
    learner::{
        CalendarEvent, ChatThread, FeedState, Goal, LearnerData, MemoryItem, Provenance,
        ReviewItem, StoredMessage, StudySession, Thread, TodayView, add_days, new_id, now,
        session_seconds, today_local,
    },
    model::ModelClient,
    workspace::Recommendation,
};

const INDEX_HTML: &str = include_str!("index.html");
const APP_JS: &str = include_str!("app.js");
const MEMORY_UI_JS: &str = include_str!("memory_ui.js");
const TODAY_LIVE_JS: &str = include_str!("today_live.js");
const STYLE_CSS: &str = include_str!("style.css");
const OVERLAYS_JS: &str = include_str!("overlays.js");
const OVERLAYS_CSS: &str = include_str!("overlays.css");
const CANVAS_JS: &str = include_str!("canvas.js");
const APPS_JS: &str = include_str!("apps.js");
const APPS_CSS: &str = include_str!("apps.css");
const PRO_JS: &str = include_str!("pro.js");
const BUILDPRO_JS: &str = include_str!("buildpro.js");
const BUILDPRO_CSS: &str = include_str!("buildpro.css");
const TOOLS_JS: &str = include_str!("tools.js");
const TOOLS_CSS: &str = include_str!("tools.css");
const FAVICON_SVG: &str = include_str!("favicon.svg");
const LOGO_MARK_SVG: &str = include_str!("logo-mark.svg");
const ICON_PNG: &[u8] = include_bytes!("icon.png");
const ICON_192_PNG: &[u8] = include_bytes!("icon-192.png");
const APPLE_TOUCH_PNG: &[u8] = include_bytes!("apple-touch-icon.png");

/// Static UI assets. With `CHALK_DEV_STATIC=<dir>` they are read from disk on every request
/// (edit-and-refresh without a rebuild); otherwise the copies compiled into the binary are served.
fn static_asset(name: &str, embedded: &'static str) -> String {
    if let Ok(dir) = env::var("CHALK_DEV_STATIC") {
        if let Ok(text) = std::fs::read_to_string(Path::new(&dir).join(name)) {
            return text;
        }
    }
    embedded.to_string()
}

/// The origin this server is opened at, and the one paired agents use for the Build Pro model
/// proxy: `PUBLIC_URL`, else the production origin (the same default as sign-in and the UI).
/// A local run sets `PUBLIC_URL` to its loopback address.
fn public_url() -> String {
    let configured = env::var("PUBLIC_URL").ok();
    resolve_public_url(configured.as_deref())
}

fn resolve_public_url(configured: Option<&str>) -> String {
    configured
        .map(str::trim)
        .map(|v| v.trim_end_matches('/'))
        .filter(|v| !v.is_empty())
        .unwrap_or("https://chalk.vortice.app")
        .to_string()
}

pub struct AppState {
    pub http: reqwest::Client,
    /// The server's default model client. Students can pick another Ollama model; use
    /// `model_for`. The engine can change at runtime (`set_provider`), so it sits behind a lock.
    pub model: RwLock<ModelClient>,
    /// The in-process mistral.rs engine. It is shared by every model client.
    pub inference: Arc<runtime::Inference>,
    pub installer: models::Installer,
    /// Commit this build was made from (set by `run-local.sh` / `chalk-service.sh`), shown in the UI.
    pub version: Option<String>,
    pub store: store::Store,
    pub learners: learner::LearnerStore,
    pub auth: auth::AuthConfig,
    pub limiter: auth::Limiter,
    /// Short-lived state/PKCE pairs for in-progress Vortice sign-ins.
    pub logins: auth::PendingLogins,
    /// Chat turns currently running (or just finished) on this server.
    pub turns: turn::Turns,
    /// Per-user Playwright browsers and browser sub-agents.
    pub browsers: Arc<browser::BrowserHub>,
    /// APNs device tokens for the native apps.
    pub push: push::Push,
    /// Short-lived one-time codes that finish native app sign-in.
    pub pairing: pair::Pairing,
    /// Per-person usage counters and the central limits (`data/limits.json`).
    pub usage: Arc<usage::UsageStore>,
    /// Chalk Build: small applications, compiled and run in isolation.
    pub build: Arc<build::BuildHub>,
    /// Who has Chalk Pro (invite-only) and the owner's audit log (`data/entitlements.json`).
    pub entitlements: Arc<entitlements::EntitlementStore>,
    /// Which model serves each operation for each tier (`data/routing.json`).
    pub routing: Arc<routing::Routing>,
    /// Build Pro (Chalk Pro): paired desktop agents, projects, tasks and the model proxy.
    pub buildpro: Arc<buildpro::BuildProHub>,
    /// Generated tools: capabilities Chalk creates for itself (data/tools).
    pub tool_hub: Arc<gentools::ToolHub>,
    /// Mac computer control: reviewed AppleScript queued to the signed-in Chalk for Mac app.
    pub computer: Arc<computer::ComputerHub>,
}

impl AppState {
    /// The current server-level model client (provider + default model).
    pub fn current_model(&self) -> ModelClient {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Like `model_for`, but every call made through the returned client is counted against
    /// `username`'s usage quota. Use this for anything done on a person's behalf. It routes as
    /// [`routing::Operation::Chat`]; pass the right operation to `model_for_operation` instead
    /// where the work is something else (memory, heartbeat, Today, browser, Build).
    pub fn model_for_user(&self, username: &str, selected: &str) -> ModelClient {
        self.model_for_operation(username, routing::Operation::Chat, selected)
    }

    /// The model client for `op` done on behalf of `username`: the server's model with the
    /// overrides `routing.json` names for this operation and the person's tier (Free/Pro), and a
    /// usage meter on the quota that belongs to the operation. `selected` is the person's saved
    /// model (Ollama only); a route that names a model wins over it.
    pub fn model_for_operation(
        &self,
        username: &str,
        op: routing::Operation,
        selected: &str,
    ) -> ModelClient {
        let tier = self.entitlements.tier_of(username);
        let route = self.routing.route(op, tier);
        routing::apply_route(&self.model_for(selected), &route, Some(&self.inference))
            .with_meter_for(self.usage.clone(), username, op.metric(), route.token_weight)
    }

    /// Like `model_for_operation`, from a route alias such as `chalk-build-pro`. `None` when the
    /// alias is unknown. The caller guards operations that need a feature (`Operation::feature`)
    /// with `entitlements::require_feature`.
    pub fn model_for_alias(
        &self,
        username: &str,
        alias: &str,
    ) -> Option<(routing::Operation, ModelClient)> {
        let tier = self.entitlements.tier_of(username);
        let table = self.routing.table();
        let (op, client) =
            routing::resolve_alias(&table, alias, tier, &self.model_for(""), Some(&self.inference))?;
        let weight = table.route(op, tier).token_weight;
        Some((op, client.with_meter_for(self.usage.clone(), username, op.metric(), weight)))
    }

    /// The context window of the model a route alias resolves to for `username`, when it is known.
    pub fn context_window_for_alias(&self, username: &str, alias: &str) -> Option<u32> {
        let tier = self.entitlements.tier_of(username);
        let table = self.routing.table();
        let (op, client) =
            routing::resolve_alias(&table, alias, tier, &self.model_for(""), Some(&self.inference))?;
        routing::context_window(&table.route(op, tier), &client)
    }

    /// The model a student chats with: their saved Ollama choice, else the server default.
    /// The in-process mistral.rs engine is server-wide, so its loaded model is used as-is.
    pub fn model_for(&self, selected: &str) -> ModelClient {
        let model = self.current_model();
        if model.provider == model::Provider::Ollama && !selected.trim().is_empty() {
            model.with_model(selected)
        } else {
            model
        }
    }

    /// Switch engines at runtime. The model is loaded (or downloaded) in the background.
    pub fn set_provider(&self, provider: model::Provider, model_id: Option<&str>) {
        // A switched-off local engine never starts, whoever asks: fall back to OpenCode Go.
        let provider = model::Provider::resolve(Some(provider));
        {
            let mut guard = self.model.write().unwrap_or_else(|e| e.into_inner());
            let mut next = guard.for_provider(provider);
            if matches!(
                provider,
                model::Provider::MistralRs | model::Provider::OpenCode
            ) && let Some(id) = model_id.filter(|m| !m.trim().is_empty())
            {
                next.model = id.trim().to_string();
            }
            if provider == model::Provider::MistralRs {
                next = next.with_engine(self.inference.clone());
            }
            *guard = next;
        }
        if provider == model::Provider::MistralRs {
            let id = self.current_model().model;
            self.inference.ensure_loaded(&id);
        } else {
            self.inference.unload();
        }
    }

    /// Change the model used by a server-wide engine (mistral.rs or OpenCode Go).
    pub fn select_server_model(&self, provider: model::Provider, id: &str) {
        self.set_provider(provider, Some(id));
    }
}

fn main() {
    // Point every Hugging Face download at ./models before any runtime thread exists. GGUFs
    // imported from Ollama live in ./models/ollama; downloads go to ./models/hub.
    let configured = env::var("MISTRALRS_MODELS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models"));
    let models_dir = if configured.is_absolute() {
        configured
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(configured)
    };
    // Safe here: this runs before the Tokio runtime starts, so nothing else reads the
    // environment concurrently.
    unsafe {
        env::set_var("HF_HOME", &models_dir);
        env::set_var("HF_HUB_CACHE", models_dir.join("hub"));
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start the Tokio runtime");
    runtime.block_on(run(models_dir));
}

async fn run(models_dir: PathBuf) {
    let port = env::var("PORT").unwrap_or_else(|_| "32786".into());
    let bind = env::var("BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let data_path = env::var("CHALK_DATA").unwrap_or_else(|_| "data/chalk.json".into());
    let learners_path = env::var("CHALK_LEARNERS").unwrap_or_else(|_| {
        Path::new(&data_path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("data"))
            .join("learners")
            .to_string_lossy()
            .into_owned()
    });

    let store = store::Store::open(&data_path).unwrap_or_else(|e| {
        eprintln!("Could not open data file {data_path}: {e}");
        std::process::exit(1);
    });
    let learners = learner::LearnerStore::open(&learners_path).unwrap_or_else(|e| {
        eprintln!("Could not open learner data directory {learners_path}: {e}");
        std::process::exit(1);
    });
    let push_path = Path::new(&data_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("data"))
        .join("push.json");
    let push = push::Push::open(push_path);
    let usage_dir = Path::new(&data_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("data"))
        .to_path_buf();
    let limits_path = env::var("CHALK_LIMITS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| usage_dir.join("limits.json"));
    let usage = Arc::new(
        usage::UsageStore::open(usage_dir.join("usage.json"), Some(limits_path.clone()))
            .unwrap_or_else(|e| {
                eprintln!("Could not open the usage data: {e}");
                std::process::exit(1);
            }),
    );
    usage.spawn_flusher();
    let entitlements = Arc::new(
        entitlements::EntitlementStore::open_from_env(&usage_dir).unwrap_or_else(|e| {
            eprintln!("Could not open the Chalk Pro entitlements: {e}");
            std::process::exit(1);
        }),
    );
    usage.attach_plans(entitlements.clone());
    let routing = Arc::new(routing::Routing::open_from_env(&usage_dir));
    let build = build::BuildHub::launch(
        &usage_dir,
        &env::var("PUBLIC_URL").unwrap_or_else(|_| format!("http://127.0.0.1:{port}")),
    );
    let tool_hub = Arc::new(gentools::ToolHub::open(&usage_dir.join("tools")));
    let buildpro = buildpro::BuildProHub::open_from_env(&usage_dir, &public_url());

    // Chat responses are long-lived streams, so there is no overall request timeout.
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .expect("failed to build HTTP client");
    let inference = Arc::new(runtime::Inference::new(models_dir));
    // The in-process engine does nothing (and holds no model) unless MISTRALRS_ENABLED is set.
    if model::mistralrs_enabled() {
        // Keeps the model warm for 24 hours after its last use and retries failed loads by itself.
        inference.start_upkeep();
    }

    // OpenCode Go is the default engine. A provider chosen in the UI is used when
    // MODEL_PROVIDER isn't explicitly set; an explicit environment value wins. The run scripts
    // export the saved choice so restarts stay on the engine you picked. mistral.rs and Ollama
    // are skipped (and fall back to OpenCode Go) unless MISTRALRS_ENABLED / OLLAMA_ENABLED is set.
    let (saved_provider, saved_mistral_model, saved_opencode_model) = store.model_prefs();
    let env_provider = env::var("MODEL_PROVIDER")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .and_then(|v| model::Provider::from_id(&v));
    let mut model = ModelClient::from_env(http.clone());
    if let Some(p) = env_provider
        .filter(|p| p.enabled())
        .or_else(|| saved_provider.as_deref().and_then(model::Provider::from_id))
        .filter(|p| p.switchable())
    {
        model = model.for_provider(p);
    }
    if model.provider == model::Provider::MistralRs {
        if let Some(id) = saved_mistral_model.filter(|m| !m.trim().is_empty()) {
            model.model = id;
        }
        model = model.with_engine(inference.clone());
    } else if model.provider == model::Provider::OpenCode {
        if let Some(id) = saved_opencode_model.filter(|m| !m.trim().is_empty()) {
            model.model = id;
        }
    }

    let installer = models::Installer::default();
    // Reuse models already on the machine, then load/download the selected one. This runs in
    // the background because a first run may download several gigabytes.
    let startup_inference = inference.clone();
    let startup_model = (model.provider == model::Provider::MistralRs
        && model::mistralrs_enabled())
    .then(|| model.model.clone());
    tokio::spawn(async move {
        if let Some(id) = startup_model {
            if let Err(e) = startup_inference.import_ollama().await {
                eprintln!("chalk: {e}");
            }
            startup_inference.ensure_loaded(&id);
            startup_inference.prefetch_missing();
        }
    });
    // Install the default model in the background if Ollama doesn't have it yet. Only when
    // Ollama is switched on and selected; otherwise this never touches Ollama.
    if model::ollama_enabled() {
        models::spawn_default_install(model.clone(), installer.clone());
    }

    let browsers_dir = env::var("CHALK_BROWSERS")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| browser::data_dir_for(std::path::Path::new(&learners_path)));
    let browsers = browser::BrowserHub::launch(browsers_dir).await;

    let state = Arc::new(AppState {
        http,
        model: RwLock::new(model.clone()),
        inference,
        installer,
        version: env::var("CHALK_VERSION").ok().filter(|v| !v.is_empty()),
        store,
        learners,
        auth: auth::AuthConfig::from_env(),
        limiter: auth::Limiter::default(),
        logins: auth::PendingLogins::default(),
        turns: turn::Turns::default(),
        browsers,
        push,
        pairing: pair::Pairing::default(),
        usage,
        build,
        entitlements,
        routing,
        buildpro,
        tool_hub,
        computer: Arc::new(computer::ComputerHub::default()),
    });

    // Warm the image-capability cache so the first page load doesn't wait on the catalogue.
    {
        let warm = state.clone();
        tokio::spawn(async move {
            let _ = models::active_vision(&warm.current_model()).await;
        });
    }

    // The life assistant's own 15-minute clock. The old study/canvas worker is intentionally
    // dormant: its code is still here, but it no longer runs or speaks in the conversation.
    heartbeat::spawn(state.clone());
    // Today briefings and the personal feed are prepared during quiet hours.
    daily::spawn(state.clone());
    // Scheduled runs of Chalk Build apps.
    build::schedule::spawn(state.clone());
    // Build Pro's watchdog: time limits, usage metering, Pro cut-off and lost-agent detection.
    buildpro::spawn_watchdog(state.clone());

    let app = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    [(header::CACHE_CONTROL, "no-cache")],
                    Html(static_asset("index.html", INDEX_HTML)),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| asset_response("app.js", APP_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/memory_ui.js",
            get(|| asset_response("memory_ui.js", MEMORY_UI_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/today_live.js",
            get(|| asset_response("today_live.js", TODAY_LIVE_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/canvas.js",
            get(|| asset_response("canvas.js", CANVAS_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/apps.js",
            get(|| asset_response("apps.js", APPS_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/apps.css",
            get(|| asset_response("apps.css", APPS_CSS, "text/css; charset=utf-8")),
        )
        .route(
            "/pro.js",
            get(|| asset_response("pro.js", PRO_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/buildpro.js",
            get(|| asset_response("buildpro.js", BUILDPRO_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/buildpro.css",
            get(|| asset_response("buildpro.css", BUILDPRO_CSS, "text/css; charset=utf-8")),
        )
        .route(
            "/tools.js",
            get(|| asset_response("tools.js", TOOLS_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/tools.css",
            get(|| asset_response("tools.css", TOOLS_CSS, "text/css; charset=utf-8")),
        )
        .route(
            "/overlays.js",
            get(|| asset_response("overlays.js", OVERLAYS_JS, "text/javascript; charset=utf-8")),
        )
        .route(
            "/style.css",
            get(|| asset_response("style.css", STYLE_CSS, "text/css; charset=utf-8")),
        )
        .route(
            "/overlays.css",
            get(|| asset_response("overlays.css", OVERLAYS_CSS, "text/css; charset=utf-8")),
        )
        .route(
            "/favicon.svg",
            get(|| asset_response("favicon.svg", FAVICON_SVG, "image/svg+xml")),
        )
        .route(
            "/logo-mark.svg",
            get(|| asset_response("logo-mark.svg", LOGO_MARK_SVG, "image/svg+xml")),
        )
        .route(
            "/icon.png",
            get(|| binary_asset("icon.png", ICON_PNG, "image/png")),
        )
        .route(
            "/icon-192.png",
            get(|| binary_asset("icon-192.png", ICON_192_PNG, "image/png")),
        )
        .route(
            "/apple-touch-icon.png",
            get(|| binary_asset("apple-touch-icon.png", APPLE_TOUCH_PNG, "image/png")),
        )
        .route("/download/chalk-mac.zip", get(download_mac_app))
        .route("/api/status", get(status))
        .route("/api/models", get(models_get))
        .route("/api/models/select", post(models_select))
        .route("/api/models/provider", post(models_provider))
        .route("/api/models/install", post(models_install))
        .route("/api/opencode", get(opencode_get).post(opencode_save))
        .route("/api/me", get(me))
        .route("/api/usage", get(usage_get))
        .route("/api/apps", get(build::api::apps_list).post(build::api::app_create))
        .route("/api/apps/proposals/{id}/approve", post(build::api::proposal_approve))
        .route("/api/apps/proposals/{id}/dismiss", post(build::api::proposal_dismiss))
        .route("/api/apps/jobs/{id}", get(build::api::job_get))
        .route("/api/apps/{id}", get(build::api::app_get).delete(build::api::app_delete))
        .route("/api/apps/{id}/canvas", get(build::api::app_canvas))
        .route("/api/apps/{id}/event", post(build::api::app_event))
        .route("/api/apps/{id}/change", post(build::api::app_change))
        .route("/api/apps/{id}/permissions", post(build::api::app_permissions))
        .route("/api/apps/{id}/source", get(build::api::app_source))
        .route(
            "/api/apps/{id}/files",
            get(build::api::app_files)
                .post(build::api::app_file_upload)
                .layer(DefaultBodyLimit::max(25 * 1024 * 1024)),
        )
        .route("/api/apps/{id}/files/{file_id}", delete(build::api::app_file_delete))
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/pair/start", post(pair_start))
        .route("/api/pair/claim", post(pair_claim))
        .route("/api/auth/app/claim", post(pair_claim))
        .route("/api/push/register", post(push_register))
        .route("/api/push/unregister", post(push_unregister))
        .route("/api/push/status", get(push_status))
        .route("/api/onboarding", post(onboarding))
        .route("/api/profile", get(profile_get).patch(profile_patch))
        .route(
            "/api/profile/hypotheses/{id}",
            patch(hypothesis_patch).delete(hypothesis_delete),
        )
        .route("/api/goals", post(goal_create))
        .route("/api/goals/{id}", patch(goal_patch).delete(goal_delete))
        .route("/api/subjects", post(subject_create))
        .route("/api/subjects/{id}", patch(subject_patch))
        .route("/api/memory", get(memory_get).post(memory_create))
        .route(
            "/api/memory/{id}",
            patch(memory_patch).delete(memory_delete),
        )
        .route("/api/documents", get(documents_get).post(document_create))
        .route(
            "/api/documents/{id}",
            patch(document_patch).delete(document_delete),
        )
        .route("/api/working", patch(working_patch))
        .route("/api/thread", get(thread_get))
        .route("/api/threads", get(threads_list).post(thread_create))
        .route(
            "/api/threads/{id}",
            patch(thread_patch).delete(thread_delete),
        )
        .route("/api/thread/context", post(thread_context_reset))
        .route("/api/thread/summary", patch(thread_summary_patch))
        .route("/api/chat", post(chat))
        .route("/api/chat/turn/{id}", get(chat_turn))
        .route("/api/chat/stop", post(chat_stop))
        .route("/api/call/end", post(call_end))
        .route("/api/activity", get(activity_get))
        .route("/api/calendar", get(calendar_get).post(calendar_create))
        .route("/api/calendar/sync-canvas", post(calendar_sync_canvas))
        .route("/api/calendar/feed", post(calendar_feed_save))
        .route("/api/calendar/sync", post(calendar_sync_now))
        .route("/api/calendar/export.ics", get(calendar_export))
        .route("/api/heartbeat", get(heartbeat_get))
        .route("/api/heartbeat/wake", post(heartbeat_wake))
        .route("/api/browser/state", get(browser_api::state))
        .route("/api/browser/start", post(browser_api::start))
        .route("/api/browser/action", post(browser_api::action))
        .route("/api/browser/takeover", post(browser_api::takeover))
        .route("/api/browser/close", post(browser_api::close))
        .route("/api/browser/tasks/{id}/stop", post(browser_api::stop_task))
        .route(
            "/api/memory-file",
            get(memory_file_get).post(memory_file_save),
        )
        .route(
            "/api/calendar/proposals/{id}/approve",
            post(proposal_approve),
        )
        .route(
            "/api/calendar/proposals/{id}/decline",
            post(proposal_decline),
        )
        .route(
            "/api/calendar/{id}",
            patch(calendar_update).delete(calendar_delete),
        )
        .route("/api/sessions", get(sessions_get).post(session_create))
        .route("/api/sessions/plan-week", post(session_plan_week))
        .route("/api/sessions/{id}/start", post(session_start))
        .route("/api/sessions/{id}/pause", post(session_pause))
        .route("/api/sessions/{id}/resume", post(session_resume))
        .route("/api/sessions/{id}/complete", post(session_complete))
        .route("/api/sessions/{id}/attempts", post(session_attempt))
        .route("/api/sessions/{id}/steps", post(session_step))
        .route("/api/sessions/{id}", delete(session_cancel))
        .route("/api/reviews", get(reviews_get).post(review_create))
        .route(
            "/api/reviews/{id}",
            patch(review_patch).delete(review_delete),
        )
        .route("/api/reviews/{id}/grade", post(review_grade))
        .route("/api/study-science", get(study_science))
        .route("/api/progress", get(progress))
        .route("/api/today", get(today_view))
        .route("/api/today/refresh", post(today_refresh))
        .route("/api/today/one", post(today_live::pin_route).delete(today_live::unpin_route))
        .route("/api/focus", get(focus::get).post(focus::start_route))
        .route("/api/focus/{id}", patch(focus::patch_route))
        .route("/api/focus/{id}/pause", post(focus::pause_route))
        .route("/api/focus/{id}/resume", post(focus::resume_route))
        .route("/api/focus/{id}/complete", post(focus::complete_route))
        .route("/api/focus/{id}/cancel", post(focus::cancel_route))
        .route("/api/feed", get(feed_get))
        .route("/api/feed/refresh", post(feed_refresh))
        .route("/api/feed/items/{id}/vote", post(feed_vote))
        .route("/api/feed/items/{id}/story", get(feed_story))
        .route("/api/week", get(week))
        .route("/api/agent", get(agent_status))
        .route("/api/agent/run", post(agent_run))
        .route("/api/notifications", get(notifications_get))
        .route("/api/notifications/{id}/read", post(notification_read))
        .route("/api/notifications/read-all", post(notifications_read_all))
        .route(
            "/api/recommendations/{id}/accept",
            post(recommendation_accept),
        )
        .route(
            "/api/recommendations/{id}/dismiss",
            post(recommendation_dismiss),
        )
        .route("/api/materials", get(materials_get))
        .route("/api/materials/generate", post(materials_generate))
        .route("/api/quizzes/{id}/submit", post(quiz_submit))
        .route("/api/files", get(files_get))
        .route("/api/files/organize", post(files_organize))
        .route("/api/library", get(library_get))
        .route(
            "/api/files/upload",
            post(file_upload).layer(DefaultBodyLimit::max(25 * 1024 * 1024)),
        )
        .route("/api/jobs/{id}/cancel", post(job_cancel))
        .route("/api/jobs/{id}/answer", post(job_answer))
        .route(
            "/api/events/{id}/subtasks/{subtask_id}",
            patch(subtask_toggle),
        )
        .route("/api/settings", patch(settings_patch))
        .route("/api/export", get(export))
        .route("/api/canvas", post(canvas_save).delete(canvas_disconnect))
        .route("/api/canvas/assignments", get(canvas_assignments))
        .route("/api/canvas/courses", get(canvas_courses))
        .route(
            "/api/canvas/import",
            get(canvas_import_status).post(canvas_import_start),
        )
        .merge(memstore::routes())
        .route("/auth/vortice", get(auth::start))
        .route("/auth/vortice/callback", get(auth::callback))
        .route("/api/logout", post(auth::logout))
        .merge(entitlements::routes())
        .merge(buildpro::routes())
        .merge(gentools::api::routes())
        .merge(computer::routes())
        .with_state(state.clone());

    let addr: SocketAddr = format!("{bind}:{port}")
        .parse()
        .unwrap_or_else(|e| panic!("bad BIND/PORT ({bind}:{port}): {e}"));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not listen on http://{addr}: {e}");
            std::process::exit(1);
        }
    };

    println!("Chalk is running at http://{addr}");
    println!("  provider: {}", model.provider.label());
    println!("  model:    {}", model.model);
    println!("  endpoint: {}", model.base_url);
    println!("  data:     {}", state.store.path().display());
    println!("  learners: {}", state.learners.dir().display());
    match &state.auth.vortice {
        Some(vortice) => {
            println!("  sign-in:  Vortice ({})", vortice.issuer);
            println!("  callback: {}", vortice.redirect_uri());
        }
        None => println!(
            "  sign-in:  Vortice not configured (set VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET)"
        ),
    }
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("server error");
}

// ---- helpers -------------------------------------------------------------------------

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn unauthorized() -> Response {
    json_error(StatusCode::UNAUTHORIZED, "Please log in.")
}

/// The one response every client gets when a usage limit is reached: HTTP 429 with a readable
/// `error` and machine-readable `metric`, `limit`, `used` and `resetsAt`.
fn limit_response(hit: &usage::LimitHit) -> Response {
    // A plan that does not include the thing is a 403 `pro_required`, not a quota that ran out.
    let status = if hit.not_in_plan { StatusCode::FORBIDDEN } else { StatusCode::TOO_MANY_REQUESTS };
    (status, Json(hit.to_json())).into_response()
}

/// `GET /api/usage`: where the signed-in person stands against their limits. The same numbers
/// back the usage meters in the web app, the iPhone app and the Mac app.
async fn usage_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    // The meters and limits are those of the person's own plan; `plan` says which.
    let mut body = st.usage.snapshot(&user.username);
    body["plan"] = json!(entitlements::plan_for(&st, &user.username));
    Json(body).into_response()
}

fn learner_error(e: impl std::fmt::Display) -> Response {
    eprintln!("learner data error: {e}");
    json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Couldn't read or save your Chalk data. Check the server log.",
    )
}

fn token_hint(token: &str) -> String {
    let tail: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

fn load_data(st: &AppState, username: &str) -> Result<LearnerData, Response> {
    st.learners
        .read(username, |d| d.clone())
        .map_err(learner_error)
}

/// Persist the device's clock so prompts, calendar date maths and background wakes use the
/// person's timezone even when the server itself runs in UTC.
fn remember_client_tz(st: &AppState, username: &str, headers: &axum::http::HeaderMap) {
    let Some(minutes) = auth::client_tz_offset(headers) else {
        return;
    };
    let current = st
        .learners
        .read(username, |d| d.settings.tz_offset_minutes)
        .ok()
        .flatten();
    if current == Some(minutes) {
        return;
    }
    let _ = st.learners.update(username, move |d| {
        d.settings.tz_offset_minutes = Some(minutes);
        Ok(())
    });
}

/// People used to add Canvas to Settings → Tools as a generic connection. If that connection
/// points at Instructure, adopt it once as the first-class Canvas connection so Chalk's Canvas
/// tools work without asking them to paste the same token again.
fn migrate_canvas_connection(st: &AppState, username: &str) {
    if st.store.user(username).is_some_and(|u| u.canvas.is_some()) {
        return;
    }
    let found = st
        .tool_hub
        .store
        .connections(username)
        .into_iter()
        .find(|c| {
            c.auth.kind == "bearer"
                && c.hosts.iter().any(|h| {
                    let h = h.trim().trim_start_matches("https://").trim_start_matches("http://");
                    h == "instructure.com" || h.ends_with(".instructure.com")
                })
        });
    let Some(connection) = found else {
        return;
    };
    let host = connection
        .hosts
        .iter()
        .find(|h| {
            let h = h.trim().trim_start_matches("https://").trim_start_matches("http://");
            h == "instructure.com" || h.ends_with(".instructure.com")
        })
        .map(|h| {
            h.trim()
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .to_string()
        });
    let Some(host) = host else {
        return;
    };
    if connection.secret.trim().is_empty() {
        return;
    }
    let base = if host.starts_with("http") {
        host
    } else {
        format!("https://{host}")
    };
    if st.store.set_canvas(username, &base, &connection.secret).is_ok() {
        eprintln!("chalk: adopted the saved Canvas connection as the Canvas integration");
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn split_list(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in s.split(|c| matches!(c, ',' | ';' | '\n' | '|')) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let part = truncate(part, 48);
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&part)) {
            out.push(part);
        }
    }
    out
}

fn split_goals(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in s.split(|c| matches!(c, '\n' | ';')) {
        let part = part.trim().trim_start_matches(['-', '*', '•']).trim();
        if part.is_empty() {
            continue;
        }
        let part = truncate(part, 160);
        if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&part)) {
            out.push(part);
        }
    }
    out.truncate(6);
    out
}

fn ts_date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

async fn asset_response(
    name: &'static str,
    embedded: &'static str,
    content_type: &'static str,
) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        static_asset(name, embedded),
    )
}

async fn binary_asset(
    name: &'static str,
    embedded: &'static [u8],
    content_type: &'static str,
) -> impl IntoResponse {
    let bytes = match env::var("CHALK_DEV_STATIC") {
        Ok(dir) => tokio::fs::read(Path::new(&dir).join(name))
            .await
            .unwrap_or_else(|_| embedded.to_vec()),
        Err(_) => embedded.to_vec(),
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        bytes,
    )
}

// ---- downloads -----------------------------------------------------------------------

/// The rail's Mac button. The universal app is built on a Mac by `mac/build.sh`, which writes
/// the zip next to the app bundle; copy that zip to this server (default path below) or set
/// `CHALK_MAC_DOWNLOAD` to serve it from somewhere else.
async fn download_mac_app() -> Response {
    let path = env::var_os("CHALK_MAC_DOWNLOAD")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("mac/build/Chalk-mac-universal.zip"));
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => {
            eprintln!(
                "chalk: Mac download not found at {} (build it on a Mac with ./mac/build.sh and copy it here)",
                path.display()
            );
            return (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "The Mac app isn't on this server yet.\nBuild it on a Mac with ./mac/build.sh, then copy mac/build/Chalk-mac-universal.zip to the same path in this server's checkout (or point CHALK_MAC_DOWNLOAD at it).\n",
            )
                .into_response();
        }
    };
    let length = bytes.len();
    let mut resp = Response::new(Body::from(bytes));
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"Chalk-mac-universal.zip\""),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, value);
    }
    resp
}

// ---- status / session ----------------------------------------------------------------

async fn status(State(st): State<Arc<AppState>>) -> Json<Value> {
    let client = st.current_model();
    let m = client.status().await;
    let engine = st.inference.status();
    Json(json!({
        "version": st.version,
        "provider": m.provider,
        "providerLabel": m.provider_label,
        "model": m.model,
        "endpoint": m.endpoint,
        "reachable": m.reachable,
        "modelInstalled": m.model_installed,
        "error": m.error,
        "engine": engine,
    }))
}

/// The account JSON the UI uses. Never includes the password hash or Canvas token.
pub fn me_json(user: &store::User) -> Value {
    let canvas = match &user.canvas {
        Some(c) => {
            json!({ "connected": true, "base_url": c.base_url, "token_hint": token_hint(&c.token) })
        }
        None => json!({ "connected": false }),
    };
    json!({
        "logged_in": true,
        "user": { "username": user.username, "display_name": user.display_name },
        "isOwner": entitlements::is_owner(&user.username),
        "canvas": canvas,
    })
}

async fn me(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let body = match auth::current_user(&st, &headers) {
        None => json!({ "logged_in": false, "sign_in": auth::sign_in_json(&st) }),
        Some((_, user)) => {
            let mut body = me_json(&user);
            body["plan"] = json!(entitlements::plan_for(&st, &user.username));
            body
        }
    };
    let mut resp = Json(body).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    resp
}

// ---- native app sign-in / push ---------------------------------------------------------

/// The address the phone should type. A loopback PUBLIC_URL is useless to another device,
/// so fall back to this machine's LAN address and let the UI warn when Chalk is bound to 127.0.0.1.
fn suggested_server_url() -> String {
    if let Ok(url) = env::var("PUBLIC_URL") {
        let url = url.trim().trim_end_matches('/');
        if !url.is_empty() && !url.contains("127.0.0.1") && !url.contains("localhost") {
            return url.to_string();
        }
    }
    let port = env::var("PORT").unwrap_or_else(|_| "32786".into());
    let ip = std::net::UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|socket| {
            socket.connect("8.8.8.8:80").ok()?;
            socket.local_addr().ok()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".into());
    format!("http://{ip}:{port}")
}

async fn pair_start(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let (code, expires_at) = st.pairing.start(&user.username);
    let bind = env::var("BIND").unwrap_or_else(|_| "127.0.0.1".into());
    Json(json!({
        "code": code,
        "displayCode": pair::display_code(&code),
        "expiresAt": expires_at,
        "serverUrl": suggested_server_url(),
        "bind": bind,
        "lanReachable": bind != "127.0.0.1" && bind != "localhost",
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairClaim {
    code: String,
    #[serde(default)]
    device_name: String,
}

async fn pair_claim(State(st): State<Arc<AppState>>, Json(body): Json<PairClaim>) -> Response {
    let Some(username) = st.pairing.claim(&body.code) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "That sign-in code is wrong, expired, or was already used. Sign in again.",
        );
    };
    let Some(user) = st.store.user(&username) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "That Chalk account no longer exists.",
        );
    };
    let session = match st.store.start_session(&username) {
        Ok(session) => session,
        Err(e) => {
            eprintln!("chalk: could not start a native app session: {e}");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't finish signing in.",
            );
        }
    };
    eprintln!(
        "chalk: signed in a native app{} for {username}",
        if body.device_name.trim().is_empty() {
            String::new()
        } else {
            format!(
                " ({})",
                body.device_name.trim().chars().take(60).collect::<String>()
            )
        }
    );
    Json(json!({
        "ok": true,
        "session": session,
        "username": user.username,
        "displayName": user.display_name,
        "expiresAt": now() + store::SESSION_TTL_SECS,
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushRegister {
    token: String,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    bundle_id: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
}

async fn push_register(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PushRegister>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.push.register(
        &user.username,
        &body.token,
        body.environment.as_deref(),
        body.bundle_id.as_deref(),
        body.device_name.as_deref(),
    ) {
        Ok(value) => Json(value).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct PushUnregister {
    token: String,
}

async fn push_unregister(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PushUnregister>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.push.unregister(&user.username, &body.token) {
        Ok(value) => Json(value).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

async fn push_status(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    Json(st.push.status(&user.username)).into_response()
}

fn overall_stats(data: &LearnerData) -> Value {
    let completed = data.completed_sessions();
    let cutoff = now() - 7 * 86_400;
    let recent: Vec<&StudySession> = completed
        .iter()
        .copied()
        .filter(|s| s.completed_at.unwrap_or(0) >= cutoff)
        .collect();
    let active_cards: Vec<&ReviewItem> = data.review_items.iter().filter(|r| !r.archived).collect();
    json!({
        "sessions": completed.len(),
        "minutes": data.total_study_minutes(),
        "streak": data.study_streak(),
        "accuracy": data.accuracy(),
        "retention": study::retention_estimate(data),
        "dueReviews": data.due_reviews(None).len(),
        "cards": active_cards.len(),
        "masteredReviews": active_cards.iter().filter(|r| r.interval_days >= 21).count(),
        "last7Minutes": recent.iter().map(|s| session_seconds(s) / 60).sum::<i64>(),
        "last7Sessions": recent.len(),
        "milestones": data.milestones.len(),
    })
}

fn subject_summary(data: &LearnerData, s: &learner::Subject) -> Value {
    let sessions: Vec<&StudySession> = data
        .completed_sessions()
        .into_iter()
        .filter(|x| x.subject_id.as_deref() == Some(&s.id))
        .collect();
    let answered: u32 = sessions.iter().map(|x| x.questions_answered).sum();
    let correct: u32 = sessions.iter().map(|x| x.questions_correct).sum();
    let accuracy = (answered > 0).then(|| correct as f32 / answered as f32);
    let due = data.due_reviews(Some(&s.id)).len();
    let cards: Vec<&ReviewItem> = data
        .review_items
        .iter()
        .filter(|r| !r.archived && r.subject_id == s.id)
        .collect();
    let next_review = cards.iter().map(|r| r.due.clone()).min();
    let last = sessions.iter().filter_map(|x| x.completed_at).max();
    let weak: Vec<String> = data
        .memories
        .subject
        .iter()
        .filter(|m| {
            !m.archived
                && m.subject_id.as_deref() == Some(&s.id)
                && m.category == "misconception"
                && m.provenance
                    .iter()
                    .any(|p| matches!(p.source.as_str(), "study_session" | "tutor"))
        })
        .take(3)
        .map(|m| truncate(&m.text, 140))
        .collect();
    json!({
        "id": s.id,
        "name": s.name,
        "description": s.description,
        "emoji": s.emoji,
        "color": s.color,
        "goals": s.goals,
        "tutorNotes": s.tutor_notes,
        "archived": s.archived,
        "mastery": data.subject_mastery(&s.id),
        "due": due,
        "cards": cards.len(),
        "sessions": sessions.len(),
        "accuracy": accuracy,
        "lastStudied": last,
        "nextReview": next_review,
        "weakAreas": weak,
    })
}

async fn bootstrap(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    remember_client_tz(&st, &user.username, &headers);
    migrate_canvas_connection(&st, &user.username);
    let user = st.store.user(&user.username).unwrap_or(user);
    // Seed a friendly name and migrate the life-assistant defaults once. Existing accounts keep
    // their data; only the assistant's new runtime fields are initialised.
    let display = user.display_name.clone();
    let _ = st.learners.update(&user.username, move |d| {
        if d.profile.preferred_name.trim().is_empty() {
            d.profile.preferred_name = display;
        }
        if !d.life.calendar_write_migrated {
            d.settings.ai_calendar_write = true;
            d.life.calendar_write_migrated = true;
            // The new assistant starts with a clean model context. The visible history stays,
            // but old school-era summaries are not fed into the life-assistant prompt.
            d.life.context_started_at = now();
            d.life.context_epoch = d.life.context_epoch.saturating_add(1);
            if let Some(thread) = d.threads.get_mut(learner::GENERAL_THREAD) {
                thread.summary.clear();
                thread.summary_upto = thread.messages.len();
            }
        }
        if d.life.context_started_at == 0 {
            d.life.context_started_at = now();
        }
        if d.settings.heartbeat_enabled && d.life.heartbeat_next_at == 0 && d.life.last_user_at > 0
        {
            d.life.heartbeat_next_at = now() + d.settings.heartbeat_minutes.max(5) * 60;
        }
        Ok(())
    });
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    memory::ensure_seeded(&st.learners, &user.username, &data, "");
    let (memory_lines, _) = memory::stats(&st.learners, &user.username, "");
    let memory_preview = memory::recent_facts(&st.learners, &user.username, 4).join("\n");
    let subjects: Vec<Value> = data
        .active_subjects()
        .iter()
        .map(|s| subject_summary(&data, s))
        .collect();
    let all_subjects: Vec<Value> = data
        .subjects
        .iter()
        .map(|s| subject_summary(&data, s))
        .collect();
    let mut out = me_json(&user);
    let vision_model = st.model_for(&data.settings.model);
    let vision = models::active_vision(&vision_model).await;
    let obj = out.as_object_mut().unwrap();
    obj.insert(
        "onboardingCompleted".into(),
        json!(data.onboarding_completed),
    );
    obj.insert(
        "profile".into(),
        serde_json::to_value(&data.profile).unwrap_or(Value::Null),
    );
    obj.insert(
        "settings".into(),
        serde_json::to_value(&data.settings).unwrap_or(Value::Null),
    );
    obj.insert("subjects".into(), Value::Array(subjects));
    obj.insert("allSubjects".into(), Value::Array(all_subjects));
    obj.insert("stats".into(), overall_stats(&data));
    obj.insert("life".into(), heartbeat::status_json(&data));
    obj.insert(
        "chatThreads".into(),
        serde_json::to_value(&data.chat_threads).unwrap_or(Value::Array(Vec::new())),
    );
    obj.insert(
        "today".into(),
        serde_json::to_value(&data.today).unwrap_or(Value::Null),
    );
    obj.insert(
        "feed".into(),
        serde_json::to_value(&data.feed).unwrap_or(Value::Null),
    );
    obj.insert("publicUrl".into(), json!(public_url()));
    obj.insert(
        "memory".into(),
        json!({
            "chars": memory::stats(&st.learners, &user.username, "").1,
            "facts": memory_lines,
            "preview": memory_preview,
        }),
    );
    obj.insert("serverNow".into(), json!(now()));
    obj.insert(
        "plan".into(),
        json!(entitlements::plan_for(&st, &user.username)),
    );
    obj.insert(
        "model".into(),
        json!({
            "provider": st.current_model().provider.label(),
            "providerId": st.current_model().provider.id(),
            "model": st
                .model_for_operation(&user.username, routing::Operation::Chat, &data.settings.model)
                .model,
            "default": st.current_model().model,
            "endpoint": st.current_model().base_url,
            "thinking": st.current_model().think.label(),
            "vision": vision,
            "engine": st.inference.status(),
        }),
    );
    Json(out).into_response()
}

// ---- onboarding / profile -------------------------------------------------------------

async fn onboarding(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<learner::Onboarding>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let preferred = if body.preferred_name.trim().is_empty() {
        user.display_name.clone()
    } else {
        truncate(&body.preferred_name, 40)
    };
    let grade = truncate(&body.grade_level, 60);
    let subject_names: Vec<String> = {
        let mut all = split_list(&body.subjects);
        for n in split_list(&body.strengths)
            .into_iter()
            .chain(split_list(&body.challenges))
        {
            if !all.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
                all.push(n);
            }
        }
        all.truncate(12);
        all
    };
    let goals = split_goals(&body.goals);
    let strengths = split_list(&body.strengths);
    let challenges = split_list(&body.challenges);
    let session_minutes = if body.session_minutes == 0 {
        25
    } else {
        body.session_minutes.clamp(10, 90)
    };
    let structure = if matches!(
        body.structure.as_str(),
        "structured" | "balanced" | "flexible"
    ) {
        body.structure.clone()
    } else {
        "balanced".into()
    };
    let body_clone = body.clone();
    let preferred_clone = preferred.clone();
    let grade_clone = grade.clone();
    let subject_names_clone = subject_names.clone();
    let goals_clone = goals.clone();
    let strengths_clone = strengths.clone();
    let challenges_clone = challenges.clone();
    let result = st.learners.update(&user.username, move |data| {
        let t = now();
        // Reuse existing subject names rather than making duplicates on a retake.
        for name in &subject_names_clone {
            if !data.subjects.iter().any(|s| s.name.eq_ignore_ascii_case(name)) {
                let s = data.add_subject(name, "");
                data.add_memory("core", MemoryItem {
                    id: new_id("mem"),
                    category: "academic".into(),
                    title: format!("Studying {}", s.name),
                    text: format!("{} is one of the student's current subjects.", s.name),
                    confidence: 0.8,
                    provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
                    ..Default::default()
                });
            }
        }
        data.profile.preferred_name = preferred_clone.clone();
        data.profile.grade_level = grade_clone.clone();
        data.profile.subjects_strength = strengths_clone.clone();
        data.profile.subjects_challenge = challenges_clone.clone();
        data.profile.study_habits = truncate(&body_clone.study_habits, 300);
        data.profile.explanation_style = truncate(&body_clone.explanation_style, 80);
        data.profile.motivation = truncate(&body_clone.motivation, 200);
        data.profile.organization = truncate(&body_clone.organization, 200);
        data.profile.structure = structure.clone();
        data.profile.session_minutes = session_minutes;
        data.profile.biggest_challenge = truncate(&body_clone.biggest_challenge, 200);
        data.profile.updated_at = t;

        // Goals are durable commitments, not just form fields.
        for g in &goals_clone {
            if data.profile.goals.iter().any(|x| x.text.eq_ignore_ascii_case(g)) { continue; }
            let goal = Goal {
                id: new_id("goal"),
                text: g.clone(),
                category: "academic".into(),
                target_date: None,
                status: "active".into(),
                created_at: t,
                completed_at: None,
                source: "onboarding".into(),
            };
            data.profile.goals.push(goal);
            data.add_memory("core", MemoryItem {
                id: new_id("mem"),
                category: "goal".into(),
                title: truncate(g, 70),
                text: g.clone(),
                confidence: 0.78,
                provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: Some("stated as a goal".into()), at: t }],
                tags: vec!["goal".into()],
                ..Default::default()
            });
        }

        // Preferences and reported patterns start life as hypotheses.
        let mut hypotheses: Vec<learner::Hypothesis> = Vec::new();
        hypotheses.push(learner::Hypothesis::new(
            "explanation_style",
            if data.profile.explanation_style.is_empty() {
                "Preferred explanation style not yet known".to_string()
            } else {
                format!("May respond best when explanations start {}", data.profile.explanation_style)
            },
            if data.profile.explanation_style.is_empty() { 0.2 } else { 0.4 },
            "onboarding",
        ));
        if !data.profile.study_habits.trim().is_empty() {
            hypotheses.push(learner::Hypothesis::new(
                "study_approach",
                format!("Reports usually studying by {}", data.profile.study_habits),
                0.6,
                "onboarding",
            ));
        }
        let structure_statement = match structure.as_str() {
            "structured" => "Prefers a clearly structured plan".to_string(),
            "flexible" => "Prefers flexible, light structure".to_string(),
            _ => "Prefers a balanced amount of structure".to_string(),
        };
        hypotheses.push(learner::Hypothesis::new(
            "organization",
            structure_statement,
            0.5,
            "onboarding",
        ));
        if !data.profile.motivation.trim().is_empty() {
            hypotheses.push(learner::Hypothesis::new(
                "motivation",
                format!("Motivated by {}", data.profile.motivation),
                0.5,
                "onboarding",
            ));
        }
        if !body_clone.biggest_challenge.trim().is_empty() {
            hypotheses.push(learner::Hypothesis::new(
                "challenge",
                format!("Biggest current challenge: {}", truncate(&body_clone.biggest_challenge, 140)),
                0.55,
                "onboarding",
            ));
        }
        for (list, label) in [(&strengths_clone, "strength"), (&challenges_clone, "challenge")] {
            for name in list {
                hypotheses.push(learner::Hypothesis::new(
                    "subject_confidence",
                    format!("Reports {name} as a current {label}; verify with actual work"),
                    0.48,
                    "onboarding",
                ));
            }
        }
        for h in hypotheses {
            if data.profile.hypotheses.iter().any(|x| x.area == h.area && learner::similarity(&x.statement, &h.statement) > 0.55) {
                continue;
            }
            data.profile.hypotheses.push(h);
        }
        data.profile.hypotheses.truncate(24);

        // Core memory: durable preferences from the questionnaire. Everything is
        // editable by the student in Memory.
        if !preferred_clone.is_empty() {
            data.add_memory("core", MemoryItem {
                id: new_id("mem"),
                category: "preference".into(),
                title: format!("Preferred name: {preferred_clone}"),
                text: format!("Prefers to be called {preferred_clone}."),
                confidence: 0.9,
                provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
                pinned: true,
                ..Default::default()
            });
        }
        let preference_memories = [
            (data.profile.study_habits.clone(), "preference", "Usual study habits"),
            (data.profile.motivation.clone(), "preference", "Motivation"),
            (data.profile.organization.clone(), "preference", "Organization preference"),
            (data.profile.biggest_challenge.clone(), "academic", "Current challenge"),
        ];
        for (text, category, title) in preference_memories {
            if text.trim().is_empty() { continue; }
            data.add_memory("core", MemoryItem {
                id: new_id("mem"),
                category: category.into(),
                title: title.into(),
                text: truncate(&text, 400),
                confidence: 0.62,
                provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
                ..Default::default()
            });
        }
        for name in &strengths_clone {
            if let Some(subject) = data.subjects.iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
                data.add_memory("subject", MemoryItem {
                    id: new_id("mem"),
                    category: "progress".into(),
                    title: format!("Reported strength: {}", subject.name),
                    text: format!("Reports {} as a strength at the start. Starting hypothesis; check with work.", subject.name),
                    subject_id: Some(subject.id.clone()),
                    confidence: 0.5,
                    provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
                    ..Default::default()
                });
            }
        }
        for name in &challenges_clone {
            if let Some(subject) = data.subjects.iter().find(|s| s.name.eq_ignore_ascii_case(name)) {
                data.add_memory("subject", MemoryItem {
                    id: new_id("mem"),
                    category: "misconception".into(),
                    title: format!("Reported challenge: {}", subject.name),
                    text: format!("Reports {} as challenging at the start. This is a starting hypothesis, not a diagnosis; look for the specific gap.", subject.name),
                    subject_id: Some(subject.id.clone()),
                    confidence: 0.5,
                    provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
                    ..Default::default()
                });
            }
        }
        data.settings.ai_calendar_write = body_clone.calendar_permission;
        data.settings.celebrations = true;
        let mut answers = body_clone.clone();
        answers.completed_at = t;
        data.onboarding = Some(answers);
        data.onboarding_completed = true;
        data.add_memory("episodic", MemoryItem {
            id: new_id("mem"),
            category: "event".into(),
            title: "Completed Chalk onboarding".into(),
            text: format!(
                "Set up {} subject(s) and {} goal(s); chose {} structure and a {}-minute default session.",
                data.active_subjects().len(),
                data.profile.goals.len(),
                data.profile.structure,
                data.profile.session_minutes
            ),
            confidence: 0.95,
            provenance: vec![Provenance { source: "onboarding".into(), reference: None, note: None, at: t }],
            ..Default::default()
        });
        data.updated_at = t;
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => learner_error(e),
    }
}

async fn profile_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(json!({ "profile": data.profile, "onboarding": data.onboarding })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProfilePatch {
    preferred_name: Option<String>,
    grade_level: Option<String>,
    study_habits: Option<String>,
    explanation_style: Option<String>,
    motivation: Option<String>,
    organization: Option<String>,
    structure: Option<String>,
    session_minutes: Option<i32>,
    biggest_challenge: Option<String>,
    subjects_strength: Option<Vec<String>>,
    subjects_challenge: Option<Vec<String>>,
}

async fn profile_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ProfilePatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if let Some(s) = &body.structure
        && !matches!(s.as_str(), "structured" | "balanced" | "flexible")
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Structure must be structured, balanced or flexible.",
        );
    }
    let result = st.learners.update(&user.username, |data| {
        let p = &mut data.profile;
        if let Some(v) = &body.preferred_name {
            p.preferred_name = truncate(v, 40);
        }
        if let Some(v) = &body.grade_level {
            p.grade_level = truncate(v, 60);
        }
        if let Some(v) = &body.study_habits {
            p.study_habits = truncate(v, 300);
        }
        if let Some(v) = &body.explanation_style {
            p.explanation_style = truncate(v, 80);
        }
        if let Some(v) = &body.motivation {
            p.motivation = truncate(v, 200);
        }
        if let Some(v) = &body.organization {
            p.organization = truncate(v, 200);
        }
        if let Some(v) = &body.structure {
            p.structure = v.clone();
        }
        if let Some(v) = body.session_minutes {
            p.session_minutes = v.clamp(10, 90);
        }
        if let Some(v) = &body.biggest_challenge {
            p.biggest_challenge = truncate(v, 200);
        }
        if let Some(v) = &body.subjects_strength {
            p.subjects_strength = v
                .iter()
                .map(|x| truncate(x, 48))
                .filter(|x| !x.is_empty())
                .take(12)
                .collect();
        }
        if let Some(v) = &body.subjects_challenge {
            p.subjects_challenge = v
                .iter()
                .map(|x| truncate(x, 48))
                .filter(|x| !x.is_empty())
                .take(12)
                .collect();
        }
        p.updated_at = now();
        Ok(p.clone())
    });
    match result {
        Ok(p) => Json(json!({ "profile": p })).into_response(),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct HypothesisPatch {
    statement: Option<String>,
    area: Option<String>,
    confidence: Option<f32>,
    status: Option<String>,
}

async fn hypothesis_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<HypothesisPatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if let Some(s) = &body.status
        && !matches!(
            s.as_str(),
            "hypothesis" | "supported" | "revised" | "retired"
        )
    {
        return json_error(StatusCode::BAD_REQUEST, "Unknown hypothesis status.");
    }
    let result = st.learners.update(&user.username, |data| {
        let Some(h) = data.profile.hypotheses.iter_mut().find(|h| h.id == id) else {
            return Err("No hypothesis with that id.".to_string());
        };
        if let Some(s) = &body.statement {
            h.statement = truncate(s, 400);
        }
        if let Some(a) = &body.area {
            h.area = truncate(a, 40);
        }
        if let Some(c) = body.confidence {
            h.confidence = c.clamp(0.0, 0.95);
        }
        if let Some(s) = &body.status {
            h.status = s.clone();
        }
        h.evidence
            .push(format!("{}: corrected by the student", today_local()));
        if h.evidence.len() > 12 {
            h.evidence.drain(0..h.evidence.len() - 12);
        }
        h.updated_at = now();
        data.profile.updated_at = now();
        Ok(h.clone())
    });
    match result {
        Ok(h) => Json(json!({ "hypothesis": h })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn hypothesis_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let before = data.profile.hypotheses.len();
        data.profile.hypotheses.retain(|h| h.id != id);
        if data.profile.hypotheses.len() == before {
            return Err("No hypothesis with that id.".to_string());
        }
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

// ---- goals ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GoalInput {
    text: Option<String>,
    category: Option<String>,
    target_date: Option<String>,
    status: Option<String>,
}

fn apply_goal_input(
    data: &mut LearnerData,
    goal: &mut Goal,
    body: &GoalInput,
) -> Result<(), String> {
    if let Some(t) = &body.text {
        if t.trim().is_empty() {
            return Err("A goal needs some text.".into());
        }
        goal.text = truncate(t, 160);
    }
    if let Some(c) = &body.category {
        goal.category = truncate(c, 30);
    }
    if let Some(d) = &body.target_date {
        if d.trim().is_empty() {
            goal.target_date = None;
        } else if learner::parse_date(d).is_some() {
            goal.target_date = Some(d.clone());
        } else {
            return Err("Target date must be YYYY-MM-DD.".into());
        }
    }
    let _ = data;
    Ok(())
}

fn complete_goal(
    data: &mut LearnerData,
    goal_id: &str,
) -> Result<(Goal, Option<learner::Milestone>), String> {
    let underlying = data
        .profile
        .goals
        .iter()
        .position(|g| g.id == goal_id)
        .ok_or("No goal with that id.")?;
    if data.profile.goals[underlying].status == "completed" {
        return Err("That goal is already complete.".into());
    }
    let text = data.profile.goals[underlying].text.clone();
    data.profile.goals[underlying].status = "completed".into();
    data.profile.goals[underlying].completed_at = Some(now());
    data.profile.updated_at = now();
    let milestone = if !data
        .milestones
        .iter()
        .any(|m| m.kind == format!("goal_{goal_id}"))
    {
        let m = learner::Milestone {
            id: new_id("mile"),
            kind: format!("goal_{goal_id}"),
            title: format!("Goal completed: {}", learner::title_from_text(&text)),
            detail: "A goal the student set and confirmed as complete.".into(),
            confetti: data.settings.celebrations,
            earned_at: now(),
        };
        data.milestones.push(m.clone());
        Some(m)
    } else {
        None
    };
    data.add_memory(
        "episodic",
        MemoryItem {
            id: new_id("mem"),
            category: "event".into(),
            title: learner::title_from_text(&format!("Goal completed: {text}")),
            text: format!("Completed goal “{text}” on {}.", today_local()),
            confidence: 0.95,
            provenance: vec![Provenance {
                source: "goal".into(),
                reference: Some(goal_id.to_string()),
                note: None,
                at: now(),
            }],
            ..Default::default()
        },
    );
    Ok((data.profile.goals[underlying].clone(), milestone))
}

async fn goal_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<GoalInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(text) = body
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "A goal needs some text.");
    };
    let result = st.learners.update(&user.username, |data| {
        if data
            .profile
            .goals
            .iter()
            .any(|g| g.status == "active" && g.text.eq_ignore_ascii_case(text))
        {
            return Err("That goal is already active.".to_string());
        }
        let goal = Goal {
            id: new_id("goal"),
            text: truncate(text, 160),
            category: body.category.clone().unwrap_or_else(|| "academic".into()),
            target_date: body
                .target_date
                .clone()
                .filter(|d| learner::parse_date(d).is_some()),
            status: "active".into(),
            created_at: now(),
            completed_at: None,
            source: "user".into(),
        };
        data.add_memory(
            "core",
            MemoryItem {
                id: new_id("mem"),
                category: "goal".into(),
                title: truncate(&goal.text, 70),
                text: goal.text.clone(),
                confidence: 0.8,
                provenance: vec![Provenance {
                    source: "user".into(),
                    reference: None,
                    note: Some("set as a goal".into()),
                    at: now(),
                }],
                tags: vec!["goal".into()],
                ..Default::default()
            },
        );
        data.profile.goals.push(goal.clone());
        data.profile.updated_at = now();
        Ok(goal)
    });
    match result {
        Ok(g) => Json(json!({ "goal": g })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

async fn goal_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<GoalInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(idx) = data.profile.goals.iter().position(|g| g.id == id) else {
            return Err("No goal with that id.".to_string());
        };
        let mut goal = data.profile.goals[idx].clone();
        apply_goal_input(data, &mut goal, &body)?;
        let new_status = body.status.clone();
        data.profile.goals[idx] = goal;
        if let Some(status) = new_status {
            if status == "completed" {
                let (goal, milestone) = complete_goal(data, &id)?;
                return Ok((goal, milestone));
            } else if matches!(status.as_str(), "active" | "paused") {
                data.profile.goals[idx].status = status;
                data.profile.goals[idx].completed_at = None;
            }
        }
        data.profile.updated_at = now();
        Ok((data.profile.goals[idx].clone(), None))
    });
    match result {
        Ok((goal, milestone)) => {
            Json(json!({ "goal": goal, "milestone": milestone })).into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn goal_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let before = data.profile.goals.len();
        data.profile.goals.retain(|g| g.id != id);
        if data.profile.goals.len() == before {
            return Err("No goal with that id.".to_string());
        }
        data.profile.updated_at = now();
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

// ---- subjects -------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SubjectInput {
    name: Option<String>,
    description: Option<String>,
    emoji: Option<String>,
    /// `#rrggbb`
    color: Option<String>,
    tutor_notes: Option<String>,
    archived: Option<bool>,
}

fn valid_hex_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit())
}

async fn subject_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SubjectInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(name) = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "A subject needs a name.");
    };
    let name = truncate(name, 60);
    let result = st.learners.update(&user.username, |data| {
        if data
            .subjects
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&name))
        {
            return Err("You already have a tutor for that subject.".to_string());
        }
        if data.subjects.len() >= 24 {
            return Err("That's a lot of subjects. Archive one first.".to_string());
        }
        let mut s = data.add_subject(&name, body.description.as_deref().unwrap_or(""));
        // add_subject returns a copy; apply the optional look to the stored subject as well.
        let emoji = body
            .emoji
            .as_deref()
            .map(|e| truncate(e.trim(), 4))
            .filter(|e| !e.is_empty());
        let color = body
            .color
            .as_deref()
            .filter(|c| valid_hex_color(c))
            .map(str::to_string);
        if emoji.is_some() || color.is_some() {
            if let Some(stored) = data.subjects.iter_mut().find(|x| x.id == s.id) {
                if let Some(e) = &emoji {
                    stored.emoji = e.clone();
                }
                if let Some(c) = &color {
                    stored.color = c.clone();
                }
                s = stored.clone();
            }
        }
        data.add_memory(
            "core",
            MemoryItem {
                id: new_id("mem"),
                category: "academic".into(),
                title: format!("Studying {}", s.name),
                text: format!("Added {} as a subject on {}.", s.name, today_local()),
                confidence: 0.85,
                provenance: vec![Provenance {
                    source: "user".into(),
                    reference: None,
                    note: None,
                    at: now(),
                }],
                ..Default::default()
            },
        );
        Ok(s)
    });
    match result {
        Ok(s) => Json(json!({ "subject": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

async fn subject_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SubjectInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        if let Some(name) = &body.name {
            let name = truncate(name, 60);
            if name.is_empty() {
                return Err("A subject needs a name.".into());
            }
            if data
                .subjects
                .iter()
                .any(|x| x.id != id && x.name.eq_ignore_ascii_case(&name))
            {
                return Err("Another subject already uses that name.".into());
            }
        }
        let Some(s) = data.subjects.iter_mut().find(|s| s.id == id) else {
            return Err("No subject with that id.".to_string());
        };
        if let Some(name) = &body.name {
            s.name = truncate(name, 60);
        }
        if let Some(d) = &body.description {
            s.description = truncate(d, 400);
        }
        if let Some(e) = &body.emoji {
            s.emoji = truncate(e, 4);
        }
        if let Some(c) = body.color.as_deref().filter(|c| valid_hex_color(c)) {
            s.color = c.to_string();
        }
        if let Some(n) = &body.tutor_notes {
            s.tutor_notes = truncate(n, 800);
        }
        if let Some(a) = body.archived {
            s.archived = a;
        }
        Ok(s.clone())
    });
    match result {
        Ok(s) => {
            // A renamed class re-files its originals under the new folder name.
            let username = user.username.clone();
            tokio::spawn(async move {
                worker::run_user_now(st, &username).await;
            });
            Json(json!({ "subject": s })).into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

// ---- memory ---------------------------------------------------------------------------

fn sort_memories(items: &[MemoryItem]) -> Vec<MemoryItem> {
    let mut v = items.to_vec();
    v.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    v
}

async fn memory_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let threads: Vec<Value> = data
        .threads
        .values()
        .map(|t| json!({
            "key": t.key,
            "subjectId": t.subject_id,
            "subjectName": t.subject_id.as_deref().and_then(|id| data.subject(id)).map(|s| s.name.clone()),
            "summary": t.summary,
            "summaryUpto": t.summary_upto,
            "messageCount": t.messages.len(),
            "updatedAt": t.updated_at,
        }))
        .collect();
    Json(json!({
        "core": sort_memories(&data.memories.core),
        "subject": sort_memories(&data.memories.subject),
        "episodic": sort_memories(&data.memories.episodic),
        "working": data.working,
        "documents": data.documents,
        "threads": threads,
        "counts": {
            "core": data.memories.core.iter().filter(|m| !m.archived).count(),
            "subject": data.memories.subject.iter().filter(|m| !m.archived).count(),
            "episodic": data.memories.episodic.iter().filter(|m| !m.archived).count(),
            "documents": data.documents.len(),
        }
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MemoryInput {
    system: Option<String>,
    title: Option<String>,
    text: Option<String>,
    category: Option<String>,
    subject_id: Option<String>,
    confidence: Option<f32>,
    pinned: Option<bool>,
    tags: Option<Vec<String>>,
}

async fn memory_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<MemoryInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(text) = body.text.as_deref().map(str::trim).filter(|s| s.len() >= 2) else {
        return json_error(StatusCode::BAD_REQUEST, "Memory text is required.");
    };
    let system = body.system.clone().unwrap_or_else(|| "core".into());
    if !matches!(system.as_str(), "core" | "subject" | "episodic") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Memory system must be core, subject or episodic.",
        );
    }
    let result = st.learners.update(&user.username, |data| {
        let subject_id = body.subject_id.clone().filter(|id| !id.is_empty());
        if system == "subject" {
            let Some(id) = &subject_id else {
                return Err("Subject memory needs a subject.".to_string());
            };
            if data.subject(id).is_none() {
                return Err("Unknown subject.".to_string());
            }
        }
        let item = MemoryItem {
            id: new_id("mem"),
            category: body.category.clone().unwrap_or_else(|| "academic".into()),
            title: body
                .title
                .as_deref()
                .map(|s| truncate(s, 100))
                .unwrap_or_default(),
            text: truncate(text, 1600),
            subject_id: if system == "core" { None } else { subject_id },
            confidence: body.confidence.unwrap_or(0.7).clamp(0.0, 1.0),
            provenance: vec![Provenance {
                source: "user".into(),
                reference: None,
                note: None,
                at: now(),
            }],
            tags: body.tags.clone().unwrap_or_default(),
            pinned: body.pinned.unwrap_or(false),
            archived: false,
            evidence_count: 1,
            created_at: now(),
            updated_at: now(),
        };
        let (id, merged) = data.add_memory(&system, item);
        let item = data
            .find_memory(&id)
            .map(|(_, m)| m.clone())
            .ok_or_else(|| "Could not save memory.".to_string())?;
        Ok((item, merged))
    });
    match result {
        Ok((item, merged)) => Json(json!({ "item": item, "merged": merged })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MemoryPatch {
    title: Option<String>,
    text: Option<String>,
    category: Option<String>,
    confidence: Option<f32>,
    pinned: Option<bool>,
    archived: Option<bool>,
}

async fn memory_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<MemoryPatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some((_, m)) = data.find_memory_mut(&id) else {
            return Err("No memory with that id.".to_string());
        };
        if let Some(t) = &body.title {
            m.title = truncate(t, 100);
        }
        if let Some(t) = &body.text {
            if t.trim().is_empty() {
                return Err("Memory text cannot be empty.".into());
            }
            m.text = truncate(t, 1600);
        }
        if let Some(c) = &body.category {
            m.category = truncate(c, 40);
        }
        if let Some(c) = body.confidence {
            m.confidence = c.clamp(0.0, 1.0);
        }
        if let Some(p) = body.pinned {
            m.pinned = p;
        }
        if let Some(a) = body.archived {
            m.archived = a;
        }
        m.updated_at = now();
        m.provenance.push(Provenance {
            source: "user".into(),
            reference: None,
            note: Some("edited by the student".into()),
            at: now(),
        });
        Ok(m.clone())
    });
    match result {
        Ok(item) => Json(json!({ "item": item })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn memory_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        if data.remove_memory(&id) {
            Ok(())
        } else {
            Err("No memory with that id.".to_string())
        }
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WorkingPatch {
    focus: Option<String>,
    open_questions: Option<Vec<String>>,
}

async fn working_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<WorkingPatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        if let Some(f) = &body.focus {
            data.working.focus = truncate(f, 500);
        }
        if let Some(q) = &body.open_questions {
            data.working.open_questions = q
                .iter()
                .map(|x| truncate(x, 200))
                .filter(|x| !x.is_empty())
                .take(12)
                .collect();
        }
        data.working.updated_at = now();
        Ok(data.working.clone())
    });
    match result {
        Ok(working) => Json(json!({ "working": working })).into_response(),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DocumentInput {
    subject_id: Option<String>,
    title: Option<String>,
    content: Option<String>,
    url: Option<String>,
    kind: Option<String>,
}

async fn documents_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(json!({ "documents": data.documents })).into_response()
}

async fn document_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<DocumentInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(title) = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "A note needs a title.");
    };
    let result = st.learners.update(&user.username, |data| {
        let subject_id = body.subject_id.clone().filter(|id| !id.is_empty());
        if let Some(id) = &subject_id
            && data.subject(id).is_none()
        {
            return Err("Unknown subject.".to_string());
        }
        let url = body
            .url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|u| u.to_string());
        if url
            .as_deref()
            .is_some_and(|u| !(u.starts_with("https://") || u.starts_with("http://")))
        {
            return Err("Links must start with http:// or https://.".to_string());
        }
        let doc = learner::Document {
            id: new_id("doc"),
            subject_id,
            title: truncate(title, 180),
            content: truncate(body.content.as_deref().unwrap_or(""), 20_000),
            url,
            kind: body
                .kind
                .clone()
                .filter(|k| matches!(k.as_str(), "note" | "link"))
                .unwrap_or_else(|| "note".into()),
            source: "user".into(),
            created_at: now(),
            updated_at: now(),
            source_kind: if body.kind.as_deref() == Some("link") {
                "link".into()
            } else {
                "note".into()
            },
            doc_type: "notes".into(),
            processing_status: "ready".into(),
            text_chars: body.content.as_deref().unwrap_or("").chars().count(),
            ..Default::default()
        };
        let out = doc.clone();
        data.documents.push(doc);
        Ok(out)
    });
    match result {
        Ok(doc) => Json(json!({ "document": doc })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn document_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<DocumentInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        if let Some(sid) = &body.subject_id {
            let sid = sid.trim();
            if !sid.is_empty() && data.subject(sid).is_none() {
                return Err("Unknown subject.".into());
            }
        }
        let Some(doc) = data.documents.iter_mut().find(|d| d.id == id) else {
            return Err("No document with that id.".into());
        };
        if let Some(t) = &body.title {
            if t.trim().is_empty() {
                return Err("A note needs a title.".into());
            }
            doc.title = truncate(t, 180);
        }
        if let Some(c) = &body.content {
            doc.content = truncate(c, 20_000);
        }
        if let Some(u) = &body.url {
            let u = u.trim();
            if u.is_empty() {
                doc.url = None;
            } else if u.starts_with("https://") || u.starts_with("http://") {
                doc.url = Some(u.to_string());
            } else {
                return Err("Links must start with http:// or https://.".into());
            }
        }
        if let Some(k) = &body.kind {
            if !matches!(k.as_str(), "note" | "link") {
                return Err("Unknown document kind.".into());
            }
            doc.kind = k.clone();
        }
        if let Some(sid) = &body.subject_id {
            doc.subject_id = if sid.trim().is_empty() {
                None
            } else {
                Some(sid.trim().to_string())
            };
        }
        doc.updated_at = now();
        Ok(doc.clone())
    });
    match result {
        Ok(doc) => Json(json!({ "document": doc })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn document_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let base = st.learners.dir().to_path_buf();
    let result = st.learners.update(&user.username, |data| {
        let Some(pos) = data.documents.iter().position(|d| d.id == id) else {
            return Err("No document with that id.".to_string());
        };
        let stored = data.documents[pos].stored_path.clone();
        data.documents.remove(pos);
        // Remove the original too, so storage stays as tidy as the library.
        if !stored.is_empty() {
            let path = base.join(&stored);
            if path.starts_with(&base) {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

// ---- threads / chat ------------------------------------------------------------------

fn resolve_tutor(data: &LearnerData, tutor: Option<&str>) -> Result<Option<String>, String> {
    let tutor = tutor.unwrap_or("general").trim();
    if tutor.is_empty() || tutor == "general" {
        return Ok(None);
    }
    if tutor == learner::SCHEDULER_THREAD {
        return Ok(Some(learner::SCHEDULER_THREAD.to_string()));
    }
    if data.subject(tutor).is_none() {
        return Err("That subject no longer exists.".into());
    }
    Ok(Some(tutor.to_string()))
}

#[derive(Deserialize)]
struct ThreadQuery {
    before: Option<usize>,
    limit: Option<usize>,
    #[serde(default)]
    thread: Option<String>,
}

fn thread_preview(thread: Option<&Thread>) -> String {
    thread
        .and_then(|t| {
            t.messages
                .iter()
                .rev()
                .find(|m| m.role == "user" || m.role == "assistant")
        })
        .map(|m| m.content.chars().take(120).collect())
        .unwrap_or_default()
}

fn thread_meta_json(data: &LearnerData, meta: &ChatThread) -> Value {
    let thread = data.thread_for_chat(&meta.id);
    json!({
        "id": meta.id,
        "title": meta.title,
        "purpose": meta.purpose,
        "emoji": meta.emoji,
        "color": meta.color,
        "main": false,
        "kind": meta.kind,
        "project": meta.project,
        "archived": meta.archived,
        "createdAt": meta.created_at,
        "updatedAt": thread.map(|t| t.updated_at).unwrap_or(meta.updated_at),
        "messageCount": thread.map(|t| t.messages.iter().filter(|m| m.role != "divider").count()).unwrap_or(0),
        "preview": thread_preview(thread),
    })
}

fn main_thread_json(data: &LearnerData) -> Value {
    let thread = data.thread_for_chat(learner::GENERAL_THREAD);
    json!({
        "id": learner::GENERAL_THREAD,
        "title": "Chalk",
        "purpose": "Your main conversation",
        "emoji": "",
        "color": "mint",
        "main": true,
        "archived": false,
        "createdAt": data.created_at,
        "updatedAt": thread.map(|t| t.updated_at).unwrap_or(data.updated_at),
        "messageCount": thread.map(|t| t.messages.iter().filter(|m| m.role != "divider").count()).unwrap_or(0),
        "preview": thread_preview(thread),
    })
}

fn threads_json(data: &LearnerData, with_build: bool) -> Vec<Value> {
    let mut sub: Vec<&ChatThread> = data
        .chat_threads
        .iter()
        .filter(|t| !t.archived && (with_build || t.id != learner::BUILD_THREAD))
        .collect();
    sub.sort_by(|a, b| {
        // The Build thread always sits right after the main conversation.
        let a_build = a.id == learner::BUILD_THREAD;
        let b_build = b.id == learner::BUILD_THREAD;
        if a_build != b_build {
            return b_build.cmp(&a_build);
        }
        let au = data
            .thread_for_chat(&a.id)
            .map(|t| t.updated_at)
            .unwrap_or(0);
        let bu = data
            .thread_for_chat(&b.id)
            .map(|t| t.updated_at)
            .unwrap_or(0);
        bu.cmp(&au)
    });
    let mut out = vec![main_thread_json(data)];
    out.extend(sub.into_iter().map(|m| thread_meta_json(data, m)));
    out
}

/// Does this person have Build Pro right now? Only they get the Build thread.
fn has_build_thread(st: &AppState, username: &str) -> bool {
    buildpro::pro_state(&st.entitlements, username) == buildpro::ProState::Active
}

/// Creates the Build thread the first time a Pro person needs it.
fn ensure_build_thread(st: &AppState, username: &str) {
    if !has_build_thread(st, username) {
        return;
    }
    let exists = st
        .learners
        .read(username, |d| d.chat_threads.iter().any(|t| t.id == learner::BUILD_THREAD && !t.archived))
        .unwrap_or(true);
    if !exists {
        let _ = st.learners.update(username, |d| {
            d.ensure_build_thread();
            Ok(())
        });
    }
}

/// The Build thread is for Chalk Pro only; anyone else asking for it gets the usual "gone".
fn check_build_thread(st: &AppState, username: &str, thread_id: &str) -> Result<(), String> {
    if thread_id == learner::BUILD_THREAD && !has_build_thread(st, username) {
        return Err("That thread no longer exists. Choose another one.".to_string());
    }
    Ok(())
}

async fn threads_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    ensure_build_thread(&st, &user.username);
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    // The Build planner lives in the Build tab, not among the chat threads.
    Json(json!({ "threads": threads_json(&data, false) })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ThreadInput {
    #[serde(default)]
    title: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    emoji: String,
    #[serde(default)]
    color: String,
    /// The Build thread's project. Ignored by every other thread.
    #[serde(default)]
    project: Option<String>,
    /// Build thread only: clear the conversation and start a fresh context (a new plan).
    #[serde(default)]
    reset: bool,
}

async fn thread_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ThreadInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let title = body.title.trim().to_string();
    if title.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Give the thread a name.");
    }
    if title.chars().count() > 60 {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Keep the thread name under 60 characters.",
        );
    }
    let result = st.learners.update(&user.username, move |d| {
        if d.chat_threads.iter().filter(|t| !t.archived && t.kind != "build").count() >= 24 {
            return Err("You can have up to 24 sub-threads. Archive one first.".to_string());
        }
        let thread = d.add_chat_thread(&title, &body.purpose, &body.emoji, &body.color);
        Ok(thread_meta_json(d, &thread))
    });
    match result {
        Ok(v) => Json(json!({ "thread": v })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn thread_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ThreadInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, move |d| {
        let Some(meta) = d.chat_thread_mut(&id) else {
            return Err("No thread with that id.".to_string());
        };
        if meta.kind == "build" {
            // Only the project can change here.
            if let Some(project) = &body.project {
                meta.project = project.trim().chars().take(80).collect();
            }
            meta.updated_at = now();
            let meta = meta.clone();
            if body.reset {
                let t = now();
                let thread = d.thread_for_chat_mut(&meta.id);
                thread.messages.clear();
                thread.summary.clear();
                thread.summary_upto = 0;
                thread.context_started_at = t;
                thread.context_epoch = thread.context_epoch.wrapping_add(1);
                thread.updated_at = t;
            }
            return Ok(thread_meta_json(d, &meta));
        }
        if !body.title.trim().is_empty() {
            meta.title = body.title.trim().chars().take(60).collect();
        }
        meta.purpose = body.purpose.trim().chars().take(500).collect();
        meta.emoji = body.emoji.trim().chars().take(4).collect();
        if matches!(body.color.as_str(), "mint" | "coral" | "lilac" | "sun") {
            meta.color = body.color.clone();
        }
        meta.updated_at = now();
        let meta = meta.clone();
        Ok(thread_meta_json(d, &meta))
    });
    match result {
        Ok(v) => Json(json!({ "thread": v })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn thread_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, move |d| {
        let Some(meta) = d.chat_thread_mut(&id) else {
            return Err("No thread with that id.".to_string());
        };
        if meta.kind == "build" {
            return Err("The Build thread can't be archived.".to_string());
        }
        meta.archived = true;
        meta.updated_at = now();
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ContextResetInput {
    #[serde(default)]
    thread: String,
    #[serde(default)]
    title: String,
}

async fn thread_context_reset(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ContextResetInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let requested = body.thread.clone();
    let title = if body.title.trim().is_empty() {
        "New topic".to_string()
    } else {
        body.title.trim().chars().take(90).collect::<String>()
    };
    let title_for_db = title.clone();
    let result = st.learners.update(&user.username, move |d| {
        let thread_id = d.resolve_chat_thread(Some(&requested))?;
        let t = now();
        let main = thread_id == learner::GENERAL_THREAD;
        {
            let thread = d.thread_for_chat_mut(&thread_id);
            thread.context_started_at = t;
            thread.context_epoch = thread.context_epoch.saturating_add(1);
            thread.summary.clear();
            thread.summary_upto = thread.messages.len();
            thread.messages.push(StoredMessage {
                id: new_id("msg"),
                role: "divider".into(),
                content: title_for_db.clone(),
                at: t,
                ..Default::default()
            });
            thread.updated_at = t;
        }
        if main {
            d.life.context_started_at = t;
            d.life.context_epoch = d.life.context_epoch.saturating_add(1);
        }
        d.updated_at = t;
        Ok(thread_id)
    });
    match result {
        Ok(thread_id) => {
            Json(json!({ "ok": true, "thread": thread_id, "title": title })).into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize)]
struct CallEndInput {
    #[serde(default)]
    thread: String,
    #[serde(default)]
    seconds: u64,
}

/// A Chalk call ended. Leave "Call · 4:12" in the conversation as a divider. This does not
/// touch the model's context: the spoken turns are ordinary messages in the same thread.
async fn call_end(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CallEndInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let label = format!("Call · {}:{:02}", body.seconds / 60, body.seconds % 60);
    let requested = body.thread.clone();
    let result = st.learners.update(&user.username, move |d| {
        let thread_id = d.resolve_chat_thread(Some(&requested))?;
        let t = now();
        let thread = d.thread_for_chat_mut(&thread_id);
        thread.messages.push(StoredMessage {
            id: new_id("msg"),
            role: "divider".into(),
            content: label.clone(),
            at: t,
            ..Default::default()
        });
        thread.updated_at = t;
        Ok(thread_id)
    });
    match result {
        Ok(thread_id) => Json(json!({ "ok": true, "thread": thread_id })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn thread_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ThreadQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let thread_id = match data.resolve_chat_thread(q.thread.as_deref()) {
        Ok(id) => id,
        Err(e) => return json_error(StatusCode::NOT_FOUND, e),
    };
    if let Err(e) = check_build_thread(&st, &user.username, &thread_id) {
        return json_error(StatusCode::NOT_FOUND, e);
    }
    let limit = q.limit.unwrap_or(120).clamp(1, 300);
    let thread = data.thread_for_chat(&thread_id);
    let total = thread.map(|t| t.messages.len()).unwrap_or(0);
    let end = q.before.unwrap_or(total).min(total);
    let start = end.saturating_sub(limit);
    let messages: Vec<StoredMessage> = thread
        .map(|t| t.messages[start..end].to_vec())
        .unwrap_or_default()
        .into_iter()
        .map(|mut message| {
            chalk_canvas::cards::repair_stored_segments(&mut message);
            message
        })
        .collect();
    let thread_key = LearnerData::chat_thread_key(&thread_id);
    let active_turn = st.turns.active(&user.username, &thread_key).map(|t| {
        json!({
            "id": t.id,
            "startedAt": t.started,
            "status": t.activity_json(),
        })
    });
    let meta = if thread_id == learner::GENERAL_THREAD {
        main_thread_json(&data)
    } else {
        data.chat_thread(&thread_id)
            .map(|m| thread_meta_json(&data, m))
            .unwrap_or_else(|| json!({ "id": thread_id, "main": false }))
    };
    let memory_chars = memory::stats(&st.learners, &user.username, &thread_id).1;
    Json(json!({
        "thread": meta,
        "messages": messages,
        "summary": thread.map(|t| t.summary.clone()).unwrap_or_default(),
        "total": total,
        "start": start,
        "hasMore": start > 0,
        "activeTurn": active_turn,
        "heartbeat": heartbeat::status_json(&data),
        "memory": { "chars": memory_chars, "scope": thread_id },
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryInput {
    tutor: Option<String>,
    summary: String,
}

async fn thread_summary_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SummaryInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let subject_id = resolve_tutor(data, body.tutor.as_deref())?;
        let thread = data.thread_mut(subject_id.as_deref());
        thread.summary = truncate(&body.summary, 4000);
        thread.updated_at = now();
        Ok(thread.summary.clone())
    });
    match result {
        Ok(s) => Json(json!({ "summary": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatRequest {
    #[serde(default)]
    message: String,
    /// `general` or a `th_…` sub-thread id.
    #[serde(default)]
    thread: String,
    /// Client-generated id so Stop works even before the response headers arrive.
    turn_id: Option<String>,
    /// Pictures to send with this message. Only used when the selected model can see them.
    #[serde(default)]
    images: Vec<ImageInput>,
    /// The message was spoken on a Chalk call and the reply will be read aloud.
    #[serde(default)]
    voice: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageInput {
    mime: String,
    /// Bare base64 (no `data:` prefix).
    data: String,
    #[serde(default)]
    name: String,
}

const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BASE64: usize = 4 * 1024 * 1024;
const MAX_IMAGE_TOTAL: usize = 8 * 1024 * 1024;

fn clean_images(input: Vec<ImageInput>) -> Result<Vec<learner::StoredImage>, String> {
    if input.len() > MAX_IMAGES {
        return Err(format!("Attach up to {MAX_IMAGES} images at a time."));
    }
    let mut out = Vec::with_capacity(input.len());
    let mut total = 0usize;
    for image in input {
        let mime = image.mime.trim().to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "image/jpeg"
                | "image/png"
                | "image/webp"
                | "image/gif"
                | "image/heic"
                | "image/heif"
                | "image/bmp"
        ) {
            return Err(
                "That file type isn't supported. Use a JPEG, PNG, WebP, GIF or HEIC image.".into(),
            );
        }
        let data: String = image.data.chars().filter(|c| !c.is_whitespace()).collect();
        if data.is_empty() {
            return Err("One of those images was empty.".into());
        }
        if !data
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_'))
        {
            return Err("That image wasn't valid base64.".into());
        }
        if data.len() > MAX_IMAGE_BASE64 {
            return Err("That image is too large. Keep each one under about 3 MB.".into());
        }
        total += data.len();
        if total > MAX_IMAGE_TOTAL {
            return Err("Those images add up to too much. Attach fewer or smaller images.".into());
        }
        out.push(learner::StoredImage {
            mime,
            data,
            name: image.name.chars().take(80).collect(),
        });
    }
    Ok(out)
}

async fn chat(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ChatRequest>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    remember_client_tz(&st, &user.username, &headers);
    migrate_canvas_connection(&st, &user.username);
    let message = req.message.trim().to_string();
    let images = match clean_images(req.images) {
        Ok(images) => images,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    if message.is_empty() && images.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Type a message first.");
    }
    if message.chars().count() > 8000 {
        return json_error(StatusCode::BAD_REQUEST, "That message is too long.");
    }
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let thread_id = match data.resolve_chat_thread(Some(req.thread.as_str())) {
        Ok(id) => id,
        Err(e) => return json_error(StatusCode::NOT_FOUND, e),
    };
    if let Err(e) = check_build_thread(&st, &user.username, &thread_id) {
        return json_error(StatusCode::NOT_FOUND, e);
    }
    let thread_key = LearnerData::chat_thread_key(&thread_id);
    if let Some(active) = st.turns.active(&user.username, &thread_key) {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Chalk is still working on the last message. Wait for it to finish or press Stop.",
                "activeTurnId": active.id,
            })),
        )
            .into_response();
    }
    let (model, model_note) = match runnable_model(&st, &user.username, &data.settings.model).await {
        Ok(m) => m,
        Err(e) => return json_error(StatusCode::SERVICE_UNAVAILABLE, e),
    };
    if !images.is_empty() && !models::active_vision(&model).await {
        return json_error(
            StatusCode::BAD_REQUEST,
            "The selected model can't see images. Choose an OpenCode model with image support in Model settings.",
        );
    }
    // Usage limits: one place, shared by every client. Counting happens only once the message
    // is certain to start a turn.
    if let Err(hit) = st.usage.check(&user.username, usage::Metric::ModelTokens, 1) {
        return limit_response(&hit);
    }
    if !images.is_empty() {
        if let Err(hit) = st
            .usage
            .check(&user.username, usage::Metric::Images, images.len() as u64)
        {
            return limit_response(&hit);
        }
    }
    if let Err(hit) = st.usage.consume(&user.username, usage::Metric::ChatMessages, 1) {
        return limit_response(&hit);
    }
    if !images.is_empty() {
        let _ = st
            .usage
            .consume(&user.username, usage::Metric::Images, images.len() as u64);
    }
    let turn = match st
        .turns
        .start(&user.username, &thread_key, req.turn_id.as_deref())
    {
        Ok(t) => t,
        Err(active_id) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "Chalk is still working on the last message. Wait for it to finish or press Stop.",
                    "activeTurnId": active_id,
                })),
            )
                .into_response();
        }
    };
    let ctx = AgentCtx {
        st: st.clone(),
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        thread_id,
        model,
        model_note,
        voice: req.voice,
    };
    let turn_id = turn.id.clone();
    let started_at = turn.started;
    // The run belongs to the server. The browser only attaches to the event stream, so a
    // reload, a network drop or a second tab never stops or owns the model work.
    agent::spawn_chat(ctx, message, images, turn);
    Json(json!({ "turnId": turn_id, "startedAt": started_at })).into_response()
}

#[derive(Deserialize)]
struct TurnQuery {
    offset: Option<usize>,
}

/// Re-attach to a turn after a reload: replay what already happened, then go live.
async fn chat_turn(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<TurnQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(turn) = st.turns.get(&user.username, &id) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "That reply has finished. Reload the conversation to see it.",
        );
    };
    turn.response(q.offset.unwrap_or(0))
}

#[derive(Deserialize)]
struct StopTurnRequest {
    turn: String,
}

/// The student pressed Stop. Keep the partial reply, but end the run.
async fn chat_stop(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<StopTurnRequest>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.turns.get(&user.username, &req.turn) {
        Some(turn) => {
            turn.cancel();
            Json(json!({ "ok": true })).into_response()
        }
        None => json_error(StatusCode::NOT_FOUND, "That reply is no longer running."),
    }
}

/// Lightweight server-owned status for the chat header and activity row. The browser only
/// reads this; it never decides whether a turn is running.
#[derive(Deserialize, Default)]
struct ActivityQuery {
    #[serde(default)]
    thread: Option<String>,
}

async fn activity_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ActivityQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let thread_id = data
        .resolve_chat_thread(q.thread.as_deref())
        .unwrap_or_else(|_| learner::GENERAL_THREAD.to_string());
    let thread_key = LearnerData::chat_thread_key(&thread_id);
    let active = st.turns.active(&user.username, &thread_key).map(|t| {
        json!({
            "id": t.id,
            "startedAt": t.started,
            "status": t.activity_json(),
        })
    });
    let last = data
        .thread_for_chat(&thread_id)
        .and_then(|t| t.messages.last())
        .map(|m| json!({ "id": m.id, "role": m.role, "at": m.at, "proactive": m.proactive }));
    Json(json!({
        "activeTurn": active,
        "lastMessage": last,
        "thread": thread_id,
        "serverNow": now(),
    }))
    .into_response()
}

// ---- models ----------------------------------------------------------------------------

/// The model this student chats with right now: their choice if it's installed; otherwise
/// start installing it and use the default (or any installed model) in the meantime.
async fn runnable_model(
    st: &Arc<AppState>,
    username: &str,
    selected: &str,
) -> Result<(ModelClient, Option<String>), String> {
    let wanted = st.model_for_user(username, selected);
    if wanted.provider == model::Provider::MistralRs {
        let engine = st.inference.status();
        if engine.ready
            && engine
                .model
                .as_deref()
                .is_some_and(|m| models::same_model(m, &wanted.model))
        {
            return Ok((wanted, None));
        }
        // Not loaded yet (first message after a restart, or the model was just switched). Start
        // loading and let the chat wait for it rather than failing: the engine's stream waits for
        // readiness and retries a failed load on its own.
        st.inference.ensure_loaded(&wanted.model);
        let label = models::catalog_label(&wanted.model);
        let note = if engine.phase == "downloading" {
            format!("Downloading {label} first. This only happens once.")
        } else {
            format!("Loading {label}. The first message after a restart takes a minute.")
        };
        return Ok((wanted, Some(note)));
    }
    if wanted.provider != model::Provider::Ollama {
        return Ok((wanted, None));
    }
    let have = match models::installed(&wanted).await {
        Ok(h) => h,
        // Can't list models (Ollama down): let the chat itself report the connection problem.
        Err(_) => return Ok((wanted, None)),
    };
    let is_there = |id: &str| have.iter().any(|(n, _)| models::same_model(n, id));
    if is_there(&wanted.model) {
        return Ok((wanted, None));
    }
    st.installer.start(&wanted, &wanted.model);
    let pct = st
        .installer
        .state(&wanted.model)
        .map(|p| p.percent.round() as i32)
        .unwrap_or(0);
    let label = models::catalog_entry(&wanted.model)
        .map(|c| c.label.to_string())
        .unwrap_or_else(|| wanted.model.clone());
    // Any installed model that can run tools will do for now; prefer the server default.
    let fallback = std::iter::once(st.current_model().model)
        .chain(models::CATALOG.iter().map(|c| c.id.to_string()))
        .find(|id| is_there(id) && !models::same_model(id, &wanted.model));
    match fallback {
        Some(id) => {
            let note = format!("{label} is installing ({pct}%). Using {id} until it's ready.");
            Ok((st.model_for_user(username, &id), Some(note)))
        }
        None => Err(format!(
            "{label} is still installing ({pct}%). Chalk will be ready as soon as the download finishes — this only happens once."
        )),
    }
}

/// The listing payload for the current engine and student.
async fn current_listing(st: &Arc<AppState>, selected: &str) -> Value {
    let client = st.current_model();
    let active = st.model_for(selected).model;
    models::listing(
        &client,
        &st.installer,
        &st.inference,
        &active,
        &client.model,
    )
    .await
}

async fn models_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(current_listing(&st, &data.settings.model).await).into_response()
}

#[derive(Deserialize)]
struct ModelInput {
    model: String,
}

#[derive(Deserialize)]
struct ProviderInput {
    provider: String,
}

async fn models_provider(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ProviderInput>,
) -> Response {
    // Engine and model are server-wide and decide what every account runs on (and what Chalk
    // Pro routing can override), so only the owner may change them.
    let user = match entitlements::require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some(provider) = model::Provider::from_id(&body.provider) else {
        return json_error(StatusCode::BAD_REQUEST, "Unknown model engine.");
    };
    if !provider.enabled() {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!(
                "{} is turned off on this server. Set {} to turn it on.",
                provider.label(),
                match provider {
                    model::Provider::MistralRs => "MISTRALRS_ENABLED=1",
                    _ => "OLLAMA_ENABLED=1",
                }
            ),
        );
    }
    if !provider.switchable() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "That model engine is configured on the server, not in the app.",
        );
    }
    if provider == model::Provider::OpenCode && !model::opencode_configured() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "OpenCode Go needs an API key. Add it in Settings → OpenCode Go.",
        );
    }
    let current = st.current_model();
    if provider == current.provider {
        if provider == model::Provider::MistralRs {
            st.inference.ensure_loaded(&current.model);
            st.inference.prefetch_missing();
        }
        return Json(current_listing(&st, &data.settings.model).await).into_response();
    }
    if provider == model::Provider::MistralRs {
        // Reuse Ollama's downloaded weights before the engine decides to download anything.
        if let Err(e) = st.inference.import_ollama().await {
            eprintln!("chalk: {e}");
        }
        let (_, saved, _) = st.store.model_prefs();
        let id = saved
            .filter(|id| {
                models::catalog_entry(id).is_some() || st.inference.local_model(id).is_some()
            })
            .unwrap_or_else(|| models::DEFAULT_MODEL.to_string());
        st.set_provider(provider, Some(&id));
        st.inference.prefetch_missing();
        if let Err(e) = st.store.set_model_prefs(provider.id(), Some(&id)) {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Couldn't save the engine choice: {e}"),
            );
        }
    } else if provider == model::Provider::OpenCode {
        let (_, _, saved) = st.store.model_prefs();
        let id = saved
            .filter(|id| models::valid_model_name(id))
            .unwrap_or_else(|| model::OPENCODE_DEFAULT_MODEL.to_string());
        st.set_provider(provider, Some(&id));
        if let Err(e) = st.store.set_model_prefs(provider.id(), Some(&id)) {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Couldn't save the engine choice: {e}"),
            );
        }
    } else {
        st.set_provider(provider, None);
        if let Err(e) = st.store.set_model_prefs(provider.id(), None) {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Couldn't save the engine choice: {e}"),
            );
        }
    }
    Json(current_listing(&st, &data.settings.model).await).into_response()
}

async fn models_select(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ModelInput>,
) -> Response {
    // Engine and model are server-wide and decide what every account runs on (and what Chalk
    // Pro routing can override), so only the owner may change them.
    let user = match entitlements::require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let client = st.current_model();
    let id = body.model.trim().to_string();
    if !models::valid_model_name(&id) {
        return json_error(StatusCode::BAD_REQUEST, "That isn't a valid model name.");
    }
    match client.provider {
        model::Provider::MistralRs => {
            if models::catalog_entry(&id).is_none() && st.inference.local_model(&id).is_none() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "That model isn't available. Pick one from the list.",
                );
            }
            st.select_server_model(model::Provider::MistralRs, &id);
            if let Err(e) = st.store.set_model_prefs("mistralrs", Some(&id)) {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Couldn't save the model choice: {e}"),
                );
            }
            let data = match load_data(&st, &user.username) {
                Ok(d) => d,
                Err(r) => return r,
            };
            let mut listing = current_listing(&st, &data.settings.model).await;
            listing["ready"] = json!(false);
            Json(listing).into_response()
        }
        model::Provider::OpenCode => {
            if !model::opencode_configured() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "OpenCode Go needs an API key. Add it in Settings → OpenCode Go.",
                );
            }
            st.select_server_model(model::Provider::OpenCode, &id);
            if let Err(e) = st.store.set_model_prefs("opencode", Some(&id)) {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Couldn't save the model choice: {e}"),
                );
            }
            let data = match load_data(&st, &user.username) {
                Ok(d) => d,
                Err(r) => return r,
            };
            Json(current_listing(&st, &data.settings.model).await).into_response()
        }
        model::Provider::Ollama => {
            // Starts the download when the model isn't installed yet.
            let ready = match models::ensure_installed(&client, &st.installer, &id).await {
                Ok(r) => r,
                Err(e) => return json_error(StatusCode::BAD_GATEWAY, e),
            };
            let saved = id.clone();
            if let Err(e) = st.learners.update(&user.username, move |d| {
                d.settings.model = saved;
                Ok(())
            }) {
                return learner_error(e);
            }
            let mut listing = current_listing(&st, &id).await;
            listing["ready"] = json!(ready);
            Json(listing).into_response()
        }
        model::Provider::OpenAi => json_error(
            StatusCode::BAD_REQUEST,
            "This server uses one configured model; it can't be switched here.",
        ),
    }
}

async fn models_install(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ModelInput>,
) -> Response {
    // Engine and model are server-wide and decide what every account runs on (and what Chalk
    // Pro routing can override), so only the owner may change them.
    let user = match entitlements::require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let client = st.current_model();
    let id = body.model.trim().to_string();
    if !models::valid_model_name(&id) {
        return json_error(StatusCode::BAD_REQUEST, "That isn't a valid model name.");
    }
    match client.provider {
        model::Provider::MistralRs => {
            if models::catalog_entry(&id).is_none() && st.inference.local_model(&id).is_none() {
                return json_error(StatusCode::BAD_REQUEST, "That model isn't available.");
            }
            st.select_server_model(model::Provider::MistralRs, &id);
            if let Err(e) = st.store.set_model_prefs("mistralrs", Some(&id)) {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Couldn't save the model choice: {e}"),
                );
            }
        }
        model::Provider::Ollama => {
            if let Err(e) = models::ensure_installed(&client, &st.installer, &id).await {
                return json_error(StatusCode::BAD_GATEWAY, e);
            }
        }
        model::Provider::OpenAi | model::Provider::OpenCode => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Models can only be installed through Ollama or mistral.rs.",
            );
        }
    }
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(current_listing(&st, &data.settings.model).await).into_response()
}

// ---- OpenCode Go (owner only) ---------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpencodeKeyInput {
    api_key: String,
}

/// Only the owner (`entitlements::is_owner`) can write the API key, restart the server, switch
/// the model engine or choose the server's model. `401` when signed out, `403` for anyone else.
fn owner_only(st: &Arc<AppState>, headers: &HeaderMap) -> Result<(), Response> {
    entitlements::require_owner(st, headers).map(|_| ())
}

async fn opencode_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = owner_only(&st, &headers) {
        return r;
    }
    let key = model::opencode_key();
    let current = st.current_model();
    Json(json!({
        "configured": key.is_some(),
        "hint": key.as_deref().map(token_hint).unwrap_or_default(),
        "endpoint": model::opencode_url(),
        "model": model::opencode_model(),
        "provider": current.provider.label(),
        "providerId": current.provider.id(),
        "selected": current.provider == model::Provider::OpenCode,
    }))
    .into_response()
}

async fn opencode_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<OpencodeKeyInput>,
) -> Response {
    if let Err(r) = owner_only(&st, &headers) {
        return r;
    }
    let key = body.api_key.trim();
    if !valid_opencode_key(key) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "That doesn't look like an OpenCode Go API key. Paste the whole key without spaces or quotes.",
        );
    }
    if let Err(e) = write_env_value(Path::new(".env"), "OPENCODE_API_KEY", key) {
        eprintln!("chalk: couldn't save OPENCODE_API_KEY: {e}");
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Couldn't write .env. Check the server log.",
        );
    }
    schedule_restart();
    Json(json!({ "saved": true, "restarting": true })).into_response()
}

fn valid_opencode_key(key: &str) -> bool {
    (8..=512).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Replace (or append) one KEY=value line in `.env` without touching anything else.
fn write_env_value(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let current = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut out = String::with_capacity(current.len() + key.len() + value.len() + 2);
    let mut replaced = false;
    for line in current.lines() {
        let trimmed = line.trim_start();
        let candidate = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let name = candidate.split('=').next().unwrap_or("").trim();
        if name == key {
            if replaced {
                continue;
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
            out.push('\n');
            replaced = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !replaced {
        out.push_str(key);
        out.push('=');
        out.push_str(value);
        out.push('\n');
    }

    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".env.chalk-{}-{stamp}.tmp", std::process::id()));
    std::fs::write(&tmp, out)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Restart after the response has been written so a changed `.env` takes effect.
///
/// Under `chalk-service.sh` the server is a child of the supervisor, which systemd restarts
/// whenever it exits. Stopping the supervisor therefore restarts the whole service with `.env`
/// re-read from scratch. Run by hand, the server re-execs itself with `.env` reloaded.
fn schedule_restart() {
    if let Some(supervisor) = env::var("CHALK_SUPERVISOR_PID")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        tokio::spawn(async move {
            // Let the HTTP response reach the browser before the service goes down.
            tokio::time::sleep(Duration::from_millis(1200)).await;
            let result = tokio::process::Command::new("kill")
                .arg("-TERM")
                .arg(supervisor.to_string())
                .status()
                .await;
            if !matches!(result, Ok(status) if status.success()) {
                eprintln!("chalk: couldn't ask the service supervisor (pid {supervisor}) to restart");
            }
        });
        return;
    }

    let Ok(exe) = env::current_exe() else {
        eprintln!("chalk: couldn't find the server binary to restart");
        return;
    };
    let Ok(cwd) = env::current_dir() else {
        eprintln!("chalk: couldn't find the server directory to restart");
        return;
    };
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .arg("-c")
        .arg("sleep 3; cd \"$CHALK_RESTART_DIR\" || exit 1; set -a; [ -f .env ] && . ./.env; set +a; exec \"$CHALK_RESTART_EXE\"")
        .env("CHALK_RESTART_EXE", exe)
        .env("CHALK_RESTART_DIR", cwd);
    match cmd.spawn() {
        Ok(_) => {
            // The shell above starts the replacement a moment after this process exits.
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(1200)).await;
                std::process::exit(0);
            });
        }
        Err(e) => eprintln!("chalk: couldn't schedule a restart: {e}"),
    }
}

// ---- calendar ------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct EventInput {
    title: Option<String>,
    date: Option<String>,
    start_time: Option<String>,
    end_time: Option<String>,
    kind: Option<String>,
    subject_id: Option<String>,
    notes: Option<String>,
    location: Option<String>,
    recurrence: Option<String>,
    recurrence_until: Option<String>,
    reminder_minutes: Option<Value>,
    confirmed: Option<bool>,
    completed: Option<bool>,
    force: Option<bool>,
}

fn valid_time(s: &str) -> bool {
    let Some((h, m)) = s.split_once(':') else {
        return false;
    };
    matches!((h.parse::<u32>(), m.parse::<u32>()), (Ok(h), Ok(m)) if h < 24 && m < 60)
}

fn apply_event_input(
    data: &LearnerData,
    e: &mut CalendarEvent,
    input: &EventInput,
) -> Result<(), String> {
    let old_date = e.date.clone();
    let old_start = e.start_time.clone();
    let old_end = e.end_time.clone();
    let old_rec = e.recurrence.clone();
    if let Some(t) = &input.title {
        let t = t.trim();
        if t.is_empty() {
            return Err("An event needs a title.".into());
        }
        e.title = truncate(t, 180);
    }
    if let Some(d) = &input.date {
        if learner::parse_date(d).is_none() {
            return Err("Event date must be YYYY-MM-DD.".into());
        }
        e.date = d.clone();
    }
    if let Some(t) = &input.start_time {
        let t = t.trim();
        if t.is_empty() {
            e.start_time = None;
        } else if valid_time(t) {
            e.start_time = Some(t.to_string());
        } else {
            return Err("Start time must be HH:MM.".into());
        }
    }
    if let Some(t) = &input.end_time {
        let t = t.trim();
        if t.is_empty() {
            e.end_time = None;
        } else if valid_time(t) {
            e.end_time = Some(t.to_string());
        } else {
            return Err("End time must be HH:MM.".into());
        }
    }
    if let (Some(s), Some(en)) = (&e.start_time, &e.end_time)
        && en <= s
    {
        return Err("End time must be after start time.".into());
    }
    if let Some(k) = &input.kind {
        if !matches!(
            k.as_str(),
            "event"
                | "appointment"
                | "task"
                | "reminder"
                | "deadline"
                | "travel"
                | "focus"
                | "personal"
                | "other"
                | "assignment"
                | "exam"
                | "study"
                | "commitment"
        ) {
            return Err("Unknown event kind.".into());
        }
        e.kind = k.clone();
    }
    if let Some(id) = &input.subject_id {
        let id = id.trim();
        if id.is_empty() {
            e.subject_id = None;
        } else if data.subject(id).is_some() {
            e.subject_id = Some(id.to_string());
        } else {
            return Err("Unknown subject.".into());
        }
    }
    if let Some(n) = &input.notes {
        e.notes = truncate(n, 1000);
    }
    if let Some(l) = &input.location {
        e.location = truncate(l, 300);
    }
    if let Some(r) = &input.recurrence {
        if !matches!(
            r.as_str(),
            "none" | "daily" | "weekly" | "monthly" | "weekdays"
        ) {
            return Err("Unknown recurrence.".into());
        }
        e.recurrence = r.clone();
        if r == "none" {
            e.recurrence_until = None;
        }
    }
    if let Some(d) = &input.recurrence_until {
        if d.trim().is_empty() {
            e.recurrence_until = None;
        } else if learner::parse_date(d).is_some() {
            e.recurrence_until = Some(d.clone());
        } else {
            return Err("Recurrence end date must be YYYY-MM-DD.".into());
        }
    }
    if let Some(value) = &input.reminder_minutes {
        if value.is_null() {
            e.reminder_minutes = None;
        } else if let Some(m) = value.as_i64() {
            e.reminder_minutes = Some((m as i32).clamp(0, 10_080));
        } else {
            return Err("Reminder must be a number of minutes or null.".into());
        }
    }
    if let Some(c) = input.confirmed {
        e.confirmed = c;
    } else if old_date != e.date
        || old_start != e.start_time
        || old_end != e.end_time
        || old_rec != e.recurrence
    {
        // Editing the date/time in the calendar is itself a confirmation.
        e.confirmed = true;
    }
    if let Some(c) = input.completed {
        e.completed = c;
    }
    e.updated_at = now();
    Ok(())
}

fn conflict_response(conflicts: &[learner::Conflict]) -> Response {
    let names = conflicts
        .iter()
        .take(3)
        .map(|c| c.title.clone())
        .collect::<Vec<_>>()
        .join(", ");
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": format!("That overlaps with {names}. Choose another time or confirm the overlap."),
            "conflicts": conflicts,
        })),
    ).into_response()
}

fn month_range() -> (String, String) {
    let today = Local::now().date_naive();
    let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
    let next = if today.month() == 12 {
        NaiveDate::from_ymd_opt(today.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(today.year(), today.month() + 1, 1)
    }
    .unwrap_or(first);
    (
        first.format("%Y-%m-%d").to_string(),
        (next - chrono::Duration::days(1))
            .format("%Y-%m-%d")
            .to_string(),
    )
}

#[derive(Deserialize, Default)]
struct RangeQuery {
    from: Option<String>,
    to: Option<String>,
}

async fn calendar_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<RangeQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let (default_from, default_to) = month_range();
    let from = q
        .from
        .filter(|d| learner::parse_date(d).is_some())
        .unwrap_or(default_from);
    let to =
        q.to.filter(|d| learner::parse_date(d).is_some())
            .unwrap_or(default_to);
    if to < from {
        return json_error(
            StatusCode::BAD_REQUEST,
            "The end date is before the start date.",
        );
    }
    let mut events: Vec<CalendarEvent> = Vec::new();
    for e in &data.events {
        for date in learner::expand_dates(e, &from, &to) {
            let mut occ = e.clone();
            occ.date = date;
            events.push(occ);
        }
    }
    events.sort_by(|a, b| {
        a.date
            .cmp(&b.date)
            .then_with(|| a.start_time.cmp(&b.start_time))
    });
    let sessions: Vec<StudySession> = data
        .sessions
        .iter()
        .filter(|s| {
            let Some(d) = &s.scheduled_date else {
                return false;
            };
            d >= &from
                && d <= &to
                && matches!(
                    s.status.as_str(),
                    "scheduled" | "active" | "paused" | "completed"
                )
        })
        .cloned()
        .collect();
    let proposals: Vec<Value> = data
        .proposals
        .iter()
        .filter(|p| p.status == "pending" || p.resolved_at.is_some_and(|t| now() - t < 7 * 86_400))
        .map(|p| {
            json!({
                "id": p.id,
                "action": p.action,
                "eventId": p.event_id,
                "event": p.event,
                "reason": p.reason,
                "status": p.status,
                "createdAt": p.created_at,
                "resolvedAt": p.resolved_at,
                "result": p.result,
                "summary": tools::proposal_summary(&data, p),
            })
        })
        .collect();
    Json(json!({
        "from": from,
        "to": to,
        "events": events,
        "sessions": sessions,
        "proposals": proposals,
        "pendingProposalCount": data.proposals.iter().filter(|p| p.status == "pending").count(),
    }))
    .into_response()
}

async fn calendar_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<EventInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some(title) = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "An event needs a title.");
    };
    let Some(date) = body
        .date
        .clone()
        .filter(|d| learner::parse_date(d).is_some())
    else {
        return json_error(StatusCode::BAD_REQUEST, "Event date must be YYYY-MM-DD.");
    };
    let mut event = CalendarEvent {
        id: new_id("ev"),
        title: truncate(title, 180),
        date,
        kind: "other".into(),
        source: "user".into(),
        confirmed: true,
        recurrence: "none".into(),
        created_at: now(),
        updated_at: now(),
        ..Default::default()
    };
    if let Err(e) = apply_event_input(&data, &mut event, &body) {
        return json_error(StatusCode::BAD_REQUEST, e);
    }
    let conflicts = learner::conflicts_for(&data, &event, None);
    if !conflicts.is_empty() && !body.force.unwrap_or(false) {
        return conflict_response(&conflicts);
    }
    let event_clone = event.clone();
    let result = st.learners.update(&user.username, |d| {
        d.events.push(event_clone.clone());
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({ "event": event, "conflicts": conflicts })).into_response(),
        Err(e) => learner_error(e),
    }
}

async fn calendar_update(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<EventInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some(mut event) = data.events.iter().find(|e| e.id == id).cloned() else {
        return json_error(StatusCode::NOT_FOUND, "No event with that id.");
    };
    let before = event.clone();
    if let Err(e) = apply_event_input(&data, &mut event, &body) {
        return json_error(StatusCode::BAD_REQUEST, e);
    }
    let timing_changed = before.date != event.date
        || before.start_time != event.start_time
        || before.end_time != event.end_time
        || before.recurrence != event.recurrence;
    let conflicts = if timing_changed {
        learner::conflicts_for(&data, &event, Some(&id))
    } else {
        Vec::new()
    };
    if !conflicts.is_empty() && !body.force.unwrap_or(false) {
        return conflict_response(&conflicts);
    }
    let saved = event.clone();
    let date_changed = before.date != saved.date;
    let result = st.learners.update(&user.username, |d| {
        let Some(slot) = d.events.iter_mut().find(|e| e.id == id) else {
            return Err("No event with that id.".to_string());
        };
        *slot = saved.clone();
        if date_changed {
            // Sessions prepared for this event must move with the new date,
            // not silently become stale.
            let related: Vec<(usize, i32)> = d
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.event_id.as_deref() == Some(id.as_str())
                        && matches!(s.status.as_str(), "scheduled" | "suggested" | "paused")
                })
                .map(|(i, s)| (i, s.planned_minutes))
                .collect();
            let mut moved = 0;
            for (idx, minutes) in related {
                if let Some((date, time)) = worker::find_slot(d, &saved.date, minutes) {
                    if let Some(session) = d.sessions.get_mut(idx) {
                        let old = session.scheduled_date.clone().unwrap_or_default();
                        session.scheduled_date = Some(date.clone());
                        session.scheduled_time = Some(time.clone());
                        session.status = if d.settings.ai_calendar_write {
                            "scheduled".into()
                        } else {
                            "suggested".into()
                        };
                        session.summary = format!(
                            "Moved from {old} because “{}” moved to {}.",
                            saved.title, saved.date
                        );
                        session.updated_at = now();
                        moved += 1;
                    }
                }
            }
            if moved > 0 {
                workspace::notify(
                    d,
                    &format!("session_moved:{id}:{}", saved.date),
                    "session",
                    format!("Study session moved for “{}”", saved.title),
                    format!("The event date changed to {}. Your prepared session was moved to stay useful.", saved.date),
                    65,
                );
            }
        }
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({ "event": event, "conflicts": conflicts })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn calendar_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |d| {
        let before = d.events.len();
        d.events.retain(|e| e.id != id);
        if d.events.len() == before {
            return Err("No event with that id.".to_string());
        }
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
struct ApproveInput {
    force: Option<bool>,
}

async fn proposal_approve(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ApproveInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some(proposal) = data.proposals.iter().find(|p| p.id == id).cloned() else {
        return json_error(StatusCode::NOT_FOUND, "No proposal with that id.");
    };
    if proposal.status != "pending" {
        return json_error(
            StatusCode::CONFLICT,
            "That proposal has already been resolved.",
        );
    }

    let mut apply = proposal.event.clone();
    if let Some(draft) = &mut apply {
        let conflicts = learner::conflicts_for(&data, draft, proposal.event_id.as_deref());
        if !conflicts.is_empty() && !body.force.unwrap_or(false) {
            return conflict_response(&conflicts);
        }
        draft.updated_by = Some("ai".into());
        draft.confirmed = true;
        draft.updated_at = now();
    }
    let action = proposal.action.clone();
    let event_id = proposal.event_id.clone();
    let summary_title = proposal
        .event
        .as_ref()
        .map(|e| e.title.clone())
        .unwrap_or_else(|| "Calendar change".into());
    let result = st.learners.update(&user.username, |d| {
        let outcome = {
            let p = d
                .proposals
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| "Proposal disappeared.".to_string())?;
            match action.as_str() {
                "create" => {
                    let Some(mut e) = apply.clone() else {
                        return Err("Proposal has no event.".to_string());
                    };
                    e.id = new_id("ev");
                    e.source = "ai".into();
                    e.created_at = now();
                    e.updated_at = now();
                    e.confirmed = true;
                    let title = e.title.clone();
                    d.events.push(e);
                    p.status = "approved".into();
                    p.result = format!("Created “{title}”");
                }
                "update" => {
                    let Some(mut e) = apply.clone() else {
                        return Err("Proposal has no event.".to_string());
                    };
                    let Some(eid) = event_id.clone() else {
                        return Err("Proposal has no event id.".to_string());
                    };
                    let Some(slot) = d.events.iter_mut().find(|x| x.id == eid) else {
                        p.status = "failed".into();
                        p.result = "The event no longer exists.".into();
                        p.resolved_at = Some(now());
                        return Err("The event no longer exists.".to_string());
                    };
                    let source = slot.source.clone();
                    e.id = eid;
                    e.source = source;
                    e.confirmed = true;
                    e.updated_at = now();
                    let title = e.title.clone();
                    *slot = e;
                    p.status = "approved".into();
                    p.result = format!("Updated “{title}”");
                }
                "delete" => {
                    let Some(eid) = event_id.clone() else {
                        return Err("Proposal has no event id.".to_string());
                    };
                    let title = d
                        .events
                        .iter()
                        .find(|e| e.id == eid)
                        .map(|e| e.title.clone())
                        .unwrap_or_else(|| "event".into());
                    d.events.retain(|e| e.id != eid);
                    p.status = "approved".into();
                    p.result = format!("Deleted “{title}”");
                }
                _ => return Err("Unknown proposal action.".to_string()),
            }
            p.resolved_at = Some(now());
            p.result.clone()
        };
        d.add_memory(
            "episodic",
            MemoryItem {
                id: new_id("mem"),
                category: "decision".into(),
                title: truncate(&summary_title, 90),
                text: format!("Student approved a Chalk calendar proposal: {outcome}."),
                confidence: 0.9,
                provenance: vec![Provenance {
                    source: "calendar_proposal".into(),
                    reference: Some(id.clone()),
                    note: None,
                    at: now(),
                }],
                ..Default::default()
            },
        );
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => json_error(StatusCode::CONFLICT, e),
    }
}

async fn proposal_decline(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |d| {
        let Some(p) = d.proposals.iter_mut().find(|p| p.id == id) else {
            return Err("No proposal with that id.".to_string());
        };
        if p.status != "pending" {
            return Err("That proposal has already been resolved.".to_string());
        }
        p.status = "declined".into();
        p.resolved_at = Some(now());
        p.result = "Declined by the student.".into();
        workspace::record_feedback(
            d,
            "proposal",
            &id,
            "dismissed",
            "student declined an extracted date",
        );
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

/// Active Canvas courses and whether each is imported into the library.
async fn canvas_courses(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    instructure_tools::api_courses(&st, &user).await
}

/// Starts importing class materials (all active courses, or `{courseId}`) in the background.
async fn canvas_import_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    instructure_tools::api_import_start(st, user, &body).await
}

/// Progress of the student's Canvas import.
async fn canvas_import_status(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    instructure_tools::api_import_status(&user.username)
}

#[derive(Deserialize)]
struct MonthQuery {
    month: Option<String>,
}

async fn calendar_sync_canvas(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<MonthQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(cfg) = &user.canvas else {
        return json_error(StatusCode::CONFLICT, "Canvas isn't connected yet.");
    };
    let (year, month) = match instructure::parse_month(q.month.as_deref()) {
        Ok(ym) => ym,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let client = match Canvas::new(&cfg.base_url, &cfg.token) {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    let items = match client.assignments_in_month(year, month).await {
        Ok(i) => i,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    let result = st.learners.update(&user.username, |data| {
        let mut imported = 0;
        let mut updated = 0;
        let mut completed = 0;
        for a in &items {
            let Ok(due) = chrono::DateTime::parse_from_rfc3339(&a.due_at) else {
                continue;
            };
            let local = due.with_timezone(&Local);
            let date = local.format("%Y-%m-%d").to_string();
            let time = local.format("%H:%M").to_string();
            let external_id = format!("canvas:{}:{}:{}", a.course, a.title, a.due_at);
            let completed_flag = matches!(a.status, "submitted" | "graded" | "excused");
            let kind = {
                let t = a.title.to_lowercase();
                if t.contains("exam") || t.contains("midterm") || t.contains("final") {
                    "exam"
                } else {
                    "assignment"
                }
            };
            let subject_id = data
                .subjects
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&a.course))
                .or_else(|| {
                    let course = a.course.to_lowercase();
                    data.subjects.iter().find(|s| {
                        let name = s.name.to_lowercase();
                        name.len() >= 3 && course.contains(&name)
                    })
                })
                .map(|s| s.id.clone());
            let notes = format!(
                "Canvas · {} · {}{}",
                a.course,
                a.kind,
                a.points.map(|p| format!(" · {p} pts")).unwrap_or_default()
            );
            if let Some(idx) = data
                .events
                .iter()
                .position(|e| e.external_id.as_deref() == Some(&external_id))
            {
                let e = &mut data.events[idx];
                e.title = a.title.clone();
                e.date = date;
                e.start_time = Some(time);
                e.kind = kind.into();
                e.subject_id = subject_id;
                e.notes = notes;
                e.completed = completed_flag;
                e.source = "canvas".into();
                e.updated_at = now();
                updated += 1;
                if completed_flag {
                    completed += 1;
                }
            } else if !completed_flag {
                data.events.push(CalendarEvent {
                    id: new_id("ev"),
                    title: a.title.clone(),
                    date,
                    start_time: Some(time),
                    end_time: None,
                    kind: kind.into(),
                    subject_id,
                    notes,
                    source: "canvas".into(),
                    updated_by: None,
                    confirmed: false,
                    recurrence: "none".into(),
                    recurrence_until: None,
                    reminder_minutes: Some(1440),
                    completed: false,
                    external_id: Some(external_id),
                    created_at: now(),
                    updated_at: now(),
                    ..Default::default()
                });
                imported += 1;
            }
        }
        Ok((imported, updated, completed))
    });
    match result {
        Ok((imported, updated, completed)) => {
            if imported > 0 || updated > 0 {
                let username = user.username.clone();
                let st2 = st.clone();
                tokio::spawn(async move { worker::run_user_now(st2, &username).await });
            }
            Json(json!({
                "imported": imported,
                "updated": updated,
                "completed": completed,
                "month": format!("{year}-{month:02}"),
            }))
            .into_response()
        }
        Err(e) => learner_error(e),
    }
}

// ---- life assistant: heartbeat, memory.md, calendar integration ------------------------

async fn heartbeat_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(json!({
        "heartbeat": heartbeat::status_json(&data),
        "serverNow": now(),
        "memory": {
            "chars": memory::stats(&st.learners, &user.username, "").1,
        }
    }))
    .into_response()
}

async fn heartbeat_wake(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let username = user.username.clone();
    let result = heartbeat::wake_user(st.clone(), &username, true).await;
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    match result {
        Ok(v) => {
            Json(json!({ "result": v, "heartbeat": heartbeat::status_json(&data) })).into_response()
        }
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize, Default)]
struct MemoryQuery {
    #[serde(default)]
    thread: Option<String>,
}

async fn memory_file_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<MemoryQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let thread_id = match data.resolve_chat_thread(q.thread.as_deref()) {
        Ok(id) => id,
        Err(e) => return json_error(StatusCode::NOT_FOUND, e),
    };
    let scope = if thread_id == learner::GENERAL_THREAD {
        ""
    } else {
        thread_id.as_str()
    };
    let content = memory::ensure_scoped(&st.learners, &user.username, &data, scope);
    let path = format!(
        "data/learners/memstore/{}/{}.json",
        user.username,
        if scope.is_empty() { learner::GENERAL_THREAD } else { scope }
    );
    Json(json!({
        "content": content,
        "path": path,
        "thread": thread_id,
        "facts": content.lines().filter(|l: &&str| l.trim_start().starts_with('-')).count(),
        "chars": content.chars().count(),
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoryFileInput {
    content: String,
    #[serde(default)]
    thread: String,
    /// The text the editor started from, so lines Chalk added meanwhile are not deleted.
    #[serde(default)]
    base: Option<String>,
}

async fn memory_file_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<MemoryFileInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let thread_id = match data.resolve_chat_thread(Some(body.thread.as_str())) {
        Ok(id) => id,
        Err(e) => return json_error(StatusCode::NOT_FOUND, e),
    };
    let scope = if thread_id == learner::GENERAL_THREAD {
        ""
    } else {
        thread_id.as_str()
    };
    let content: String = body.content.chars().take(60_000).collect();
    match memory::save_view(
        &st.learners,
        &user.username,
        &data,
        scope,
        &content,
        body.base.as_deref(),
    ) {
        Ok(Ok(saved)) => Json(json!({
            "ok": true,
            "thread": thread_id,
            "facts": saved.facts,
            "chars": saved.chars,
            "added": saved.added,
            "removed": saved.removed,
            "updated": saved.updated,
        }))
        .into_response(),
        Ok(Err(message)) => json_error(StatusCode::BAD_REQUEST, message),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Couldn't save memory: {e}"),
        ),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CalendarFeedInput {
    url: String,
    #[serde(default)]
    sync: bool,
}

async fn calendar_feed_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CalendarFeedInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let url = body.url.trim().to_string();
    if !url.is_empty() {
        match reqwest::Url::parse(&url) {
            Ok(u) if matches!(u.scheme(), "http" | "https") => {}
            _ => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Paste the private http(s) iCal address from your calendar app.",
                );
            }
        }
    }
    let saved = url.clone();
    let result = st.learners.update(&user.username, move |d| {
        d.life.calendar_feed_url = saved.clone();
        d.life.calendar_feed_last_sync = 0;
        d.life.calendar_feed_status = if saved.is_empty() {
            "Off".into()
        } else {
            "Saved, waiting to sync".into()
        };
        Ok(())
    });
    if let Err(e) = result {
        return learner_error(e);
    }
    if body.sync && !url.is_empty() {
        match calendar_ics::sync(&st, &user.username).await {
            Ok(n) => {
                let data = load_data(&st, &user.username).ok();
                return Json(json!({
                    "synced": n,
                    "feed": data.as_ref().map(heartbeat::status_json),
                }))
                .into_response();
            }
            Err(e) => {
                let msg = e.chars().take(200).collect::<String>();
                let _ = st.learners.update(&user.username, move |d| {
                    d.life.calendar_feed_status = format!("Sync failed: {msg}");
                    Ok(())
                });
                return json_error(StatusCode::BAD_GATEWAY, e);
            }
        }
    }
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(json!({ "ok": true, "feed": heartbeat::status_json(&data) })).into_response()
}

async fn calendar_sync_now(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match calendar_ics::sync(&st, &user.username).await {
        Ok(n) => {
            let data = load_data(&st, &user.username).ok();
            Json(json!({
                "synced": n,
                "feed": data.as_ref().map(heartbeat::status_json),
            }))
            .into_response()
        }
        Err(e) => {
            let msg = e.chars().take(200).collect::<String>();
            let _ = st.learners.update(&user.username, move |d| {
                d.life.calendar_feed_status = format!("Sync failed: {msg}");
                Ok(())
            });
            json_error(StatusCode::BAD_GATEWAY, e)
        }
    }
}

async fn calendar_export(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let body = calendar_ics::export(&data);
    (
        [
            (
                header::CONTENT_TYPE,
                "text/calendar; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"chalk-{}.ics\"",
                    user.username
                        .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
                ),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response()
}

// ---- study sessions ------------------------------------------------------------------

fn review_stats(data: &LearnerData) -> Value {
    let cards: Vec<&ReviewItem> = data.review_items.iter().filter(|r| !r.archived).collect();
    json!({
        "total": cards.len(),
        "due": data.due_reviews(None).len(),
        "mastered": cards.iter().filter(|r| r.interval_days >= 21).count(),
        "retention": study::retention_estimate(data),
        "forecast": study::review_forecast(data, 14, None),
    })
}

fn session_sort_key(s: &StudySession) -> (i32, String, i64) {
    let bucket = match s.status.as_str() {
        "active" => 0,
        "paused" => 1,
        "scheduled" => 2,
        "completed" => 3,
        _ => 4,
    };
    let date = s.scheduled_date.clone().unwrap_or_default();
    (bucket, date, -(s.completed_at.unwrap_or(0)))
}

async fn sessions_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let mut sessions: Vec<StudySession> = data.sessions.clone();
    sessions.sort_by_key(session_sort_key);
    sessions.truncate(200);
    let reviews: Vec<Value> = data
        .review_items
        .iter()
        .filter(|r| !r.archived)
        .map(|r| {
            let val = json!({
                "review": r,
                "subjectName": data.subject(&r.subject_id).map(|s| s.name.clone()),
                "isDue": r.due <= today_local(),
            });
            val
        })
        .collect();
    Json(json!({
        "sessions": sessions,
        "reviews": reviews,
        "reviewStats": review_stats(&data),
        "suggestion": study::suggested_session(&data),
        "active": data.sessions.iter().find(|s| matches!(s.status.as_str(), "active" | "paused")),
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SessionInput {
    subject_id: Option<String>,
    title: Option<String>,
    minutes: Option<i32>,
    date: Option<String>,
    time: Option<String>,
    topics: Option<Vec<String>>,
    force: Option<bool>,
}

async fn session_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SessionInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if let Some(t) = &body.time
        && !t.trim().is_empty()
        && !valid_time(t.trim())
    {
        return json_error(StatusCode::BAD_REQUEST, "Time must be HH:MM.");
    }
    let date = body
        .date
        .clone()
        .filter(|d| learner::parse_date(d).is_some())
        .unwrap_or_else(today_local);
    if let Some(time) = body
        .time
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        let data = match load_data(&st, &user.username) {
            Ok(d) => d,
            Err(r) => return r,
        };
        let minutes = body
            .minutes
            .unwrap_or(data.profile.session_minutes)
            .clamp(5, 180);
        let (h, m) = time.split_once(':').unwrap_or(("17", "00"));
        let end = (h.parse::<i32>().unwrap_or(17) * 60 + m.parse::<i32>().unwrap_or(0) + minutes)
            .clamp(0, 23 * 60 + 59);
        let draft = CalendarEvent {
            id: String::new(),
            title: body.title.clone().unwrap_or_else(|| "Study session".into()),
            date: date.clone(),
            start_time: Some(time.to_string()),
            end_time: Some(format!("{:02}:{:02}", end / 60, end % 60)),
            ..Default::default()
        };
        let conflicts = learner::conflicts_for(&data, &draft, None);
        if !conflicts.is_empty() && !body.force.unwrap_or(false) {
            return conflict_response(&conflicts);
        }
    }
    let result = st.learners.update(&user.username, |data| {
        if let Some(id) = &body.subject_id
            && data.subject(id).is_none()
        {
            return Err("Unknown subject.".to_string());
        }
        let topics: Vec<String> = body
            .topics
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|t| truncate(&t, 80))
            .filter(|t| !t.is_empty())
            .take(6)
            .collect();
        let s = study::new_plan_session(
            data,
            body.subject_id.clone(),
            body.title.clone(),
            body.minutes,
            Some(date),
            body.time.clone().filter(|t| !t.trim().is_empty()),
            topics,
            "user",
        );
        let s_clone = s.clone();
        data.sessions.push(s);
        Ok(s_clone)
    });
    match result {
        Ok(s) => Json(json!({ "session": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn session_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(idx) = data.sessions.iter().position(|s| s.id == id) else {
            return Err("No study session with that id.".to_string());
        };
        if data
            .sessions
            .iter()
            .any(|s| s.id != id && matches!(s.status.as_str(), "active" | "paused"))
        {
            return Err("Finish or cancel the current session first.".into());
        }
        if data.sessions[idx].status == "completed" {
            return Err("That session is already completed.".into());
        }
        if data.sessions[idx].status == "cancelled" {
            return Err("That session was cancelled.".into());
        }
        if data.sessions[idx].status == "paused" {
            data.sessions[idx].status = "active".into();
            data.sessions[idx].last_resumed_at = Some(now());
            data.sessions[idx].updated_at = now();
        } else if matches!(
            data.sessions[idx].status.as_str(),
            "scheduled" | "suggested"
        ) {
            let subject = data.sessions[idx].subject_id.clone();
            let minutes = data.sessions[idx].planned_minutes;
            let topics = data.sessions[idx].topics.clone();
            let plan = study::generate_plan(data, subject.as_deref(), minutes, &topics);
            let ids = plan
                .iter()
                .filter_map(|p| p.review_item_id.clone())
                .collect();
            let s = &mut data.sessions[idx];
            s.plan = plan;
            s.source_review_ids = ids;
            s.status = "active".into();
            s.started_at = Some(now());
            s.last_resumed_at = Some(now());
            s.accumulated_secs = 0;
            s.updated_at = now();
        }
        let subject = data.sessions[idx].subject_id.clone();
        data.working.active_session = Some(id.clone());
        data.working.current_subject = subject.clone();
        data.working.current_thread = LearnerData::thread_key(subject.as_deref());
        data.working.focus = format!("Studying: {}", data.sessions[idx].title);
        data.working.updated_at = now();
        Ok(data.sessions[idx].clone())
    });
    match result {
        Ok(s) => Json(json!({ "session": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

async fn session_pause(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(s) = data.session_mut(&id) else {
            return Err("No study session with that id.".to_string());
        };
        if s.status != "active" {
            return Err("That session isn't running.".to_string());
        }
        s.accumulated_secs = session_seconds(s);
        s.last_resumed_at = None;
        s.status = "paused".into();
        s.updated_at = now();
        Ok(s.clone())
    });
    match result {
        Ok(s) => Json(json!({ "session": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

async fn session_resume(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let session = {
            let Some(s) = data.session_mut(&id) else {
                return Err("No study session with that id.".to_string());
            };
            if s.status != "paused" {
                return Err("That session isn't paused.".to_string());
            }
            s.status = "active".into();
            s.last_resumed_at = Some(now());
            s.updated_at = now();
            s.clone()
        };
        data.working.active_session = Some(id.clone());
        data.working.updated_at = now();
        Ok(session)
    });
    match result {
        Ok(s) => Json(json!({ "session": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ReflectionInput {
    went_well: Option<String>,
    was_hard: Option<String>,
    strategy_used: Option<String>,
    confidence_after: Option<f32>,
    note: Option<String>,
}

async fn session_complete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ReflectionInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let reflection = learner::Reflection {
        went_well: truncate(body.went_well.as_deref().unwrap_or(""), 500),
        was_hard: truncate(body.was_hard.as_deref().unwrap_or(""), 500),
        strategy_used: truncate(body.strategy_used.as_deref().unwrap_or(""), 200),
        confidence_after: body.confidence_after.unwrap_or(0.5).clamp(0.0, 1.0),
        note: truncate(body.note.as_deref().unwrap_or(""), 500),
        at: now(),
    };
    let result = st.learners.update(&user.username, |data| {
        let completion = study::complete_session(data, &id, reflection)?;
        let method = completion
            .session
            .reflection
            .as_ref()
            .map(|r| r.strategy_used.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                completion
                    .session
                    .plan
                    .iter()
                    .map(|p| p.technique.trim().to_string())
                    .find(|s| !s.is_empty())
            })
            .unwrap_or_default();
        workspace::record_technique_outcome(
            data,
            &method,
            completion.session.questions_answered,
            completion.session.questions_correct,
        );
        let minutes = (session_seconds(&completion.session) / 60) as i32;
        workspace::record_feedback(
            data,
            "session",
            &id,
            "completed",
            &format!("{} min, {}/{} correct", minutes, completion.session.questions_correct, completion.session.questions_answered),
        );
        // Any prepared recommendation that pointed at this session is now done.
        let related: Vec<String> = data
            .recommendations
            .iter()
            .filter(|r| r.active() && r.action_ref == id)
            .map(|r| r.id.clone())
            .collect();
        for rec_id in related {
            workspace::record_feedback(data, "recommendation", &rec_id, "completed", "");
        }
        workspace::learn_from_feedback(data);
        let answered = completion.session.questions_answered;
        let correct = completion.session.questions_correct;
        if answered >= 3 && (correct as f32 / answered as f32) < 0.65 {
            if let Some(subject_id) = completion.session.subject_id.clone() {
                let subject_name = data.subject(&subject_id).map(|s| s.name.clone()).unwrap_or_default();
                let weak: Vec<String> = completion
                    .session
                    .attempts
                    .iter()
                    .filter(|a| !a.correct && !a.topic.trim().is_empty())
                    .map(|a| a.topic.clone())
                    .collect();
                let mut weak = weak;
                weak.dedup();
                weak.truncate(3);
                workspace::add_recommendation(
                    data,
                    Recommendation {
                        id: new_id("rec"),
                        kind: "practice".into(),
                        title: format!("Targeted practice in {subject_name}"),
                        reason: format!(
                            "Accuracy was {:.0}% in the last session{}. Retrieval on the missed topics is the next useful step.",
                            (correct as f32 / answered as f32) * 100.0,
                            if weak.is_empty() { String::new() } else { format!(" ({})", weak.join(", ")) }
                        ),
                        priority: 82,
                        subject_id: Some(subject_id),
                        action_kind: "open_tutor".into(),
                        action_ref: String::new(),
                        dedupe_key: format!("session_weak:{id}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
            }
        }
        Ok(completion)
    });
    match result {
        Ok(c) => Json(json!({
            "completion": c,
            "stats": overall_stats(&data_after_or_empty(&st, &user.username)),
        }))
        .into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

fn data_after_or_empty(st: &AppState, username: &str) -> LearnerData {
    st.learners
        .read(username, |d| d.clone())
        .unwrap_or_else(|_| LearnerData::fresh(username))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AttemptInput {
    topic: Option<String>,
    question: Option<String>,
    correct: Option<bool>,
    confidence: Option<f32>,
    note: Option<String>,
}

async fn session_attempt(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<AttemptInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(correct) = body.correct else {
        return json_error(StatusCode::BAD_REQUEST, "correct is required.");
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(s) = data.session_mut(&id) else {
            return Err("No study session with that id.".to_string());
        };
        if !matches!(s.status.as_str(), "active" | "paused") {
            return Err("That session isn't running.".to_string());
        }
        let attempt = learner::Attempt {
            id: new_id("att"),
            topic: truncate(body.topic.as_deref().unwrap_or(""), 120),
            question: truncate(body.question.as_deref().unwrap_or(""), 500),
            correct,
            confidence: body.confidence.unwrap_or(0.5).clamp(0.0, 1.0),
            note: truncate(body.note.as_deref().unwrap_or(""), 300),
            at: now(),
            source: "runner".into(),
        };
        s.questions_answered += 1;
        if correct {
            s.questions_correct += 1;
        }
        s.attempts.push(attempt.clone());
        s.updated_at = now();
        let subject = s.subject_id.clone();
        let topic = attempt.topic.clone();
        workspace::record_topic_result(data, subject.as_deref(), &topic, correct, "session");
        Ok((data.session(&id).cloned().unwrap_or_default(), attempt))
    });
    match result {
        Ok((s, attempt)) => Json(json!({ "session": s, "attempt": attempt })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct StepInput {
    step_id: Option<String>,
    done: Option<bool>,
}

async fn session_step(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<StepInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(step_id) = body.step_id.filter(|s| !s.is_empty()) else {
        return json_error(StatusCode::BAD_REQUEST, "stepId is required.");
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(s) = data.session_mut(&id) else {
            return Err("No study session with that id.".to_string());
        };
        let Some(step) = s.plan.iter_mut().find(|p| p.id == step_id) else {
            return Err("No plan step with that id.".to_string());
        };
        step.done = body.done.unwrap_or(!step.done);
        if step.done
            && !step.topic.is_empty()
            && !s
                .covered_topics
                .iter()
                .any(|t| t.eq_ignore_ascii_case(&step.topic))
        {
            s.covered_topics.push(step.topic.clone());
        }
        s.updated_at = now();
        Ok(s.clone())
    });
    match result {
        Ok(s) => Json(json!({ "session": s })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn session_cancel(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(s) = data.session_mut(&id) else {
            return Err("No study session with that id.".to_string());
        };
        if s.status == "completed" {
            return Err(
                "Completed sessions are kept as a record and cannot be cancelled.".to_string(),
            );
        }
        if s.status == "active" {
            s.accumulated_secs = session_seconds(s);
            s.last_resumed_at = None;
        }
        s.status = "cancelled".into();
        s.updated_at = now();
        if data.working.active_session.as_deref() == Some(&id) {
            data.working.active_session = None;
        }
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PlanWeekInput {
    max_sessions: Option<usize>,
}

async fn session_plan_week(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PlanWeekInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let max = body.max_sessions.unwrap_or(4).clamp(1, 5);
    let result = st.learners.update(&user.username, |data| {
        let slots = study::weekly_plan_slots(data, max);
        let mut created = Vec::new();
        for slot in slots {
            let s = study::new_plan_session(
                data,
                Some(slot.subject_id),
                Some(slot.title),
                Some(slot.minutes),
                Some(slot.date),
                Some(slot.time),
                Vec::new(),
                "user",
            );
            let s_clone = s.clone();
            data.sessions.push(s);
            created.push(s_clone);
        }
        Ok(created)
    });
    match result {
        Ok(created) => Json(json!({
            "created": created,
            "message": if created.is_empty() {
                "Not enough review or exam data yet. Add a few review cards or schedule one diagnostic session first."
            } else {
                "Planned realistic short sessions around what is actually due. You can edit or cancel any of them."
            },
        })).into_response(),
        Err(e) => learner_error(e),
    }
}

// ---- reviews -------------------------------------------------------------------------

fn now_review_stats(data: &LearnerData) -> Value {
    review_stats(data)
}

async fn reviews_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let items: Vec<Value> = data
        .review_items
        .iter()
        .filter(|r| !r.archived)
        .map(|r| {
            json!({
                "review": r,
                "subjectName": data.subject(&r.subject_id).map(|s| s.name.clone()),
                "isDue": r.due <= today_local(),
                "overdueDays": learner::days_between(&r.due, &today_local()).max(0),
            })
        })
        .collect();
    Json(json!({ "items": items, "stats": now_review_stats(&data) })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ReviewInput {
    subject_id: Option<String>,
    topic: Option<String>,
    question: Option<String>,
    answer: Option<String>,
    due: Option<String>,
}

async fn review_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ReviewInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(subject_id) = body.subject_id.filter(|s| !s.is_empty()) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subject.");
    };
    let Some(question) = body
        .question
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "A review card needs a question.");
    };
    let Some(answer) = body
        .answer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "A review card needs an answer.");
    };
    let result = st.learners.update(&user.username, |data| {
        if data.subject(&subject_id).is_none() {
            return Err("Unknown subject.".to_string());
        }
        let due = body
            .due
            .clone()
            .filter(|d| learner::parse_date(d).is_some())
            .unwrap_or_else(today_local);
        let r = ReviewItem {
            id: new_id("rev"),
            subject_id,
            topic: truncate(body.topic.as_deref().unwrap_or("General"), 100),
            question: truncate(question, 500),
            answer: truncate(answer, 1000),
            due,
            interval_days: 1,
            ease: 2.5,
            repetitions: 0,
            lapses: 0,
            last_reviewed: None,
            history: Vec::new(),
            source: "user".into(),
            archived: false,
            created_at: now(),
            updated_at: now(),
            ..Default::default()
        };
        let out = r.clone();
        data.review_items.push(r);
        Ok(out)
    });
    match result {
        Ok(r) => Json(json!({ "review": r })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ReviewPatch {
    topic: Option<String>,
    question: Option<String>,
    answer: Option<String>,
    due: Option<String>,
    archived: Option<bool>,
}

async fn review_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ReviewPatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let Some(r) = data.review_items.iter_mut().find(|r| r.id == id) else {
            return Err("No review card with that id.".to_string());
        };
        if let Some(t) = &body.topic {
            r.topic = truncate(t, 100);
        }
        if let Some(q) = &body.question {
            if q.trim().is_empty() {
                return Err("Question cannot be empty.".into());
            }
            r.question = truncate(q, 500);
        }
        if let Some(a) = &body.answer {
            if a.trim().is_empty() {
                return Err("Answer cannot be empty.".into());
            }
            r.answer = truncate(a, 1000);
        }
        if let Some(d) = &body.due {
            if learner::parse_date(d).is_none() {
                return Err("Due date must be YYYY-MM-DD.".into());
            }
            r.due = d.clone();
        }
        if let Some(a) = body.archived {
            r.archived = a;
        }
        r.updated_at = now();
        Ok(r.clone())
    });
    match result {
        Ok(r) => Json(json!({ "review": r })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn review_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let result = st.learners.update(&user.username, |data| {
        let before = data.review_items.len();
        data.review_items.retain(|r| r.id != id);
        if data.review_items.len() == before {
            return Err("No review card with that id.".to_string());
        }
        Ok(())
    });
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GradeInput {
    grade: Option<String>,
    session_id: Option<String>,
}

async fn review_grade(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<GradeInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let grade = body.grade.unwrap_or_default();
    if !matches!(grade.as_str(), "again" | "hard" | "good" | "easy") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Grade must be again, hard, good or easy.",
        );
    }
    let result = st.learners.update(&user.username, |data| {
        let Some(idx) = data.review_items.iter().position(|r| r.id == id) else {
            return Err("No review card with that id.".to_string());
        };
        let session_id = body.session_id.clone().filter(|s| !s.is_empty());
        let topic = data.review_items[idx].topic.clone();
        let question = data.review_items[idx].question.clone();
        let correct =
            study::grade_review(&mut data.review_items[idx], &grade, session_id.as_deref());
        let review = data.review_items[idx].clone();
        let session = session_id.and_then(|sid| {
            let s = data.session_mut(&sid)?;
            if !matches!(s.status.as_str(), "active" | "paused") {
                return None;
            }
            s.questions_answered += 1;
            if correct {
                s.questions_correct += 1;
            }
            if !topic.is_empty()
                && !s
                    .covered_topics
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(&topic))
            {
                s.covered_topics.push(topic.clone());
            }
            s.attempts.push(learner::Attempt {
                id: new_id("att"),
                topic,
                question,
                correct,
                confidence: 0.5,
                note: format!("review card graded {grade}"),
                at: now(),
                source: "review".into(),
            });
            s.updated_at = now();
            Some(s.clone())
        });
        workspace::record_topic_result(
            data,
            Some(&review.subject_id),
            &review.topic,
            correct,
            "review",
        );
        workspace::record_feedback(
            data,
            "review",
            &id,
            if correct { "completed" } else { "missed" },
            &format!("grade {grade}"),
        );
        Ok((review, session, correct))
    });
    match result {
        Ok((review, session, correct)) => {
            Json(json!({ "review": review, "session": session, "correct": correct }))
                .into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

// ---- research / progress / today -------------------------------------------------------

async fn study_science() -> Json<Value> {
    Json(json!({
        "techniques": study::techniques(),
        "review": study::review_text(),
    }))
}

async fn progress(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let subjects: Vec<Value> = data
        .active_subjects()
        .iter()
        .map(|s| subject_summary(&data, s))
        .collect();
    let mut milestones = data.milestones.clone();
    milestones.sort_by(|a, b| b.earned_at.cmp(&a.earned_at));
    let recent: Vec<Value> = data
        .completed_sessions()
        .into_iter()
        .rev()
        .take(12)
        .map(|s| session_summary_json(&data, s))
        .collect();
    // 14-day activity, computed from completed sessions only.
    let mut activity = Vec::new();
    let all_completed = data.completed_sessions();
    for offset in (0..14).rev() {
        let date = add_days(&today_local(), -offset);
        let sessions: Vec<&StudySession> = all_completed
            .iter()
            .copied()
            .filter(|s| s.completed_at.map(ts_date).as_deref() == Some(&date))
            .collect();
        activity.push(json!({
            "date": date,
            "minutes": sessions.iter().map(|s| session_seconds(s) / 60).sum::<i64>(),
            "sessions": sessions.len(),
        }));
    }
    let quiz_attempts: Vec<&workspace::QuizAttempt> =
        data.quiz_attempts.iter().rev().take(10).collect();
    let quiz_avg = if data.quiz_attempts.is_empty() {
        None
    } else {
        Some(
            data.quiz_attempts.iter().map(|a| a.score).sum::<f32>()
                / data.quiz_attempts.len() as f32,
        )
    };
    Json(json!({
        "stats": overall_stats(&data),
        "subjects": subjects,
        "quizStats": {
            "attempts": data.quiz_attempts.len(),
            "average": quiz_avg,
            "recent": quiz_attempts.iter().map(|a| json!({
                "id": a.id,
                "quizId": a.quiz_id,
                "score": a.score,
                "total": a.total,
                "completedAt": a.completed_at,
            })).collect::<Vec<_>>(),
        },
        "methodStats": data.agent.technique_stats.iter().take(8).collect::<Vec<_>>(),
        "forecast": study::review_forecast(&data, 14, None),
        "activity": activity,
        "milestones": milestones,
        "recentSessions": recent,
        "reviewStats": now_review_stats(&data),
        "retentionNote": "Retention is a transparent heuristic based on elapsed time, scheduled interval and observed review accuracy — not a guarantee.",
        "canvasConnected": user.canvas.is_some(),
    })).into_response()
}

fn session_summary_json(data: &LearnerData, s: &StudySession) -> Value {
    let accuracy = (s.questions_answered > 0)
        .then(|| s.questions_correct as f32 / s.questions_answered as f32);
    json!({
        "id": s.id,
        "title": s.title,
        "subjectId": s.subject_id,
        "subjectName": s.subject_id.as_deref().and_then(|id| data.subject(id)).map(|x| x.name.clone()),
        "status": s.status,
        "date": s.scheduled_date,
        "completedAt": s.completed_at,
        "minutes": session_seconds(s) / 60,
        "plannedMinutes": s.planned_minutes,
        "questions": s.questions_answered,
        "correct": s.questions_correct,
        "accuracy": accuracy,
        "confidenceAfter": s.confidence_after,
        "summary": s.summary,
        "reflection": s.reflection,
    })
}

fn event_start_ts(e: &CalendarEvent) -> Option<i64> {
    let d = learner::parse_date(&e.date)?;
    let (h, m) = match e.start_time.as_deref() {
        Some(t) if valid_time(t) => {
            let (h, m) = t.split_once(':')?;
            (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)
        }
        _ => (9, 0),
    };
    let naive = d.and_hms_opt(h, m, 0)?;
    Local
        .from_local_datetime(&naive)
        .single()
        .map(|x| x.timestamp())
}

fn upcoming_items(data: &LearnerData) -> Vec<Value> {
    let mut items: Vec<(String, String, Value)> = Vec::new();
    for e in data.upcoming_events(10) {
        if e.completed {
            continue;
        }
        let subject = e.subject_id.as_deref().and_then(|id| data.subject(id));
        items.push((
            e.date.clone(),
            e.start_time.clone().unwrap_or_else(|| "23:59".into()),
            json!({
                "type": "event",
                "id": e.id,
                "title": e.title,
                "date": e.date,
                "startTime": e.start_time,
                "endTime": e.end_time,
                "kind": e.kind,
                "subjectId": e.subject_id,
                "subjectName": subject.map(|s| s.name.clone()),
                "color": subject.map(|s| s.color.clone()),
                "source": e.source,
                "confirmed": e.confirmed,
                "completed": e.completed,
                "recurrence": e.recurrence,
            }),
        ));
    }
    let today = today_local();
    for s in &data.sessions {
        let Some(d) = &s.scheduled_date else { continue };
        if d < &today || d > &add_days(&today, 10) {
            continue;
        }
        if !matches!(s.status.as_str(), "scheduled" | "active" | "paused") {
            continue;
        }
        let subject = s.subject_id.as_deref().and_then(|id| data.subject(id));
        items.push((
            d.clone(),
            s.scheduled_time.clone().unwrap_or_else(|| "23:58".into()),
            json!({
                "type": "session",
                "id": s.id,
                "title": s.title,
                "date": d,
                "startTime": s.scheduled_time,
                "kind": "study",
                "subjectId": s.subject_id,
                "subjectName": subject.map(|x| x.name.clone()),
                "color": subject.map(|x| x.color.clone()),
                "source": "session",
                "confirmed": s.created_by != "ai",
                "status": s.status,
                "minutes": s.planned_minutes,
            }),
        ));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    items.into_iter().take(10).map(|(_, _, v)| v).collect()
}

fn reminder_items(data: &LearnerData) -> Vec<Value> {
    let mut out = Vec::new();
    let now_ts = now();
    for e in data.upcoming_events(2) {
        if e.completed {
            continue;
        }
        let Some(start) = event_start_ts(&e) else {
            continue;
        };
        let minutes = (start - now_ts) / 60;
        if minutes < 0 || minutes > 24 * 60 {
            continue;
        }
        out.push(json!({
            "eventId": e.id,
            "title": e.title,
            "kind": e.kind,
            "date": e.date,
            "startTime": e.start_time,
            "startsInMinutes": minutes,
            "reminderMinutes": e.reminder_minutes.unwrap_or(60),
            "source": e.source,
            "confirmed": e.confirmed,
        }));
    }
    out.sort_by_key(|v| v["startsInMinutes"].as_i64().unwrap_or(i64::MAX));
    out
}

async fn today_view(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let today = today_local();
    let date_label = Local::now().format("%A, %B %-d").to_string();
    let hour = Local::now().hour();
    let greeting = if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    };
    let name = data.display_name();
    // The view for the local day is either today's slot or, right after midnight, the one
    // prepared for this date during quiet hours. Never show tomorrow's briefing early.
    let live = if data.today.date == today {
        data.today.clone()
    } else if data.today_next.date == today {
        data.today_next.clone()
    } else {
        TodayView::default()
    };
    let ready = live.date == today && live.status == "ready" && !live.widgets.is_empty();
    let view = if ready {
        live.clone()
    } else {
        let mut fallback = daily::fallback_for(&data, &today);
        fallback.status = if live.status == "generating" {
            "generating".to_string()
        } else {
            "preparing".to_string()
        };
        if !live.summary.trim().is_empty() {
            fallback.summary = live.summary.clone();
        }
        fallback
    };
    let mut view = view;
    let at = now();
    let live = today_live::compose(&data, &mut view, &today, at, |probes| {
        memory::day_cues(&st.learners, &user.username, &data, probes, 3)
    });
    let agenda = today_live::agenda_json(&today_live::events_on(&data, &today));
    let pending_proposals = data
        .proposals
        .iter()
        .filter(|p| p.status == "pending")
        .count();
    let facts = memory::stats(&st.learners, &user.username, "").0;
    Json(json!({
        "greeting": greeting,
        "name": name,
        "dateLabel": date_label,
        "date": today,
        "view": view,
        "ready": ready,
        "agenda": agenda,
        "pendingProposals": pending_proposals,
        "memoryFacts": facts,
        "live": live,
        "feedEnabled": data.settings.feed_enabled,
        "serverNow": at,
    }))
    .into_response()
}

async fn today_refresh(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let _ = st.learners.update(&user.username, |d| {
        d.today.attempted_at = 0;
        Ok(())
    });
    daily::refresh_today(&st, &user.username);
    Json(json!({ "ok": true, "status": "generating" })).into_response()
}

async fn feed_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let feed: FeedState = data.feed.clone();
    Json(json!({
        "feed": feed,
        "enabled": data.settings.feed_enabled,
        "interests": data.settings.interests,
        "learnedTopics": data.feed_taste.learned_topics,
        "serverNow": now(),
    }))
    .into_response()
}

async fn feed_refresh(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    // Pressing Refresh over and over must not turn into model calls: a feed made in the last few
    // minutes is simply reported as fresh.
    let outcome = st.learners.update(&user.username, |d| {
        let t = now();
        let fresh = d.feed.status == "ready"
            && !d.feed.items.is_empty()
            && d.feed.version >= feed::FEED_VERSION
            && t - d.feed.generated_at < feed::MIN_MANUAL_GAP_SECS;
        if fresh {
            return Ok(false);
        }
        d.feed_taste.manual_refresh_at = t;
        d.feed.date.clear();
        d.feed.status = "refreshing".into();
        Ok(true)
    });
    if outcome.ok() == Some(true) {
        daily::refresh_feed(&st, &user.username);
        Json(json!({ "ok": true, "status": "refreshing" })).into_response()
    } else {
        Json(json!({ "ok": true, "status": "ready", "message": "Your feed is already up to date." })).into_response()
    }
}

#[derive(Deserialize)]
struct FeedVoteBody {
    vote: String,
}

async fn feed_vote(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<FeedVoteBody>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let vote = body.vote.trim().to_lowercase();
    match st
        .learners
        .update(&user.username, |d| feed::apply_vote(d, &id, &vote))
    {
        Ok(item) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

/// The reader: a short rundown of one story in the feed, written by Chalk the first time it is
/// opened and kept after that.
async fn feed_story(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let Some(item) = data.feed.items.iter().find(|i| i.id == id).cloned() else {
        return json_error(StatusCode::NOT_FOUND, "That story isn't in your feed any more.");
    };
    match feed::story(&st, &user.username, &data.settings.model, &item).await {
        Ok(story) => Json(json!({ "item": item, "story": story })).into_response(),
        Err(e) => json_error(StatusCode::BAD_GATEWAY, e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    ai_calendar_write: Option<bool>,
    celebrations: Option<bool>,
    tutor_style: Option<String>,
    week_start: Option<i32>,
    reminders_enabled: Option<bool>,
    proactive_enabled: Option<bool>,
    quiet_start: Option<String>,
    quiet_end: Option<String>,
    heartbeat_enabled: Option<bool>,
    heartbeat_minutes: Option<i64>,
    calendar_feed_url: Option<String>,
    interests: Option<Vec<String>>,
    today_enabled: Option<bool>,
    feed_enabled: Option<bool>,
    adaptive_ui: Option<bool>,
    today_notify: Option<bool>,
}

// ---- proactive workspace --------------------------------------------------------------

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hi = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
            let lo = (bytes[i + 2] as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hi * 16 + lo);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

async fn week(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let mut out = workspace::week_overview(&data, &user.display_name);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("canvasConnected".into(), json!(user.canvas.is_some()));
        obj.insert(
            "reminders".into(),
            json!(if data.settings.reminders_enabled {
                reminder_items(&data)
            } else {
                Vec::new()
            }),
        );
        obj.insert(
            "model".into(),
            json!({
                "provider": st.current_model().provider.label(),
                "model": st.model_for(&data.settings.model).model
            }),
        );
    }
    Json(out).into_response()
}

async fn agent_status(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let queue = workspace::queue_summary(&data);
    let recs: Vec<Value> = data
        .recommendations
        .iter()
        .filter(|r| r.active())
        .map(|r| workspace::recommendation_json(&data, r))
        .collect();
    let notes: Vec<Value> = data
        .notifications
        .iter()
        .rev()
        .take(20)
        .map(workspace::notification_json)
        .collect();
    let prepared: Vec<String> = data
        .decks
        .iter()
        .filter(|d| !d.archived)
        .map(|d| format!("{} flashcards", d.title))
        .chain(
            data.quizzes
                .iter()
                .filter(|q| !q.archived)
                .map(|q| format!("{} practice quiz", q.title)),
        )
        .collect();
    Json(json!({
        "queue": queue,
        "recommendations": recs,
        "notifications": notes,
        "prepared": prepared,
        "pendingQuestion": data.agent.pending_question,
        "proactiveEnabled": data.settings.proactive_enabled && data.agent.proactive_enabled,
        "quietHours": { "start": data.agent.quiet_start, "end": data.agent.quiet_end },
        "lastScanAt": data.agent.last_scan_at,
        "lastIdleAt": data.agent.last_idle_at,
    }))
    .into_response()
}

async fn agent_run(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let username = user.username.clone();
    match heartbeat::wake_user(st.clone(), &username, true).await {
        Ok(v) => Json(json!({ "result": v, "message": "Checked in." })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn notifications_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let mut notes: Vec<Value> = data
        .notifications
        .iter()
        .map(workspace::notification_json)
        .collect();
    notes.reverse();
    notes.truncate(80);
    let unread = data
        .notifications
        .iter()
        .filter(|n| n.read_at.is_none() && n.deliver_at <= now())
        .count();
    Json(json!({ "notifications": notes, "unread": unread })).into_response()
}

async fn notification_read(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        let Some(n) = data.notifications.iter_mut().find(|n| n.id == id) else {
            return Err("No notification with that id.".to_string());
        };
        n.read_at = Some(now());
        n.delivered_at.get_or_insert(now());
        Ok(())
    });
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn notifications_read_all(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        let t = now();
        for n in &mut data.notifications {
            if n.read_at.is_none() {
                n.read_at = Some(t);
                n.delivered_at.get_or_insert(t);
            }
        }
        Ok(())
    });
    match out {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => learner_error(e),
    }
}

async fn recommendation_accept(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        let rec = data
            .recommendations
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| "No recommendation with that id.".to_string())?;
        workspace::record_feedback(data, "recommendation", &id, "accepted", "");
        Ok(rec)
    });
    match out {
        Ok(rec) => Json(json!({
            "recommendation": rec,
            "accepted": true,
        }))
        .into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn recommendation_dismiss(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        workspace::record_feedback(data, "recommendation", &id, "dismissed", "");
        Ok(())
    });
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => learner_error(e),
    }
}

async fn materials_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(workspace::materials_json(&data)).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MaterialInput {
    subject_id: Option<String>,
    event_id: Option<String>,
    topic: Option<String>,
    document_ids: Option<Vec<String>>,
}

async fn materials_generate(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<MaterialInput>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(subject_id) = body.subject_id.clone().filter(|s| !s.is_empty()) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subject first.");
    };
    let event_id = body.event_id.clone().filter(|s| !s.is_empty());
    let topic = body.topic.clone().unwrap_or_default();
    let doc_ids = body.document_ids.clone().unwrap_or_default();
    let result = st.learners.update(&user.username, |data| {
        if data.subject(&subject_id).is_none() {
            return Err("Unknown subject.".to_string());
        }
        let generated =
            materials::generate_for(data, &subject_id, event_id.as_deref(), &topic, &doc_ids);
        let guide = if generated.needs_input {
            None
        } else {
            crate::guides::generate_for(
                data,
                &subject_id,
                event_id.as_deref(),
                &topic,
                &doc_ids,
                generated.quiz.as_ref().map(|q| q.id.as_str()),
                generated.deck.as_ref().map(|d| d.id.as_str()),
            )
            .guide
        };
        Ok((generated, guide))
    });
    match result {
        Ok((generated, guide)) => {
            let data = load_data(&st, &user.username).ok();
            let deck = generated
                .deck
                .as_ref()
                .and_then(|d| data.as_ref().map(|data| workspace::deck_json(data, d)));
            let quiz = generated
                .quiz
                .as_ref()
                .and_then(|q| data.as_ref().map(|data| workspace::quiz_json(data, q)));
            let guide = guide
                .as_ref()
                .and_then(|g| data.as_ref().map(|data| workspace::guide_json(data, g)));
            Json(json!({
                "needsInput": generated.needs_input,
                "note": generated.note,
                "sourceTitles": generated.source_titles,
                "newCards": generated.new_cards,
                "newQuestions": generated.new_questions,
                "deck": deck,
                "quiz": quiz,
                "guide": guide,
            }))
            .into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct QuizSubmit {
    answers: Option<Vec<QuizAnswerInput>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct QuizAnswerInput {
    question_id: String,
    response: String,
    confidence: Option<f32>,
}

async fn quiz_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<QuizSubmit>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let answers = body.answers.unwrap_or_default();
    if answers.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Answer at least one question.");
    }
    let result = st.learners.update(&user.username, |data| {
        let inputs: Vec<(String, String, f32)> = answers
            .iter()
            .map(|a| {
                (
                    a.question_id.clone(),
                    a.response.clone(),
                    a.confidence.unwrap_or(0.5),
                )
            })
            .collect();
        workspace::record_quiz_submission(data, &id, &inputs)
    });
    match result {
        Ok(v) => Json(v).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
struct LibraryQuery {
    subject: Option<String>,
}

async fn library_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LibraryQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    Json(resources::library_json(&data, q.subject.as_deref())).into_response()
}

async fn files_organize(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let base = st.learners.dir().to_path_buf();
    let username = user.username.clone();
    let out = st.learners.update(&username, |data| {
        let report = organize::organize(data, &base, &username);
        Ok(json!({
            "moved": report.moved,
            "assigned": report.assigned,
            "refiled": report.refiled,
            "unchanged": report.unchanged,
            "missing": report.missing,
            "summary": report.summary(),
            "library": resources::library_json(data, None),
        }))
    });
    match out {
        Ok(v) => Json(v).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn files_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let mut docs: Vec<&learner::Document> = data.documents.iter().collect();
    docs.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
    Json(json!({
        "documents": docs.iter().map(|d| workspace::document_json(&data, d)).collect::<Vec<_>>(),
        "subjects": data.active_subjects().iter().map(|s| json!({"id": s.id, "name": s.name, "emoji": s.emoji, "color": s.color})).collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn file_upload(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if body.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "The file is empty.");
    }
    if body.len() > 20 * 1024 * 1024 {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "Files are limited to 20 MB.");
    }
    let raw_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_default();
    if raw_name.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Missing file name.");
    }
    let file_name = docs::safe_file_name(&raw_name);
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let requested_subject = headers
        .get("x-subject-id")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .filter(|s| !s.is_empty());
    let hash = docs::hash_bytes(&body);
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    if let Some(existing) = data.documents.iter().find(|d| d.hash == hash) {
        // The same file is already owned. Reuse it; never duplicate storage or
        // generated materials.
        return Json(json!({
            "document": workspace::document_json(&data, existing),
            "duplicate": true,
            "message": "That file is already in your library. I reused the existing copy.",
        }))
        .into_response();
    }
    let subject_id = requested_subject.filter(|id| data.subject(id).is_some());
    let doc_id = new_id("doc");
    let stored_rel = format!(
        "files/{}/{}__{}",
        user.username
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>(),
        doc_id,
        file_name
    );
    let dest = st.learners.dir().join(&stored_rel);
    if let Some(parent) = dest.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not create the file directory: {e}"),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let _ = std::fs::set_permissions(
            dest.parent().unwrap_or(&dest),
            std::fs::Permissions::from_mode(0o700),
        );
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true).mode(0o600);
        use std::io::Write;
        match opts.open(&dest) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(&body) {
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Could not store the file: {e}"),
                    );
                }
            }
            Err(e) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Could not create the file: {e}"),
                );
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(e) = std::fs::write(&dest, &body) {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Could not store the file: {e}"),
            );
        }
    }
    let title = docs::display_title(&file_name);
    let doc_type = docs::classify(&file_name, "");
    let organize_base = st.learners.dir().to_path_buf();
    let organize_user = user.username.clone();
    let out = st.learners.update(&user.username, |data| {
        let t = now();
        let doc = learner::Document {
            id: doc_id.clone(),
            subject_id: subject_id.clone(),
            title: title.clone(),
            content: String::new(),
            url: None,
            kind: "upload".into(),
            source: "user".into(),
            created_at: t,
            updated_at: t,
            source_kind: "upload".into(),
            file_name: file_name.clone(),
            mime: mime.clone(),
            size: body.len() as u64,
            stored_path: stored_rel.clone(),
            hash: hash.clone(),
            doc_type,
            processing_status: "pending".into(),
            pages: 0,
            ..Default::default()
        };
        data.documents.push(doc.clone());
        let (job_id, _) = worker::enqueue_document_job(data, &doc, "upload");
        // The inbox is a deliberate landing spot, not a junk drawer: file it immediately
        // (by the class chosen above, or Inbox until processing infers one).
        let report = organize::organize(data, &organize_base, &organize_user);
        let updated = data
            .documents
            .iter()
            .find(|d| d.id == doc.id)
            .cloned()
            .unwrap_or(doc);
        let folder = updated.folder.clone();
        Ok((updated, job_id, report, folder))
    });
    match out {
        Ok((doc, job_id, report, folder)) => {
            let username = user.username.clone();
            tokio::spawn(async move {
                worker::run_user_now(st, &username).await;
            });
            Json(json!({
                "document": doc,
                "jobId": job_id,
                "folder": folder,
                "organization": report.summary(),
                "message": format!("Uploaded and filed under {folder}. Chalk is reading it in the background."),
            }))
            .into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn job_cancel(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        let Some(job) = workspace::job_mut(data, &id) else {
            return Err("No job with that id.".to_string());
        };
        if job.status == workspace::JOB_RUNNING {
            return Err(
                "That job is already running. Let it finish, then cancel anything it queued."
                    .to_string(),
            );
        }
        if !job.active() {
            return Err("That job is no longer active.".to_string());
        }
        job.status = workspace::JOB_CANCELLED.into();
        job.completed_at = Some(now());
        job.updated_at = now();
        job.result = "Cancelled by the student.".into();
        workspace::record_feedback(data, "job", &id, "cancelled", "");
        Ok(())
    });
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::CONFLICT, e),
        Err(e) => learner_error(e),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct JobAnswer {
    answer: Option<String>,
    subject_id: Option<String>,
}

async fn job_answer(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<JobAnswer>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let requested_subject = body.subject_id.clone().filter(|s| !s.is_empty());
    let answer = body.answer.clone().unwrap_or_default();
    let out = st.learners.update(&user.username, |data| {
        let job = workspace::job(data, &id)
            .cloned()
            .ok_or_else(|| "No job with that id.".to_string())?;
        let subject = requested_subject.clone().or_else(|| {
            let lower = answer.to_lowercase();
            data.active_subjects()
                .into_iter()
                .find(|s| {
                    lower.contains(&s.name.to_lowercase())
                        || lower.contains(&s.id.to_lowercase())
                        || s.name
                            .to_lowercase()
                            .split(|c: char| !c.is_alphanumeric())
                            .any(|w| w.len() > 2 && lower.contains(w))
                })
                .map(|s| s.id.clone())
        });
        if let Some(sid) = &subject {
            if data.subject(sid).is_none() {
                return Err("Unknown subject.".to_string());
            }
            if let Some(doc_id) = &job.document_id
                && let Some(d) = data.documents.iter_mut().find(|d| d.id == *doc_id)
            {
                d.subject_id = Some(sid.clone());
                d.updated_at = now();
            }
            if let Some(event_id) = &job.event_id
                && let Some(e) = data.events.iter_mut().find(|e| e.id == *event_id)
            {
                e.subject_id = Some(sid.clone());
                e.updated_at = now();
            }
            if !answer.trim().is_empty() {
                let entry = workspace::TutorContextItem {
                    id: new_id("ctx"),
                    subject_id: Some(sid.clone()),
                    kind: "student_answer".into(),
                    title: format!(
                        "Student context for {}",
                        workspace::job(data, &id)
                            .map(|j| j.objective.clone())
                            .unwrap_or_default()
                    ),
                    text: truncate(&answer, 800),
                    confidence: 0.9,
                    source: "student".into(),
                    ref_id: id.clone(),
                    created_at: now(),
                    updated_at: now(),
                };
                data.tutor_context.push(entry);
            }
        }
        if let Some(q) = data.agent.pending_question.as_mut() {
            q.answered_at = Some(now());
        }
        let refusal = {
            let a = answer.to_lowercase();
            a.contains("don't have")
                || a.contains("dont have")
                || a.contains("no material")
                || a.contains("nothing")
                || a.trim() == "no"
        };
        let Some(j) = workspace::job_mut(data, &id) else {
            return Err("No job with that id.".to_string());
        };
        if refusal && j.requires_input {
            j.status = workspace::JOB_SKIPPED.into();
            j.requires_input = false;
            j.question.clear();
            j.completed_at = Some(now());
            j.updated_at = now();
            j.result = "Student says the requested material is unavailable; no invented content was generated.".into();
        } else {
            j.status = workspace::JOB_PENDING.into();
            j.requires_input = false;
            j.question.clear();
            j.attempts = 0;
            j.next_run_at = now();
            j.updated_at = now();
            j.result = "Student answered; ready to retry.".into();
        }
        let updated = j.clone();
        let refused = refusal && updated.status == workspace::JOB_SKIPPED;
        Ok((updated, refused))
    });
    match out {
        Ok((job, refused)) => {
            if refused {
                let _ = st.learners.update(&user.username, |data| {
                    workspace::record_feedback(
                        data,
                        "job",
                        &id,
                        "skipped",
                        "student reports no material",
                    );
                    Ok(())
                });
            }
            let username = user.username.clone();
            tokio::spawn(async move {
                worker::run_user_now(st, &username).await;
            });
            Json(json!({ "job": job, "message": "Got it. I'm using that now." })).into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn subtask_toggle(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((event_id, subtask_id)): AxumPath<(String, String)>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let out = st.learners.update(&user.username, |data| {
        let (event_clone, subtask_clone) = {
            let event = data
                .events
                .iter_mut()
                .find(|e| e.id == event_id)
                .ok_or_else(|| "No event with that id.".to_string())?;
            let subtask = event
                .subtasks
                .iter_mut()
                .find(|s| s.id == subtask_id)
                .ok_or_else(|| "No subtask with that id.".to_string())?;
            subtask.done = !subtask.done;
            let subtask_clone = subtask.clone();
            event.updated_at = now();
            let event_clone = event.clone();
            (event_clone, subtask_clone)
        };
        Ok((event_clone, subtask_clone))
    });
    match out {
        Ok((event, subtask)) => Json(json!({ "event": event, "subtask": subtask })).into_response(),
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::NOT_FOUND, e),
        Err(e) => learner_error(e),
    }
}

async fn settings_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SettingsPatch>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    if let Some(s) = &body.tutor_style
        && !matches!(s.as_str(), "concise" | "balanced" | "detailed")
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Tutor style must be concise, balanced or detailed.",
        );
    }
    let result = st.learners.update(&user.username, |data| {
        if let Some(v) = body.ai_calendar_write {
            data.settings.ai_calendar_write = v;
        }
        if let Some(v) = body.celebrations {
            data.settings.celebrations = v;
        }
        if let Some(v) = &body.tutor_style {
            data.settings.tutor_style = v.clone();
        }
        if let Some(v) = body.week_start {
            data.settings.week_start = if v == 1 { 1 } else { 0 };
        }
        if let Some(v) = body.reminders_enabled {
            data.settings.reminders_enabled = v;
        }
        if let Some(v) = body.proactive_enabled {
            data.settings.proactive_enabled = v;
            data.agent.proactive_enabled = v;
        }
        if let Some(v) = &body.quiet_start {
            if crate::workspace::minutes_of(v).is_none() {
                return Err("Do not disturb start must be HH:MM.".to_string());
            }
            data.agent.quiet_start = v.clone();
            data.settings.quiet_start = v.clone();
        }
        if let Some(v) = &body.quiet_end {
            if crate::workspace::minutes_of(v).is_none() {
                return Err("Do not disturb end must be HH:MM.".to_string());
            }
            data.agent.quiet_end = v.clone();
            data.settings.quiet_end = v.clone();
        }
        if let Some(v) = body.heartbeat_enabled {
            data.settings.heartbeat_enabled = v;
            if v {
                data.life.heartbeat_next_at = now() + data.settings.heartbeat_minutes.max(5) * 60;
            } else {
                data.life.heartbeat_next_at = 0;
            }
        }
        if let Some(v) = body.heartbeat_minutes {
            data.settings.heartbeat_minutes = v.clamp(5, 120);
            if data.settings.heartbeat_enabled {
                data.life.heartbeat_next_at = now() + data.settings.heartbeat_minutes.max(5) * 60;
            }
        }
        if let Some(v) = &body.calendar_feed_url {
            let v = v.trim();
            if !v.is_empty() {
                match reqwest::Url::parse(v) {
                    Ok(u) if matches!(u.scheme(), "http" | "https") => {}
                    _ => return Err("Calendar feed must be an http(s) iCal address.".to_string()),
                }
            }
            data.life.calendar_feed_url = v.to_string();
            data.life.calendar_feed_last_sync = 0;
            data.life.calendar_feed_status = if v.is_empty() {
                "Off".to_string()
            } else {
                "Saved, waiting to sync".to_string()
            };
        }
        if let Some(interests) = &body.interests {
            let mut clean: Vec<String> = Vec::new();
            for raw in interests.iter().take(12) {
                let topic: String = raw
                    .trim()
                    .chars()
                    .filter(|c| {
                        c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '&' | '\'')
                    })
                    .take(40)
                    .collect();
                let topic = topic.trim().to_string();
                if !topic.is_empty() && !clean.iter().any(|t| t.eq_ignore_ascii_case(&topic)) {
                    clean.push(topic);
                }
            }
            data.settings.interests = clean;
            data.feed.generated_at = 0;
            data.feed.date.clear();
        }
        if let Some(v) = body.today_enabled {
            data.settings.today_enabled = v;
            if v {
                data.today.attempted_at = 0;
            }
        }
        if let Some(v) = body.feed_enabled {
            data.settings.feed_enabled = v;
            if v {
                data.feed.generated_at = 0;
            }
        }
        if let Some(v) = body.adaptive_ui {
            data.settings.adaptive_ui = v;
        }
        if let Some(v) = body.today_notify {
            data.settings.today_notify = v;
        }
        Ok(data.settings.clone())
    });
    let refresh_daily = body.interests.is_some()
        || body.today_enabled == Some(true)
        || body.feed_enabled == Some(true);
    match result {
        Ok(s) => {
            if refresh_daily {
                daily::trigger(&st, &user.username);
            }
            Json(json!({ "settings": s })).into_response()
        }
        Err(e) if !e.starts_with("storage:") => json_error(StatusCode::BAD_REQUEST, e),
        Err(e) => learner_error(e),
    }
}

async fn export(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let data = match load_data(&st, &user.username) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let payload = json!({
        "format": "chalk-learner-export",
        "version": learner::DATA_VERSION,
        "exportedAt": now(),
        "user": {
            "username": user.username,
            "displayName": user.display_name,
            "canvasConnected": user.canvas.is_some(),
            "createdAt": user.created_at,
        },
        "profile": data.profile,
        "onboarding": data.onboarding,
        "onboardingCompleted": data.onboarding_completed,
        "settings": data.settings,
        "subjects": data.subjects,
        "threads": data.threads,
        "chatThreads": data.chat_threads,
        "today": data.today,
        "feed": data.feed,
        "memories": data.memories,
        "documents": data.documents,
        "working": data.working,
        "reviewItems": data.review_items,
        "sessions": data.sessions,
        "events": data.events,
        "proposals": data.proposals,
        "milestones": data.milestones,
        "jobs": data.jobs,
        "notifications": data.notifications,
        "recommendations": data.recommendations,
        "tutorContext": data.tutor_context,
        "decks": data.decks,
        "quizzes": data.quizzes,
        "quizAttempts": data.quiz_attempts,
        "agentProfile": data.agent,
        "canvasSnapshot": data.canvas_snapshot,
        "life": data.life,
        "memoryMd": memory::view(&st.learners, &user.username, ""),
        "memoryStore": memory::export_json(&st.learners, &user.username, &data),
    });
    let mut resp = Json(payload).into_response();
    let filename = format!("chalk-{}-{}.json", user.username, today_local());
    if let Ok(v) = format!("attachment; filename=\"{filename}\"").parse() {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    resp
}

// ---- Canvas (read-only) --------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CanvasSave {
    #[serde(alias = "base_url")]
    base_url: String,
    /// Leave blank to keep the token that's already saved (e.g. when only changing the address).
    #[serde(default)]
    token: String,
}

/// Saves the user's Canvas address + access token after proving they work with a
/// read-only request (GET /api/v1/users/self).
async fn canvas_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CanvasSave>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };

    let base_url = match instructure::normalize_base_url(&body.base_url) {
        Ok(u) => u,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let mut token = body.token.trim().to_string();
    if token.is_empty() {
        match &user.canvas {
            Some(c) if c.base_url == base_url => token = c.token.clone(),
            Some(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "You changed the Canvas address, so paste a token for it.",
                );
            }
            None => return json_error(StatusCode::BAD_REQUEST, "Paste your Canvas access token."),
        }
    }
    if token.len() > 512 || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "That doesn't look like a Canvas access token.",
        );
    }

    let client = match Canvas::new(&base_url, &token) {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let canvas_name = match client.whoami().await {
        Ok(n) => n,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };

    if let Err(e) = st.store.set_canvas(&user.username, &base_url, &token) {
        eprintln!("could not save canvas config: {e}");
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Couldn't save that. Check the Chalk server log.",
        );
    }
    Json(json!({ "ok": true, "canvas_user": canvas_name, "base_url": base_url, "token_hint": token_hint(&token) }))
        .into_response()
}

/// Forgets the saved Canvas address + token.
async fn canvas_disconnect(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.store.clear_canvas(&user.username) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            eprintln!("could not clear canvas config: {e}");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't save that. Check the Chalk server log.",
            )
        }
    }
}

/// The logged-in user's Canvas items due in a month (same data the chat tool reads).
async fn canvas_assignments(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<MonthQuery>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(cfg) = &user.canvas else {
        return json_error(StatusCode::CONFLICT, "Canvas isn't connected yet.");
    };
    let (year, month) = match instructure::parse_month(q.month.as_deref()) {
        Ok(ym) => ym,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let client = match Canvas::new(&cfg.base_url, &cfg.token) {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    match client.assignments_in_month(year, month).await {
        Ok(items) => {
            Json(json!({ "month": format!("{year}-{month:02}"), "items": items })).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_url_defaults_to_the_production_origin() {
        assert_eq!(resolve_public_url(None), "https://chalk.vortice.app");
        assert_eq!(resolve_public_url(Some("   ")), "https://chalk.vortice.app");
        assert_eq!(resolve_public_url(Some(" https://chalk.example/ ")), "https://chalk.example");
        assert_eq!(resolve_public_url(Some("http://127.0.0.1:32786")), "http://127.0.0.1:32786");
    }

    #[test]
    fn accepts_only_plain_opencode_keys() {
        assert!(valid_opencode_key("oc_sk_1a2b3c4d5e6f"));
        assert!(!valid_opencode_key(""));
        assert!(!valid_opencode_key("short"));
        assert!(!valid_opencode_key("oc_sk_key\nPORT=9999"));
        assert!(!valid_opencode_key("oc_sk_key with spaces"));
        assert!(!valid_opencode_key("'oc_sk_quoted'"));
    }

    #[test]
    fn env_writer_replaces_key_and_keeps_other_settings() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            env::temp_dir().join(format!("chalk-env-test-{}-{stamp}.env", std::process::id()));
        std::fs::write(
            &path,
            "FOO=bar\nOPENCODE_API_KEY=old\n# keep me\nexport OPENCODE_API_KEY=older\nBAZ=qux\n",
        )
        .unwrap();

        write_env_value(&path, "OPENCODE_API_KEY", "oc_sk_new").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("FOO=bar"));
        assert!(text.contains("# keep me"));
        assert!(text.contains("BAZ=qux"));
        assert!(text.contains("OPENCODE_API_KEY=oc_sk_new"));
        assert!(!text.contains("old"));
        assert_eq!(text.matches("OPENCODE_API_KEY=").count(), 1);

        // A missing file/trailing entry is appended.
        let other = path.with_extension("append.env");
        write_env_value(&other, "OPENCODE_API_KEY", "oc_sk_second").unwrap();
        assert_eq!(
            std::fs::read_to_string(&other).unwrap(),
            "OPENCODE_API_KEY=oc_sk_second\n"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&other);
    }
}
