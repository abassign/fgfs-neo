//! # Mechanism: route strings → waypoints (and `via` expansion)
//!
//! Everything in FlightGear that lets a pilot type a route goes through two
//! parsers:
//!
//! 1. `Waypt::createFromString` (`src/Navaids/route.cxx`) for one waypoint —
//!    `KTI`, `LOWI/08`, `KTI/045/12` (radial/distance), `VIA-UP995/ABESO`,
//!    `11.33,47.25`, and an `@` altitude suffix (`KSFO@900`, `LOWI@FL150`);
//! 2. `FlightPlan::parseICAORouteString` (`FlightPlan.cxx`) for ICAO item 15 —
//!    `DCT`, airways with their exit point (`UL1 ABESO`), lat/lon points in
//!    degrees (`4730N01120E`), `SID`/`STAR` tokens. It lives in
//!    [`crate::plan`] because it needs the plan's departure/arrival context.
//!
//! Contract:
//! - the syntax is FG's, including the details: the `@` altitude is `AT`, `FL`
//!   means flight level, metres are used when `/sim/startup/units` is `meter`,
//!   and a lat/lon point is named like FG names it (`W011N047`);
//! - an `ident/radial/distance-nm` offset is **magnetic**: FG adds the local
//!   variation (`magvarDegAt`). We take the variation from the navaid record
//!   (`nav.dat` carries one) and use 0 for a fix, where FG would run the WMM at
//!   the simulation date — declared, see "not supported" below;
//! - a token that cannot be resolved is an **error** and nothing is inserted
//!   (`parseICAORouteString` returns false and the legs are left alone) — a typo
//!   must not silently build a shorter route;
//! - a `Via` is expanded before it can be flown ([`expand_via`]): the expansion
//!   is the airway's own chain between the preceding waypoint and the `to`
//!   point, flagged `WPT_VIA|WPT_GENERATED` like FG's `Airway::loadWaypoints`.
//!
//! FG reference: `src/Navaids/route.cxx` lines 371-560 (`createFromString`,
//! `fromLatLonString`, `viaFromString`, `intersectionFromString`).
//!
//! Verified by: `tests::waypoint_syntax_is_flightgears`,
//! `tests::a_via_expands_to_the_airway_chain`.
//!
//! Not supported: magnetic variation from the WMM (only the `nav.dat` column and
//! 0), and `ident/radial/ident/radial` intersections (`intersectionFromString`)
//! — declared as an error rather than guessed.

use fg_navdata::{NavData, direct};

use crate::restrictions::{RouteRestriction, RouteUnits};
use crate::waypoint::{Geo, WPT_GENERATED, WPT_VIA, Waypoint, WaypointKind};

/// What went wrong while reading a route. FG logs and returns `false` with the
/// same information: what was being read, and what was not found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteParse {
    pub what: String,
}

impl RouteParse {
    pub fn new(what: impl Into<String>) -> RouteParse {
        RouteParse { what: what.into() }
    }
}

impl std::fmt::Display for RouteParse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.what)
    }
}

impl std::error::Error for RouteParse {}

impl From<String> for RouteParse {
    fn from(what: String) -> RouteParse {
        RouteParse { what }
    }
}

/// The name FG gives a lat/lon point: `W011N047` (`Waypt::fromLatLonString`).
pub fn lat_lon_name(lat: f64, lon: f64) -> String {
    let ew = if lon < 0.0 { 'W' } else { 'E' };
    let ns = if lat < 0.0 { 'S' } else { 'N' };
    format!("{ew}{:03}{ns}{:03}", lon.abs() as i32, lat.abs() as i32)
}

/// FG's `parseStringAsGeod` with `defaultToLonLat = true`: `lon,lat` or
/// `lon lat`, with hemisphere letters allowed. `None` when it is not a position.
pub fn lat_lon_from_string(s: &str) -> Option<Geo> {
    let cleaned = s.replace(',', " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    let lon = number_with_hemisphere(parts[0], 'E', 'W')?;
    let lat = number_with_hemisphere(parts[1], 'N', 'S')?;
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    Some(Geo::new(lat, lon))
}

fn number_with_hemisphere(s: &str, positive: char, negative: char) -> Option<f64> {
    let upper = s.to_ascii_uppercase();
    let last = upper.chars().last()?;
    let first = upper.chars().next()?;
    let (num, negative_hemisphere) = if last == positive || last == negative {
        (&upper[..upper.len() - 1], last == negative)
    } else if first == positive || first == negative {
        (&upper[1..], first == negative)
    } else {
        (upper.as_str(), false)
    };
    let value: f64 = num.trim().parse().ok()?;
    Some(if negative_hemisphere { -value } else { value })
}

/// FG's `FlightPlan::parseICAOLatLon`: `47N011W` (degrees, 7 chars) or
/// `4730N01120E` (degrees and minutes, 11 chars).
pub fn icao_lat_lon(s: &str) -> Option<Geo> {
    let chars: Vec<char> = s.chars().collect();
    let (lat, lon) = match chars.len() {
        7 => {
            let lat: f64 = s[0..2].parse().ok()?;
            let lon: f64 = s[3..6].parse().ok()?;
            let lat = if chars[2] == 'S' { -lat } else { lat };
            let lon = if chars[6] == 'W' { -lon } else { lon };
            (lat, lon)
        }
        11 => {
            let mut lat: f64 = s[0..2].parse().ok()?;
            lat += s[2..4].parse::<f64>().ok()? / 60.0;
            let mut lon: f64 = s[5..8].parse().ok()?;
            lon += s[8..10].parse::<f64>().ok()? / 60.0;
            let lat = if chars[4] == 'S' { -lat } else { lat };
            let lon = if chars[10] == 'W' { -lon } else { lon };
            (lat, lon)
        }
        _ => return None,
    };
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    Some(Geo::new(lat, lon))
}

/// The `@altitude` suffix of a route token: `(remaining token, altitude, unit)`.
fn split_altitude(target: &str, meter_units: bool) -> (String, Option<(f64, RouteUnits)>) {
    let Some(pos) = target.find('@') else {
        return (target.to_string(), None);
    };
    let mut alt = target[pos + 1..].to_ascii_uppercase();
    let units = if let Some(rest) = alt.strip_prefix("FL") {
        alt = rest.to_string();
        RouteUnits::FlightLevel
    } else if meter_units {
        RouteUnits::Meter
    } else {
        RouteUnits::Feet
    };
    let value: f64 = alt.trim().parse().unwrap_or(0.0);
    (target[..pos].to_string(), Some((value, units)))
}

/// FG's `Waypt::createFromString`: one route token, resolved against the
/// database near `vicinity`.
pub fn waypoint_from_string(
    nav: &NavData,
    target: &str,
    vicinity: Geo,
    meter_units: bool,
) -> Result<Waypoint, RouteParse> {
    let target = target.trim().to_ascii_uppercase();
    if target.is_empty() {
        return Err(RouteParse::new("empty waypoint"));
    }
    let (ident, altitude) = split_altitude(&target, meter_units);

    let mut wpt = if let Some(geo) = lat_lon_from_string(&ident) {
        Waypoint::basic(lat_lon_name(geo.lat, geo.lon), geo.lat, geo.lon)
    } else if let Some(rest) = ident.strip_prefix("VIA-") {
        via_from_string(nav, rest)?
    } else {
        let pieces: Vec<&str> = ident.split('/').collect();
        let first = pieces.first().copied().unwrap_or("");
        let Some(mut pos) = nav.find_closest_with_ident(first, vicinity.lat, vicinity.lon) else {
            return Err(RouteParse::new(format!(
                "unable to find any navaid/airport/fix with ident: {first}"
            )));
        };
        match pieces.len() {
            1 => Waypoint::navaid(&pos),
            2 => {
                // AIRPORT/RUNWAY: the runway threshold, not the airport.
                match nav.positioned_runway(first, pieces[1]) {
                    Some(r) => {
                        let mut w = Waypoint::navaid(&r);
                        if let Some(rwy) = nav.runway(first, pieces[1]) {
                            w.set_runway_geometry(rwy.heading_deg, rwy.length_m);
                        }
                        w
                    }
                    None => {
                        return Err(RouteParse::new(format!(
                            "no runway {} at {}",
                            pieces[1], first
                        )));
                    }
                }
            }
            3 => {
                // NAVAID/radial/distance-nm, magnetic.
                let radial: f64 = pieces[1].trim().parse().unwrap_or(0.0);
                let distance: f64 = pieces[2].trim().parse().unwrap_or(0.0);
                let magnetic = magnetic_variation(nav, &pos);
                let (lat, lon) = direct(
                    pos.lat,
                    pos.lon,
                    radial + magnetic,
                    distance * crate::METRES_PER_NM,
                );
                pos.lat = lat;
                pos.lon = lon;
                let mut w = Waypoint::navaid(&pos);
                w.kind = WaypointKind::OffsetNavaid {
                    ident: pos.ident.clone(),
                    radial_deg: radial,
                    distance_nm: distance,
                };
                w.ident = format!("{}/{}/{}", pos.ident, pieces[1], pieces[2]);
                w
            }
            4 => {
                return Err(RouteParse::new(format!(
                    "navaid/radial/navaid/radial intersections are not supported: {ident}"
                )));
            }
            _ => {
                return Err(RouteParse::new(format!(
                    "unable to parse waypoint: {ident}"
                )));
            }
        }
    };

    if let Some((value, units)) = altitude {
        wpt.set_altitude(value, RouteRestriction::At, units);
    }
    Ok(wpt)
}

/// The magnetic variation FG adds to a radial: the navaid's own column when the
/// record has one, otherwise 0 (see the module's "not supported").
fn magnetic_variation(nav: &NavData, pos: &fg_navdata::Positioned) -> f64 {
    nav.navaids_named(&pos.ident)
        .into_iter()
        .find(|n| (n.lat - pos.lat).abs() < 1e-7 && (n.lon - pos.lon).abs() < 1e-7)
        .map(|n| n.magnetic_variation_deg)
        .unwrap_or(0.0)
}

/// FG's `viaFromString`: `VIA-<airway>/<to>`, as a `Via` placeholder.
fn via_from_string(nav: &NavData, rest: &str) -> Result<Waypoint, RouteParse> {
    let pieces: Vec<&str> = rest.split('/').collect();
    if pieces.len() != 2 {
        return Err(RouteParse::new(format!(
            "malformed VIA specification string: VIA-{rest}"
        )));
    }
    let (airway, to) = (pieces[0], pieces[1]);
    // FG: `findByIdentAndEnroute(airway, Both, to)` — the airway must contain
    // the destination; the network it found decides how it is saved.
    let chain = nav.airway_chain(airway);
    if chain.find(to).is_none() {
        return Err(RouteParse::new(format!(
            "unknown airway {airway} or {to} not on it"
        )));
    }
    let network = nav.airway(airway).first().map(|s| s.level).unwrap_or(0);
    Ok(Waypoint::via(airway, network, to))
}

/// FG's `Via::expandToWaypoints` + `Airway::via`: the airway's points after the
/// preceding waypoint, up to and including the `to` point.
pub fn expand_via(
    nav: &NavData,
    via: &Waypoint,
    preceding: &Waypoint,
) -> Result<Vec<Waypoint>, RouteParse> {
    let WaypointKind::Via { airway, to, .. } = &via.kind else {
        return Err(RouteParse::new("not a via"));
    };
    let prev = preceding
        .position()
        .ok_or_else(|| RouteParse::new("via with no preceding position"))?;
    let prev_ident = if preceding.ident.is_empty() {
        // An offset/unknown point is not on the airway: FG matches by
        // identifier *and* position, so this only works when the ident matches.
        String::new()
    } else {
        preceding.ident.clone()
    };
    let chain = nav.airway_chain(airway);
    // Match the preceding point the way FG's `Airway::find` does: identifier
    // first, then position (a waypoint built from the same navaid has both).
    let from = if !prev_ident.is_empty() {
        chain.find(&prev_ident)
    } else {
        None
    }
    .or_else(|| {
        chain
            .nodes
            .iter()
            .flatten()
            .position(|n| fg_navdata::distance_m(prev.lat, prev.lon, n.lat, n.lon) < 200.0)
    })
    .ok_or_else(|| {
        RouteParse::new(format!(
            "bad VIA transition point: {} is not on {airway}",
            preceding.ident
        ))
    })?;
    let from_ident = chain.nodes[from]
        .as_ref()
        .map(|n| n.ident.clone())
        .unwrap_or_default();
    let points = chain
        .via(&from_ident, to)
        .ok_or_else(|| RouteParse::new(format!("bad VIA transition point: {to}")))?;
    Ok(points
        .into_iter()
        .map(|n| {
            let mut w = Waypoint::basic(n.ident.clone(), n.lat, n.lon);
            w.flags |= WPT_VIA | WPT_GENERATED;
            w.airway = Some(airway.clone());
            w
        })
        .collect())
}
