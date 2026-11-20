//! # Mechanism: the `FGNetFDM` state stream (UDP)
//!
//! One packet per FDM step, decoded by [`crate::net_fdm`]. Queued control inputs
//! are flushed before the read, so a click and the state it causes are never one
//! packet apart on purpose.
//!
//! FG reference: `net_fdm.hxx`; `<output type="FLIGHTGEAR">` in JSBSim.
//!
//! Contract: `None` means "no packet within the timeout", never an error; a
//! malformed datagram is an error carrying context.

use std::time::Duration;

use anyhow::Context;

use super::process::Jsbsim;
use crate::net_fdm::{self, NetFdm};

impl Jsbsim {
    /// Next state packet, applying queued control inputs first.
    ///
    /// `None` means no packet arrived within `timeout` (the sim is paused or the
    /// process died: see [`Jsbsim::is_running`]).
    pub fn recv(&mut self, timeout: Duration) -> anyhow::Result<Option<NetFdm>> {
        while let Ok((property, value)) = self.ctrl_rx.try_recv() {
            self.set(&property, value)?;
        }
        self.udp.set_read_timeout(Some(timeout))?;
        let mut buf = [0u8; 2048];
        match self.udp.recv_from(&mut buf) {
            Ok((n, _)) => Ok(Some(net_fdm::decode(&buf[..n])?)),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e).context("lettura dei pacchetti FGNetFDM"),
        }
    }
}
