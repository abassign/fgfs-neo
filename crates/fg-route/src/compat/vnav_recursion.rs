//! # compat/RT-01 — the VNAV recursion FlightGear cannot terminate
//!
//! `AircraftPerformance::computeNextAltitude`/`computePreviousAltitude`
//! (`src/Aircraft/AircraftPerformance.cxx:47-88`) walk the bracket table by
//! recursing with `bracket->atOrBelowAltitudeFt + 1` when the distance covers a
//! bracket. On the **last** bracket that step moves *above* the table, so
//! `bracketForAltitude` returns the same bracket again, whose climb distance is
//! negative — always smaller than the remaining distance — and the recursion
//! never ends. The descent twin has the same shape at the first bracket.
//!
//! FG only survives because its tables always end at 60 000 ft and a plan never
//! asks for a climb longer than that; a short profile (an aircraft that
//! declares its own `<bracket>` up to 10 000 ft) plus a long leg hangs the
//! process.
//!
//! This module is the **only** place where the port leaves FG's arithmetic: the
//! recursion stops at the profile's ceiling (climbing) or at sea level
//! (descending) and says so in the log.
//!
//! Ledger: `docs/compat-ledger.md` RT-01. Removal condition: FG clamps the
//! recursion too (a `bracket == last` guard upstream), or nothing calls the
//! profile with a distance longer than the table.
//!
//! Verified by: `tests/performance.rs::the_vnav_altitude_matches_the_climb_profile`
//! (the 20 000 km case would hang without this).

/// The answer when the requested climb/descent is longer than the whole profile.
///
/// Climbing: the profile's ceiling. Descending: sea level. FG has no answer
/// here — it recurses for ever.
pub(crate) fn beyond_the_profile(ascending: bool, ceiling_ft: i32) -> i32 {
    if ascending {
        log::debug!("VNAV: climb longer than the profile, stopping at {ceiling_ft} ft (RT-01)");
        ceiling_ft
    } else {
        log::debug!("VNAV: descent longer than the profile, stopping at 0 ft (RT-01)");
        0
    }
}
