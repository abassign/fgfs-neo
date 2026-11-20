//! # Adapter: FlightGear's httpd, polled
//!
//! `/json/?d=N` in one request per poll (F2's original transport, kept for A/B
//! of the two links and for `--live http`). One request costs FG about a frame,
//! so the pacing lives here: the pump returns immediately when it is not time
//! yet, and never asks faster than `poll_hz`.
//!
//! FG reference: FG's built-in httpd (`/json/<path>?d=N`).
//!
//! Contract: the whole polled subtree arrives every time (`Payload::Complete`);
//! an unreachable FG is logged once and does not stop the link (the viewer keeps
//! the last state and recovers when FG comes back).
//!
//! Quarantine: none.

use std::time::{Duration, Instant};

use anyhow::Result;

use super::port::{Caps, LinkKind, Payload, Pump, SimLink, pump_from_snapshot};
use crate::FgClient;

pub struct HttpLink {
    client: FgClient,
    depth: u32,
    interval: Duration,
    next: Instant,
    warned: bool,
}

impl HttpLink {
    pub fn new(client: FgClient, depth: u32, poll_hz: u32) -> Self {
        Self {
            client,
            depth,
            interval: Duration::from_millis(1000 / u64::from(poll_hz.max(1))),
            next: Instant::now(),
            warned: false,
        }
    }
}

impl SimLink for HttpLink {
    fn kind(&self) -> LinkKind {
        LinkKind::FgHttp
    }

    fn capabilities(&self) -> Caps {
        Caps::NONE
    }

    fn note(&self) -> String {
        format!(
            "FG live: httpd, /json/?d={} ogni {:?}",
            self.depth, self.interval
        )
    }

    fn idle_budget(&self) -> Duration {
        self.interval
    }

    fn pump(&mut self, budget: Duration) -> Result<Pump> {
        let now = Instant::now();
        if now < self.next {
            // Pace the poll at `poll_hz`: the loop runs at the physics rate and
            // must not turn into a request storm.
            let wait = self.next.saturating_duration_since(now);
            std::thread::sleep(wait.max(budget.min(Duration::from_millis(10))));
            return Ok(Pump::idle());
        }
        let start = Instant::now();
        let snapshot = match self.client.snapshot_tree(self.depth) {
            Ok(snapshot) => {
                self.warned = false;
                snapshot
            }
            Err(e) => {
                if !self.warned {
                    log::warn!("FG non raggiungibile ({e}); continuo con l'ultimo stato");
                    self.warned = true;
                }
                // Keep the pacing even while FG is away.
                self.next = start + self.interval;
                return Ok(Pump::idle());
            }
        };
        log::debug!(
            "poll httpd: {} props in {:.1} ms",
            snapshot.props.len(),
            start.elapsed().as_secs_f64() * 1000.0
        );
        self.next = start + self.interval;
        Ok(pump_from_snapshot(snapshot, Payload::Complete))
    }
}
