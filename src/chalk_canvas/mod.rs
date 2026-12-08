//! **Chalk Canvas**: how Chalk shows interactive things.
//!
//! Canvas is a closed set of trusted, native components. A model (or a Chalk Build application)
//! never draws anything and never ships code to a client: it describes *what* to show as data,
//! and every Chalk client (web, iPhone, Mac) renders that description with its own native
//! components. There is no HTML, CSS or script in the pipeline for anything to hide in.
//!
//! Canvas has two surfaces that share one vocabulary of rows and components:
//!
//! * [`cards`] — the small `<ui card="…">` block inside a chat reply: a checklist, key numbers,
//!   links, a button that sends a prompt.
//! * [`doc`] — the full document format (protocol version 1) that is the front end of a Chalk
//!   Build application: layouts, forms, inputs, buttons, tables, lists, charts, tabs, and data
//!   bindings to the application's view model.
//!
//! The rest of the system relates to Canvas like this: application logic (Rust/Wasm) returns a
//! *view model* of plain JSON; the UI document says how to display it; [`doc::resolve`] binds
//! the one to the other on the server and hands clients a finished tree of concrete values.
//! The UI document and the logic are separate files with separate versions, so either can be
//! replaced without touching the other.

pub mod cards;
pub mod doc;
