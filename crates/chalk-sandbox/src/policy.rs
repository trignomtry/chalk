//! Capabilities, limits and the allow-lists that define what a Chalk Build application is.
//!
//! This module has no heavy dependencies on purpose: the Chalk server links it to know which
//! permissions exist and what the default limits are, while the isolated builder and runner use
//! the very same definitions to enforce them.

use serde::{Deserialize, Serialize};

/// The interface package version applications are built against (`chalk:build@1.0.0`).
pub const ABI_VERSION: &str = "1.0.0";
/// The Chalk SDK version served to applications.
pub const SDK_VERSION: &str = "1.0.0";
/// The WIT package namespace. Anything imported from elsewhere is rejected.
pub const WIT_PACKAGE: &str = "chalk:build";

/// A privilege that must be granted before an application can use it.
///
/// `log`, `clock` and `random` are always available because they cannot reach anything outside
/// the application. Everything else is a capability the person approves when the app is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    /// Private key-value storage.
    Storage,
    /// Calls to Chalk's model.
    Ai,
    /// Notifications to the owner.
    Notify,
    /// Scheduled runs of the application itself.
    Schedule,
    /// Reviewed, read-only Chalk data sources (calendar events).
    Integrations,
}

impl Capability {
    pub const ALL: [Capability; 5] = [
        Capability::Storage,
        Capability::Ai,
        Capability::Notify,
        Capability::Schedule,
        Capability::Integrations,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Capability::Storage => "storage",
            Capability::Ai => "ai",
            Capability::Notify => "notify",
            Capability::Schedule => "schedule",
            Capability::Integrations => "integrations",
        }
    }

    pub fn from_id(id: &str) -> Option<Capability> {
        Capability::ALL
            .into_iter()
            .find(|c| c.id() == id.trim().to_ascii_lowercase())
    }

    /// The WIT interface that exposes this capability.
    pub fn interface(self) -> &'static str {
        self.id()
    }

    /// Short human description shown on the approval card.
    pub fn describe(self) -> &'static str {
        match self {
            Capability::Storage => "Keep its own data on your account",
            Capability::Ai => "Ask Chalk's AI to read or sort text (counts toward your usage)",
            Capability::Notify => "Send you notifications",
            Capability::Schedule => "Run on a schedule in the background",
            Capability::Integrations => "Read your calendar (read-only)",
        }
    }
}

/// How an import in a compiled component is treated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportClass {
    /// Always available (`log`, `clock`, `random`).
    Always,
    /// Available only when the capability is granted.
    Needs(Capability),
    /// Not part of the interface. The component is rejected.
    Forbidden,
}

/// The full import name of an interface: `chalk:build/storage@1.0.0`.
pub fn interface_import_name(iface: &str) -> String {
    format!("{WIT_PACKAGE}/{iface}@{ABI_VERSION}")
}

/// The only export a component may have.
pub fn app_export_name() -> String {
    interface_import_name("app")
}

pub fn classify_import(name: &str) -> ImportClass {
    for always in ["log", "clock", "random"] {
        if name == interface_import_name(always) {
            return ImportClass::Always;
        }
    }
    for cap in Capability::ALL {
        if name == interface_import_name(cap.interface()) {
            return ImportClass::Needs(cap);
        }
    }
    ImportClass::Forbidden
}

/// Reviewed optional packages an application may link. Each is a small, dependency-free library
/// compiled by the builder from source it carries itself; nothing else can be linked.
pub const APPROVED_PACKAGES: &[(&str, &str)] = &[
    ("csv", "Parse and write CSV text"),
    ("stats", "Moving averages, correlation, histograms, fuzzy matching"),
];

pub fn is_approved_package(name: &str) -> bool {
    APPROVED_PACKAGES.iter().any(|(n, _)| *n == name)
}

/// Resource limits for one run of an application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLimits {
    /// WebAssembly instruction budget (roughly one unit per instruction).
    pub fuel: u64,
    /// Maximum linear memory in bytes.
    pub memory_bytes: u64,
    /// Wall-clock ceiling for the sandboxed process, in milliseconds. The runner enforces it
    /// for pure computation; the server also enforces an overall deadline including host calls.
    pub wall_ms: u64,
    /// Maximum size of the returned JSON.
    pub max_output_bytes: u64,
    /// Maximum privileged calls (storage, AI, …) in one run.
    pub max_host_calls: u32,
}

impl Default for RunLimits {
    fn default() -> Self {
        RunLimits {
            fuel: 1_500_000_000,
            memory_bytes: 64 * 1024 * 1024,
            wall_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            max_host_calls: 400,
        }
    }
}

/// Limits for compiling and accepting one application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildLimits {
    pub max_source_bytes: u64,
    pub max_component_bytes: u64,
    /// Wall-clock ceiling for the compiler, in seconds.
    pub compile_secs: u64,
    pub max_diagnostics_bytes: u64,
}

impl Default for BuildLimits {
    fn default() -> Self {
        BuildLimits {
            max_source_bytes: 128 * 1024,
            max_component_bytes: 4 * 1024 * 1024,
            compile_secs: 120,
            max_diagnostics_bytes: 12 * 1024,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_are_classified() {
        assert_eq!(classify_import("chalk:build/log@1.0.0"), ImportClass::Always);
        assert_eq!(
            classify_import("chalk:build/ai@1.0.0"),
            ImportClass::Needs(Capability::Ai)
        );
        assert_eq!(
            classify_import("wasi:cli/environment@0.2.0"),
            ImportClass::Forbidden
        );
        assert_eq!(
            classify_import("chalk:build/storage@2.0.0"),
            ImportClass::Forbidden
        );
        assert_eq!(classify_import("chalk:build/app@1.0.0"), ImportClass::Forbidden);
    }

    #[test]
    fn capability_ids_round_trip() {
        for c in Capability::ALL {
            assert_eq!(Capability::from_id(c.id()), Some(c));
        }
        assert_eq!(Capability::from_id("shell"), None);
    }
}
