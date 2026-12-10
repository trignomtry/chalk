//! `chalk-sandbox`: the isolated helper for Chalk Build.
//!
//! ```text
//! chalk-sandbox prepare-sdk --rustc R --sysroot S --sdk-dir D --scratch T   compile the SDK
//! chalk-sandbox build       --rustc R --sysroot S --sdk-dir D --scratch T   stdin: BuildRequest
//! chalk-sandbox validate    [--kind app|tool]                              stdin: component
//! chalk-sandbox run                                                        stdin: RunStart…
//! chalk-sandbox serve --listen ADDR --token T [--rustc … --exe …]         remote builder
//! ```
//!
//! The Chalk server starts `build` and `run` under an OS sandbox with a cleared environment; this
//! binary never reads Chalk's data or configuration.
//!
//! `validate --kind` says what the program is (default `app`, i.e. a Bit): a `tool` may import
//! `network` but not `notify` or `schedule`; an `app` is the reverse. `build` and `run` read the
//! same kind from the `kind` field of their JSON request.

use std::io::Read;
use std::path::PathBuf;

use chalk_sandbox::compile::{self, Env};
use chalk_sandbox::launcher::{LocalBuilder, Toolchain};
use chalk_sandbox::policy::BuildKind;
use chalk_sandbox::protocol::{BuildRequest, BuildResponse, ValidateResponse};
use chalk_sandbox::{runner, sdk, serve, validate};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn env_from(args: &[String]) -> Result<Env, String> {
    let need = |n: &str| arg(args, n).map(PathBuf::from).ok_or_else(|| format!("missing {n}"));
    Ok(Env {
        rustc: need("--rustc")?,
        sysroot: need("--sysroot")?,
        sdk_dir: need("--sdk-dir")?,
        scratch: need("--scratch")?,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("prepare-sdk") => prepare(&args),
        Some("build") => build(&args),
        Some("validate") => validate_cmd(&args),
        Some("run") => runner::run_main(),
        Some("serve") => serve_cmd(&args),
        _ => {
            eprintln!("usage: chalk-sandbox <prepare-sdk|build|validate [--kind app|tool]|run|serve> …");
            2
        }
    };
    std::process::exit(code);
}

fn prepare(args: &[String]) -> i32 {
    let env = match env_from(args) {
        Ok(e) => e,
        Err(e) => {
            println!("{}", serde_json::json!({ "ok": false, "error": e }));
            return 2;
        }
    };
    match sdk::prepare(&env.sdk_dir, &env.rustc, &env.sysroot) {
        Ok(rebuilt) => {
            println!(
                "{}",
                serde_json::json!({ "ok": true, "message": if rebuilt { "SDK compiled" } else { "SDK is current" } })
            );
            0
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "ok": false, "error": e }));
            1
        }
    }
}

fn build(args: &[String]) -> i32 {
    let respond = |r: &BuildResponse| println!("{}", serde_json::to_string(r).unwrap_or_default());
    let env = match env_from(args) {
        Ok(e) => e,
        Err(e) => {
            respond(&BuildResponse::failure(e));
            return 2;
        }
    };
    let mut input = Vec::new();
    if std::io::stdin().take(1 << 20).read_to_end(&mut input).is_err() {
        respond(&BuildResponse::failure("could not read the request"));
        return 2;
    }
    let request: BuildRequest = match serde_json::from_slice(&input) {
        Ok(r) => r,
        Err(e) => {
            respond(&BuildResponse::failure(format!("bad request: {e}")));
            return 2;
        }
    };
    respond(&compile::build(&env, request));
    0
}

fn validate_cmd(args: &[String]) -> i32 {
    // An unknown kind is an error, never a silent default: the caller asked for something specific.
    let kind = match arg(args, "--kind") {
        None => BuildKind::App,
        Some(k) => match BuildKind::from_id(&k) {
            Some(k) => k,
            None => {
                let response = ValidateResponse {
                    ok: false,
                    report: None,
                    error: Some(format!("unknown --kind `{k}`: use `app` or `tool`")),
                };
                println!("{}", serde_json::to_string(&response).unwrap_or_default());
                return 2;
            }
        },
    };
    let mut bytes = Vec::new();
    let _ = std::io::stdin().take(16 * 1024 * 1024).read_to_end(&mut bytes);
    let result = crate_engine()
        .and_then(|e| validate::inspect(&e, &bytes, 8 * 1024 * 1024, None, kind).map(|(_, r)| r));
    let response = match result {
        Ok(report) => ValidateResponse {
            ok: true,
            report: Some(report),
            error: None,
        },
        Err(e) => ValidateResponse {
            ok: false,
            report: None,
            error: Some(e),
        },
    };
    println!("{}", serde_json::to_string(&response).unwrap_or_default());
    0
}

fn crate_engine() -> Result<wasmtime::Engine, String> {
    chalk_sandbox::engine::engine()
}

fn serve_cmd(args: &[String]) -> i32 {
    let (Some(addr), Some(token)) = (arg(args, "--listen"), arg(args, "--token")) else {
        eprintln!("serve needs --listen ADDR and --token TOKEN");
        return 2;
    };
    let exe = std::env::current_exe().unwrap_or_default();
    let work = arg(args, "--work-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("chalk-builder"));
    let toolchain = match Toolchain::discover(&std::env::current_dir().unwrap_or_default()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let builder = LocalBuilder {
        exe,
        toolchain,
        sdk_dir: work.join("sdk"),
        work_dir: work.join("work"),
    };
    if let Err(e) = builder.prepare() {
        eprintln!("could not prepare the SDK: {e}");
        return 2;
    }
    match serve::run(&addr, &token, builder) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
