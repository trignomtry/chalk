//! # chalk-agent: the workspace layer of the Chalk Desktop Agent (Build Pro)
//!
//! Chalk Cloud orchestrates tasks; **all development work runs on the person's own computer**
//! through this agent, which only ever connects *outbound* to the cloud and opens no listening
//! port. This crate is the part of the agent that deals with the computer itself: where it keeps
//! its files, what it is allowed to touch, how it knows its projects, and how it notices that the
//! person (or another tool) changed something underneath it.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`devdir`] | the agent's dedicated development directory, atomic JSON files |
//! | [`policy`] | path confinement, per-project grants, the shell command classifier |
//! | [`git`] | read-only async wrappers around the `git` CLI |
//! | [`detect`] | language, framework, entry points and commands from project manifests |
//! | [`registry`] | the project registry: cached knowledge, never the source of truth |
//! | [`freshness`] | the freshness state machine and observations |
//! | [`watch`] | debounced filesystem watching (with a polling fallback) |
//! | [`index`] | a small local file index |
//! | [`tasklock`] | on-disk task leases that prevent double-running and non-git edit conflicts |
//! | [`worktree`] | linked git worktrees, mirroring uncommitted work, applying and reconciling changes |
//! | [`edit`] | guarded file reads, writes and deletes with change detection |
//! | [`baseline`] | what a task started from, and what changed without the task's knowledge |
//!
//! Design rules that every module follows:
//!
//! * The filesystem and Git are the source of truth. Anything cached says how it was checked.
//! * Nothing here ever resets, stashes, cleans or overwrites the person's work tree. The [`git`]
//!   module contains no mutating command at all.
//! * Authority only flows one way: the cloud can *narrow* what the agent may do; widening a
//!   permission or authorising a location needs [`policy::LocalAuthority`].

pub mod baseline;
pub mod detect;
pub mod devdir;
pub mod edit;
pub mod engine;
pub mod freshness;
pub mod git;
pub mod index;
pub mod policy;
pub mod registry;
pub mod tasklock;
pub mod util;
pub mod watch;
pub mod worktree;

// The runtime agent, on top of the workspace layer above.
pub mod cli; // command line: pair, run, status, roots, project, grants, install-service
pub mod daemon; // the long-running agent: connect loop, command dispatch, project mirror
pub mod runner; // task runner: preflight, run, permissions, external changes, verification
pub mod transport; // outbound-only cloud transport and the persisted event outbox

/// The agent's version, as reported to Chalk Cloud.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
