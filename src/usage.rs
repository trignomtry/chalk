//! Usage accounting and limits.
//!
//! One place decides how much each person may use, and one place counts it. Every Chalk client
//! (web, iPhone, Mac) talks to the same server, so counting here means all three share one
//! quota by construction: nothing in a client counts anything.
//!
//! * **Limits live in a file**, `data/limits.json` (override with `CHALK_LIMITS`), re-read within
//!   a few seconds of being edited. A missing field uses the built-in default; `0` turns a
//!   limit off. Nothing about limits is compiled into a client.
//! * **The owner is never limited.** The owner (`entitlements::is_owner`) and any `unlimitedUsers`
//!   you add are counted but never refused. The built-in owner cannot be removed from the
//!   exemption by the file.
//! * **Limits depend on the plan.** The base values are Chalk's (Free) limits. A `tiers.pro`
//!   overlay in the same file replaces any of them for people with an active Chalk Pro invite, and
//!   an invite can carry per-person overrides on top (`entitlements.rs`). The plan comes from a
//!   [`PlanSource`] injected at start-up, so this module never reads accounts or HTTP state.
//!   Use [`UsageStore::limits_for`] wherever a limit belongs to a person.
//! * **Model use is metered at the model client**, not at each call site, so chat, heartbeats,
//!   follow-ups, Today, the browser sub-agent, summaries and Chalk Build AI calls are all counted
//!   the same way and cannot be forgotten by a future feature.
//!
//! The defaults are deliberately generous: the point is to stop runaway loops and abuse, not to
//! make anyone count their messages.

use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    entitlements::{Feature, Tier, is_owner},
    hotfile::{HotConfig, HotFile, add_missing_defaults, atomic_write, merge_defaults},
};

/// How many days of per-day counters are kept.
const KEEP_DAYS: usize = 70;

// ---- configuration ----------------------------------------------------------------------

/// Per-day quotas. `0` turns a quota off.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct DailyLimits {
    /// Messages sent to Chalk in chat.
    pub chat_messages: u64,
    /// Model tokens (estimated: four characters ≈ one token) across everything Chalk does for
    /// the person: chat, background wake-ups, Today and Feed, browser tasks, Chalk Build.
    pub model_tokens: u64,
    /// Web searches and page reads.
    pub web_requests: u64,
    /// Browser sub-agent tasks.
    pub browser_tasks: u64,
    /// Photos attached to messages.
    pub images: u64,
    /// Chalk Build code generations (each is several model calls).
    pub build_generations: u64,
    /// Chalk Build compiler runs.
    pub build_compiles: u64,
    /// Chalk Build application runs (button presses, scheduled runs).
    pub build_runs: u64,
    /// Model calls made by running Chalk Build applications.
    pub build_ai_calls: u64,
    /// Memory searches and consolidation passes.
    pub memory_ops: u64,
    /// Build Pro (the desktop coding agent) tasks started. Chalk Pro only: `0` for Free means
    /// "not part of the plan", not "unlimited" (see [`Metric::feature`]).
    pub build_pro_tasks: u64,
    /// Active Build Pro agent minutes. Chalk Pro only.
    pub build_pro_minutes: u64,
    /// Commands a Build Pro agent runs. Chalk Pro only.
    pub build_pro_commands: u64,
    /// Model tokens a Build Pro agent uses. Chalk Pro only.
    pub build_pro_model_tokens: u64,
    /// Self-generated tools Chalk designed and built for itself.
    pub tool_generations: u64,
    /// Runs of generated tools.
    pub tool_runs: u64,
}

impl Default for DailyLimits {
    fn default() -> Self {
        DailyLimits {
            chat_messages: 400,
            model_tokens: 2_500_000,
            web_requests: 600,
            browser_tasks: 40,
            images: 80,
            build_generations: 30,
            build_compiles: 100,
            build_runs: 10_000,
            build_ai_calls: 1_000,
            memory_ops: 300,
            build_pro_tasks: 0,
            build_pro_minutes: 0,
            build_pro_commands: 0,
            build_pro_model_tokens: 0,
            tool_generations: 20,
            tool_runs: 10_000,
        }
    }
}

/// Per-calendar-month quotas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct MonthlyLimits {
    pub model_tokens: u64,
    /// Chalk Pro only.
    pub build_pro_model_tokens: u64,
}

impl Default for MonthlyLimits {
    fn default() -> Self {
        MonthlyLimits {
            model_tokens: 50_000_000,
            build_pro_model_tokens: 0,
        }
    }
}

/// Standing caps on things a person keeps, not things they do.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Caps {
    /// Follow-ups and scheduled browser tasks waiting to run.
    pub active_followups: u64,
    /// Chalk Build applications.
    pub build_apps: u64,
    /// Waiting application proposals.
    pub build_pending_proposals: u64,
    /// Storage per application, in bytes.
    pub build_storage_bytes_per_app: u64,
    /// Storage across all of a person's applications, in bytes.
    pub build_storage_bytes_total: u64,
    /// Uploaded file bytes per application.
    pub build_files_bytes_per_app: u64,
    /// Largest single uploaded file, in bytes.
    pub build_file_bytes: u64,
    /// Uploaded files per application.
    pub build_files_per_app: u64,
    /// Scheduled runs per application.
    pub build_schedules_per_app: u64,
    /// Notifications one application may send per day.
    pub build_notifications_per_app_per_day: u64,
    /// Generated tools one person may keep.
    pub tools: u64,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            active_followups: 200,
            build_apps: 100,
            build_pending_proposals: 10,
            build_storage_bytes_per_app: 5 * 1024 * 1024,
            build_storage_bytes_total: 64 * 1024 * 1024,
            build_files_bytes_per_app: 10 * 1024 * 1024,
            build_file_bytes: 5 * 1024 * 1024,
            build_files_per_app: 20,
            build_schedules_per_app: 10,
            build_notifications_per_app_per_day: 12,
            tools: 60,
        }
    }
}

/// How hard one Chalk Build run may push the machine. These protect the server, not a quota.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BuildResources {
    /// WebAssembly instruction budget per run.
    pub fuel: u64,
    /// Linear memory per run, in megabytes.
    pub memory_mb: u64,
    /// CPU wall clock for pure computation, in seconds.
    pub cpu_seconds: u64,
    /// Overall deadline for a run including AI calls, in seconds.
    pub run_seconds: u64,
    /// Privileged calls (storage, AI, …) per run.
    pub host_calls_per_run: u32,
    /// Model calls per run.
    pub ai_calls_per_run: u32,
    /// Largest AI request an application may send, in characters.
    pub ai_input_chars: u64,
    /// Largest AI answer returned to an application, in characters.
    pub ai_output_chars: u64,
    /// Largest accepted source file, in kilobytes.
    pub source_kb: u64,
    /// Compiler wall clock, in seconds.
    pub compile_seconds: u64,
    /// How many times the generator may repair its own code after a compile error.
    pub generation_attempts: u32,
}

impl Default for BuildResources {
    fn default() -> Self {
        BuildResources {
            fuel: 1_500_000_000,
            memory_mb: 64,
            cpu_seconds: 10,
            run_seconds: 120,
            host_calls_per_run: 400,
            ai_calls_per_run: 8,
            ai_input_chars: 16_000,
            ai_output_chars: 6_000,
            source_kb: 128,
            compile_seconds: 120,
            generation_attempts: 3,
        }
    }
}

/// The whole limits file.
///
/// The top-level `daily` / `monthly` / `caps` / `build` sections are Chalk's own (Free) limits.
/// `tiers.pro` is a sparse overlay of the same shape applied on top for people with Chalk Pro: a
/// value replaces the base, `null` inherits the base, and a field missing from the file takes the
/// built-in Pro default. Per-person overrides on an invite are applied last (`entitlements.rs`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    /// Extra accounts that are never limited. The built-in owner is always exempt.
    pub unlimited_users: Vec<String>,
    pub daily: DailyLimits,
    pub monthly: MonthlyLimits,
    pub caps: Caps,
    pub build: BuildResources,
    /// Overlays by tier id (`"pro"`). Unknown ids are kept but unused.
    #[serde(deserialize_with = "de_tiers")]
    pub tiers: BTreeMap<String, Value>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            unlimited_users: Vec::new(),
            daily: DailyLimits::default(),
            monthly: MonthlyLimits::default(),
            caps: Caps::default(),
            build: BuildResources::default(),
            tiers: default_tiers(),
        }
    }
}

/// The limits Chalk Pro starts with: several times Free's, plus the Pro-only Build Pro quotas.
/// These are written into `tiers.pro` of a new limits file.
fn pro_defaults() -> Limits {
    // Built from its parts, not from `Limits::default()`, which includes these very defaults.
    Limits {
        unlimited_users: Vec::new(),
        daily: DailyLimits {
            chat_messages: 2_000,
            model_tokens: 12_500_000,
            web_requests: 3_000,
            browser_tasks: 200,
            images: 400,
            build_generations: 150,
            build_compiles: 500,
            build_runs: 50_000,
            build_ai_calls: 5_000,
            memory_ops: 3_000,
            build_pro_tasks: 100,
            build_pro_minutes: 600,
            build_pro_commands: 5_000,
            build_pro_model_tokens: 25_000_000,
            tool_generations: 100,
            tool_runs: 50_000,
        },
        monthly: MonthlyLimits {
            model_tokens: 250_000_000,
            build_pro_model_tokens: 500_000_000,
        },
        caps: Caps {
            active_followups: 1_000,
            build_apps: 500,
            build_pending_proposals: 25,
            build_storage_bytes_per_app: 25 * 1024 * 1024,
            build_storage_bytes_total: 512 * 1024 * 1024,
            build_files_bytes_per_app: 50 * 1024 * 1024,
            build_file_bytes: 20 * 1024 * 1024,
            build_files_per_app: 100,
            build_schedules_per_app: 25,
            build_notifications_per_app_per_day: 30,
            tools: 300,
        },
        build: BuildResources {
            fuel: 4_000_000_000,
            memory_mb: 128,
            cpu_seconds: 20,
            run_seconds: 240,
            host_calls_per_run: 1_000,
            ai_calls_per_run: 20,
            ai_input_chars: 48_000,
            ai_output_chars: 16_000,
            source_kb: 256,
            compile_seconds: 240,
            generation_attempts: 5,
        },
        tiers: BTreeMap::new(),
    }
}

/// The sections a tier overlay may contain.
const OVERLAY_SECTIONS: [&str; 4] = ["daily", "monthly", "caps", "build"];

/// `{"daily": {...}, "monthly": {...}, "caps": {...}, "build": {...}}` for a full `Limits`.
fn sections_of(limits: &Limits) -> Value {
    let mut v = serde_json::to_value(limits).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| OVERLAY_SECTIONS.contains(&k.as_str()));
    }
    v
}

fn default_tiers() -> BTreeMap<String, Value> {
    BTreeMap::from([(Tier::Pro.id().to_string(), sections_of(&pro_defaults()))])
}

/// A file's `tiers` replace the built-in tier defaults field by field, so editing one Pro value
/// never silently resets the rest.
fn de_tiers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Value>, D::Error> {
    let given = BTreeMap::<String, Value>::deserialize(d)?;
    let mut out = default_tiers();
    for (k, v) in given {
        match out.get_mut(&k) {
            Some(slot) => merge_defaults(slot, v),
            None => {
                out.insert(k, v);
            }
        }
    }
    Ok(out)
}

/// Applies a sparse overlay to `base`: values replace, `null`s inherit, and nothing outside the
/// four limit sections (so never `unlimitedUsers` or `tiers`) is read.
fn apply_overlay(base: &Limits, overlay: &Value) -> Result<Limits, String> {
    fn merge_values(dst: &mut Value, src: &Value) {
        if let (Value::Object(d), Value::Object(s)) = (&mut *dst, src) {
            for (k, v) in s {
                match (d.get_mut(k), v) {
                    (_, Value::Null) => {}
                    (Some(slot), Value::Object(_)) if slot.is_object() => merge_values(slot, v),
                    _ => {
                        d.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    let Value::Object(sections) = overlay else {
        return Err("an overlay must be a JSON object".into());
    };
    let mut full = serde_json::to_value(base).map_err(|e| e.to_string())?;
    for name in OVERLAY_SECTIONS {
        if let (Some(dst), Some(src)) = (full.get_mut(name), sections.get(name)) {
            merge_values(dst, src);
        }
    }
    let mut out: Limits = serde_json::from_value(full).map_err(|e| e.to_string())?;
    out.tiers = BTreeMap::new();
    Ok(out)
}

/// Checks a per-person override (`PATCH /api/admin/pro/{username}`) and returns it cleaned: only
/// the four limit sections, only known fields, only whole numbers, no `null`s.
pub fn validate_overrides(raw: &Value) -> Result<Value, String> {
    let Value::Object(sections) = raw else {
        return Err("Overrides must be an object like {\"daily\": {\"chatMessages\": 5000}}.".into());
    };
    let known = sections_of(&Limits::default());
    let mut out = serde_json::Map::new();
    for (name, fields) in sections {
        let Some(known_fields) = known.get(name).and_then(Value::as_object) else {
            return Err(format!("`{name}` is not a limits section (use daily, monthly, caps or build)."));
        };
        let Value::Object(fields) = fields else {
            return Err(format!("`{name}` must be an object."));
        };
        let mut clean = serde_json::Map::new();
        for (field, value) in fields {
            if !known_fields.contains_key(field) {
                return Err(format!("`{name}.{field}` is not a limit."));
            }
            match value {
                Value::Null => {}
                Value::Number(n) if n.as_u64().is_some_and(|n| n <= 1_000_000_000_000) => {
                    clean.insert(field.clone(), value.clone());
                }
                _ => return Err(format!("`{name}.{field}` must be a whole number from 0 to 1,000,000,000,000.")),
            }
        }
        if !clean.is_empty() {
            out.insert(name.clone(), Value::Object(clean));
        }
    }
    Ok(Value::Object(out))
}

/// A counted thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Metric {
    ChatMessages,
    ModelTokens,
    WebRequests,
    BrowserTasks,
    Images,
    BuildGenerations,
    BuildCompiles,
    BuildRuns,
    BuildAiCalls,
    /// Memory searches and consolidation passes.
    MemoryOps,
    /// Build Pro tasks (Chalk Pro only).
    BuildProTasks,
    /// Active Build Pro agent minutes (Chalk Pro only).
    BuildProMinutes,
    /// Commands run by a Build Pro agent (Chalk Pro only).
    BuildProCommands,
    /// Model tokens used by Build Pro (Chalk Pro only).
    BuildProModelTokens,
    /// Self-generated tool creations and updates.
    ToolGenerations,
    /// Runs of generated tools.
    ToolRuns,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Day,
    Month,
}

impl Metric {
    pub const ALL: [Metric; 16] = [
        Metric::ChatMessages,
        Metric::ModelTokens,
        Metric::WebRequests,
        Metric::BrowserTasks,
        Metric::Images,
        Metric::BuildGenerations,
        Metric::BuildCompiles,
        Metric::BuildRuns,
        Metric::BuildAiCalls,
        Metric::MemoryOps,
        Metric::BuildProTasks,
        Metric::BuildProMinutes,
        Metric::BuildProCommands,
        Metric::BuildProModelTokens,
        Metric::ToolGenerations,
        Metric::ToolRuns,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Metric::ChatMessages => "chatMessages",
            Metric::ModelTokens => "modelTokens",
            Metric::WebRequests => "webRequests",
            Metric::BrowserTasks => "browserTasks",
            Metric::Images => "images",
            Metric::BuildGenerations => "buildGenerations",
            Metric::BuildCompiles => "buildCompiles",
            Metric::BuildRuns => "buildRuns",
            Metric::BuildAiCalls => "buildAiCalls",
            Metric::MemoryOps => "memoryOps",
            Metric::BuildProTasks => "buildProTasks",
            Metric::BuildProMinutes => "buildProMinutes",
            Metric::BuildProCommands => "buildProCommands",
            Metric::BuildProModelTokens => "buildProModelTokens",
            Metric::ToolGenerations => "toolGenerations",
            Metric::ToolRuns => "toolRuns",
        }
    }

    /// How the limit is described to a person ("AI usage", "web lookups").
    pub fn label(self) -> &'static str {
        match self {
            Metric::ChatMessages => "Chat messages",
            Metric::ModelTokens => "AI usage",
            Metric::WebRequests => "Web lookups",
            Metric::BrowserTasks => "Browser tasks",
            Metric::Images => "Photos",
            Metric::BuildGenerations => "App builds",
            Metric::BuildCompiles => "App compiles",
            Metric::BuildRuns => "App runs",
            Metric::BuildAiCalls => "App AI calls",
            Metric::MemoryOps => "Memory operations",
            Metric::BuildProTasks => "Build Pro tasks",
            Metric::BuildProMinutes => "Build Pro minutes",
            Metric::BuildProCommands => "Build Pro commands",
            Metric::BuildProModelTokens => "Build Pro AI usage",
            Metric::ToolGenerations => "Tool builds",
            Metric::ToolRuns => "Tool runs",
        }
    }

    fn phrase(self) -> &'static str {
        match self {
            Metric::ChatMessages => "chat messages",
            Metric::ModelTokens => "AI usage",
            Metric::WebRequests => "web lookups",
            Metric::BrowserTasks => "browser tasks",
            Metric::Images => "photo uploads",
            Metric::BuildGenerations => "app builds",
            Metric::BuildCompiles => "app compiles",
            Metric::BuildRuns => "app runs",
            Metric::BuildAiCalls => "AI calls from apps",
            Metric::MemoryOps => "memory operations",
            Metric::BuildProTasks => "Build Pro tasks",
            Metric::BuildProMinutes => "Build Pro minutes",
            Metric::BuildProCommands => "Build Pro commands",
            Metric::BuildProModelTokens => "Build Pro AI usage",
            Metric::ToolGenerations => "tool builds",
            Metric::ToolRuns => "tool runs",
        }
    }

    /// The Chalk Pro feature this metric belongs to, if it is not part of Chalk's own plan. A
    /// person whose plan lacks the feature is refused regardless of the numbers in the limits
    /// file, which is why a Free `0` for these means "not included" rather than "unlimited".
    pub fn feature(self) -> Option<Feature> {
        match self {
            Metric::BuildProTasks
            | Metric::BuildProMinutes
            | Metric::BuildProCommands
            | Metric::BuildProModelTokens => Some(Feature::BuildPro),
            _ => None,
        }
    }
}

impl Limits {
    pub fn daily(&self, m: Metric) -> u64 {
        let d = &self.daily;
        match m {
            Metric::ChatMessages => d.chat_messages,
            Metric::ModelTokens => d.model_tokens,
            Metric::WebRequests => d.web_requests,
            Metric::BrowserTasks => d.browser_tasks,
            Metric::Images => d.images,
            Metric::BuildGenerations => d.build_generations,
            Metric::BuildCompiles => d.build_compiles,
            Metric::BuildRuns => d.build_runs,
            Metric::BuildAiCalls => d.build_ai_calls,
            Metric::MemoryOps => d.memory_ops,
            Metric::BuildProTasks => d.build_pro_tasks,
            Metric::BuildProMinutes => d.build_pro_minutes,
            Metric::BuildProCommands => d.build_pro_commands,
            Metric::BuildProModelTokens => d.build_pro_model_tokens,
            Metric::ToolGenerations => d.tool_generations,
            Metric::ToolRuns => d.tool_runs,
        }
    }

    pub fn monthly(&self, m: Metric) -> u64 {
        match m {
            Metric::ModelTokens => self.monthly.model_tokens,
            Metric::BuildProModelTokens => self.monthly.build_pro_model_tokens,
            _ => 0,
        }
    }

    /// Never limited: the owner, and anyone listed in `unlimitedUsers`.
    pub fn is_unlimited(&self, user: &str) -> bool {
        is_owner(user) || self.unlimited_users.iter().any(|u| u.eq_ignore_ascii_case(user.trim()))
    }

    /// These limits for a tier: the base with that tier's overlay applied. The overlay was
    /// checked when the file was read, so this only falls back to the base if that changed.
    pub fn for_tier(&self, tier: Tier) -> Limits {
        match self.tiers.get(tier.id()) {
            Some(overlay) if tier != Tier::Free => apply_overlay(self, overlay).unwrap_or_else(|_| self.without_tiers()),
            _ => self.without_tiers(),
        }
    }

    fn without_tiers(&self) -> Limits {
        let mut l = self.clone();
        l.tiers = BTreeMap::new();
        l
    }

    /// These limits with a person's own overrides applied (see [`validate_overrides`]).
    pub fn with_overrides(&self, overrides: &Value) -> Limits {
        apply_overlay(self, overrides).unwrap_or_else(|_| self.clone())
    }
}

/// The limits file, parsed, with each tier's limits worked out once instead of on every call.
pub struct LimitsSet {
    /// The file as written (Free limits at the top level, `tiers` intact).
    pub file: Limits,
    free: Arc<Limits>,
    pro: Arc<Limits>,
}

impl LimitsSet {
    pub fn from_limits(file: Limits) -> Result<LimitsSet, String> {
        let pro = match file.tiers.get(Tier::Pro.id()) {
            Some(overlay) => apply_overlay(&file, overlay).map_err(|e| format!("tiers.pro: {e}"))?,
            None => file.without_tiers(),
        };
        Ok(LimitsSet {
            free: Arc::new(file.without_tiers()),
            pro: Arc::new(pro),
            file,
        })
    }

    fn for_tier(&self, tier: Tier) -> Arc<Limits> {
        match tier {
            Tier::Free => self.free.clone(),
            Tier::Pro => self.pro.clone(),
        }
    }
}

impl HotConfig for LimitsSet {
    fn parse(text: &str) -> Result<Self, String> {
        let file: Limits = serde_json::from_str(text).map_err(|e| e.to_string())?;
        LimitsSet::from_limits(file)
    }

    fn default_text() -> String {
        serde_json::to_string_pretty(&Limits::default()).unwrap_or_default()
    }

    fn fallback() -> Self {
        LimitsSet::from_limits(Limits::default()).expect("the built-in limits are valid")
    }

    fn upgrade(text: &str) -> Option<String> {
        add_missing_defaults::<LimitsSet>(serde_json::to_value(Limits::default()).ok()?, text)
    }
}

/// Where a person's plan comes from. Implemented by `entitlements::EntitlementStore`; injected
/// into the usage store so this module needs neither accounts nor HTTP state.
pub trait PlanSource: Send + Sync {
    /// The tier someone is on right now and the per-person limit overrides that come with it.
    fn plan_of(&self, username: &str) -> (Tier, Option<Value>);
}
// ---- errors ------------------------------------------------------------------------------

/// A limit that was reached, or a plan that does not include what was asked for.
#[derive(Clone, Debug)]
pub struct LimitHit {
    pub metric: Metric,
    pub window: Window,
    pub limit: u64,
    pub used: u64,
    /// Unix time when the window resets.
    pub resets_at: i64,
    /// Not a quota that ran out: the person's plan does not include the metric's feature (Build
    /// Pro without Chalk Pro). Answered as `403 pro_required`, not `429 usage_limit`.
    pub not_in_plan: bool,
}

fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl LimitHit {
    fn not_in_plan(metric: Metric) -> LimitHit {
        LimitHit {
            metric,
            window: Window::Day,
            limit: 0,
            used: 0,
            resets_at: next_midnight(),
            not_in_plan: true,
        }
    }

    pub fn message(&self) -> String {
        if self.not_in_plan {
            let what = self.metric.feature().map(Feature::label).unwrap_or("This");
            return format!("{what} is part of Chalk Pro, which is invite-only.");
        }
        let (when, reset) = match self.window {
            Window::Day => ("today's", "It resets at midnight."),
            Window::Month => ("this month's", "It resets at the start of next month."),
        };
        format!(
            "You've reached {when} limit for {} ({}). {reset}",
            self.metric.phrase(),
            grouped(self.limit)
        )
    }

    pub fn to_json(&self) -> Value {
        if self.not_in_plan {
            return json!({
                "error": self.message(),
                "code": "pro_required",
                "metric": self.metric.id(),
                "feature": self.metric.feature().map(Feature::id),
                "inviteOnly": true,
            });
        }
        json!({
            "error": self.message(),
            "code": "usage_limit",
            "metric": self.metric.id(),
            "window": match self.window { Window::Day => "day", Window::Month => "month" },
            "limit": self.limit,
            "used": self.used,
            "resetsAt": self.resets_at,
        })
    }
}

impl std::fmt::Display for LimitHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

// Model errors travel as plain text (`ModelEvent::Error(String)`), which would lose the structure
// of a refusal by the time it reaches a chat stream. The meter remembers each refusal for a while
// so the turn can re-attach `code`, `metric`, `limit` and `resetsAt` to the `error` event that
// carries the same sentence (see `annotate_error`, called from `turn.rs`).
const REFUSAL_KEEP: Duration = Duration::from_secs(15 * 60);
const REFUSAL_MAX: usize = 512;

fn refusals() -> &'static Mutex<HashMap<String, (Instant, Value)>> {
    static REFUSALS: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    REFUSALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn refusal_key(user: &str, message: &str) -> String {
    format!("{}\u{0}{message}", user.to_ascii_lowercase())
}

/// Remembers that `hit` was just shown to `user` as an error sentence.
pub fn remember_refusal(user: &str, hit: &LimitHit) {
    let mut map = refusals().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, (at, _)| at.elapsed() < REFUSAL_KEEP);
    if map.len() >= REFUSAL_MAX {
        map.clear();
    }
    map.insert(refusal_key(user, &hit.message()), (Instant::now(), hit.to_json()));
}

/// If `event` is a chat-stream `error` whose text is a recent refusal of `user`, adds the
/// structured fields (`code`, `metric`, `window`, `limit`, `used`, `resetsAt`, …) to it.
pub fn annotate_error(user: &str, event: &mut Value) {
    if event["type"] != "error" {
        return;
    }
    let Some(message) = event["error"].as_str() else {
        return;
    };
    let found = {
        let map = refusals().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&refusal_key(user, message))
            .filter(|(at, _)| at.elapsed() < REFUSAL_KEEP)
            .map(|(_, v)| v.clone())
    };
    if let (Some(Value::Object(extra)), Some(obj)) = (found, event.as_object_mut()) {
        for (k, v) in extra {
            if k != "error" {
                obj.insert(k, v);
            }
        }
    }
}

// ---- time ----------------------------------------------------------------------------------

fn day_key() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn month_prefix(day: &str) -> &str {
    &day[..7.min(day.len())]
}

fn next_midnight() -> i64 {
    let tomorrow = Local::now().date_naive().succ_opt().unwrap_or_else(|| Local::now().date_naive());
    Local
        .from_local_datetime(&tomorrow.and_hms_opt(0, 0, 0).expect("midnight"))
        .earliest()
        .map(|t| t.timestamp())
        .unwrap_or_else(|| chrono::Utc::now().timestamp() + 86_400)
}

fn next_month_start() -> i64 {
    let today = Local::now().date_naive();
    let (y, m) = if today.month() == 12 {
        (today.year() + 1, 1)
    } else {
        (today.year(), today.month() + 1)
    };
    chrono::NaiveDate::from_ymd_opt(y, m, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|d| Local.from_local_datetime(&d).earliest())
        .map(|t| t.timestamp())
        .unwrap_or_else(|| chrono::Utc::now().timestamp() + 31 * 86_400)
}

// ---- the store -----------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct State {
    /// username → day → metric id → count
    #[serde(default)]
    users: HashMap<String, BTreeMap<String, BTreeMap<String, u64>>>,
}

pub struct UsageStore {
    path: PathBuf,
    state: Mutex<State>,
    dirty: AtomicBool,
    limits: HotFile<LimitsSet>,
    /// Where each person's plan comes from; without one everybody is on the base (Free) limits.
    plans: RwLock<Option<Arc<dyn PlanSource>>>,
}

impl UsageStore {
    /// Opens (or creates) the counters at `path` and the limits file at `limits_path`. A missing
    /// limits file is written with the defaults so every knob is visible and editable.
    pub fn open(path: impl Into<PathBuf>, limits_path: Option<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let state = match fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("{} is not valid JSON ({e})", path.display()))
            })?,
            _ => State::default(),
        };
        Ok(UsageStore {
            path,
            state: Mutex::new(state),
            dirty: AtomicBool::new(false),
            limits: HotFile::open(limits_path, "usage"),
            plans: RwLock::new(None),
        })
    }

    /// A store with the given limits and no files. For tests.
    pub fn in_memory(limits: Limits) -> Self {
        UsageStore {
            path: PathBuf::new(),
            state: Mutex::new(State::default()),
            dirty: AtomicBool::new(false),
            limits: HotFile::fixed(LimitsSet::from_limits(limits).expect("valid limits")),
            plans: RwLock::new(None),
        }
    }

    /// Connects the store to the place plans are decided. Done once at start-up.
    pub fn attach_plans(&self, plans: Arc<dyn PlanSource>) {
        *self.plans.write().unwrap_or_else(|e| e.into_inner()) = Some(plans);
    }

    /// The limits file as written: Chalk's base (Free) limits, with the `tiers` overlays intact.
    /// Anything that belongs to a particular person should use [`UsageStore::limits_for`].
    pub fn limits(&self) -> Limits {
        self.limits.get().file.clone()
    }

    /// The tier `user` is on right now (the owner is always Pro).
    pub fn tier_of(&self, user: &str) -> Tier {
        self.plan_of(user).0
    }

    fn plan_of(&self, user: &str) -> (Tier, Option<Value>) {
        if is_owner(user) {
            return (Tier::Pro, None);
        }
        match self.plans.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(source) => source.plan_of(user),
            None => (Tier::Free, None),
        }
    }

    /// The tier and the limits that apply to `user` right now: the base limits, the tier's
    /// overlay, then the person's own overrides (only while they are on a paid tier).
    fn resolve(&self, user: &str) -> (Tier, Arc<Limits>) {
        let set = self.limits.get();
        let (tier, overrides) = self.plan_of(user);
        let limits = match overrides {
            Some(ov) if tier != Tier::Free => Arc::new(set.for_tier(tier).with_overrides(&ov)),
            _ => set.for_tier(tier),
        };
        (tier, limits)
    }

    /// The limits that apply to `user`: base limits for Free, the Pro overlay for Chalk Pro, plus
    /// any per-person overrides from their invite.
    pub fn limits_for(&self, user: &str) -> Limits {
        (*self.resolve(user).1).clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn used_day(state: &State, user: &str, day: &str, m: Metric) -> u64 {
        state
            .users
            .get(user)
            .and_then(|d| d.get(day))
            .and_then(|c| c.get(m.id()))
            .copied()
            .unwrap_or(0)
    }

    fn used_month(state: &State, user: &str, day: &str, m: Metric) -> u64 {
        let prefix = month_prefix(day);
        state
            .users
            .get(user)
            .map(|days| {
                days.iter()
                    .filter(|(d, _)| month_prefix(d) == prefix)
                    .map(|(_, c)| c.get(m.id()).copied().unwrap_or(0))
                    .sum()
            })
            .unwrap_or(0)
    }

    fn hit(
        limits: &Limits,
        tier: Tier,
        state: &State,
        user: &str,
        day: &str,
        m: Metric,
        amount: u64,
    ) -> Option<LimitHit> {
        if m.feature().is_some_and(|f| !tier.allows(f)) {
            return Some(LimitHit::not_in_plan(m));
        }
        let daily = limits.daily(m);
        if daily > 0 {
            let used = Self::used_day(state, user, day, m);
            if used + amount > daily {
                return Some(LimitHit {
                    metric: m,
                    window: Window::Day,
                    limit: daily,
                    used,
                    resets_at: next_midnight(),
                    not_in_plan: false,
                });
            }
        }
        let monthly = limits.monthly(m);
        if monthly > 0 {
            let used = Self::used_month(state, user, day, m);
            if used + amount > monthly {
                return Some(LimitHit {
                    metric: m,
                    window: Window::Month,
                    limit: monthly,
                    used,
                    resets_at: next_month_start(),
                    not_in_plan: false,
                });
            }
        }
        None
    }

    /// Would `amount` more fit? Does not count anything.
    pub fn check(&self, user: &str, m: Metric, amount: u64) -> Result<(), LimitHit> {
        let (tier, limits) = self.resolve(user);
        if limits.is_unlimited(user) {
            return Ok(());
        }
        let state = self.lock();
        match Self::hit(&limits, tier, &state, &user.to_ascii_lowercase(), &day_key(), m, amount) {
            Some(h) => Err(h),
            None => Ok(()),
        }
    }

    /// Adjusts today's counter by a signed amount (used to reconcile an upfront character
    /// estimate against the provider's real token report). Never drives a counter below zero.
    pub fn record_delta(&self, user: &str, m: Metric, delta: i64) {
        if delta == 0 {
            return;
        }
        let day = day_key();
        let mut state = self.lock();
        let days = state.users.entry(user.to_ascii_lowercase()).or_default();
        let entry = days.entry(day).or_default().entry(m.id().to_string()).or_insert(0);
        *entry = entry.saturating_add_signed(delta);
        drop(state);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Counts `amount` unconditionally (the work already happened, e.g. tokens just generated).
    pub fn record(&self, user: &str, m: Metric, amount: u64) {
        if amount == 0 {
            return;
        }
        let day = day_key();
        let mut state = self.lock();
        let days = state.users.entry(user.to_ascii_lowercase()).or_default();
        *days.entry(day).or_default().entry(m.id().to_string()).or_insert(0) += amount;
        while days.len() > KEEP_DAYS {
            if let Some(oldest) = days.keys().next().cloned() {
                days.remove(&oldest);
            }
        }
        drop(state);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Checks and counts in one step, so two requests cannot both squeeze under the limit.
    pub fn consume(&self, user: &str, m: Metric, amount: u64) -> Result<(), LimitHit> {
        let (tier, limits) = self.resolve(user);
        let user = user.to_ascii_lowercase();
        let day = day_key();
        let mut state = self.lock();
        if !limits.is_unlimited(&user) {
            if let Some(h) = Self::hit(&limits, tier, &state, &user, &day, m, amount) {
                return Err(h);
            }
        }
        let days = state.users.entry(user).or_default();
        *days.entry(day).or_default().entry(m.id().to_string()).or_insert(0) += amount;
        drop(state);
        self.dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Today's count, for display and tests.
    pub fn used_today(&self, user: &str, m: Metric) -> u64 {
        Self::used_day(&self.lock(), &user.to_ascii_lowercase(), &day_key(), m)
    }

    /// This calendar month's count, for display and tests.
    pub fn used_this_month(&self, user: &str, m: Metric) -> u64 {
        Self::used_month(&self.lock(), &user.to_ascii_lowercase(), &day_key(), m)
    }

    /// Everything a client needs to show a person where they stand: the limits of their own plan,
    /// and only the meters their plan can use.
    pub fn snapshot(&self, user: &str) -> Value {
        let (tier, limits) = self.resolve(user);
        let unlimited = limits.is_unlimited(user);
        let key = user.to_ascii_lowercase();
        let day = day_key();
        let state = self.lock();
        let mut meters = Vec::new();
        for m in Metric::ALL {
            if m.feature().is_some_and(|f| !tier.allows(f)) {
                continue;
            }
            let used = Self::used_day(&state, &key, &day, m);
            let limit = limits.daily(m);
            meters.push(json!({
                "id": m.id(), "label": m.label(), "window": "day",
                "used": used,
                "limit": if unlimited || limit == 0 { Value::Null } else { json!(limit) },
                "resetsAt": next_midnight(),
            }));
            let monthly = limits.monthly(m);
            if monthly > 0 {
                meters.push(json!({
                    "id": format!("{}Month", m.id()), "label": format!("{} · month", m.label()),
                    "window": "month",
                    "used": Self::used_month(&state, &key, &day, m),
                    "limit": if unlimited { Value::Null } else { json!(monthly) },
                    "resetsAt": next_month_start(),
                }));
            }
        }
        json!({
            "unlimited": unlimited,
            "tier": tier.id(),
            "label": tier.label(),
            "meters": meters,
            "serverNow": chrono::Utc::now().timestamp(),
        })
    }

    /// Writes the counters if anything changed.
    pub fn flush(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) || self.path.as_os_str().is_empty() {
            return;
        }
        let json = {
            let state = self.lock();
            serde_json::to_vec(&*state).unwrap_or_default()
        };
        if let Err(e) = atomic_write(&self.path, &json) {
            eprintln!("usage: could not save {}: {e}", self.path.display());
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// Saves counters every few seconds for the life of the process.
    pub fn spawn_flusher(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            loop {
                tick.tick().await;
                let me2 = me.clone();
                let _ = tokio::task::spawn_blocking(move || me2.flush()).await;
            }
        });
    }
}

// ---- model metering ------------------------------------------------------------------------

/// Attached to a `ModelClient` so that every model call made for a person is counted against
/// that person, whichever part of Chalk makes it.
///
/// A meter counts under one [`Metric`], so traffic for different operations is accounted (and
/// limited) separately: chat and background work use `ModelTokens`, Build Pro uses
/// `BuildProModelTokens`. `weight` scales the estimated tokens, so a costlier model can count for
/// more of the quota (routing's `tokenWeight`).
#[derive(Clone)]
pub struct Meter {
    pub usage: Arc<UsageStore>,
    pub user: String,
    pub metric: Metric,
    pub weight: f64,
}

/// A rough token count: four characters per token, at least one for non-empty text.
pub fn estimate_tokens(chars: usize) -> u64 {
    if chars == 0 { 0 } else { (chars as u64).div_ceil(4).max(1) }
}

impl Meter {
    /// A meter on the general model quota (`ModelTokens`).
    pub fn new(usage: Arc<UsageStore>, user: &str) -> Meter {
        Meter::for_metric(usage, user, Metric::ModelTokens)
    }

    /// A meter that counts under `metric`.
    pub fn for_metric(usage: Arc<UsageStore>, user: &str, metric: Metric) -> Meter {
        Meter {
            usage,
            user: user.to_string(),
            metric,
            weight: 1.0,
        }
    }

    /// Scales what is counted. Values that are not positive finite numbers are ignored.
    pub fn weighted(mut self, weight: f64) -> Meter {
        if weight.is_finite() && weight > 0.0 {
            self.weight = weight.min(1_000.0);
        }
        self
    }

    fn counted(&self, chars: usize) -> u64 {
        let tokens = estimate_tokens(chars);
        if (self.weight - 1.0).abs() < f64::EPSILON {
            tokens
        } else {
            (tokens as f64 * self.weight).ceil() as u64
        }
    }

    /// Refuses a call when the person is already over their quota (or their plan does not
    /// include it), otherwise counts the prompt up front.
    pub fn begin(&self, prompt_chars: usize) -> Result<(), LimitHit> {
        self.usage
            .consume(&self.user, self.metric, self.counted(prompt_chars))
            .inspect_err(|hit| remember_refusal(&self.user, hit))
    }

    /// Counts what the model produced.
    pub fn finish(&self, output_chars: usize) {
        self.usage.record(&self.user, self.metric, self.counted(output_chars));
    }

    /// Reconciles against the provider's own token report. Call this *instead of*
    /// [`Meter::finish`] when the provider reported usage: the prompt estimate already
    /// counted by [`Meter::begin`] is replaced by the real prompt+completion numbers
    /// (prompt-cache hits at a quarter weight — they are billed at a fraction of full
    /// input), by recording the signed difference. A call cheaper than the estimate
    /// refunds the difference.
    pub fn reconcile(&self, prompt_chars: usize, usage: ProviderUsage) {
        let estimated = self.counted(prompt_chars);
        let cached = usage.cached_tokens.min(usage.prompt_tokens);
        let fresh = usage.prompt_tokens - cached;
        let weighted = |tokens: u64, weight: f64| -> u64 {
            if (weight - 1.0).abs() < f64::EPSILON {
                tokens
            } else {
                (tokens as f64 * weight).ceil() as u64
            }
        };
        let actual = weighted(fresh, self.weight)
            .saturating_add(weighted(cached, self.weight * 0.25))
            .saturating_add(weighted(usage.completion_tokens, self.weight));
        let delta = actual as i64 - estimated as i64;
        self.usage.record_delta(&self.user, self.metric, delta);
    }
}

/// Token counts a provider reported for one call (OpenAI-style `usage`). Kept provider-shaped
/// so `model.rs` can fill it without this module knowing about wire formats.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProviderUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Prompt tokens served from the provider's prefix cache, if it reports them separately.
    pub cached_tokens: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(daily_chat: u64) -> UsageStore {
        let mut limits = Limits::default();
        limits.daily.chat_messages = daily_chat;
        UsageStore::in_memory(limits)
    }

    #[test]
    fn consume_counts_then_refuses_at_the_limit() {
        let s = store(3);
        for _ in 0..3 {
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
        }
        let hit = s.consume("ada", Metric::ChatMessages, 1).unwrap_err();
        assert_eq!(hit.limit, 3);
        assert_eq!(hit.used, 3);
        assert_eq!(hit.window as u8, Window::Day as u8);
        assert!(hit.message().contains("chat messages"));
        assert!(hit.resets_at > chrono::Utc::now().timestamp());
        // A different person is unaffected.
        s.consume("grace", Metric::ChatMessages, 1).unwrap();
        // And the failed attempt was not counted.
        assert_eq!(s.used_today("ada", Metric::ChatMessages), 3);
    }

    #[test]
    fn the_owner_is_counted_but_never_refused() {
        let s = store(1);
        for _ in 0..50 {
            s.consume("trignomtry", Metric::ChatMessages, 1).unwrap();
        }
        assert_eq!(s.used_today("trignomtry", Metric::ChatMessages), 50);
        assert!(s.check("TrigNomtry", Metric::ChatMessages, 1000).is_ok());
        let snap = s.snapshot("trignomtry");
        assert_eq!(snap["unlimited"], true);
        assert!(snap["meters"][0]["limit"].is_null());
    }

    #[test]
    fn extra_unlimited_users_come_from_the_file_but_the_owner_cannot_be_removed() {
        let mut limits = Limits::default();
        limits.unlimited_users = vec!["family".into()];
        limits.daily.chat_messages = 1;
        let s = UsageStore::in_memory(limits);
        assert!(s.consume("family", Metric::ChatMessages, 5).is_ok());
        assert!(s.consume("stranger", Metric::ChatMessages, 5).is_err());
        assert!(s.consume("trignomtry", Metric::ChatMessages, 5).is_ok());
    }

    #[test]
    fn zero_turns_a_limit_off() {
        let s = store(0);
        for _ in 0..1000 {
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
        }
    }

    #[test]
    fn monthly_limits_sum_across_days() {
        let mut limits = Limits::default();
        limits.daily.model_tokens = 0;
        limits.monthly.model_tokens = 100;
        let s = UsageStore::in_memory(limits);
        s.consume("ada", Metric::ModelTokens, 60).unwrap();
        let hit = s.consume("ada", Metric::ModelTokens, 60).unwrap_err();
        assert_eq!(hit.window as u8, Window::Month as u8);
        assert!(hit.message().contains("this month"));
    }

    #[test]
    fn the_meter_counts_prompt_and_output() {
        let s = Arc::new(UsageStore::in_memory(Limits::default()));
        let meter = Meter::new(s.clone(), "ada");
        meter.begin(4000).unwrap();
        meter.finish(800);
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 1000 + 200);
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
    }

    #[test]
    fn reconcile_replaces_the_estimate_with_reported_tokens_and_discounts_cache() {
        let s = Arc::new(UsageStore::in_memory(Limits::default()));
        let meter = Meter::new(s.clone(), "ada");
        meter.begin(4000).unwrap(); // estimate: 1000
        // Provider says: 800 prompt (200 of them cached), 100 completion.
        // Actual = 600 fresh + 200*0.25 cached + 100 = 750, replacing estimate 1000 + 200.
        meter.reconcile(
            4000,
            ProviderUsage { prompt_tokens: 800, completion_tokens: 100, cached_tokens: 200 },
        );
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 750);
        // A call dearer than the estimate charges the difference.
        let meter2 = Meter::new(s.clone(), "ada");
        meter2.begin(400).unwrap(); // +100
        meter2.reconcile(
            400,
            ProviderUsage { prompt_tokens: 500, completion_tokens: 300, cached_tokens: 0 },
        );
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 750 + 800);
    }

    #[test]
    fn a_model_meter_refuses_once_the_quota_is_gone() {
        let mut limits = Limits::default();
        limits.daily.model_tokens = 100;
        let s = Arc::new(UsageStore::in_memory(limits));
        let meter = Meter::new(s, "ada");
        assert!(meter.begin(200).is_ok());
        let hit = meter.begin(4000).unwrap_err();
        assert_eq!(hit.metric, Metric::ModelTokens);
    }

    #[test]
    fn counters_survive_a_restart_and_limits_reload_from_the_file() {
        let dir = std::env::temp_dir().join(format!("chalk-usage-{}", crate::learner::new_id("t")));
        fs::create_dir_all(&dir).unwrap();
        let (usage_path, limits_path) = (dir.join("usage.json"), dir.join("limits.json"));
        {
            let s = UsageStore::open(&usage_path, Some(limits_path.clone())).unwrap();
            // The defaults were written so the owner can see every knob.
            let written: Limits = serde_json::from_str(&fs::read_to_string(&limits_path).unwrap()).unwrap();
            assert_eq!(written, Limits::default());
            s.consume("ada", Metric::ChatMessages, 7).unwrap();
            s.flush();
        }
        // Edit the file: only one field, everything else keeps its default.
        fs::write(&limits_path, r#"{ "daily": { "chatMessages": 8 } }"#).unwrap();
        let s = UsageStore::open(&usage_path, Some(limits_path.clone())).unwrap();
        assert_eq!(s.used_today("ada", Metric::ChatMessages), 7);
        assert_eq!(s.limits().daily.chat_messages, 8);
        assert_eq!(s.limits().daily.model_tokens, DailyLimits::default().model_tokens);
        s.consume("ada", Metric::ChatMessages, 1).unwrap();
        assert!(s.consume("ada", Metric::ChatMessages, 1).is_err());
        // A broken file keeps the previous limits instead of removing them.
        fs::write(&limits_path, "{ nope").unwrap();
        s.limits.invalidate();
        assert_eq!(s.limits().daily.chat_messages, 8);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_lists_every_meter_with_its_window() {
        let s = store(5);
        s.consume("ada", Metric::ChatMessages, 2).unwrap();
        let snap = s.snapshot("ada");
        assert_eq!(snap["unlimited"], false);
        let chat = snap["meters"].as_array().unwrap().iter().find(|m| m["id"] == "chatMessages").unwrap();
        assert_eq!(chat["used"], 2);
        assert_eq!(chat["limit"], 5);
        assert!(snap["meters"].as_array().unwrap().iter().any(|m| m["id"] == "modelTokensMonth"));
    }

    // ---- plans: tiers, overrides and the Pro-only metrics ---------------------------------

    struct FixedPlans(HashMap<String, (Tier, Option<Value>)>);

    impl PlanSource for FixedPlans {
        fn plan_of(&self, username: &str) -> (Tier, Option<Value>) {
            self.0.get(&username.to_ascii_lowercase()).cloned().unwrap_or((Tier::Free, None))
        }
    }

    fn with_plans(limits: Limits, plans: &[(&str, Tier, Option<Value>)]) -> Arc<UsageStore> {
        let s = Arc::new(UsageStore::in_memory(limits));
        s.attach_plans(Arc::new(FixedPlans(
            plans.iter().map(|(u, t, o)| (u.to_string(), (*t, o.clone()))).collect(),
        )));
        s
    }

    #[test]
    fn limits_resolve_per_tier_and_enforcement_uses_them() {
        let mut limits = Limits::default();
        limits.daily.chat_messages = 3;
        let s = with_plans(limits, &[("ada", Tier::Pro, None), ("bob", Tier::Free, None)]);
        assert_eq!(s.limits_for("bob").daily.chat_messages, 3);
        // The Pro overlay is the file's built-in Pro default (2,000), not the base value.
        assert_eq!(s.limits_for("ada").daily.chat_messages, 2_000);
        assert_eq!(s.limits_for("nobody").daily.chat_messages, 3);
        // Pro can go past what Free is allowed; Free is refused at its own cap.
        for _ in 0..10 {
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
        }
        for _ in 0..3 {
            s.consume("bob", Metric::ChatMessages, 1).unwrap();
        }
        let hit = s.consume("bob", Metric::ChatMessages, 1).unwrap_err();
        assert_eq!((hit.limit, hit.not_in_plan), (3, false));
        assert_eq!(hit.to_json()["code"], "usage_limit");
        // `check` agrees with `consume`.
        assert!(s.check("ada", Metric::ChatMessages, 1).is_ok());
        assert!(s.check("bob", Metric::ChatMessages, 1).is_err());
        // The compatible base accessor still describes Chalk's own (Free) limits.
        assert_eq!(s.limits().daily.chat_messages, 3);
    }

    #[test]
    fn a_persons_override_beats_the_tier_and_zero_or_null_work_as_documented() {
        let overrides = json!({ "daily": { "chatMessages": 7, "images": 0 } });
        let s = with_plans(
            Limits::default(),
            &[("ada", Tier::Pro, Some(overrides.clone())), ("bob", Tier::Pro, None)],
        );
        assert_eq!(s.limits_for("ada").daily.chat_messages, 7);
        assert_eq!(s.limits_for("bob").daily.chat_messages, 2_000);
        for _ in 0..7 {
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
        }
        assert!(s.consume("ada", Metric::ChatMessages, 1).is_err());
        // 0 turns a limit off (here, for photos); everything else stays at the Pro value.
        assert_eq!(s.limits_for("ada").daily.images, 0);
        s.consume("ada", Metric::Images, 100_000).unwrap();
        assert_eq!(s.limits_for("ada").daily.web_requests, 3_000);
        // Overrides never apply to someone who is not on a paid tier.
        let free = with_plans(Limits::default(), &[("cy", Tier::Free, Some(overrides))]);
        assert_eq!(free.limits_for("cy").daily.chat_messages, 400);

        // In the file: 0 is off for Pro, and null inherits the base instead of the Pro default.
        let mut file = Limits::default();
        file.daily.images = 11;
        file.tiers.get_mut("pro").unwrap()["daily"]["chatMessages"] = json!(0);
        file.tiers.get_mut("pro").unwrap()["daily"]["images"] = Value::Null;
        let s = with_plans(file, &[("ada", Tier::Pro, None)]);
        assert_eq!(s.limits_for("ada").daily.chat_messages, 0);
        assert_eq!(s.limits_for("ada").daily.images, 11);
        for _ in 0..5_000 {
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
        }
    }

    #[test]
    fn the_owner_is_pro_and_unlimited_without_any_plan_source() {
        let s = store(1);
        assert_eq!(s.tier_of("trignomtry"), Tier::Pro);
        assert_eq!(s.tier_of("ada"), Tier::Free);
        assert_eq!(s.limits_for("TrigNomtry").daily.chat_messages, 2_000);
        // Pro-only metrics are open to the owner and never refused.
        for _ in 0..1_000 {
            s.consume("trignomtry", Metric::BuildProTasks, 1).unwrap();
        }
        let snap = s.snapshot("trignomtry");
        assert_eq!(snap["unlimited"], true);
        assert_eq!(snap["tier"], "pro");
        assert!(snap["meters"].as_array().unwrap().iter().any(|m| m["id"] == "buildProTasks"));
    }

    #[test]
    fn pro_only_metrics_are_refused_to_free_whatever_the_numbers_say() {
        let s = with_plans(Limits::default(), &[("ada", Tier::Pro, None)]);
        // Free's Build Pro numbers are 0, which for these metrics means "not included".
        let hit = s.consume("bob", Metric::BuildProTasks, 1).unwrap_err();
        assert!(hit.not_in_plan);
        let body = hit.to_json();
        assert_eq!(body["code"], "pro_required");
        assert_eq!(body["feature"], "buildPro");
        assert!(hit.message().contains("invite-only"));
        assert!(s.check("bob", Metric::BuildProModelTokens, 1).is_err());
        assert_eq!(s.used_today("bob", Metric::BuildProTasks), 0);
        // Even a file that "unlimits" it for Free (all zeros) cannot open the door.
        let mut open = Limits::default();
        open.daily.build_pro_tasks = 1_000_000;
        let s2 = with_plans(open, &[]);
        assert!(s2.consume("bob", Metric::BuildProTasks, 1).is_err());
        // Pro gets the quota, and meets it.
        for _ in 0..100 {
            s.consume("ada", Metric::BuildProTasks, 1).unwrap();
        }
        let hit = s.consume("ada", Metric::BuildProTasks, 1).unwrap_err();
        assert_eq!((hit.limit, hit.not_in_plan), (100, false));
    }

    #[test]
    fn the_new_metrics_are_counted_and_limited_independently() {
        let s = with_plans(Limits::default(), &[("ada", Tier::Pro, Some(json!({ "daily": { "buildProCommands": 4 } })))]);
        s.consume("ada", Metric::MemoryOps, 5).unwrap();
        s.consume("ada", Metric::BuildProMinutes, 90).unwrap();
        for _ in 0..4 {
            s.consume("ada", Metric::BuildProCommands, 1).unwrap();
        }
        assert!(s.consume("ada", Metric::BuildProCommands, 1).is_err());
        // Hitting one limit leaves the others usable and does not touch the general quotas.
        s.consume("ada", Metric::BuildProMinutes, 1).unwrap();
        assert_eq!(s.used_today("ada", Metric::MemoryOps), 5);
        assert_eq!(s.used_today("ada", Metric::BuildProMinutes), 91);
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 0);
        assert_eq!(s.used_today("ada", Metric::ChatMessages), 0);
        // Free has its own memory budget, finite and much smaller than Pro's.
        let free_ops = s.limits_for("bob").daily.memory_ops;
        assert!(free_ops > 0 && free_ops < s.limits_for("ada").daily.memory_ops);
        // Build Pro model tokens are limited monthly too.
        let mut limits = Limits::default();
        limits.tiers.get_mut("pro").unwrap()["daily"]["buildProModelTokens"] = json!(0);
        limits.tiers.get_mut("pro").unwrap()["monthly"]["buildProModelTokens"] = json!(100);
        let s = with_plans(limits, &[("ada", Tier::Pro, None)]);
        s.consume("ada", Metric::BuildProModelTokens, 60).unwrap();
        let hit = s.consume("ada", Metric::BuildProModelTokens, 60).unwrap_err();
        assert_eq!(hit.window as u8, Window::Month as u8);
        assert_eq!(s.used_this_month("ada", Metric::BuildProModelTokens), 60);
    }

    #[test]
    fn a_meter_counts_under_its_own_metric_with_its_weight() {
        let s = with_plans(Limits::default(), &[("ada", Tier::Pro, None)]);
        let chat = Meter::new(s.clone(), "ada");
        let build = Meter::for_metric(s.clone(), "ada", Metric::BuildProModelTokens);
        chat.begin(4000).unwrap();
        build.begin(4000).unwrap();
        build.finish(800);
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 1000);
        assert_eq!(s.used_today("ada", Metric::BuildProModelTokens), 1000 + 200);
        // A weight multiplies what is counted; nonsense weights are ignored.
        let heavy = Meter::new(s.clone(), "ada").weighted(2.5);
        heavy.begin(4000).unwrap();
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 1000 + 2500);
        assert_eq!(Meter::new(s.clone(), "ada").weighted(-3.0).weight, 1.0);
        assert_eq!(Meter::new(s.clone(), "ada").weighted(f64::NAN).weight, 1.0);
        // A Free person's Build Pro meter is refused (their plan lacks the feature).
        let free = Meter::for_metric(s.clone(), "bob", Metric::BuildProModelTokens);
        assert!(free.begin(4).unwrap_err().not_in_plan);
        assert_eq!(s.used_today("bob", Metric::BuildProModelTokens), 0);
    }

    #[test]
    fn a_meter_refusal_can_be_put_back_on_the_chat_stream_error() {
        let mut limits = Limits::default();
        limits.daily.model_tokens = 10;
        let s = Arc::new(UsageStore::in_memory(limits));
        let user = format!("limited_{}", crate::learner::new_id("u"));
        let meter = Meter::new(s, &user);
        let hit = meter.begin(4000).unwrap_err();
        let mut event = json!({ "type": "error", "error": hit.message() });
        annotate_error(&user, &mut event);
        assert_eq!(event["code"], "usage_limit");
        assert_eq!(event["metric"], "modelTokens");
        assert_eq!(event["limit"], 10);
        assert!(event["resetsAt"].as_i64().unwrap() > chrono::Utc::now().timestamp());
        assert_eq!(event["error"], hit.message().as_str());
        // Someone else's identical sentence, or any other error, is left alone.
        let mut other = json!({ "type": "error", "error": hit.message() });
        annotate_error("somebody_else", &mut other);
        assert!(other.get("code").is_none());
        let mut plain = json!({ "type": "error", "error": "The model fell over." });
        annotate_error(&user, &mut plain);
        assert!(plain.get("code").is_none());
    }

    #[test]
    fn snapshot_shows_only_the_meters_the_plan_can_use() {
        let s = with_plans(Limits::default(), &[("ada", Tier::Pro, None)]);
        let ids = |user: &str| -> Vec<String> {
            s.snapshot(user)["meters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap().to_string())
                .collect()
        };
        let free = ids("bob");
        assert!(free.contains(&"memoryOps".to_string()));
        assert!(free.contains(&"chatMessages".to_string()));
        assert!(!free.iter().any(|id| id.starts_with("buildPro")), "{free:?}");
        let pro = ids("ada");
        for id in ["buildProTasks", "buildProMinutes", "buildProCommands", "buildProModelTokens", "buildProModelTokensMonth"] {
            assert!(pro.contains(&id.to_string()), "{id} missing from {pro:?}");
        }
        let snap = s.snapshot("ada");
        assert_eq!((snap["tier"].as_str(), snap["label"].as_str()), (Some("pro"), Some("Chalk Pro")));
        let chat = snap["meters"].as_array().unwrap().iter().find(|m| m["id"] == "chatMessages").unwrap();
        assert_eq!(chat["limit"], 2_000);
        assert_eq!(s.snapshot("bob")["label"], "Chalk");
    }

    #[test]
    fn tier_overlays_merge_field_by_field_and_bad_overlays_are_rejected() {
        // Editing one Pro value keeps every other built-in Pro default; null inherits the base.
        let set = LimitsSet::parse(r#"{ "daily": { "images": 9 }, "tiers": { "pro": { "daily": { "chatMessages": 5, "webRequests": null } } } }"#)
            .unwrap();
        let pro = set.for_tier(Tier::Pro);
        assert_eq!(pro.daily.chat_messages, 5);
        assert_eq!(pro.daily.model_tokens, 12_500_000);
        assert_eq!(pro.daily.web_requests, DailyLimits::default().web_requests);
        assert_eq!(pro.daily.images, 400);
        assert_eq!(set.for_tier(Tier::Free).daily.images, 9);
        assert_eq!(set.for_tier(Tier::Free).daily.chat_messages, 400);
        // A file with no `tiers` at all still gets the built-in Pro defaults.
        let plain = LimitsSet::parse(r#"{ "daily": { "chatMessages": 10 } }"#).unwrap();
        assert_eq!(plain.for_tier(Tier::Pro).daily.chat_messages, 2_000);
        // Overlays cannot reach outside the four limit sections: nobody becomes unlimited.
        let sneaky = LimitsSet::parse(r#"{ "tiers": { "pro": { "unlimitedUsers": ["ada"], "daily": { "chatMessages": 5 } } } }"#).unwrap();
        assert!(!sneaky.for_tier(Tier::Pro).is_unlimited("ada"));
        // A wrongly-typed overlay makes the file unusable (the previous limits are kept).
        assert!(LimitsSet::parse(r#"{ "tiers": { "pro": { "daily": { "chatMessages": "lots" } } } }"#).is_err());
        assert!(LimitsSet::parse(r#"{ "tiers": { "pro": 5 } }"#).is_err());
    }

    #[test]
    fn overrides_are_validated() {
        let ok = validate_overrides(&json!({ "daily": { "chatMessages": 5, "images": null }, "caps": {} })).unwrap();
        assert_eq!(ok, json!({ "daily": { "chatMessages": 5 } }));
        for bad in [
            json!("lots"),
            json!({ "nope": { "chatMessages": 5 } }),
            json!({ "daily": { "nope": 5 } }),
            json!({ "daily": { "chatMessages": -1 } }),
            json!({ "daily": { "chatMessages": 1.5 } }),
            json!({ "daily": { "chatMessages": "5" } }),
            json!({ "daily": { "chatMessages": 10_000_000_000_000u64 } }),
            json!({ "daily": 5 }),
            json!({ "unlimitedUsers": ["ada"] }),
            json!({ "tiers": { "pro": {} } }),
        ] {
            assert!(validate_overrides(&bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn the_limits_file_round_trips_with_tiers_and_tier_edits_are_hot_reloaded() {
        let dir = std::env::temp_dir().join(format!("chalk-usage-tiers-{}", crate::learner::new_id("t")));
        fs::create_dir_all(&dir).unwrap();
        let limits_path = dir.join("limits.json");
        let s = UsageStore::open(dir.join("usage.json"), Some(limits_path.clone())).unwrap();
        // The file was written with every default, including the whole Pro overlay and the new
        // metrics, and reading it back gives exactly the defaults.
        let text = fs::read_to_string(&limits_path).unwrap();
        let written: Limits = serde_json::from_str(&text).unwrap();
        assert_eq!(written, Limits::default());
        let raw: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(raw["tiers"]["pro"]["daily"]["chatMessages"], 2_000);
        assert_eq!(raw["tiers"]["pro"]["daily"]["buildProTasks"], 100);
        assert_eq!(raw["tiers"]["pro"]["monthly"]["buildProModelTokens"], 500_000_000u64);
        assert_eq!(raw["daily"]["memoryOps"], 300);
        assert_eq!(raw["daily"]["buildProTasks"], 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&limits_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "limits.json is private");
        }
        assert_eq!(s.limits().tiers, Limits::default().tiers);

        // Editing only the Pro overlay changes Pro and leaves Free alone, after a reload.
        s.attach_plans(Arc::new(FixedPlans(HashMap::from([("ada".to_string(), (Tier::Pro, None))]))));
        assert_eq!(s.limits_for("ada").daily.chat_messages, 2_000);
        fs::write(&limits_path, r#"{ "tiers": { "pro": { "daily": { "chatMessages": 9 } } } }"#).unwrap();
        s.limits.invalidate();
        assert_eq!(s.limits_for("ada").daily.chat_messages, 9);
        assert_eq!(s.limits_for("bob").daily.chat_messages, 400);
        // A broken edit keeps what was there.
        fs::write(&limits_path, r#"{ "tiers": { "pro": { "daily": { "chatMessages": "x" } } } }"#).unwrap();
        s.limits.invalidate();
        assert_eq!(s.limits_for("ada").daily.chat_messages, 9);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_limits_file_from_an_older_chalk_gains_the_new_defaults_and_keeps_its_own_values() {
        let dir = std::env::temp_dir().join(format!("chalk-usage-upgrade-{}", crate::learner::new_id("t")));
        fs::create_dir_all(&dir).unwrap();
        let limits_path = dir.join("limits.json");
        // What an earlier version wrote (no tiers, no memoryOps, no Build Pro), with one edit.
        let old = r#"{ "unlimitedUsers": ["family"], "daily": { "chatMessages": 123, "modelTokens": 2500000 }, "monthly": { "modelTokens": 1 } }"#;
        fs::write(&limits_path, old).unwrap();
        let s = UsageStore::open(dir.join("usage.json"), Some(limits_path.clone())).unwrap();
        // The file now shows every knob, including the Pro overlay ...
        let raw: Value = serde_json::from_str(&fs::read_to_string(&limits_path).unwrap()).unwrap();
        assert_eq!(raw["tiers"]["pro"]["daily"]["chatMessages"], 2_000);
        assert_eq!(raw["daily"]["memoryOps"], 300);
        assert_eq!(raw["daily"]["buildProTasks"], 0);
        // ... and nothing the owner had set was changed.
        assert_eq!(raw["unlimitedUsers"], json!(["family"]));
        assert_eq!(raw["daily"]["chatMessages"], 123);
        assert_eq!(raw["monthly"]["modelTokens"], 1);
        assert_eq!(s.limits().daily.chat_messages, 123);
        assert!(s.limits().is_unlimited("family"));
        // An unusable file is left alone rather than rewritten.
        let broken = dir.join("broken.json");
        fs::write(&broken, "{ nope").unwrap();
        let _ = UsageStore::open(dir.join("usage2.json"), Some(broken.clone())).unwrap();
        assert_eq!(fs::read_to_string(&broken).unwrap(), "{ nope");
        let _ = fs::remove_dir_all(&dir);
    }
}
