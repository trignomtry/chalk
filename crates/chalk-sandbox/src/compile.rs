//! The build driver. It runs *inside* the OS sandbox started by the launcher, so everything
//! here — including `rustc` and the component encoder parsing the compiler's output — happens
//! with no network, no secrets and write access to one scratch directory only.
//!
//! Pipeline: source policy → `rustc` (no Cargo, no build scripts, no procedural macros, only the
//! SDK and approved packages as dependencies) → wrap the core module as a component against the
//! trusted WIT → validate the component (against the request's [`BuildKind`]) → return it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use base64::encode as b64;
use serde_json::Value;

use crate::launcher::run_collect;
use crate::lint;
use crate::policy::{BuildLimits, is_approved_package};
use crate::protocol::{BuildRequest, BuildResponse, Diagnostic};
use crate::sdk;
use crate::validate;

/// Where the tools and libraries are, as told to the driver by the launcher.
#[derive(Clone, Debug)]
pub struct Env {
    pub rustc: PathBuf,
    pub sysroot: PathBuf,
    pub sdk_dir: PathBuf,
    pub scratch: PathBuf,
}

/// Turns a compiled core module into a component using the **trusted** WIT embedded in this
/// binary. Whatever description of itself the module carries is replaced, not trusted.
pub fn componentize(core: &[u8]) -> Result<Vec<u8>, String> {
    use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
    use wit_parser::Resolve;

    let mut resolve = Resolve::default();
    let pkg = resolve
        .push_str("chalk-build.wit", sdk::WIT)
        .map_err(|e| format!("internal: bad WIT: {e:#}"))?;
    let world = resolve
        .select_world(&[pkg], Some("chalk-app"))
        .map_err(|e| format!("internal: no world: {e:#}"))?;
    let mut module = strip_component_type_sections(core)?;
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
        .map_err(|e| format!("internal: could not embed the interface: {e:#}"))?;
    ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .map_err(|e| {
            format!("The program does not match the Chalk Build interface (did you use `chalk_sdk::export!`?): {e:#}")
        })?
        .encode()
        .map_err(|e| format!("The program could not be turned into a component: {e:#}"))
}

/// Copies a core module without any `component-type*` custom sections.
fn strip_component_type_sections(core: &[u8]) -> Result<Vec<u8>, String> {
    use wasmparser::{Parser, Payload};
    if core.len() < 8 || &core[..4] != b"\0asm" {
        return Err("The compiler did not produce a WebAssembly module.".into());
    }
    let mut out = core[..8].to_vec();
    for payload in Parser::new(0).parse_all(core) {
        let payload = payload.map_err(|e| format!("The compiled module is malformed: {e}"))?;
        let skip = matches!(&payload, Payload::CustomSection(c) if c.name().starts_with("component-type"));
        if let Some((id, range)) = payload.as_section() {
            if skip {
                continue;
            }
            let range = range.start as usize..range.end as usize;
            out.push(id);
            let mut n = range.len();
            loop {
                let mut byte = (n & 0x7f) as u8;
                n >>= 7;
                if n != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if n == 0 {
                    break;
                }
            }
            out.extend_from_slice(&core[range]);
        }
    }
    Ok(out)
}

fn rustc_command(env: &Env, req: &BuildRequest, src: &Path, out: &Path, limits: &BuildLimits) -> Command {
    let lib = sdk::lib_dir(&env.sdk_dir);
    let mut cmd = Command::new(&env.rustc);
    cmd.arg("--sysroot")
        .arg(&env.sysroot)
        .args(["--edition", "2021"])
        .args(["--crate-type", "cdylib", "--crate-name", "chalk_app"])
        .args(["--target", "wasm32-unknown-unknown"])
        .args(["-C", "opt-level=s", "-C", "panic=abort", "-C", "lto=fat"])
        .args(["-C", "codegen-units=1", "-C", "strip=symbols"])
        // A bounded memory declaration; the runner enforces its own cap on top.
        .args(["-C", "link-arg=--max-memory=134217728"])
        .args(["-C", "link-arg=-zstack-size=524288"])
        .args(["--error-format=json", "--color", "never"])
        .arg("-L")
        .arg(format!("dependency={}", lib.display()))
        .arg("--extern")
        .arg(format!("chalk_sdk={}", sdk::rlib_path(&env.sdk_dir, "chalk_sdk").display()));
    for p in &req.packages {
        let krate = format!("chalk_{p}");
        cmd.arg("--extern")
            .arg(format!("{krate}={}", sdk::rlib_path(&env.sdk_dir, &krate).display()));
    }
    cmd.arg("-o").arg(out).arg(src);
    cmd.current_dir(&env.scratch)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &env.scratch)
        .env("TMPDIR", &env.scratch)
        .env("LC_ALL", "C");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let cpu = limits.compile_secs;
        // SAFETY: only async-signal-safe libc calls between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                let set = |res: i32, v: u64| {
                    let lim = libc::rlimit {
                        rlim_cur: v as libc::rlim_t,
                        rlim_max: v as libc::rlim_t,
                    };
                    libc::setrlimit(res as _, &lim);
                };
                set(libc::RLIMIT_CPU as i32, cpu);
                set(libc::RLIMIT_FSIZE as i32, 256 * 1024 * 1024);
                set(libc::RLIMIT_NOFILE as i32, 512);
                set(libc::RLIMIT_CORE as i32, 0);
                #[cfg(target_os = "linux")]
                set(libc::RLIMIT_AS as i32, 8u64 * 1024 * 1024 * 1024);
                Ok(())
            });
        }
    }
    cmd
}

/// Turns rustc's JSON diagnostics into short, model-friendly messages.
fn parse_diagnostics(stderr: &str, max_bytes: u64) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for line in stderr.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let level = v["level"].as_str().unwrap_or("");
        if !matches!(level, "error" | "warning") || v["message"].as_str().is_none() {
            continue;
        }
        if v["message"].as_str().is_some_and(|m| m.starts_with("aborting due to") || m.contains("warning emitted") || m.contains("warnings emitted")) {
            continue;
        }
        let rendered = v["rendered"].as_str().unwrap_or(v["message"].as_str().unwrap_or(""));
        let line_no = v["spans"]
            .as_array()
            .and_then(|s| s.iter().find(|s| s["is_primary"].as_bool() == Some(true)))
            .and_then(|s| s["line_start"].as_u64())
            .map(|n| n as u32);
        let text: String = rendered.chars().take(1400).collect();
        // The scratch path is not interesting to anyone.
        let d = Diagnostic {
            level: level.to_string(),
            message: text.trim().to_string(),
            line: line_no,
        };
        if level == "error" {
            errors.push(d);
        } else {
            warnings.push(d);
        }
    }
    errors.truncate(8);
    warnings.truncate(3);
    let mut out = errors;
    out.extend(warnings);
    let mut budget = max_bytes as usize;
    out.retain(|d| {
        if d.message.len() > budget {
            return false;
        }
        budget -= d.message.len();
        true
    });
    out
}

/// Runs the whole pipeline for one request.
pub fn build(env: &Env, req: BuildRequest) -> BuildResponse {
    let started = Instant::now();
    let limits = req.limits.clone().unwrap_or_default();

    let mut policy = lint::check(&req.source, limits.max_source_bytes);
    for p in &req.packages {
        if !is_approved_package(p) {
            policy.push(Diagnostic {
                level: "policy".into(),
                message: format!("`{p}` is not an approved package."),
                line: None,
            });
        }
    }
    if !policy.is_empty() {
        return BuildResponse::rejected(policy);
    }
    if let Err(e) = sdk::verify(&env.sdk_dir) {
        return BuildResponse::failure(format!("The Chalk SDK failed its integrity check: {e}"));
    }

    let src = env.scratch.join("app.rs");
    let out = env.scratch.join("app.wasm");
    if let Err(e) = std::fs::write(&src, &req.source) {
        return BuildResponse::failure(format!("could not write the source: {e}"));
    }
    let cmd = rustc_command(env, &req, &src, &out, &limits);
    let (_stdout, stderr, timed_out) = match run_collect(cmd, b"", 1 << 20, Duration::from_secs(limits.compile_secs)) {
        Ok(r) => r,
        Err(e) => return BuildResponse::failure(e),
    };
    if timed_out {
        return BuildResponse::rejected(vec![Diagnostic {
            level: "error".into(),
            message: format!("Compiling took longer than {} seconds and was stopped. Simplify the program.", limits.compile_secs),
            line: None,
        }]);
    }
    let diagnostics = parse_diagnostics(&stderr, limits.max_diagnostics_bytes);
    let core = match std::fs::read(&out) {
        Ok(b) if !b.is_empty() => b,
        _ => {
            let mut diagnostics = diagnostics;
            if diagnostics.iter().all(|d| d.level != "error") {
                diagnostics.push(Diagnostic {
                    level: "error".into(),
                    message: "The compiler failed without a diagnostic.".into(),
                    line: None,
                });
            }
            return BuildResponse::rejected(diagnostics);
        }
    };
    let component = match componentize(&core) {
        Ok(c) => c,
        Err(e) => {
            return BuildResponse::rejected(vec![Diagnostic {
                level: "error".into(),
                message: e,
                line: None,
            }]);
        }
    };
    let engine = match crate::engine::engine() {
        Ok(e) => e,
        Err(e) => return BuildResponse::failure(e),
    };
    match validate::inspect(&engine, &component, limits.max_component_bytes, None, req.kind) {
        Ok((_c, report)) => BuildResponse {
            ok: true,
            component_b64: Some(b64(&component)),
            report: Some(report),
            diagnostics,
            error: None,
            rustc: Some(
                Command::new(&env.rustc)
                    .arg("--sysroot")
                    .arg(&env.sysroot)
                    .arg("--version")
                    .env_clear()
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default(),
            ),
            millis: started.elapsed().as_millis() as u64,
        },
        Err(e) => BuildResponse::rejected(vec![Diagnostic {
            level: "policy".into(),
            message: e,
            line: None,
        }]),
    }
}
