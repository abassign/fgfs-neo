//! # Mechanism: `FGPositioned` — "what is called X, near here?"
//!
//! A flight plan is built from *names*: `LOWI`, `KTI`, `LOWI/08`, `ABESO`.
//! FlightGear answers with `FGPositioned::findClosestWithIdent(ident, vicinity,
//! filter)` (`src/Navaids/positioned.cxx`), which searches the airports, the
//! navaids and the fixes of the nav database and keeps the nearest match, so a
//! duplicated identifier picks the one the route is near — not the first in the
//! file.
//!
//! Contract:
//! - the *same* kinds a route waypoint can be made of are searched, in FG's
//!   order of preference: airports (airport/heliport/seaport), NDB, VOR, fixes
//!   — and **not** ILS/LOC/GS/DME/TACAN/markers, which are runway aids, so
//!   `IWI` the ILS is not a route point in FG either;
//! - a runway is not searched by identifier on its own: it is named
//!   `AIRPORT/RUNWAY` and resolved against its airport (`Waypt::createFromString`,
//!   `src/Navaids/route.cxx`), because runway identifiers repeat at every
//!   airport;
//! - the match is by **distance from the vicinity**, FG's `findClosestWithIdent`
//!   keeps the nearest; a plan built with the same vicinity therefore gets the
//!   same point;
//! - the returned [`Positioned`] carries what a waypoint needs: identifier,
//!   name, kind, position, elevation and (for a runway) the airport it belongs
//!   to.
//!
//! FG reference: `src/Navaids/positioned.cxx` (`findClosestWithIdent`),
//! `src/Navaids/route.cxx` (`Waypt::createFromString`).
//!
//! Verified by: `tests::{the_closest_identifier_wins_over_the_first_one,
//! a_runway_is_named_airport_slash_runway}`.

use crate::{Fix, Kind, NavData, NavaidKind};

/// The kinds a route waypoint can be made from (FG's `TypeFilter` in
/// `Waypt::createFromString`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionedKind {
    Airport,
    SeaplaneBase,
    Heliport,
    Ndb,
    Vor,
    Fix,
}

impl PositionedKind {
    /// FG's type strings, as `findNavaidsWithinRange`/`navinfo` accept them.
    pub fn as_str(self) -> &'static str {
        match self {
            PositionedKind::Airport => "airport",
            PositionedKind::SeaplaneBase => "seaport",
            PositionedKind::Heliport => "heliport",
            PositionedKind::Ndb => "ndb",
            PositionedKind::Vor => "vor",
            PositionedKind::Fix => "fix",
        }
    }

    pub fn from_navaid(kind: NavaidKind) -> Option<PositionedKind> {
        match kind {
            NavaidKind::Ndb => Some(PositionedKind::Ndb),
            NavaidKind::Vor => Some(PositionedKind::Vor),
            _ => None,
        }
    }

    /// The kind of an `apt.dat` row.
    pub fn from_airport_kind(kind: Kind) -> PositionedKind {
        match kind {
            Kind::Airport => PositionedKind::Airport,
            Kind::SeaplaneBase => PositionedKind::SeaplaneBase,
            Kind::Heliport => PositionedKind::Heliport,
        }
    }
}

/// One thing a route can name (`FGPositioned`): enough for a waypoint.
#[derive(Clone, Debug, PartialEq)]
pub struct Positioned {
    pub ident: String,
    pub name: String,
    pub kind: PositionedKind,
    pub lat: f64,
    pub lon: f64,
    /// Metres above sea level (FG's `getElevationM`).
    pub elevation_m: f64,
    /// kHz, 0 for a fix (`FGPositioned::freq` is not defined there).
    pub freq_khz: f64,
    /// For a runway: the airport it belongs to.
    pub airport: Option<String>,
    /// For a runway: its identifier (`08`, `26L`).
    pub runway: Option<String>,
}

impl Positioned {
    fn from_fix(f: &Fix) -> Positioned {
        Positioned {
            ident: f.id.clone(),
            name: String::new(),
            kind: PositionedKind::Fix,
            lat: f.lat,
            lon: f.lon,
            elevation_m: 0.0,
            freq_khz: 0.0,
            airport: None,
            runway: None,
        }
    }
}

impl NavData {
    /// FG's `findClosestWithIdent`: the nearest of the airports (as their kind),
    /// the NDBs/VORs and the fixes named `ident`, `None` if there is none.
    pub fn find_closest_with_ident(&self, ident: &str, lat: f64, lon: f64) -> Option<Positioned> {
        let mut best: Option<(Positioned, f64)> = None;
        let mut consider = |p: Positioned| {
            let d = crate::distance_m(lat, lon, p.lat, p.lon);
            if best.as_ref().is_none_or(|(_, bd)| d < *bd) {
                best = Some((p, d));
            }
        };

        if let Some(a) = self.airport(ident) {
            consider(Positioned {
                ident: a.id.clone(),
                name: a.name.clone(),
                kind: PositionedKind::from_airport_kind(a.kind),
                lat: a.lat,
                lon: a.lon,
                elevation_m: a.elevation_m,
                freq_khz: 0.0,
                airport: Some(a.id.clone()),
                runway: None,
            });
        }
        for n in self.navaids_named(ident) {
            if let Some(kind) = PositionedKind::from_navaid(n.kind) {
                consider(Positioned {
                    ident: n.id.clone(),
                    name: n.name.clone(),
                    kind,
                    lat: n.lat,
                    lon: n.lon,
                    elevation_m: n.elevation_m,
                    freq_khz: n.freq_khz,
                    airport: None,
                    runway: None,
                });
            }
        }
        for f in self.fixes_named(ident) {
            consider(Positioned::from_fix(f));
        }
        best.map(|(p, _)| p)
    }

    /// Every airport, navaid and fix named `ident` (the list a menu shows).
    pub fn positioned_named(&self, ident: &str) -> Vec<Positioned> {
        let mut out = Vec::new();
        if let Some(a) = self.airport(ident) {
            out.push(Positioned {
                ident: a.id.clone(),
                name: a.name.clone(),
                kind: PositionedKind::from_airport_kind(a.kind),
                lat: a.lat,
                lon: a.lon,
                elevation_m: a.elevation_m,
                freq_khz: 0.0,
                airport: Some(a.id.clone()),
                runway: None,
            });
        }
        out.extend(self.navaids_named(ident).into_iter().filter_map(|n| {
            PositionedKind::from_navaid(n.kind).map(|kind| Positioned {
                ident: n.id.clone(),
                name: n.name.clone(),
                kind,
                lat: n.lat,
                lon: n.lon,
                elevation_m: n.elevation_m,
                freq_khz: n.freq_khz,
                airport: None,
                runway: None,
            })
        }));
        out.extend(
            self.fixes_named(ident)
                .into_iter()
                .map(Positioned::from_fix),
        );
        out
    }

    /// The runway record itself (heading, length, width), for the geometry a
    /// route needs: `RoutePath` measures departure legs from `FGRunway::end()`.
    pub fn runway(&self, airport: &str, runway: &str) -> Option<&crate::Runway> {
        self.airport(airport)?
            .runways
            .iter()
            .find(|r| r.id == runway)
    }

    /// `AIRPORT/RUNWAY`, as `Waypt::createFromString` reads it: the threshold
    /// position, the heading the runway points to and the airport elevation.
    pub fn positioned_runway(&self, airport: &str, runway: &str) -> Option<Positioned> {
        let apt = self.airport(airport)?;
        let rwy = apt.runways.iter().find(|r| r.id == runway)?;
        Some(Positioned {
            ident: rwy.id.clone(),
            name: apt.name.clone(),
            kind: PositionedKind::from_airport_kind(apt.kind),
            lat: rwy.lat,
            lon: rwy.lon,
            elevation_m: apt.elevation_m,
            freq_khz: 0.0,
            airport: Some(apt.id.clone()),
            runway: Some(rwy.id.clone()),
        })
    }
}
