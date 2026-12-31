//! # The flight plan (`FlightPlan`, `RoutePath`, `AircraftPerformance`)
//!
//! FlightGear's route navigator, ported mechanism by mechanism. It is the piece
//! that turns the navigation database into something that can be *flown*:
//! a list of legs (horizontal), altitude/speed restrictions and a climb/descent
//! profile (vertical), and the data the aircraft's own autopilot reads from
//! `/autopilot/route-manager/*`.
//!
//! FG reference (all under `src/Navaids/`, plus `src/Aircraft/`):
//!
//! | FG | here | what |
//! |---|---|---|
//! | `FlightPlan.cxx` (2 346 lines) | [`plan`], [`leg`], [`plan_header`], [`plan_icao`], [`xml`], [`parse`] | legs, XML `<flightplan>`, ICAO route string with `via` airways, sequencing |
//! | `routePath.cxx` (1 289) | [`path`], [`turn`], `turn_waypoint` | turn geometry (fly-by/fly-over, compensation), leg course/distance, VNAV altitudes |
//! | `AircraftPerformance.cxx` (394) | [`performance`] | climb/descent brackets, CAS→Mach→GS, ETA/ETE |
//! | `route.cxx` (755) | [`restrictions`], [`waypoint`] | restriction/unit conversions, waypoint kinds |
//! | `Autopilot/route_mgr.cxx` (1 386) | [`manager`] | `/autopilot/route-manager/*`, input commands |
//!
//! What this crate must **not** do:
//! - it does not fly. The vertical profile is *published*, and the aircraft's
//!   own autopilot (its XML `<autopilot>`/`Systems/*.xml`, its Nasal) follows
//!   it — the fgdata delegate does exactly that (`Nasal/route_manager.nas`
//!   writes `/autopilot/settings/target-altitude-ft` for an `AT` restriction);
//! - it does not read files itself: the navigation database comes from
//!   `fg-navdata`, and the XML of a plan from the caller (a `&str`);
//! - it does not know about the scene or the renderer (no wgpu, no `fg-scene`).
//!
//! ## SID/STAR/approach
//!
//! The procedures themselves are **aircraft data** in FG (they come from the
//! nav database and are built into waypoints by fgdata's Nasal delegate), so
//! the plan carries `departure/runway/sid`, `destination/runway/star/approach`
//! and their transitions as *names*: whoever builds the legs (the delegate, or
//! a caller) uses [`plan::FlightPlan::set_departure`] and friends exactly like
//! the C++ does. Reproducing the delegate in Rust would be a second
//! implementation of FG data — that is what `registerFlightPlanDelegate` is for
//! (see `docs/backlog.md`, R4).
//!
//! ## Not supported yet (declared, not silent)
//!
//! - **dynamic leg types other than `hdgToAlt`** (`radialIntercept`,
//!   `dmeIntercept`, `vectors`): FG computes their positions geometrically in
//!   `computeDynamicPosition`; here they are logged and skipped. `hdgToAlt` *is*
//!   placed (heading × VNAV altitude, FG's rule);
//! - `Airway::Network::route` (the multi-airway search between two arbitrary
//!   points) and `RoutePath::positionAlongVia`;
//! - GPX and plain-text flight-plan files (FG reads them too, `loadGpxFormat`);
//! - the `-set.xml` `--flight-plan` command line option (the wiring is in the
//!   application, not here).
//!
//! ## Contract of the whole crate
//!
//! - input: an `fg-navdata::NavData` (or `None` for a plan made of coordinates),
//!   a route string/the XML FG writes, and a vicinity for identifier lookup;
//! - output: legs with ident/position/flags/restrictions, course and distance
//!   per leg, total distance, duration, and the property nodes FG's route
//!   manager publishes;
//! - invariants: the current leg index is always valid or `-1`; `distanceNm()`
//!   of leg 0 is 0 (FG's `computeDistanceForIndex`); a `via` is expanded before
//!   it can be flown; a plan that fails to load leaves the previous one intact.

pub mod compat;
pub mod gps;
pub mod leg;
pub mod manager;
pub mod names;
pub mod parse;
pub mod path;
pub mod performance;
pub mod plan;
pub mod plan_header;
pub mod plan_icao;
pub mod restrictions;
pub mod turn;
mod turn_waypoint;
pub mod waypoint;
pub mod xml;

pub use gps::{Gps, GpsConfig, GpsMode};
pub use leg::{FlightRules, FlightType, Leg};
pub use manager::{Guidance, RouteManager};
pub use parse::{RouteParse, expand_via, waypoint_from_string};
pub use path::RoutePath;
pub use performance::AircraftPerformance;
pub use plan::FlightPlan;
pub use restrictions::{RouteRestriction, RouteUnits};
pub use waypoint::{Waypoint, WaypointKind};

/// Nautical miles → metres (`SG_NM_TO_METER`).
pub const METRES_PER_NM: f64 = 1852.0;
/// Feet → metres (`SG_FEET_TO_METER`).
pub const METRES_PER_FT: f64 = 0.3048;
/// Knots → metres per second (`SG_KT_TO_MPS`).
pub const MPS_PER_KT: f64 = 0.514_444_444;
/// Standard gravity (`SG_g0_m_p_s2`), for the turn radius.
pub const G0: f64 = 9.80665;
