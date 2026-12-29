//! Tier-aware model routing.
//!
//! Operations: chat, memory, heartbeat, feed, browser, build, buildPro and safety (the small
//! reviewer that checks AppleScript before computer control runs it).
//!
//! Which model answers a request depends on *what is being done* (an [`Operation`]) and *who is
//! asking* (their [`Tier`]), and that mapping lives in a file, `data/routing.json` (override with
//! `CHALK_ROUTING`), not in application code. The file is created with every default on first
//! start and re-read within a few seconds of being edited. Providers and model ids are plain
//! configuration, so a provider can be swapped by editing the file; nothing in Chalk names a
//! model for a tier. Provider API keys stay in the environment and are never written to this
//! file or to any response.
//!
//! ```json
//! {
//!   "aliases": { "chalk-build-pro": "buildPro", "chalk-chat": "chat", ... },
//!   "routes": {
//!     "chat":     { "free": { "model": null, ... }, "pro": { "model": null, "maxTokens": 16384, ... } },
//!     "buildPro": { "free": { ... },               "pro": { ... } },
//!     ...
//!   }
//! }
//! ```
//!
//! A route is a set of *optional overrides* of the server's model client: `model`, `maxTokens`,
//! `think` (`off`, `low`, `medium`, `max`), `tokenWeight` (how many quota tokens one estimated
//! token counts for) and `provider` (`opencode`, `ollama`, `mistralrs`; the provider must be
//! enabled on this server). `null` or missing means "use the server's setting", so a route that
//! names no model falls back to the server model. That is the production default: Pro gets its
//! limits and larger budgets until the owner names a stronger model for it.
//!
//! * [`Routing::route`] looks up a route; [`apply_route`] is the pure function that turns a
//!   server model client and a route into the concrete client to use.
//! * [`resolve_alias`] does the same from a route *alias* (`chalk-build-pro`), the name an
//!   OpenAI-compatible endpoint for a desktop agent would be asked for.
//! * `AppState::model_for_operation` (in `main.rs`) combines these with the person's tier and
//!   attaches the usage meter that belongs to the operation.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    entitlements::{Feature, Tier},
    hotfile::{HotConfig, HotFile, add_missing_defaults, merge_defaults, path_from_env},
    model::{ModelClient, Provider, Think},
    usage::Metric,
};

/// What a model is being used for. Each one can be routed differently per tier.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    /// Chat with Chalk.
    Chat,
    /// Memory searches, summaries and consolidation.
    Memory,
    /// Proactive wake-ups and follow-ups.
    Heartbeat,
    /// The interest feed. Older `routing.json` files call this `today`.
    Feed,
    /// The browser sub-agent.
    Browser,
    /// Chalk Build: generating apps and their AI calls.
    Build,
    /// Build Pro, the desktop coding agent (Chalk Pro only).
    BuildPro,
    /// The small safety reviewer that checks AppleScript before computer control runs it.
    Safety,
}

impl Operation {
    pub const ALL: [Operation; 8] = [
        Operation::Chat,
        Operation::Memory,
        Operation::Heartbeat,
        Operation::Feed,
        Operation::Browser,
        Operation::Build,
        Operation::BuildPro,
        Operation::Safety,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Operation::Chat => "chat",
            Operation::Memory => "memory",
            Operation::Heartbeat => "heartbeat",
            Operation::Feed => "feed",
            Operation::Browser => "browser",
            Operation::Build => "build",
            Operation::BuildPro => "buildPro",
            Operation::Safety => "safety",
        }
    }

    pub fn from_id(id: &str) -> Option<Operation> {
        let id = id.trim();
        if id.eq_ignore_ascii_case("today") {
            return Some(Operation::Feed);
        }
        Operation::ALL.into_iter().find(|o| o.id().eq_ignore_ascii_case(id))
    }

    /// The route alias a new `routing.json` starts with: `chalk-chat`, `chalk-build-pro`, …
    pub fn default_alias(self) -> &'static str {
        match self {
            Operation::Chat => "chalk-chat",
            Operation::Memory => "chalk-memory",
            Operation::Heartbeat => "chalk-heartbeat",
            Operation::Feed => "chalk-feed",
            Operation::Browser => "chalk-browser",
            Operation::Build => "chalk-build",
            Operation::BuildPro => "chalk-build-pro",
            Operation::Safety => "chalk-safety",
        }
    }

    /// The quota this operation's model traffic is counted under. Build Pro has its own;
    /// everything else shares the general model quota.
    pub fn metric(self) -> Metric {
        match self {
            Operation::BuildPro => Metric::BuildProModelTokens,
            _ => Metric::ModelTokens,
        }
    }

    /// The plan feature the operation needs, if it is not part of Chalk's own plan.
    pub fn feature(self) -> Option<Feature> {
        match self {
            Operation::BuildPro => Some(Feature::BuildPro),
            _ => None,
        }
    }
}

/// Optional overrides of the server's model client. Everything is `null` unless you set it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Route {
    /// Model id for the provider in use. `null` uses the server's model.
    pub model: Option<String>,
    /// Longest answer, in tokens (512 to 32768).
    pub max_tokens: Option<u32>,
    /// Reasoning effort: `off`, `low`, `medium` or `max`.
    pub think: Option<String>,
    /// Quota tokens counted per estimated token (default 1; 2 counts double).
    pub token_weight: Option<f64>,
    /// Engine to use instead of the server's: `opencode`, `ollama` or `mistralrs`. Only used when
    /// that engine is enabled and configured on this server; otherwise the server's is kept.
    pub provider: Option<String>,
    /// The model's context window in tokens, told to coding agents so they only compact their
    /// history when it is really full. `null` uses [`known_context_window`] for the model.
    pub context_window: Option<u32>,
}

impl Route {
    fn with_max_tokens(max_tokens: u32) -> Route {
        Route {
            max_tokens: Some(max_tokens),
            ..Route::default()
        }
    }

    fn check(&self) -> Result<(), String> {
        if let Some(m) = &self.model {
            if !crate::models::valid_model_name(m) {
                return Err(format!("`{m}` is not a valid model id"));
            }
        }
        if self.max_tokens.is_some_and(|t| !(512..=32_768).contains(&t)) {
            return Err("maxTokens must be between 512 and 32768".into());
        }
        if let Some(t) = &self.think {
            if think_from_id(t).is_none() {
                return Err(format!("`{t}` is not a reasoning level (off, low, medium or max)"));
            }
        }
        if self.context_window.is_some_and(|c| !(4_096..=10_000_000).contains(&c)) {
            return Err("contextWindow must be between 4096 and 10000000".into());
        }
        if self.token_weight.is_some_and(|w| !(w.is_finite() && w > 0.0 && w <= 1_000.0)) {
            return Err("tokenWeight must be a positive number up to 1000".into());
        }
        if let Some(p) = &self.provider {
            if !matches!(Provider::from_id(p), Some(Provider::OpenCode | Provider::Ollama | Provider::MistralRs)) {
                return Err(format!("`{p}` is not a routable provider (opencode, ollama or mistralrs)"));
            }
        }
        Ok(())
    }
}

fn think_from_id(id: &str) -> Option<Think> {
    match id.trim().to_ascii_lowercase().as_str() {
        "off" => Some(Think::Off),
        "low" => Some(Think::Low),
        "medium" => Some(Think::Medium),
        "max" => Some(Think::Max),
        _ => None,
    }
}

/// The whole routing file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct RoutingTable {
    /// Alias → operation id. An alias is the model name a client asks for.
    pub aliases: BTreeMap<String, String>,
    /// Operation id → tier id → route.
    pub routes: BTreeMap<String, BTreeMap<String, Route>>,
}

impl Default for RoutingTable {
    fn default() -> Self {
        let aliases = Operation::ALL
            .into_iter()
            .map(|o| (o.default_alias().to_string(), o.id().to_string()))
            .collect();
        // Free routes change nothing. Pro routes allow longer answers where the work is long;
        // none names a model, so Pro uses the server's model until the owner picks a stronger one.
        let pro_budget = |op: Operation| match op {
            Operation::Chat | Operation::Browser => Route::with_max_tokens(16_384),
            Operation::Build | Operation::BuildPro => Route::with_max_tokens(32_768),
            _ => Route::default(),
        };
        let routes = Operation::ALL
            .into_iter()
            .map(|op| {
                (
                    op.id().to_string(),
                    BTreeMap::from([
                        (Tier::Free.id().to_string(), Route::default()),
                        (Tier::Pro.id().to_string(), pro_budget(op)),
                    ]),
                )
            })
            .collect();
        RoutingTable { aliases, routes }
    }
}

impl RoutingTable {
    /// The route for an operation and tier. A missing entry means "no overrides".
    pub fn route(&self, op: Operation, tier: Tier) -> Route {
        self.routes
            .get(op.id())
            .and_then(|tiers| tiers.get(tier.id()))
            .cloned()
            .unwrap_or_default()
    }

    /// The operation an alias names (case-insensitive).
    pub fn operation_for_alias(&self, alias: &str) -> Option<Operation> {
        let alias = alias.trim();
        self.aliases
            .iter()
            .find(|(a, _)| a.eq_ignore_ascii_case(alias))
            .and_then(|(_, op)| Operation::from_id(op))
    }

    fn check(&self) -> Result<(), String> {
        for (alias, op) in &self.aliases {
            if Operation::from_id(op).is_none() {
                return Err(format!("alias `{alias}` points at `{op}`, which is not an operation"));
            }
        }
        for (op, tiers) in &self.routes {
            for (tier, route) in tiers {
                route.check().map_err(|e| format!("routes.{op}.{tier}: {e}"))?;
            }
        }
        Ok(())
    }
}

impl HotConfig for RoutingTable {
    /// A file's settings replace the built-in defaults one by one: editing a single field never
    /// resets the others. A `null` alias removes that alias.
    fn parse(text: &str) -> Result<Self, String> {
        let mut given: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        // The feed's route used to be called `today`; keep honouring files written then.
        if let Some(routes) = given.get_mut("routes").and_then(Value::as_object_mut)
            && let Some(old) = routes.remove("today")
            && !routes.contains_key("feed")
        {
            routes.insert("feed".into(), old);
        }
        let mut merged = serde_json::to_value(RoutingTable::default()).map_err(|e| e.to_string())?;
        merge_defaults(&mut merged, given);
        if let Some(aliases) = merged.get_mut("aliases").and_then(Value::as_object_mut) {
            aliases.retain(|_, v| !v.is_null());
        }
        let table: RoutingTable = serde_json::from_value(merged).map_err(|e| e.to_string())?;
        table.check()?;
        Ok(table)
    }

    fn default_text() -> String {
        serde_json::to_string_pretty(&RoutingTable::default()).unwrap_or_default()
    }

    fn fallback() -> Self {
        RoutingTable::default()
    }

    fn upgrade(text: &str) -> Option<String> {
        add_missing_defaults::<RoutingTable>(serde_json::to_value(RoutingTable::default()).ok()?, text)
    }
}

/// The routing table, hot-reloaded from `routing.json`.
pub struct Routing {
    file: HotFile<RoutingTable>,
}

impl Routing {
    /// Opens `routing.json` at `path` (created with the defaults if missing). `None` uses the
    /// built-in defaults without a file.
    pub fn open(path: Option<PathBuf>) -> Routing {
        Routing {
            file: HotFile::open(path, "routing"),
        }
    }

    /// Opens `$CHALK_ROUTING`, else `<data dir>/routing.json`.
    pub fn open_from_env(data_dir: &Path) -> Routing {
        Routing::open(Some(path_from_env("CHALK_ROUTING", data_dir, "routing.json")))
    }

    /// A fixed table with no file. For tests.
    pub fn in_memory(table: RoutingTable) -> Routing {
        Routing {
            file: HotFile::fixed(table),
        }
    }

    pub fn table(&self) -> Arc<RoutingTable> {
        self.file.get()
    }

    pub fn route(&self, op: Operation, tier: Tier) -> Route {
        self.table().route(op, tier)
    }

    #[cfg(test)]
    pub fn invalidate(&self) {
        self.file.invalidate();
    }
}

impl Default for Routing {
    fn default() -> Self {
        Routing::in_memory(RoutingTable::default())
    }
}

/// Can `provider` be used for a routed request on this server?
fn provider_usable(provider: Provider, engine: Option<&Arc<crate::runtime::Inference>>) -> bool {
    match provider {
        Provider::OpenCode => provider.enabled() && crate::model::opencode_configured(),
        Provider::Ollama => provider.enabled(),
        Provider::MistralRs => provider.enabled() && engine.is_some(),
        Provider::OpenAi => false,
    }
}

/// Applies `route` to the server's model client `base`: the concrete client to use. Pure: it
/// reads no files and attaches no usage meter. Fields the route leaves empty keep the server's
/// settings, so a route that names no model uses `base`'s.
pub fn apply_route(base: &ModelClient, route: &Route, engine: Option<&Arc<crate::runtime::Inference>>) -> ModelClient {
    let mut client = base.clone();
    if let Some(provider) = route.provider.as_deref().and_then(Provider::from_id) {
        if provider != base.provider && provider_usable(provider, engine) {
            client = base.for_provider(provider);
            if provider == Provider::MistralRs {
                if let Some(engine) = engine {
                    client = client.with_engine(engine.clone());
                }
            }
        }
    }
    if let Some(model) = route.model.as_deref().filter(|m| crate::models::valid_model_name(m)) {
        client.model = model.to_string();
    }
    if let Some(tokens) = route.max_tokens {
        client.max_tokens = tokens.clamp(512, 32_768);
    }
    if let Some(think) = route.think.as_deref().and_then(think_from_id) {
        client.think = think;
    }
    client
}

/// The context window, in tokens, of well-known models (matched on the model id). Coding agents
/// compact their history when it nears this size, so guessing too small makes them forget what
/// they just read and read it again. `None` when the model is not known.
pub fn known_context_window(model: &str) -> Option<u32> {
    let m = model.trim().to_ascii_lowercase();
    let m = m.rsplit('/').next().unwrap_or(&m);
    let table: &[(&str, u32)] = &[
        ("deepseek-v4", 1_000_000),
        ("deepseek-v3", 128_000),
        ("deepseek", 128_000),
        ("kimi-k2", 262_144),
        ("glm-5", 200_000),
        ("glm-4.6", 200_000),
        ("glm-4.5", 128_000),
        ("qwen3-coder", 262_144),
        ("minimax-m2", 196_608),
        ("gpt-5", 400_000),
        ("gpt-4.1", 1_000_000),
        ("claude", 200_000),
        ("gemini", 1_000_000),
    ];
    table.iter().find(|(prefix, _)| m.starts_with(prefix)).map(|(_, n)| *n)
}

/// The context window to tell a coding agent about for a route: the route's own setting, else the
/// known size of the model it resolves to.
pub fn context_window(route: &Route, client: &ModelClient) -> Option<u32> {
    route.context_window.or_else(|| known_context_window(&client.model))
}

/// Resolves a route alias such as `chalk-build-pro` to the operation it names and the concrete
/// model client to use for `tier`. `None` when the alias is unknown. Pure; the caller attaches
/// the meter (see `AppState::model_for_alias`) and checks the operation's feature.
pub fn resolve_alias(
    table: &RoutingTable,
    alias: &str,
    tier: Tier,
    base: &ModelClient,
    engine: Option<&Arc<crate::runtime::Inference>>,
) -> Option<(Operation, ModelClient)> {
    let op = table.operation_for_alias(alias)?;
    Some((op, apply_route(base, &table.route(op, tier), engine)))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::{
        build::{BuildHub, test_state},
        usage::{Limits, Meter},
    };

    #[test]
    fn context_windows_of_known_models() {
        assert_eq!(known_context_window("deepseek-v4.1-flash"), Some(1_000_000));
        assert_eq!(known_context_window("opencode-go/DeepSeek-V4.1-Flash"), Some(1_000_000));
        assert_eq!(known_context_window("kimi-k2.5"), Some(262_144));
        assert_eq!(known_context_window("some-local-model"), None);
        let mut c = server_client();
        c.model = "deepseek-v4.1-flash".into();
        assert_eq!(context_window(&Route::default(), &c), Some(1_000_000));
        let r = Route { context_window: Some(64_000), ..Route::default() };
        assert_eq!(context_window(&r, &c), Some(64_000));
        assert!(Route { context_window: Some(10), ..Route::default() }.check().is_err());
    }

    fn server_client() -> ModelClient {
        let mut c = ModelClient::from_env(reqwest::Client::new());
        c.model = "server-model".into();
        c.max_tokens = 8192;
        c.think = Think::Max;
        c
    }

    fn table(chat_pro: Route, build_pro_pro: Route) -> RoutingTable {
        let mut t = RoutingTable::default();
        t.routes.get_mut("chat").unwrap().insert("pro".into(), chat_pro);
        t.routes.get_mut("buildPro").unwrap().insert("pro".into(), build_pro_pro);
        t
    }

    fn model_route(model: &str) -> Route {
        Route {
            model: Some(model.into()),
            ..Route::default()
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("chalk-routing-{tag}-{}", crate::learner::new_id("t")));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_round_trip_and_cover_every_operation_for_both_tiers() {
        let t = RoutingTable::default();
        assert_eq!(RoutingTable::parse(&RoutingTable::default_text()).unwrap(), t);
        for op in Operation::ALL {
            for tier in Tier::ALL {
                assert!(t.routes[op.id()].contains_key(tier.id()), "{} {}", op.id(), tier.id());
            }
            assert_eq!(t.operation_for_alias(op.default_alias()), Some(op));
            assert_eq!(Operation::from_id(op.id()), Some(op));
        }
        assert_eq!(t.operation_for_alias("chalk-build-pro"), Some(Operation::BuildPro));
        assert_eq!(t.operation_for_alias("  CHALK-BUILD-PRO "), Some(Operation::BuildPro));
        assert_eq!(t.operation_for_alias("gpt-4"), None);
        // Production defaults: no tier names a model, so nothing changes until the owner picks one.
        for op in Operation::ALL {
            for tier in Tier::ALL {
                assert_eq!(t.route(op, tier).model, None);
                assert_eq!(t.route(op, tier).provider, None);
            }
        }
        // Free is untouched; Pro only gets larger answer budgets where work is long.
        assert_eq!(t.route(Operation::Chat, Tier::Free), Route::default());
        assert_eq!(t.route(Operation::Chat, Tier::Pro).max_tokens, Some(16_384));
        assert_eq!(t.route(Operation::BuildPro, Tier::Pro).max_tokens, Some(32_768));
        // The file holds no secrets.
        let text = RoutingTable::default_text().to_lowercase();
        assert!(!text.contains("key") && !text.contains("token\":") && !text.contains("secret"));
        // Each operation counts under its own quota.
        assert_eq!(Operation::BuildPro.metric(), Metric::BuildProModelTokens);
        assert_eq!(Operation::Chat.metric(), Metric::ModelTokens);
        assert_eq!(Operation::Memory.metric(), Metric::ModelTokens);
        assert_eq!(Operation::BuildPro.feature(), Some(Feature::BuildPro));
        assert_eq!(Operation::Chat.feature(), None);
        assert_eq!(t.operation_for_alias("chalk-safety"), Some(Operation::Safety));
        assert_eq!(Operation::Safety.id(), "safety");
        assert_eq!(Operation::Safety.metric(), Metric::ModelTokens);
        assert_eq!(Operation::Safety.feature(), None);
    }

    #[test]
    fn free_and_pro_resolve_to_different_models_per_operation_and_fall_back_safely() {
        let mut t = table(model_route("pro-chat"), model_route("pro-build"));
        t.routes.get_mut("memory").unwrap().insert("free".into(), model_route("cheap-memory"));
        t.routes.get_mut("memory").unwrap().insert(
            "pro".into(),
            Route {
                model: Some("pro-memory".into()),
                max_tokens: Some(4_096),
                think: Some("low".into()),
                token_weight: Some(2.0),
                provider: None,
                context_window: None,
            },
        );
        let base = server_client();
        let pick = |op, tier| apply_route(&base, &t.route(op, tier), None);

        assert_eq!(pick(Operation::Chat, Tier::Free).model, "server-model");
        assert_eq!(pick(Operation::Chat, Tier::Pro).model, "pro-chat");
        assert_eq!(pick(Operation::Chat, Tier::Pro).max_tokens, 8192, "a route without maxTokens keeps the server's");
        assert_eq!(pick(Operation::BuildPro, Tier::Pro).model, "pro-build");
        assert_eq!(pick(Operation::BuildPro, Tier::Pro).max_tokens, 8192, "this test table replaced the default budget");
        // Same operation, different tier, different model; other operations unaffected.
        assert_eq!(pick(Operation::Memory, Tier::Free).model, "cheap-memory");
        let pro_memory = pick(Operation::Memory, Tier::Pro);
        assert_eq!((pro_memory.model.as_str(), pro_memory.max_tokens, pro_memory.think), ("pro-memory", 4_096, Think::Low));
        // No Pro model named => the server model (the safe production default).
        for op in [Operation::Heartbeat, Operation::Feed, Operation::Browser, Operation::Build] {
            assert_eq!(pick(op, Tier::Pro).model, "server-model", "{}", op.id());
            assert_eq!(pick(op, Tier::Free).model, "server-model", "{}", op.id());
        }
        // An unknown operation/tier entry is "no overrides".
        assert_eq!(RoutingTable { aliases: Default::default(), routes: Default::default() }.route(Operation::Chat, Tier::Pro), Route::default());
        // Out-of-range or invalid values are not applied.
        let odd = Route {
            model: Some("bad model!".into()),
            max_tokens: Some(1_000_000),
            think: Some("sideways".into()),
            token_weight: None,
            provider: Some("openai".into()),
            context_window: None,
        };
        let c = apply_route(&base, &odd, None);
        assert_eq!((c.model.as_str(), c.max_tokens, c.think, c.provider), ("server-model", 32_768, Think::Max, base.provider));
        // A provider that is not usable on this server is ignored rather than breaking the call.
        let c = apply_route(&base, &Route { provider: Some("mistralrs".into()), model: Some("m".into()), ..Route::default() }, None);
        assert_eq!(c.provider, base.provider);
        assert_eq!(c.model, "m");
        // The base client is never modified.
        assert_eq!(base.model, "server-model");
    }

    #[test]
    fn an_alias_resolves_to_a_concrete_client_for_the_callers_tier() {
        let mut t = table(model_route("pro-chat"), Route { model: Some("pro-build".into()), think: Some("off".into()), ..Route::default() });
        t.aliases.insert("desktop-agent".into(), "buildPro".into());
        let base = server_client();
        let (op, pro) = resolve_alias(&t, "chalk-build-pro", Tier::Pro, &base, None).unwrap();
        assert_eq!((op, pro.model.as_str(), pro.think), (Operation::BuildPro, "pro-build", Think::Off));
        let (_, free) = resolve_alias(&t, "chalk-build-pro", Tier::Free, &base, None).unwrap();
        assert_eq!(free.model, "server-model");
        let (op, custom) = resolve_alias(&t, "Desktop-Agent", Tier::Pro, &base, None).unwrap();
        assert_eq!((op, custom.model.as_str()), (Operation::BuildPro, "pro-build"));
        let (op, chat) = resolve_alias(&t, "chalk-chat", Tier::Pro, &base, None).unwrap();
        assert_eq!((op, chat.model.as_str()), (Operation::Chat, "pro-chat"));
        assert!(resolve_alias(&t, "gpt-4o", Tier::Pro, &base, None).is_none());
        // Pure: the client carries no meter.
        assert!(pro.meter.is_none());
    }

    #[test]
    fn the_file_is_written_private_merged_field_by_field_and_hot_reloaded() {
        let dir = temp_dir("hot");
        let path = dir.join("routing.json");
        let r = Routing::open(Some(path.clone()));
        assert!(path.exists(), "defaults are written on first start");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let written: RoutingTable = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written, RoutingTable::default());
        assert_eq!(r.route(Operation::Chat, Tier::Pro).model, None);

        // Name a Pro chat model; everything else the file does not mention keeps its default.
        fs::write(&path, r#"{ "routes": { "chat": { "pro": { "model": "big-model" } } } }"#).unwrap();
        r.invalidate();
        let route = r.route(Operation::Chat, Tier::Pro);
        assert_eq!(route.model.as_deref(), Some("big-model"));
        assert_eq!(route.max_tokens, Some(16_384));
        assert_eq!(r.route(Operation::Chat, Tier::Free), Route::default());
        assert_eq!(r.route(Operation::BuildPro, Tier::Pro).max_tokens, Some(32_768));
        // null means "use the server's", and a null alias removes it.
        fs::write(&path, r#"{ "routes": { "chat": { "pro": { "maxTokens": null } } }, "aliases": { "chalk-feed": null, "mine": "memory" } }"#).unwrap();
        r.invalidate();
        assert_eq!(r.route(Operation::Chat, Tier::Pro).max_tokens, None);
        assert_eq!(r.table().operation_for_alias("chalk-feed"), None);
        assert_eq!(r.table().operation_for_alias("mine"), Some(Operation::Memory));
        assert_eq!(r.table().operation_for_alias("chalk-chat"), Some(Operation::Chat));
        // Broken or invalid edits keep what was working.
        for bad in [
            "{ nope",
            r#"{ "routes": { "chat": { "pro": { "think": "extreme" } } } }"#,
            r#"{ "routes": { "chat": { "pro": { "maxTokens": 5 } } } }"#,
            r#"{ "routes": { "chat": { "pro": { "model": "has spaces" } } } }"#,
            r#"{ "routes": { "chat": { "pro": { "tokenWeight": 0 } } } }"#,
            r#"{ "routes": { "chat": { "pro": { "provider": "openai" } } } }"#,
            r#"{ "aliases": { "x": "nonsense" } }"#,
        ] {
            fs::write(&path, bad).unwrap();
            r.invalidate();
            assert_eq!(r.table().operation_for_alias("mine"), Some(Operation::Memory), "{bad}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_for_operation_uses_the_callers_tier_the_routes_model_and_the_operations_quota() {
        let dir = temp_dir("state");
        let mut st = test_state(&dir, BuildHub::for_tests(&dir), Limits::default());
        Arc::get_mut(&mut st).unwrap().routing = Arc::new(Routing::in_memory(table(model_route("pro-chat"), model_route("pro-build"))));
        let server_model = st.current_model().model;
        st.entitlements.invite("trignomtry", "pat", "", None, None).unwrap();

        // Free people get the server model; Pro people get the Pro route.
        let free = st.model_for_operation("ada", Operation::Chat, "");
        let pro = st.model_for_operation("pat", Operation::Chat, "");
        assert_eq!((free.model.as_str(), pro.model.as_str()), (server_model.as_str(), "pro-chat"));
        // `model_for_user` is the Chat route, so every existing caller is tier-aware.
        assert_eq!(st.model_for_user("pat", "").model, "pro-chat");
        assert_eq!(st.model_for_user("ada", "").model, server_model);
        // The owner is Pro without any invite.
        assert_eq!(st.model_for_operation("trignomtry", Operation::Chat, "").model, "pro-chat");

        // The meter belongs to the operation: chat counts as model tokens, Build Pro as its own.
        let m = |c: &ModelClient| c.meter.clone().expect("metered");
        assert_eq!(m(&pro).metric, Metric::ModelTokens);
        let build = st.model_for_operation("pat", Operation::BuildPro, "");
        assert_eq!((build.model.as_str(), m(&build).metric), ("pro-build", Metric::BuildProModelTokens));
        m(&build).begin(4_000).unwrap();
        m(&pro).begin(400).unwrap();
        assert_eq!(st.usage.used_today("pat", Metric::BuildProModelTokens), 1_000);
        assert_eq!(st.usage.used_today("pat", Metric::ModelTokens), 100);
        // A Free person's Build Pro client exists but is refused at the first call.
        let free_build = st.model_for_operation("ada", Operation::BuildPro, "");
        assert_eq!(free_build.model, server_model, "no Pro route for a Free person");
        let hit = m(&free_build).begin(4).unwrap_err();
        assert!(hit.not_in_plan);
        assert_eq!(st.usage.used_today("ada", Metric::BuildProModelTokens), 0);

        // Cutting Pro off changes the very next client.
        st.entitlements.suspend("trignomtry", "pat", "").unwrap();
        assert_eq!(st.model_for_operation("pat", Operation::Chat, "").model, server_model);
        assert!(m(&st.model_for_operation("pat", Operation::BuildPro, "")).begin(4).is_err());

        // Aliases go through the same path and are metered under the operation's quota.
        st.entitlements.reinstate("trignomtry", "pat", "").unwrap();
        let (op, c) = st.model_for_alias("pat", "chalk-build-pro").unwrap();
        assert_eq!((op, c.model.as_str(), m(&c).metric), (Operation::BuildPro, "pro-build", Metric::BuildProModelTokens));
        assert!(st.model_for_alias("pat", "no-such-alias").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_the_default_table_pro_falls_back_to_the_server_model_with_bigger_budgets() {
        let dir = temp_dir("default");
        let st = test_state(&dir, BuildHub::for_tests(&dir), Limits::default());
        st.entitlements.invite("trignomtry", "pat", "", None, None).unwrap();
        let (free, pro) = (st.model_for_operation("ada", Operation::Chat, ""), st.model_for_operation("pat", Operation::Chat, ""));
        assert_eq!(pro.model, free.model, "no Pro model is named, so Pro uses the server's");
        assert_eq!(pro.max_tokens, 16_384);
        assert_eq!(free.max_tokens, st.current_model().max_tokens, "Free is unaffected");
        assert_eq!(st.model_for_operation("pat", Operation::Heartbeat, "").max_tokens, st.current_model().max_tokens);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_weight_makes_a_model_count_for_more_of_the_quota() {
        let dir = temp_dir("weight");
        let mut st = test_state(&dir, BuildHub::for_tests(&dir), Limits::default());
        let heavy = Route {
            token_weight: Some(3.0),
            ..Route::default()
        };
        Arc::get_mut(&mut st).unwrap().routing = Arc::new(Routing::in_memory(table(heavy, Route::default())));
        st.entitlements.invite("trignomtry", "pat", "", None, None).unwrap();
        let meter: Meter = st.model_for_operation("pat", Operation::Chat, "").meter.unwrap();
        meter.begin(4_000).unwrap();
        assert_eq!(st.usage.used_today("pat", Metric::ModelTokens), 3_000);
        // Free is unweighted.
        st.model_for_operation("ada", Operation::Chat, "").meter.unwrap().begin(4_000).unwrap();
        assert_eq!(st.usage.used_today("ada", Metric::ModelTokens), 1_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_route_never_carries_provider_secrets() {
        // A route is only these six optional fields; there is nowhere to put a key.
        let v = serde_json::to_value(Route::default()).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["contextWindow", "maxTokens", "model", "provider", "think", "tokenWeight"]);
        // An unknown field (say, someone pastes an apiKey into the file) is not read or kept.
        let t = RoutingTable::parse(r#"{ "routes": { "chat": { "pro": { "apiKey": "sk-secret-123" } } } }"#).unwrap();
        assert!(!serde_json::to_string(&t).unwrap().contains("sk-secret-123"));
        assert_eq!(json!(t.route(Operation::Chat, Tier::Pro))["model"], serde_json::Value::Null);
    }

    #[test]
    fn a_routing_file_from_an_earlier_edit_gains_missing_defaults_without_changing_its_values() {
        let dir = temp_dir("upgrade");
        let path = dir.join("routing.json");
        fs::write(&path, r#"{ "routes": { "chat": { "pro": { "model": "big-model" } } }, "aliases": { "mine": "memory" } }"#).unwrap();
        let r = Routing::open(Some(path.clone()));
        let written: RoutingTable = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.route(Operation::Chat, Tier::Pro).model.as_deref(), Some("big-model"));
        assert_eq!(written.route(Operation::BuildPro, Tier::Pro).max_tokens, Some(32_768), "defaults were added");
        assert_eq!(written.aliases["mine"], "memory");
        assert_eq!(r.route(Operation::Chat, Tier::Pro).model.as_deref(), Some("big-model"));
        let _ = fs::remove_dir_all(&dir);
    }
}
