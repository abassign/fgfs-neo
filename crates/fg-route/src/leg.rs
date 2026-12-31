//! # Mechanism: a leg — a waypoint with the restrictions flying it
//!
//! `FlightPlan::Leg` (`src/Navaids/FlightPlan.hxx:90`) is a waypoint plus the
//! data a flown leg has: its own altitude/speed restriction (which overrides the
//! waypoint's), a hold count, and the cached course/length/distance-along-route
//! the plan recomputes after every edit.
//!
//! Contract:
//! - the leg's restriction wins over the waypoint's when it is set
//!   (`Leg::altitudeRestriction`), and `altitude()`/`speed()` convert on read —
//!   so `FL330` set on a leg reads back as a flight level;
//! - `courseDeg`/`distanceNm`/`distanceAlongRoute` are **cached** from the last
//!   `FlightPlan::rebuild_leg_data()`: asking a leg never recomputes in the hot
//!   path;
//! - `setHoldCount` converts the waypoint to a `Hold` first and refuses on a leg
//!   that cannot hold (a runway, a dynamic leg) — FG's rule;
//! - the ICAO header enums (`FlightRules`, `FlightType`) live here because they
//!   are what the plan writes into the file (`V`/`I`/`Y`/`Z`,
//!   `S`/`N`/`G`/`M`/`X`).
//!
//! FG reference: `FlightPlan.hxx` (Leg, ICAOFlightRules, ICAOFlightType),
//! `FlightPlan.cxx` 1529-1760 (Leg members, `convertWaypointToHold`).
//!
//! Verified by: `contract_route.rs::the_current_leg_sequences_and_clearing_keeps_the_index`.

use crate::restrictions::{RouteRestriction, RouteUnits, convert_altitude_units};
use crate::waypoint::{Waypoint, WaypointKind};

/// ICAO flight rules (`ICAOFlightRules`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlightRules {
    #[default]
    Vfr,
    Ifr,
    /// Type Y.
    IfrVfr,
    /// Type Z.
    VfrIfr,
}

impl FlightRules {
    /// The one-letter code FG writes (`V`, `I`, `Y`, `Z`).
    pub fn code(self) -> &'static str {
        match self {
            FlightRules::Vfr => "V",
            FlightRules::Ifr => "I",
            FlightRules::IfrVfr => "Y",
            FlightRules::VfrIfr => "Z",
        }
    }

    pub fn from_code(code: &str) -> FlightRules {
        match code {
            "I" => FlightRules::Ifr,
            "Y" => FlightRules::IfrVfr,
            "Z" => FlightRules::VfrIfr,
            _ => FlightRules::Vfr,
        }
    }
}

/// ICAO flight type (`ICAOFlightType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlightType {
    Scheduled,
    NonScheduled,
    GeneralAviation,
    Military,
    #[default]
    Other,
}

impl FlightType {
    pub fn code(self) -> &'static str {
        match self {
            FlightType::Scheduled => "S",
            FlightType::NonScheduled => "N",
            FlightType::GeneralAviation => "G",
            FlightType::Military => "M",
            FlightType::Other => "X",
        }
    }

    pub fn from_code(code: &str) -> FlightType {
        match code {
            "S" => FlightType::Scheduled,
            "N" => FlightType::NonScheduled,
            "G" => FlightType::GeneralAviation,
            "M" => FlightType::Military,
            _ => FlightType::Other,
        }
    }
}

/// One leg: a waypoint plus the restrictions that override it
/// (`FlightPlan::Leg`).
#[derive(Clone, Debug, PartialEq)]
pub struct Leg {
    pub(crate) waypoint: Waypoint,
    alt_restrict: RouteRestriction,
    altitude: f64,
    altitude_units: RouteUnits,
    speed_restrict: RouteRestriction,
    speed: f64,
    speed_units: RouteUnits,
    hold_count: i32,
    pub(crate) course_deg: f64,
    pub(crate) distance_nm: f64,
    pub(crate) distance_along_nm: f64,
}

impl Leg {
    pub(crate) fn new(waypoint: Waypoint) -> Leg {
        Leg {
            waypoint,
            alt_restrict: RouteRestriction::None,
            altitude: 0.0,
            altitude_units: RouteUnits::Feet,
            speed_restrict: RouteRestriction::None,
            speed: 0.0,
            speed_units: RouteUnits::Knots,
            hold_count: 0,
            course_deg: 0.0,
            distance_nm: 0.0,
            distance_along_nm: 0.0,
        }
    }

    pub fn waypoint(&self) -> &Waypoint {
        &self.waypoint
    }

    pub fn waypoint_mut(&mut self) -> &mut Waypoint {
        &mut self.waypoint
    }

    /// FG's `Leg::altitude`: the leg's own restriction wins over the waypoint's.
    pub fn altitude(&self, units: RouteUnits) -> f64 {
        if self.alt_restrict != RouteRestriction::None {
            return convert_altitude_units(self.altitude_units, units, self.altitude);
        }
        self.waypoint.altitude(units)
    }

    pub fn altitude_ft(&self) -> f64 {
        self.altitude(RouteUnits::Feet)
    }

    pub fn speed(&self, units: RouteUnits) -> f64 {
        if self.speed_restrict != RouteRestriction::None {
            return crate::restrictions::convert_speed_units(
                self.speed_units,
                units,
                self.altitude_ft(),
                self.speed,
            );
        }
        self.waypoint.speed(units)
    }

    pub fn speed_kts(&self) -> f64 {
        self.speed(RouteUnits::Knots)
    }

    pub fn speed_mach(&self) -> f64 {
        self.speed(RouteUnits::Mach)
    }

    /// FG's `Leg::altitudeRestriction`: the leg's, else the waypoint's.
    pub fn altitude_restriction(&self) -> RouteRestriction {
        if self.alt_restrict != RouteRestriction::None {
            self.alt_restrict
        } else {
            self.waypoint.altitude_restriction()
        }
    }

    pub fn speed_restriction(&self) -> RouteRestriction {
        if self.speed_restrict != RouteRestriction::None {
            self.speed_restrict
        } else {
            self.waypoint.speed_restriction()
        }
    }

    pub fn set_altitude(&mut self, restrict: RouteRestriction, alt: f64, units: RouteUnits) {
        self.alt_restrict = restrict;
        self.altitude = alt;
        self.altitude_units = units;
    }

    pub fn set_speed(&mut self, restrict: RouteRestriction, speed: f64, units: RouteUnits) {
        self.speed_restrict = restrict;
        self.speed = speed;
        self.speed_units = units;
    }

    pub fn course_deg(&self) -> f64 {
        self.course_deg
    }

    pub fn distance_nm(&self) -> f64 {
        self.distance_nm
    }

    pub fn distance_along_route(&self) -> f64 {
        self.distance_along_nm
    }

    pub fn hold_count(&self) -> i32 {
        self.hold_count
    }

    /// FG's `Leg::setHoldCount`: converts the waypoint to a `Hold` first.
    pub fn set_hold_count(&mut self, count: i32) -> bool {
        if count == 0 {
            self.hold_count = 0;
            return true;
        }
        if !matches!(
            self.waypoint.kind,
            WaypointKind::Hold { .. } | WaypointKind::Basic | WaypointKind::Navaid { .. }
        ) {
            return false;
        }
        if let Some(pos) = self.waypoint.position() {
            self.waypoint.kind = WaypointKind::Hold {
                inbound_radial_deg: self.course_deg,
                right_handed: true,
                is_distance: false,
                time_or_distance: 60.0,
            };
            self.waypoint.pos = Some(pos);
            self.hold_count = count;
            true
        } else {
            false
        }
    }
}
