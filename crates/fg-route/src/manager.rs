//! # Mechanism: `/autopilot/route-manager/*` — the plan as properties
//!
//! `FGRouteMgr` (`src/Autopilot/route_mgr.cxx`, 1 386 lines) is the subsystem
//! that makes a flight plan *visible*: it mirrors the legs into the property
//! tree, accepts edits as a command string, tracks the active leg, and publishes
//! the numbers the aircraft's GPS and autopilot read every frame — distance and
//! bearing to the active waypoint (`wp[0]`), to the next one (`wp[1]`), to the
//! destination (`wp-last`), the distance remaining and the estimated time
//! enroute (`ete`).
//!
//! Contract:
//! - the node names are FG's, down to the `wp[0]`/`wp[1]`/`wp-last` trio and
//!   the leg mirror under `route/wp[n]` (`update_mirror`), including the
//!   `-9999.9` sentinel for "this leg has no altitude restriction";
//! - the input language is FG's: `@CLEAR`, `@ACTIVATE`, `@NEXT`, `@PREVIOUS`,
//!   `@JUMP<n>`, `@DELETE<n>`, `@INSERT<n>:<waypoint>` and a bare
//!   `<waypoint>@<alt>` that appends;
//! - an edit re-publishes the mirror (`waypointsChanged`), and the guidance
//!   numbers are recomputed from the path each frame (`update`), with FG's ETA
//!   formatting (`--:--` below 1 kt, minutes above 10 minutes, otherwise
//!   `m:ss`, clamped at 99.999 h);
//! - the manager never flies: it publishes, and the aircraft's own autopilot and
//!   the fgdata delegate act on it.
//!
//! FG reference: `route_mgr.cxx` (`init`, `update`, `update_mirror`,
//! `InputListener::valueChanged`, `setETAPropertyFromDistance`, `activate`,
//! `jumpToIndex`).
//!
//! Verified by: `tests::the_route_manager_mirrors_the_legs`,
//! `tests::the_input_language_is_flightgears`,
//! `tests::the_guidance_numbers_follow_the_active_leg`.
//!
//! Not supported: `@LOAD`/`@SAVE` (file paths and FG's write-authorisation
//! dialog), `flight-time`/`airborne` (they need the simulation clock and the
//! weight-on-wheels chain, which live in the application), the magnetic bearing
//! (`/environment/magnetic-variation-deg` has no provider yet: the true bearing
//! is published and the magnetic one is the true one minus 0).

use fg_props::{PropValue, Tree};

use crate::names;
use crate::parse::RouteParse;
use crate::path::RoutePath;
use crate::performance::AircraftPerformance;
use crate::plan::FlightPlan;
use crate::restrictions::RouteUnits;
use crate::waypoint::{Geo, WPT_ARRIVAL};

/// What the manager needs to know about the aircraft each frame — the few
/// properties `FGRouteMgr::update` reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct Guidance {
    pub lat: f64,
    pub lon: f64,
    /// `/velocities/groundspeed-kt`.
    pub ground_speed_kt: f64,
    /// The magnetic variation to subtract for the `bearing-deg` field.
    pub magnetic_variation_deg: f64,
}

impl Guidance {
    /// Where the numbers come from, in FG's order of preference:
    ///
    /// 1. [`names::GROUNDSPEED_KT`] — FlightGear's own ground speed, which
    ///    `FGInterface` computes from the FDM's north/east velocities;
    /// 2. [`names::JSB_GROUNDSPEED_KT`] — JSBSim's own name for it, which is what
    ///    a stand-alone FDM publishes;
    /// 3. [`names::SPEED_NORTH_FPS`]/[`names::SPEED_EAST_FPS`] — FG's net-FDM
    ///    components: the length of their vector *is* the ground speed;
    /// 4. **calibrated** airspeed ([`names::VCAS_KT`]) as the last resort, and the
    ///    log says ETE is then approximate: with no wind CAS ≈ GS, and an ETE of
    ///    zero would be worse.
    ///
    /// The magnetic variation is FG's [`names::MAGNETIC_VARIATION_DEG`] (absent
    /// until a WMM exists: then `bearing-deg` is the true bearing, as declared in
    /// the module header).
    pub fn from_tree(tree: &Tree) -> Guidance {
        let ground_speed_kt = ground_speed_kt(tree);
        Guidance {
            lat: tree.get_number(names::POSITION_LAT_DEG, 0.0),
            lon: tree.get_number(names::POSITION_LON_DEG, 0.0),
            ground_speed_kt,
            magnetic_variation_deg: tree.get_number(names::MAGNETIC_VARIATION_DEG, 0.0),
        }
    }
}

fn ground_speed_kt(tree: &Tree) -> f64 {
    if tree.get(names::GROUNDSPEED_KT).is_some() {
        return tree.get_number(names::GROUNDSPEED_KT, 0.0);
    }
    if tree.get(names::JSB_GROUNDSPEED_KT).is_some() {
        return tree.get_number(names::JSB_GROUNDSPEED_KT, 0.0);
    }
    let north = tree.get_number(names::SPEED_NORTH_FPS, f64::NAN);
    let east = tree.get_number(names::SPEED_EAST_FPS, f64::NAN);
    if north.is_finite() && east.is_finite() {
        return north.hypot(east) * FT_PER_S_TO_KT;
    }
    log::debug!(
        "route-manager: no ground speed in the tree, falling back to CAS (ETE approximate)"
    );
    tree.get_number(names::VCAS_KT, 0.0)
}

/// Feet per second → knots (`SG_FPS_TO_KT`).
const FT_PER_S_TO_KT: f64 = 0.592_483_801_295_896_3;

/// The route manager: one plan, its path, and the mirror.
#[derive(Clone, Debug, Default)]
pub struct RouteManager {
    plan: Option<FlightPlan>,
    perf: AircraftPerformance,
    path: Option<RoutePath>,
    active: bool,
}

impl RouteManager {
    pub fn new(perf: AircraftPerformance) -> RouteManager {
        RouteManager {
            plan: None,
            perf,
            path: None,
            active: false,
        }
    }

    pub fn performance(&self) -> &AircraftPerformance {
        &self.perf
    }

    pub fn set_performance(&mut self, perf: AircraftPerformance) {
        self.perf = perf.clone();
        if let Some(plan) = self.plan.as_mut() {
            plan.set_performance(perf);
        }
    }

    pub fn plan(&self) -> Option<&FlightPlan> {
        self.plan.as_ref()
    }

    pub fn plan_mut(&mut self) -> Option<&mut FlightPlan> {
        self.path = None;
        self.plan.as_mut()
    }

    /// `FGRouteMgr::setFlightPlan`.
    pub fn set_plan(&mut self, plan: FlightPlan) {
        self.path = None;
        self.plan = Some(plan);
        self.active = false;
    }

    pub fn clear_route(&mut self) {
        self.path = None;
        if let Some(plan) = self.plan.as_mut() {
            plan.clear_legs();
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn current_index(&self) -> i32 {
        self.plan.as_ref().map(|p| p.current_index()).unwrap_or(-1)
    }

    /// `FGRouteMgr::activate`: the plan starts being flown at leg 0.
    pub fn activate(&mut self) -> bool {
        let Some(plan) = self.plan.as_mut() else {
            log::warn!("activate, no flight plan defined");
            return false;
        };
        if self.active {
            log::warn!("duplicate route-activation, no-op");
            return false;
        }
        plan.activate();
        self.active = plan.current_index() >= 0;
        self.path = None;
        self.active
    }

    pub fn deactivate(&mut self) {
        self.active = false;
    }

    /// `FGRouteMgr::jumpToIndex`, guarding the range like FG does.
    pub fn jump_to_index(&mut self, index: i32) -> Result<(), RouteParse> {
        let Some(plan) = self.plan.as_mut() else {
            return Ok(());
        };
        if index < -1 || index >= plan.num_legs() as i32 {
            log::warn!("jumpToIndex: ignoring invalid index: {index}");
            return Ok(());
        }
        plan.set_current_index(index)?;
        self.path = None;
        Ok(())
    }

    /// The active waypoint's restriction, the value the fgdata delegate writes
    /// to `/autopilot/settings/target-altitude-ft` (`route_manager.nas`).
    pub fn active_target_altitude_ft(&self) -> Option<f64> {
        let leg = self.plan.as_ref()?.current_leg()?;
        if leg.altitude_restriction() == crate::RouteRestriction::At {
            Some(leg.altitude_ft())
        } else {
            None
        }
    }

    /// `FGRouteMgr::InputListener::valueChanged`: one command.
    ///
    /// `aircraft` is the position the identifiers are resolved near — FG's
    /// `FlightPlan::waypointFromString` falls back to
    /// `globals->get_aircraft_position()` when the plan has neither a departure
    /// nor a leg. Without it a route typed into an empty plan could not be
    /// started at all ("no vicinity").
    pub fn apply_input(
        &mut self,
        input: &str,
        meter_units: bool,
        aircraft: Option<Geo>,
    ) -> Result<(), RouteParse> {
        let input = input.trim().to_ascii_uppercase();
        if input.is_empty() {
            return Ok(());
        }
        if let Some(rest) = input.strip_prefix('@') {
            let (command, argument) = match rest.find(|c: char| c.is_ascii_digit() || c == ':') {
                Some(pos) => (&rest[..pos], &rest[pos..]),
                None => (rest, ""),
            };
            match command {
                "CLEAR" => {
                    self.clear_route();
                    Ok(())
                }
                "ACTIVATE" => {
                    self.activate();
                    Ok(())
                }
                "NEXT" => self.jump_to_index(self.current_index() + 1),
                "PREVIOUS" => self.jump_to_index(self.current_index() - 1),
                "JUMP" => self.jump_to_index(argument.parse().unwrap_or(-1)),
                "DELETE" => {
                    let index: isize = argument.parse().unwrap_or(0);
                    if let Some(plan) = self.plan.as_mut() {
                        plan.delete_index(index);
                    }
                    self.path = None;
                    Ok(())
                }
                "INSERT" => {
                    let (index, wp) = argument.split_once(':').ok_or_else(|| {
                        RouteParse::new(format!("@INSERT: couldn't parse index from: {input}"))
                    })?;
                    let index: isize = index.parse().unwrap_or(0);
                    self.insert_waypoint(index, wp.trim(), meter_units, aircraft)
                }
                other => Err(RouteParse::new(format!(
                    "route-manager: unknown command @{other}"
                ))),
            }
        } else {
            self.insert_waypoint(-1, &input, meter_units, aircraft)
        }
    }

    fn insert_waypoint(
        &mut self,
        index: isize,
        target: &str,
        meter_units: bool,
        aircraft: Option<Geo>,
    ) -> Result<(), RouteParse> {
        let Some(plan) = self.plan.as_mut() else {
            return Err(RouteParse::new("no flight plan"));
        };
        // FG: the vicinity of an insert index, then the departure, then the last
        // leg, then the aircraft itself.
        let vicinity = plan.vicinity_for_insert_index(index).or(aircraft);
        let wpt = plan.waypoint_from_string(target, vicinity, meter_units)?;
        plan.insert_waypoint(index, wpt);
        self.path = None;
        Ok(())
    }

    /// `FGRouteMgr::update_mirror`: the legs as properties, for other systems
    /// and for the dialog.
    pub fn publish_route(&self, tree: &mut Tree) {
        let mirror = names::route_mirror();
        tree.remove_path(&mirror);
        let Some(plan) = self.plan.as_ref() else {
            tree.set(&format!("{mirror}/num"), PropValue::Int(0));
            return;
        };
        tree.set(
            &format!("{mirror}/num"),
            PropValue::Int(plan.num_legs() as i64),
        );
        // FG publishes the plan's state next to the legs (`FGRouteMgr::init`
        // creates them, `update_mirror` fills them): a UI that opens before the
        // first frame must see "not active" instead of a missing node.
        tree.set(&names::manager("active"), PropValue::Bool(self.active));
        tree.set(
            &names::manager("is-route"),
            PropValue::Bool(plan.is_route()),
        );
        tree.set(
            &names::manager("current-wp"),
            PropValue::Int(plan.current_index() as i64),
        );
        for (i, leg) in plan.legs().iter().enumerate() {
            let wpt = leg.waypoint();
            let base = format!("{mirror}/wp[{i}]");
            tree.set(
                &format!("{base}/id"),
                PropValue::String(wpt.ident.clone().into()),
            );
            if let Some(pos) = wpt.position() {
                tree.set(&format!("{base}/longitude-deg"), PropValue::Float(pos.lon));
                tree.set(&format!("{base}/latitude-deg"), PropValue::Float(pos.lat));
            }
            tree.set(
                &format!("{base}/leg-bearing-true-deg"),
                PropValue::Float(leg.course_deg()),
            );
            tree.set(
                &format!("{base}/leg-distance-nm"),
                PropValue::Float(leg.distance_nm()),
            );
            tree.set(
                &format!("{base}/distance-along-route-nm"),
                PropValue::Float(leg.distance_along_route()),
            );
            if leg.altitude_restriction() != crate::RouteRestriction::None {
                let ft = leg.altitude_ft();
                tree.set(
                    &format!("{base}/altitude-m"),
                    PropValue::Float(ft * crate::METRES_PER_FT),
                );
                tree.set(&format!("{base}/altitude-ft"), PropValue::Float(ft));
                tree.set(
                    &format!("{base}/flight-level"),
                    PropValue::Int(((ft / 1000.0) as i64) * 10),
                );
            } else {
                tree.set(&format!("{base}/altitude-m"), PropValue::Float(-9999.9));
                tree.set(&format!("{base}/altitude-ft"), PropValue::Float(-9999.9));
            }
            if leg.speed_restriction().is_mach() {
                tree.set(
                    &format!("{base}/speed-mach"),
                    PropValue::Float(leg.speed_mach()),
                );
            } else if leg.speed_restriction() != crate::RouteRestriction::None {
                tree.set(
                    &format!("{base}/speed-kts"),
                    PropValue::Float(leg.speed_kts()),
                );
            }
            if wpt.flag(WPT_ARRIVAL) {
                tree.set(&format!("{base}/arrival"), PropValue::Bool(true));
            }
            if wpt.flag(crate::waypoint::WPT_DEPARTURE) {
                tree.set(&format!("{base}/departure"), PropValue::Bool(true));
            }
            if wpt.flag(crate::waypoint::WPT_MISS) {
                tree.set(&format!("{base}/missed-approach"), PropValue::Bool(true));
            }
            tree.set(
                &format!("{base}/generated"),
                PropValue::Bool(wpt.flag(crate::waypoint::WPT_GENERATED)),
            );
        }
        tree.set(
            &names::manager("total-distance"),
            PropValue::Float(plan.total_distance_nm()),
        );
    }

    /// `FGRouteMgr::update`: the guidance numbers for this frame.
    pub fn update(&mut self, tree: &mut Tree, guidance: &Guidance) {
        let Some(plan) = self.plan.as_ref() else {
            return;
        };
        let leg_index = plan.current_index();
        if leg_index < 0 {
            return;
        }
        let path = self.path.get_or_insert_with(|| plan.path());
        let Some(wp_pos) = path.position_for_index(plan, leg_index as isize) else {
            return;
        };
        let here = *guidance;
        let distance_m = fg_navdata::distance_m(here.lat, here.lon, wp_pos.lat, wp_pos.lon);
        let course = fg_navdata::bearing_deg(here.lat, here.lon, wp_pos.lat, wp_pos.lon);
        let total_nm = plan.total_distance_nm();
        let along_nm = plan
            .leg(leg_index as usize)
            .map(|l| l.distance_along_route())
            .unwrap_or(0.0);

        let base = names::wp(0);
        tree.set(
            &format!("{base}/id"),
            PropValue::String(
                plan.leg(leg_index as usize)
                    .map(|l| l.waypoint().ident.clone())
                    .unwrap_or_default()
                    .into(),
            ),
        );
        tree.set(
            &format!("{base}/dist"),
            PropValue::Float(distance_m / crate::METRES_PER_NM),
        );
        tree.set(
            &format!("{base}/true-bearing-deg"),
            PropValue::Float(course),
        );
        tree.set(
            &format!("{base}/bearing-deg"),
            PropValue::Float(course - here.magnetic_variation_deg),
        );
        set_eta(tree, &base, distance_m, here.ground_speed_kt);
        tree.set(
            &format!("{base}/distance-along-route-nm"),
            PropValue::Float(along_nm),
        );
        tree.set(
            &format!("{base}/remaining-distance-nm"),
            PropValue::Float(total_nm - along_nm),
        );

        let mut remaining_nm = distance_m / crate::METRES_PER_NM;
        remaining_nm += total_nm - along_nm;

        if let Some(next) = plan.next_leg() {
            let next_index = leg_index + 1;
            if let Some(next_pos) = path.position_for_index(plan, next_index as isize) {
                let d = fg_navdata::distance_m(here.lat, here.lon, next_pos.lat, next_pos.lon);
                let c = fg_navdata::bearing_deg(here.lat, here.lon, next_pos.lat, next_pos.lon);
                let base = names::wp(1);
                tree.set(
                    &format!("{base}/id"),
                    PropValue::String(next.waypoint().ident.clone().into()),
                );
                tree.set(
                    &format!("{base}/dist"),
                    PropValue::Float(d / crate::METRES_PER_NM),
                );
                tree.set(&format!("{base}/true-bearing-deg"), PropValue::Float(c));
                tree.set(
                    &format!("{base}/bearing-deg"),
                    PropValue::Float(c - here.magnetic_variation_deg),
                );
                set_eta(tree, &base, d, here.ground_speed_kt);
                tree.set(
                    &format!("{base}/distance-along-route-nm"),
                    PropValue::Float(next.distance_along_route()),
                );
                tree.set(
                    &format!("{base}/remaining-distance-nm"),
                    PropValue::Float(total_nm - next.distance_along_route()),
                );
            }
        }

        tree.set(
            &names::manager("distance-remaining-nm"),
            PropValue::Float(remaining_nm),
        );
        let last = names::manager("wp-last");
        tree.set(&format!("{last}/dist"), PropValue::Float(remaining_nm));
        set_eta(
            tree,
            &last,
            remaining_nm * crate::METRES_PER_NM,
            here.ground_speed_kt,
        );
        let ete = if here.ground_speed_kt > 0.0 {
            remaining_nm / here.ground_speed_kt * 3600.0
        } else {
            0.0
        };
        tree.set(&names::manager("ete"), PropValue::Float(ete));
        tree.set(&names::manager("active"), PropValue::Bool(self.active));
        tree.set(
            &names::manager("current-wp"),
            PropValue::Int(leg_index as i64),
        );
    }

    /// The **path's** position of a leg: where the geometry placed it, which for
    /// a dynamic leg is not the waypoint's own (it has none). Cached like the
    /// rest of the path, so the GPS can ask every frame.
    pub fn position_of(&mut self, index: usize) -> Option<Geo> {
        let plan = self.plan.as_ref()?;
        if index >= plan.num_legs() {
            return None;
        }
        let path = self.path.get_or_insert_with(|| plan.path());
        path.position_for_index(plan, index as isize)
    }

    /// The altitude restriction of the active leg, written where FG's delegate
    /// writes it (`/autopilot/settings/target-altitude-ft`).
    pub fn publish_target_altitude(&mut self, tree: &mut Tree) {
        let Some(alt) = self.active_target_altitude_ft() else {
            return;
        };
        tree.set(names::TARGET_ALTITUDE_FT, PropValue::Float(alt));
    }

    /// A leg's altitude for display (`FL330` stays a flight level).
    pub fn leg_altitude_text(&self, index: usize) -> String {
        let Some(leg) = self.plan.as_ref().and_then(|p| p.leg(index)) else {
            return String::new();
        };
        match leg.waypoint().altitude_units() {
            RouteUnits::FlightLevel => format!("FL{:.0}", leg.altitude_ft() / 100.0),
            _ => format!("{:.0} ft", leg.altitude_ft()),
        }
    }
}

/// FG's `FGRouteMgr::setETAPropertyFromDistance`: the `eta`/`eta-seconds` pair.
fn set_eta(tree: &mut Tree, base: &str, distance_m: f64, speed_kt: f64) {
    if speed_kt < 1.0 {
        tree.set(&format!("{base}/eta"), PropValue::String("--:--".into()));
        return;
    }
    let mut eta = distance_m / crate::METRES_PER_NM / speed_kt; // hours
    tree.set(
        &format!("{base}/eta-seconds"),
        PropValue::Int((eta * 3600.0) as i64),
    );
    if eta >= 100.0 {
        eta = 99.999; // FG clamps the display at 99.999
    }
    if eta < (1.0 / 6.0) {
        eta *= 60.0; // within 10 minutes: minutes and seconds
    }
    let major = eta as i64;
    let minor = ((eta - eta.floor()) * 60.0) as i64;
    tree.set(
        &format!("{base}/eta"),
        PropValue::String(format!("{major}:{minor:02}").into()),
    );
}
