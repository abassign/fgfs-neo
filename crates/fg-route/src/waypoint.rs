//! # Mechanism: a route element (waypoint) and its flags
//!
//! FlightGear's `Waypt` hierarchy (`src/Navaids/route.hxx`, `waypoint.hxx`,
//! `waypoint.cxx`) is a small type zoo: a basic point with a name, a point that
//! *is* a navaid, a runway, a navaid offset by a radial/distance, a hold, a
//! "heading until altitude" leg, a discontinuity, and a `Via` — a placeholder
//! for "follow this airway to that point", which is expanded into real
//! waypoints before the plan can be flown.
//!
//! Contract:
//! - `ident()`/`position()` mean what FG's mean; a **dynamic** waypoint
//!   (`hdgToAlt`) has no position of its own — [`Waypoint::position`] returns
//!   `None`, never a fake `(0, 0)`;
//! - the flags keep FG's bit values (`WPT_*`): they are written into the
//!   `<flightplan>` XML (`departure`, `arrival`, `approach`, `miss`,
//!   `generated`, `overflight`) and read back, so a saved plan reloads
//!   identically; a flag is what tells the SID/STAR machinery which legs it may
//!   replace;
//! - the altitude/speed restriction and its unit are stored as given and
//!   converted on read ([`crate::restrictions`]), so `FL330` stays a flight
//!   level across a save/load;
//! - a `Via` cannot be expanded without the navigation database and the
//!   waypoint it follows: [`Waypoint::via`] is data, the expansion lives in
//!   [`crate::parse`].
//!
//! FG reference: `src/Navaids/waypoint.cxx` (621 lines), `route.cxx`
//! (`Waypt::initFromProperties`, `writeToProperties`, `createFromString`).
//!
//! Verified by: `tests::a_saved_plan_reloads_with_the_same_flags`,
//! `tests::an_altitude_restriction_keeps_its_unit`.
//!
//! Not supported: `DMEIntercept`/`RadialIntercept`/`ATCVectors` positions
//! (procedure-only leg types that `RoutePath` computes geometrically) — they are
//! parsed, keep their data and are reported as
//! [`WaypointKind::Unsupported`] when FG would compute a position for them.

use crate::restrictions::{
    RouteRestriction, RouteUnits, convert_altitude_units, convert_speed_units,
};

/// FG's `WayptFlag` (`route.hxx:40`), same bit values.
pub const WPT_MAP: u32 = 1 << 0;
pub const WPT_IAF: u32 = 1 << 1;
pub const WPT_FAF: u32 = 1 << 2;
pub const WPT_OVERFLIGHT: u32 = 1 << 3;
pub const WPT_TRANSITION: u32 = 1 << 4;
pub const WPT_MISS: u32 = 1 << 5;
pub const WPT_DYNAMIC: u32 = 1 << 6;
pub const WPT_GENERATED: u32 = 1 << 7;
pub const WPT_DEPARTURE: u32 = 1 << 8;
pub const WPT_ARRIVAL: u32 = 1 << 9;
pub const WPT_PSEUDO: u32 = 1 << 10;
pub const WPT_APPROACH: u32 = 1 << 11;
pub const WPT_VIA: u32 = 1 << 12;
pub const WPT_HIDDEN: u32 = 1 << 13;

/// A position on the Earth, degrees (FG's `SGGeod` without the elevation: a
/// route point's height comes from its altitude restriction, not its geometry).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geo {
    pub lat: f64,
    pub lon: f64,
}

impl Geo {
    pub fn new(lat: f64, lon: f64) -> Geo {
        Geo { lat, lon }
    }
}

/// What kind of route element this is; the variant carries the data FG's
/// subclass carries.
#[derive(Clone, Debug, PartialEq)]
pub enum WaypointKind {
    /// `BasicWaypt`: a named point with a position.
    Basic,
    /// `NavaidWaypoint` over an airport, a navaid or a fix (`PositionedKind`
    /// keeps which, because the mirror and the ETA treat a runway differently).
    Navaid { kind: fg_navdata::PositionedKind },
    /// `RunwayWaypt`: a runway threshold, with its elevation and heading.
    Runway {
        airport: String,
        runway: String,
        heading_deg: f64,
    },
    /// `OffsetNavaidWaypoint`: `NAVAID/radial/distance-nm`.
    OffsetNavaid {
        ident: String,
        radial_deg: f64,
        distance_nm: f64,
    },
    /// `Hold`: a published hold (or one the pilot asked for).
    Hold {
        inbound_radial_deg: f64,
        right_handed: bool,
        is_distance: bool,
        time_or_distance: f64,
    },
    /// `HeadingToAltitude`: a dynamic leg, no position until the path is flown.
    HeadingToAltitude { magnetic_heading_deg: f64 },
    /// `Discontinuity`: "the route stops here", a CDU concept.
    Discontinuity,
    /// `Via`: follow `airway` (network 1/2) to `to`.
    Via {
        airway: String,
        network: u32,
        to: String,
    },
    /// A leg type FG has and this port does not compute a position for.
    Unsupported { fg_type: &'static str },
}

impl WaypointKind {
    /// FG's `Waypt::type()` string, as the XML `<type>` element writes it.
    pub fn as_str(&self) -> &str {
        match self {
            WaypointKind::Basic => "basic",
            WaypointKind::Navaid { .. } => "navaid",
            WaypointKind::Runway { .. } => "runway",
            WaypointKind::OffsetNavaid { .. } => "offset-navaid",
            WaypointKind::Hold { .. } => "hold",
            WaypointKind::HeadingToAltitude { .. } => "hdgToAlt",
            WaypointKind::Discontinuity => "discontinuity",
            WaypointKind::Via { .. } => "via",
            WaypointKind::Unsupported { fg_type } => fg_type,
        }
    }

    /// Is this element a route *placeholder* rather than a point?
    pub fn is_via(&self) -> bool {
        matches!(self, WaypointKind::Via { .. })
    }
}

/// One route element.
#[derive(Clone, Debug, PartialEq)]
pub struct Waypoint {
    pub kind: WaypointKind,
    pub ident: String,
    /// `None` for a dynamic or discontinuity element (FG returns an invalid
    /// `SGGeod`, which callers must test with `isValid()`).
    pub pos: Option<Geo>,
    pub flags: u32,
    altitude: f64,
    altitude_units: RouteUnits,
    alt_restrict: RouteRestriction,
    constraint_altitude: Option<f64>,
    speed: f64,
    speed_units: RouteUnits,
    speed_restrict: RouteRestriction,
    /// The airway this element came from, when it came from one (FG keeps the
    /// owner pointer; the XML needs the name).
    pub airway: Option<String>,
    /// The elevation of the object behind this element, feet: a runway's
    /// threshold (`RunwayWaypt::position()` is `FGRunway::threshold()`), which
    /// is the altitude `RoutePath` starts a climb from.
    elevation_ft: f64,
    /// For a runway: the **departure end**, i.e. `FGRunway::end()`, which is the
    /// position `RoutePath` measures the first leg from.
    runway_end: Option<Geo>,
}

impl Waypoint {
    /// A basic waypoint at a position (FG's `BasicWaypt`).
    pub fn basic(ident: impl Into<String>, lat: f64, lon: f64) -> Waypoint {
        Waypoint {
            kind: WaypointKind::Basic,
            ident: ident.into(),
            pos: Some(Geo::new(lat, lon)),
            flags: 0,
            altitude: 0.0,
            altitude_units: RouteUnits::Feet,
            alt_restrict: RouteRestriction::None,
            constraint_altitude: None,
            speed: 0.0,
            speed_units: RouteUnits::Knots,
            speed_restrict: RouteRestriction::None,
            airway: None,
            elevation_ft: 0.0,
            runway_end: None,
        }
    }

    /// A waypoint over a database object (FG's `NavaidWaypoint`).
    pub fn navaid(p: &fg_navdata::Positioned) -> Waypoint {
        let kind = match p.runway.clone() {
            Some(runway) => WaypointKind::Runway {
                airport: p.airport.clone().unwrap_or_default(),
                runway,
                heading_deg: 0.0,
            },
            None => WaypointKind::Navaid { kind: p.kind },
        };
        Waypoint {
            kind,
            ident: p.ident.clone(),
            pos: Some(Geo::new(p.lat, p.lon)),
            flags: 0,
            altitude: 0.0,
            altitude_units: RouteUnits::Feet,
            alt_restrict: RouteRestriction::None,
            constraint_altitude: None,
            speed: 0.0,
            speed_units: RouteUnits::Knots,
            speed_restrict: RouteRestriction::None,
            airway: None,
            elevation_ft: p.elevation_m / crate::METRES_PER_FT,
            runway_end: None,
        }
    }

    /// A `via` placeholder (FG's `Via`).
    pub fn via(airway: impl Into<String>, network: u32, to: impl Into<String>) -> Waypoint {
        let (airway, to) = (airway.into(), to.into());
        Waypoint {
            kind: WaypointKind::Via {
                airway: airway.clone(),
                network,
                to: to.clone(),
            },
            ident: format!("VIA {airway} TO {to}"),
            pos: None,
            flags: WPT_VIA,
            altitude: 0.0,
            altitude_units: RouteUnits::Feet,
            alt_restrict: RouteRestriction::None,
            constraint_altitude: None,
            speed: 0.0,
            speed_units: RouteUnits::Knots,
            speed_restrict: RouteRestriction::None,
            airway: None,
            elevation_ft: 0.0,
            runway_end: None,
        }
    }

    /// A discontinuity (`Discontinuity`).
    pub fn discontinuity() -> Waypoint {
        let mut w = Waypoint::basic("DISCONTINUITY", 0.0, 0.0);
        w.kind = WaypointKind::Discontinuity;
        w.pos = None;
        // FG flags these to stop the CDU dragging/deleting them.
        w.flags = WPT_DYNAMIC | WPT_GENERATED;
        w
    }

    pub fn position(&self) -> Option<Geo> {
        self.pos
    }

    /// A runway waypoint's geometry: the heading it points to and its length,
    /// from which `FGRunway::end()` follows.
    pub fn set_runway_geometry(&mut self, heading_deg: f64, length_m: f64) {
        if let WaypointKind::Runway { heading_deg: h, .. } = &mut self.kind {
            *h = heading_deg;
        }
        if let Some(pos) = self.pos {
            let (lat, lon) = fg_navdata::direct(pos.lat, pos.lon, heading_deg, length_m);
            self.runway_end = Some(Geo::new(lat, lon));
        }
    }

    /// `FGRunway::end()`, when this element is a runway seen from a threshold.
    pub fn runway_end_geo(&self) -> Option<Geo> {
        self.runway_end
    }

    /// FG's `Waypt::headingRadialDeg`: for a runway its heading, for the
    /// procedure leg types their heading/radial (0 for a plain point).
    pub fn heading_radial_deg(&self) -> Option<f64> {
        match &self.kind {
            WaypointKind::Runway { heading_deg, .. } => Some(*heading_deg),
            WaypointKind::HeadingToAltitude {
                magnetic_heading_deg,
            } => Some(*magnetic_heading_deg),
            WaypointKind::Hold {
                inbound_radial_deg, ..
            } => Some(*inbound_radial_deg),
            WaypointKind::OffsetNavaid { radial_deg, .. } => Some(*radial_deg),
            _ => None,
        }
    }

    /// The elevation of the object behind this element, feet (a runway's
    /// threshold; 0 for a plain point).
    pub fn elevation_ft(&self) -> f64 {
        self.elevation_ft
    }

    pub fn flag(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    pub fn set_flag(&mut self, flag: u32, value: bool) {
        if value {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// FG's `Waypt::setAltitude`, including `DEFAULT_UNITS` = feet.
    pub fn set_altitude(&mut self, alt: f64, restrict: RouteRestriction, units: RouteUnits) {
        self.altitude = alt;
        self.altitude_units = if units == RouteUnits::Default {
            RouteUnits::Feet
        } else {
            units
        };
        self.alt_restrict = restrict;
    }

    /// FG's `Waypt::setSpeed`: a Mach restriction defaults to Mach units.
    pub fn set_speed(&mut self, speed: f64, restrict: RouteRestriction, units: RouteUnits) {
        self.speed = speed;
        self.speed_units = if units == RouteUnits::Default {
            if restrict.is_mach() {
                RouteUnits::Mach
            } else {
                RouteUnits::Knots
            }
        } else {
            units
        };
        self.speed_restrict = restrict;
    }

    pub fn altitude_restriction(&self) -> RouteRestriction {
        self.alt_restrict
    }

    pub fn speed_restriction(&self) -> RouteRestriction {
        self.speed_restrict
    }

    pub fn altitude_units(&self) -> RouteUnits {
        self.altitude_units
    }

    pub fn speed_units(&self) -> RouteUnits {
        self.speed_units
    }

    /// The stored altitude value, in its own unit.
    pub fn altitude_raw(&self) -> f64 {
        self.altitude
    }

    /// The stored speed value, in its own unit.
    pub fn speed_raw(&self) -> f64 {
        self.speed
    }

    pub fn altitude(&self, units: RouteUnits) -> f64 {
        if units == self.altitude_units
            || units == RouteUnits::Default && self.altitude_units == RouteUnits::Feet
        {
            return self.altitude;
        }
        convert_altitude_units(self.altitude_units, units, self.altitude)
    }

    pub fn altitude_ft(&self) -> f64 {
        self.altitude(RouteUnits::Feet)
    }

    pub fn speed(&self, units: RouteUnits) -> f64 {
        if units == self.speed_units {
            return self.speed;
        }
        convert_speed_units(self.speed_units, units, self.altitude_ft(), self.speed)
    }

    pub fn speed_kts(&self) -> f64 {
        self.speed(RouteUnits::Knots)
    }

    pub fn speed_mach(&self) -> f64 {
        self.speed(RouteUnits::Mach)
    }

    pub fn set_constraint_altitude(&mut self, alt: f64) {
        self.constraint_altitude = Some(alt);
    }

    pub fn constraint_altitude(&self, units: RouteUnits) -> f64 {
        match self.constraint_altitude {
            None => 0.0,
            Some(a) if units == self.altitude_units => a,
            Some(a) => convert_altitude_units(self.altitude_units, units, a),
        }
    }

    pub fn has_constraint_altitude(&self) -> bool {
        self.constraint_altitude.is_some()
    }

    /// FG's `Waypt::matches(position)`: the same point, by identifier and
    /// position (either is enough when the other is unknown).
    pub fn matches(&self, ident: &str, pos: Option<Geo>) -> bool {
        let ident_ok = ident.is_empty() || self.ident.is_empty() || self.ident == ident;
        let pos_ok = match (self.pos, pos) {
            (Some(a), Some(b)) => fg_navdata::distance_m(a.lat, a.lon, b.lat, b.lon) < 200.0,
            _ => true,
        };
        ident_ok && pos_ok
    }
}
