//! Outbound-only transport between the Chalk Desktop Agent and Chalk Cloud.
//!
//! The agent **never listens on a port**. It makes four kinds of HTTPS request
//! (`claim`, `hello`, long-polled `commands`, `events`), authenticated with the device token from
//! `credentials.json`. See [`chalk_protocol`] for the shapes.
//!
//! | Piece | Job |
//! |---|---|
//! | [`CloudClient`] | the four endpoints, typed errors ([`TransportError`]) |
//! | [`Outbox`] / [`flush_loop`] | events are persisted before they are sent, removed after the server acknowledges, replayed after a crash or an outage |
//! | [`CommandLog`] | the persisted `after` cursor and handled command ids (commands arrive at least once) |
//! | [`Backoff`] | exponential backoff with jitter, reset on success |
//! | [`build_hello`] | the `hello` sent on every (re)connect |
//!
//! How each failure is treated is documented on [`TransportError`].

mod backoff;
mod client;
mod commands;
mod error;
mod hello;
mod outbox;

pub use backoff::{Backoff, BackoffConfig};
pub use client::{ClientConfig, CloudClient, normalize_server_url};
pub use commands::CommandLog;
pub use error::TransportError;
pub use hello::{FEATURES, HelloInputs, build_hello, default_device_name};
pub use outbox::{EventSink, FlushConfig, Outbox, flush_loop, flush_now, limit_event};

/// The server used when neither `--server`, `CHALK_SERVER` nor the saved configuration names one.
pub const DEFAULT_SERVER: &str = "https://chalk.vortice.app";

/// Environment variable that overrides the configured server for `run`, `status` and `pair`.
pub const SERVER_ENV: &str = "CHALK_SERVER";
