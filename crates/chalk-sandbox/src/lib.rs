//! Chalk's isolated tooling for Chalk Build applications.
//!
//! Applications are small Rust programs compiled with plain `rustc` to WebAssembly components and
//! executed in Wasmtime. This crate holds every piece that touches untrusted code, kept apart
//! from the Chalk server:
//!
//! | module        | role                                                                    |
//! |---------------|-------------------------------------------------------------------------|
//! | [`policy`]    | capabilities, limits, allow-lists (shared with the server)              |
//! | [`protocol`]  | the JSON wire protocol with the server (shared with the server)         |
//! | [`lint`]      | source policy applied before compiling                                  |
//! | [`os`]        | OS sandbox wrappers (sandbox-exec / bwrap), resource limits             |
//! | [`launcher`]  | starts the isolated builder process (shared with the server)            |
//! | `sdk`         | the trusted Chalk SDK sources and their compilation                     |
//! | `compile`     | the build driver: lint → rustc → componentize → validate                |
//! | `validate`    | checks a compiled component against the interface allow-list            |
//! | `runner`      | Wasmtime execution with fuel, memory and time limits                    |
//! | `serve`       | optional HTTP front end so the builder can live on another machine      |
//!
//! The server depends on this crate without the `engine` feature, so it links only the policy,
//! protocol and launcher and never Wasmtime, the component encoder or any compiler driver.

pub mod launcher;
pub mod lint;
pub mod os;
pub mod policy;
pub mod protocol;

#[cfg(feature = "engine")]
pub mod compile;
#[cfg(feature = "engine")]
pub mod engine;
#[cfg(feature = "engine")]
pub mod runner;
#[cfg(feature = "engine")]
pub mod sdk;
#[cfg(feature = "engine")]
pub mod serve;
#[cfg(feature = "engine")]
pub mod validate;
