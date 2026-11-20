//! # Port: a live state source
//!
//! Everything the renderer needs from "a simulator that is running" is in
//! [`SimLink`]: pump it, and you get the newest state, the properties that
//! arrived and, for links that answer, the replies to what you asked for.
//! Nothing above this trait knows whether the values come from a JSBSim child
//! process, from FlightGear's websocket mirror, from its httpd or from a test
//! double.
//!
//! FG reference (what each adapter reproduces):
//!
//! | adapter | FG mechanism |
//! |---|---|
//! | [`super::JsbsimLink`] | JSBSim's `FGNetFDM` output, `SOCKET` input, CSV streams |
//! | [`super::MirrorLink`] | `/PropertyTreeMirror` (SimGear websocket) |
//! | [`super::HttpLink`] | `/json/?d=N` (FG's httpd) |
//!
//! Contract:
//!
//! * [`SimLink::pump`] **never blocks the frame**: it waits at most `budget`,
//!   and a link with nothing to say returns an empty [`Pump`];
//! * an error from `pump` is **fatal for the link** and must already be logged
//!   by the adapter in its own words (the loop only stops);
//! * [`Pump::updates`] are absolute FG property paths; `payload` says whether
//!   they are a delta or the complete set, because a stream is a delta and a
//!   mirrored tree is not;
//! * `answers` are the replies to pipelined reads: only links with
//!   [`Caps::pipelined`] produce them, and only those accept
//!   [`Command::Read`].
//!
//! Not in this trait on purpose: batching policy, sample-and-hold, rate
//! measurement and caching — those are [`super::Loop`]'s business, so every
//! transport gets the same treat. The engine-group mirror of JSBSim (JS-05)
//! stays in the adapter that knows it has an FDM.

use std::time::Duration;

use anyhow::Result;
use fg_scene::props::{PropMap, PropValue};

use crate::SimState;

/// What a link is, for the log and for the choices the app makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// A JSBSim child process (ADR 0002: the FDM is not in our process).
    JsbsimProcess,
    /// FlightGear's property-tree mirror over a websocket.
    FgMirror,
    /// FlightGear's httpd, polled.
    FgHttp,
    /// A test double.
    Fake,
}

/// What a link can do. The loop degrades on what is missing instead of asking
/// the transport what it is.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    /// Values arrive on their own (a CSV stream) instead of being polled.
    pub streaming: bool,
    /// Reads can be pipelined on a command channel (`Command::Read`).
    pub pipelined: bool,
}

impl Caps {
    pub const NONE: Self = Self {
        streaming: false,
        pipelined: false,
    };
}

/// A request from the window (a cockpit `<pick>`, a knob drag) to the link.
#[derive(Clone, Debug)]
pub enum Command {
    /// Write a property. `path` is in the link's own namespace (for JSBSim an
    /// absolute path: `/fdm/jsbsim/fcs/…` or `/engines/engine[0]/n1`).
    Set(String, f64),
    /// Read these as soon as possible: after a control moves it is drawn at a
    /// *computed* property, which has to come back within a frame or two.
    Read(Vec<String>),
    /// Commands the aircraft's **scripts** wrote this frame, relative to the
    /// link's own namespace (the app has already dropped strings and the values
    /// the link itself publishes).
    ///
    /// They are *not* the same thing as a click: nothing is drawn at the path we
    /// write, so there is no sample-and-hold and no optimistic value, and they
    /// travel as one batch per frame instead of one log line per property.
    Script(Vec<(String, f64)>),
}

/// How `Pump::updates` must be applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Payload {
    /// Only what changed since the last pump: the reader accumulates.
    #[default]
    Delta,
    /// The whole set every time (a mirrored tree): the reader replaces.
    Complete,
}

/// One pass over a link.
#[derive(Debug, Default)]
pub struct Pump {
    pub state: Option<SimState>,
    pub updates: Vec<(String, PropValue)>,
    pub answers: Vec<(String, f64)>,
    pub payload: Payload,
    /// Datagrams/props received, for the rate log.
    pub datagrams: usize,
    /// State packets consumed by this pump (push links: 1 or 0).
    pub states: usize,
}

impl Pump {
    /// Nothing arrived: keep the last state.
    pub fn idle() -> Self {
        Self::default()
    }
}

/// A source of live simulated state.
pub trait SimLink: Send {
    fn kind(&self) -> LinkKind;

    fn capabilities(&self) -> Caps;

    /// One line for the startup log, in the adapter's words.
    fn note(&self) -> String;

    /// How long this link can wait for news in one pass. A push transport says
    /// "up to 200 ms"; a polling one says its own interval; a socket that must
    /// keep its queues short says a millisecond.
    fn idle_budget(&self) -> Duration {
        Duration::from_millis(1)
    }

    /// The value streams, as `(local port, property count)`, for the startup log.
    fn stream_detail(&self) -> Vec<(u16, usize)> {
        Vec::new()
    }

    /// Keep these properties fresh (`Command::Read` and the background set).
    /// The loop decides when; links that cannot be asked ignore it.
    fn watch(&mut self, _paths: &[String]) -> Result<()> {
        Ok(())
    }

    /// Apply a command. Only `Set` has a meaning for a writable link.
    fn apply(&mut self, _cmd: Command) -> Result<()> {
        Ok(())
    }

    /// Drain everything that is ready, waiting at most `budget`.
    ///
    /// An `Err` means the link is gone (the adapter has already logged why).
    fn pump(&mut self, budget: Duration) -> Result<Pump>;

    /// False once the transport has ended: stop instead of spinning.
    fn is_alive(&mut self) -> bool {
        true
    }

    /// Human sentence for "the link ended", used instead of a generic message.
    fn death_note(&self) -> Option<String> {
        None
    }
}

/// The state snapshot the renderer consumes: newest state plus the property
/// values that produced it.
pub type Snapshot = crate::Snapshot;

/// Convenience for adapters: a `Pump` carrying a whole `Snapshot` as a delta.
pub(crate) fn pump_from_snapshot(snapshot: crate::Snapshot, payload: Payload) -> Pump {
    let props: PropMap = snapshot.props;
    Pump {
        state: Some(snapshot.state),
        updates: props.into_iter().collect(),
        answers: Vec::new(),
        payload,
        datagrams: 0,
        states: 1,
    }
}
