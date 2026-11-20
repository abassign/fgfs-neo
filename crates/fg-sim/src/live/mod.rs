//! # Port and adapters: where live state comes from
//!
//! The viewer asks for one thing — "give me the simulator's state" — and does
//! not know how it is obtained. This module is that seam (ADR 0004 §2):
//!
//! ```text
//!            ┌──────────────┐
//!            │   SimLink    │  (port: pump, watch, apply, is_alive)
//!            └──────┬───────┘
//!   ┌───────────────┼────────────────┬──────────────────┐
//! JsbsimLink     MirrorLink       HttpLink           FakeLink
//! (child proc)   (websocket)      (polled)           (tests)
//! ```
//!
//! Everything above the port is [`Loop`]: batching, sample-and-hold, rate
//! classes, the newest state — one policy for every transport.
//!
//! Adding a transport means: one adapter here, one `README`/ADR line, and the
//! contract tests. It never means touching the viewer.
//!
//! Unsupported: writing to FlightGear (the mirror is read-only: the app replays
//! bindings with `POST /run.cgi`), and shared memory (F2, later).

mod fdm_loop;
mod http;
mod jsbsim;
mod mirror;
mod port;
mod runner;

pub mod fake;

pub use fdm_loop::{Loop, Options, Step, native_path, relative};
pub use http::HttpLink;
pub use jsbsim::JsbsimLink;
pub use mirror::MirrorLink;
pub use port::{Caps, Command, LinkKind, Payload, Pump, SimLink, Snapshot};
pub use runner::spawn;

/// The FDM's subtree in the property tree (`/fdm/jsbsim/…`), composed by the
/// JSBSim adapter and read by everyone else through this constant.
pub const FDM_PREFIX: &str = fdm_loop::FDM_PREFIX;
