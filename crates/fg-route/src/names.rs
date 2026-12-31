//! # FG names used by the route navigator (ADR 0004 §6: named once)
//!
//! Every property path and XML element name this crate writes or reads, with
//! the FG file it comes from. Application code must not spell them again.

/// The route manager subtree (`src/Autopilot/route_mgr.cxx:36`).
pub const MANAGER: &str = "/autopilot/route-manager";

/// The aircraft's performance table, read by `AircraftPerformance`
/// (`src/Aircraft/AircraftPerformance.cxx:153`).
pub const AIRCRAFT_PERFORMANCE: &str = "/aircraft/performance";

/// The aircraft's tags, the fallback for guessing an ICAO category
/// (`AircraftPerformance.cxx:77`).
pub const SIM_TAGS: &str = "/sim/tags";

/// Where the default GPS delegate writes the active restriction
/// (`Nasal/route_manager.nas`, `currentWaypointChanged`).
pub const TARGET_ALTITUDE_FT: &str = "/autopilot/settings/target-altitude-ft";

/// The built-in GPS subtree (`Nasal/route_manager.nas`, `GPSPath`).
pub const GPS: &str = "/instrumentation/gps";

/// `/autopilot/route-manager/wp[n]`: the leg mirror (`FGRouteMgr::updateRoute`).
pub fn wp(index: usize) -> String {
    format!("{MANAGER}/wp[{index}]")
}

/// One field of a leg mirror, e.g. `wp_field(3, "leg-distance-nm")`.
pub fn wp_field(index: usize, field: &str) -> String {
    format!("{}/{}", wp(index), field)
}

/// `/autopilot/route-manager/input`: the command/listener node
/// (`FGRouteMgr::InputListener`).
pub fn input() -> String {
    manager("input")
}

/// A child of the route manager subtree, e.g. `manager("total-distance")` →
/// `/autopilot/route-manager/total-distance` (`FGRouteMgr::init`).
pub fn manager(child: &str) -> String {
    format!("{MANAGER}/{child}")
}

/// `/autopilot/route-manager/route`: the leg mirror (`FGRouteMgr::update_mirror`
/// writes `route/wp[n]`, `route/num`).
pub fn route_mirror() -> String {
    manager("route")
}

// --- the aircraft state the guidance reads (FG's own names) ---------------

/// `/position/latitude-deg` (`FGInterface`/`FGNetFDM`).
pub const POSITION_LAT_DEG: &str = "/position/latitude-deg";
/// `/position/longitude-deg`.
pub const POSITION_LON_DEG: &str = "/position/longitude-deg";
/// `/velocities/groundspeed-kt`: FlightGear's own ground speed, what
/// `FGRouteMgr` reads for the ETE.
pub const GROUNDSPEED_KT: &str = "/velocities/groundspeed-kt";
/// `/velocities/vg-kts`: JSBSim's name for the same number.
pub const JSB_GROUNDSPEED_KT: &str = "/velocities/vg-kts";
/// `/velocities/speed-north-fps`, `/velocities/speed-east-fps`: FG's net-FDM
/// components, whose vector length is the ground speed.
pub const SPEED_NORTH_FPS: &str = "/velocities/speed-north-fps";
pub const SPEED_EAST_FPS: &str = "/velocities/speed-east-fps";
/// `/velocities/vc-kts`: calibrated airspeed, the last resort.
pub const VCAS_KT: &str = "/velocities/vc-kts";
/// `/environment/magnetic-variation-deg` (`FGRouteMgr`'s `magvar`).
pub const MAGNETIC_VARIATION_DEG: &str = "/environment/magnetic-variation-deg";

/// The `<flightplan>` XML elements, as `FlightPlan::saveToProperties` writes
/// them.
pub mod xml {
    pub const ROOT: &str = "PropertyList";
    pub const PLAN: &str = "flightplan";
    pub const ROUTE: &str = "route";
    pub const WP: &str = "wp";
    pub const DEPARTURE: &str = "departure";
    pub const DESTINATION: &str = "destination";
    pub const CRUISE: &str = "cruise";
}
