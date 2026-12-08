//! In-process mistral.rs engine.
//!
//! Chalk normally talks to Ollama over HTTP. This module lets it run a model *inside the
//! server* with the `mistralrs` crate instead: one program, no external model server. The
//! engine is only built when the mistral.rs provider is selected, and it is dropped when the
//! user switches back to Ollama so the RAM is released.
//!
//! Everything it owns lives under `./models` (override with `MISTRALRS_MODELS`):
//!
//! * `models/ollama/` — model files copied (hard-linked when possible) from an existing Ollama
//!   install, so switching engines does not download the same weights again. Projector files are
//!   kept too but not loaded unless `MISTRALRS_VISION=1`.
//! * `models/hub/` — Hugging Face downloads for models Ollama does not have.
//!
//! The `models/` directory is git-ignored.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use hf_hub::{Repo, RepoType, api::sync::ApiBuilder};
use mistralrs::{
    CalledFunction, ChatCompletionResponse, Function, GgufModelBuilder, Model, RequestBuilder,
    Response, TextMessageRole, Tool, ToolCallResponse, ToolCallType, ToolChoice, ToolType,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, RwLock, mpsc};

use crate::model::{ModelEvent, ModelReply, Think};

pub const DEFAULT_MISTRAL_MODEL: &str = crate::models::DEFAULT_MODEL;

/// A loaded model stays resident (and is kept warm) for this long after it was last used, then
/// is released so an idle machine gets its RAM back. The next message reloads it automatically.
const KEEP_WARM: Duration = Duration::from_secs(24 * 60 * 60);
/// While warm, a one-token request this often keeps the weights from being paged out.
const WARM_PING_EVERY: Duration = Duration::from_secs(8 * 60);
/// A load that fails (almost always "not enough free memory right now") is retried on its own.
const MAX_AUTO_RETRIES: u32 = 30;
/// How long a chat waits for a model that is still loading before giving up.
// A cold load on a slow, memory-constrained Mac can take a long time. Keep showing the
// "Loading…" status instead of failing the first message after a restart.
const LOAD_WAIT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ImportedModel {
    /// The Ollama name, e.g. `qwen3.5:2b`.
    pub id: String,
    pub label: String,
    /// File name inside `models/ollama/`.
    pub file: String,
    /// Vision/audio projector file, when Ollama's manifest has one.
    #[serde(default)]
    pub mmproj: Option<String>,
    pub size_gb: f64,
    /// Always `ollama` for now; leaves room for future import sources.
    pub source: String,
}

#[derive(Default, Serialize, Deserialize)]
struct ImportIndex {
    #[serde(default)]
    models: Vec<ImportedModel>,
}

/// A point-in-time view of the in-process engine, shown in the model menu.
#[derive(Clone, Default, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub model: Option<String>,
    /// idle, downloading, loading, ready, error
    pub phase: String,
    pub busy: bool,
    pub ready: bool,
    pub error: Option<String>,
    /// False when retrying cannot help (unsupported architecture, missing projector,
    /// corrupt file). The UI says so instead of telling the student to close apps.
    pub retryable: bool,
    pub imported: usize,
    pub models_dir: String,
    pub downloading: Option<String>,
    pub download_done: usize,
    pub download_total: usize,
    pub download_error: Option<String>,
}

#[derive(Default)]
struct LoadInfo {
    model: Option<String>,
    phase: String,
    error: Option<String>,
    retryable: bool,
}

#[derive(Default)]
struct DownloadInfo {
    running: bool,
    current: Option<String>,
    done: usize,
    total: usize,
    error: Option<String>,
}

struct Loaded {
    id: String,
    model: Arc<Model>,
}

struct Inner {
    models_dir: PathBuf,
    hub_dir: PathBuf,
    ollama_dir: PathBuf,
    loaded: RwLock<Option<Loaded>>,
    load: Mutex<LoadInfo>,
    /// Incremented whenever the desired model changes; older loads drop their result.
    generation: AtomicU64,
    build_gate: AsyncMutex<()>,
    import_gate: AsyncMutex<()>,
    importing: Mutex<bool>,
    download: Mutex<DownloadInfo>,
    download_gate: AsyncMutex<()>,
    /// Last time a chat (or summary) used the model; drives the 24-hour keep-warm window.
    last_used: Mutex<Instant>,
    /// Consecutive automatic retries of a failed load.
    retries: AtomicU32,
}

/// Cheap to clone; all clones share one engine and one loaded model.
#[derive(Clone)]
pub struct Inference {
    inner: Arc<Inner>,
}

impl Inference {
    pub fn new(models_dir: PathBuf) -> Self {
        let models_dir = absolute(models_dir);
        let hub_dir = models_dir.join("hub");
        let ollama_dir = models_dir.join("ollama");
        let _ = fs::create_dir_all(&hub_dir);
        let _ = fs::create_dir_all(&ollama_dir);
        Self {
            inner: Arc::new(Inner {
                models_dir,
                hub_dir,
                ollama_dir,
                loaded: RwLock::new(None),
                load: Mutex::new(LoadInfo {
                    phase: "idle".into(),
                    retryable: true,
                    ..LoadInfo::default()
                }),
                generation: AtomicU64::new(0),
                build_gate: AsyncMutex::new(()),
                import_gate: AsyncMutex::new(()),
                importing: Mutex::new(false),
                download: Mutex::new(DownloadInfo::default()),
                download_gate: AsyncMutex::new(()),
                last_used: Mutex::new(Instant::now()),
                retries: AtomicU32::new(0),
            }),
        }
    }

    /// Record that the model was just used.
    fn touch(&self) {
        *self
            .inner
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn idle_for(&self) -> Duration {
        self.inner
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    /// Background upkeep, started once at launch:
    ///
    /// * keeps a loaded model warm for 24 hours after its last use (a tiny request every few
    ///   minutes so the OS doesn't page the weights out), then releases it;
    /// * retries a failed load by itself — on a busy 8 GB machine the usual cause is simply that
    ///   there wasn't enough free memory at that moment.
    pub fn start_upkeep(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut last_ping = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                let status = this.status();
                match status.phase.as_str() {
                    "ready" => {
                        this.inner.retries.store(0, Ordering::SeqCst);
                        if this.idle_for() > KEEP_WARM {
                            this.unload();
                        } else if last_ping.elapsed() >= WARM_PING_EVERY
                            && this.idle_for() >= WARM_PING_EVERY
                        {
                            last_ping = Instant::now();
                            if let Some(id) = status.model.as_deref() {
                                if let Some(model) = this.loaded_model(id).await {
                                    let request = RequestBuilder::new()
                                        .add_message(TextMessageRole::User, "ok")
                                        .set_sampler_max_len(1)
                                        .enable_thinking(false);
                                    let _ = model.send_chat_request(request).await;
                                }
                            }
                        }
                    }
                    "error" => {
                        // A bad architecture, a missing projector or a corrupt file will fail
                        // exactly the same way every time. Only retry the causes that can clear
                        // up on their own (memory pressure, a temporary download failure).
                        if !status.retryable {
                            continue;
                        }
                        let tries = this.inner.retries.fetch_add(1, Ordering::SeqCst);
                        if tries < MAX_AUTO_RETRIES
                            && let Some(id) = status.model
                        {
                            this.ensure_loaded(&id);
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    async fn loaded_model(&self, id: &str) -> Option<Arc<Model>> {
        let guard = self.inner.loaded.read().await;
        guard
            .as_ref()
            .filter(|l| same_id(&l.id, id))
            .map(|l| l.model.clone())
    }

    pub fn models_dir(&self) -> &Path {
        &self.inner.models_dir
    }

    fn hub_dir(&self) -> &Path {
        &self.inner.hub_dir
    }

    fn lock_load(&self) -> std::sync::MutexGuard<'_, LoadInfo> {
        self.inner.load.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> EngineStatus {
        let load = self.lock_load();
        let download = self
            .inner
            .download
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let busy = matches!(load.phase.as_str(), "downloading" | "loading");
        EngineStatus {
            model: load.model.clone(),
            phase: if load.phase.is_empty() {
                "idle".into()
            } else {
                load.phase.clone()
            },
            busy,
            ready: load.phase == "ready",
            error: load.error.clone(),
            retryable: load.retryable,
            imported: self.imported_models().len(),
            models_dir: self.inner.models_dir.display().to_string(),
            downloading: download.current.clone(),
            download_done: download.done,
            download_total: download.total,
            download_error: download.error.clone(),
        }
    }

    pub fn is_ready(&self, model: &str) -> bool {
        let load = self.lock_load();
        load.phase == "ready" && load.model.as_deref().is_some_and(|m| same_id(m, model))
    }

    /// Start loading `id` in the background if it is not already loaded or loading.
    pub fn ensure_loaded(&self, id: &str) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        {
            let load = self.lock_load();
            if load.model.as_deref().is_some_and(|m| same_id(m, id))
                && matches!(load.phase.as_str(), "downloading" | "loading" | "ready")
            {
                return;
            }
        }
        let downloading = self.local_model(id).is_none() && !self.cached_in_hub(id);
        {
            let mut load = self.lock_load();
            load.model = Some(id.to_string());
            load.phase = if downloading {
                "downloading".into()
            } else {
                "loading".into()
            };
            load.error = None;
            load.retryable = true;
        }
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let this = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let _gate = this.inner.build_gate.lock().await;
            if this.inner.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            // Free the previous model before loading the next one. On an 8 GB machine two
            // models at once would swap or die.
            *this.inner.loaded.write().await = None;
            match build_model(&this, &id).await {
                Ok(model) => {
                    if this.inner.generation.load(Ordering::SeqCst) != generation {
                        drop(model);
                        return;
                    }
                    *this.inner.loaded.write().await = Some(Loaded {
                        id: id.clone(),
                        model: Arc::new(model),
                    });
                    let mut load = this.lock_load();
                    load.model = Some(id);
                    load.phase = "ready".into();
                    load.error = None;
                    load.retryable = true;
                    drop(load);
                    this.prefetch_missing();
                }
                Err(e) => {
                    if this.inner.generation.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let retryable = load_error_is_retryable(&e);
                    let mut load = this.lock_load();
                    load.phase = "error".into();
                    load.error = Some(e);
                    load.retryable = retryable;
                }
            }
        });
    }

    /// Drop the in-process model (used when switching back to Ollama).
    pub fn unload(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut load = self.lock_load();
            load.model = None;
            load.phase = "idle".into();
            load.error = None;
            load.retryable = true;
        }
        let inner = self.inner.clone();
        tokio::spawn(async move {
            *inner.loaded.write().await = None;
        });
    }

    /// The loaded model, waiting for it if it is still loading or downloading. A failed load is
    /// retried (see `start_upkeep`) instead of being reported on the first miss.
    async fn ready_model(&self, id: &str) -> Result<Arc<Model>, String> {
        self.touch();
        let deadline = Instant::now() + LOAD_WAIT;
        let mut kicked = false;
        loop {
            if let Some(model) = self.loaded_model(id).await {
                self.touch();
                return Ok(model);
            }
            let status = self.status();
            let same = status.model.as_deref().is_some_and(|m| same_id(m, id));
            if status.busy && same {
                // Still loading/downloading: keep waiting.
            } else if status.error.is_some() && same {
                let error = status
                    .error
                    .unwrap_or_default()
                    .trim_end_matches('.')
                    .to_string();
                if !status.retryable {
                    return Err(format!("Chalk couldn't load {}: {error}.", label_for(id)));
                }
                let tries = self.inner.retries.load(Ordering::SeqCst);
                if tries >= MAX_AUTO_RETRIES || Instant::now() >= deadline {
                    return Err(format!(
                        "Chalk couldn't load {}: {error}. Close a few other apps to free up memory; Chalk keeps retrying in the background.",
                        label_for(id)
                    ));
                }
                // Let the upkeep loop (or this call) retry; don't hammer the loader.
                if !kicked {
                    kicked = true;
                    self.inner.retries.fetch_add(1, Ordering::SeqCst);
                    self.ensure_loaded(id);
                }
            } else {
                self.ensure_loaded(id);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "{} is still loading. This only happens after a restart; send your message again in a minute.",
                    label_for(id)
                ));
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
    }

    /// Stream a chat request through the embedded engine.
    pub fn stream(
        &self,
        id: &str,
        messages: Vec<Value>,
        tools: Vec<Value>,
        require_tool: bool,
        think: Think,
        max_tokens: u32,
    ) -> mpsc::Receiver<ModelEvent> {
        let (tx, rx) = mpsc::channel(128);
        let this = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            // While the model loads (first message after a restart) keep the chat informed
            // instead of leaving it silent.
            let model = {
                let wait = this.ready_model(&id);
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        r = &mut wait => break r,
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {
                            let st = this.status();
                            let what = if st.phase == "downloading" { "Downloading" } else { "Loading" };
                            if tx.send(ModelEvent::Status(format!("{what} {}…", label_for(&id)))).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            };
            let model = match model {
                Ok(m) => m,
                Err(e) => {
                    let _ = tx.send(ModelEvent::Error(e)).await;
                    return;
                }
            };
            let request = match request_builder(&messages, &tools, require_tool, think, max_tokens)
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(ModelEvent::Error(e)).await;
                    return;
                }
            };
            let mut stream = match model.stream_chat_request(request).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx
                        .send(ModelEvent::Error(format!(
                            "mistral.rs couldn't start the reply: {e}"
                        )))
                        .await;
                    return;
                }
            };
            let mut reply = ModelReply::default();
            while let Some(event) = stream.next().await {
                match event {
                    Response::Chunk(chunk) => {
                        for choice in &chunk.choices {
                            if let Some(c) =
                                choice.delta.content.as_deref().filter(|s| !s.is_empty())
                            {
                                reply.content.push_str(c);
                                if tx.send(ModelEvent::Content(c.to_string())).await.is_err() {
                                    return;
                                }
                            }
                            if let Some(t) = choice
                                .delta
                                .reasoning_content
                                .as_deref()
                                .filter(|s| !s.is_empty())
                            {
                                reply.thinking.push_str(t);
                                if tx.send(ModelEvent::Thinking(t.to_string())).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Response::Done(done) => {
                        apply_final(&mut reply, &done);
                        let _ = tx.send(ModelEvent::Done(reply)).await;
                        return;
                    }
                    Response::ModelError(message, partial) => {
                        apply_final(&mut reply, &partial);
                        let _ = tx.send(ModelEvent::Error(message)).await;
                        return;
                    }
                    Response::InternalError(e) | Response::ValidationError(e) => {
                        let _ = tx
                            .send(ModelEvent::Error(format!("mistral.rs failed: {e}")))
                            .await;
                        return;
                    }
                    _ => {}
                }
            }
            let _ = tx.send(ModelEvent::Done(reply)).await;
        });
        rx
    }

    /// Non-streaming completion for summaries and background maintenance.
    pub async fn complete(
        &self,
        id: &str,
        messages: Vec<Value>,
        max_tokens: u32,
    ) -> Result<String, String> {
        let model = self.ready_model(id).await?;
        let request = request_builder(&messages, &[], false, Think::Off, max_tokens)?;
        let response = model
            .send_chat_request(request)
            .await
            .map_err(|e| format!("mistral.rs couldn't answer: {e}"))?;
        response
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "mistral.rs returned no text.".to_string())
    }

    /// Copy/link models that already exist in Ollama into `models/ollama`.
    ///
    /// Returns the number of models now available locally. Hard links are used when the two
    /// paths are on the same filesystem (instant, no extra disk); otherwise the file is copied.
    pub async fn import_ollama(&self) -> Result<usize, String> {
        let _gate = self.inner.import_gate.lock().await;
        {
            let mut importing = self
                .inner
                .importing
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *importing {
                return Ok(self.imported_models().len());
            }
            *importing = true;
        }
        let inner = self.inner.clone();
        let result = tokio::task::spawn_blocking(move || inner.import_blocking())
            .await
            .map_err(|e| format!("Couldn't import Ollama models: {e}"))
            .and_then(|r| r);
        let mut importing = self
            .inner
            .importing
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *importing = false;
        result
    }

    pub fn imported_models(&self) -> Vec<ImportedModel> {
        self.inner.imported_models()
    }

    pub fn local_model(&self, id: &str) -> Option<PathBuf> {
        self.inner.local_model(id)
    }

    pub fn local_projector(&self, id: &str) -> Option<PathBuf> {
        let from_index = self
            .inner
            .imported_models()
            .into_iter()
            .find(|m| same_id(&m.id, id))
            .and_then(|m| m.mmproj)
            .map(|file| self.inner.ollama_dir.join(file))
            .filter(|p| p.is_file());
        if from_index.is_some() {
            return from_index;
        }
        // Older imports may not have recorded the projector even though the file is there.
        let prefix = format!("{}-mmproj-", safe_name(id));
        files_under(&self.inner.ollama_dir, 1)
            .into_iter()
            .find(|p| {
                p.file_name()
                    .and_then(|f| f.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".gguf"))
            })
    }

    pub fn imported_size(&self, id: &str) -> Option<f64> {
        self.inner
            .imported_models()
            .into_iter()
            .find(|m| same_id(&m.id, id))
            .map(|m| m.size_gb)
    }

    pub fn cached_in_hub(&self, id: &str) -> bool {
        let Some(entry) = crate::models::catalog_entry(id) else {
            return false;
        };
        let (Some(repo), Some(file)) = (entry.download_repo, entry.download_file) else {
            return false;
        };
        if !cached_file(self.hub_dir(), repo, file) {
            return false;
        }
        if entry.mmproj_required || vision_enabled() {
            if let Some(mmproj) = entry.download_mmproj {
                return cached_file(self.hub_dir(), repo, mmproj);
            }
        }
        true
    }

    /// Download every catalog model that isn't in Ollama or `./models` yet. Runs in the
    /// background; the model menu reports progress. A model is only loaded into memory when
    /// it is selected.
    pub fn prefetch_missing(&self) {
        if std::env::var("MISTRALRS_PREFETCH").is_ok_and(|v| {
            v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
        }) {
            return;
        }
        // Don't compete with the model the user is waiting for. The load task calls this again
        // once the selected model is ready.
        {
            let phase = self.lock_load().phase.clone();
            if matches!(phase.as_str(), "loading" | "downloading") {
                return;
            }
        }
        let this = self.clone();
        tokio::spawn(async move {
            let _gate = this.inner.download_gate.lock().await;
            {
                let state = this
                    .inner
                    .download
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if state.running {
                    return;
                }
            }
            let missing: Vec<(
                &'static str,
                &'static str,
                &'static str,
                Option<&'static str>,
            )> = crate::models::CATALOG
                .iter()
                .filter(|c| this.local_model(c.id).is_none() && !this.cached_in_hub(c.id))
                .filter_map(|c| {
                    Some((
                        c.id,
                        c.download_repo?,
                        c.download_file?,
                        (c.mmproj_required || vision_enabled())
                            .then_some(c.download_mmproj)
                            .flatten(),
                    ))
                })
                .collect();
            {
                let mut state = this
                    .inner
                    .download
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.running = true;
                state.current = None;
                state.done = 0;
                state.total = missing.len();
                state.error = None;
            }
            for (id, repo, file, mmproj) in missing {
                if this.local_model(id).is_some() || this.cached_in_hub(id) {
                    let mut state = this
                        .inner
                        .download
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    state.done += 1;
                    continue;
                }
                {
                    let mut state = this
                        .inner
                        .download
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    state.current = Some(id.to_string());
                }
                let hub = this.hub_dir().to_path_buf();
                let result = tokio::task::spawn_blocking(move || {
                    download_one(&hub, repo, file)?;
                    if let Some(mmproj) = mmproj {
                        download_one(&hub, repo, mmproj)?;
                    }
                    Ok::<(), String>(())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                let mut state = this
                    .inner
                    .download
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(()) => state.done += 1,
                    Err(e) => {
                        state.error = Some(e);
                        state.done += 1;
                    }
                }
            }
            let mut state = this
                .inner
                .download
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.running = false;
            state.current = None;
        });
    }
}

fn build_model(
    inference: &Inference,
    id: &str,
) -> impl std::future::Future<Output = Result<Model, String>> {
    let id = id.to_string();
    let local = inference.local_model(&id);
    let hub = inference.hub_dir().to_path_buf();
    let context = std::env::var("MODEL_CONTEXT")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(16_384)
        .clamp(2_048, 131_072);
    let logging =
        std::env::var("MISTRALRS_LOG").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    // Chalk only sends text, so the projector is skipped by default. Some architectures
    // (Gemma 4) are multimodal-only and refuse to load without it; for those Chalk always
    // loads it, and `MISTRALRS_VISION=1` remains the opt-in for other multimodal models.
    let use_vision = vision_enabled();
    let catalog = crate::models::catalog_entry(&id);
    let local_architecture = local.as_deref().and_then(gguf_architecture);
    let needs_projector = local_architecture
        .as_deref()
        .is_some_and(architecture_requires_projector)
        || catalog.is_some_and(|entry| entry.mmproj_required);
    let load_projector = use_vision || needs_projector;
    async move {
        let result = if let Some(path) = local {
            let dir = path
                .parent()
                .ok_or_else(|| format!("The model file for {id} has no parent directory."))?;
            let file = path
                .file_name()
                .and_then(|f| f.to_str())
                .ok_or_else(|| format!("The model file for {id} has an invalid name."))?
                .to_string();
            let mmproj = load_projector
                .then(|| inference.local_projector(&id))
                .flatten()
                .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_string()));
            if needs_projector && mmproj.is_none() {
                return Err(format!(
                    "{} needs its companion vision projector, but it isn't in {}. Re-import it from Ollama, or delete its GGUF files and let Chalk download it again.",
                    label_for(&id),
                    dir.display()
                ));
            }
            let builder = GgufModelBuilder::new(dir.to_string_lossy().to_string(), vec![file])
                .with_max_num_seqs(1)
                .with_max_model_len(context)
                .from_hf_cache_path(hub.clone());
            let builder = if let Some(mmproj) = mmproj {
                builder.with_mmproj_files(vec![mmproj])
            } else {
                builder
            };
            let builder = if logging {
                builder.with_logging()
            } else {
                builder
            };
            builder.build().await
        } else if let Some(entry) = catalog
            && let (Some(repo), Some(file)) = (entry.download_repo, entry.download_file)
        {
            if needs_projector && entry.download_mmproj.is_none() {
                return Err(format!(
                    "{} needs a vision projector, but its download source doesn't publish one. Pick another model.",
                    label_for(&id)
                ));
            }
            let builder = GgufModelBuilder::new(repo, vec![file])
                .with_max_num_seqs(1)
                .with_max_model_len(context)
                .from_hf_cache_path(hub.clone());
            let builder = if load_projector {
                if let Some(mmproj) = entry.download_mmproj {
                    builder.with_mmproj_files(vec![mmproj])
                } else {
                    builder
                }
            } else {
                builder
            };
            let builder = if logging {
                builder.with_logging()
            } else {
                builder
            };
            builder.build().await
        } else {
            return Err(format!(
                "{} isn't available locally and has no download source. Pick another model.",
                label_for(&id)
            ));
        };
        result.map_err(|e| friendly_load_error(&id, &format!("{e:#}")))
    }
}

/// Architectures that mistral.rs can only load as multimodal models. Keep this in sync with
/// `PROJECTOR_REQUIRED_ARCHITECTURES` in mistral.rs; Gemma 4 is the one Chalk ships today.
const PROJECTOR_REQUIRED_ARCHITECTURES: &[&str] = &[
    "gemma3n",
    "gemma4",
    "llama4",
    "muse-glimmer",
    "qwen2vl",
    "qwen3vl",
    "qwen3vlmoe",
];

fn architecture_requires_projector(architecture: &str) -> bool {
    PROJECTOR_REQUIRED_ARCHITECTURES
        .iter()
        .any(|required| architecture.eq_ignore_ascii_case(required))
}

/// Read `general.architecture` from a GGUF header without loading the weights. The header is a
/// few KB at the front; a corrupt or truncated file returns `None` and loading reports the real
/// error instead.
fn gguf_architecture(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = fs::File::open(path).ok()?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).ok()?;
    if &magic != b"GGUF" {
        return None;
    }
    let mut u32_buf = [0u8; 4];
    let mut u64_buf = [0u8; 8];
    file.read_exact(&mut u32_buf).ok()?; // version
    file.read_exact(&mut u64_buf).ok()?; // tensor count
    file.read_exact(&mut u64_buf).ok()?; // metadata kv count
    let count = u64::from_le_bytes(u64_buf).min(100_000);
    for _ in 0..count {
        let key = read_gguf_string(&mut file)?;
        file.read_exact(&mut u32_buf).ok()?;
        let kind = u32::from_le_bytes(u32_buf);
        if key == "general.architecture" {
            return (kind == 8).then(|| read_gguf_string(&mut file)).flatten();
        }
        skip_gguf_value(&mut file, kind, 0)?;
    }
    None
}

fn read_gguf_string<R: std::io::Read>(reader: &mut R) -> Option<String> {
    let mut len_buf = [0u8; 8];
    reader.read_exact(&mut len_buf).ok()?;
    let len = u64::from_le_bytes(len_buf);
    if len > 16 * 1024 * 1024 {
        return None;
    }
    let mut bytes = vec![0u8; len as usize];
    reader.read_exact(&mut bytes).ok()?;
    String::from_utf8(bytes).ok()
}

fn skip_gguf_value<R: std::io::Read>(reader: &mut R, kind: u32, depth: u8) -> Option<()> {
    if depth > 8 {
        return None;
    }
    let fixed = match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4 | 5 | 6 => 4,
        10 | 11 | 12 => 8,
        8 => {
            let mut len_buf = [0u8; 8];
            reader.read_exact(&mut len_buf).ok()?;
            let len = u64::from_le_bytes(len_buf);
            if len > 256 * 1024 * 1024 {
                return None;
            }
            return discard_bytes(reader, len);
        }
        9 => {
            let mut kind_buf = [0u8; 4];
            reader.read_exact(&mut kind_buf).ok()?;
            let item_kind = u32::from_le_bytes(kind_buf);
            let mut len_buf = [0u8; 8];
            reader.read_exact(&mut len_buf).ok()?;
            let len = u64::from_le_bytes(len_buf).min(1_000_000);
            for _ in 0..len {
                skip_gguf_value(reader, item_kind, depth + 1)?;
            }
            return Some(());
        }
        _ => return None,
    };
    discard_bytes(reader, fixed)
}

fn discard_bytes<R: std::io::Read>(reader: &mut R, mut remaining: u64) -> Option<()> {
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let take = remaining.min(buf.len() as u64) as usize;
        reader.read_exact(&mut buf[..take]).ok()?;
        remaining -= take as u64;
    }
    Some(())
}

fn friendly_load_error(id: &str, error: &str) -> String {
    let label = label_for(id);
    let lower = error.to_lowercase();
    if lower.contains("supported only as a multimodal model") {
        return format!(
            "{label} needs its companion vision projector. Chalk loads it automatically when it is available; re-import {label} from Ollama or delete its model files so Chalk can download them again."
        );
    }
    if lower.contains("requires its original `config.json`")
        || lower.contains("pass `--tok-model-id")
        || lower.contains("tokenizer")
    {
        return format!(
            "{label} needs a small config/tokenizer download from Hugging Face before it can run. Check the connection and try again."
        );
    }
    if lower.contains("usable under the memory goal") {
        return format!(
            "{label} doesn't fit in the memory that is free right now. Close memory-heavy apps (browsers, video calls, other model servers), then pick it again; Qwen 3.5 · 2B needs much less memory. You can also switch Runs with to Ollama in the model menu. Chalk retries on its own."
        );
    }
    if lower.contains("out of memory")
        || lower.contains("failed to allocate")
        || lower.contains("memory allocation")
    {
        return format!(
            "{label} needs more free memory. Close a few memory-heavy apps; Chalk retries on its own."
        );
    }
    error.to_string()
}

fn load_error_is_retryable(error: &str) -> bool {
    let lower = error.to_lowercase();
    // Configuration errors never fix themselves. Retrying them only makes the UI look stuck.
    ![
        "supported only as a multimodal model",
        "requires its original `config.json`",
        "pass `--tok-model-id",
        "companion vision projector",
        "needs a vision projector",
        "not supported",
        "unsupported",
        "invalid gguf",
        "corrupt",
        "no such file",
        "does not contain",
        "tokenizer",
        "is not available",
    ]
    .iter()
    .any(|permanent| lower.contains(permanent))
}

fn request_builder(
    messages: &[Value],
    tools: &[Value],
    require_tool: bool,
    think: Think,
    max_tokens: u32,
) -> Result<RequestBuilder, String> {
    let mut request = RequestBuilder::new();
    for message in messages {
        let role = message["role"].as_str().unwrap_or("user");
        let content = message["content"].as_str().unwrap_or("");
        match role {
            "assistant" if message["tool_calls"].is_array() => {
                let calls = message["tool_calls"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .enumerate()
                            .filter_map(|(i, c)| tool_call(c, i))
                            .collect()
                    })
                    .unwrap_or_default();
                request =
                    request.add_message_with_tool_call(TextMessageRole::Assistant, content, calls);
            }
            "tool" => {
                let id = message["tool_call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| message["tool_name"].as_str())
                    .unwrap_or("");
                request = request.add_tool_message(content, id);
            }
            "assistant" => {
                request = request.add_message(TextMessageRole::Assistant, content);
            }
            "system" => {
                request = request.add_message(TextMessageRole::System, content);
            }
            _ => {
                request = request.add_message(TextMessageRole::User, content);
            }
        }
    }
    let tools: Vec<Tool> = tools.iter().filter_map(convert_tool).collect();
    if !tools.is_empty() {
        request = request.set_tools(tools).set_tool_choice(if require_tool {
            ToolChoice::Required
        } else {
            ToolChoice::Auto
        });
    }
    request = request
        .set_sampler_max_len(max_tokens as usize)
        .enable_thinking(!matches!(think, Think::Off));
    Ok(request)
}

fn convert_tool(value: &Value) -> Option<Tool> {
    let function = &value["function"];
    let name = function["name"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let description = function["description"].as_str().map(str::to_string);
    let parameters = function["parameters"].as_object().map(|obj| {
        obj.iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<_, _>>()
    });
    if parameters.is_none() {
        return None;
    }
    Some(Tool {
        tp: ToolType::Function,
        function: Function {
            description,
            name: name.to_string(),
            parameters,
            strict: None,
        },
    })
}

fn tool_call(call: &Value, index: usize) -> Option<ToolCallResponse> {
    let function = &call["function"];
    let name = function["name"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let arguments = match &function["arguments"] {
        Value::String(s) if !s.trim().is_empty() => s.clone(),
        Value::Null => "{}".into(),
        other if other.is_object() => other.to_string(),
        _ => "{}".into(),
    };
    let id = call["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("call_{index}"));
    Some(ToolCallResponse {
        index,
        id,
        tp: ToolCallType::Function,
        function: CalledFunction {
            name: name.to_string(),
            arguments,
        },
    })
}

fn apply_final(reply: &mut ModelReply, response: &ChatCompletionResponse) {
    let Some(choice) = response.choices.first() else {
        return;
    };
    if let Some(content) = choice.message.content.as_deref().filter(|s| !s.is_empty()) {
        reply.content = content.to_string();
    }
    if let Some(thinking) = choice
        .message
        .reasoning_content
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        reply.thinking = thinking.to_string();
    }
    if let Some(calls) = &choice.message.tool_calls {
        reply.tool_calls = calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.function.name,
                        "arguments": c.function.arguments,
                    }
                })
            })
            .collect();
    }
}

impl Inner {
    fn index_path(&self) -> PathBuf {
        self.ollama_dir.join("index.json")
    }

    fn imported_models(&self) -> Vec<ImportedModel> {
        let Ok(text) = fs::read_to_string(self.index_path()) else {
            return Vec::new();
        };
        let Ok(index) = serde_json::from_str::<ImportIndex>(&text) else {
            return Vec::new();
        };
        index
            .models
            .into_iter()
            .filter(|m| self.ollama_dir.join(&m.file).is_file())
            .collect()
    }

    fn local_model(&self, id: &str) -> Option<PathBuf> {
        self.imported_models()
            .into_iter()
            .find(|m| same_id(&m.id, id))
            .map(|m| self.ollama_dir.join(m.file))
            .filter(|p| p.is_file())
    }

    fn import_blocking(&self) -> Result<usize, String> {
        let ollama_root = ollama_models_dir();
        let manifests = ollama_root.join("manifests");
        if !manifests.is_dir() {
            // No Ollama install: keep whatever was imported on an earlier run.
            return Ok(self.imported_models().len());
        }
        let mut index = read_index(&self.index_path());
        for manifest_path in files_under(&manifests, 6) {
            let Ok(text) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let Some(id) = ollama_id(&manifests, &manifest_path) else {
                continue;
            };
            let layer = |media: &str| -> Option<(String, u64)> {
                manifest["layers"].as_array()?.iter().find_map(|layer| {
                    if layer["mediaType"].as_str() == Some(media) {
                        Some((
                            layer["digest"].as_str()?.to_string(),
                            layer["size"].as_u64()?,
                        ))
                    } else {
                        None
                    }
                })
            };
            let Some((digest, size)) = layer("application/vnd.ollama.image.model") else {
                continue;
            };
            let projector = layer("application/vnd.ollama.image.projector");
            let blob = ollama_root.join("blobs").join(digest.replace(':', "-"));
            if !blob.is_file() {
                continue;
            }
            let file = format!("{}-{}.gguf", safe_name(&id), short_hash(&id));
            let dest = self.ollama_dir.join(&file);
            let already = dest.metadata().map(|m| m.len() == size).unwrap_or(false);
            if !already {
                if let Err(e) = link_or_copy(&blob, &dest) {
                    eprintln!("chalk: couldn't import Ollama model {id}: {e}");
                    continue;
                }
            }
            let mmproj = projector.and_then(|(proj_digest, proj_size)| {
                let source = ollama_root
                    .join("blobs")
                    .join(proj_digest.replace(':', "-"));
                if !source.is_file() {
                    return None;
                }
                let name = format!("{}-mmproj-{}.gguf", safe_name(&id), short_hash(&id));
                let target = self.ollama_dir.join(&name);
                let present = target
                    .metadata()
                    .map(|m| m.len() == proj_size)
                    .unwrap_or(false);
                if present || link_or_copy(&source, &target).is_ok() {
                    Some(name)
                } else {
                    None
                }
            });
            let entry = ImportedModel {
                id: id.clone(),
                label: label_for(&id).to_string(),
                file,
                mmproj,
                size_gb: (size as f64 / 1e9 * 10.0).round() / 10.0,
                source: "ollama".into(),
            };
            if let Some(existing) = index.models.iter_mut().find(|m| same_id(&m.id, &id)) {
                *existing = entry;
            } else {
                index.models.push(entry);
            }
        }
        // Drop entries whose files disappeared.
        index
            .models
            .retain(|m| self.ollama_dir.join(&m.file).is_file());
        write_index(&self.index_path(), &index)?;
        Ok(index.models.len())
    }
}

fn read_index(path: &Path) -> ImportIndex {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn vision_enabled() -> bool {
    std::env::var("MISTRALRS_VISION")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes"))
}

fn download_one(hub: &Path, repo: &str, file: &str) -> Result<(), String> {
    let api = ApiBuilder::new()
        .with_cache_dir(hub.to_path_buf())
        .build()
        .map_err(|e| format!("Couldn't open the model download cache: {e}"))?;
    let repo = api.repo(Repo::new(repo.to_string(), RepoType::Model));
    repo.get(file)
        .map(|_| ())
        .map_err(|e| format!("Couldn't download {file}: {e}"))
}

fn cached_file(hub: &Path, repo: &str, file: &str) -> bool {
    let snapshots = hub
        .join(format!("models--{}", repo.replace('/', "--")))
        .join("snapshots");
    files_under(&snapshots, 3)
        .iter()
        .any(|p| p.file_name().and_then(|f| f.to_str()) == Some(file))
}

fn write_index(path: &Path, index: &ImportIndex) -> Result<(), String> {
    let text = serde_json::to_string_pretty(index).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("Couldn't save {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.is_file() {
        let _ = fs::remove_file(to);
    }
    match fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            let tmp = to.with_extension("part");
            fs::copy(from, &tmp)?;
            fs::rename(&tmp, to)
        }
    }
}

fn ollama_models_dir() -> PathBuf {
    std::env::var("OLLAMA_MODELS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| Path::new(&h).join(".ollama/models"))
                .filter(|dir| dir.is_dir())
        })
        // The Linux installer for Ollama runs it as its own `ollama` user, which keeps models here.
        .or_else(|| {
            Some(PathBuf::from("/usr/share/ollama/.ollama/models")).filter(|dir| dir.is_dir())
        })
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| Path::new(&h).join(".ollama/models"))
        })
        .unwrap_or_else(|| PathBuf::from(".ollama/models"))
}

/// `registry.ollama.ai/library/qwen3.5/2b` -> `qwen3.5:2b`
fn ollama_id(root: &Path, manifest: &Path) -> Option<String> {
    let rel = manifest.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    // First component is the registry host; the last is the tag.
    let tag = parts.last()?.clone();
    let mut name: Vec<String> = parts[1..parts.len() - 1].to_vec();
    if name.first().is_some_and(|n| n == "library") {
        name.remove(0);
    }
    if name.is_empty() {
        return None;
    }
    Some(format!("{}:{tag}", name.join("/")))
}

fn files_under(dir: &Path, depth: usize) -> Vec<PathBuf> {
    if depth == 0 {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_under(&path, depth - 1));
        } else if path.is_file() {
            out.push(path);
        }
    }
    out
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn short_hash(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn same_id(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .to_lowercase()
            .strip_suffix(":latest")
            .map(str::to_string)
            .unwrap_or_else(|| s.trim().to_lowercase())
    };
    norm(a) == norm(b)
}

fn label_for(id: &str) -> String {
    crate::models::catalog_entry(id)
        .map(|c| c.label.to_string())
        .unwrap_or_else(|| id.to_string())
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ollama_manifest_ids() {
        let root = Path::new("/m");
        assert_eq!(
            ollama_id(root, Path::new("/m/registry.ollama.ai/library/qwen3.5/2b")).as_deref(),
            Some("qwen3.5:2b")
        );
        assert_eq!(
            ollama_id(
                root,
                Path::new("/m/registry.ollama.ai/hf.co/user/model/Q4_K_M")
            )
            .as_deref(),
            Some("hf.co/user/model:Q4_K_M")
        );
    }

    #[test]
    fn imported_names_are_safe_and_unique() {
        assert_eq!(safe_name("qwen3.5:2b"), "qwen3.5-2b");
        assert_ne!(short_hash("a:b"), short_hash("a-b"));
        assert!(same_id("qwen3.5:2b", "qwen3.5:2b:latest"));
    }

    #[test]
    fn reads_gguf_architecture_from_header() {
        let dir = std::env::temp_dir().join(format!(
            "chalk-gguf-{}-{}",
            std::process::id(),
            short_hash("gguf-header")
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model.gguf");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes()); // tensors
        bytes.extend_from_slice(&1u64.to_le_bytes()); // one metadata entry
        let key = b"general.architecture";
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&8u32.to_le_bytes()); // string
        let value = b"gemma4";
        bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
        bytes.extend_from_slice(value);
        fs::write(&path, bytes).unwrap();

        assert_eq!(gguf_architecture(&path).as_deref(), Some("gemma4"));
        assert!(architecture_requires_projector("gemma4"));
        assert!(architecture_requires_projector("Qwen3VL"));
        assert!(!architecture_requires_projector("qwen35"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn permanent_load_errors_are_not_retried() {
        assert!(!load_error_is_retryable(
            "GGUF architecture `gemma4` is supported only as a multimodal model"
        ));
        assert!(!load_error_is_retryable(
            "Gemma 4 · E2B needs its companion vision projector"
        ));
        assert!(!load_error_is_retryable("invalid GGUF file"));
        assert!(load_error_is_retryable(
            "failed to allocate memory for model"
        ));
        assert!(load_error_is_retryable(
            "connection reset while downloading"
        ));
        let memory = friendly_load_error(
            "gemma4:e2b",
            "Primary device cpu needs 4821 MiB, but only 2440 MiB is usable under the memory goal",
        );
        assert!(memory.contains("doesn't fit"));
        assert!(memory.contains("Qwen 3.5"));
    }

    #[test]
    fn tool_schemas_convert() {
        let tool = json!({
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Weather",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
            }
        });
        let converted = convert_tool(&tool).unwrap();
        assert_eq!(converted.function.name, "get_weather");
        assert!(converted.function.parameters.is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "loads a 2 GB model from the local Ollama install"]
    async fn loads_a_real_ollama_model() {
        let inference = Inference::new(std::env::temp_dir().join("chalk-runtime-load"));
        inference
            .import_ollama()
            .await
            .expect("import Ollama models");
        inference.ensure_loaded("qwen3.5:2b");
        for _ in 0..600 {
            let status = inference.status();
            if status.ready {
                if std::env::var("CHALK_TEST_GENERATE").is_ok_and(|v| v != "0") {
                    let answer = inference
                        .complete(
                            "qwen3.5:2b",
                            vec![json!({"role": "user", "content": "Reply with exactly: ready"})],
                            64,
                        )
                        .await
                        .expect("generate with the loaded model");
                    assert!(!answer.trim().is_empty());

                    let mut rx = inference.stream(
                        "qwen3.5:2b",
                        vec![json!({"role": "user", "content": "Say hello."})],
                        vec![],
                        false,
                        Think::Off,
                        32,
                    );
                    let mut streamed = String::new();
                    while let Some(event) = rx.recv().await {
                        match event {
                            ModelEvent::Content(text) => streamed.push_str(&text),
                            ModelEvent::Done(reply) => {
                                if streamed.trim().is_empty() {
                                    streamed = reply.content;
                                }
                                break;
                            }
                            ModelEvent::Error(error) => panic!("stream failed: {error}"),
                            ModelEvent::Thinking(_) | ModelEvent::Status(_) => {}
                        }
                    }
                    assert!(!streamed.trim().is_empty(), "stream returned no text");
                }
                return;
            }
            if let Some(error) = status.error {
                panic!("mistral.rs couldn't load the model: {error}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        panic!("timed out loading the model: {:?}", inference.status());
    }

    #[test]
    fn imports_a_fake_ollama_install() {
        let base = std::env::temp_dir().join(format!(
            "chalk-runtime-{}-{}",
            std::process::id(),
            short_hash("fake-ollama")
        ));
        let ollama = base.join("ollama");
        let models = base.join("models");
        let manifest_dir = ollama.join("manifests/registry.ollama.ai/library/qwen3.5");
        fs::create_dir_all(&manifest_dir).unwrap();
        let blob = ollama.join("blobs/sha256-deadbeef");
        fs::create_dir_all(ollama.join("blobs")).unwrap();
        fs::write(&blob, b"GGUF").unwrap();
        fs::write(
            manifest_dir.join("2b"),
            json!({
                "layers": [{
                    "mediaType": "application/vnd.ollama.image.model",
                    "digest": "sha256:deadbeef",
                    "size": 4
                }]
            })
            .to_string(),
        )
        .unwrap();
        // Temporarily point the importer at the fake install.
        unsafe { std::env::set_var("OLLAMA_MODELS", &ollama) };
        let inference = Inference::new(models.clone());
        let inner = inference.inner.clone();
        let count = inner.import_blocking().unwrap();
        unsafe { std::env::remove_var("OLLAMA_MODELS") };
        assert_eq!(count, 1);
        let imported = inference.imported_models();
        assert_eq!(imported[0].id, "qwen3.5:2b");
        assert!(inference.local_model("qwen3.5:2b").is_some());
        let _ = fs::remove_dir_all(base);
    }
}
