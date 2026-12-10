//! The wire protocol between the Chalk server and its isolated helper processes.
//!
//! * **Build**: one JSON request on stdin, one JSON response on stdout.
//! * **Run**: JSON lines both ways. The runner asks for privileged operations (`call`); the
//!   server decides and answers (`ret`). The runner itself holds no policy and no secrets.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::policy::{BuildKind, BuildLimits, RunLimits};

// ---- build ------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildRequest {
    /// The application's Rust source: a single file.
    pub source: String,
    /// Approved optional packages the source links (`csv`, `stats`).
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub limits: Option<BuildLimits>,
    /// What is being built. It decides which capabilities the finished component may import
    /// (a tool may use `network` and may not use `notify` or `schedule`; an app is the reverse).
    /// Missing in older requests, which means [`BuildKind::App`].
    #[serde(default)]
    pub kind: BuildKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    /// `error`, `warning` or `policy` (rejected before compiling).
    pub level: String,
    pub message: String,
    /// 1-based line in the application source, when known.
    #[serde(default)]
    pub line: Option<u32>,
}

/// What the validator learned about a compiled component.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArtifactReport {
    pub size_bytes: u64,
    pub sha256: String,
    /// Full import names found in the component, e.g. `chalk:build/storage@1.0.0`.
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    /// Capability ids the component needs (derived from its imports).
    pub capabilities: Vec<String>,
    pub abi_version: String,
    pub sdk_version: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildResponse {
    pub ok: bool,
    /// Base64 of the component (`application/wasm`), present when `ok`.
    #[serde(default)]
    pub component_b64: Option<String>,
    #[serde(default)]
    pub report: Option<ArtifactReport>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
    /// A failure that is not the application's fault (toolchain missing, sandbox failure, …).
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub rustc: Option<String>,
    #[serde(default)]
    pub millis: u64,
}

impl BuildResponse {
    pub fn failure(error: impl Into<String>) -> Self {
        BuildResponse {
            ok: false,
            error: Some(error.into()),
            ..Default::default()
        }
    }

    pub fn rejected(diagnostics: Vec<Diagnostic>) -> Self {
        BuildResponse {
            ok: false,
            diagnostics,
            ..Default::default()
        }
    }
}

// ---- validate -----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ValidateResponse {
    pub ok: bool,
    #[serde(default)]
    pub report: Option<ArtifactReport>,
    #[serde(default)]
    pub error: Option<String>,
}

// ---- run ----------------------------------------------------------------------------------

/// First line the server writes to the runner.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunStart {
    pub component_b64: String,
    /// The JSON event passed to the application's `handle`.
    pub input: String,
    pub limits: RunLimits,
    /// Unix milliseconds at the start of the run (the application's clock is derived from it).
    pub now_ms: i64,
    pub utc_offset_minutes: i32,
    /// Seed for the application's `random` interface.
    pub seed: u64,
    /// Capability ids granted to this run. A component importing anything else is not run
    /// (except the `declined` ones below).
    pub granted: Vec<String>,
    /// Capability ids the owner turned off. A component may still import them, but every call
    /// returns an error (or nothing) *inside the runner*, without ever reaching the server, so
    /// the application keeps working without that one feature. Anything that is neither granted
    /// nor declined is still refused outright.
    #[serde(default)]
    pub declined: Vec<String>,
    /// What the component is. The runner validates the component against this kind right
    /// before running it (an app that imports `network`, or a tool that imports `notify`, is
    /// refused). Missing in older requests, which means [`BuildKind::App`].
    #[serde(default)]
    pub kind: BuildKind,
}

/// Runner → server.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RunnerMsg {
    /// A privileged operation the application asked for.
    Call { id: u64, op: String, args: Value },
    /// The run finished and returned JSON text.
    Done {
        output: String,
        fuel_used: u64,
        #[serde(default)]
        logs: Vec<String>,
    },
    /// The run did not finish.
    Fail {
        kind: FailKind,
        message: String,
        #[serde(default)]
        logs: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailKind {
    /// The component was rejected before it ran (imports, features, size).
    Invalid,
    /// The instruction budget was exhausted.
    Fuel,
    /// The wall-clock ceiling was hit.
    Time,
    /// The memory ceiling was hit.
    Memory,
    /// The application trapped (panic, out of bounds, …).
    Trap,
    /// The server refused a host call in a way that stops the run (policy violation).
    Denied,
    /// Too many host calls, output too large, …
    Limit,
}

/// Server → runner, in answer to a `Call`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerMsg {
    /// The operation succeeded; `ok` is its JSON result.
    Ret { id: u64, ok: Value },
    /// The operation failed in a way the application can handle (it receives `Err(message)`).
    Err { id: u64, message: String },
    /// The operation must stop the run (permission or policy violation).
    Deny { id: u64, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_requests_without_a_kind_mean_app() {
        let b: BuildRequest = serde_json::from_str(r#"{"source":"fn main(){}"}"#).unwrap();
        assert_eq!(b.kind, BuildKind::App);
        let b: BuildRequest = serde_json::from_str(r#"{"source":"x","kind":"tool"}"#).unwrap();
        assert_eq!(b.kind, BuildKind::Tool);
        assert!(serde_json::from_str::<BuildRequest>(r#"{"source":"x","kind":"widget"}"#).is_err());

        let run = r#"{"component_b64":"","input":"{}","now_ms":0,"utc_offset_minutes":0,"seed":1,"granted":[],
            "limits":{"fuel":1,"memory_bytes":1,"wall_ms":1,"max_output_bytes":1,"max_host_calls":1}}"#;
        let r: RunStart = serde_json::from_str(run).unwrap();
        assert_eq!(r.kind, BuildKind::App);
        assert!(r.declined.is_empty());
        let r: RunStart = serde_json::from_str(&run.replace(r#""seed":1"#, r#""seed":1,"kind":"tool""#)).unwrap();
        assert_eq!(r.kind, BuildKind::Tool);
    }

    #[test]
    fn the_kind_is_written_on_the_wire() {
        let req = BuildRequest {
            source: "x".into(),
            kind: BuildKind::Tool,
            ..Default::default()
        };
        let v: serde_json::Value = serde_json::to_value(&req).unwrap();
        assert_eq!(v["kind"], "tool");
        let v: serde_json::Value = serde_json::to_value(BuildRequest::default()).unwrap();
        assert_eq!(v["kind"], "app");
    }
}
