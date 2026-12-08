//! # Chalk SDK 1.0
//!
//! The trusted library every Chalk Build application links against. It is compiled by Chalk's
//! isolated builder; applications cannot bring their own copy and cannot add dependencies.
//!
//! An application is one file:
//!
//! ```ignore
//! use chalk_sdk::prelude::*;
//!
//! struct Tip;
//! impl App for Tip {
//!     fn handle(cx: &mut Cx, ev: Event) -> Result<Json, String> {
//!         let bill = ev.number_or("bill", 0.0);
//!         let pct = ev.number_or("pct", 18.0);
//!         let tip = math::round_to(bill * pct / 100.0, 2);
//!         Ok(json!({ "bill": bill, "pct": pct, "tip": tip, "total": (bill + tip) }))
//!     }
//! }
//! export!(Tip);
//! ```
//!
//! `handle` is called for every event: the first open (`"init"`), every button, form or live
//! input in the Canvas UI document, and every scheduled run. It returns the *view model*, plain
//! JSON that the UI document binds to. Application logic never draws anything.

pub mod bindings;
pub mod chart;
pub mod json;
pub mod math;
pub mod rt;
pub mod runtime;
pub mod time;

pub use json::Json;
pub use runtime::{Ai, App, Cx, Event, Scheduler, Store};

/// The SDK / interface version this library implements.
pub const SDK_VERSION: &str = "1.0.0";

pub mod prelude {
    pub use crate::chart::Chart;
    pub use crate::export;
    pub use crate::json;
    pub use crate::math;
    pub use crate::time::{Date, DateTime};
    pub use crate::{App, Cx, Event, Json};
}
