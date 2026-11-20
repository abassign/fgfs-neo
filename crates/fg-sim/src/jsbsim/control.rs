//! # Mechanism: the SOCKET command channel (`set`/`get` over TCP)
//!
//! A line protocol, one answer per command, answered on JSBSim's next FDM tick.
//! Rules measured the hard way (C99/C100):
//! * the reader half is **persistent** — a `BufReader` per call loses buffered
//!   bytes and desynchronises the socket for good;
//! * [`Jsbsim::reply`] reads until the expected marker, never "exactly one line";
//! * `request`/`request_batch` **never wait**: the caller polls;
//! * a batch is drained in one tick (100 properties answered in 10.5 ms).
//!
//! FG reference: JSBSim's `SOCKET` input.
//!
//! Quarantine: none.

use std::io::Write;
use std::time::Duration;

use anyhow::Context;

use super::os::read_line_within;
use super::process::Jsbsim;

impl Jsbsim {
    /// Read the reply to a command, skipping anything that is not it.
    ///
    /// JSBSim's SOCKET input answers with one line per command, but the stream
    /// can carry stale lines (greeting, a slow answer from a previous command,
    /// banner text). Reading *exactly one* line desynchronises the socket for
    /// good: afterwards every `set` fails and the simulation looks frozen
    /// (12 packets in 20 s, 0/48 properties readable - the symptom that made the
    /// aircraft appear stuck under the ground, C99). So: read until the expected
    /// marker shows up, with a bounded number of lines.
    fn reply(&mut self, markers: &[&str]) -> anyhow::Result<Option<String>> {
        for _ in 0..4 {
            let Some(text) = read_line_within(&mut self.ctrl_in, Duration::from_millis(400))?
            else {
                return Ok(None);
            };
            if markers.iter().any(|m| text.contains(m)) {
                return Ok(Some(text));
            }
            if text.to_ascii_lowercase().contains("unknown") {
                // Unknown property is a normal answer during discovery: the
                // path simply does not exist in this JSBSim model.
                return Ok(Some(text));
            }
            // Keep draining: the answer we want may come after a stale line.
            log::debug!("JSBSim: skipping socket line {text:?}");
        }
        Ok(None)
    }

    /// Send a `get` **without waiting** for the answer (pipelined reads).
    ///
    /// JSBSim answers on its next FDM tick, so issuing one command and polling
    /// the reply later keeps the caller (the packet loop) free: 48 properties
    /// used to cost 48 x 8.3 ms = 398 ms of blocking per refresh, which starved
    /// the UDP stream and made the motion jerky (C100).
    pub fn request(&mut self, property: &str) -> anyhow::Result<()> {
        writeln!(self.ctrl, "get {property}").with_context(|| format!("get {property}"))?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Queue **many** `get`s in one write, then read the answers as they come.
    ///
    /// JSBSim drains the whole input buffer in a single FDM tick: measured, 100
    /// properties are answered 10.5 ms after the batch is sent. This is what
    /// makes `/fdm/jsbsim/**` refresh at the packet rate instead of one property
    /// per tick (48 properties used to take ~0.4 s per cycle - the "slow
    /// reaction" of every switch and needle).
    pub fn request_batch(&mut self, properties: &[String]) -> anyhow::Result<()> {
        let mut buf = String::with_capacity(properties.len() * 32);
        for property in properties {
            buf.push_str("get ");
            buf.push_str(property);
            buf.push('\n');
        }
        self.ctrl
            .write_all(buf.as_bytes())
            .context("batch di get")?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Poll one reply line (non-blocking). `None` means "not ready yet".
    pub fn try_line(&mut self) -> anyhow::Result<Option<String>> {
        read_line_within(&mut self.ctrl_in, Duration::ZERO)
    }

    /// Send one `set <property> <value>` command (JSBSim names, e.g.
    /// `fcs/elevator-cmd-norm`).
    pub fn set(&mut self, property: &str, value: f64) -> anyhow::Result<()> {
        writeln!(self.ctrl, "set {property} {value:.6}")
            .with_context(|| format!("comando set {property}"))?;
        self.ctrl.flush().ok();
        match self.reply(&["set successful"])? {
            Some(_) => Ok(()),
            // No ack: not fatal (the sim may be busy), but worth knowing.
            None => {
                log::debug!("JSBSim: no ack for set {property}");
                Ok(())
            }
        }
    }

    /// `set` without waiting for the acknowledgement.
    ///
    /// A cockpit click must not block the frame: the ack arrives on the next
    /// tick, and the effect is confirmed anyway by the batched read-back.
    pub fn set_nowait(&mut self, property: &str, value: f64) -> anyhow::Result<()> {
        writeln!(self.ctrl, "set {property} {value:.6}")
            .with_context(|| format!("comando set {property}"))?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Legge una proprietà dal processo (`get <path>`, stessa socket dei
    /// comandi). Serve a pubblicare in `/fdm/jsbsim/**` lo stato che FG tiene
    /// allineato per gli aerei (C93).
    pub fn get(&mut self, property: &str) -> anyhow::Result<Option<f64>> {
        writeln!(self.ctrl, "get {property}").with_context(|| format!("get {property}"))?;
        self.ctrl.flush().ok();
        // Form: "JSBSim> <path> =    1.2345" (or "JSBSim> Unknown property").
        let Some(line) = self.reply(&[&format!("{property} =")])? else {
            return Ok(None);
        };
        let Some((_, value)) = line.rsplit_once('=') else {
            return Ok(None);
        };
        Ok(value.trim().parse::<f64>().ok())
    }
}
