//! Usage accounting and limits.
//!
//! One place decides how much each person may use, and one place counts it. Every Chalk client
//! (web, iPhone, Mac) talks to the same server, so counting here means all three share one
//! quota by construction: nothing in a client counts anything.
//!
//! * **Limits live in a file**, `data/limits.json` (override with `CHALK_LIMITS`), re-read within
//!   a few seconds of being edited. A missing field uses the built-in default; `0` turns a
//!   limit off. Nothing about limits is compiled into a client.
//! * **The owner is never limited.** `trignomtry` (and any `unlimitedUsers` you add) is counted
//!   but never refused. The built-in owner cannot be removed from the exemption by the file.
//! * **Model use is metered at the model client**, not at each call site, so chat, heartbeats,
//!   follow-ups, Today, the browser sub-agent, summaries and Chalk Build AI calls are all counted
//!   the same way and cannot be forgotten by a future feature.
//!
//! The defaults are deliberately generous: the point is to stop runaway loops and abuse, not to
//! make anyone count their messages.

use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Accounts that are never limited, regardless of the limits file.
pub const OWNER_USERS: &[&str] = &["trignomtry"];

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
        }
    }
}

/// Per-calendar-month quotas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct MonthlyLimits {
    pub model_tokens: u64,
}

impl Default for MonthlyLimits {
    fn default() -> Self {
        MonthlyLimits {
            model_tokens: 50_000_000,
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
    /// Scheduled runs per application.
    pub build_schedules_per_app: u64,
    /// Notifications one application may send per day.
    pub build_notifications_per_app_per_day: u64,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            active_followups: 200,
            build_apps: 100,
            build_pending_proposals: 10,
            build_storage_bytes_per_app: 5 * 1024 * 1024,
            build_storage_bytes_total: 64 * 1024 * 1024,
            build_schedules_per_app: 10,
            build_notifications_per_app_per_day: 12,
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
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    /// Extra accounts that are never limited. The built-in owner is always exempt.
    pub unlimited_users: Vec<String>,
    pub daily: DailyLimits,
    pub monthly: MonthlyLimits,
    pub caps: Caps,
    pub build: BuildResources,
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Day,
    Month,
}

impl Metric {
    pub const ALL: [Metric; 9] = [
        Metric::ChatMessages,
        Metric::ModelTokens,
        Metric::WebRequests,
        Metric::BrowserTasks,
        Metric::Images,
        Metric::BuildGenerations,
        Metric::BuildCompiles,
        Metric::BuildRuns,
        Metric::BuildAiCalls,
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
        }
    }

    pub fn monthly(&self, m: Metric) -> u64 {
        match m {
            Metric::ModelTokens => self.monthly.model_tokens,
            _ => 0,
        }
    }

    pub fn is_unlimited(&self, user: &str) -> bool {
        let user = user.to_ascii_lowercase();
        OWNER_USERS.iter().any(|u| *u == user)
            || self.unlimited_users.iter().any(|u| u.to_ascii_lowercase() == user)
    }
}

// ---- errors ------------------------------------------------------------------------------

/// A limit that was reached.
#[derive(Clone, Debug)]
pub struct LimitHit {
    pub metric: Metric,
    pub window: Window,
    pub limit: u64,
    pub used: u64,
    /// Unix time when the window resets.
    pub resets_at: i64,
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
    pub fn message(&self) -> String {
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

struct LimitsFile {
    path: Option<PathBuf>,
    loaded: Limits,
    mtime: Option<SystemTime>,
    /// When the file was last looked at. `None` forces the first read.
    checked: Option<Instant>,
}

pub struct UsageStore {
    path: PathBuf,
    state: Mutex<State>,
    dirty: AtomicBool,
    limits: Mutex<LimitsFile>,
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
        let file = LimitsFile {
            path: limits_path,
            loaded: Limits::default(),
            mtime: None,
            checked: None,
        };
        if let Some(p) = &file.path {
            if !p.exists() {
                if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = fs::write(p, serde_json::to_vec_pretty(&Limits::default()).unwrap_or_default());
            }
        }
        let store = UsageStore {
            path,
            state: Mutex::new(state),
            dirty: AtomicBool::new(false),
            limits: Mutex::new(file),
        };
        let _ = store.limits();
        Ok(store)
    }

    /// A store with the default limits and no files. For tests.
    pub fn in_memory(limits: Limits) -> Self {
        UsageStore {
            path: PathBuf::new(),
            state: Mutex::new(State::default()),
            dirty: AtomicBool::new(false),
            limits: Mutex::new(LimitsFile {
                path: None,
                loaded: limits,
                mtime: None,
                checked: Some(Instant::now()),
            }),
        }
    }

    /// The current limits, re-read from disk when the file changed.
    pub fn limits(&self) -> Limits {
        let mut f = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        if f.checked.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return f.loaded.clone();
        }
        f.checked = Some(Instant::now());
        if let Some(path) = f.path.clone() {
            let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
            if mtime != f.mtime {
                match fs::read_to_string(&path).map(|t| serde_json::from_str::<Limits>(&t)) {
                    Ok(Ok(limits)) => {
                        if f.mtime.is_some() {
                            println!("usage: reloaded {}", path.display());
                        }
                        f.loaded = limits;
                    }
                    Ok(Err(e)) => eprintln!("usage: {} is not valid ({e}); keeping the previous limits", path.display()),
                    Err(e) => eprintln!("usage: could not read {}: {e}", path.display()),
                }
                f.mtime = mtime;
            }
        }
        f.loaded.clone()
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
        state: &State,
        user: &str,
        day: &str,
        m: Metric,
        amount: u64,
    ) -> Option<LimitHit> {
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
                });
            }
        }
        None
    }

    /// Would `amount` more fit? Does not count anything.
    pub fn check(&self, user: &str, m: Metric, amount: u64) -> Result<(), LimitHit> {
        let limits = self.limits();
        if limits.is_unlimited(user) {
            return Ok(());
        }
        let state = self.lock();
        match Self::hit(&limits, &state, &user.to_ascii_lowercase(), &day_key(), m, amount) {
            Some(h) => Err(h),
            None => Ok(()),
        }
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
        let limits = self.limits();
        let user = user.to_ascii_lowercase();
        let day = day_key();
        let mut state = self.lock();
        if !limits.is_unlimited(&user) {
            if let Some(h) = Self::hit(&limits, &state, &user, &day, m, amount) {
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

    /// Everything a client needs to show a person where they stand.
    pub fn snapshot(&self, user: &str) -> Value {
        let limits = self.limits();
        let unlimited = limits.is_unlimited(user);
        let key = user.to_ascii_lowercase();
        let day = day_key();
        let state = self.lock();
        let mut meters = Vec::new();
        for m in Metric::ALL {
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
        json!({ "unlimited": unlimited, "meters": meters, "serverNow": chrono::Utc::now().timestamp() })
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

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

// ---- model metering ------------------------------------------------------------------------

/// Attached to a `ModelClient` so that every model call made for a person is counted against
/// that person, whichever part of Chalk makes it.
#[derive(Clone)]
pub struct Meter {
    pub usage: Arc<UsageStore>,
    pub user: String,
}

/// A rough token count: four characters per token, at least one for non-empty text.
pub fn estimate_tokens(chars: usize) -> u64 {
    if chars == 0 { 0 } else { (chars as u64).div_ceil(4).max(1) }
}

impl Meter {
    /// Refuses a call when the person is already over their model quota, otherwise counts the
    /// prompt up front.
    pub fn begin(&self, prompt_chars: usize) -> Result<(), LimitHit> {
        self.usage
            .consume(&self.user, Metric::ModelTokens, estimate_tokens(prompt_chars))
    }

    /// Counts what the model produced.
    pub fn finish(&self, output_chars: usize) {
        self.usage
            .record(&self.user, Metric::ModelTokens, estimate_tokens(output_chars));
    }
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
        let meter = Meter {
            usage: s.clone(),
            user: "ada".into(),
        };
        meter.begin(4000).unwrap();
        meter.finish(800);
        assert_eq!(s.used_today("ada", Metric::ModelTokens), 1000 + 200);
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
    }

    #[test]
    fn a_model_meter_refuses_once_the_quota_is_gone() {
        let mut limits = Limits::default();
        limits.daily.model_tokens = 100;
        let s = Arc::new(UsageStore::in_memory(limits));
        let meter = Meter {
            usage: s,
            user: "ada".into(),
        };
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
        {
            let mut f = s.limits.lock().unwrap();
            f.checked = None;
            f.mtime = None;
        }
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
}
