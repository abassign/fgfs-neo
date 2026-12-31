//! # Mechanism: the flight plan (legs, header, cruise, sequencing)
//!
//! `FlightPlan` is FG's list of legs plus the ICAO header around it. A **route**
//! (`is-route`) may contain `Via` placeholders and cannot be flown; a **flight
//! plan** has them expanded and knows which leg is current. That distinction is
//! FG's (`FlightPlan::create` / `createRoute`) and everything downstream depends
//! on it: the GPS flies a plan, the route manager dialog edits a route.
//!
//! Contract:
//! - `insert_waypoints` expands `Via` placeholders (unless the plan is a route)
//!   and keeps `currentIndex` valid the way FG does (a leg inserted at or before
//!   the current one shifts the index);
//! - `activate()` resets the current leg to 0 and expands the `via`s; `finish()`
//!   clears it — but only on a plan, never on a route;
//! - `rebuild_leg_data()` (called after every edit) fills each leg's course,
//!   length and distance-along-route from [`crate::path::RoutePath`], and the
//!   total distance **excludes missed-approach legs** (FG's rule, so a plan with
//!   a missed approach does not look twice as long);
//! - the departure/destination/runway/SID/STAR/approach are **names**: the legs
//!   they imply are built by whoever owns the procedure data (fgdata's Nasal
//!   delegate, R4), exactly as in FG, where `setDeparture` only notifies the
//!   delegate;
//! - `waypoint_from_string`/`parse_icao_route_string` are FG's entry points for
//!   typed routes; a parse error leaves the plan untouched.
//!
//! FG reference: `src/Navaids/FlightPlan.cxx` and `.hxx` (legs, header, cruise,
//! sequencing, ICAO route string).
//!
//! Verified by: `contract_route.rs` (legs and sequencing),
//! `tests::an_icao_route_string_expands_its_airways`.
//!
//! Not supported: delegates (the C++ `FlightPlan::Delegate` callbacks are how
//! fgdata's Nasal hooks into a plan; the hooks themselves are R4),
//! `pointAlongRoute`'s turn geometry, and the GPX/plain-text file formats.

use std::sync::Arc;

use fg_navdata::{NavData, Positioned};

pub use crate::leg::{FlightRules, FlightType, Leg};
use crate::parse::{RouteParse, expand_via};
use crate::path::RoutePath;
use crate::performance::AircraftPerformance;
use crate::waypoint::{
    Geo, WPT_APPROACH, WPT_ARRIVAL, WPT_DEPARTURE, WPT_MISS, Waypoint, WaypointKind,
};

/// A flight plan (or a route: `is_route`).
#[derive(Clone, Debug)]
pub struct FlightPlan {
    pub(crate) is_route: bool,
    pub(crate) ident: String,
    pub(crate) callsign: String,
    pub(crate) remarks: String,
    pub(crate) aircraft_type: String,
    pub(crate) flight_rules: FlightRules,
    pub(crate) flight_type: FlightType,
    pub(crate) cruise_knots: i32,
    pub(crate) cruise_mach: f64,
    pub(crate) cruise_kph: i32,
    pub(crate) cruise_flight_level: i32,
    pub(crate) cruise_altitude_ft: i32,
    pub(crate) cruise_altitude_m: i32,
    pub(crate) estimated_duration: i32,
    pub(crate) departure: Option<Positioned>,
    pub(crate) departure_runway: Option<String>,
    pub(crate) sid: Option<String>,
    pub(crate) sid_transition: Option<String>,
    pub(crate) destination: Option<Positioned>,
    pub(crate) destination_runway: Option<String>,
    pub(crate) star: Option<String>,
    pub(crate) star_transition: Option<String>,
    pub(crate) approach: Option<String>,
    pub(crate) approach_transition: Option<String>,
    pub(crate) alternate: Option<Positioned>,
    pub(crate) current_index: i32,
    pub(crate) follow_leg_track_to_fix: bool,
    pub(crate) aircraft_category: char,
    pub(crate) max_fly_by_turn_angle: f64,
    pub(crate) legs: Vec<Leg>,
    pub(crate) total_distance_nm: f64,
    pub(crate) nav: Option<Arc<NavData>>,
    /// The aircraft's profile, when the caller has one: FG's `RoutePath` reads
    /// it from `/aircraft/performance/*` when it builds the path, so a plan's
    /// leg lengths depend on it (the turn radius).
    pub(crate) perf: Option<AircraftPerformance>,
}

impl FlightPlan {
    /// FG's `FlightPlan::create`: a flyable plan, no legs.
    pub fn new(nav: Option<Arc<NavData>>) -> FlightPlan {
        FlightPlan::with_route_flag(nav, false)
    }

    /// FG's `FlightPlan::createRoute`: a route being planned (may hold `via`s).
    pub fn route(nav: Option<Arc<NavData>>) -> FlightPlan {
        FlightPlan::with_route_flag(nav, true)
    }

    pub(crate) fn with_route_flag(nav: Option<Arc<NavData>>, is_route: bool) -> FlightPlan {
        FlightPlan {
            is_route,
            ident: String::new(),
            callsign: String::new(),
            remarks: String::new(),
            aircraft_type: String::new(),
            flight_rules: FlightRules::Vfr,
            flight_type: FlightType::Other,
            cruise_knots: 0,
            cruise_mach: 0.0,
            cruise_kph: 0,
            cruise_flight_level: 0,
            cruise_altitude_ft: 0,
            cruise_altitude_m: 0,
            estimated_duration: 0,
            departure: None,
            departure_runway: None,
            sid: None,
            sid_transition: None,
            destination: None,
            destination_runway: None,
            star: None,
            star_transition: None,
            approach: None,
            approach_transition: None,
            alternate: None,
            current_index: -1,
            follow_leg_track_to_fix: false,
            aircraft_category: 'B',
            max_fly_by_turn_angle: 90.0,
            legs: Vec::new(),
            total_distance_nm: 0.0,
            nav,
            perf: None,
        }
    }

    /// The performance profile used for the path (turn radius), when known.
    pub fn performance(&self) -> Option<&AircraftPerformance> {
        self.perf.as_ref()
    }

    pub fn set_performance(&mut self, perf: AircraftPerformance) {
        self.perf = Some(perf);
        self.rebuild_leg_data();
    }

    /// The navigation database this plan resolves identifiers against.
    pub fn navdata(&self) -> Option<&NavData> {
        self.nav.as_deref()
    }

    pub fn set_navdata(&mut self, nav: Arc<NavData>) {
        self.nav = Some(nav);
    }

    pub fn is_route(&self) -> bool {
        self.is_route
    }

    pub fn is_active(&self) -> bool {
        !self.is_route && self.current_index >= 0
    }

    pub fn ident(&self) -> &str {
        &self.ident
    }

    pub fn set_ident(&mut self, ident: impl Into<String>) {
        self.ident = ident.into();
    }

    pub fn num_legs(&self) -> usize {
        self.legs.len()
    }

    pub fn leg(&self, index: usize) -> Option<&Leg> {
        self.legs.get(index)
    }

    pub fn leg_mut(&mut self, index: usize) -> Option<&mut Leg> {
        self.legs.get_mut(index)
    }

    pub fn legs(&self) -> &[Leg] {
        &self.legs
    }

    pub fn current_index(&self) -> i32 {
        self.current_index
    }

    pub fn current_leg(&self) -> Option<&Leg> {
        if self.current_index < 0 {
            return None;
        }
        self.legs.get(self.current_index as usize)
    }

    pub fn next_leg(&self) -> Option<&Leg> {
        if self.current_index < 0 {
            return None;
        }
        self.legs.get(self.current_index as usize + 1)
    }

    pub fn previous_leg(&self) -> Option<&Leg> {
        if self.current_index <= 0 {
            return None;
        }
        self.legs.get(self.current_index as usize - 1)
    }

    /// FG's `setCurrentIndex`, with the same range check.
    pub fn set_current_index(&mut self, index: i32) -> Result<(), RouteParse> {
        if index < -1 || index >= self.legs.len() as i32 {
            return Err(RouteParse::new(format!("invalid leg index {index}")));
        }
        self.current_index = index;
        Ok(())
    }

    /// FG's `insertWayptAtIndex`: `-1` (or past the end) appends.
    pub fn insert_waypoint(&mut self, index: isize, wpt: Waypoint) -> usize {
        let index = self.clamp_index(index) as isize;
        self.insert_waypoints(index, vec![wpt]);
        index as usize
    }

    /// FG's `insertWayptsAtIndex`, including the `via` expansion on a plan.
    pub fn insert_waypoints(&mut self, index: isize, wpts: Vec<Waypoint>) {
        if wpts.is_empty() {
            return;
        }
        let index = self.clamp_index(index);
        let mut to_insert = wpts;
        if !self.is_route && index > 0 {
            let preceding = self.legs[index - 1].waypoint.clone();
            to_insert = self.expand_any_via(&preceding, to_insert);
        }
        let added = to_insert.len();
        // FG: current index shifts when the insert lands at or before it.
        let end_index = index + added; // one past the last inserted leg
        if self.current_index >= 0 && self.current_index as usize >= end_index - 1 {
            self.current_index += added as i32;
        }
        let legs: Vec<Leg> = to_insert.into_iter().map(Leg::new).collect();
        self.legs.splice(index..index, legs);
        self.rebuild_leg_data();
    }

    fn clamp_index(&self, index: isize) -> usize {
        if index < 0 || index as usize > self.legs.len() {
            self.legs.len()
        } else {
            index as usize
        }
    }

    fn expand_any_via(&self, preceding: &Waypoint, wpts: Vec<Waypoint>) -> Vec<Waypoint> {
        let Some(nav) = self.nav.as_deref() else {
            // No database: a `via` cannot be expanded, and a plan that kept it
            // would not be flyable. Report and drop it (FG cannot reach here
            // without a database either).
            return wpts
                .into_iter()
                .filter(|w| {
                    if w.kind.is_via() {
                        log::warn!("via {} dropped: no navigation database", w.ident);
                        false
                    } else {
                        true
                    }
                })
                .collect();
        };
        let mut out = Vec::with_capacity(wpts.len());
        let mut previous = preceding.clone();
        for w in wpts {
            if w.kind.is_via() {
                match expand_via(nav, &w, &previous) {
                    Ok(mut points) => {
                        if let Some(last) = points.last() {
                            previous = last.clone();
                        }
                        out.append(&mut points);
                    }
                    Err(e) => log::warn!("via not expanded: {e}"),
                }
            } else {
                previous = w.clone();
                out.push(w);
            }
        }
        out
    }

    /// FG's `deleteIndex`, with negative indices counting from the end.
    pub fn delete_index(&mut self, index: isize) {
        let idx = if index < 0 {
            self.legs.len() as isize + index
        } else {
            index
        };
        if idx < 0 || idx as usize >= self.legs.len() {
            log::warn!("deleteIndex with invalid index: {index}");
            return;
        }
        self.legs.remove(idx as usize);
        if self.current_index == idx as i32 {
            self.current_index = -1;
        } else if self.current_index > idx as i32 {
            self.current_index -= 1;
        }
        self.rebuild_leg_data();
    }

    /// FG's `clearAll`: header, procedures and legs.
    pub fn clear_all(&mut self) {
        self.departure = None;
        self.departure_runway = None;
        self.destination = None;
        self.destination_runway = None;
        self.alternate = None;
        self.sid = None;
        self.sid_transition = None;
        self.star = None;
        self.star_transition = None;
        self.approach = None;
        self.approach_transition = None;
        self.cruise_knots = 0;
        self.cruise_mach = 0.0;
        self.cruise_kph = 0;
        self.cruise_flight_level = 0;
        self.cruise_altitude_ft = 0;
        self.cruise_altitude_m = 0;
        self.clear_legs();
    }

    /// FG's `clearLegs`: the legs go, the header stays.
    pub fn clear_legs(&mut self) {
        self.legs.clear();
        self.current_index = -1;
        self.rebuild_leg_data();
    }

    /// FG's `clearWayptsWithFlag`: removes the legs carrying `flag` (the SID or
    /// STAR machinery) and keeps the current index pointing at the same leg.
    pub fn clear_waypoints_with_flag(&mut self, flag: u32) -> usize {
        let current = self.current_index;
        let current_is_cleared = self.current_leg().is_some_and(|l| l.waypoint().flag(flag));
        let removed = self.legs.iter().filter(|l| l.waypoint().flag(flag)).count();
        if removed == 0 {
            return 0;
        }
        let cleared_before_current = if current >= 0 {
            self.legs
                .iter()
                .take(current as usize)
                .filter(|l| l.waypoint().flag(flag))
                .count() as i32
        } else {
            0
        };
        self.current_index = if current_is_cleared {
            // FG: "safest is to select no waypoint and let the user re-activate"
            -1
        } else if current >= 0 {
            current - cleared_before_current
        } else {
            current
        };
        self.legs.retain(|l| !l.waypoint().flag(flag));
        self.rebuild_leg_data();
        removed
    }

    /// The first leg without `WPT_DEPARTURE` (`-1` if there is none).
    pub fn index_of_first_non_departure_waypoint(&self) -> i32 {
        self.legs
            .iter()
            .position(|l| !l.waypoint().flag(WPT_DEPARTURE))
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    pub fn index_of_first_arrival_waypoint(&self) -> i32 {
        self.legs
            .iter()
            .position(|l| l.waypoint().flag(WPT_ARRIVAL))
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    pub fn index_of_first_approach_waypoint(&self) -> i32 {
        self.legs
            .iter()
            .position(|l| l.waypoint().flag(WPT_APPROACH))
            .map(|i| i as i32)
            .unwrap_or(-1)
    }

    /// The leg of the destination runway, searching backwards so a
    /// departure == destination plan finds the arrival one (FG does the same).
    pub fn index_of_destination_runway_waypoint(&self) -> i32 {
        let Some(runway) = self.destination_runway.as_deref() else {
            return -1;
        };
        for (i, leg) in self.legs.iter().enumerate().rev() {
            if let WaypointKind::Runway { runway: r, .. } = &leg.waypoint().kind {
                if r == runway {
                    return i as i32;
                }
            }
        }
        -1
    }

    /// FG's `findWayptIndex(position)`: the first leg matching an identifier
    /// and/or a position.
    pub fn find_waypoint_index(&self, ident: &str, pos: Option<Geo>) -> i32 {
        for (i, leg) in self.legs.iter().enumerate() {
            if leg.waypoint().matches(ident, pos) {
                return i as i32;
            }
        }
        -1
    }

    /// FG's `expandVias` on the current legs (after a load, or on activation).
    pub fn expand_vias(&mut self) -> bool {
        let mut changed = false;
        let mut i = 1;
        while i < self.legs.len() {
            if self.legs[i].waypoint.kind.is_via() {
                let preceding = self.legs[i - 1].waypoint.clone();
                match self
                    .nav
                    .as_deref()
                    .map(|nav| expand_via(nav, &self.legs[i].waypoint.clone(), &preceding))
                {
                    Some(Ok(points)) => {
                        let legs: Vec<Leg> = points.into_iter().map(Leg::new).collect();
                        let added = legs.len();
                        self.legs.splice(i..=i, legs);
                        if self.current_index >= i as i32 {
                            self.current_index += added as i32 - 1;
                        }
                        i += added;
                        changed = true;
                        continue;
                    }
                    Some(Err(e)) => log::warn!("via not expanded: {e}"),
                    None => log::warn!("via not expanded: no navigation database"),
                }
            }
            i += 1;
        }
        if changed {
            self.rebuild_leg_data();
        }
        changed
    }

    /// FG's `activate`: the plan becomes the active one, at leg 0.
    pub fn activate(&mut self) {
        if self.is_route {
            log::warn!("tried to activate an is-route FlightPlan");
            return;
        }
        self.expand_vias();
        self.current_index = if self.legs.is_empty() { -1 } else { 0 };
    }

    /// FG's `finish` (end of flight plan): no current leg.
    pub fn finish(&mut self) {
        if self.is_route {
            log::error!("called finish on FlightPlan marked isRoute");
            return;
        }
        self.current_index = -1;
    }

    /// Recompute the legs' course/distance from the path (FG's
    /// `rebuildLegData`).
    pub fn rebuild_leg_data(&mut self) {
        let path = RoutePath::new(self);
        let mut total = 0.0;
        for i in 0..self.legs.len() {
            self.legs[i].course_deg = path.track_for_index(i as isize);
            self.legs[i].distance_nm = path.distance_for_index(i as isize) / crate::METRES_PER_NM;
            self.legs[i].distance_along_nm =
                path.distance_between_indices(0, i as isize) / crate::METRES_PER_NM;
            if !self.legs[i].waypoint.flag(WPT_MISS) {
                total += self.legs[i].distance_nm;
            }
        }
        self.total_distance_nm = total;
    }

    /// The path of the plan: courses, distances, VNAV altitudes.
    pub fn path(&self) -> RoutePath {
        RoutePath::new(self)
    }

    pub fn total_distance_nm(&self) -> f64 {
        self.total_distance_nm
    }
}
