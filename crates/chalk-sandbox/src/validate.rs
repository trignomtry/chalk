//! Artifact validation.
//!
//! A component is only ever run after it passes this. Compiling successfully proves nothing
//! about safety, so the checks here are independent of how the component was produced:
//!
//! 1. it is a well-formed WebAssembly *component* under the restricted feature set;
//! 2. every import is one of Chalk's own versioned interfaces, and every one that needs a
//!    capability is granted;
//! 3. it exports exactly `chalk:build/app@1.0.0` with a single `handle` function;
//! 4. it is within the size limit.
//!
//! The same function runs in the builder, in the server's validation step and again in the runner
//! immediately before instantiation.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use wasmtime::Engine;
use wasmtime::component::{Component, types::ComponentItem};

use crate::policy::{
    ABI_VERSION, Capability, ImportClass, SDK_VERSION, app_export_name, classify_import,
};
use crate::protocol::ArtifactReport;
use crate::sdk::hex;

/// Inspects `bytes`, compiling it under the restricted engine. `granted` (when given) lists the
/// capabilities the application may use; imports needing any other capability are an error.
pub fn inspect(
    engine: &Engine,
    bytes: &[u8],
    max_bytes: u64,
    granted: Option<&BTreeSet<Capability>>,
) -> Result<(Component, ArtifactReport), String> {
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "The compiled application is {} bytes; the limit is {max_bytes}.",
            bytes.len()
        ));
    }
    if bytes.len() < 8 || &bytes[..4] != b"\0asm" {
        return Err("The artifact is not a WebAssembly binary.".into());
    }
    let component = Component::new(engine, bytes)
        .map_err(|e| format!("The artifact is not a valid component: {e:#}"))?;
    let ty = component.component_type();

    let mut imports = Vec::new();
    let mut caps: BTreeSet<Capability> = BTreeSet::new();
    for (name, _) in ty.imports(engine) {
        imports.push(name.to_string());
        match classify_import(name) {
            ImportClass::Always => {}
            ImportClass::Needs(cap) => {
                if let Some(g) = granted {
                    if !g.contains(&cap) {
                        return Err(format!(
                            "The application imports `{name}`, which needs the `{}` permission that was not granted.",
                            cap.id()
                        ));
                    }
                }
                caps.insert(cap);
            }
            ImportClass::Forbidden => {
                return Err(format!(
                    "The application imports `{name}`, which is not part of the Chalk Build interface."
                ));
            }
        }
    }

    let mut exports = Vec::new();
    for (name, ext) in ty.exports(engine) {
        exports.push(name.to_string());
        if name != app_export_name() {
            return Err(format!("The application exports `{name}`; only `{}` is allowed.", app_export_name()));
        }
        match ext.ty {
            ComponentItem::ComponentInstance(inst) => {
                let funcs: Vec<String> = inst.exports(engine).map(|(n, _)| n.to_string()).collect();
                if funcs != ["handle"] {
                    return Err(format!(
                        "`{name}` must export exactly one function, `handle` (found: {}).",
                        funcs.join(", ")
                    ));
                }
            }
            _ => return Err(format!("`{name}` must be an interface instance.")),
        }
    }
    if exports.is_empty() {
        return Err(format!(
            "The application does not export `{}`. Did you call `chalk_sdk::export!`?",
            app_export_name()
        ));
    }

    imports.sort();
    let report = ArtifactReport {
        size_bytes: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
        imports,
        exports,
        capabilities: caps.iter().map(|c| c.id().to_string()).collect(),
        abi_version: ABI_VERSION.into(),
        sdk_version: SDK_VERSION.into(),
    };
    Ok((component, report))
}
