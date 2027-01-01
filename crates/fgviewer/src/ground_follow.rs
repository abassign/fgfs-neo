//! # Mechanism: the stand-alone FDM's ground follows the drawn runway (JS-11)
//!
//! Contract:
//! - input: the drawn terrain (`window::Ground`), the aircraft's current
//!   geodetic position and the FDM command channel (`Some` only when the
//!   physics is the stand-alone JSBSim process);
//! - output: JSBSim's `position/terrain-elevation-asl-ft` (feet ASL) is written
//!   whenever the terrain under the aircraft moves by more than the dead band;
//! - invariant: no command channel (a FlightGear mirror already owns its
//!   ground cache) or no terrain under the position → nothing is sent;
//! - not supported: the ground *normal* (runway slope pitch) — JSBSim's
//!   default callback has a radial normal, so only the elevation follows.
//!
//! FG reference: `FGInterface::_update_ground_elev_at_pos` (`FDM/flight.cxx`)
//! samples the ground cache as the aircraft moves, and `FGPropagate::bind`
//! exposes the terrain elevation as `position/terrain-elevation-asl-ft`
//! (`FDM/JSBSim/models/FGPropagate.cpp`). The quarantine entry is JS-11 in
//! `docs/compat-ledger.md`; `fg-sim/src/jsbsim/compat/ground.rs` owns the
//! property name and the feet conversion.
//!
//! Verified by: `fg-sim` `terrain_elevation_is_sent_in_feet_when_it_moves` and
//! the live JSBSim check in `docs/backlog.md` (C247).

use crate::interact::{FdmCommand, FdmSender};
use crate::window::Ground;

/// State of the ground-elevation follow: the last elevation sent to JSBSim.
#[derive(Default)]
pub struct GroundFollow {
    last_ft: Option<f64>,
}

impl GroundFollow {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sample the drawn terrain under the aircraft and send it to JSBSim when
    /// it moved. Returns the elevation in metres when a write was sent.
    pub fn update(
        &mut self,
        ground: Option<&Ground>,
        origin_ecef: [f64; 3],
        lat: f64,
        lon: f64,
        commands: Option<&FdmSender>,
    ) -> Option<f64> {
        let tx = commands?;
        let elev_m = ground?.geod_height(origin_ecef, lat, lon)?;
        let elev_ft = fg_sim::jsbsim::terrain_elevation_ft(elev_m);
        if !fg_sim::jsbsim::terrain_elevation_moved(self.last_ft, elev_ft) {
            return None;
        }
        let _ = tx.send(FdmCommand::Set(
            fg_sim::jsbsim::TERRAIN_ELEVATION_FT.to_string(),
            elev_ft,
        ));
        self.last_ft = Some(elev_ft);
        log::debug!("FDM: ground elevation under the aircraft {elev_m:.2} m ASL ({elev_ft:.1} ft)");
        Some(elev_m)
    }
}
