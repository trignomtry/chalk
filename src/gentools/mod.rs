//! Generated tools: capabilities Chalk creates for itself, validates in the sandbox, registers
//! with the person's permission, and reuses in every conversation. See `docs/CHALK_TOOLS.md`.
//!
//! Tools are Chalk's own callable capabilities; a Bit (`src/build/`) is an app for the person.
//! They share the sandbox pipeline and nothing else: this module has its own store, broker,
//! generation pipeline, agent tools and API.

pub mod api;

#[cfg(test)]
mod e2e_tests;
pub mod broker;
pub mod generate;
pub mod net;
pub mod prompts;
pub mod runtime;
pub mod schema;
pub mod spec;
pub mod store;
pub mod tools;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::Mutex as AsyncMutex;

use store::ToolStore;

/// Chalk's tool workshop: the per-original store plus one run lock per tool, so runs of the
/// same tool are serialised (concurrent runs see each other's committed storage in order).
pub struct ToolHub {
    pub store: ToolStore,
    locks: Mutex<HashMap<(String, String), Arc<AsyncMutex<()>>>>,
}

impl ToolHub {
    pub fn open(root: &Path) -> ToolHub {
        let store = ToolStore::open(root).unwrap_or_else(|e| {
            eprintln!("Could not open the tools data: {e}");
            std::process::exit(1);
        });
        ToolHub { store, locks: Mutex::new(HashMap::new()) }
    }

    pub fn run_lock(&self, user: &str, id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry((user.to_string(), id.to_string()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }
}
