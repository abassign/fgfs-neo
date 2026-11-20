//! # Mechanism: the CSV property streams (one UDP socket per rate class)
//!
//! JSBSim writes one datagram per step with the properties the animations read,
//! so nothing is polled (C106). Two facts shape this module:
//!
//! * JSBSim labels each column with the property's **last path element** and
//!   silently drops what it cannot resolve: [`align_labels`] recovers the
//!   mapping, otherwise every value after a missing property shifts (C107);
//! * a stream is a **state**, not a queue: only the newest datagram of each
//!   stream is kept, because replaying a backlog feeds the cockpit values from
//!   the past.
//!
//! FG reference: JSBSim's `<output type="SOCKET">` and its `<LABELS>` line.
//!
//! Verified by: `aligns_labels_with_the_requested_paths`.
//!
//! Quarantine: JS-04 (label alignment exists because JSBSim drops columns).

use std::net::UdpSocket;
use std::time::Duration;

use anyhow::Context;

use super::process::Jsbsim;

/// Align the labels JSBSim prints with the paths we asked for.
///
/// JSBSim labels each column with the property's **last path element**
/// (`flap-pos-deg`, not `fcs/flap-pos-deg`) and silently drops the properties it
/// cannot resolve. Walking both lists in order recovers the mapping exactly (and
/// tells us which paths were dropped) - the alternative, using the datagram width
/// alone, shifts every value after a missing property.
fn align_labels(requested: &[String], labels: &[&str]) -> (Vec<String>, Vec<String>) {
    let last = |path: &str| -> String { path.rsplit('/').next().unwrap_or(path).to_string() };
    let mut mapped = Vec::with_capacity(labels.len());
    let mut dropped = Vec::new();
    let mut i = 0usize;
    for label in labels {
        let mut j = i;
        while j < requested.len() && last(&requested[j]) != *label {
            j += 1;
        }
        if j < requested.len() {
            dropped.extend(requested[i..j].iter().cloned());
            mapped.push(requested[j].clone());
            i = j + 1;
        } else if i < requested.len() {
            // A label we cannot match (duplicate last component, renamed path):
            // keep the column, assume the next request. The width must stay right
            // or every value after it would be wrong.
            log::debug!(
                "FDM: label {label:?} matches no requested path, assuming {}",
                requested[i]
            );
            mapped.push(requested[i].clone());
            i += 1;
        }
    }
    dropped.extend(requested[i..].iter().cloned());
    (mapped, dropped)
}

/// One CSV property stream.
pub(super) struct StreamSocket {
    pub(super) socket: UdpSocket,
    /// What we asked JSBSim to send.
    pub(super) requested: Vec<String>,
    /// What it **actually** sends: JSBSim's first datagram is
    /// `<LABELS> time,prop,prop,…` and it leaves out the properties it cannot
    /// resolve. Mapping by label is the only way to keep the values aligned
    /// (asking for a missing path used to shift every following value by one).
    pub(super) labels: Option<Vec<String>>,
}

impl Jsbsim {
    /// Next property sample from the CSV stream: `(path, value)` for every
    /// property the animations read, at the FDM rate.
    ///
    /// `Ok(None)` means nothing arrived within `timeout` (the stream is optional
    /// and may be restarted with the process).
    /// Next property samples from the CSV streams: `(path, value)` for everything
    /// that arrived, plus how many datagrams came in.
    ///
    /// Each stream is polled once per call, so the caller's loop has to run at
    /// least at the fastest stream rate.
    /// Drain every property sample that is ready, from every stream.
    ///
    /// The sockets are non-blocking and polled until empty: with three classes
    /// (256/48/8 Hz) reading one datagram per stream per pass would let the fast
    /// one queue up behind the empty ones.
    pub fn recv_streams(
        &mut self,
        timeout: Duration,
    ) -> anyhow::Result<(Vec<(String, f64)>, usize)> {
        if self.streams.is_empty() {
            std::thread::sleep(timeout);
            return Ok((Vec::new(), 0));
        }
        let mut values = Vec::new();
        let mut kept = 0;
        let mut buf = [0u8; 32 * 1024];
        for stream in &mut self.streams {
            // **Keep the newest datagram of each stream.** A stream is a state,
            // not a message queue: after a stall (or while JSBSim starts before
            // us) the socket can hold seconds of backlog, and replaying it would
            // feed the cockpit values from the past.
            let mut newest: Option<Vec<(String, f64)>> = None;
            loop {
                match stream.socket.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        let line = text.trim().trim_end_matches(',');
                        // JSBSim announces the column names once per stream.
                        if let Some(labels) = line.strip_prefix("<LABELS>") {
                            let labels: Vec<&str> = labels
                                .split(',')
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .collect();
                            // labels[0] is the time column.
                            let (mapped, dropped) = align_labels(&stream.requested, &labels[1..]);
                            log::debug!(
                                "FDM: stream on {} carries {} of {} properties",
                                stream.socket.local_addr().map_or(0, |a| a.port()),
                                mapped.len(),
                                stream.requested.len()
                            );
                            if !dropped.is_empty() {
                                log::debug!(
                                    "FDM: not sent by the stream (missing in the model): {dropped:?}"
                                );
                            }
                            stream.labels = Some(mapped);
                            continue;
                        }
                        let fields: Vec<&str> = line.split(',').collect();
                        let names: &[String] = match &stream.labels {
                            Some(mapped) => {
                                // Field 0 is the simulation time.
                                if fields.len() != mapped.len() + 1 {
                                    continue;
                                }
                                mapped
                            }
                            None => &stream.requested,
                        };
                        let mut parsed = Vec::with_capacity(names.len());
                        for (path, field) in names.iter().zip(fields.iter().skip(1)) {
                            if let Ok(value) = field.trim().parse::<f64>() {
                                parsed.push((path.clone(), value));
                            }
                        }
                        newest = Some(parsed);
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e).context("lettura dello stream CSV di JSBSim"),
                }
            }
            if let Some(parsed) = newest {
                kept += 1;
                values.extend(parsed);
            }
        }
        if kept == 0 {
            // Nothing at all: yield instead of spinning.
            std::thread::sleep(timeout);
        }
        Ok((values, kept))
    }

    /// True when at least one CSV property stream is carrying data.
    pub fn has_stream(&self) -> bool {
        !self.streams.is_empty()
    }

    /// The open streams as `(local port, property count)`.
    pub fn stream_ports(&self) -> Vec<(u16, usize)> {
        self.streams
            .iter()
            .map(|s| {
                (
                    s.socket.local_addr().map_or(0, |a| a.port()),
                    s.requested.len(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_labels_with_the_requested_paths() {
        // JSBSim labels columns with the last path element and drops the
        // properties it cannot resolve: the mapping must skip exactly those.
        let requested: Vec<String> = [
            "fcs/flap-pos-deg",
            "fcs/flap-pos-norm",
            "systems/gauges/PHI/indicator/var-deg",
            "systems/gauges/PHI/indicator/brg-lag",
            "systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // `flap-pos-norm` is missing, `var-deg` is there, `brg-lag` is not.
        let labels = ["flap-pos-deg", "var-deg", "sw-bus0-bus1-battery-pos"];
        let (mapped, dropped) = align_labels(&requested, &labels);
        assert_eq!(
            mapped,
            vec![
                "fcs/flap-pos-deg".to_string(),
                "systems/gauges/PHI/indicator/var-deg".to_string(),
                "systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos".to_string(),
            ]
        );
        assert_eq!(
            dropped,
            vec![
                "fcs/flap-pos-norm".to_string(),
                "systems/gauges/PHI/indicator/brg-lag".to_string(),
            ]
        );
    }
}
