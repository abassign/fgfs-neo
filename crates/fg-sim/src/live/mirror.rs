//! # Adapter: FlightGear's property-tree mirror
//!
//! FG pushes the tree once and then only the deltas (~10 Hz) on
//! `/PropertyTreeMirror/<path>`; this is the live viewer's default transport
//! (C70). The link is read-only: writes go through the app's `POST /run.cgi`
//! replay, which is a different mechanism (a command, not a state source).
//!
//! FG reference: SimGear's `PropertyTreeMirror` websocket, `props.cxx`.
//!
//! Contract: each pump carries the **complete** mirrored tree (`Payload::Complete`),
//! because a removal has to disappear from the reader too; no snapshot is
//! published while the tree has no state yet (a reset), but the sync continues.
//!
//! Invariants kept from the pre-port loop: a keepalive every 20 s (FG only
//! answers pings, and a quiet tree still needs the connection), and a warning
//! after 3 s of complete silence — a parked aircraft still changes
//! `/sim/time/*`, so silence means FG is not pushing.
//!
//! Quarantine: none (the `parent_listeners` knob is set by the app, see C70).

use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::port::{Caps, LinkKind, Payload, Pump, SimLink, pump_from_snapshot};
use crate::PropertyMirror;

pub struct MirrorLink {
    mirror: PropertyMirror,
    last_message: Instant,
    log_at: Instant,
    sent: u64,
    warned_silent: bool,
    addr: String,
    path: String,
}

impl MirrorLink {
    /// Connect and enable the parent listeners FG needs for a mirror of `/`.
    pub fn connect(addr: &str, path: &str, timeout: Duration) -> Result<Self> {
        let mirror =
            PropertyMirror::connect(addr, path, timeout).context("mirror della property tree")?;
        Ok(Self {
            mirror,
            last_message: Instant::now(),
            log_at: Instant::now(),
            sent: 0,
            warned_silent: false,
            addr: addr.to_string(),
            path: path.to_string(),
        })
    }

    /// How many properties the initial tree carried (for the startup log).
    pub fn property_count(&self) -> usize {
        self.mirror.tree().len()
    }
}

impl SimLink for MirrorLink {
    fn kind(&self) -> LinkKind {
        LinkKind::FgMirror
    }

    fn capabilities(&self) -> Caps {
        Caps::NONE
    }

    fn note(&self) -> String {
        format!(
            "FG live: websocket /PropertyTreeMirror{} su {}",
            self.path, self.addr
        )
    }

    /// FG pushes at ~10 Hz: waiting up to 200 ms costs five wake-ups a second
    /// instead of a thousand.
    fn idle_budget(&self) -> Duration {
        Duration::from_millis(200)
    }

    fn pump(&mut self, budget: Duration) -> Result<Pump> {
        let delta = match self.mirror.poll(budget) {
            Ok(delta) => delta,
            Err(e) => {
                log::warn!("mirror websocket interrotto ({e}); tengo l'ultimo stato");
                anyhow::bail!("{e}");
            }
        };
        if self.mirror.is_closed() {
            log::warn!("FG ha chiuso il mirror websocket; tengo l'ultimo stato");
            anyhow::bail!("mirror chiuso");
        }
        let mut pump = Pump::idle();
        if delta.is_empty() {
            self.keepalive();
            return Ok(pump);
        }
        self.last_message = Instant::now();
        match self.mirror.snapshot() {
            Ok(snapshot) => {
                self.sent += 1;
                if self.log_at.elapsed() >= Duration::from_secs(2) {
                    self.log_at = Instant::now();
                    log::debug!(
                        "mirror: +{}~{} -{} props in un colpo ({} totali, {} snapshot, {} messaggi)",
                        delta.created,
                        delta.changed,
                        delta.removed,
                        self.mirror.tree().len(),
                        self.sent,
                        self.mirror.tree().messages()
                    );
                }
                pump = pump_from_snapshot(snapshot, Payload::Complete);
            }
            // The tree can be missing the state for a moment (e.g. after a
            // reset): keep syncing, just do not publish a snapshot.
            Err(e) => log::debug!("mirror senza stato: {e}"),
        }
        // A parked aircraft still changes `/sim/time/*`: complete silence for a
        // few seconds means FG is not pushing, not that nothing happens.
        if !self.warned_silent
            && self.sent == 0
            && self.last_message.elapsed() >= Duration::from_secs(3)
        {
            self.warned_silent = true;
            log::warn!(
                "mirror senza delta da 3 s: controlla /sim/property-locking/parent_listeners in FG"
            );
        }
        self.keepalive();
        Ok(pump)
    }
}

impl MirrorLink {
    /// FG only answers pings; a quiet tree still needs the connection open.
    fn keepalive(&mut self) {
        if self.last_message.elapsed() >= Duration::from_secs(20) {
            self.last_message = Instant::now();
            if let Err(e) = self.mirror.keepalive() {
                log::warn!("keepalive del mirror fallito ({e})");
            }
        }
    }
}
