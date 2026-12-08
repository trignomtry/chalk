//! Model registry and installer.
//!
//! Chalk's default engine is OpenCode Go, which serves the models. The local engines below are
//! off unless `OLLAMA_ENABLED=1` / `MISTRALRS_ENABLED=1` is set; the local default model is
//! **Qwen 3.5 2B**. With Ollama, the server pulls missing models and
//! tracks progress, so nobody has to open a terminal. With the in-process mistral.rs engine the
//! same ids map to local Ollama GGUFs or to pre-quantized Hugging Face downloads (see
//! `runtime.rs`). Each student picks their own Ollama model; the mistral.rs model is server-wide.
//! Either way the choice is plain data and never touches conversations, memory or study data.
//!
//! With an OpenAI-compatible server the single configured model is shown read-only.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::model::{ModelClient, OPENCODE_DEFAULT_MODEL, Provider};

/// The model new accounts use and the one the server installs at startup.
pub const DEFAULT_MODEL: &str = "qwen3.5:2b";

pub struct CatalogEntry {
    pub id: &'static str,
    pub label: &'static str,
    pub size_gb: f64,
    pub note: &'static str,
    /// Pre-quantized GGUF repository mistral.rs downloads when the model is not in Ollama.
    pub download_repo: Option<&'static str>,
    pub download_file: Option<&'static str>,
    /// Vision/audio projector file for models that need one even for text (Gemma 4).
    pub download_mmproj: Option<&'static str>,
    /// Some GGUF architectures (Gemma 4) refuse to load without their projector, even for
    /// text-only chat. Chalk loads and downloads it automatically for these models.
    pub mmproj_required: bool,
}

/// Curated Ollama models that support tools and reasoning. Anything else already installed in
/// Ollama is listed too (after these). The same ids are used by the in-process mistral.rs
/// engine, which reuses the Ollama GGUF files or downloads the matching pre-quantized GGUF.
pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        id: "qwen3.5:2b",
        label: "Qwen 3.5 · 2B",
        size_gb: 2.7,
        note: "Fast, reasons well, calls tools reliably. The default.",
        download_repo: Some("unsloth/Qwen3.5-2B-GGUF"),
        download_file: Some("Qwen3.5-2B-Q4_K_M.gguf"),
        download_mmproj: None,
        mmproj_required: false,
    },
    CatalogEntry {
        id: "qwen3.5:4b",
        label: "Qwen 3.5 · 4B",
        size_gb: 3.3,
        note: "Smarter on harder questions, slower on a CPU. Wants about 5 GB of free memory.",
        download_repo: Some("unsloth/Qwen3.5-4B-GGUF"),
        download_file: Some("Qwen3.5-4B-Q4_K_M.gguf"),
        download_mmproj: None,
        mmproj_required: false,
    },
    CatalogEntry {
        id: "gemma4:e2b",
        label: "Gemma 4 · E2B",
        size_gb: 4.6,
        note: "Google's small model. Good writing; needs its vision projector and about 5 GB of free memory.",
        download_repo: Some("unsloth/gemma-4-E2B-it-GGUF"),
        download_file: Some("gemma-4-E2B-it-Q4_K_M.gguf"),
        download_mmproj: Some("mmproj-F16.gguf"),
        mmproj_required: true,
    },
    CatalogEntry {
        id: "qwen3.5:0.8b",
        label: "Qwen 3.5 · 0.8B",
        size_gb: 1.0,
        note: "Tiny and quick. Weaker at multi-step work.",
        download_repo: Some("unsloth/Qwen3.5-0.8B-GGUF"),
        download_file: Some("Qwen3.5-0.8B-Q4_K_M.gguf"),
        download_mmproj: None,
        mmproj_required: false,
    },
];

pub fn catalog_entry(id: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|c| c.id == id)
}

pub fn catalog_label(id: &str) -> String {
    catalog_entry(id)
        .map(|c| c.label.to_string())
        .unwrap_or_else(|| id.to_string())
}

/// A friendly name for a model served by OpenCode Go when the API sends none.
pub fn opencode_label(id: &str) -> String {
    if id == OPENCODE_DEFAULT_MODEL {
        "DeepSeek V4.1 Flash 1017".into()
    } else {
        id.to_string()
    }
}

/// Lets `qwen3.5:2b` and `qwen3.5:2b:latest`-style spellings compare equal.
pub fn same_model(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim().to_lowercase();
        s.strip_suffix(":latest").map(str::to_string).unwrap_or(s)
    };
    norm(a) == norm(b)
}

/// A model row from `GET /models` declares which input media it accepts. OpenCode Go puts
/// that under `modalities.input`; any `image/*` entry means the model can see pictures.
pub fn input_has_image(item: &Value) -> bool {
    item["modalities"]["input"].as_array().is_some_and(|input| {
        input.iter().any(|m| {
            m.as_str()
                .is_some_and(|s| s.trim().to_ascii_lowercase().starts_with("image/"))
        })
    })
}

/// Whether the currently selected model can accept images. Only OpenCode Go advertises
/// media input the same way; local engines use a separate projector path that is not wired
/// into the chat protocol yet, so they stay text-only.
///
/// The answer is cached for a few minutes because `/api/bootstrap` asks on every page load
/// and the model catalogue is a remote call.
pub async fn active_vision(client: &ModelClient) -> bool {
    static CACHE: OnceLock<Mutex<Option<(String, bool, Instant)>>> = OnceLock::new();
    if client.provider != Provider::OpenCode {
        return false;
    }
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    {
        let cached = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((model, value, at)) = cached.as_ref() {
            if *model == client.model && at.elapsed() < Duration::from_secs(300) {
                return *value;
            }
        }
    }
    let value = match client.remote_models().await {
        Ok(items) => items.iter().any(|item| {
            item["id"]
                .as_str()
                .is_some_and(|id| same_model(id, &client.model))
                && input_has_image(item)
        }),
        Err(_) => false,
    };
    *cache.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((client.model.clone(), value, Instant::now()));
    value
}

/// Only characters Ollama model names use. Keeps a pulled name from being anything odd.
pub fn valid_model_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '-' | '_' | '/'))
}

#[derive(Clone, Debug, Default)]
pub struct PullState {
    pub status: String,
    pub percent: f32,
    pub error: Option<String>,
    pub done: bool,
    pub started: Option<Instant>,
}

/// Cheap to clone; clones share the same progress table.
#[derive(Clone, Default)]
pub struct Installer {
    pulls: Arc<Mutex<HashMap<String, PullState>>>,
}

impl Installer {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, PullState>> {
        self.pulls.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self, model: &str) -> Option<PullState> {
        let map = self.lock();
        map.iter()
            .find(|(k, _)| same_model(k, model))
            .map(|(_, v)| v.clone())
    }

    pub fn is_installing(&self, model: &str) -> bool {
        self.state(model)
            .is_some_and(|s| !s.done && s.error.is_none())
    }

    fn set(&self, model: &str, state: PullState) {
        self.lock().insert(model.to_string(), state);
    }

    /// Starts a background `ollama pull` unless one is already running for this model.
    /// Returns false if nothing was started.
    pub fn start(&self, client: &ModelClient, model: &str) -> bool {
        if client.provider != Provider::Ollama
            || !crate::model::ollama_enabled()
            || !valid_model_name(model)
        {
            return false;
        }
        if self.is_installing(model) {
            return false;
        }
        self.set(
            model,
            PullState {
                status: "Starting download".into(),
                percent: 0.0,
                error: None,
                done: false,
                started: Some(Instant::now()),
            },
        );
        let client = client.clone();
        let model = model.to_string();
        let this = self.clone();
        tokio::spawn(async move {
            let result = pull(&client, &model, |status, pct| {
                this.update(&model, |s| {
                    s.status = status.to_string();
                    s.percent = pct;
                });
            })
            .await;
            this.update(&model, |s| match result {
                Ok(()) => {
                    s.done = true;
                    s.percent = 100.0;
                    s.status = "Installed".into();
                }
                Err(e) => {
                    s.error = Some(e);
                    s.status = "Install failed".into();
                }
            });
        });
        true
    }

    fn update(&self, model: &str, f: impl FnOnce(&mut PullState)) {
        let mut map = self.lock();
        if let Some(s) = map
            .iter_mut()
            .find(|(k, _)| same_model(k, model))
            .map(|(_, v)| v)
        {
            f(s);
        }
    }
}

/// `ollama pull` through the HTTP API, reporting (status text, percent 0–100).
async fn pull(
    client: &ModelClient,
    model: &str,
    mut report: impl FnMut(&str, f32),
) -> Result<(), String> {
    let url = format!("{}/api/pull", client.base_url.trim_end_matches('/'));
    let mut resp = client
        .http
        .post(url)
        .json(&json!({ "model": model, "stream": true }))
        .send()
        .await
        .map_err(|e| format!("Can't reach Ollama: {}", e.without_url()))?;
    if !resp.status().is_success() {
        let text = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or(text);
        return Err(if msg.trim().is_empty() {
            "Ollama refused the download.".into()
        } else {
            msg
        });
    }
    let mut buf = Vec::new();
    // Per-layer progress so the percentage covers the whole model, not one file.
    let mut layers: HashMap<String, (f64, f64)> = HashMap::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Lost connection to Ollama: {e}"))?
    {
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let Ok(v) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(err) = v["error"].as_str() {
                return Err(err.to_string());
            }
            let status = v["status"].as_str().unwrap_or("").to_string();
            if let (Some(digest), Some(total)) = (v["digest"].as_str(), v["total"].as_f64()) {
                let done = v["completed"].as_f64().unwrap_or(0.0);
                layers.insert(digest.to_string(), (done, total));
            }
            let total: f64 = layers.values().map(|(_, t)| t).sum();
            let done: f64 = layers.values().map(|(d, _)| d).sum();
            let pct = if total > 0.0 {
                (done / total * 100.0) as f32
            } else {
                0.0
            };
            let label = if status.starts_with("pulling") && total > 0.0 {
                format!("Downloading {:.1} of {:.1} GB", done / 1e9, total / 1e9)
            } else if status.is_empty() {
                "Installing".to_string()
            } else {
                let mut s = status.clone();
                if let Some(c) = s.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                s
            };
            report(&label, pct.min(99.0));
            if status == "success" {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Installed Ollama models as (name, size in bytes).
pub async fn installed(client: &ModelClient) -> Result<Vec<(String, u64)>, String> {
    let url = format!("{}/api/tags", client.base_url.trim_end_matches('/'));
    let resp = client
        .http
        .get(url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .map_err(|e| format!("Can't reach Ollama: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama returned HTTP {}", resp.status()));
    }
    let v: Value = resp
        .json()
        .await
        .map_err(|_| "Ollama sent an unexpected reply.".to_string())?;
    Ok(v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    Some((
                        m["name"].as_str()?.to_string(),
                        m["size"].as_u64().unwrap_or(0),
                    ))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Everything the model picker needs.
pub async fn listing(
    client: &ModelClient,
    installer: &Installer,
    inference: &crate::runtime::Inference,
    active: &str,
    default_model: &str,
) -> Value {
    let provider_is_ollama = client.provider == Provider::Ollama;
    let provider_is_mistral = client.provider == Provider::MistralRs;
    let provider_is_opencode = client.provider == Provider::OpenCode;
    let engine = inference.status();
    let mut reachable = true;
    let mut error: Option<String> = None;
    let installed_models = if provider_is_ollama {
        match installed(client).await {
            Ok(m) => m,
            Err(e) => {
                reachable = false;
                error = Some(e);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let is_installed = |id: &str| {
        if provider_is_mistral {
            inference.local_model(id).is_some()
                || inference.cached_in_hub(id)
                || (engine.ready && same_model(&client.model, id))
        } else if provider_is_opencode {
            true
        } else {
            installed_models.iter().any(|(n, _)| same_model(n, id))
        }
    };

    let mut models: Vec<Value> = Vec::new();
    if provider_is_mistral {
        reachable = engine.ready;
        if let Some(e) = engine.error.clone() {
            error = Some(e);
        } else if engine.busy {
            error = Some(format!(
                "mistral.rs is {} {}.",
                if engine.phase == "downloading" {
                    "downloading"
                } else {
                    "loading"
                },
                catalog_label(engine.model.as_deref().unwrap_or(active))
            ));
        }
        for c in CATALOG {
            let imported_size = inference.imported_size(c.id);
            let from_ollama = inference.local_model(c.id).is_some();
            let note = if from_ollama {
                "Reuses the model file already on this machine from Ollama."
            } else if inference.cached_in_hub(c.id) {
                "Downloaded and ready in ./models."
            } else {
                c.note
            };
            let mut row = model_row(
                c.id,
                c.label,
                imported_size.or(Some(c.size_gb)),
                note,
                is_installed(c.id),
                c.id == runtime_default(),
                None,
            );
            decorate_engine_row(&mut row, c.id, client, &engine);
            if row.get("loading").is_none()
                && engine
                    .downloading
                    .as_deref()
                    .is_some_and(|d| same_model(d, c.id))
            {
                row["loading"] = json!({ "status": "Downloading for offline use…" });
            }
            models.push(row);
        }
        for imported in inference.imported_models() {
            if CATALOG.iter().any(|c| same_model(c.id, &imported.id)) {
                continue;
            }
            let mut row = model_row(
                &imported.id,
                &imported.label,
                Some(imported.size_gb),
                "Imported from Ollama.",
                true,
                false,
                None,
            );
            decorate_engine_row(&mut row, &imported.id, client, &engine);
            models.push(row);
        }
    } else if provider_is_ollama {
        for c in CATALOG {
            models.push(model_row(
                c.id,
                c.label,
                Some(c.size_gb),
                c.note,
                is_installed(c.id),
                c.id == DEFAULT_MODEL,
                installer.state(c.id),
            ));
        }
        for (name, size) in &installed_models {
            if CATALOG.iter().any(|c| same_model(c.id, name)) {
                continue;
            }
            models.push(model_row(
                name,
                name,
                Some(*size as f64 / 1e9),
                "Installed on this machine.",
                true,
                false,
                installer.state(name),
            ));
        }
    } else if provider_is_opencode {
        if crate::model::opencode_configured() {
            // Ask OpenCode Go which models this key can use. Chat models with tool support are
            // the ones that can drive Chalk; embedding, decision and free-tier models (which
            // other harnesses get a 403 for) are left out.
            match client.remote_models().await {
                Ok(items) => {
                    for item in &items {
                        let id = item["id"].as_str().unwrap_or("").trim();
                        if id.is_empty() {
                            continue;
                        }
                        if item["type"].as_str().is_some_and(|kind| kind != "chat") {
                            continue;
                        }
                        if item["capabilities"]["tools"]["supported"].as_bool() == Some(false) {
                            continue;
                        }
                        if item["go"].is_object() && item["go"]["monthly_usage"].is_null() {
                            continue;
                        }
                        let name = item["name"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| opencode_label(id));
                        let note = item["description"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Served by OpenCode Go.");
                        let mut row = model_row(
                            id,
                            &name,
                            None,
                            note,
                            true,
                            id == OPENCODE_DEFAULT_MODEL,
                            None,
                        );
                        row["active"] = json!(same_model(id, &client.model));
                        row["vision"] = json!(input_has_image(item));
                        models.push(row);
                    }
                }
                Err(e) => {
                    reachable = false;
                    error = Some(e);
                }
            }
        } else {
            reachable = false;
            error = Some("OpenCode Go needs an API key. Add it in Settings → OpenCode Go.".into());
        }
        if !models.iter().any(|m| {
            m["id"]
                .as_str()
                .is_some_and(|id| same_model(id, &client.model))
        }) {
            let mut row = model_row(
                &client.model,
                &opencode_label(&client.model),
                None,
                "Configured OpenCode Go model.",
                reachable,
                true,
                None,
            );
            row["active"] = json!(true);
            models.push(row);
        }
    } else {
        models.push(model_row(
            &client.model,
            &client.model,
            None,
            "Served by your configured model server.",
            reachable,
            true,
            None,
        ));
    }

    // OpenCode Go is always offered (and first: it is the default). The local engines only
    // appear once `OLLAMA_ENABLED` / `MISTRALRS_ENABLED` turn them on.
    let mut providers = vec![json!({
        "id": Provider::OpenCode.id(),
        "label": Provider::OpenCode.label(),
        "current": provider_is_opencode,
        "available": crate::model::opencode_configured(),
    })];
    if Provider::Ollama.enabled() || provider_is_ollama {
        providers.push(json!({
            "id": "ollama",
            "label": Provider::Ollama.label(),
            "current": provider_is_ollama,
            "available": true,
        }));
    }
    if Provider::MistralRs.enabled() || provider_is_mistral {
        providers.push(json!({
            "id": "mistralrs",
            "label": Provider::MistralRs.label(),
            "current": provider_is_mistral,
            "available": true,
            "modelsDir": engine.models_dir.clone(),
        }));
    }
    if client.provider == Provider::OpenAi {
        providers.push(json!({
            "id": "openai",
            "label": Provider::OpenAi.label(),
            "current": true,
            "available": true,
        }));
    }

    let active_vision = models
        .iter()
        .find(|m| {
            m["id"]
                .as_str()
                .is_some_and(|id| same_model(id, &client.model))
        })
        .and_then(|m| m["vision"].as_bool())
        .unwrap_or(false);
    json!({
        "active": active,
        "default": if provider_is_mistral {
            runtime_default()
        } else if provider_is_opencode {
            OPENCODE_DEFAULT_MODEL
        } else {
            default_model
        },
        "provider": client.provider.label(),
        "providerLabel": client.provider.label(),
        "providerId": client.provider.id(),
        "providers": providers,
        "reachable": reachable,
        "error": error,
        "hint": if provider_is_opencode {
            "Requests go to OpenCode Go and count toward your OpenCode plan."
        } else if client.provider == Provider::OpenAi {
            "Requests go to your configured OpenAI-compatible server."
        } else {
            "Local models keep your data on this machine. Downloads can take a while the first time."
        },
        "thinking": client.think.label(),
        "vision": active_vision,
        "canInstall": provider_is_ollama && reachable
            || provider_is_mistral && CATALOG.iter().any(|c| c.download_repo.is_some()),
        "starting": provider_is_mistral && engine.busy,
        "prefetching": provider_is_mistral && engine.downloading.is_some(),
        "downloading": if provider_is_mistral { engine.downloading.clone() } else { None },
        "downloadDone": if provider_is_mistral { engine.download_done } else { 0 },
        "downloadTotal": if provider_is_mistral { engine.download_total } else { 0 },
        "downloadError": if provider_is_mistral { engine.download_error.clone() } else { None },
        "phase": if provider_is_mistral { engine.phase.clone() } else { "idle".into() },
        "retryable": if provider_is_mistral { engine.retryable } else { true },
        "imported": engine.imported,
        "modelsDir": if provider_is_mistral { engine.models_dir } else { String::new() },
        "models": models,
    })
}

fn runtime_default() -> &'static str {
    crate::runtime::DEFAULT_MISTRAL_MODEL
}

/// Mark the row the engine is currently loading so the UI can show a spinner and status.
fn decorate_engine_row(
    row: &mut Value,
    id: &str,
    client: &ModelClient,
    engine: &crate::runtime::EngineStatus,
) {
    if !same_model(id, &client.model) {
        return;
    }
    row["active"] = json!(true);
    if engine.busy {
        row["loading"] = json!({
            "status": if engine.phase == "downloading" {
                "Downloading model (first run)…"
            } else {
                "Loading model into memory…"
            }
        });
    } else if engine.ready {
        row["installed"] = json!(true);
    }
}

fn model_row(
    id: &str,
    label: &str,
    size_gb: Option<f64>,
    note: &str,
    installed: bool,
    recommended: bool,
    pull: Option<PullState>,
) -> Value {
    let installing = pull.as_ref().and_then(|p| {
        if p.done || p.error.is_some() {
            None
        } else {
            Some(json!({ "percent": p.percent.round(), "status": p.status }))
        }
    });
    let failed = pull.as_ref().and_then(|p| p.error.clone());
    json!({
        "id": id,
        "label": label,
        "sizeGb": size_gb.map(|s| (s * 10.0).round() / 10.0),
        "note": note,
        "installed": installed,
        "recommended": recommended,
        "vision": false,
        "installing": installing,
        "installError": failed,
    })
}

/// Makes sure `model` is installed, starting the download if it isn't. Used at startup for the
/// default model, and whenever a chat finds the chosen model missing.
/// Returns `Ok(true)` when it is ready to use, `Ok(false)` when an install is now in progress.
pub async fn ensure_installed(
    client: &ModelClient,
    installer: &Installer,
    model: &str,
) -> Result<bool, String> {
    if client.provider != Provider::Ollama || !crate::model::ollama_enabled() {
        return Ok(true);
    }
    let have = installed(client).await?;
    if have.iter().any(|(n, _)| same_model(n, model)) {
        return Ok(true);
    }
    installer.start(client, model);
    Ok(false)
}

/// At startup: wait (patiently) for Ollama, then install the default model if it's missing.
pub fn spawn_default_install(client: ModelClient, installer: Installer) {
    if client.provider != Provider::Ollama || !crate::model::ollama_enabled() {
        return;
    }
    tokio::spawn(async move {
        let model = client.model.clone();
        for attempt in 0..40 {
            match ensure_installed(&client, &installer, &model).await {
                Ok(true) => return,
                Ok(false) => {
                    println!("  installing model {model} (first run only)…");
                    return;
                }
                Err(e) => {
                    if attempt == 0 {
                        println!("  waiting for Ollama to install {model}: {e}");
                    }
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_in_the_catalog() {
        assert!(catalog_entry(DEFAULT_MODEL).is_some());
    }

    #[test]
    fn model_name_comparison_ignores_latest() {
        assert!(same_model("qwen3.5:2b", "QWEN3.5:2b"));
        assert!(same_model("llama3", "llama3:latest"));
        assert!(!same_model("qwen3.5:2b", "qwen3.5:4b"));
    }

    #[test]
    fn rejects_odd_model_names() {
        assert!(valid_model_name("qwen3.5:2b"));
        assert!(valid_model_name("hf.co/user/model-GGUF:Q4_K_M"));
        assert!(!valid_model_name(""));
        assert!(!valid_model_name("a b"));
        assert!(!valid_model_name("x;rm -rf /"));
    }

    #[test]
    fn installer_tracks_progress() {
        let i = Installer::default();
        assert!(!i.is_installing("m"));
        i.set(
            "m",
            PullState {
                status: "x".into(),
                ..Default::default()
            },
        );
        assert!(i.is_installing("m:latest"));
    }
}
