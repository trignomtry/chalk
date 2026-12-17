//! Executes one run of an application in Wasmtime.
//!
//! The runner is a separate, short-lived, OS-sandboxed process with an empty environment. It holds
//! **no policy and no secrets**: every privileged operation the application asks for is sent to
//! the Chalk server as a `Call`, and the server alone decides (permissions, quotas, accounting,
//! storage). The runner only enforces what is intrinsic to Wasmtime: fuel, memory, stack, wall
//! clock, call count and output size.
//!
//! Wire format: one JSON `RunStart` line on stdin, then JSON lines (see `protocol`).
//!
//! Apps (Bits) and tools run the same way and export the same entry point. `RunStart::kind` only
//! decides which capabilities the component may import: the runner validates against it right
//! before instantiating.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wasmtime::component::{HasSelf, Linker};
use wasmtime::{ResourceLimiter, Store, Trap};

use crate::policy::{Capability, RunLimits};
use crate::protocol::{FailKind, RunStart, RunnerMsg, ServerMsg};
use crate::validate;

wasmtime::component::bindgen!({
    path: "wit",
    world: "chalk-app",
    imports: { default: trappable },
});

/// Why a run was stopped by policy rather than by the application.
#[derive(Debug)]
enum Stop {
    Denied(String),
    Limit(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Denied(m) | Stop::Limit(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for Stop {}

struct Limits {
    max_memory: usize,
    hit_memory: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, _current: usize, desired: usize, _max: Option<usize>) -> wasmtime::Result<bool> {
        if desired > self.max_memory {
            self.hit_memory = true;
            return Ok(false);
        }
        Ok(true)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _max: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= 50_000)
    }

    fn instances(&self) -> usize {
        16
    }
    fn tables(&self) -> usize {
        8
    }
    fn memories(&self) -> usize {
        4
    }
}

struct Host {
    limits: Limits,
    granted: BTreeSet<Capability>,
    /// Turned off by the owner: calls fail softly instead of stopping the run.
    declined: BTreeSet<Capability>,
    out: std::io::Stdout,
    input: std::io::StdinLock<'static>,
    next_id: u64,
    calls: u32,
    max_calls: u32,
    logs: Vec<String>,
    started: Instant,
    now_ms: i64,
    utc_offset: i32,
    rng: u64,
}

impl Host {
    fn log_line(&mut self, line: String) {
        if self.logs.len() < 64 {
            self.logs.push(line.chars().take(400).collect());
        }
    }

    /// `Ok(true)`: go ahead. `Ok(false)`: the owner turned this capability off, so the call
    /// fails softly (the caller returns an error or an empty value). Anything else is a
    /// violation and stops the run.
    fn gate(&self, cap: Capability) -> wasmtime::Result<bool> {
        if self.granted.contains(&cap) {
            Ok(true)
        } else if self.declined.contains(&cap) {
            Ok(false)
        } else {
            Err(Stop::Denied(format!("the `{}` permission was not granted", cap.id())).into())
        }
    }

    fn turned_off(cap: Capability) -> String {
        format!("The owner turned off the `{}` permission for this app.", cap.id())
    }

    /// Sends one privileged request to the server and waits for its answer.
    fn rpc(&mut self, op: &str, args: Value) -> wasmtime::Result<Result<Value, String>> {
        self.calls += 1;
        if self.calls > self.max_calls {
            return Err(Stop::Limit(format!("more than {} privileged calls in one run", self.max_calls)).into());
        }
        self.next_id += 1;
        let id = self.next_id;
        let msg = RunnerMsg::Call {
            id,
            op: op.to_string(),
            args,
        };
        let mut line = serde_json::to_string(&msg).map_err(wasmtime::Error::msg)?;
        line.push('\n');
        {
            let mut o = self.out.lock();
            o.write_all(line.as_bytes()).map_err(wasmtime::Error::msg)?;
            o.flush().map_err(wasmtime::Error::msg)?;
        }
        let mut reply = String::new();
        let n = self.input.read_line(&mut reply).map_err(wasmtime::Error::msg)?;
        if n == 0 {
            return Err(Stop::Limit("the server closed the connection".into()).into());
        }
        match serde_json::from_str::<ServerMsg>(&reply) {
            Ok(ServerMsg::Ret { id: rid, ok }) if rid == id => Ok(Ok(ok)),
            Ok(ServerMsg::Err { id: rid, message }) if rid == id => Ok(Err(message)),
            Ok(ServerMsg::Deny { id: rid, message }) if rid == id => Err(Stop::Denied(message).into()),
            _ => Err(Stop::Limit("the server sent an unexpected reply".into()).into()),
        }
    }
}

// ---- host interface implementations --------------------------------------------------------

impl chalk::build::log::Host for Host {
    fn log(&mut self, level: u8, message: String) -> wasmtime::Result<()> {
        let tag = ["debug", "info", "warn", "error"][level.min(3) as usize];
        self.log_line(format!("[{tag}] {message}"));
        Ok(())
    }
}

impl chalk::build::clock::Host for Host {
    fn now_ms(&mut self) -> wasmtime::Result<u64> {
        let elapsed = self.started.elapsed().as_millis() as i64;
        Ok((self.now_ms + elapsed).max(0) as u64)
    }

    fn utc_offset_minutes(&mut self) -> wasmtime::Result<i32> {
        Ok(self.utc_offset)
    }
}

impl chalk::build::random::Host for Host {
    fn random_u64(&mut self) -> wasmtime::Result<u64> {
        // xorshift64*: seeded by the server, no system calls.
        let mut x = self.rng.max(1);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        Ok(x.wrapping_mul(0x2545_F491_4F6C_DD1D))
    }
}

impl chalk::build::storage::Host for Host {
    fn get(&mut self, key: String) -> wasmtime::Result<Option<String>> {
        if !self.gate(Capability::Storage)? {
            return Ok(None);
        }
        Ok(self.rpc("storage.get", json!({ "key": key }))?.ok().and_then(|v| v.as_str().map(str::to_string)))
    }

    fn set(&mut self, key: String, value: String) -> wasmtime::Result<Result<(), String>> {
        if !self.gate(Capability::Storage)? {
            return Ok(Err(Self::turned_off(Capability::Storage)));
        }
        Ok(self.rpc("storage.set", json!({ "key": key, "value": value }))?.map(|_| ()))
    }

    fn delete(&mut self, key: String) -> wasmtime::Result<()> {
        if !self.gate(Capability::Storage)? {
            return Ok(());
        }
        let _ = self.rpc("storage.delete", json!({ "key": key }))?;
        Ok(())
    }

    fn keys(&mut self, prefix: String) -> wasmtime::Result<Vec<String>> {
        if !self.gate(Capability::Storage)? {
            return Ok(Vec::new());
        }
        let v = self.rpc("storage.keys", json!({ "prefix": prefix }))?.unwrap_or(Value::Null);
        Ok(v.as_array()
            .map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect())
            .unwrap_or_default())
    }
}

impl chalk::build::ai::Host for Host {
    fn complete(&mut self, request: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Ai)? {
            return Ok(Err(Self::turned_off(Capability::Ai)));
        }
        Ok(self
            .rpc("ai.complete", json!({ "request": request }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }
}

impl chalk::build::notify::Host for Host {
    fn send(&mut self, title: String, body: String) -> wasmtime::Result<Result<(), String>> {
        if !self.gate(Capability::Notify)? {
            return Ok(Err(Self::turned_off(Capability::Notify)));
        }
        Ok(self.rpc("notify.send", json!({ "title": title, "body": body }))?.map(|_| ()))
    }
}

impl chalk::build::schedule::Host for Host {
    fn set(&mut self, id: String, action: String, spec: String) -> wasmtime::Result<Result<(), String>> {
        if !self.gate(Capability::Schedule)? {
            return Ok(Err(Self::turned_off(Capability::Schedule)));
        }
        Ok(self
            .rpc("schedule.set", json!({ "id": id, "action": action, "spec": spec }))?
            .map(|_| ()))
    }

    fn cancel(&mut self, id: String) -> wasmtime::Result<()> {
        if !self.gate(Capability::Schedule)? {
            return Ok(());
        }
        let _ = self.rpc("schedule.cancel", json!({ "id": id }))?;
        Ok(())
    }
}

impl chalk::build::integrations::Host for Host {
    fn call(&mut self, name: String, args: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Integrations)? {
            return Ok(Err(Self::turned_off(Capability::Integrations)));
        }
        Ok(self
            .rpc("integrations.call", json!({ "name": name, "args": args }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }
}

impl chalk::build::files::Host for Host {
    fn attached(&mut self) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Files)? {
            return Ok(Err(Self::turned_off(Capability::Files)));
        }
        Ok(self
            .rpc("files.list", json!({}))?
            .map(|v| v.as_str().unwrap_or("[]").to_string()))
    }

    fn info(&mut self, id: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Files)? {
            return Ok(Err(Self::turned_off(Capability::Files)));
        }
        Ok(self
            .rpc("files.info", json!({ "id": id }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }

    fn read_text(&mut self, id: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Files)? {
            return Ok(Err(Self::turned_off(Capability::Files)));
        }
        Ok(self
            .rpc("files.read-text", json!({ "id": id }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }

    fn read_base64(&mut self, id: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Files)? {
            return Ok(Err(Self::turned_off(Capability::Files)));
        }
        Ok(self
            .rpc("files.read-base64", json!({ "id": id }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }

    fn delete(&mut self, id: String) -> wasmtime::Result<Result<(), String>> {
        if !self.gate(Capability::Files)? {
            return Ok(Err(Self::turned_off(Capability::Files)));
        }
        Ok(self.rpc("files.delete", json!({ "id": id }))?.map(|_| ()))
    }
}

impl chalk::build::http::Host for Host {
    fn request(&mut self, request: String) -> wasmtime::Result<Result<String, String>> {
        if !self.gate(Capability::Network)? {
            return Ok(Err(Self::turned_off(Capability::Network)));
        }
        Ok(self
            .rpc("http.request", json!({ "request": request }))?
            .map(|v| v.as_str().unwrap_or("").to_string()))
    }
}

// ---- driver --------------------------------------------------------------------------------

fn send(out: &std::io::Stdout, msg: &RunnerMsg) {
    if let Ok(mut line) = serde_json::to_string(msg) {
        line.push('\n');
        let mut o = out.lock();
        let _ = o.write_all(line.as_bytes());
        let _ = o.flush();
    }
}

fn fail(out: &std::io::Stdout, kind: FailKind, message: impl Into<String>, logs: Vec<String>) {
    send(
        out,
        &RunnerMsg::Fail {
            kind,
            message: message.into(),
            logs,
        },
    );
}

/// Runs the process: reads `RunStart` from stdin and reports through stdout. Returns the exit code.
pub fn run_main() -> i32 {
    let stdout = std::io::stdout();
    // Locked for the life of the process; the lock is only released by exiting.
    let mut stdin = std::io::stdin().lock();
    let mut first = String::new();
    if stdin.read_line(&mut first).unwrap_or(0) == 0 {
        fail(&stdout, FailKind::Invalid, "no run request", Vec::new());
        return 2;
    }
    let start: RunStart = match serde_json::from_str(&first) {
        Ok(s) => s,
        Err(e) => {
            fail(&stdout, FailKind::Invalid, format!("bad run request: {e}"), Vec::new());
            return 2;
        }
    };
    let limits: RunLimits = start.limits.clone();
    // Belt and braces: the process may not burn more CPU than the run's ceiling plus slack.
    crate::os::apply_self_limits(limits.wall_ms / 1000 + 20, 64 * 1024 * 1024, 64);

    let granted: BTreeSet<Capability> = start.granted.iter().filter_map(|c| Capability::from_id(c)).collect();
    // A capability can't be both: granted wins.
    let declined: BTreeSet<Capability> = start
        .declined
        .iter()
        .filter_map(|c| Capability::from_id(c))
        .filter(|c| !granted.contains(c))
        .collect();
    // What the component may import: granted capabilities, plus turned-off ones whose calls fail softly.
    let importable: BTreeSet<Capability> = granted.union(&declined).copied().collect();
    let bytes = match base64::decode(&start.component_b64) {
        Ok(b) => b,
        Err(_) => {
            fail(&stdout, FailKind::Invalid, "the component was not valid base64", Vec::new());
            return 2;
        }
    };
    let engine = match crate::engine::engine() {
        Ok(e) => e,
        Err(e) => {
            fail(&stdout, FailKind::Invalid, e, Vec::new());
            return 2;
        }
    };
    // Validated again here, immediately before it runs, against the capabilities for this run.
    let (component, _report) = match validate::inspect(&engine, &bytes, 8 * 1024 * 1024, Some(&importable), start.kind) {
        Ok(r) => r,
        Err(e) => {
            fail(&stdout, FailKind::Invalid, e, Vec::new());
            return 2;
        }
    };

    let mut linker: Linker<Host> = Linker::new(&engine);
    if let Err(e) = ChalkApp::add_to_linker::<Host, HasSelf<Host>>(&mut linker, |h| h) {
        fail(&stdout, FailKind::Invalid, format!("could not link the host interface: {e:#}"), Vec::new());
        return 2;
    }
    let host = Host {
        limits: Limits {
            max_memory: limits.memory_bytes as usize,
            hit_memory: false,
        },
        granted,
        declined,
        out: std::io::stdout(),
        input: stdin,
        next_id: 0,
        calls: 0,
        max_calls: limits.max_host_calls,
        logs: Vec::new(),
        started: Instant::now(),
        now_ms: start.now_ms,
        utc_offset: start.utc_offset_minutes,
        rng: start.seed,
    };
    let mut store = Store::new(&engine, host);
    store.limiter(|h| &mut h.limits);
    let _ = store.set_fuel(limits.fuel);
    store.set_epoch_deadline(1);
    {
        let engine = Arc::new(engine.clone());
        let wall = Duration::from_millis(limits.wall_ms.max(100));
        std::thread::spawn(move || {
            std::thread::sleep(wall);
            engine.increment_epoch();
        });
    }

    let instance = match ChalkApp::instantiate(&mut store, &component, &linker) {
        Ok(i) => i,
        Err(e) => {
            let logs = std::mem::take(&mut store.data_mut().logs);
            fail(&stdout, classify(&e, &store), format!("could not start the application: {e:#}"), logs);
            return 1;
        }
    };
    let result = instance.chalk_build_app().call_handle(&mut store, &start.input);
    let fuel_used = limits.fuel.saturating_sub(store.get_fuel().unwrap_or(0));
    let logs = std::mem::take(&mut store.data_mut().logs);
    match result {
        Ok(output) => {
            if output.len() as u64 > limits.max_output_bytes {
                fail(
                    &stdout,
                    FailKind::Limit,
                    format!("the application returned {} bytes; the limit is {}", output.len(), limits.max_output_bytes),
                    logs,
                );
                return 1;
            }
            send(&stdout, &RunnerMsg::Done { output, fuel_used, logs });
            0
        }
        Err(e) => {
            fail(&stdout, classify(&e, &store), summarize(&e), logs);
            1
        }
    }
}

fn classify(e: &wasmtime::Error, store: &Store<Host>) -> FailKind {
    if let Some(stop) = e.downcast_ref::<Stop>() {
        return match stop {
            Stop::Denied(_) => FailKind::Denied,
            Stop::Limit(_) => FailKind::Limit,
        };
    }
    if let Some(trap) = e.downcast_ref::<Trap>() {
        match trap {
            Trap::OutOfFuel => return FailKind::Fuel,
            Trap::Interrupt => return FailKind::Time,
            _ => {}
        }
    }
    if store.data().limits.hit_memory {
        return FailKind::Memory;
    }
    FailKind::Trap
}

fn summarize(e: &wasmtime::Error) -> String {
    if let Some(stop) = e.downcast_ref::<Stop>() {
        return stop.to_string();
    }
    match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => "The application used its whole computation budget and was stopped.".into(),
        Some(Trap::Interrupt) => "The application ran for too long and was stopped.".into(),
        Some(t) => format!("The application stopped unexpectedly ({t})."),
        None => format!("The application stopped unexpectedly: {e}"),
    }
}
