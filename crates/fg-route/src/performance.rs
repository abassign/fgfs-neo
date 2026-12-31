//! # Mechanism: the planned aircraft performance profile (climb, descent, speed)
//!
//! This is the **vertical** half of a flight plan. FlightGear does not plan a
//! vertical path as a separate subsystem: it reads a per-aircraft table of
//! brackets and uses it to answer three questions —
//!
//! 1. how far and how long does it take to climb/descend between two
//!    altitudes (`distanceNmBetween`, `timeBetween`),
//! 2. what altitude will we be at after N nm of climb/descent
//!    (`computeNextAltitude`/`computePreviousAltitude`, used by
//!    `RoutePath` for the VNAV altitude of dynamic waypoints),
//! 3. how fast do we move (`groundSpeedForAltitudeKnots`, `timeToCruise`,
//!    `turnRadiusMForAltitude`).
//!
//! The data is the aircraft's, not ours: `/aircraft/performance/bracket[n]`
//! (`at-or-below-ft`, `climb-rate-fpm`, `descent-rate-fpm`, `speed-ias-knots`
//! or `speed-mach`) from its `-set.xml`, or `/aircraft/performance/icao-category`
//! (falling back to a category guessed from `/sim/tags`: turboprop → C, `ga` → A,
//! `jet` → E, default C). The default tables are FG's, copied value for value
//! (`AircraftPerformance.cxx::icaoCategoryData`), because a route's ETA on an
//! aircraft without performance data must match FG's ETA on the same aircraft.
//!
//! FG reference: `src/Aircraft/AircraftPerformance.cxx` (394 lines, the whole
//! file is this mechanism), `src/Navaids/routePath.cxx::computeVNAVAltitudeFt`.
//!
//! Contract:
//! - `distanceNmBetween`/`timeBetween` walk the brackets from the initial to
//!   the target altitude, one bracket at a time, exactly like
//!   `traverseAltitudeRange`; the result is in **nm** (FG divides by
//!   `SG_METER_TO_NM`) and **seconds**;
//! - `computeNextAltitude(d, alt)` returns the altitude after `d` metres of
//!   climb from `alt` (`computePreviousAltitude` is the descent twin) and
//!   recurses into the next bracket when the distance covers it — including
//!   FG's `atOrBelowAltitudeFt + 1` step. **One deviation, measured and
//!   declared**: FG's recursion cannot leave the last (or the first) bracket, so
//!   a distance longer than the whole profile recurses for ever; here it stops
//!   at the profile's ceiling (or at sea level when descending). FG's own tables
//!   always end at 60 000 ft, so this only bites on a profile shorter than the
//!   leg — see `docs/compat-ledger.md`;
//! - a bracket's ground speed is **TAS from CAS/Mach at that altitude**
//!   (`computeMachFromIAS` → `groundSpeedForMach`), so ETA accounts for the
//!   thinner air; `0`/no bracket at all cannot happen: a profile is never empty
//!   (FG asserts).
//!
//! Verified by: `tests::the_default_profiles_are_flightgears`,
//! `tests::climb_and_descent_walk_the_brackets_like_flightgear`,
//! `tests::the_vnav_altitude_matches_the_climb_profile`,
//! `tests::the_atmosphere_functions_are_the_standard_ones`.

use fg_props::Tree;

use crate::names;

/// One line of the aircraft's performance table (`Bracket`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bracket {
    /// This bracket applies up to this altitude (feet).
    pub at_or_below_ft: i32,
    pub climb_fpm: i32,
    pub descent_fpm: i32,
    /// IAS in knots, or Mach when `is_mach`.
    pub speed: f64,
    pub is_mach: bool,
}

impl Bracket {
    pub fn new(at_or_below_ft: i32, climb_fpm: i32, descent_fpm: i32, speed: f64) -> Bracket {
        Bracket {
            at_or_below_ft,
            climb_fpm,
            descent_fpm,
            speed,
            is_mach: false,
        }
    }

    pub fn mach(at_or_below_ft: i32, climb_fpm: i32, descent_fpm: i32, mach: f64) -> Bracket {
        Bracket {
            at_or_below_ft,
            climb_fpm,
            descent_fpm,
            speed: mach,
            is_mach: true,
        }
    }

    /// FG's `Bracket::gsForAltitude`: TAS in knots at that altitude.
    pub fn gs_for_altitude(&self, altitude_ft: i32) -> f64 {
        let mach = if self.is_mach {
            self.speed
        } else {
            mach_from_ias(self.speed, altitude_ft)
        };
        ground_speed_for_mach(altitude_ft, mach)
    }

    fn climb_time(&self, alt1: i32, alt2: i32) -> f64 {
        (alt2 - alt1) as f64 / self.climb_fpm as f64 * 60.0
    }

    fn descend_time(&self, alt1: i32, alt2: i32) -> f64 {
        (alt1 - alt2) as f64 / self.descent_fpm as f64 * 60.0
    }

    fn climb_distance_m(&self, alt1: i32, alt2: i32) -> f64 {
        let t = self.climb_time(alt1, alt2);
        distance_for_time_and_speeds(
            t,
            crate::MPS_PER_KT * self.gs_for_altitude(alt1),
            crate::MPS_PER_KT * self.gs_for_altitude(alt2),
        )
    }

    fn descend_distance_m(&self, alt1: i32, alt2: i32) -> f64 {
        let t = self.descend_time(alt1, alt2);
        distance_for_time_and_speeds(
            t,
            crate::MPS_PER_KT * self.gs_for_altitude(alt1),
            crate::MPS_PER_KT * self.gs_for_altitude(alt2),
        )
    }
}

/// `distanceForTimeAndSpeeds`: mean speed over the time.
fn distance_for_time_and_speeds(t_sec: f64, v1: f64, v2: f64) -> f64 {
    t_sec * 0.5 * (v1 + v2)
}

/// The planned performance of the current aircraft.
#[derive(Clone, Debug, PartialEq)]
pub struct AircraftPerformance {
    brackets: Vec<Bracket>,
}

impl Default for AircraftPerformance {
    fn default() -> Self {
        // FG's default is the "C" table (see `icaoCategoryData`'s default arm).
        AircraftPerformance::from_icao_category('C')
    }
}

impl AircraftPerformance {
    /// The bracket table of an ICAO approach category (FG's
    /// `icaoCategoryData`, value for value: A/B/C/D/E).
    pub fn from_icao_category(category: char) -> AircraftPerformance {
        let brackets = match category.to_ascii_uppercase() {
            'A' => vec![
                Bracket::new(4000, 600, 1200, 75.0),
                Bracket::new(10000, 600, 1200, 140.0),
            ],
            'B' => vec![
                Bracket::new(4000, 100, 1200, 100.0),
                Bracket::new(10000, 800, 1200, 160.0),
                Bracket::new(18000, 600, 1800, 200.0),
            ],
            'C' => vec![
                Bracket::new(4000, 1800, 1800, 150.0),
                Bracket::new(10000, 1800, 1800, 200.0),
                Bracket::new(18000, 1200, 1800, 270.0),
                Bracket::mach(60000, 800, 1200, 0.80),
            ],
            // D and E share a table in FG, and so does everything else.
            _ => vec![
                Bracket::new(4000, 1800, 1800, 180.0),
                Bracket::new(10000, 1800, 1800, 230.0),
                Bracket::new(18000, 1200, 1800, 270.0),
                Bracket::mach(60000, 800, 1200, 0.87),
            ],
        };
        AircraftPerformance { brackets }
    }

    /// A profile given directly (tests, and a caller that reads its own data).
    pub fn from_brackets(brackets: Vec<Bracket>) -> AircraftPerformance {
        assert!(
            !brackets.is_empty(),
            "a performance profile cannot be empty"
        );
        AircraftPerformance { brackets }
    }

    /// What FG builds from the tree: the aircraft's own
    /// `/aircraft/performance/bracket[n]`, else `/aircraft/performance/icao-category`,
    /// else a category guessed from `/sim/tags`.
    pub fn from_props(tree: &Tree) -> AircraftPerformance {
        let own: Vec<Bracket> = (0..64)
            .map_while(|i| {
                let base = format!("{}/bracket[{}]", names::AIRCRAFT_PERFORMANCE, i);
                let alt = tree.get(&format!("{base}/at-or-below-ft"))?;
                let is_mach = tree.get(&format!("{base}/speed-mach")).is_some();
                let speed = if is_mach {
                    tree.get_number(&format!("{base}/speed-mach"), 0.0)
                } else {
                    tree.get_number(&format!("{base}/speed-ias-knots"), 0.0)
                };
                Some(Bracket {
                    at_or_below_ft: alt.as_i64() as i32,
                    climb_fpm: tree.get_number(&format!("{base}/climb-rate-fpm"), 0.0) as i32,
                    descent_fpm: tree.get_number(&format!("{base}/descent-rate-fpm"), 0.0) as i32,
                    speed,
                    is_mach,
                })
            })
            .collect();
        if !own.is_empty() {
            return AircraftPerformance::from_brackets(own);
        }
        let category = tree
            .get_text(&format!("{}/icao-category", names::AIRCRAFT_PERFORMANCE))
            .and_then(|s| s.chars().next())
            .unwrap_or_else(|| category_from_tags(tree));
        AircraftPerformance::from_icao_category(category)
    }

    pub fn brackets(&self) -> &[Bracket] {
        &self.brackets
    }

    /// FG's `bracketForAltitude`: the first bracket whose ceiling is above the
    /// altitude, the last one when none is.
    fn bracket_for_altitude(&self, altitude_ft: i32) -> &Bracket {
        for b in &self.brackets {
            if b.at_or_below_ft > altitude_ft {
                return b;
            }
        }
        self.brackets.last().expect("profile is never empty")
    }

    /// FG's `groundSpeedForAltitudeKnots`.
    pub fn ground_speed_for_altitude_knots(&self, altitude_ft: i32) -> f64 {
        self.bracket_for_altitude(altitude_ft)
            .gs_for_altitude(altitude_ft)
    }

    /// FG's `computePreviousAltitude`: the altitude `distance_m` metres of
    /// descent before reaching `target_alt_ft`.
    pub fn compute_previous_altitude(&self, distance_m: f64, target_alt_ft: i32) -> i32 {
        let b = self.bracket_for_altitude(target_alt_ft);
        let d = b.descend_distance_m(b.at_or_below_ft, target_alt_ft);
        if d < distance_m {
            // FG recurses with `atOrBelowAltitudeFt + 1`, which cannot
            // terminate once the distance exceeds the whole profile (there is
            // never a bracket below the first one): budget guard below.
            if std::ptr::eq(b, &self.brackets[0]) {
                // RT-01: FG recurses for ever here.
                return crate::compat::vnav_recursion::beyond_the_profile(false, 0);
            }
            return self.compute_previous_altitude(distance_m - d, b.at_or_below_ft + 1);
        }
        let gs_mps = b.gs_for_altitude(target_alt_ft) * crate::MPS_PER_KT;
        let t = distance_m / gs_mps;
        target_alt_ft + (b.descent_fpm as f64 * (t / 60.0)) as i32
    }

    /// FG's `computeNextAltitude`: the altitude `distance_m` metres of climb
    /// after leaving `initial_alt_ft`.
    pub fn compute_next_altitude(&self, distance_m: f64, initial_alt_ft: i32) -> i32 {
        let b = self.bracket_for_altitude(initial_alt_ft);
        let d = b.climb_distance_m(initial_alt_ft, b.at_or_below_ft);
        if d < distance_m {
            // See `compute_previous_altitude`: FG's recursion cannot leave the
            // last bracket, so a distance longer than the profile would hang it
            // (and us). Stop at the profile's top instead of recursing for ever.
            if std::ptr::eq(b, self.brackets.last().expect("profile is never empty")) {
                // RT-01: FG recurses for ever here.
                return crate::compat::vnav_recursion::beyond_the_profile(true, b.at_or_below_ft);
            }
            return self.compute_next_altitude(distance_m - d, b.at_or_below_ft + 1);
        }
        let gs_mps = b.gs_for_altitude(initial_alt_ft) * crate::MPS_PER_KT;
        let t = distance_m / gs_mps;
        initial_alt_ft + (b.climb_fpm as f64 * (t / 60.0)) as i32
    }

    /// FG's `distanceNmBetween`: how far the climb or descent from one
    /// altitude to another takes, in nautical miles.
    pub fn distance_nm_between(&self, initial_ft: i32, target_ft: i32) -> f64 {
        let mut metres = 0.0;
        self.traverse_altitude_range(initial_ft, target_ft, &mut |b, a1, a2| {
            metres += if a1 > a2 {
                b.descend_distance_m(a1, a2)
            } else {
                b.climb_distance_m(a1, a2)
            }
        });
        metres / crate::METRES_PER_NM
    }

    /// FG's `timeBetween`: the time of that climb/descent, in seconds.
    pub fn time_between(&self, initial_ft: i32, target_ft: i32) -> f64 {
        let mut seconds = 0.0;
        self.traverse_altitude_range(initial_ft, target_ft, &mut |b, a1, a2| {
            seconds += if a1 > a2 {
                b.descend_time(a1, a2)
            } else {
                b.climb_time(a1, a2)
            }
        });
        seconds
    }

    /// FG's `timeToCruise`, in seconds.
    pub fn time_to_cruise(&self, cruise_distance_nm: f64, cruise_altitude_ft: i32) -> f64 {
        let gs = self.ground_speed_for_altitude_knots(cruise_altitude_ft);
        (cruise_distance_nm / gs) * 3600.0
    }

    /// The turn radius `turnRadiusMForAltitude` uses: a standard rate turn
    /// (`bank = atan(gsKts / 362.1)`) at the ground speed of that altitude.
    pub fn turn_radius_m_for_altitude(&self, altitude_ft: i32) -> f64 {
        let gs_kts = self.ground_speed_for_altitude_knots(altitude_ft);
        let gs = gs_kts * crate::MPS_PER_KT;
        let bank = (gs_kts / 362.1).atan();
        (gs * gs) / (crate::G0 * bank.tan())
    }

    /// FG's `traverseAltitudeRange`: call `f` once per bracket touched, with
    /// the altitude range inside it, from `initial` to `target`.
    fn traverse_altitude_range(
        &self,
        initial_ft: i32,
        target_ft: i32,
        f: &mut dyn FnMut(&Bracket, i32, i32),
    ) {
        let first = self.index_for_altitude(initial_ft);
        let second = self.index_for_altitude(target_ft);
        if first == second {
            f(&self.brackets[first], initial_ft, target_ft);
            return;
        }
        if initial_ft < target_ft {
            f(
                &self.brackets[first],
                initial_ft,
                self.brackets[first].at_or_below_ft,
            );
            let mut cap = self.brackets[first].at_or_below_ft;
            for b in &self.brackets[first + 1..second] {
                f(b, cap, b.at_or_below_ft);
                cap = b.at_or_below_ft;
            }
            f(&self.brackets[second], cap, target_ft);
        } else {
            let mut cap = self.brackets[first.saturating_sub(1)].at_or_below_ft;
            f(&self.brackets[first], initial_ft, cap);
            for i in (second..first).rev() {
                cap = self.brackets[i.saturating_sub(1)].at_or_below_ft;
                f(&self.brackets[i], self.brackets[i].at_or_below_ft, cap);
            }
            f(&self.brackets[second], cap, target_ft);
        }
    }

    fn index_for_altitude(&self, altitude_ft: i32) -> usize {
        self.brackets
            .iter()
            .position(|b| b.at_or_below_ft > altitude_ft)
            .unwrap_or(self.brackets.len() - 1)
    }
}

/// FG's `heuristicCatergoryFromTags` (`/sim/tags`): turboprop → C, `ga` → A,
/// `jet` → E, anything else C.
fn category_from_tags(tree: &Tree) -> char {
    let mut tags: Vec<String> = Vec::new();
    for i in 0.. {
        match tree.get_text(&format!("{}/tag[{}]", names::SIM_TAGS, i)) {
            Some(t) => tags.push(t.to_string()),
            None => break,
        }
    }
    let has = |t: &str| tags.iter().any(|x| x == t);
    if has("turboprop") {
        'C'
    } else if has("ga") {
        'A'
    } else if has("jet") {
        'E'
    } else {
        'C'
    }
}

// ---------------------------------------------------------------------------
// The standard atmosphere, as `AircraftPerformance.cxx` uses it.
// ---------------------------------------------------------------------------

/// FG's `oatCForAltitudeFt` (ISA, -56.5 °C above the tropopause).
pub fn oat_c_for_altitude_ft(altitude_ft: i32) -> f64 {
    if altitude_ft > 36089 {
        return -56.5;
    }
    15.0 - (altitude_ft as f64 * 0.0019812)
}

fn oat_k_for_altitude_ft(altitude_ft: i32) -> f64 {
    oat_c_for_altitude_ft(altitude_ft) + 273.15
}

/// FG's `pressureAtAltitude`, in inches of mercury (the formula's units).
fn pressure_at_altitude(altitude_ft: i32) -> f64 {
    let k = 6.8755856e-6;
    let mg_rt = 5.2558797;
    let mg_rt_tr = 4.806346e-5;
    let p0 = 29.92126;
    let alt = altitude_ft as f64;
    if altitude_ft > 36089 {
        let p_tr = 0.2233609 * p0;
        p_tr * (mg_rt_tr * (alt - 36089.0)).exp()
    } else {
        p0 * (1.0 - k * alt).powf(mg_rt)
    }
}

/// FG's `computeMachFromIAS` (knots → Mach at an altitude).
pub fn mach_from_ias(ias_knots: f64, altitude_ft: i32) -> f64 {
    let cs_0 = 661.4786;
    let p0 = 29.92126;
    let ratio = ias_knots / cs_0;
    let p = pressure_at_altitude(altitude_ft);
    let dp = p0 * ((1.0 + 0.2 * ratio.powf(2.0)).powf(3.5) - 1.0);
    let pressure_ratio = dp / p + 1.0;
    (5.0 * (pressure_ratio.powf(2.0 / 7.0) - 1.0)).powf(0.5)
}

/// FG's `groundSpeedForMach`: Mach → TAS in knots.
pub fn ground_speed_for_mach(altitude_ft: i32, mach: f64) -> f64 {
    let cs = 38.967854 * oat_k_for_altitude_ft(altitude_ft).sqrt();
    mach * cs
}

/// `FGAtmo::knotsFromMachAtAltitudeFt`: what a Mach restriction means in knots.
pub fn knots_from_mach_at_altitude(mach: f64, altitude_ft: f64) -> f64 {
    ground_speed_for_mach(altitude_ft as i32, mach)
}

/// `FGAtmo::machFromKnotsAtAltitudeFt`: the inverse.
pub fn mach_from_knots(knots: f64, altitude_ft: f64) -> f64 {
    let cs = 38.967854 * oat_k_for_altitude_ft(altitude_ft as i32).sqrt();
    knots / cs
}
