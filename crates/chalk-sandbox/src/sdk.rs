//! The Chalk SDK as shipped inside the builder.
//!
//! The SDK and the approved packages are plain Rust source embedded in this binary. They are
//! compiled with the same `rustc` as applications, into a directory that applications can only
//! *read*; each build verifies the compiled libraries against a manifest before using them.
//! Applications cannot supply or replace any of it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::policy::{ABI_VERSION, SDK_VERSION};

struct Source {
    krate: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const SOURCES: &[Source] = &[
    Source {
        krate: "chalk_sdk",
        files: &[
            ("lib.rs", include_str!("../sdk/chalk_sdk/lib.rs")),
            ("bindings.rs", include_str!("../sdk/chalk_sdk/bindings.rs")),
            ("chart.rs", include_str!("../sdk/chalk_sdk/chart.rs")),
            ("http.rs", include_str!("../sdk/chalk_sdk/http.rs")),
            ("json.rs", include_str!("../sdk/chalk_sdk/json.rs")),
            ("math.rs", include_str!("../sdk/chalk_sdk/math.rs")),
            ("rt.rs", include_str!("../sdk/chalk_sdk/rt.rs")),
            ("runtime.rs", include_str!("../sdk/chalk_sdk/runtime.rs")),
            ("time.rs", include_str!("../sdk/chalk_sdk/time.rs")),
        ],
    },
    Source {
        krate: "chalk_csv",
        files: &[("lib.rs", include_str!("../sdk/chalk_csv/lib.rs"))],
    },
    Source {
        krate: "chalk_stats",
        files: &[("lib.rs", include_str!("../sdk/chalk_stats/lib.rs"))],
    },
];

/// The WIT file the SDK bindings were generated from. The builder embeds *this* copy into every
/// component, never anything the application claims about itself.
pub const WIT: &str = include_str!("../wit/chalk-build.wit");

#[derive(Serialize, Deserialize)]
struct Manifest {
    sdk_version: String,
    abi_version: String,
    /// `rustc -vV` of the compiler that built the libraries.
    rustc: String,
    /// Hash over all SDK source files and the compiler identity.
    source_hash: String,
    /// `file name → sha256` of every compiled library.
    libs: Vec<(String, String)>,
}

/// Hash of the embedded sources plus the compiler identity. A change in either rebuilds the SDK.
pub fn source_hash(rustc_version: &str) -> String {
    let mut h = Sha256::new();
    h.update(SDK_VERSION.as_bytes());
    h.update(ABI_VERSION.as_bytes());
    h.update(rustc_version.as_bytes());
    h.update(WIT.as_bytes());
    for s in SOURCES {
        for (name, text) in s.files {
            h.update(s.krate.as_bytes());
            h.update(name.as_bytes());
            h.update(text.as_bytes());
        }
    }
    hex(&h.finalize())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_sha256(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(hex(&Sha256::digest(&bytes)))
}

fn rustc_version(rustc: &Path, sysroot: &Path) -> Result<String, String> {
    let out = Command::new(rustc)
        .arg("--sysroot")
        .arg(sysroot)
        .arg("-vV")
        .env_clear()
        .output()
        .map_err(|e| format!("could not run rustc: {e}"))?;
    if !out.status.success() {
        return Err("rustc -vV failed".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Directory holding the compiled libraries inside `sdk_dir`.
pub fn lib_dir(sdk_dir: &Path) -> PathBuf {
    sdk_dir.join("lib")
}

pub fn rlib_path(sdk_dir: &Path, krate: &str) -> PathBuf {
    lib_dir(sdk_dir).join(format!("lib{krate}.rlib"))
}

/// Compiles the SDK and approved packages into `sdk_dir` unless they are already current.
pub fn prepare(sdk_dir: &Path, rustc: &Path, sysroot: &Path) -> Result<bool, String> {
    let version = rustc_version(rustc, sysroot)?;
    let want = source_hash(&version);
    if let Ok(text) = fs::read_to_string(sdk_dir.join("MANIFEST.json")) {
        if let Ok(m) = serde_json::from_str::<Manifest>(&text) {
            if m.source_hash == want
                && m.libs
                    .iter()
                    .all(|(f, h)| file_sha256(&lib_dir(sdk_dir).join(f)).as_deref() == Ok(h.as_str()))
            {
                return Ok(false);
            }
        }
    }
    let src_root = sdk_dir.join("src");
    let lib = lib_dir(sdk_dir);
    let _ = fs::remove_dir_all(&src_root);
    let _ = fs::remove_dir_all(&lib);
    fs::create_dir_all(&lib).map_err(|e| format!("create {}: {e}", lib.display()))?;
    for s in SOURCES {
        let dir = src_root.join(s.krate);
        fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        for (name, text) in s.files {
            fs::write(dir.join(name), text).map_err(|e| format!("write {}: {e}", dir.join(name).display()))?;
        }
        let out = Command::new(rustc)
            .arg("--sysroot")
            .arg(sysroot)
            .args(["--edition", "2021", "--crate-type", "rlib", "--crate-name", s.krate])
            .args(["--target", "wasm32-unknown-unknown"])
            .args(["-C", "opt-level=s", "-C", "panic=abort", "-C", "debuginfo=0"])
            .args(["--cap-lints", "allow"])
            .arg("-L")
            .arg(format!("dependency={}", lib.display()))
            .arg("--out-dir")
            .arg(&lib)
            .arg(dir.join("lib.rs"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", sdk_dir)
            .output()
            .map_err(|e| format!("could not run rustc for {}: {e}", s.krate))?;
        if !out.status.success() {
            return Err(format!(
                "building {} failed:\n{}",
                s.krate,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    let mut libs = Vec::new();
    for s in SOURCES {
        let name = format!("lib{}.rlib", s.krate);
        let hash = file_sha256(&lib.join(&name))?;
        libs.push((name, hash));
    }
    let manifest = Manifest {
        sdk_version: SDK_VERSION.into(),
        abi_version: ABI_VERSION.into(),
        rustc: version,
        source_hash: want,
        libs,
    };
    fs::write(
        sdk_dir.join("MANIFEST.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Verifies that the compiled libraries are exactly what `prepare` produced.
pub fn verify(sdk_dir: &Path) -> Result<(), String> {
    let text = fs::read_to_string(sdk_dir.join("MANIFEST.json"))
        .map_err(|_| "the Chalk SDK has not been prepared".to_string())?;
    let m: Manifest = serde_json::from_str(&text).map_err(|e| format!("bad SDK manifest: {e}"))?;
    for (file, hash) in &m.libs {
        let actual = file_sha256(&lib_dir(sdk_dir).join(file))?;
        if &actual != hash {
            return Err(format!("SDK library {file} does not match its manifest"));
        }
    }
    Ok(())
}
