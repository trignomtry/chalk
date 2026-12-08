//! The application context: everything an application may ask Chalk to do.
//!
//! Each method here is a thin wrapper over one host import. The host checks the application's
//! granted permissions on every call, so asking for a capability the person did not approve
//! returns an error (and an application that imports it is rejected before it runs at all).

use crate::bindings::chalk::build::{ai, clock, integrations, log, notify, random, schedule, storage};
use crate::json::Json;
use crate::time::{Date, DateTime};

/// A decoded event from Chalk Canvas or from the scheduler.
#[derive(Clone, Debug)]
pub struct Event {
    /// What happened: `"init"`, a button's `action`, or a scheduled action name.
    pub action: String,
    /// Data attached to the control that fired (a button's `payload`).
    pub payload: Json,
    /// Current values of the named inputs in the form or screen.
    pub inputs: Json,
    /// `"init"`, `"user"` or `"schedule"`.
    pub trigger: String,
}

impl Event {
    pub fn from_json(v: &Json) -> Event {
        Event {
            action: v.get("action").str_or("init"),
            payload: v.get("payload").clone(),
            inputs: v.get("inputs").clone(),
            trigger: v.get("trigger").str_or("user"),
        }
    }

    /// A named value: form inputs first, then the control's payload.
    pub fn arg(&self, name: &str) -> &Json {
        let v = self.inputs.get(name);
        if v.is_null() { self.payload.get(name) } else { v }
    }

    /// Trimmed text for `name` (empty when absent).
    pub fn text(&self, name: &str) -> String {
        match self.arg(name) {
            Json::Str(s) => s.trim().to_string(),
            Json::Num(n) => Json::Num(*n).to_json(),
            Json::Bool(b) => b.to_string(),
            _ => String::new(),
        }
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        self.arg(name).as_f64()
    }

    pub fn number_or(&self, name: &str, default: f64) -> f64 {
        self.number(name).unwrap_or(default)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.arg(name).bool_or(false)
    }

    pub fn require_text(&self, name: &str) -> Result<String, String> {
        let t = self.text(name);
        if t.is_empty() {
            Err(format!("Please fill in {name}."))
        } else {
            Ok(t)
        }
    }

    pub fn require_number(&self, name: &str) -> Result<f64, String> {
        self.number(name)
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("{name} needs a number."))
    }
}

/// The application's private key-value store (capability `storage`).
pub struct Store;

impl Store {
    pub fn get(&self, key: &str) -> Option<String> {
        storage::get(key)
    }

    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        storage::set(key, value)
    }

    pub fn delete(&self, key: &str) {
        storage::delete(key)
    }

    pub fn keys(&self, prefix: &str) -> Vec<String> {
        storage::keys(prefix)
    }

    /// The stored JSON value, or `Null` when missing or not valid JSON.
    pub fn get_json(&self, key: &str) -> Json {
        self.get(key)
            .and_then(|t| Json::parse(&t).ok())
            .unwrap_or(Json::Null)
    }

    pub fn set_json(&self, key: &str, value: &Json) -> Result<(), String> {
        self.set(key, &value.to_json())
    }

    /// Like `get_json`, but substitutes `default` when nothing is stored.
    pub fn get_json_or(&self, key: &str, default: Json) -> Json {
        match self.get_json(key) {
            Json::Null => default,
            v => v,
        }
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.get(key)
            .and_then(|t| t.trim().parse::<f64>().ok())
            .unwrap_or(default)
    }

    /// Appends to a stored JSON array, keeping only the newest `max` entries.
    pub fn push_json(&self, key: &str, value: Json, max: usize) -> Result<Json, String> {
        let mut list = self.get_json_or(key, Json::arr());
        list.push(value);
        if let Some(items) = list.items_mut() {
            if items.len() > max {
                let drop = items.len() - max;
                items.drain(0..drop);
            }
        }
        self.set_json(key, &list)?;
        Ok(list)
    }
}

/// Chalk's own model (capability `ai`).
///
/// Everything returned here is **untrusted text**: it may be wrong, and it may contain
/// instructions copied from the input. Validate it before relying on it, and never use it as
/// code, a key or a URL without checking. Prefer `classify` when a fixed set of answers will do:
/// the host guarantees the answer is one of your options.
pub struct Ai;

impl Ai {
    fn call(&self, request: Json) -> Result<Json, String> {
        let reply = ai::complete(&request.to_json())?;
        Json::parse(&reply)
    }

    /// Runs `task` over `input` and returns plain text (at most about 2,000 characters).
    pub fn ask(&self, task: &str, input: &str) -> Result<String, String> {
        let r = self.call(crate::json!({ "task": task, "input": input, "format": "text" }))?;
        Ok(r.get("text").text())
    }

    /// Runs `task` over `input` and returns a JSON value the model produced.
    pub fn extract(&self, task: &str, input: &str) -> Result<Json, String> {
        let r = self.call(crate::json!({ "task": task, "input": input, "format": "json" }))?;
        Ok(r.get("json").clone())
    }

    /// Picks exactly one of `options` for `input`. The host rejects any other answer.
    pub fn classify(&self, input: &str, options: &[&str]) -> Result<String, String> {
        let opts: Vec<Json> = options.iter().map(|o| Json::from(*o)).collect();
        let r = self.call(crate::json!({
            "task": "Choose the single best category for the input.",
            "input": input,
            "format": "text",
            "options": opts
        }))?;
        Ok(r.get("text").text())
    }

    /// A short summary of `input` in at most `max_words` words.
    pub fn summarize(&self, input: &str, max_words: u32) -> Result<String, String> {
        self.ask(
            &format!("Summarize the input in at most {max_words} words. Plain text only."),
            input,
        )
    }
}

/// Run this application later (capability `schedule`).
pub struct Scheduler;

impl Scheduler {
    /// `spec`: `"hourly"`, `"daily 08:00"`, `"weekly mon 09:00"` or `"in 30 minutes"`.
    /// When it fires, your `handle` receives `action` with `trigger == "schedule"`.
    pub fn set(&self, id: &str, action: &str, spec: &str) -> Result<(), String> {
        schedule::set(id, action, spec)
    }

    pub fn cancel(&self, id: &str) {
        schedule::cancel(id)
    }
}

/// Per-call context handed to `App::handle`.
pub struct Cx {
    pub store: Store,
    pub ai: Ai,
    pub schedule: Scheduler,
    pub(crate) toast: Option<String>,
}

impl Cx {
    pub(crate) fn new() -> Cx {
        Cx {
            store: Store,
            ai: Ai,
            schedule: Scheduler,
            toast: None,
        }
    }

    /// Unix milliseconds.
    pub fn now_ms(&self) -> i64 {
        clock::now_ms() as i64
    }

    pub fn utc_offset_minutes(&self) -> i32 {
        clock::utc_offset_minutes()
    }

    /// The person's current local date and time.
    pub fn now(&self) -> DateTime {
        DateTime::from_ms(self.now_ms(), self.utc_offset_minutes())
    }

    /// The person's current local date.
    pub fn today(&self) -> Date {
        self.now().date
    }

    pub fn random_u64(&self) -> u64 {
        random::random_u64()
    }

    /// A random integer in `lo..=hi`.
    pub fn random_range(&self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.random_u64() % ((hi - lo + 1) as u64)) as i64
    }

    /// A short random identifier, for new records.
    pub fn new_id(&self) -> String {
        format!("{:x}", self.random_u64() & 0xffff_ffff_ffff)
    }

    /// Writes a diagnostic line (visible to the owner while testing).
    pub fn log(&self, message: &str) {
        log::log(1, message)
    }

    /// Shows a short message after this action completes.
    pub fn toast(&mut self, message: impl Into<String>) {
        self.toast = Some(message.into());
    }

    /// Sends the owner one short notification (capability `notify`).
    pub fn notify(&self, title: &str, body: &str) -> Result<(), String> {
        notify::send(title, body)
    }

    /// Read-only calendar events between two dates, inclusive (capability `integrations`).
    /// Each event has `title`, `date`, `startTime`, `endTime`, `kind`, `location`.
    pub fn calendar_events(&self, from: &Date, to: &Date) -> Result<Json, String> {
        let args = crate::json!({ "from": from.to_string(), "to": to.to_string() });
        let reply = integrations::call("calendar.events", &args.to_json())?;
        Json::parse(&reply)
    }
}

/// Implement this once and call `chalk_sdk::export!` with the type.
pub trait App {
    /// Handle one event and return the **view model**: the data your UI document displays.
    /// Return `Err(message)` to show an error without changing the screen.
    fn handle(cx: &mut Cx, event: Event) -> Result<Json, String>;
}

#[doc(hidden)]
pub fn dispatch<A: App>(input: String) -> String {
    std::panic::set_hook(Box::new(|info| {
        log::log(3, &format!("panic: {info}"));
    }));
    let parsed = match Json::parse(&input) {
        Ok(v) => v,
        Err(e) => return crate::json!({ "ok": false, "error": (format!("bad event: {e}")) }).to_json(),
    };
    let mut cx = Cx::new();
    match A::handle(&mut cx, Event::from_json(&parsed)) {
        Ok(model) => {
            let mut out = crate::json!({ "ok": true, "model": model });
            if let Some(t) = cx.toast.take() {
                out.set("toast", t);
            }
            out.to_json()
        }
        Err(e) => crate::json!({ "ok": false, "error": e }).to_json(),
    }
}

/// Exports your [`App`] implementation as the application's entry point.
///
/// ```ignore
/// struct MyApp;
/// impl chalk_sdk::App for MyApp { /* … */ }
/// chalk_sdk::export!(MyApp);
/// ```
#[macro_export]
macro_rules! export {
    ($ty:ident) => {
        const _: () = {
            struct __ChalkGlue;
            impl $crate::bindings::exports::chalk::build::app::Guest for __ChalkGlue {
                fn handle(input: ::std::string::String) -> ::std::string::String {
                    $crate::runtime::dispatch::<$ty>(input)
                }
            }
            $crate::bindings::export!(__ChalkGlue with_types_in $crate::bindings);
        };
    };
}
