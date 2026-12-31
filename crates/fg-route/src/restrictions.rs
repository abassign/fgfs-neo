//! # Mechanism: altitude/speed restrictions and their units
//!
//! A waypoint in FlightGear can carry one altitude restriction (`at`, `above`,
//! `below`, `between`, or a Mach speed restriction) and one speed restriction,
//! each with its own unit: feet, metres, flight level, knots, km/h or Mach
//! (`src/Navaids/route.hxx`, `route.cxx::restrictionFromString` /
//! `restrictionToString`, `convertAltitudeUnits`, `convertSpeedUnits`).
//!
//! Contract:
//! - the stored value keeps the unit it was given (`setAltitude(alt, at,
//!   ALTITUDE_FLIGHTLEVEL)` must read back as `FL330`, not as 33 000 ft), and
//!   conversion happens on read — that is what FG does, and a round trip
//!   through a saved `<flightplan>` must not lose the unit;
//! - `DEFAULT_UNITS` means feet for an altitude and knots for a speed (FG's
//!   `TODO: use meters if sim is in metric` is faithfully *not* implemented);
//! - a flight level is `altitude / 100`, rounded (FG's `round(altFt / 100)`);
//! - a Mach speed converts through the standard atmosphere at the waypoint's
//!   altitude, using the same formulas as [`crate::performance`] (FG calls
//!   `FGAtmo::knotsFromMachAtAltitudeFt` and `computeMachFromIAS`);
//! - an unknown restriction string is an **error** like in FG
//!   (`sg_io_exception`), not silently `none`.
//!
//! FG reference: `src/Navaids/route.cxx` lines 110-170 and 333-363.
//!
//! Verified by: `tests::units_round_trip_like_flightgear`,
//! `tests::an_unknown_restriction_is_an_error`.

use crate::performance;

/// `RouteRestriction` (`src/Navaids/route.hxx:70`), same names and meaning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RouteRestriction {
    #[default]
    None,
    At,
    Above,
    Below,
    Between,
    /// An `AT` restriction expressed in Mach (`SPEED_RESTRICT_MACH`).
    SpeedMach,
    /// Ignore the underlying restriction (on a leg).
    Delete,
    /// The data is computed, not a real restriction.
    Computed,
    /// A computed Mach value (`SPEED_COMPUTED_MACH`).
    SpeedComputedMach,
}

impl RouteRestriction {
    /// FG's `restrictionFromString` (lower case, `""` = none, unknown = error).
    ///
    /// Named `parse` rather than `from_str` so it cannot be confused with
    /// `std::str::FromStr` (whose error type is not a `String`).
    pub fn parse(s: &str) -> Result<RouteRestriction, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "at" => Ok(RouteRestriction::At),
            "above" => Ok(RouteRestriction::Above),
            "below" => Ok(RouteRestriction::Below),
            "between" => Ok(RouteRestriction::Between),
            "mach" => Ok(RouteRestriction::SpeedMach),
            "none" | "" => Ok(RouteRestriction::None),
            other => Err(format!("unknown restriction specification: {other}")),
        }
    }

    /// FG's `restrictionToString`; the computed variants have no string in FG
    /// and fall back to `"none"` here instead of throwing.
    pub fn as_str(self) -> &'static str {
        match self {
            RouteRestriction::At => "at",
            RouteRestriction::Below => "below",
            RouteRestriction::Above => "above",
            RouteRestriction::Between => "between",
            RouteRestriction::SpeedMach | RouteRestriction::SpeedComputedMach => "mach",
            RouteRestriction::None | RouteRestriction::Delete | RouteRestriction::Computed => {
                "none"
            }
        }
    }

    /// FG's `isMachRestrict`.
    pub fn is_mach(self) -> bool {
        matches!(
            self,
            RouteRestriction::SpeedMach | RouteRestriction::SpeedComputedMach
        )
    }

    /// Is this a restriction on the altitude (as opposed to none/computed)?
    pub fn is_altitude(self) -> bool {
        matches!(
            self,
            RouteRestriction::At
                | RouteRestriction::Above
                | RouteRestriction::Below
                | RouteRestriction::Between
        )
    }
}

/// `RouteUnits` (`src/Navaids/route.hxx:82`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RouteUnits {
    /// Feet for an altitude, knots for a speed.
    #[default]
    Default,
    Feet,
    Meter,
    FlightLevel,
    Knots,
    Mach,
    Kph,
}

/// FG's `convertAltitudeUnits`.
pub fn convert_altitude_units(from: RouteUnits, to: RouteUnits, value: f64) -> f64 {
    let to = if to == RouteUnits::Default {
        RouteUnits::Feet
    } else {
        to
    };
    let feet = match from {
        RouteUnits::Feet | RouteUnits::Default => value,
        RouteUnits::Meter => value / crate::METRES_PER_FT,
        RouteUnits::FlightLevel => value * 100.0,
        _ => value, // FG throws; an altitude in knots is a programming error
    };
    match to {
        RouteUnits::Feet | RouteUnits::Default => feet,
        RouteUnits::Meter => feet * crate::METRES_PER_FT,
        // FG: round(altFt / 100) — a flight level is a whole number.
        RouteUnits::FlightLevel => (feet / 100.0).round(),
        _ => feet,
    }
}

/// FG's `convertSpeedUnits`: through knots, with the altitude for Mach.
pub fn convert_speed_units(from: RouteUnits, to: RouteUnits, altitude_ft: f64, value: f64) -> f64 {
    let knots = to_knots(from, altitude_ft, value);
    from_knots(to, altitude_ft, knots)
}

fn to_knots(from: RouteUnits, altitude_ft: f64, value: f64) -> f64 {
    match from {
        RouteUnits::Knots | RouteUnits::Default => value,
        RouteUnits::Kph => value * 1000.0 / 3600.0 / crate::MPS_PER_KT,
        RouteUnits::Mach => performance::knots_from_mach_at_altitude(value, altitude_ft),
        _ => value,
    }
}

fn from_knots(to: RouteUnits, altitude_ft: f64, knots: f64) -> f64 {
    match to {
        RouteUnits::Knots | RouteUnits::Default => knots,
        RouteUnits::Kph => knots * crate::MPS_PER_KT * 3.6,
        RouteUnits::Mach => performance::mach_from_knots(knots, altitude_ft),
        _ => knots,
    }
}
