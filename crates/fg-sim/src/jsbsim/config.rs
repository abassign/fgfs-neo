//! # Mechanism: what to start, and where its caches live
//!
//! FG reference: JSBSim's `--initfile` (`<initialize version="2.0">`),
//! `--property=`, `--simulation-rate`; FG's `FGInitialCondition` passes the same
//! quantities.
//!
//! Contract: [`Initial`] always describes a **reference point** (the CG) and the
//! ground under it; [`init_xml`] is the only writer of JSBSim's IC file, and it
//! uses ECEF cartesian coordinates (geodetic lat/lon there are read as
//! *geocentric*, 0.19° off — C73).
//!
//! Verified by: `init_file_has_position_orientation_and_velocity`,
//! `io_elements_go_inside_the_fdm_config` (in [`super::root`]).
//!
//! Quarantine: none.

use std::path::PathBuf;

use super::os::{cache_root, sanitize};

/// Where to start the aircraft.
#[derive(Clone, Copy, Debug)]
pub struct Initial {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub altitude_m: f64,
    pub heading_deg: f64,
    pub pitch_deg: f64,
    pub roll_deg: f64,
    /// Calibrated airspeed in knots (`None` = rest on the ground).
    pub speed_kt: Option<f64>,
    /// Terrain elevation (metres ASL) from the scenery we actually draw, if
    /// known. `Some` means "`altitude_m` is the reference point and the ground
    /// is *here*"; `None` falls back to "`altitude_m` is the terrain and the CG
    /// sits `rest_height_m` above it".
    ///
    /// This matters: handing JSBSim a nominal altitude instead of the elevation
    /// of the rendered runway makes the whole aircraft float (or sink) by the
    /// difference - the "aircraft is high above the ground" report (C99).
    pub terrain_alt_m: Option<f64>,
    /// Height of the **centre of gravity above the wheels**, metres.
    ///
    /// JSBSim's initial conditions position the CG, so a parked aircraft must
    /// start at `terrain + rest_height`; starting *at* the terrain buries the
    /// gear by `rest_height`, the gear springs (20-30 klb/ft on the G91) fire
    /// and the aircraft is launched (`compression 5.27 ft`, pitch +50 deg,
    /// heading flipping 180 deg). The value comes from the model geometry (the
    /// renderer measures the lowest point of the animated pose), never from a
    /// per-aircraft constant.
    pub rest_height_m: f64,
}

impl Initial {
    /// Set the CG height above the wheels (metres).
    pub fn with_rest_height(mut self, metres: f64) -> Self {
        self.rest_height_m = metres.max(0.0);
        self
    }

    /// Give JSBSim the **real** ground elevation (e.g. the runway read from the
    /// scenery), keeping `altitude_m` as the reference point of the aircraft.
    pub fn with_terrain(mut self, terrain_alt_m: f64) -> Self {
        self.terrain_alt_m = Some(terrain_alt_m);
        self
    }

    /// Parked at a runway threshold, heading down the runway.
    /// `altitude_m` is the **terrain** altitude; the CG is placed
    /// `rest_height_m` above it (set it via [`Initial::with_rest_height`]).
    pub fn parked(lat_deg: f64, lon_deg: f64, altitude_m: f64, heading_deg: f64) -> Self {
        Self {
            lat_deg,
            lon_deg,
            altitude_m,
            heading_deg,
            pitch_deg: 0.0,
            roll_deg: 0.0,
            speed_kt: None,
            terrain_alt_m: None,
            rest_height_m: 0.0,
        }
    }
}

/// How to run the FDM process.
#[derive(Clone)]
pub struct Config {
    /// The `JSBSim` binary (FlightGear's build is fine).
    pub binary: PathBuf,
    /// FG data root: `Aircraft/Generic/JSBSim/{Engines,Systems}` + `Engines/`.
    pub fgdata: PathBuf,
    /// Aircraft folder (where the JSBSim XML and its `Systems/` live).
    pub aircraft_dir: PathBuf,
    /// JSBSim model name: the folder is `<aircraft_name>/<aircraft_name>.xml`.
    pub aircraft_name: String,
    /// The JSBSim model XML (`…-JSBSim.xml` in FG trees).
    pub model_xml: PathBuf,
    pub initial: Initial,
    /// FG-side defaults the model expects to find (`--property=path=value`).
    ///
    /// Careful: FG's JSBSim wrapper applies `--property` **only** to names
    /// containing `simulation` (`src/FDM/JSBSim/JSBSim.cpp`), so this list is
    /// documentation plus the rate options; nodes the model needs must be
    /// created by a `<property>` declaration (see `glue_inputs`).
    pub seed: Vec<(String, f64)>,
    /// The nodes FG's controls→FCS glue reads, declared in the copied model so
    /// they exist before JSBSim sets its outputs up (`glue::sources`).
    pub glue_inputs: Vec<String>,
    /// FG aliases under `/fdm/jsbsim/…` as `(source, target)` relative names:
    /// the aircraft's -set.xml aliases one node onto another (`h-b_mac` →
    /// `h_b-mac-ft`), and a stand-alone JSBSim does not know FG aliases. A copy
    /// is added to the generated `renderer-glue` system.
    pub glue_aliases: Vec<(String, String)>,
    /// UDP port for the `FGNetFDM` stream.
    pub fdm_port: u16,
    /// TCP port of JSBSim's `set`/`get` input socket.
    pub ctrl_port: u16,
    /// `FGNetFDM` state packets per second.
    pub rate_hz: u32,
    /// UDP port of the **CSV property stream** (one datagram per step with every
    /// property the animations read). This replaces polling `get`s: no round
    /// trip, no per-property cost.
    pub stream_port: u16,
    /// Properties carried by the CSV stream, in JSBSim order (the first field of
    /// every datagram is the simulation time).
    pub stream_paths: Vec<String>,
    /// Split of the same properties into **rate classes** (C107). When empty the
    /// single stream above carries them all at `rate_hz`; otherwise JSBSim writes
    /// one stream per class at its own rate.
    pub streams: Vec<crate::rates::StreamSpec>,
    /// JSBSim's integration rate (`--simulation-rate`), in Hz. It must be above
    /// `rate_hz`: an answer to a `get` costs one integrator tick, so the
    /// integrator has to tick faster than we read or the queue lags behind.
    pub integration_hz: u32,
}

impl Config {
    /// Default ports for the renderer (FlightGear itself uses 5500 for its own
    /// net_fdm input, so we stay clear of it).
    pub const FDM_PORT: u16 = 5510;
    pub const CTRL_PORT: u16 = 5511;
    pub const STREAM_PORT: u16 = 5513;
}

impl Config {
    /// Where the learned seed list is cached (outside the JSBSim root, which is
    /// rebuilt from scratch at every start).
    /// Where the learned rate-class split lives (C107).
    pub fn classes_path(&self) -> PathBuf {
        classes_path_for(&self.aircraft_name, self.stream_port)
    }

    pub fn learned_path(&self) -> PathBuf {
        cache_root().join(format!(
            "{}-{}.seed",
            sanitize(&self.aircraft_name),
            self.fdm_port
        ))
    }
}

/// Cache file of the properties that **exist** in this JSBSim model.
pub fn paths_path_for(aircraft_name: &str, fdm_port: u16) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-paths.json",
        sanitize(aircraft_name),
        fdm_port
    ))
}

/// Cache file of the rate-class split for one aircraft.
pub fn classes_path_for(aircraft_name: &str, stream_port: u16) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-classes.json",
        sanitize(aircraft_name),
        stream_port
    ))
}

/// Initial conditions in JSBSim's `<initialize version="2.0">` format.
pub(super) fn init_xml(initial: &Initial) -> String {
    let velocity = match initial.speed_kt {
        Some(speed) => format!(
            "  <velocity frame=\"LOCAL\" unit=\"KTS\"><x>{speed:.3}</x><y>0</y><z>0</z></velocity>\n"
        ),
        None => String::new(),
    };
    // The CG sits above the wheels: JSBSim's IC places the reference point, so
    // "parked" means `terrain + rest_height` (C99). When the caller knows the
    // real ground elevation, `altitude_m` already *is* the reference point and
    // the ground comes from the scenery.
    let (cg_alt_m, terrain_alt_m) = match initial.terrain_alt_m {
        // Parked on a known runway surface: JSBSim positions the **CG**, so it
        // has to sit `rest_height_m` above the terrain, never at the nominal
        // `--at` reference (which is the aircraft reference point / preset, and
        // may be metres off the plane the wheels touch).
        Some(ground) => (ground + initial.rest_height_m, ground),
        None => (
            initial.altitude_m + initial.rest_height_m,
            initial.altitude_m,
        ),
    };
    // ECEF **cartesian** coordinates, not <latitude>/<longitude>: JSBSim's
    // `Load_v2` takes the geodetic values of that branch as geocentric, which
    // places the aircraft ~0.19° (21 km at our latitudes) off. The ECEF triple
    // is unambiguous.
    let [x, y, z] = fg_scene::geo::geod_to_ecef(initial.lat_deg, initial.lon_deg, cg_alt_m);
    format!(
        "<?xml version=\"1.0\"?>\n<initialize version=\"2.0\">\n  \
         <elevation unit=\"FT\">{:.2}</elevation>\n  \
         <position frame=\"ECEF\">\n    \
         <x unit=\"FT\">{:.4}</x>\n    \
         <y unit=\"FT\">{:.4}</y>\n    \
         <z unit=\"FT\">{:.4}</z>\n  </position>\n  \
         <orientation frame=\"LOCAL\" unit=\"DEG\">\n    \
         <x>{:.3}</x>\n    \
         <y>{:.3}</y>\n    \
         <z>{:.3}</z>\n  </orientation>\n{velocity}</initialize>\n",
        // `<elevation>` is the *terrain*; without it JSBSim puts the ground at
        // 0 m and the aircraft falls (wheels never touch). It comes from the
        // scenery when known, otherwise from the nominal altitude (C99).
        terrain_alt_m / 0.3048,
        x / 0.3048,
        y / 0.3048,
        z / 0.3048,
        initial.roll_deg,
        initial.pitch_deg,
        initial.heading_deg
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_file_has_position_orientation_and_velocity() {
        let parked = init_xml(&Initial::parked(47.2588, 11.3310, 584.5, 80.0));
        assert!(parked.contains("<position frame=\"ECEF\">"));
        // ECEF cartesiano: niente <latitude>, che JSBSim interpreta come
        // geocentrica (0.19° di scarto, vedi C73).
        assert!(!parked.contains("<latitude"), "niente lat/lon nell'IC");
        let [x, _, _] = fg_scene::geo::geod_to_ecef(47.2588, 11.3310, 584.5);
        assert!(
            parked.contains(&format!("<x unit=\"FT\">{:.4}</x>", x / 0.3048)),
            "x ECEF in piedi: {parked}"
        );
        assert!(!parked.contains("<velocity"), "da fermo: nessuna velocità");

        let airborne = Initial {
            speed_kt: Some(120.0),
            ..Initial::parked(47.0, 11.0, 1500.0, 260.0)
        };
        assert!(init_xml(&airborne).contains("<x>120.000</x>"));
    }
}
