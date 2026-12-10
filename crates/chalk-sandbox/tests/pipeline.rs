//! End-to-end tests of the Chalk Build toolchain: real `rustc`, the real OS sandbox, the real
//! Wasmtime runner. They need the pinned toolchain with the `wasm32-unknown-unknown` target.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chalk_sandbox::launcher::{Broker, BrokerReply, LocalBuilder, RunOutcome, Toolchain, run_component};
use chalk_sandbox::policy::{BuildKind, RunLimits};
use chalk_sandbox::protocol::{BuildRequest, BuildResponse, FailKind, RunStart};
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_chalk-sandbox");

fn app_source(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/apps").join(name);
    std::fs::read_to_string(path).unwrap()
}

fn builder() -> &'static LocalBuilder {
    static B: OnceLock<LocalBuilder> = OnceLock::new();
    B.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-builder");
        let b = LocalBuilder {
            exe: PathBuf::from(EXE),
            toolchain: Toolchain::discover(Path::new(env!("CARGO_MANIFEST_DIR"))).expect("toolchain"),
            sdk_dir: root.join("sdk"),
            work_dir: root.join("work"),
        };
        b.prepare().expect("SDK prepare");
        b
    })
}

fn build(source: String, packages: &[&str]) -> BuildResponse {
    builder().build(BuildRequest {
        source,
        packages: packages.iter().map(|s| s.to_string()).collect(),
        limits: None,
        kind: BuildKind::App,
    })
}

#[derive(Default)]
struct MemBroker {
    store: BTreeMap<String, String>,
    calls: Vec<String>,
    ai_reply: Option<String>,
    deny_notify: bool,
}

impl Broker for MemBroker {
    fn call(&mut self, op: &str, args: &Value) -> BrokerReply {
        self.calls.push(op.to_string());
        match op {
            "storage.get" => match self.store.get(args["key"].as_str().unwrap_or("")) {
                Some(v) => BrokerReply::Ok(json!(v)),
                None => BrokerReply::Ok(Value::Null),
            },
            "storage.set" => {
                self.store.insert(
                    args["key"].as_str().unwrap_or("").into(),
                    args["value"].as_str().unwrap_or("").into(),
                );
                BrokerReply::Ok(Value::Null)
            }
            "storage.delete" => {
                self.store.remove(args["key"].as_str().unwrap_or(""));
                BrokerReply::Ok(Value::Null)
            }
            "storage.keys" => {
                let p = args["prefix"].as_str().unwrap_or("");
                BrokerReply::Ok(json!(self.store.keys().filter(|k| k.starts_with(p)).collect::<Vec<_>>()))
            }
            "ai.complete" => BrokerReply::Ok(json!(self.ai_reply.clone().unwrap_or_else(|| "{\"text\":\"Food\"}".into()))),
            "notify.send" => {
                if self.deny_notify {
                    BrokerReply::Deny("notifications are not allowed here".into())
                } else {
                    BrokerReply::Ok(Value::Null)
                }
            }
            _ => BrokerReply::Err("unknown op".into()),
        }
    }
}

fn run(component_b64: &str, input: Value, granted: &[&str], limits: RunLimits, broker: &mut MemBroker) -> RunOutcome {
    let start = RunStart {
        component_b64: component_b64.to_string(),
        input: input.to_string(),
        limits,
        now_ms: 1_765_152_000_000,
        utc_offset_minutes: -300,
        seed: 42,
        granted: granted.iter().map(|s| s.to_string()).collect(),
        declined: Vec::new(),
        kind: BuildKind::App,
    };
    run_component(Path::new(EXE), &start, Duration::from_secs(60), broker, true)
}

fn run_with_declined(
    component_b64: &str,
    input: Value,
    granted: &[&str],
    declined: &[&str],
    broker: &mut MemBroker,
) -> RunOutcome {
    let start = RunStart {
        component_b64: component_b64.to_string(),
        input: input.to_string(),
        limits: small_limits(),
        now_ms: 1_765_152_000_000,
        utc_offset_minutes: -300,
        seed: 42,
        granted: granted.iter().map(|s| s.to_string()).collect(),
        declined: declined.iter().map(|s| s.to_string()).collect(),
        kind: BuildKind::App,
    };
    run_component(Path::new(EXE), &start, Duration::from_secs(60), broker, true)
}

fn small_limits() -> RunLimits {
    RunLimits {
        fuel: 200_000_000,
        memory_bytes: 32 * 1024 * 1024,
        wall_ms: 8_000,
        ..RunLimits::default()
    }
}

#[test]
fn builds_validates_and_runs_a_real_application() {
    let built = build(app_source("tip.rs"), &[]);
    assert!(built.ok, "{:?} {:?}", built.diagnostics, built.error);
    let report = built.report.unwrap();
    assert_eq!(report.capabilities, vec!["storage"]);
    assert!(report.exports.contains(&"chalk:build/app@1.0.0".to_string()));
    assert!(report.imports.iter().all(|i| i.starts_with("chalk:build/")), "{:?}", report.imports);
    assert!(!report.imports.iter().any(|i| i.contains("wasi")));
    let wasm = built.component_b64.unwrap();

    let mut broker = MemBroker::default();
    let init = run(&wasm, json!({ "action": "init", "trigger": "init" }), &["storage"], small_limits(), &mut broker);
    let out: Value = serde_json::from_str(&init.result.expect("init ran")).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["model"]["count"], 0);
    assert_eq!(out["model"]["today"], "December 7, 2025");

    let calc = run(
        &wasm,
        json!({ "action": "calc", "inputs": { "bill": "84.50", "pct": 20 } }),
        &["storage"],
        small_limits(),
        &mut broker,
    );
    let out: Value = serde_json::from_str(&calc.result.expect("calc ran")).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["toast"], "Saved");
    assert_eq!(out["model"]["history"][0]["tip"], 16.9);
    assert!(calc.fuel_used > 0);
    assert!(broker.store.contains_key("history"));

    // An application-level error is a normal result, not a crash.
    let bad = run(&wasm, json!({ "action": "calc", "inputs": {} }), &["storage"], small_limits(), &mut broker);
    let out: Value = serde_json::from_str(&bad.result.unwrap()).unwrap();
    assert_eq!(out["ok"], false);
    assert!(out["error"].as_str().unwrap().contains("bill"));
}

#[test]
fn the_sdk_passes_its_own_self_test_inside_wasmtime() {
    let built = build(app_source("selftest.rs"), &["csv", "stats"]);
    assert!(built.ok, "{:?} {:?}", built.diagnostics, built.error);
    let wasm = built.component_b64.unwrap();
    let mut broker = MemBroker::default();
    let r = run(&wasm, json!({ "action": "init" }), &["storage"], small_limits(), &mut broker);
    let out: Value = serde_json::from_str(&r.result.expect("selftest ran")).unwrap();
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["model"]["failures"], json!([]), "SDK self-test failures: {out}");
}

#[test]
fn source_policy_stops_dangerous_programs_before_the_compiler_runs() {
    for (src, needle) in [
        ("fn main() { unsafe {} }", "unsafe"),
        ("const X: &str = include_str!(\"/etc/passwd\"); fn f() { let _ = X; }", "include_str"),
        ("#[no_mangle] pub extern \"C\" fn x() {}", "extern"),
    ] {
        let r = build(src.to_string(), &[]);
        assert!(!r.ok);
        assert!(
            r.diagnostics.iter().any(|d| d.level == "policy" && d.message.contains(needle)),
            "{src}: {:?}",
            r.diagnostics
        );
    }
    let r = build(app_source("tip.rs"), &["tokio"]);
    assert!(!r.ok && r.diagnostics[0].message.contains("not an approved package"));
}

#[test]
fn compiler_errors_come_back_as_readable_diagnostics() {
    let r = build(
        "use chalk_sdk::prelude::*;\nstruct A;\nimpl App for A { fn handle(_: &mut Cx, _: Event) -> Result<Json, String> { Ok(undefined_thing) } }\nexport!(A);\n".into(),
        &[],
    );
    assert!(!r.ok);
    let d = &r.diagnostics[0];
    assert_eq!(d.level, "error");
    assert!(d.message.contains("undefined_thing"), "{}", d.message);
    assert_eq!(d.line, Some(3));
}

#[test]
fn a_program_that_never_calls_export_is_rejected() {
    let r = build("pub fn nothing() {}\n".into(), &[]);
    assert!(!r.ok, "a module without the Chalk entry point must not be accepted");
}

#[test]
fn the_os_sandbox_blocks_compile_time_file_reads() {
    // This is the reason the compiler runs in a sandbox at all: `include_str!` is compile-time
    // file access. The source policy refuses it, so prove the *sandbox* would refuse it too by
    // running rustc directly with a source the policy never sees.
    let b = builder();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/sandbox-probe");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("scratch")).unwrap();
    std::fs::create_dir_all(dir.join("secret")).unwrap();
    std::fs::write(dir.join("secret/token.txt"), "TOP-SECRET").unwrap();
    let src = dir.join("scratch/probe.rs");
    std::fs::write(
        &src,
        format!(
            "const X: &str = include_str!({:?});\npub fn f() -> &'static str {{ X }}\n",
            dir.join("secret/token.txt")
        ),
    )
    .unwrap();
    let rustc_args = |cmd: &mut std::process::Command| {
        cmd.arg("--sysroot")
            .arg(&b.toolchain.sysroot)
            .args(["--edition", "2021", "--crate-type", "lib", "--target", "wasm32-unknown-unknown"])
            .arg("-o")
            .arg(dir.join("scratch/probe.rlib"))
            .arg(&src);
    };
    // Unsandboxed: the secret is read (this is the attack).
    let mut open = std::process::Command::new(&b.toolchain.rustc);
    rustc_args(&mut open);
    assert!(open.output().unwrap().status.success(), "baseline compile must succeed");
    let _ = std::fs::remove_file(dir.join("scratch/probe.rlib"));
    // Sandboxed with the same permissions the builder grants: the read is denied.
    let spec = chalk_sandbox::os::SandboxSpec {
        exec: vec![b.toolchain.sysroot.clone()],
        write: vec![dir.join("scratch")],
        env: vec![("PATH".into(), "/usr/bin:/bin".into()), ("TMPDIR".into(), dir.join("scratch").display().to_string())],
        ..Default::default()
    };
    let mut cmd = chalk_sandbox::os::command(&spec, &b.toolchain.rustc, &[]).expect("OS sandbox available");
    rustc_args(&mut cmd);
    let out = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the sandbox must stop the read:\n{stderr}");
    assert!(stderr.contains("Operation not permitted"), "{stderr}");
    assert!(!dir.join("scratch/probe.rlib").exists());
}

#[test]
fn an_endless_loop_runs_out_of_fuel() {
    let built = build(app_source("spin.rs"), &[]);
    assert!(built.ok, "{:?}", built.diagnostics);
    let mut broker = MemBroker::default();
    let started = std::time::Instant::now();
    let r = run(&built.component_b64.unwrap(), json!({}), &[], small_limits(), &mut broker);
    let fail = r.result.expect_err("must not finish");
    assert!(matches!(fail.kind, FailKind::Fuel | FailKind::Time), "{fail:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn a_memory_hog_is_stopped_at_the_memory_limit() {
    let built = build(app_source("hog.rs"), &[]);
    assert!(built.ok, "{:?}", built.diagnostics);
    let mut broker = MemBroker::default();
    let limits = RunLimits {
        memory_bytes: 16 * 1024 * 1024,
        ..small_limits()
    };
    let r = run(&built.component_b64.unwrap(), json!({}), &[], limits, &mut broker);
    let fail = r.result.expect_err("must not finish");
    assert_eq!(fail.kind, FailKind::Memory, "{fail:?}");
}

#[test]
fn privileged_calls_are_capped_per_run() {
    let built = build(app_source("chatty.rs"), &[]);
    assert!(built.ok, "{:?}", built.diagnostics);
    let mut broker = MemBroker::default();
    let limits = RunLimits {
        max_host_calls: 50,
        ..small_limits()
    };
    let r = run(&built.component_b64.unwrap(), json!({}), &["storage"], limits, &mut broker);
    let fail = r.result.expect_err("must not finish");
    assert_eq!(fail.kind, FailKind::Limit, "{fail:?}");
    assert!(broker.calls.len() <= 50);
}

#[test]
fn an_ungranted_capability_prevents_the_run_entirely() {
    let built = build(app_source("classify.rs"), &[]);
    assert!(built.ok, "{:?}", built.diagnostics);
    let report = built.report.unwrap();
    assert!(report.capabilities.contains(&"ai".to_string()));
    assert!(report.capabilities.contains(&"notify".to_string()));
    let wasm = built.component_b64.unwrap();
    let mut broker = MemBroker::default();
    // Storage only: the AI import is not granted, so the component is refused before it starts.
    let r = run(&wasm, json!({ "action": "go", "inputs": { "text": "lunch" } }), &["storage"], small_limits(), &mut broker);
    let fail = r.result.expect_err("must be refused");
    assert_eq!(fail.kind, FailKind::Invalid, "{fail:?}");
    assert!(fail.message.contains("permission"), "{}", fail.message);
    assert!(broker.calls.is_empty());
}

#[test]
fn ai_results_flow_through_the_broker_and_denials_stop_the_run() {
    let built = build(app_source("classify.rs"), &[]);
    let wasm = built.component_b64.unwrap();
    let mut broker = MemBroker {
        ai_reply: Some("{\"text\":\"Rent\"}".into()),
        ..Default::default()
    };
    let granted = ["ai", "notify"];
    let r = run(&wasm, json!({ "action": "go", "inputs": { "text": "monthly payment" } }), &granted, small_limits(), &mut broker);
    let out: Value = serde_json::from_str(&r.result.expect("ran")).unwrap();
    assert_eq!(out["model"]["label"], "Rent");
    assert_eq!(broker.calls.iter().filter(|c| *c == "ai.complete").count(), 2);

    let mut broker = MemBroker {
        deny_notify: true,
        ..Default::default()
    };
    let r = run(&wasm, json!({ "action": "go", "inputs": { "text": "x" } }), &granted, small_limits(), &mut broker);
    assert_eq!(r.result.expect_err("denied").kind, FailKind::Denied);
}

#[test]
fn a_turned_off_capability_fails_softly_and_never_reaches_the_server() {
    let built = build(app_source("tip.rs"), &[]);
    let wasm = built.component_b64.unwrap();
    let mut broker = MemBroker::default();
    // Storage is declined, not granted: the app still opens (reads come back empty) ...
    let init = run_with_declined(&wasm, json!({ "action": "init", "trigger": "init" }), &[], &["storage"], &mut broker);
    let out: Value = serde_json::from_str(&init.result.expect("init ran")).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["model"]["count"], 0);
    // ... and a write is an error the app can report, not a crash.
    let calc = run_with_declined(
        &wasm,
        json!({ "action": "calc", "inputs": { "bill": "84.50", "pct": 20 } }),
        &[],
        &["storage"],
        &mut broker,
    );
    let out: Value = serde_json::from_str(&calc.result.expect("calc ran")).unwrap();
    assert_eq!(out["ok"], false, "{out}");
    assert!(out["error"].as_str().unwrap_or("").contains("turned off"), "{out}");
    // Nothing was ever sent to the server's broker.
    assert!(broker.calls.is_empty(), "{:?}", broker.calls);
    assert!(broker.store.is_empty());
    // Neither granted nor declined is still refused outright.
    let r = run_with_declined(&wasm, json!({ "action": "init" }), &[], &[], &mut broker);
    assert_eq!(r.result.expect_err("refused").kind, FailKind::Invalid);
}

#[test]
fn the_validator_rejects_components_with_foreign_imports() {
    // A component importing something that is not a Chalk interface, built by hand.
    let wat = r#"(component (import "wasi:cli/environment@0.2.0" (instance)))"#;
    let bytes = wat_to_bytes(wat);
    let engine = chalk_sandbox::engine::engine().unwrap();
    let err = chalk_sandbox::validate::inspect(&engine, &bytes, 1 << 20, None, BuildKind::App).err().expect("rejected");
    assert!(err.contains("not part of the Chalk Build interface"), "{err}");
    // And one that imports nothing but exports nothing useful.
    let bytes = wat_to_bytes("(component)");
    let err = chalk_sandbox::validate::inspect(&engine, &bytes, 1 << 20, None, BuildKind::App).err().expect("rejected");
    assert!(err.contains("does not export"), "{err}");
    // Not a component at all.
    assert!(chalk_sandbox::validate::inspect(&engine, b"hello", 1 << 20, None, BuildKind::App).is_err());
}

fn wat_to_bytes(wat: &str) -> Vec<u8> {
    wat::parse_str(wat).expect("valid wat")
}
