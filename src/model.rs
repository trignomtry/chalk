//! Model provider abstraction.
//!
//! Chalk talks to a model through one streamed interface. OpenCode Go (the default) and other
//! OpenAI-compatible servers use `/v1/chat/completions`, Ollama uses its native `/api/chat`, and
//! mistral.rs runs in-process through `runtime.rs`. The last two are off unless
//! `OLLAMA_ENABLED=1` / `MISTRALRS_ENABLED=1` is set. Persistent student data lives in
//! `learner.rs` and never moves through this
//! module, so changing the engine or model cannot lose conversations, memory, calendar events
//! or study progress.

use std::{env, sync::Arc, time::Duration};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// OpenCode Go's OpenAI-compatible gateway. Override with `OPENCODE_URL`.
pub const OPENCODE_BASE_URL: &str = "https://opencode.ai/inference/go/openai/v1";
/// The model Chalk selects when OpenCode Go is first enabled. Override with `OPENCODE_MODEL`.
pub const OPENCODE_DEFAULT_MODEL: &str = "deepseek-v4.1-flash";
/// OpenCode Go's low-latency DeepSeek Flash variant, used for Call Chalk voice turns: a live
/// call cares about time-to-first-word more than deep reasoning.
pub const OPENCODE_VOICE_MODEL: &str = "deepseek-v4.1-flash-fast";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Ollama,
    MistralRs,
    OpenAi,
    OpenCode,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::Ollama => "Ollama",
            Provider::MistralRs => "mistral.rs",
            Provider::OpenAi => "OpenAI-compatible",
            Provider::OpenCode => "OpenCode Go",
        }
    }

    /// Stable id used in the API, the UI and the saved server setting.
    pub fn id(self) -> &'static str {
        match self {
            Provider::Ollama => "ollama",
            Provider::MistralRs => "mistralrs",
            Provider::OpenAi => "openai",
            Provider::OpenCode => "opencode",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id
            .trim()
            .to_lowercase()
            .replace(['.', '-', '_'], "")
            .as_str()
        {
            "ollama" => Some(Provider::Ollama),
            "mistralrs" | "mistral" => Some(Provider::MistralRs),
            "openai" | "openaicompatible" | "compatible" => Some(Provider::OpenAi),
            "opencode" | "opencodego" => Some(Provider::OpenCode),
            _ => None,
        }
    }

    /// The engines Chalk can switch between from the Model dialog. Local engines only appear
    /// once their environment variable turns them on (see `enabled`).
    pub fn switchable(self) -> bool {
        matches!(
            self,
            Provider::Ollama | Provider::MistralRs | Provider::OpenCode
        ) && self.enabled()
    }

    /// Whether this engine may be used at all. OpenCode Go (and an OpenAI-compatible server
    /// the operator configured explicitly) are always on. mistral.rs and Ollama load models
    /// and use memory on this machine, so each needs `MISTRALRS_ENABLED=1` / `OLLAMA_ENABLED=1`.
    pub fn enabled(self) -> bool {
        match self {
            Provider::OpenCode | Provider::OpenAi => true,
            Provider::MistralRs => mistralrs_enabled(),
            Provider::Ollama => ollama_enabled(),
        }
    }

    /// The engine Chalk uses when nothing else is asked for, and the one it falls back to
    /// whenever a requested engine is switched off.
    pub const DEFAULT: Provider = Provider::OpenCode;

    /// `requested` if it is allowed to run, otherwise the default engine.
    pub fn resolve(requested: Option<Provider>) -> Provider {
        requested.filter(|p| p.enabled()).unwrap_or(Self::DEFAULT)
    }
}

fn env_text(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `1`, `true`, `yes` or `on` (any case) turn a switch on; anything else, or nothing, is off.
fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn env_flag(name: &str) -> bool {
    env::var(name).is_ok_and(|v| truthy(&v))
}

/// The in-process mistral.rs engine only loads models when `MISTRALRS_ENABLED` is set.
pub fn mistralrs_enabled() -> bool {
    env_flag("MISTRALRS_ENABLED")
}

/// Chalk only talks to (or pulls models through) Ollama when `OLLAMA_ENABLED` is set.
pub fn ollama_enabled() -> bool {
    env_flag("OLLAMA_ENABLED")
}

/// OpenCode Go personal or service-account key. `OPENCODE_GO_API_KEY` is accepted as an alias.
pub fn opencode_key() -> Option<String> {
    env_text("OPENCODE_API_KEY").or_else(|| env_text("OPENCODE_GO_API_KEY"))
}

pub fn opencode_configured() -> bool {
    opencode_key().is_some()
}

/// The OpenCode Go endpoint. Override with `OPENCODE_URL` or `OPENCODE_BASE_URL`.
pub fn opencode_url() -> String {
    env_text("OPENCODE_URL")
        .or_else(|| env_text("OPENCODE_BASE_URL"))
        .unwrap_or_else(|| OPENCODE_BASE_URL.into())
        .trim_end_matches('/')
        .to_string()
}

/// The OpenCode Go model. Override with `OPENCODE_MODEL`.
pub fn opencode_model() -> String {
    env_text("OPENCODE_MODEL").unwrap_or_else(|| OPENCODE_DEFAULT_MODEL.into())
}

/// The default engine is OpenCode Go. `MODEL_PROVIDER` or the app's engine picker can choose
/// another one, but mistral.rs and Ollama are ignored unless their `*_ENABLED` variable is set.
#[derive(Clone)]
pub struct ModelClient {
    pub http: reqwest::Client,
    pub provider: Provider,
    pub base_url: String,
    pub model: String,
    /// Ollama context window hint. The model may support more; this keeps
    /// multi-turn tutoring + tool schemas inside a workable window.
    pub context: u32,
    /// Maximum generated tokens for one model turn. Thinking tokens count against it, so this
    /// is generous by default (reasoning at the maximum setting is long).
    pub max_tokens: u32,
    /// Reasoning effort. Chalk runs every model at the maximum its API exposes unless the
    /// operator explicitly lowers it with `MODEL_THINK`.
    pub think: Think,
    /// When the provider is mistral.rs, Chalk runs the model in-process. The engine is shared
    /// by every clone of this client.
    pub engine: Option<Arc<crate::runtime::Inference>>,
    /// When set, every call made through this client is counted against one person's usage
    /// quota (see `usage.rs`). Clients made with `AppState::model_for_user` carry one.
    pub meter: Option<crate::usage::Meter>,
    api_key: Option<String>,
    /// Stable id for OpenCode Go's `x-opencode-session` header (routing and prompt caching).
    session: String,
}

/// How much hidden reasoning to ask the model for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Think {
    Off,
    /// The maximum the model supports: `think: true` for most Ollama models (Qwen 3.5, Gemma 4,
    /// …), `"high"` for models with reasoning levels (gpt-oss), `reasoning_effort: "high"` for
    /// OpenAI-compatible servers.
    Max,
    Low,
    Medium,
}

impl Think {
    fn parse(v: &str) -> Self {
        match v.trim().to_lowercase().as_str() {
            "0" | "off" | "false" | "no" | "none" => Think::Off,
            "low" => Think::Low,
            "medium" | "med" => Think::Medium,
            _ => Think::Max,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Think::Off => "off",
            Think::Low => "low",
            Think::Medium => "medium",
            Think::Max => "max",
        }
    }
}

/// Models that take a reasoning *level* instead of a boolean in Ollama.
fn uses_reasoning_levels(model: &str) -> bool {
    model.to_lowercase().contains("gpt-oss")
}

#[derive(Clone, Debug, Default)]
pub struct ModelReply {
    pub content: String,
    pub thinking: String,
    /// OpenAI-shaped: {id, type: "function", function: {name, arguments: "{...}"}}
    pub tool_calls: Vec<Value>,
    /// The provider's own token report for this call, when it sends one (OpenCode Go does,
    /// with `stream_options.include_usage`). `None` for engines that don't report usage;
    /// metering falls back to the character estimate.
    pub usage: Option<ModelUsage>,
}

/// One call's provider-reported token usage (OpenAI-style `usage` object).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
}

impl ModelUsage {
    /// Reads an OpenAI-style `usage` value: `prompt_tokens`/`input_tokens`,
    /// `completion_tokens`/`output_tokens`, and the prompt-cache hit count under
    /// `prompt_tokens_details.cached_tokens` (or a flat `cached_tokens`).
    fn from_value(v: &Value) -> Option<ModelUsage> {
        if !v.is_object() {
            return None;
        }
        let get = |keys: &[&str]| -> u64 {
            keys.iter()
                .find_map(|k| v[k].as_u64())
                .unwrap_or(0)
        };
        let prompt_tokens = get(&["prompt_tokens", "input_tokens"]);
        let completion_tokens = get(&["completion_tokens", "output_tokens"]);
        if prompt_tokens == 0 && completion_tokens == 0 {
            return None;
        }
        let cached_tokens = v["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| v["input_tokens_details"]["cached_tokens"].as_u64())
            .unwrap_or_else(|| get(&["cached_tokens", "cache_read_input_tokens"]));
        Some(ModelUsage { prompt_tokens, completion_tokens, cached_tokens })
    }

    fn to_provider_usage(&self) -> crate::usage::ProviderUsage {
        crate::usage::ProviderUsage {
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            cached_tokens: self.cached_tokens,
        }
    }
}

pub enum ModelEvent {
    /// "Loading Qwen 3.5 · 2B…" while the engine waits for the model; never part of the answer.
    Status(String),
    Content(String),
    Thinking(String),
    Done(ModelReply),
    Error(String),
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub provider: String,
    pub provider_label: String,
    pub model: String,
    pub endpoint: String,
    pub reachable: bool,
    pub model_installed: bool,
    pub error: Option<String>,
}

impl ModelClient {
    pub fn from_env(http: reqwest::Client) -> Self {
        // OpenCode Go is the default, and it is also what a disabled engine falls back to: asking
        // for `MODEL_PROVIDER=ollama` without `OLLAMA_ENABLED=1` must not start Ollama.
        let provider = Provider::resolve(
            env::var("MODEL_PROVIDER")
                .ok()
                .and_then(|p| Provider::from_id(&p)),
        );
        let ollama_url = env::var("OLLAMA_URL").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        let base_url = if provider == Provider::OpenCode {
            opencode_url()
        } else {
            env::var("MODEL_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| match provider {
                    Provider::Ollama => ollama_url,
                    Provider::MistralRs => "in-process".into(),
                    _ => "http://127.0.0.1:1234/v1".into(),
                })
                .trim_end_matches('/')
                .to_string()
        };
        let model = if provider == Provider::OpenCode {
            opencode_model()
        } else {
            env::var("MODEL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| match provider {
                    Provider::Ollama | Provider::MistralRs => crate::models::DEFAULT_MODEL.into(),
                    _ => "local-model".into(),
                })
        };
        let api_key = if provider == Provider::OpenCode {
            opencode_key()
        } else {
            env::var("MODEL_API_KEY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        };
        let context = env::var("MODEL_CONTEXT")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(16_384)
            .clamp(2048, 131_072);
        let max_tokens = env::var("MODEL_MAX_TOKENS")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(8192)
            .clamp(512, 32_768);
        let think = env::var("MODEL_THINK")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|v| Think::parse(&v))
            .unwrap_or(Think::Max);
        Self {
            http,
            provider,
            base_url,
            model,
            api_key,
            context,
            max_tokens,
            think,
            engine: None,
            meter: None,
            session: crate::learner::new_id("ses"),
        }
    }

    pub fn with_engine(mut self, engine: Arc<crate::runtime::Inference>) -> Self {
        self.engine = Some(engine);
        self
    }

    /// The same client, counting everything it does against `user`.
    pub fn with_meter(mut self, usage: Arc<crate::usage::UsageStore>, user: &str) -> Self {
        self.meter = Some(crate::usage::Meter::new(usage, user));
        self
    }

    /// The same client, counting under `metric` (so Build Pro traffic is accounted apart from
    /// chat) with the estimated tokens multiplied by `weight` when one is given.
    pub fn with_meter_for(
        mut self,
        usage: Arc<crate::usage::UsageStore>,
        user: &str,
        metric: crate::usage::Metric,
        weight: Option<f64>,
    ) -> Self {
        let meter = crate::usage::Meter::for_metric(usage, user, metric);
        self.meter = Some(match weight {
            Some(w) => meter.weighted(w),
            None => meter,
        });
        self
    }

    /// The same settings pointed at another engine. The Ollama URL comes from `OLLAMA_URL`,
    /// so switching never inherits the other engine's address. mistral.rs stays in-process.
    pub fn for_provider(&self, provider: Provider) -> Self {
        let mut c = self.clone();
        c.provider = provider;
        c.api_key = None;
        match provider {
            Provider::Ollama => {
                c.base_url = env::var("OLLAMA_URL")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| "http://127.0.0.1:11434".into())
                    .trim_end_matches('/')
                    .to_string();
                c.model = env::var("MODEL")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| crate::models::DEFAULT_MODEL.into());
            }
            Provider::MistralRs => {
                // The engine runs in this process; there is no HTTP endpoint.
                c.base_url = "in-process".into();
                c.model = env::var("MISTRALRS_MODEL")
                    .or_else(|_| env::var("MODEL"))
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| crate::models::DEFAULT_MODEL.into());
            }
            Provider::OpenCode => {
                c.base_url = opencode_url();
                c.model = opencode_model();
                c.api_key = opencode_key();
            }
            // The OpenAI-compatible endpoint is configured by the environment and is not
            // switchable from the UI, so this is only used for the initial setup.
            Provider::OpenAi => {}
        }
        c
    }

    /// The same server and settings with a different model (per-student model choice).
    pub fn with_model(&self, model: &str) -> Self {
        let mut c = self.clone();
        let model = model.trim();
        if !model.is_empty() {
            c.model = model.to_string();
        }
        c
    }

    /// The client for a spoken Call Chalk turn: OpenCode Go's low-latency DeepSeek Flash
    /// variant instead of the regular chat model, with reasoning turned down to the lowest
    /// level so Chalk starts answering right away. Other engines keep their model; the
    /// reasoning cap applies to every provider.
    pub fn for_voice_call(&self) -> Self {
        let mut c = self.clone();
        if c.provider == Provider::OpenCode {
            c.model = OPENCODE_VOICE_MODEL.to_string();
        }
        c.think = match c.think {
            Think::Max | Think::Medium => Think::Low,
            other => other,
        };
        c
    }

    /// The `think` value for Ollama's `/api/chat`.
    fn ollama_think(&self) -> Value {
        match self.think {
            Think::Off => json!(false),
            Think::Max if uses_reasoning_levels(&self.model) => json!("high"),
            Think::Low if uses_reasoning_levels(&self.model) => json!("low"),
            Think::Medium if uses_reasoning_levels(&self.model) => json!("medium"),
            _ => json!(true),
        }
    }

    fn openai_effort(&self) -> Option<&'static str> {
        match self.think {
            Think::Off => None,
            Think::Low => Some("low"),
            // DeepSeek exposes low/high/max through OpenCode Go; "medium" maps to high remotely.
            Think::Medium if self.provider == Provider::OpenCode => Some("high"),
            Think::Medium => Some("medium"),
            Think::Max if self.provider == Provider::OpenCode => Some("max"),
            Think::Max => Some("high"),
        }
    }

    /// Attach the provider's auth (and OpenCode's routing headers) to a request.
    fn authorize(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(k) = &self.api_key {
            req = req.bearer_auth(k);
        }
        if self.provider == Provider::OpenCode {
            req = req.header("x-opencode-session", &self.session).header(
                reqwest::header::USER_AGENT,
                concat!("chalk/", env!("CARGO_PKG_VERSION")),
            );
        }
        req
    }

    /// The chat-completions URL of an OpenAI-compatible provider. Used by the Build Pro model
    /// proxy, which forwards a request body as-is instead of going through [`ModelClient::stream`].
    pub(crate) fn chat_completions_url(&self) -> String {
        self.openai_url()
    }

    /// Adds the provider's credentials (and OpenCode's routing headers) to a request Chalk
    /// forwards on someone's behalf. The key itself is never handed out; callers can only send
    /// it back to the provider this client talks to.
    pub(crate) fn authorize_forward(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        self.authorize(req)
    }

    /// Tests point a client at a fake upstream and give it a key to check for leaks.
    #[cfg(test)]
    pub(crate) fn with_api_key(mut self, key: &str) -> Self {
        self.api_key = Some(key.to_string());
        self
    }

    fn openai_url(&self) -> String {
        let b = self.base_url.trim_end_matches('/');
        if b.ends_with("/chat/completions") {
            b.to_string()
        } else if b.ends_with("/v1") {
            format!("{b}/chat/completions")
        } else {
            format!("{b}/v1/chat/completions")
        }
    }

    fn models_url(&self) -> Result<String, String> {
        let b = self.base_url.trim_end_matches('/');
        if b.ends_with("/chat/completions") {
            return Err(
                "Status check isn't available for this exact endpoint; chat will verify it.".into(),
            );
        }
        Ok(if b.ends_with("/v1") {
            format!("{b}/models")
        } else {
            format!("{b}/v1/models")
        })
    }

    /// The OpenAI-shaped model list from the configured server (used by the picker and status).
    pub async fn remote_models(&self) -> Result<Vec<Value>, String> {
        let url = self.models_url()?;
        let req = self.authorize(self.http.get(url).timeout(Duration::from_secs(8)));
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Can't reach {}: {}", self.provider.label(), e.without_url()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v["error"]["message"]
                        .as_str()
                        .or_else(|| v["error"].as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| {
                    if text.trim().is_empty() {
                        format!("{} returned HTTP {status}", self.provider.label())
                    } else {
                        text
                    }
                });
            return Err(msg);
        }
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("Bad reply from {}: {e}", self.provider.label()))?;
        Ok(v["data"].as_array().cloned().unwrap_or_default())
    }

    fn ollama_chat_url(&self) -> String {
        format!("{}/api/chat", self.base_url.trim_end_matches('/'))
    }

    /// Start a streamed completion. The returned receiver yields content deltas,
    /// then exactly one `Done` or `Error`. When the client carries a usage meter, the prompt is
    /// counted before the call (and refused with a friendly error once the quota is gone) and the
    /// generated text is counted as it streams.
    pub fn stream(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
        require_tool: bool,
        think_override: Option<Think>,
    ) -> mpsc::Receiver<ModelEvent> {
        let Some(meter) = self.meter.clone() else {
            return self.stream_raw(messages, tools, require_tool, think_override);
        };
        let prompt_chars = messages.iter().chain(tools.iter()).map(json_chars).sum::<usize>();
        if let Err(hit) = meter.begin(prompt_chars) {
            let (tx, rx) = mpsc::channel(1);
            tokio::spawn(async move {
                let _ = tx.send(ModelEvent::Error(hit.message())).await;
            });
            return rx;
        }
        let mut inner = self.stream_raw(messages, tools, require_tool, think_override);
        let (tx, rx) = mpsc::channel(128);
        tokio::spawn(async move {
            let mut produced = 0usize;
            let mut reported: Option<ModelUsage> = None;
            while let Some(event) = inner.recv().await {
                match &event {
                    ModelEvent::Content(t) | ModelEvent::Thinking(t) => produced += t.len(),
                    ModelEvent::Done(reply) => {
                        // Servers that do not stream deltas only report the total here.
                        let total = reply.content.len()
                            + reply.thinking.len()
                            + reply.tool_calls.iter().map(json_chars).sum::<usize>();
                        produced = produced.max(total);
                        reported = reply.usage;
                    }
                    _ => {}
                }
                if tx.send(event).await.is_err() {
                    break;
                }
            }
            // With a provider token report, reconcile the character estimates against the
            // real counts (cache hits discounted); without one, count the estimate.
            match reported {
                Some(usage) => meter.reconcile(prompt_chars, usage.to_provider_usage()),
                None => meter.finish(produced),
            }
        });
        rx
    }

    fn stream_raw(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
        require_tool: bool,
        think_override: Option<Think>,
    ) -> mpsc::Receiver<ModelEvent> {
        let (tx, rx) = mpsc::channel(128);
        if self.provider == Provider::MistralRs {
            if let Some(engine) = &self.engine {
                let think = think_override.unwrap_or(self.think);
                // mistral.rs turns "tool choice required" into a hard error whenever a small
                // model answers without a parseable call, which fails the whole request after
                // all the thinking. Chalk enforces tool use itself (nudge, then fallback), so the
                // engine is always left on automatic.
                let _ = require_tool;
                return engine.stream(&self.model, messages, tools, false, think, self.max_tokens);
            }
            let problem = "mistral.rs isn't attached to this server. Restart Chalk.";
            tokio::spawn(async move {
                let _ = tx.send(ModelEvent::Error(problem.into())).await;
            });
            return rx;
        }
        let mut this = self.clone();
        if let Some(t) = think_override {
            this.think = t;
        }
        tokio::spawn(async move {
            let result = match this.provider {
                Provider::Ollama => this.ollama_stream(messages, tools, &tx).await,
                Provider::MistralRs | Provider::OpenAi | Provider::OpenCode => {
                    this.openai_stream(messages, tools, require_tool, &tx).await
                }
            };
            if let Err(e) = result {
                let _ = tx.send(ModelEvent::Error(e)).await;
            }
        });
        rx
    }

    /// Non-streaming completion for summaries and background maintenance.
    pub async fn complete(&self, messages: Vec<Value>) -> Result<String, String> {
        let Some(meter) = self.meter.clone() else {
            return self.complete_raw(messages).await.map(|(text, _)| text);
        };
        let prompt_chars = messages.iter().map(json_chars).sum::<usize>();
        meter.begin(prompt_chars).map_err(|hit| hit.message())?;
        let reply = self.complete_raw(messages).await;
        if let Ok((text, usage)) = &reply {
            match usage {
                Some(u) => meter.reconcile(prompt_chars, u.to_provider_usage()),
                None => meter.finish(text.len()),
            }
        }
        reply.map(|(text, _)| text)
    }

    /// A single answer with no tools, for generating longer text such as code. Streams under the
    /// hood (so it is metered like everything else) and returns the visible text.
    pub async fn generate(&self, messages: Vec<Value>, think: Think) -> Result<String, String> {
        let mut client = self.clone();
        client.max_tokens = client.max_tokens.clamp(12_000, 32_768);
        let mut rx = client.stream(messages, Vec::new(), false, Some(think));
        let mut text = String::new();
        let overall = Duration::from_secs(45 * 60);
        let started = std::time::Instant::now();
        loop {
            let left = overall.saturating_sub(started.elapsed());
            let event = match tokio::time::timeout(left.min(Duration::from_secs(20 * 60)), rx.recv()).await {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(_) => return Err("The model took too long to answer.".into()),
            };
            match event {
                ModelEvent::Content(t) => text.push_str(&t),
                ModelEvent::Done(reply) => {
                    if text.trim().is_empty() {
                        text = reply.content;
                    }
                    break;
                }
                ModelEvent::Error(e) => return Err(e),
                ModelEvent::Status(_) | ModelEvent::Thinking(_) => {}
            }
        }
        if text.trim().is_empty() {
            return Err("The model didn't produce an answer.".into());
        }
        Ok(text)
    }

    async fn complete_raw(&self, messages: Vec<Value>) -> Result<(String, Option<ModelUsage>), String> {
        let fut = async {
            match self.provider {
                Provider::Ollama => self.ollama_complete(messages).await.map(|t| (t, None)),
                Provider::MistralRs => match &self.engine {
                    Some(engine) => engine
                        .complete(&self.model, messages, 420)
                        .await
                        .map(|t| (t, None)),
                    None => Err("mistral.rs isn't attached to this server. Restart Chalk.".into()),
                },
                Provider::OpenAi | Provider::OpenCode => self.openai_complete(messages).await,
            }
        };
        // Background summaries and maintenance can be slow on a CPU-only machine. Wait long
        // enough that a short prompt is not discarded just because the model is busy thinking.
        match tokio::time::timeout(Duration::from_secs(15 * 60), fut).await {
            Ok(r) => r,
            Err(_) => Err("The model took too long to answer.".into()),
        }
    }

    pub async fn status(&self) -> ModelStatus {
        let mut status = ModelStatus {
            provider: self.provider.id().into(),
            provider_label: self.provider.label().into(),
            model: self.model.clone(),
            endpoint: self.base_url.clone(),
            reachable: false,
            model_installed: false,
            error: None,
        };
        match self.provider {
            Provider::Ollama => {
                let url = format!("{}/api/tags", self.base_url.trim_end_matches('/'));
                match self.http.get(url).send().await {
                    Ok(resp) => {
                        if !resp.status().is_success() {
                            status.error = Some(format!("Ollama returned HTTP {}", resp.status()));
                        } else if let Ok(v) = resp.json::<Value>().await {
                            status.reachable = true;
                            let latest = format!("{}:latest", self.model);
                            status.model_installed = v["models"].as_array().is_some_and(|models| {
                                models.iter().any(|m| {
                                    m["name"]
                                        .as_str()
                                        .is_some_and(|n| n == self.model || n == latest)
                                })
                            });
                        } else {
                            status.error = Some("Ollama sent an unexpected reply.".into());
                        }
                    }
                    Err(e) => {
                        status.error = Some(format!("Can't reach Ollama: {}", e.without_url()))
                    }
                }
            }
            Provider::MistralRs => {
                let Some(engine) = &self.engine else {
                    status.error =
                        Some("mistral.rs isn't attached to this server. Restart Chalk.".into());
                    return status;
                };
                let engine_status = engine.status();
                status.reachable = engine_status.ready;
                status.model_installed = engine_status.ready;
                if let Some(error) = engine_status.error {
                    status.error = Some(error);
                } else if engine_status.busy {
                    status.error = Some(format!(
                        "mistral.rs is {} {}.",
                        if engine_status.phase == "downloading" {
                            "downloading"
                        } else {
                            "loading"
                        },
                        engine_status
                            .model
                            .as_deref()
                            .map(crate::models::catalog_label)
                            .unwrap_or_else(|| self.model.clone())
                    ));
                } else if !engine_status.ready {
                    status.error = Some(format!(
                        "mistral.rs hasn't loaded {}. Pick it in the model menu.",
                        self.model
                    ));
                }
            }
            Provider::OpenAi | Provider::OpenCode => {
                if self.provider == Provider::OpenCode && self.api_key.is_none() {
                    status.error = Some(
                        "OpenCode Go needs an API key. Add it in Settings → OpenCode Go.".into(),
                    );
                    return status;
                }
                match self.remote_models().await {
                    Ok(items) => {
                        status.reachable = true;
                        status.model_installed = items.is_empty()
                            || items.iter().any(|m| {
                                m["id"]
                                    .as_str()
                                    .is_some_and(|id| id == self.model || id.contains(&self.model))
                            });
                    }
                    Err(e) => status.error = Some(e),
                }
            }
        }
        status
    }

    // ---- Ollama adapter ---------------------------------------------------------------

    async fn ollama_stream(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
        tx: &mpsc::Sender<ModelEvent>,
    ) -> Result<(), String> {
        let mut body = json!({
            "model": self.model,
            "messages": messages.iter().map(to_ollama_message).collect::<Vec<_>>(),
            "stream": true,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        body["options"] = json!({ "num_ctx": self.context, "num_predict": self.max_tokens });
        // Keep the model resident for 24 hours after its last use: reloading a 2–5 GB model on a
        // CPU-only machine costs more than the answer itself.
        body["keep_alive"] = json!("24h");
        // Reasoning at the maximum level the model offers (see `Think`).
        body["think"] = self.ollama_think();
        let resp = self
            .http
            .post(self.ollama_chat_url())
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Can't reach Ollama at {} ({})",
                    self.base_url,
                    e.without_url()
                )
            })?;
        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            let err = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| {
                    if text.is_empty() {
                        format!("Ollama returned HTTP error")
                    } else {
                        text
                    }
                });
            return Err(err);
        }

        let mut reply = ModelReply::default();
        let mut buf = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut finished = false;
        let mut resp = resp;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("Lost connection to Ollama: {e}"))?
        {
            buf.extend_from_slice(&chunk);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let text = match std::str::from_utf8(&line) {
                    Ok(s) => s.trim(),
                    Err(_) => continue,
                };
                if text.is_empty() {
                    continue;
                }
                let v: Value = match serde_json::from_str(text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if let Some(err) = v["error"].as_str() {
                    return Err(err.to_string());
                }
                if let Some(c) = v["message"]["content"].as_str().filter(|s| !s.is_empty()) {
                    reply.content.push_str(c);
                    if tx.send(ModelEvent::Content(c.to_string())).await.is_err() {
                        return Ok(());
                    }
                }
                if let Some(t) = v["message"]["thinking"].as_str().filter(|s| !s.is_empty()) {
                    reply.thinking.push_str(t);
                    if tx.send(ModelEvent::Thinking(t.to_string())).await.is_err() {
                        return Ok(());
                    }
                }
                if let Some(calls) = v["message"]["tool_calls"].as_array() {
                    for call in calls {
                        let normalized = normalize_tool_call(call);
                        let key = format!(
                            "{}|{}",
                            normalized["function"]["name"].as_str().unwrap_or(""),
                            normalized["function"]["arguments"].as_str().unwrap_or("")
                        );
                        if seen.insert(key) {
                            reply.tool_calls.push(normalized);
                        }
                    }
                }
                if v["done"].as_bool().unwrap_or(false) {
                    finished = true;
                }
            }
        }
        // Flush a final line that had no newline.
        if !buf.is_empty()
            && let Ok(text) = std::str::from_utf8(&buf)
        {
            let text = text.trim();
            if !text.is_empty()
                && let Ok(v) = serde_json::from_str::<Value>(text)
            {
                if let Some(c) = v["message"]["content"].as_str().filter(|s| !s.is_empty()) {
                    reply.content.push_str(c);
                    let _ = tx.send(ModelEvent::Content(c.to_string())).await;
                }
                if let Some(calls) = v["message"]["tool_calls"].as_array() {
                    for call in calls {
                        reply.tool_calls.push(normalize_tool_call(call));
                    }
                }
            }
        }
        let _ = finished;
        let _ = tx.send(ModelEvent::Done(reply)).await;
        Ok(())
    }

    async fn ollama_complete(&self, messages: Vec<Value>) -> Result<String, String> {
        let body = json!({
            "model": self.model,
            "messages": messages.iter().map(to_ollama_message).collect::<Vec<_>>(),
            "stream": false,
            "options": { "num_ctx": self.context, "num_predict": 420 },
            // Short background maintenance (rolling summaries): a reasoning pass would eat the
            // whole token budget and return nothing.
            "think": false,
            "keep_alive": "24h",
        });
        let resp = self
            .http
            .post(self.ollama_chat_url())
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Can't reach Ollama: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("Model server returned HTTP {}", resp.status()));
        }
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("Bad reply from Ollama: {e}"))?;
        v["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "Ollama returned no text.".into())
    }

    // ---- OpenAI-compatible adapter ----------------------------------------------------

    async fn openai_stream(
        &self,
        messages: Vec<Value>,
        tools: Vec<Value>,
        require_tool: bool,
        tx: &mpsc::Sender<ModelEvent>,
    ) -> Result<(), String> {
        let include_reasoning = self.provider == Provider::OpenCode;
        let mut body = json!({
            "model": self.model,
            "messages": messages.iter().map(|m| to_openai_message(m, include_reasoning)).collect::<Vec<_>>(),
            "stream": true,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = json!(if require_tool { "required" } else { "auto" });
        }
        body["max_tokens"] = json!(self.max_tokens);
        // Maximum reasoning. These two knobs are understood by vLLM / llama.cpp / LM Studio /
        // OpenAI-style servers; a server that rejects them is retried without.
        let mut extras = serde_json::Map::new();
        if self.provider == Provider::OpenCode {
            // Ask OpenCode Go for its token report on the final chunk, so metering can
            // reconcile against real counts (including cache hits) instead of the
            // character estimate. It rides in `extras`: a server that rejects it is
            // retried without, and metering falls back to the estimate.
            extras.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if let Some(effort) = self.openai_effort() {
            extras.insert("reasoning_effort".into(), json!(effort));
            if include_reasoning {
                // DeepSeek's native thinking toggle, passed through OpenCode Go.
                extras.insert("thinking".into(), json!({ "type": "enabled" }));
            } else {
                extras.insert(
                    "chat_template_kwargs".into(),
                    json!({ "enable_thinking": true }),
                );
            }
        } else if include_reasoning {
            // Background calls run with `Think::Off`; tell DeepSeek not to think.
            extras.insert("thinking".into(), json!({ "type": "disabled" }));
        }
        let send = |body: &Value| {
            let req = self.http.post(self.openai_url()).json(body);
            self.authorize(req).send()
        };
        let mut first_body = body.clone();
        for (k, v) in &extras {
            first_body[k] = v.clone();
        }
        let mut resp = send(&first_body)
            .await
            .map_err(|e| format!("Can't reach the model server ({})", e.without_url()))?;
        if resp.status() == reqwest::StatusCode::BAD_REQUEST && !extras.is_empty() {
            // Server doesn't know the reasoning parameters — retry plain.
            resp = send(&body)
                .await
                .map_err(|e| format!("Can't reach the model server ({})", e.without_url()))?;
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let err = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v["error"]["message"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| v["error"].as_str().map(str::to_string))
                })
                .unwrap_or_else(|| {
                    if text.trim().is_empty() {
                        format!("Model server returned HTTP {status}")
                    } else {
                        text
                    }
                });
            return Err(err);
        }

        let mut reply = ModelReply::default();
        let mut buf = String::new();
        let mut tool_parts: Vec<(usize, String, String, String)> = Vec::new(); // index, id, name, args
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("Lost connection to the model server: {e}"))?
        {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line: String = buf.drain(..=pos).collect();
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let data = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
                if data == "[DONE]" {
                    continue;
                }
                let v: Value = match serde_json::from_str(data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if let Some(err) = v["error"]["message"].as_str().or(v["error"].as_str()) {
                    return Err(err.to_string());
                }
                if let Some(usage) = ModelUsage::from_value(&v["usage"]) {
                    reply.usage = Some(usage);
                }
                if let Some(choice) = v["choices"].as_array().and_then(|a| a.first()) {
                    let delta = &choice["delta"];
                    if let Some(c) = delta["content"].as_str().filter(|s| !s.is_empty()) {
                        reply.content.push_str(c);
                        if tx.send(ModelEvent::Content(c.to_string())).await.is_err() {
                            return Ok(());
                        }
                    }
                    let think = delta["reasoning_content"]
                        .as_str()
                        .or(delta["reasoning"].as_str());
                    if let Some(t) = think.filter(|s| !s.is_empty()) {
                        reply.thinking.push_str(t);
                        if tx.send(ModelEvent::Thinking(t.to_string())).await.is_err() {
                            return Ok(());
                        }
                    }
                    if let Some(calls) = delta["tool_calls"].as_array() {
                        for call in calls {
                            let idx = call["index"].as_u64().unwrap_or(0) as usize;
                            let id = call["id"].as_str().unwrap_or("").to_string();
                            let name = call["function"]["name"].as_str().unwrap_or("").to_string();
                            let args = call["function"]["arguments"]
                                .as_str()
                                .unwrap_or("")
                                .to_string();
                            if let Some(slot) = tool_parts.iter_mut().find(|(i, _, _, _)| *i == idx)
                            {
                                if !id.is_empty() {
                                    slot.1 = id;
                                }
                                if !name.is_empty() {
                                    slot.2 = name;
                                }
                                slot.3.push_str(&args);
                            } else {
                                tool_parts.push((idx, id, name, args));
                            }
                        }
                    }
                }
            }
        }
        for (idx, mut id, name, arguments) in tool_parts {
            if id.is_empty() {
                id = format!("call_{idx}");
            }
            if name.is_empty() {
                continue;
            }
            let arguments = if arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                arguments
            };
            reply.tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": { "name": name, "arguments": arguments }
            }));
        }
        let _ = tx.send(ModelEvent::Done(reply)).await;
        Ok(())
    }

    async fn openai_complete(&self, messages: Vec<Value>) -> Result<(String, Option<ModelUsage>), String> {
        let include_reasoning = self.provider == Provider::OpenCode;
        let mut body = json!({
            "model": self.model,
            "messages": messages.iter().map(|m| to_openai_message(m, include_reasoning)).collect::<Vec<_>>(),
            "stream": false,
            "max_tokens": self.max_tokens.clamp(420, 4_000),
        });
        // Background calls pass the same reasoning preference as streaming calls. Without
        // this, a thinking model can spend the whole budget on hidden reasoning and return
        // an empty final message.
        let mut extras = serde_json::Map::new();
        if let Some(effort) = self.openai_effort() {
            extras.insert("reasoning_effort".into(), json!(effort));
            if include_reasoning {
                extras.insert("thinking".into(), json!({ "type": "enabled" }));
            }
        } else if include_reasoning {
            extras.insert("thinking".into(), json!({ "type": "disabled" }));
        }
        let send = |body: &Value| {
            let req = self.http.post(self.openai_url()).json(body);
            self.authorize(req).send()
        };
        let mut first_body = body.clone();
        for (k, v) in &extras {
            first_body[k] = v.clone();
        }
        let mut resp = send(&first_body)
            .await
            .map_err(|e| format!("Can't reach the model server ({})", e.without_url()))?;
        if resp.status() == reqwest::StatusCode::BAD_REQUEST && !extras.is_empty() {
            resp = send(&body)
                .await
                .map_err(|e| format!("Can't reach the model server ({})", e.without_url()))?;
        }
        if !resp.status().is_success() {
            return Err(format!("Model server returned HTTP {}", resp.status()));
        }
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("Bad reply from the model server: {e}"))?;
        let usage = ModelUsage::from_value(&v["usage"]);
        let text = v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "The model returned no text.".to_string())?;
        Ok((text, usage))
    }
}

/// The text forms a model may use when its engine leaves tool calls in the content instead of
/// filling `tool_calls`. Openers are paired with the marker that ends the block.
const TEXT_CALL_OPENERS: [(&str, &str); 15] = [
    ("<tool_call>", "</tool_call>"),
    ("<tool_calls>", "</tool_calls>"),
    ("<function=", "</function>"),
    // Longest DSML wrapper names first so a singular/plural pair matches the wrapper.
    ("<｜DSML｜ calls>", "</｜DSML｜ calls>"),
    ("<|DSML|calls>", "</|DSML|calls>"),
    ("<｜DSML｜tool_calls>", "</｜DSML｜tool_calls>"),
    ("<｜DSML｜tool_call>", "</｜DSML｜tool_call>"),
    ("<｜DSML｜function_calls>", "</｜DSML｜function_calls>"),
    ("<｜DSML｜invoke", "</｜DSML｜invoke>"),
    ("<|DSML|tool_calls>", "</|DSML|tool_calls>"),
    ("<|DSML|tool_call>", "</|DSML|tool_call>"),
    ("<|DSML|function_calls>", "</|DSML|function_calls>"),
    ("<|DSML|invoke", "</|DSML|invoke>"),
    // Small-model chat templates sometimes wrap the whole call in a bare tag.
    ("<dsml>", "</dsml>"),
    ("<invoke ", "</invoke>"),
];

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    hay.to_ascii_lowercase()
        .find(&needle.to_ascii_lowercase())
}

/// Canonicalize DeepSeek's DSML markers. The model sometimes puts a space after the marker
/// (`<｜DSML｜ invoke name="x">`), and mixes full-width `｜` with plain `|`; both forms are the
/// same markup. Normalizing here keeps detection, parsing, stripping and streaming in sync.
fn normalize_dsml(text: &str) -> String {
    let replaced = text
        .replace("｜DSML｜", "|DSML|")
        .replace("｜DSML|", "|DSML|")
        .replace("|DSML｜", "|DSML|");
    let lower = replaced.to_ascii_lowercase();
    let mut out = String::with_capacity(replaced.len());
    let mut i = 0usize;
    while i < replaced.len() {
        let rest = &lower[i..];
        let marker = if rest.starts_with("</|dsml|") {
            Some("</|dsml|".len())
        } else if rest.starts_with("<|dsml|") {
            Some("<|dsml|".len())
        } else {
            None
        };
        if let Some(len) = marker {
            out.push_str(&replaced[i..i + len]);
            i += len;
            while i < replaced.len() {
                let ch = replaced[i..].chars().next().unwrap();
                if ch.is_whitespace() {
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
        } else {
            let ch = replaced[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// True when a reply carries a tool call as text rather than in `tool_calls`.
/// Characters in a JSON value for token estimates. Inline images (`data:` URLs) count as a flat
/// small amount rather than their base64 length.
fn json_chars(v: &Value) -> usize {
    match v {
        Value::String(s) if s.starts_with("data:") => 1000,
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(json_chars).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + json_chars(v)).sum(),
        _ => 4,
    }
}

pub fn has_text_tool_call(text: &str) -> bool {
    let text = normalize_dsml(text);
    TEXT_CALL_OPENERS
        .iter()
        .any(|(open, _)| find_ci(&text, open).is_some())
}

/// Tool calls a small model wrote as plain text because the engine's parser didn't recognise
/// them. Handles the Hermes/Qwen JSON form
/// (`<tool_call>{"name":"x","arguments":{…}}</tool_call>`), the Qwen 3.5 XML form
/// (`<tool_call><function=x><parameter=k>v</parameter></function></tool_call>`) and DeepSeek's
/// DSML form (`<｜DSML｜invoke name="x"><｜DSML｜parameter name="k">v</…></…>`).
pub fn parse_text_tool_calls(text: &str) -> Vec<Value> {
    let normalized = normalize_dsml(text);
    let text = normalized.as_str();
    let mut calls = Vec::new();
    let mut rest = text;
    // Everything between <tool_call> tags; if the closing tag is missing, to the end.
    while let Some(start) = find_ci(rest, "<tool_call>") {
        let after = &rest[start + "<tool_call>".len()..];
        let (body, next) = match find_ci(after, "</tool_call>") {
            Some(end) => (&after[..end], &after[end + "</tool_call>".len()..]),
            None => (after, ""),
        };
        if let Some(call) = parse_one_text_call(body.trim()) {
            calls.push(call);
        }
        rest = next;
    }
    // A bare <function=…> block with no <tool_call> wrapper.
    if calls.is_empty() && find_ci(text, "<function=").is_some() {
        if let Some(call) = parse_one_text_call(text.trim()) {
            calls.push(call);
        }
    }
    if calls.is_empty() {
        calls = parse_dsml_calls(text);
    }
    calls
}

/// DeepSeek DSML tool calls, with either the full-width `｜` bars it emits or plain `|`.
fn parse_dsml_calls(text: &str) -> Vec<Value> {
    // Only the marker uses full-width bars; keep any elsewhere in argument values.
    let normalized = normalize_dsml(text);
    let lower = normalized.to_ascii_lowercase();
    let mut calls = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("<|dsml|invoke") {
        let start = from + rel;
        let after = &normalized[start + "<|DSML|invoke".len()..];
        let Some(header_end) = after.find('>') else {
            break;
        };
        let name = attr_value(&after[..header_end], "name");
        let body_all = &after[header_end + 1..];
        let body_end = lower[(start + "<|DSML|invoke".len() + header_end + 1)..]
            .find("</|dsml|invoke>");
        let (body, next) = match body_end {
            Some(end) => (
                &body_all[..end],
                start + "<|DSML|invoke".len() + header_end + 1 + end + "</|DSML|invoke>".len(),
            ),
            None => (body_all, normalized.len()),
        };
        if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
            calls.push(normalize_tool_call(&json!({
                "function": {
                    "name": name,
                    "arguments": Value::Object(parse_dsml_params(body))
                }
            })));
        }
        from = next;
    }
    calls
}

fn attr_value(header: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=");
    let start = header.find(&needle)? + needle.len();
    let rest = header[start..].trim_start();
    let quote = rest.chars().next()?;
    if !matches!(quote, '"' | '\'') {
        return None;
    }
    let rest = &rest[1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_string())
}

fn parse_dsml_params(body: &str) -> serde_json::Map<String, Value> {
    let lower = body.to_ascii_lowercase();
    let mut args = serde_json::Map::new();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("<|dsml|parameter") {
        let pos = from + rel;
        let after = &body[pos + "<|DSML|parameter".len()..];
        let Some(header_end) = after.find('>') else {
            break;
        };
        let header = &after[..header_end];
        let value_all = &after[header_end + 1..];
        let value_start = pos + "<|DSML|parameter".len() + header_end + 1;
        let next = lower[value_start..].find("</|dsml|parameter>");
        let (value, following) = match next {
            Some(end) => (
                &value_all[..end],
                value_start + end + "</|DSML|parameter>".len(),
            ),
            None => (value_all, body.len()),
        };
        if let Some(name) = attr_value(header, "name").filter(|name| !name.trim().is_empty()) {
            let raw = value.trim();
            let is_string = attr_value(header, "string").as_deref() != Some("false");
            let parsed = if is_string {
                json!(raw)
            } else {
                serde_json::from_str::<Value>(raw).unwrap_or_else(|_| json!(raw))
            };
            args.insert(name, parsed);
        }
        from = following;
    }
    args
}

/// Remove text-form tool-call blocks from a reply so no raw DSML/XML syntax reaches the person.
pub fn strip_text_tool_calls(text: &str) -> String {
    let normalized = normalize_dsml(text);
    let mut out = String::new();
    let mut rest = normalized.as_str();
    loop {
        let next = TEXT_CALL_OPENERS
            .iter()
            .filter_map(|(open, end)| find_ci(rest, open).map(|index| (index, *open, *end)))
            .min_by_key(|(index, _, _)| *index);
        let Some((index, open, end)) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..index]);
        let after = &rest[index + open.len()..];
        match find_ci(after, end) {
            Some(close) => rest = &after[close + end.len()..],
            None => break,
        }
    }
    out.trim().to_string()
}

/// Streaming companion to [`strip_text_tool_calls`]. Show text as it arrives, but hold back a
/// suffix that could still become a tool-call opener, and suppress everything inside a call
/// block. This keeps DeepSeek's raw DSML from flashing through the chat UI before the reply is
/// parsed.
pub struct TextCallFilter {
    pending: String,
    end: Option<&'static str>,
}

impl TextCallFilter {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
            end: None,
        }
    }

    /// Feed one content delta; returns only the text that is safe to show now.
    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        self.drain(false)
    }

    /// Flush at the end of the reply. An unterminated call block is discarded.
    pub fn finish(&mut self) -> String {
        self.drain(true)
    }

    fn drain(&mut self, at_end: bool) -> String {
        self.pending = normalize_dsml(&self.pending);
        let mut out = String::new();
        loop {
            if let Some(end) = self.end {
                if let Some(close) = find_ci(&self.pending, end) {
                    self.pending.drain(..close + end.len());
                    self.end = None;
                    continue;
                }
                if at_end {
                    self.pending.clear();
                    self.end = None;
                }
                return out;
            }
            let next = TEXT_CALL_OPENERS
                .iter()
                .filter_map(|(open, end)| find_ci(&self.pending, open).map(|index| (index, *open, *end)))
                .min_by_key(|(index, _, _)| *index);
            if let Some((index, _open, end)) = next {
                out.push_str(&self.pending[..index]);
                self.pending.drain(..index);
                self.end = Some(end);
                continue;
            }
            if at_end {
                out.push_str(&self.pending);
                self.pending.clear();
                return out;
            }
            let held = held_suffix(&self.pending);
            if held == 0 {
                out.push_str(&self.pending);
                self.pending.clear();
            } else {
                let keep = self.pending.len() - held;
                out.push_str(&self.pending[..keep]);
                self.pending.drain(..keep);
            }
            return out;
        }
    }
}

impl Default for TextCallFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// Length in bytes of the longest suffix that is a prefix of a tool-call opener.
fn held_suffix(text: &str) -> usize {
    let max = TEXT_CALL_OPENERS
        .iter()
        .map(|(open, _)| open.len())
        .max()
        .unwrap_or(0)
        .min(text.len());
    for len in (1..=max).rev() {
        let start = text.len() - len;
        if !text.is_char_boundary(start) {
            continue;
        }
        let suffix = text[start..].to_ascii_lowercase();
        if TEXT_CALL_OPENERS.iter().any(|(open, _)| {
            open.to_ascii_lowercase().starts_with(&suffix)
        }) {
            return len;
        }
    }
    0
}

fn parse_one_text_call(body: &str) -> Option<Value> {
    // JSON form.
    if let Some(open) = body.find('{') {
        let candidate = body[open..].trim().trim_end_matches("</tool_call>").trim();
        if let Ok(v) = serde_json::from_str::<Value>(candidate) {
            let name = v["name"].as_str().or(v["function"]["name"].as_str())?;
            let args = if v["arguments"].is_object() || v["arguments"].is_string() {
                v["arguments"].clone()
            } else if v["parameters"].is_object() {
                v["parameters"].clone()
            } else {
                json!({})
            };
            return Some(normalize_tool_call(&json!({
                "function": { "name": name, "arguments": args }
            })));
        }
    }
    // XML form.
    let f = body.find("<function=")?;
    let after = &body[f + "<function=".len()..];
    let name_end = after.find('>')?;
    let name = after[..name_end].trim();
    if name.is_empty() {
        return None;
    }
    let mut args = serde_json::Map::new();
    let mut rest = &after[name_end + 1..];
    while let Some(p) = rest.find("<parameter=") {
        let after_p = &rest[p + "<parameter=".len()..];
        let key_end = after_p.find('>')?;
        let key = after_p[..key_end].trim().to_string();
        let value_part = &after_p[key_end + 1..];
        let (value, next) = match value_part.find("</parameter>") {
            Some(e) => (&value_part[..e], &value_part[e + "</parameter>".len()..]),
            None => (value_part, ""),
        };
        let value = value.trim();
        // Numbers, booleans, arrays and objects arrive as their JSON text.
        let parsed = serde_json::from_str::<Value>(value).unwrap_or_else(|_| json!(value));
        args.insert(key, parsed);
        rest = next;
    }
    Some(normalize_tool_call(&json!({
        "function": { "name": name, "arguments": Value::Object(args) }
    })))
}

fn normalize_tool_call(call: &Value) -> Value {
    let name = call["function"]["name"].as_str().unwrap_or("").to_string();
    let args = match &call["function"]["arguments"] {
        Value::String(s) if !s.trim().is_empty() => s.clone(),
        Value::Null => "{}".into(),
        other if other.is_object() => other.to_string(),
        _ => "{}".into(),
    };
    let id = call["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "call_{}",
                crate::learner::new_id("t").trim_start_matches("t_")
            )
        });
    json!({
        "id": id,
        "type": "function",
        "function": { "name": name, "arguments": args }
    })
}

fn tool_args_object(call: &Value) -> Value {
    match &call["function"]["arguments"] {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

fn to_ollama_message(m: &Value) -> Value {
    let role = m["role"].as_str().unwrap_or("user");
    match role {
        "assistant" if m["tool_calls"].is_array() => {
            let calls: Vec<Value> = m["tool_calls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    json!({
                        "function": {
                            "name": c["function"]["name"],
                            "arguments": tool_args_object(c),
                        }
                    })
                })
                .collect();
            let mut out = json!({ "role": "assistant", "content": m["content"].as_str().unwrap_or(""), "tool_calls": calls });
            // Reasoning models (Qwen 3.5, …) do better across a tool loop when they can see
            // their own earlier reasoning.
            if let Some(t) = m["thinking"].as_str().filter(|t| !t.is_empty()) {
                out["thinking"] = json!(t);
            }
            out
        }
        "tool" => json!({
            "role": "tool",
            "content": m["content"].as_str().unwrap_or(""),
            "tool_name": m["tool_name"].as_str().unwrap_or(""),
        }),
        _ => {
            // Ollama takes images as bare base64 in an `images` array, so flatten the
            // OpenAI-style parts if a picture message ever reaches this provider.
            if let Some(parts) = m["content"].as_array() {
                let mut text = String::new();
                let mut images: Vec<Value> = Vec::new();
                for part in parts {
                    match part["type"].as_str() {
                        Some("text") => text.push_str(part["text"].as_str().unwrap_or("")),
                        Some("image_url") => {
                            if let Some(url) = part["image_url"]["url"].as_str() {
                                if let Some((_, data)) = url.split_once(";base64,") {
                                    images.push(json!(data));
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let mut out = json!({ "role": role, "content": text });
                if !images.is_empty() {
                    out["images"] = json!(images);
                }
                return out;
            }
            json!({ "role": role, "content": m["content"].as_str().unwrap_or("") })
        }
    }
}

fn to_openai_message(m: &Value, include_reasoning: bool) -> Value {
    let role = m["role"].as_str().unwrap_or("user");
    match role {
        "assistant" if m["tool_calls"].is_array() => {
            let calls: Vec<Value> = m["tool_calls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    json!({
                        "id": c["id"],
                        "type": "function",
                        "function": {
                            "name": c["function"]["name"],
                            "arguments": c["function"]["arguments"].as_str().unwrap_or("{}"),
                        }
                    })
                })
                .collect();
            let mut out = json!({ "role": "assistant", "content": m["content"].as_str().unwrap_or(""), "tool_calls": calls });
            if include_reasoning {
                // DeepSeek requires the reasoning from every tool-loop turn to be sent back.
                out["reasoning_content"] = json!(m["thinking"].as_str().unwrap_or(""));
            }
            out
        }
        "tool" => json!({
            "role": "tool",
            "tool_call_id": m["tool_call_id"].as_str().unwrap_or(""),
            "content": m["content"].as_str().unwrap_or(""),
        }),
        _ => {
            // Picture messages arrive as OpenAI content parts. Keep the array intact instead
            // of flattening it to a string; the provider needs the `image_url` entries.
            let content = if m["content"].is_array() {
                m["content"].clone()
            } else {
                json!(m["content"].as_str().unwrap_or(""))
            };
            let mut out = json!({ "role": role, "content": content });
            if include_reasoning && role == "assistant" {
                out["reasoning_content"] = json!(m["thinking"].as_str().unwrap_or(""));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_round_trip() {
        for p in [
            Provider::Ollama,
            Provider::MistralRs,
            Provider::OpenAi,
            Provider::OpenCode,
        ] {
            assert_eq!(Provider::from_id(p.id()), Some(p));
        }
        assert_eq!(Provider::from_id("mistral.rs"), Some(Provider::MistralRs));
        assert_eq!(
            Provider::from_id("openai_compatible"),
            Some(Provider::OpenAi)
        );
        assert_eq!(Provider::from_id("opencode-go"), Some(Provider::OpenCode));
    }

    #[test]
    fn opencode_is_the_default_engine() {
        assert_eq!(Provider::DEFAULT, Provider::OpenCode);
        assert_eq!(Provider::resolve(None), Provider::OpenCode);
        // Always-on engines are used as requested.
        assert_eq!(
            Provider::resolve(Some(Provider::OpenCode)),
            Provider::OpenCode
        );
        assert_eq!(
            Provider::resolve(Some(Provider::OpenAi)),
            Provider::OpenAi
        );
        assert!(Provider::OpenCode.enabled());
        assert!(Provider::OpenCode.switchable());
    }

    #[test]
    fn local_engines_resolve_to_opencode_unless_enabled() {
        // Mirrors the env switches without touching the (shared) process environment.
        for p in [Provider::Ollama, Provider::MistralRs] {
            let resolved = Provider::resolve(Some(p));
            if p.enabled() {
                assert_eq!(resolved, p);
            } else {
                assert_eq!(resolved, Provider::OpenCode);
                assert!(!p.switchable());
            }
        }
    }

    #[test]
    fn env_switches_need_an_explicit_yes() {
        for on in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(truthy(on), "{on:?} should enable");
        }
        for off in ["", "0", "false", "no", "off", "enabled?", "2"] {
            assert!(!truthy(off), "{off:?} should not enable");
        }
    }

    #[test]
    fn parses_text_tool_calls_in_both_qwen_forms() {
        let json_form = "Let me do that.\n<tool_call>\n{\"name\": \"get_week_overview\", \"arguments\": {}}\n</tool_call>";
        let c = parse_text_tool_calls(json_form);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["function"]["name"], "get_week_overview");

        let xml = "<tool_call>\n<function=prepare_exam_or_workflow>\n<parameter=subject>\nGovernment\n</parameter>\n<parameter=limit>\n3\n</parameter>\n</function>\n</tool_call>";
        let c = parse_text_tool_calls(xml);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0]["function"]["name"], "prepare_exam_or_workflow");
        let args: Value =
            serde_json::from_str(c[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["subject"], "Government");
        assert_eq!(args["limit"], 3);

        assert!(parse_text_tool_calls("Just words, no call.").is_empty());
        // Unclosed tag still parses.
        let open = "<tool_call>{\"name\":\"x\",\"arguments\":{\"a\":1}}";
        assert_eq!(parse_text_tool_calls(open).len(), 1);
    }

    #[test]
    fn parses_deepseek_dsml_tool_calls() {
        let text = "<｜DSML｜tool_calls>\n\
            <｜DSML｜invoke name=\"open_website\">\n\
            <｜DSML｜parameter name=\"url\" string=\"true\">https://www.clemson.edu/campus-life/parking/transit/community-routes/index.html</｜DSML｜parameter>\n\
            </｜DSML｜invoke>\n\
            </｜DSML｜tool_calls>";
        assert!(has_text_tool_call(text));
        let calls = parse_text_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["function"]["name"], "open_website");
        let args: Value =
            serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            args["url"],
            "https://www.clemson.edu/campus-life/parking/transit/community-routes/index.html"
        );
        assert_eq!(strip_text_tool_calls(text), "");

        // Plain pipe characters, non-string values and an unclosed block still parse.
        let plain = "<|DSML|invoke name='set_reminder'><|DSML|parameter name='minutes' string='false'>15</|DSML|parameter></|DSML|invoke>";
        let calls = parse_text_tool_calls(plain);
        assert_eq!(calls.len(), 1);
        let args: Value =
            serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["minutes"], 15);
        let open = "<｜DSML｜tool_calls><｜DSML｜invoke name=\"x\">";
        assert_eq!(parse_text_tool_calls(open).len(), 1);
        assert_eq!(strip_text_tool_calls(open), "");
    }

    #[test]
    fn parses_dsml_with_a_space_after_the_marker() {
        // DeepSeek on OpenCode Go has emitted this spaced form. It used to slip past the
        // text-call parser and leak into the chat as raw markup.
        let text = "<｜DSML｜ calls>\n\
            <｜DSML｜ invoke name=\"start_browser_agent\">\n\
            <｜DSML｜ parameter name=\"instruction\" string=\"true\">Find the price</｜DSML｜ parameter>\n\
            <｜DSML｜ parameter name=\"allowed_domains\" string=\"false\">[\"apple.com\"]</｜DSML｜ parameter>\n\
            </｜DSML｜ invoke>\n\
            </｜DSML｜ calls>";
        assert!(has_text_tool_call(text));
        assert_eq!(strip_text_tool_calls(text), "");
        let calls = parse_text_tool_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["function"]["name"], "start_browser_agent");
        let args: Value =
            serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["instruction"], "Find the price");
        assert_eq!(args["allowed_domains"], serde_json::json!(["apple.com"]));

        // Streaming: the spaced marker can arrive split across chunks and must stay hidden.
        let mut filter = TextCallFilter::new();
        let mut shown = String::new();
        for chunk in [
            "Checking Apple.\n",
            "<｜DSML｜",
            " calls>\n<｜DSML｜ invoke name=\"open_website\">\n",
            "<｜DSML｜ parameter name=\"url\">https://example.com",
            "</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n",
            "</｜DSML｜ calls>",
        ] {
            shown.push_str(&filter.push(chunk));
        }
        shown.push_str(&filter.finish());
        assert_eq!(shown, "Checking Apple.\n");
    }

    #[test]
    fn hides_streamed_dsml_instead_of_flashing_it() {
        let mut filter = TextCallFilter::new();
        let mut shown = String::new();
        for chunk in [
            "Let me look that up.\n",
            "<｜DSML｜too",
            "l_calls>\n<｜DSML｜invoke name=\"open_website\">\n",
            "<｜DSML｜parameter name=\"url\" string=\"true\">https://example.com",
            "</｜DSML｜parameter>\n</｜DSML｜invoke>\n",
            "</｜DSML｜tool_calls>",
        ] {
            shown.push_str(&filter.push(chunk));
        }
        shown.push_str(&filter.finish());
        assert_eq!(shown, "Let me look that up.\n");

        let mut plain = TextCallFilter::new();
        assert_eq!(
            plain.push("A normal answer with a < b."),
            "A normal answer with a < b."
        );
        assert_eq!(plain.finish(), "");
    }

    #[test]
    fn hides_bare_dsml_wrappers_and_mixed_case() {
        let raw = "Let me check.\n<DSML>\n<tool_call>{\"name\":\"web_search\",\"arguments\":{\"query\":\"x\"}}</tool_call>\n</DSML>";
        assert!(has_text_tool_call(raw));
        assert_eq!(strip_text_tool_calls(raw), "Let me check.");
        assert_eq!(parse_text_tool_calls(raw).len(), 1);
        let mixed = "<|dsml|tool_calls>\n<|dsml|invoke name=\"web_search\">\n<|dsml|parameter name=\"query\">x</|dsml|parameter>\n</|dsml|invoke>\n</|dsml|tool_calls>";
        let calls = parse_text_tool_calls(mixed);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(strip_text_tool_calls(mixed), "");
    }

    #[test]
    fn normalizes_ollama_tool_calls() {
        let c = json!({"function": {"name": "get_progress", "arguments": {"subject": "math"}}});
        let n = normalize_tool_call(&c);
        assert_eq!(n["function"]["name"], "get_progress");
        assert_eq!(n["function"]["arguments"], "{\"subject\":\"math\"}");
        assert!(n["id"].as_str().unwrap().starts_with("call_"));
    }

    #[test]
    fn converts_tool_messages_for_both_protocols() {
        let m = json!({"role":"tool","content":"result","tool_name":"x","tool_call_id":"call_1"});
        assert_eq!(to_ollama_message(&m)["tool_name"], "x");
        assert_eq!(to_openai_message(&m, false)["tool_call_id"], "call_1");

        let a = json!({"role":"assistant","content":"","thinking":"reasoned","tool_calls":[{"id":"call_1","type":"function","function":{"name":"x","arguments":"{\"a\":1}"}}]});
        assert_eq!(
            to_openai_message(&a, false)["tool_calls"][0]["function"]["arguments"],
            "{\"a\":1}"
        );
        assert_eq!(to_openai_message(&a, true)["reasoning_content"], "reasoned");
        assert_eq!(
            to_ollama_message(&a)["tool_calls"][0]["function"]["arguments"]["a"],
            1
        );
    }

    #[test]
    fn provider_usage_parses_openai_shapes() {
        let u = ModelUsage::from_value(&json!({
            "prompt_tokens": 800, "completion_tokens": 100,
            "prompt_tokens_details": { "cached_tokens": 200 }
        }))
        .expect("usage");
        assert_eq!((u.prompt_tokens, u.completion_tokens, u.cached_tokens), (800, 100, 200));
        let u2 = ModelUsage::from_value(&json!({ "input_tokens": 5, "output_tokens": 7 })).expect("usage");
        assert_eq!((u2.prompt_tokens, u2.completion_tokens, u2.cached_tokens), (5, 7, 0));
        assert!(ModelUsage::from_value(&json!({})).is_none());
        assert!(ModelUsage::from_value(&Value::Null).is_none());
    }

    #[tokio::test]
    async fn a_metered_client_refuses_before_calling_the_model_once_the_quota_is_gone() {
        let mut limits = crate::usage::Limits::default();
        limits.daily.model_tokens = 10;
        let usage = Arc::new(crate::usage::UsageStore::in_memory(limits));
        // Pointed at a port nothing listens on: reaching the network would be a different error.
        let client = ModelClient {
            http: reqwest::Client::new(),
            provider: Provider::OpenAi,
            base_url: "http://127.0.0.1:9".into(),
            model: "m".into(),
            context: 8192,
            max_tokens: 900,
            think: Think::Off,
            engine: None,
            meter: None,
            api_key: None,
            session: "ses_test".into(),
        }
        .with_meter(usage.clone(), "ada");
        let big = vec![json!({ "role": "user", "content": "x".repeat(4000) })];
        let mut rx = client.stream(big.clone(), Vec::new(), false, None);
        match rx.recv().await {
            Some(ModelEvent::Error(e)) => assert!(e.contains("limit for AI usage"), "{e}"),
            _ => panic!("expected a usage-limit error"),
        }
        let err = client.complete(big).await.unwrap_err();
        assert!(err.contains("limit for AI usage"), "{err}");
        // The owner is never refused: the call goes on to the (dead) network and fails there.
        let owner = client.with_meter(usage, "trignomtry");
        let mut rx = owner.stream(
            vec![json!({ "role": "user", "content": "x".repeat(4000) })],
            Vec::new(),
            false,
            None,
        );
        match rx.recv().await {
            Some(ModelEvent::Error(e)) => assert!(!e.contains("limit for"), "{e}"),
            _ => panic!("expected a connection error"),
        }
    }

    #[test]
    fn voice_calls_use_the_fast_model_and_minimum_reasoning() {
        let http = reqwest::Client::new();
        let mk = |provider: Provider, model: &str, think: Think| ModelClient {
            http: http.clone(),
            provider,
            base_url: "https://opencode.ai/inference/go/openai/v1".into(),
            model: model.into(),
            context: 8192,
            max_tokens: 900,
            think,
            engine: None,
            meter: None,
            api_key: None,
            session: "ses_test".into(),
        };
        let opencode =
            mk(Provider::OpenCode, OPENCODE_DEFAULT_MODEL, Think::Max).for_voice_call();
        assert_eq!(opencode.model, OPENCODE_VOICE_MODEL);
        assert_eq!(opencode.think, Think::Low);
        assert_eq!(opencode.openai_effort(), Some("low"));
        // A configured low/off effort is never raised.
        assert_eq!(
            mk(Provider::OpenCode, OPENCODE_DEFAULT_MODEL, Think::Off)
                .for_voice_call()
                .think,
            Think::Off
        );
        assert_eq!(
            mk(Provider::OpenCode, OPENCODE_DEFAULT_MODEL, Think::Low)
                .for_voice_call()
                .think,
            Think::Low
        );
        // Other engines keep their model, but still use minimum reasoning.
        let local = mk(Provider::Ollama, "qwen3.5:2b", Think::Medium).for_voice_call();
        assert_eq!(local.model, "qwen3.5:2b");
        assert_eq!(local.think, Think::Low);
    }

    #[test]
    fn openai_urls_are_normalized() {
        let http = reqwest::Client::new();
        let mk = |base: &str| ModelClient {
            http: http.clone(),
            provider: Provider::OpenAi,
            base_url: base.into(),
            model: "m".into(),
            context: 8192,
            max_tokens: 900,
            think: Think::Max,
            engine: None,
            meter: None,
            api_key: None,
            session: "ses_test".into(),
        };
        assert_eq!(
            mk("http://localhost:1234/v1").openai_url(),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(
            mk("http://localhost:1234").openai_url(),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(
            mk("https://x.example/v1/chat/completions").openai_url(),
            "https://x.example/v1/chat/completions"
        );
    }
}
