//! # Mechanism: the FG-side instrument outputs the aircraft's JSBSim model reads
//!
//! In FlightGear one property tree holds everything: the G91's `AVU-8-B`
//! pneumatic airspeed indicator is a **JSBSim system** (`Systems/AVU-8-B.xml`)
//! that reads `/instrumentation/airspeed-indicator/indicated-speed-kt` (and
//! `indicated-mach`) and writes `CAS-to-gauge-deg`, which moves the needle. In
//! this renderer the FG-side instrument outputs (`instruments.rs`) live in the
//! viewer tree while JSBSim is a child process: without a copy in the child the
//! system always reads 0 and the needle never moves (C249).
//!
//! Contract:
//! - input: the instrument properties produced this frame, the FG-side paths
//!   the model reads (`Declarations::roots`) and the paths the model itself
//!   writes (`Declarations::written`, e.g. the altimeter's own Kollsman
//!   `setting-inhg` — feeding that back would fight the aircraft's knob);
//! - output: one `Command::Script` batch with the changed values, sent only
//!   when a model-read instrument property moves;
//! - invariant: no FDM command channel (a FlightGear mirror already shares the
//!   tree) or no matching read → nothing is sent.
//!
//! FG reference: `FGInterface` publishes the instruments' nodes into the one
//! tree JSBSim reads; `systems/AVU-8-B.xml` (`CAS-to-gauge-deg`,
//! `mach-deg`) and `AAU-37A.xml` (`altitude-to-display`) consume them.
//!
//! Verified by: `the_feed_sends_only_model_reads_that_changed` and the live G91
//! check in `docs/backlog.md` (C249).

use std::collections::HashMap;

use crate::interact::{FdmCommand, FdmSender};

/// Last values sent to the FDM, by absolute property path.
#[derive(Default)]
pub struct InstrumentFeed {
    last: HashMap<&'static str, f64>,
}

impl InstrumentFeed {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forward the instrument properties the model reads and whose value
    /// changed. `values` are the instrument outputs of this frame.
    pub fn feed(
        &mut self,
        values: &[(&'static str, f64)],
        roots: &[String],
        written: &[String],
        commands: Option<&FdmSender>,
    ) {
        let Some(tx) = commands else {
            return;
        };
        let mut batch: Vec<(String, f64)> = Vec::new();
        for &(path, value) in values {
            if !crate::fdm_paths::references(path, roots) || written.iter().any(|w| w == path) {
                continue;
            }
            let changed = self
                .last
                .get(path)
                .is_none_or(|old| (old - value).abs() > 1e-4);
            if changed {
                self.last.insert(path, value);
                batch.push((path.to_string(), value));
            }
        }
        if !batch.is_empty() {
            let _ = tx.send(FdmCommand::Script(batch));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_sends_only_model_reads_that_changed() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut feed = InstrumentFeed::new();
        let roots = vec![
            "/instrumentation/airspeed-indicator/indicated-speed-kt".to_string(),
            "/instrumentation/airspeed-indicator/indicated-mach".to_string(),
            "/instrumentation/altimeter/setting-inhg".to_string(),
        ];
        let written = vec!["/instrumentation/altimeter/setting-inhg".to_string()];
        let values = [
            (
                "/instrumentation/airspeed-indicator/indicated-speed-kt",
                120.0,
            ),
            ("/instrumentation/airspeed-indicator/indicated-mach", 0.19),
            ("/instrumentation/altimeter/setting-inhg", 29.92),
            ("/instrumentation/clock/indicated-sec", 12.0),
        ];
        feed.feed(&values, &roots, &written, Some(&tx));
        match rx.try_recv() {
            Ok(FdmCommand::Script(batch)) => {
                assert_eq!(batch.len(), 2, "{batch:?}");
                assert!(
                    batch
                        .iter()
                        .any(|(p, v)| p.ends_with("indicated-speed-kt") && *v == 120.0)
                );
                assert!(
                    batch
                        .iter()
                        .any(|(p, v)| p.ends_with("indicated-mach") && *v == 0.19)
                );
            }
            _ => panic!("expected one Script batch"),
        }
        // Same values again: no traffic.
        feed.feed(&values, &roots, &written, Some(&tx));
        assert!(rx.try_recv().is_err());
        // A changed value travels; an unwritten-only path never does.
        let moved = [
            (
                "/instrumentation/airspeed-indicator/indicated-speed-kt",
                121.0,
            ),
            ("/instrumentation/altimeter/setting-inhg", 30.0),
        ];
        feed.feed(&moved, &roots, &written, Some(&tx));
        match rx.try_recv() {
            Ok(FdmCommand::Script(batch)) => {
                assert_eq!(batch.len(), 1);
                assert!(batch[0].0.ends_with("indicated-speed-kt"));
            }
            _ => panic!("expected one Script batch"),
        }
    }
}
