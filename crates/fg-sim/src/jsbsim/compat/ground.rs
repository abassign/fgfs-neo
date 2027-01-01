//! # JS-11: the stand-alone JSBSim ground is a sphere at a constant elevation
//!
//! **Workaround.** FlightGear samples the ground under every wheel from the
//! scenery ground cache (`FGInterface::get_agl_ft`, `FDM/groundcache.cxx`) and
//! refreshes the runway elevation as the aircraft moves
//! (`FGInterface::_update_ground_elev_at_pos`, `FDM/flight.cxx`). A stand-alone
//! JSBSim installs `FGDefaultGroundCallback`, a sphere with one
//! `mTerrainElevation` (`input_output/FGGroundCallback.cpp`): a runway that
//! climbs under the wheels leaves the aircraft at the threshold altitude and
//! buried in the drawn surface. `FGPropagate::bind` exposes that elevation as
//! the writable `position/terrain-elevation-asl-ft` (feet ASL,
//! `models/FGPropagate.cpp`); the viewer samples the drawn terrain under the
//! aircraft and sends it here.
//!
//! Verified by: `terrain_elevation_is_sent_in_feet_when_it_moves`.
//!
//! Removal condition: the in-process physics with FlightGear's ground callback
//! (ADR 0002), or JSBSim's stand-alone callback reads a terrain height function.

/// JSBSim's writable ground elevation, feet ASL (`FGPropagate::bind`).
pub const TERRAIN_ELEVATION_FT: &str = "position/terrain-elevation-asl-ft";

/// Metres to the feet JSBSim's terrain elevation property expects.
pub fn terrain_elevation_ft(metres: f64) -> f64 {
    metres / 0.3048
}

/// Whether the ground elevation moved enough to be sent to the FDM again.
/// The dead band (0.05 ft ≈ 1.5 cm) keeps a parked aircraft silent while
/// still following a runway slope within a fraction of a wheel radius.
pub fn terrain_elevation_moved(last_ft: Option<f64>, new_ft: f64) -> bool {
    last_ft.is_none_or(|old| (new_ft - old).abs() > 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_elevation_is_sent_in_feet_when_it_moves() {
        // LOWI runway: 575.66 m at the 26 threshold = 1888.6 ft.
        let ft = terrain_elevation_ft(575.66);
        assert!((ft - 1888.648).abs() < 0.01, "{ft}");
        // Nothing sent before the first update; a parked aircraft is silent;
        // a slope step larger than the dead band goes to JSBSim.
        assert!(terrain_elevation_moved(None, ft));
        assert!(!terrain_elevation_moved(Some(ft), ft + 0.01));
        assert!(terrain_elevation_moved(Some(ft), ft + 0.2));
    }
}
