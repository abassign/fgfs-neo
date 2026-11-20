//! # Adapter: the stand-alone JSBSim process as a [`SimLink`]
//!
//! Three channels, one pump: the CSV streams (values), the control socket's
//! pipelined answers (read-backs) and the `FGNetFDM` packets (state). The
//! command channel carries `Set` straight to `set_nowait` and `Read` to the
//! loop's priority list, which batches them.
//!
//! Contract:
//!
//! * values are published under [`FDM_PREFIX`], **composed here**: the rest of
//!   the program never writes a `/fdm/jsbsim/…` literal;
//! * only the newest state packet is returned: a backlog is a state, not a
//!   queue, and replaying it would move the aircraft backwards;
//! * errors are logged here, in the FDM's own words, and returned as `Err` so
//!   the loop stops.
//!
//! FG reference: `<output type="FLIGHTGEAR">`, `<output type="SOCKET">` and the
//! `SOCKET` input of JSBSim; `FGJSBsim::Run()` for the engine mirror.
//!
//! Quarantine: JS-05 (the engine mirror lives here and only here).

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use fg_scene::props::PropValue;

use super::fdm_loop::native_path;
use super::port::{Caps, Command, LinkKind, Payload, Pump, SimLink};
use crate::jsbsim::Jsbsim;

/// A JSBSim child process, with the engine mirror it needs.
pub struct JsbsimLink {
    fdm: Jsbsim,
    /// The FG side of the engines, as last published (`/engines/engine[i]/…`):
    /// a value that has not moved is not written again, so a parked aircraft
    /// costs no traffic (C155).
    mirrored: HashMap<String, f64>,
}

impl JsbsimLink {
    pub fn new(fdm: Jsbsim) -> Self {
        Self {
            fdm,
            mirrored: HashMap::new(),
        }
    }

    /// The process behind the link, for the startup log (`root`, `log_path`).
    pub fn inner(&self) -> &Jsbsim {
        &self.fdm
    }

    /// FlightGear's glue copies the engine state onto `/engines/engine[i]/…`
    /// after every step (`FGJSBsim::Run()`): the aircraft reads it **in the
    /// tree**, and a model's own tables read it with an absolute path inside the
    /// FDM (`ORPHEUS_MK_803.xml` drives its spool-up from `/engines/engine[0]/n1|n2`).
    /// A stand-alone JSBSim publishes the same numbers as
    /// `propulsion/engine[i]/…`, so both sides are written here.
    ///
    /// Returns the tree entry to publish (FG's half of the copy); the FDM's own
    /// node is written on the control socket and only when the value moved
    /// (C155: a parked aircraft costs no traffic).
    fn mirror_engine(&mut self, path: &str, value: f64) -> Option<(String, f64)> {
        let (target, value) = crate::jsbsim::engine_mirror_value(path, value)?;
        let moved = !self
            .mirrored
            .get(&target)
            .is_some_and(|old| (*old - value).abs() <= 1e-9);
        if moved {
            // The target is an **absolute** path: those nodes live at the JSBSim
            // tree root, outside `/fdm/jsbsim`, which is where the seed created them.
            match self.fdm.set_nowait(&target, value) {
                Ok(()) => {
                    self.mirrored.insert(target.clone(), value);
                }
                Err(e) => log::warn!("FDM: engine mirror {target}: {e}"),
            }
        }
        Some((target, value))
    }
}

/// `JSBSim> <path> = <value>` → `(path, value)`.
///
/// Lines that are not answers (the banner, `set successful`) return `None`.
fn parse_reply(line: &str) -> Option<(&str, f64)> {
    let (left, right) = line.rsplit_once('=')?;
    let value = right.trim().parse::<f64>().ok()?;
    let path = left
        .trim()
        .rsplit_once("JSBSim>")
        .map_or(left.trim(), |(_, rest)| rest.trim());
    // A `get` answer is `path = value`; anything else (a property whose name
    // contains '=') is junk for us.
    let path = path.trim();
    if path.is_empty() || path.contains(' ') && !path.contains('/') {
        return None;
    }
    Some((path, value))
}

impl SimLink for JsbsimLink {
    fn kind(&self) -> LinkKind {
        LinkKind::JsbsimProcess
    }

    fn capabilities(&self) -> Caps {
        Caps {
            streaming: self.fdm.has_stream(),
            pipelined: true,
        }
    }

    fn note(&self) -> String {
        "JSBSim in un processo a parte (UDP, comandi TCP) — nessun FlightGear".to_string()
    }

    fn stream_detail(&self) -> Vec<(u16, usize)> {
        self.fdm.stream_ports()
    }

    fn watch(&mut self, paths: &[String]) -> Result<()> {
        let batch: Vec<String> = paths.to_vec();
        self.fdm.request_batch(&batch)
    }

    fn apply(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            // A cockpit click must not block the frame: the ack arrives on the
            // next tick and the read-back confirms the effect.
            Command::Set(path, value) => self.fdm.set_nowait(&path, value),
            // `Read` only marks priority: the loop batches it.
            Command::Read(_) => Ok(()),
            // The loop unpacks a script batch into one `Set` per value, so this
            // arm is never taken; keeping it explicit beats a wildcard that
            // would silently swallow a future variant.
            Command::Script(_) => Ok(()),
        }
    }

    fn pump(&mut self, budget: Duration) -> Result<Pump> {
        // Replies first: the loop's throttle counts them.
        let mut answers = Vec::new();
        loop {
            match self.fdm.try_line() {
                Ok(Some(line)) => {
                    let Some((path, value)) = parse_reply(&line) else {
                        continue;
                    };
                    if let Some(entry) = self.mirror_engine(path, value) {
                        answers.push(entry);
                    }
                    answers.push((native_path(path), value));
                }
                Ok(None) => break,
                Err(e) => {
                    log::debug!("FDM: control socket read: {e}");
                    break;
                }
            }
        }

        let (values, datagrams) = self
            .fdm
            .recv_streams(budget)
            .map_err(|e| log_fatal(e, "stream CSV"))?;
        let mut updates = Vec::with_capacity(values.len());
        for (path, value) in values {
            // FG's engine copy first: the tree entry is FG's half of it, and the
            // `/fdm/jsbsim/…` one below is JSBSim's own spelling of the value.
            if let Some((target, mirrored)) = self.mirror_engine(&path, value) {
                updates.push((target, PropValue::Number(mirrored)));
            }
            updates.push((native_path(&path), PropValue::Number(value)));
        }

        // The newest state only: a backlog is a state, not a queue.
        let mut state = None;
        let mut states = 0usize;
        match self.fdm.recv(Duration::from_millis(1)) {
            Ok(Some(first)) => {
                states = 1;
                state = Some(first.state());
                loop {
                    match self.fdm.recv(Duration::from_millis(1)) {
                        Ok(Some(packet)) => {
                            states += 1;
                            state = Some(packet.state());
                        }
                        Ok(None) => break,
                        Err(e) => return Err(log_fatal(e, "pacchetti FGNetFDM")),
                    }
                }
            }
            Ok(None) => {}
            Err(e) => return Err(log_fatal(e, "pacchetti FGNetFDM")),
        }

        Ok(Pump {
            state,
            updates,
            answers,
            payload: Payload::Delta,
            datagrams,
            states,
        })
    }

    fn is_alive(&mut self) -> bool {
        self.fdm.is_running()
    }

    fn death_note(&self) -> Option<String> {
        Some(format!(
            "JSBSim terminated (log: {}); keeping the last state",
            self.fdm.log_path().display()
        ))
    }
}

/// The loop stops on any error, so the adapter says what happened, in the
/// words the maintainer reads in the log.
fn log_fatal(e: anyhow::Error, what: &str) -> anyhow::Error {
    log::warn!("FDM: {what}: {e}; keeping the last state");
    e
}
