//! Hierarchical, segmented, independently retrievable memory. See `docs/MEMORY.md`.
//!
//! * `store`    segmented JSON files, per-user lock, atomic writes, tombstones
//! * `model`    entries, scopes, categories, visibility
//! * `index`    the compact index (category -> subcategory)
//! * `text`     tokenising, stemming, trigrams, keyword extraction
//! * `search`   fielded BM25 + trigram fuzzy index
//! * `interpret` request understanding behind a `QueryInterpreter` trait
//! * `access`   reader scopes and the privacy policy
//! * `retrieve` the hybrid retriever (candidates, ranking, cross-category, second pass)
//! * `prompt`   what goes into a model prompt
//! * `migrate`  one-time, validated import of the legacy `memory.md` files
//! * `view`     Markdown view and reconciliation for `/api/memory-file`
//! * `tools`    the bodies of the `remember` / `search_memory` / ... tools
//! * `api`      JSON routes for the memory controls

#![allow(dead_code)]

use std::{io, path::Path};

pub mod access;
pub mod cues;
pub mod api;
pub mod index;
pub mod interpret;
pub mod migrate;
pub mod model;
pub mod prompt;
pub mod retrieve;
pub mod search;
pub mod store;
pub mod text;
pub mod tools;
pub mod view;

pub use api::routes;

use access::{Corpus, ThreadInfo};
use store::{MemStore, Txn};

/// Everything the retriever needs, loaded under the user's lock.
pub fn corpus_in(t: &mut Txn, threads: &[ThreadInfo]) -> io::Result<Corpus> {
    Ok(Corpus {
        entries: t.all_entries()?,
        threads: threads.to_vec(),
    })
}

/// Run `f` under the user's lock after making sure the store is current with the legacy
/// files. Returns `None` when the store is not (yet) the source of truth for this person, for
/// example because migration did not validate: callers then use the legacy `memory.md` path.
pub fn with_active<R>(
    learners_dir: &Path,
    user: &str,
    f: impl FnOnce(&mut Txn) -> io::Result<R>,
) -> Option<io::Result<R>> {
    with_active_at(&MemStore::new(learners_dir), user, f)
}

pub fn with_active_at<R>(
    ms: &MemStore,
    user: &str,
    f: impl FnOnce(&mut Txn) -> io::Result<R>,
) -> Option<io::Result<R>> {
    let activated = std::cell::Cell::new(false);
    let dir = ms.learners_dir().to_path_buf();
    let result = ms.txn(user, |t| {
        if !migrate::activate_in(t, &dir, false)? {
            return Ok(None);
        }
        activated.set(true);
        f(t).map(Some)
    });
    match result {
        Ok(Some(r)) => Some(Ok(r)),
        Ok(None) => None,
        Err(e) if activated.get() => Some(Err(e)),
        Err(e) => {
            eprintln!("chalk: memory store unavailable for {user}, using memory.md: {e}");
            None
        }
    }
}

#[cfg(test)]
mod scenario_tests;
