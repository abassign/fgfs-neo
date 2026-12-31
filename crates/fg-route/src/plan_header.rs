//! # Mechanism: the plan's header and its procedures (ICAO data, cruise)
//!
//! The part of `FlightPlan` that is not the legs: identity (`ident`, callsign,
//! aircraft type), the ICAO fields (`flight-rules`, `flight-type`), the cruise
//! profile, and the **names** of the procedures — departure/destination runway,
//! SID/STAR/approach and their transitions — plus the alternate.
//!
//! Contract:
//! - setting a cruise speed clears the other two units, and setting a cruise
//!   altitude clears the other two (`setCruiseSpeedKnots` and friends): FG keeps
//!   one of each, and a file must not claim both `knots` and `mach`;
//! - the departure and destination hold a `Positioned` resolved in the
//!   navigation database: an unknown identifier is an error, never an empty
//!   airport;
//! - the procedures are **names**: FG's `setDeparture` only notifies the
//!   delegate, which builds the legs from the procedure data (fgdata's Nasal,
//!   R4). Here the same: the plan records the names and nothing else;
//! - `computeDurationMinutes` is FG's: it warns when the cruise data is missing
//!   and computes nothing (a plan's `estimated-duration-minutes` comes from the
//!   file, which is what the route manager shows).
//!
//! FG reference: `FlightPlan.cxx` 173-183 (ident), 522-770 (departure,
//! destination, SID, STAR, approach, alternate), 704-717 (duration), 2170-2320
//! (cruise setters/getters).
//!
//! Verified by: `contract_route.rs::a_saved_plan_reloads_with_the_same_flags_and_restrictions`.

use fg_navdata::Positioned;

use crate::leg::{FlightRules, FlightType};
use crate::parse::RouteParse;
use crate::parse::waypoint_from_string as parse_waypoint;
use crate::plan::FlightPlan;
use crate::waypoint::{Geo, Waypoint};

impl FlightPlan {
    pub fn estimated_duration_minutes(&self) -> i32 {
        self.estimated_duration
    }

    pub fn set_estimated_duration_minutes(&mut self, minutes: i32) {
        self.estimated_duration = minutes;
    }

    /// FG's `computeDurationMinutes`, which **logs and returns** when the cruise
    /// data is incomplete and otherwise does nothing (the `_estimatedDuration`
    /// of a loaded plan is what the route manager shows). Reproduced as-is: an
    /// ETA computed from a different formula would silently disagree with FG.
    pub fn compute_duration_minutes(&mut self) {
        let has_speed =
            self.cruise_mach >= 0.01 || self.cruise_knots >= 10 || self.cruise_kph >= 10;
        if !has_speed {
            log::warn!("can't compute duration, no cruise speed set");
            return;
        }
        let has_altitude = self.cruise_altitude_ft >= 100
            || self.cruise_altitude_m >= 100
            || self.cruise_flight_level >= 10;
        if !has_altitude {
            log::warn!("can't compute duration, no cruise altitude set");
        }
    }

    /// FG's `vicinityForInsertIndex`: the search area for an identifier.
    pub fn vicinity_for_insert_index(&self, index: isize) -> Option<Geo> {
        let n = self.legs.len() as isize;
        if index < 0 || index >= n {
            return if n > 0 {
                self.legs.last().and_then(|l| l.waypoint().position())
            } else {
                None
            };
        }
        if index > 0 {
            let prev = self.legs.get(index as usize - 1)?.waypoint().position();
            let here = self.legs.get(index as usize)?.waypoint().position();
            match (prev, here) {
                (Some(a), Some(b)) => Some(Geo::new((a.lat + b.lat) / 2.0, (a.lon + b.lon) / 2.0)),
                _ => here.or(prev),
            }
        } else {
            self.legs.first().and_then(|l| l.waypoint().position())
        }
    }

    /// FG's `waypointFromString`: the vicinity defaults to the departure, then
    /// to the last leg.
    pub fn waypoint_from_string(
        &self,
        target: &str,
        vicinity: Option<Geo>,
        meter_units: bool,
    ) -> Result<Waypoint, RouteParse> {
        let nav = self
            .nav
            .as_deref()
            .ok_or_else(|| RouteParse::new("no navigation database"))?;
        let vicinity = vicinity
            .or_else(|| self.departure_position())
            .or_else(|| self.legs.last().and_then(|l| l.waypoint().position()))
            .ok_or_else(|| RouteParse::new("no vicinity: departure unknown"))?;
        parse_waypoint(nav, target, vicinity, meter_units)
    }

    pub fn departure_position(&self) -> Option<Geo> {
        self.departure.as_ref().map(|p| Geo::new(p.lat, p.lon))
    }

    pub fn destination_position(&self) -> Option<Geo> {
        self.destination.as_ref().map(|p| Geo::new(p.lat, p.lon))
    }

    pub fn departure(&self) -> Option<&Positioned> {
        self.departure.as_ref()
    }

    pub fn destination(&self) -> Option<&Positioned> {
        self.destination.as_ref()
    }

    pub fn alternate(&self) -> Option<&Positioned> {
        self.alternate.as_ref()
    }

    pub fn departure_runway(&self) -> Option<&str> {
        self.departure_runway.as_deref()
    }

    pub fn destination_runway(&self) -> Option<&str> {
        self.destination_runway.as_deref()
    }

    pub fn sid(&self) -> Option<&str> {
        self.sid.as_deref()
    }

    pub fn sid_transition(&self) -> Option<&str> {
        self.sid_transition.as_deref()
    }

    pub fn star(&self) -> Option<&str> {
        self.star.as_deref()
    }

    pub fn star_transition(&self) -> Option<&str> {
        self.star_transition.as_deref()
    }

    pub fn approach(&self) -> Option<&str> {
        self.approach.as_deref()
    }

    pub fn approach_transition(&self) -> Option<&str> {
        self.approach_transition.as_deref()
    }

    /// FG's `setDeparture(airport)`: resolves the identifier in the database and
    /// notifies the (here: no) delegate.
    pub fn set_departure(&mut self, ident: &str) -> Result<(), RouteParse> {
        let pos = self.airport(ident)?;
        self.departure = Some(pos);
        self.departure_runway = None;
        Ok(())
    }

    pub fn set_departure_runway(&mut self, airport: &str, runway: &str) -> Result<(), RouteParse> {
        let apt = self.airport(airport)?;
        self.departure = Some(apt);
        self.departure_runway = Some(runway.to_string());
        Ok(())
    }

    pub fn clear_departure(&mut self) {
        self.departure = None;
        self.departure_runway = None;
        self.sid = None;
        self.sid_transition = None;
    }

    pub fn set_sid(&mut self, sid: &str, transition: Option<&str>) {
        self.sid = Some(sid.to_string());
        self.sid_transition = transition.map(str::to_string);
    }

    pub fn clear_sid(&mut self) {
        self.sid = None;
        self.sid_transition = None;
    }

    pub fn set_destination(&mut self, ident: &str) -> Result<(), RouteParse> {
        let pos = self.airport(ident)?;
        self.destination = Some(pos);
        self.destination_runway = None;
        Ok(())
    }

    pub fn set_destination_runway(
        &mut self,
        airport: &str,
        runway: &str,
    ) -> Result<(), RouteParse> {
        let apt = self.airport(airport)?;
        self.destination = Some(apt);
        self.destination_runway = Some(runway.to_string());
        Ok(())
    }

    pub fn clear_destination(&mut self) {
        self.destination = None;
        self.destination_runway = None;
        self.star = None;
        self.star_transition = None;
        self.approach = None;
        self.approach_transition = None;
    }

    pub fn set_alternate(&mut self, ident: &str) -> Result<(), RouteParse> {
        self.alternate = Some(self.airport(ident)?);
        Ok(())
    }

    pub fn set_star(&mut self, star: &str, transition: Option<&str>) {
        self.star = Some(star.to_string());
        self.star_transition = transition.map(str::to_string);
    }

    pub fn clear_star(&mut self) {
        self.star = None;
        self.star_transition = None;
    }

    pub fn set_approach(&mut self, approach: &str, transition: Option<&str>) {
        self.approach = Some(approach.to_string());
        self.approach_transition = transition.map(str::to_string);
    }

    fn airport(&self, ident: &str) -> Result<Positioned, RouteParse> {
        let nav = self
            .nav
            .as_deref()
            .ok_or_else(|| RouteParse::new("no navigation database"))?;
        let Some(p) = nav.positioned_named(ident).into_iter().next() else {
            return Err(RouteParse::new(format!("unknown airport: {ident}")));
        };
        Ok(p)
    }

    // --- header accessors used by the XML writer/reader ---------------------

    pub fn flight_rules(&self) -> FlightRules {
        self.flight_rules
    }
    pub fn set_flight_rules(&mut self, rules: FlightRules) {
        self.flight_rules = rules;
    }
    pub fn flight_type(&self) -> FlightType {
        self.flight_type
    }
    pub fn set_flight_type(&mut self, ty: FlightType) {
        self.flight_type = ty;
    }
    pub fn callsign(&self) -> &str {
        &self.callsign
    }
    pub fn set_callsign(&mut self, s: impl Into<String>) {
        self.callsign = s.into();
    }
    pub fn remarks(&self) -> &str {
        &self.remarks
    }
    pub fn set_remarks(&mut self, s: impl Into<String>) {
        self.remarks = s.into();
    }
    pub fn aircraft_type(&self) -> &str {
        &self.aircraft_type
    }
    pub fn set_aircraft_type(&mut self, s: impl Into<String>) {
        self.aircraft_type = s.into();
    }
    pub fn aircraft_category(&self) -> char {
        self.aircraft_category
    }
    pub fn set_aircraft_category(&mut self, cat: char) {
        self.aircraft_category = cat;
    }
    pub fn follow_leg_track_to_fix(&self) -> bool {
        self.follow_leg_track_to_fix
    }
    pub fn set_follow_leg_track_to_fix(&mut self, on: bool) {
        self.follow_leg_track_to_fix = on;
    }
    pub fn max_fly_by_turn_angle(&self) -> f64 {
        self.max_fly_by_turn_angle
    }
    pub fn set_max_fly_by_turn_angle(&mut self, deg: f64) {
        self.max_fly_by_turn_angle = deg;
    }

    pub fn cruise_speed_knots(&self) -> i32 {
        self.cruise_knots
    }
    pub fn cruise_speed_mach(&self) -> f64 {
        self.cruise_mach
    }
    pub fn cruise_speed_kph(&self) -> i32 {
        self.cruise_kph
    }
    pub fn cruise_flight_level(&self) -> i32 {
        self.cruise_flight_level
    }
    pub fn cruise_altitude_ft(&self) -> i32 {
        self.cruise_altitude_ft
    }
    pub fn cruise_altitude_m(&self) -> i32 {
        self.cruise_altitude_m
    }

    /// FG's `setCruiseSpeedKnots` and friends: setting one clears the others.
    pub fn set_cruise_speed_knots(&mut self, kts: i32) {
        self.cruise_knots = kts;
        self.cruise_mach = 0.0;
        self.cruise_kph = 0;
    }
    pub fn set_cruise_speed_mach(&mut self, mach: f64) {
        self.cruise_knots = 0;
        self.cruise_mach = mach;
        self.cruise_kph = 0;
    }
    pub fn set_cruise_speed_kph(&mut self, kph: i32) {
        self.cruise_knots = 0;
        self.cruise_mach = 0.0;
        self.cruise_kph = kph;
    }
    pub fn set_cruise_flight_level(&mut self, fl: i32) {
        self.cruise_flight_level = fl;
        self.cruise_altitude_ft = 0;
        self.cruise_altitude_m = 0;
    }
    pub fn set_cruise_altitude_ft(&mut self, ft: i32) {
        self.cruise_flight_level = 0;
        self.cruise_altitude_ft = ft;
        self.cruise_altitude_m = 0;
    }
    pub fn set_cruise_altitude_m(&mut self, m: i32) {
        self.cruise_flight_level = 0;
        self.cruise_altitude_ft = 0;
        self.cruise_altitude_m = m;
    }
}
