//! The application context: everything an application may ask Chalk to do.
//!
//! Each method here is a thin wrapper over one host import. The host checks the application's
//! granted permissions on every call, so asking for a capability the person did not approve
//! returns an error (and an application that imports it is rejected before it runs at all).
//!
//! Two kinds of program use it, with the same entry point and the same `Cx`:
//! an [`App`] (a Bit with a screen, `export!`) and a [`Tool`] (called by Chalk, JSON in and JSON
//! out, `export_tool!`). They differ in which capabilities the build accepts: apps may use
//! `notify` and `schedule` but never the network; tools may use `http` but never `notify` or
//! `schedule`.

use crate::bindings::chalk::build::{ai, clock, files, integrations, log, notify, random, schedule, storage};
use crate::http::Http;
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

/// Files the person attached to this app's screen (capability `files`).
///
/// Files are identified by opaque ids that arrive through the UI document, never by their
/// contents: a Canvas event only ever carries ids and metadata. `list` and `info` return JSON
/// metadata (`id`, `name`, `size`, `type`, `createdAt`); `read_text` returns UTF-8 text and
/// `read_base64` returns base64 for small binary files.
pub struct Files;

impl Files {
    /// Every file currently attached to this app, as a JSON array of metadata objects.
    pub fn list(&self) -> Result<Json, String> {
        let reply = files::attached()?;
        Json::parse(&reply)
    }

    /// Metadata for one file.
    pub fn info(&self, id: &str) -> Result<Json, String> {
        let reply = files::info(id)?;
        Json::parse(&reply)
    }

    /// The file's contents as UTF-8 text. Fails if the file is not valid UTF-8.
    pub fn read_text(&self, id: &str) -> Result<String, String> {
        files::read_text(id)
    }

    /// The file's contents as base64 (for small binary files).
    pub fn read_base64(&self, id: &str) -> Result<String, String> {
        files::read_base64(id)
    }

    /// Removes the file from this app.
    pub fn delete(&self, id: &str) -> Result<(), String> {
        files::delete(id)
    }
}

/// Per-call context handed to `App::handle` and `Tool::run`.
pub struct Cx {
    pub store: Store,
    pub ai: Ai,
    pub schedule: Scheduler,
    pub files: Files,
    /// Web requests (capability `network`). **Tools only**: a program that uses this is rejected
    /// at build time unless it is a tool. See [`Http`](crate::http::Http).
    pub http: Http,
    pub(crate) toast: Option<String>,
    pub(crate) trigger: String,
}

impl Cx {
    pub(crate) fn new() -> Cx {
        Cx {
            store: Store,
            ai: Ai,
            schedule: Scheduler,
            files: Files,
            http: Http,
            toast: None,
            trigger: String::new(),
        }
    }

    /// What started this run, as Chalk reports it. For an app: `"init"`, `"user"` or
    /// `"schedule"`. For a tool: `"chat"`, `"followup"`, `"heartbeat"`, `"user"` (the person ran
    /// it by hand) or `"test"`. Treat it as information, never as permission.
    pub fn trigger(&self) -> &str {
        &self.trigger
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

/// A **tool**: a capability Chalk calls, with no screen. Implement this once and call
/// `chalk_sdk::export_tool!` with the type.
///
/// ```ignore
/// use chalk_sdk::prelude::*;
///
/// struct Convert;
/// impl Tool for Convert {
///     fn run(cx: &mut Cx, args: &Json) -> Result<Json, String> {
///         let km = args.get("km").as_f64().ok_or("`km` must be a number")?;
///         Ok(json!({ "miles": (math::round_to(km * 0.621371, 2)) }))
///     }
/// }
/// export_tool!(Convert);
/// ```
///
/// * `args` is the JSON object the caller passed (Chalk has already checked it against the tool's
///   input schema, but read every field defensively: it may be missing or the wrong type).
/// * Return the result as JSON; Chalk checks it against the tool's output schema before anyone
///   sees it, and shows it labelled as data produced by a tool. Keep it small and specific.
/// * Return `Err(message)` for anything that went wrong, with a short message that says what to
///   change. A tool never draws a screen, and it can neither notify the person nor schedule
///   itself: it returns its data and Chalk decides what to do with it.
/// * It may use `cx.store`, `cx.ai`, `cx.http` (network), `cx.calendar_events`, `cx.now()`,
///   `cx.log` and `cx.new_id()`. See [`Http`](crate::http::Http) for the rules about web requests
///   and untrusted responses.
///
/// Chalk calls it with the event `{"action":"run","payload":<args>,"inputs":null,"trigger":"chat"}`
/// and expects `{"ok":true,"model":<result>}` or `{"ok":false,"error":"…"}`; the SDK does that.
pub trait Tool {
    fn run(cx: &mut Cx, args: &Json) -> Result<Json, String>;
}

/// Parses the event, builds the context, runs `f` and wraps its result in Chalk's envelope.
fn run_event(input: String, f: impl FnOnce(&mut Cx, Event) -> Result<Json, String>) -> String {
    std::panic::set_hook(Box::new(|info| {
        log::log(3, &format!("panic: {info}"));
    }));
    let parsed = match Json::parse(&input) {
        Ok(v) => v,
        Err(e) => return crate::json!({ "ok": false, "error": (format!("bad event: {e}")) }).to_json(),
    };
    let mut cx = Cx::new();
    let event = Event::from_json(&parsed);
    cx.trigger = event.trigger.clone();
    match f(&mut cx, event) {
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

#[doc(hidden)]
pub fn dispatch<A: App>(input: String) -> String {
    run_event(input, A::handle)
}

#[doc(hidden)]
pub fn dispatch_tool<T: Tool>(input: String) -> String {
    run_event(input, |cx, event| {
        let result = T::run(cx, &event.payload);
        // A tool has no screen to show a toast on.
        cx.toast = None;
        result
    })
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

/// Exports your [`Tool`] implementation as the program's entry point. It is the same WebAssembly
/// export as [`export!`]: only what the build accepts differs, and the event is handed to
/// `Tool::run` as `(cx, &event.payload)`.
///
/// ```ignore
/// struct MyTool;
/// impl chalk_sdk::Tool for MyTool { /* … */ }
/// chalk_sdk::export_tool!(MyTool);
/// ```
#[macro_export]
macro_rules! export_tool {
    ($ty:ident) => {
        const _: () = {
            struct __ChalkGlue;
            impl $crate::bindings::exports::chalk::build::app::Guest for __ChalkGlue {
                fn handle(input: ::std::string::String) -> ::std::string::String {
                    $crate::runtime::dispatch_tool::<$ty>(input)
                }
            }
            $crate::bindings::export!(__ChalkGlue with_types_in $crate::bindings);
        };
    };
}
