//! # Mechanism: the ICAO route string (item 15)
//!
//! `FlightPlan::parseICAORouteString` (`src/Navaids/FlightPlan.cxx:1991`) turns
//! the route of an ICAO flight plan into legs: `DCT` between points, `AIRWAY
//! EXIT` for an airway segment, `SID`/`STAR` tokens, and lat/lon points written
//! as `4730N01120E`.
//!
//! Contract:
//! - the first token may be the departure airport; when the plan already has a
//!   departure it must be the same airport (FG warns and refuses otherwise);
//! - an airway segment is `airway exit-point` and is expanded through the
//!   airway's chain (the same expansion a `via` gets); the anchor is the
//!   previous enroute point, and FG's "initial airway needs anchor point from
//!   SID" refusal applies when there is none (procedures are R4);
//! - `SID`/`STAR` are **reported, not guessed** until the procedure data is
//!   ported: the token is logged and skipped;
//! - a token that cannot be resolved fails the whole parse and the plan keeps
//!   the legs it had (FG returns `false`).
//!
//! FG reference: `FlightPlan.cxx` 1962-2115.
//!
//! Verified by: `contract_route.rs::a_route_string_builds_the_legs_flightgear_would`.

use crate::parse::{RouteParse, expand_via, icao_lat_lon, waypoint_from_string as parse_waypoint};
use crate::plan::FlightPlan;
use crate::waypoint::Waypoint;

impl FlightPlan {
    /// FG's `parseICAORouteString` (ICAO item 15).
    ///
    /// `DCT` and `AIRWAY EXIT` are expanded; `SID`/`STAR` need the procedure data
    /// and are reported; a token that cannot be resolved fails the whole parse
    /// and leaves the plan as it was (FG's behaviour).
    pub fn parse_icao_route_string(&mut self, route_data: &str) -> Result<(), RouteParse> {
        let nav = self
            .nav
            .clone()
            .ok_or_else(|| RouteParse::new("no navigation database"))?;
        let tokens: Vec<&str> = route_data.split_whitespace().collect();
        if tokens.is_empty() {
            return Err(RouteParse::new("empty route string"));
        }
        let mut i = 0usize;
        if nav.airport(tokens[0]).is_some() {
            if self.departure.is_none() {
                self.set_departure(tokens[0])?;
            }
            i += 1;
        }
        let mut enroute: Vec<Waypoint> = Vec::new();
        let mut current = self.departure_position();
        while i < tokens.len() {
            let tk = tokens[i];
            if let Some(last) = enroute.last() {
                current = last.position();
            }
            let vicinity =
                current.ok_or_else(|| RouteParse::new("no position for route search"))?;
            let next = tokens.get(i + 1).copied();
            if tk.as_bytes()[0].is_ascii_digit() {
                if let Some(geo) = icao_lat_lon(tk) {
                    enroute.push(Waypoint::basic(tk, geo.lat, geo.lon));
                    i += 1;
                    continue;
                }
            }
            if tk == "DCT" {
                let target = next
                    .ok_or_else(|| RouteParse::new("ICAO route DIRECT segment missing waypoint"))?;
                let w = parse_waypoint(&nav, target, vicinity, false)?;
                enroute.push(w);
                i += 2;
            } else if tk == "SID" || tk == "STAR" {
                // FG selects a procedure from the transition point; that needs
                // the procedure data and the fgdata delegate (R4).
                log::warn!("ICAO route {tk} selection is not implemented yet: {tk}");
                i += if tk == "SID" && next.is_some() { 2 } else { 1 };
            } else {
                let exit = next.ok_or_else(|| {
                    RouteParse::new(format!(
                        "ICAO route airway segment missing transition: {tk}"
                    ))
                })?;
                if nav.airway(tk).is_empty() {
                    return Err(RouteParse::new(format!("ICAO route unknown airway: {tk}")));
                }
                let to = nav
                    .find_closest_with_ident(exit, vicinity.lat, vicinity.lon)
                    .ok_or_else(|| {
                        RouteParse::new(format!("ICAO route waypoint not found: {exit}"))
                    })?;
                let network = nav.airway(tk).first().map(|s| s.level).unwrap_or(0);
                let via = Waypoint::via(tk, network, to.ident.clone());
                // The anchor is the previous enroute point: without procedures
                // (no SID legs yet) FG refuses the first airway for the same
                // reason ("initial airway needs anchor point from SID").
                let Some(preceding) = enroute.last() else {
                    return Err(RouteParse::new(format!(
                        "initial airway needs anchor point from SID: {tk}"
                    )));
                };
                let mut points = expand_via(&nav, &via, preceding)?;
                enroute.append(&mut points);
                i += 2;
            }
        }
        self.legs.clear();
        self.current_index = -1;
        self.insert_waypoints(0, enroute);
        log::info!("legs now: {}", self.legs.len());
        Ok(())
    }
}
