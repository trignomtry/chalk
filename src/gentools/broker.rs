//! The server's side of every privileged operation a generated tool can ask for.
//!
//! Mirrors the Bits broker (`src/build/broker.rs`) but for tools: no notify, no schedule — a
//! tool hands its result back to Chalk, and Chalk decides what to do with it. Storage changes
//! are staged in memory and committed by the caller only if the run succeeds. While a tool is
//! being tested, this broker answers HTTP from the design's canned responses and the calendar
//! from the example's canned events, refuses AI, and never touches the network or real data.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chalk_sandbox::launcher::{Broker, BrokerReply};
use chalk_sandbox::policy::Capability;
use serde_json::{Value, json};

use super::net::{NetPolicy, execute as net_execute};
use super::spec::HostCall;
use crate::build::broker::{ai_complete, calendar_events, str_arg};
use crate::usage::Limits;
use crate::AppState;

const MAX_KEY: usize = 128;
const MAX_VALUE: usize = 256 * 1024;
const MAX_KEYS: usize = 5000;

/// Real run, or a test run against canned answers.
pub enum ToolMode {
    Real,
    Test { mock_calendar: Vec<Value> },
}

pub struct ToolBroker {
    st: Arc<AppState>,
    handle: tokio::runtime::Handle,
    user: String,
    mode: ToolMode,
    granted: BTreeSet<Capability>,
    pub kv: BTreeMap<String, String>,
    pub storage_changed: bool,
    limits: Limits,
    net: NetPolicy,
    pub host_calls: Vec<HostCall>,
    ai_calls: u32,
}

impl ToolBroker {
    pub fn new(
        st: Arc<AppState>,
        user: &str,
        mode: ToolMode,
        granted: BTreeSet<Capability>,
        kv: BTreeMap<String, String>,
        net: NetPolicy,
    ) -> ToolBroker {
        let limits = st.usage.limits_for(user);
        ToolBroker {
            handle: tokio::runtime::Handle::current(),
            st,
            user: user.to_string(),
            mode,
            granted,
            kv,
            storage_changed: false,
            limits,
            net,
            host_calls: Vec::new(),
            ai_calls: 0,
        }
    }

    fn testing(&self) -> bool {
        matches!(self.mode, ToolMode::Test { .. })
    }

    /// Capabilities the tool may use in this run. In a test run the broker answers the
    /// differences (AI refused, HTTP mocked, calendar canned) instead of the runner.
    fn need_soft(&self, cap: Capability) -> Result<(), String> {
        if self.granted.contains(&cap) {
            Ok(())
        } else {
            Err(format!("the `{}` permission was not granted to this tool", cap.id()))
        }
    }

    fn storage_set(&mut self, key: &str, value: &str) -> BrokerReply {
        if key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_control) {
            return BrokerReply::Err(format!("A storage key must be 1–{MAX_KEY} bytes with no control characters."));
        }
        if value.len() > MAX_VALUE {
            return BrokerReply::Err(format!("A stored value may be at most {} KiB.", MAX_VALUE / 1024));
        }
        if !self.kv.contains_key(key) && self.kv.len() >= MAX_KEYS {
            return BrokerReply::Err("This tool has stored as many items as it is allowed to.".into());
        }
        let cap = self.limits.caps.build_storage_bytes_per_app;
        if cap > 0 {
            let mut total: u64 = self.kv.iter().map(|(k, v)| (k.len() + v.len()) as u64).sum();
            if let Some(old) = self.kv.get(key) {
                total -= (key.len() + old.len()) as u64;
            }
            if total + (key.len() + value.len()) as u64 > cap {
                return BrokerReply::Err("This tool's storage is full.".into());
            }
        }
        self.kv.insert(key.to_string(), value.to_string());
        self.storage_changed = true;
        BrokerReply::Ok(Value::Null)
    }

    fn ai(&mut self, request_json: &str) -> BrokerReply {
        if self.testing() {
            self.host_calls.push(HostCall { kind: "ai".into(), blocked: "AI is not available while testing.".into(), ..Default::default() });
            return BrokerReply::Err("AI is not available while a tool is being tested. Handle this error.".into());
        }
        let cap = self.limits.build.ai_calls_per_run;
        if self.ai_calls >= cap {
            return BrokerReply::Err(format!("A tool may make at most {cap} AI calls per run."));
        }
        self.ai_calls += 1;
        let reply = ai_complete(&self.st, &self.handle, &self.user, &self.limits, request_json);
        let ok = matches!(reply, BrokerReply::Ok(_));
        self.host_calls.push(HostCall {
            kind: "ai".into(),
            status: if ok { 200 } else { 0 },
            blocked: match &reply {
                BrokerReply::Ok(_) => String::new(),
                BrokerReply::Err(e) => e.chars().take(160).collect(),
                BrokerReply::Deny(e) => e.chars().take(160).collect(),
            },
            ..Default::default()
        });
        reply
    }

    fn integration(&mut self, name: &str, args_json: &str) -> BrokerReply {
        if name != "calendar.events" {
            return BrokerReply::Err(format!("`{name}` is not an available integration."));
        }
        if let ToolMode::Test { mock_calendar, .. } = &self.mode {
            self.host_calls.push(HostCall { kind: "calendar".into(), host: "calendar".into(), method: name.into(), status: 200, ..Default::default() });
            return BrokerReply::Ok(Value::String(Value::Array(mock_calendar.clone()).to_string()));
        }
        let reply = calendar_events(&self.st, &self.user, args_json);
        let ok = matches!(reply, BrokerReply::Ok(_));
        self.host_calls.push(HostCall {
            kind: "calendar".into(),
            host: "calendar".into(),
            method: name.into(),
            status: if ok { 200 } else { 0 },
            blocked: match &reply {
                BrokerReply::Ok(_) => String::new(),
                BrokerReply::Err(e) => e.chars().take(160).collect(),
                BrokerReply::Deny(e) => e.chars().take(160).collect(),
            },
        });
        reply
    }

    fn http(&mut self, request_json: &str) -> BrokerReply {
        let (call, reply) = net_execute(&mut self.net, &self.handle, request_json);
        // Remember which connections this run actually used, for last-used times.
        self.host_calls.push(call);
        match reply {
            Ok(v) => BrokerReply::Ok(Value::String(v.to_string())),
            Err(e) => BrokerReply::Err(e),
        }
    }
}

impl Broker for ToolBroker {
    fn call(&mut self, op: &str, args: &Value) -> BrokerReply {
        match op {
            "storage.get" | "storage.set" | "storage.delete" | "storage.keys" => {
                if let Err(e) = self.need_soft(Capability::Storage) {
                    return BrokerReply::Err(e);
                }
            }
            "ai.complete" => {
                if let Err(e) = self.need_soft(Capability::Ai) {
                    return BrokerReply::Err(e);
                }
            }
            "integrations.call" => {
                if let Err(e) = self.need_soft(Capability::Integrations) {
                    return BrokerReply::Err(e);
                }
            }
            "http.request" => {
                if let Err(e) = self.need_soft(Capability::Network) {
                    self.host_calls.push(HostCall { kind: "http".into(), blocked: e.clone(), ..Default::default() });
                    return BrokerReply::Err(e);
                }
            }
            "notify.send" | "schedule.set" | "schedule.cancel" => {
                return BrokerReply::Deny("A tool cannot notify or schedule anybody. It returns its result to Chalk, and Chalk decides.".into());
            }
            _ => return BrokerReply::Deny(format!("`{op}` is not an operation Chalk offers")),
        }
        match op {
            "storage.get" => match self.kv.get(str_arg(args, "key")) {
                Some(v) => BrokerReply::Ok(Value::String(v.clone())),
                None => BrokerReply::Ok(Value::Null),
            },
            "storage.set" => self.storage_set(str_arg(args, "key"), str_arg(args, "value")),
            "storage.delete" => {
                if self.kv.remove(str_arg(args, "key")).is_some() {
                    self.storage_changed = true;
                }
                BrokerReply::Ok(Value::Null)
            }
            "storage.keys" => {
                let prefix = str_arg(args, "prefix");
                let keys: Vec<&String> = self.kv.keys().filter(|k| k.starts_with(prefix)).take(500).collect();
                BrokerReply::Ok(json!(keys))
            }
            "ai.complete" => self.ai(str_arg(args, "request")),
            "integrations.call" => self.integration(str_arg(args, "name"), str_arg(args, "args")),
            "http.request" => self.http(str_arg(args, "request")),
            _ => BrokerReply::Deny(format!("`{op}` is not an operation Chalk offers")),
        }
    }
}


pub fn overall_deadline(st: &AppState, user: &str) -> Duration {
    Duration::from_secs(st.usage.limits_for(user).build.run_seconds.max(5))
}
