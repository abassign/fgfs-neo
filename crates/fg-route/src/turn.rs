//! # Mechanism: the turn geometry of a route (`RoutePath`'s `WayptData`)
//!
//! FlightGear does not measure a route as straight lines between waypoints: each
//! waypoint gets a **turn** — a circular arc of the radius the aircraft flies at
//! that speed (`AircraftPerformance::turnRadiusMForAltitude`), entered before the
//! point (`fly-by`, the normal case) or flown over exactly (`fly-over`: a
//! waypoint flagged `WPT_OVERFLIGHT`, a runway, a dynamic leg, and any turn
//! sharper than `maxFlyByTurnAngle`), with a compensation turn when the
//! following leg's course is constrained
//! (`src/Navaids/routePath.cxx`, `RoutePath::RoutePathPrivate::WayptData`).
//!
//! That geometry is what makes a leg's length FG's number and not the
//! great-circle chord: `computeDistanceForIndex` is
//! `distance(prev.turnExitPos, this.turnEntryPos) + prev.turnDistanceM() +
//! (flyOver ? 0 : this.turnDistanceM())`. Without it a plan's distances, its
//! distance-along-route and the ETE the route manager publishes are all short,
//! and `pointAlongRoute` walks a path the aircraft will not fly.
//!
//! Contract:
//! - the pass order is FG's `commonInit`: `initPass0` (positions), `initPass1`
//!   (leg courses between two known positions, duplicate detection), then per
//!   waypoint `computeLegCourse` → `computeTurn` (which may re-bend the **next**
//!   leg's course), and only afterwards the distances;
//! - the radius is computed at **altitude 0** (`double alt = 0.0; // FIXME`):
//!   the ground speed at sea level, one radius for the whole route;
//! - a **runway** is special three times: its course comes from the runway
//!   heading, the leg *before* the runway starts at `FGRunway::end()`, and a
//!   runway is always a fly-over;
//! - a turn sharper than `maxFlyByTurnAngle` becomes a fly-over, because FG's
//!   fly-by formula blows up as the turn approaches 180° (FG's own comment);
//! - `turn_entry_path`/`turn_exit_path` give the points a map draws, in ~3°
//!   steps, with the compensation turn stepping as FG's does;
//! - an index out of range is `0`/`None`, never a panic; a duplicate waypoint is
//!   `skipped` (FG) so zero-length legs do not exist.
//!
//! Not supported, declared: `computeDynamicPosition` for dynamic legs
//! (`hdgToAlt` needs the VNAV altitude inside the geometry pass) — such a leg is
//! logged and skipped until the procedure work (R4) lands; `Via` and
//! `positionAlongVia` (a plan expands `via`s before it is flown); `magVarFor` for
//! a constrained course (no WMM yet: the heading is used as a true course).
//!
//! FG reference: `routePath.cxx` 235-660 (`WayptData`), `turnCenterOverflight`,
//! `turnCenterFlyBy`, `turnCenterAndAngleFromExit`, `commonInit`,
//! `computeDistanceForIndex`.
//!
//! Verified by: `contract_route.rs::a_leg_measures_its_turn_arcs_like_flightgear`,
//! `contract_route.rs::a_fly_by_turn_is_flown_before_the_waypoint`.

use fg_navdata::{direct, distance_m};

use crate::performance::AircraftPerformance;
use crate::plan::FlightPlan;
use crate::restrictions::RouteRestriction as Restriction;
pub use crate::turn_waypoint::WaypointPath;
use crate::waypoint::{Geo, WPT_APPROACH, WPT_ARRIVAL, WPT_MISS, WaypointKind};

/// The whole route's path (`RoutePath::RoutePathPrivate`).
#[derive(Clone, Debug, Default)]
pub struct Path {
    pub waypoints: Vec<WaypointPath>,
    /// Distance from the first waypoint per index, metres.
    pub distance_along_m: Vec<f64>,
    /// Flown distance, metres (missed-approach legs included: the plan decides).
    pub total_m: f64,
}

impl Path {
    pub fn len(&self) -> usize {
        self.waypoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waypoints.is_empty()
    }

    /// FG's `trackForIndex`: a leg's true course, walking back over skipped legs.
    pub fn track_for_index(&self, index: isize) -> f64 {
        if index < 0 || index as usize >= self.waypoints.len() {
            return 0.0;
        }
        let w = &self.waypoints[index as usize];
        if w.skipped {
            return self.track_for_index(index - 1);
        }
        if w.leg_course_valid {
            w.leg_course_true
        } else {
            0.0
        }
    }

    /// FG's `distanceForIndex`, metres (0 for the first leg).
    pub fn distance_for_index(&self, index: isize) -> f64 {
        if index < 0 || index as usize >= self.waypoints.len() {
            return 0.0;
        }
        self.waypoints[index as usize].path_distance_m
    }

    /// FG's `WayptDataVec::distanceBetweenIndices`, metres.
    pub fn distance_between_indices(&self, from: isize, to: isize) -> f64 {
        if self.waypoints.is_empty() {
            return 0.0;
        }
        let from = from.max(0) as usize;
        let to = (to.min(self.waypoints.len() as isize - 1).max(0)) as usize;
        self.waypoints
            .iter()
            .take(to + 1)
            .skip(from + 1)
            .map(|w| w.path_distance_m)
            .sum()
    }

    /// FG's `positionForDistanceFrom`: the point `distance_m` along leg `index`
    /// (or before it, when negative), following the turn arcs.
    pub fn position_for_distance_from(&self, index: isize, distance_m: f64) -> Option<Geo> {
        let sz = self.waypoints.len() as isize;
        if sz == 0 {
            return None;
        }
        let mut index = if index < 0 { sz - 1 } else { index };
        if index >= sz {
            return None;
        }
        let mut distance_m = distance_m;
        if distance_m < 0.0 {
            while index > 0 && distance_m < 0.0 {
                distance_m += self.waypoints[index as usize].path_distance_m;
                index -= 1;
            }
            if distance_m < 0.0 {
                return self.waypoints[0].pos;
            }
        } else {
            let mut next_index = index + 1;
            while next_index < sz
                && self.waypoints[next_index as usize].path_distance_m < distance_m
            {
                distance_m -= self.waypoints[next_index as usize].path_distance_m;
                index = next_index;
                next_index += 1;
            }
        }
        let next = self.next_valid(index)?;
        let cur = self.previous_valid(next)?;
        let wpt = &self.waypoints[cur];
        let next_wpt = &self.waypoints[next];
        if next_wpt.ty == "via" {
            log::warn!("RoutePath::positionAlongVia not implemented");
            return None;
        }
        if wpt.turn_path_distance_m > distance_m {
            return Some(wpt.point_along_exit_path(distance_m));
        }
        distance_m -= wpt.turn_path_distance_m;
        let core = next_wpt.path_distance_m - next_wpt.turn_path_distance_m;
        if next_wpt.has_entry && distance_m > core {
            return Some(next_wpt.point_along_entry_path(distance_m - core));
        }
        let (lat, lon) = direct(
            wpt.turn_exit_pos.lat,
            wpt.turn_exit_pos.lon,
            next_wpt.leg_course_true,
            distance_m,
        );
        Some(Geo::new(lat, lon))
    }

    fn previous_valid(&self, index: usize) -> Option<usize> {
        let mut i = index as isize - 1;
        while i >= 0 {
            if !self.waypoints[i as usize].skipped {
                return Some(i as usize);
            }
            i -= 1;
        }
        None
    }

    fn next_valid(&self, index: isize) -> Option<usize> {
        let mut i = index + 1;
        while i < self.waypoints.len() as isize {
            if !self.waypoints[i as usize].skipped {
                return Some(i as usize);
            }
            i += 1;
        }
        None
    }
}

/// `RoutePath::commonInit`: the whole geometry of a plan.
pub(crate) fn build(
    plan: &FlightPlan,
    perf: &AircraftPerformance,
    constrain_leg_courses: bool,
    max_fly_by_turn_angle: f64,
) -> Path {
    let waypoints_of = |i: usize| plan.leg(i).map(|l| l.waypoint());
    let mut waypoints: Vec<WaypointPath> = (0..plan.num_legs())
        .map(|i| WaypointPath::new(waypoints_of(i)))
        .collect();
    if waypoints.is_empty() {
        return Path::default();
    }

    // pass 0: positions
    for (i, w) in waypoints.iter_mut().enumerate() {
        w.init_pass0(waypoints_of(i));
    }
    // pass 1: leg courses between two static positions
    for i in 1..waypoints.len() {
        let (left, right) = waypoints.split_at_mut(i);
        right[0].init_pass1(Some(&left[i - 1]), waypoints_of(i - 1));
    }

    // FG computes the turn radius at altitude 0 (`double alt = 0.0; // FIXME`)
    let radius_m = perf.turn_radius_m_for_altitude(0);

    for i in 0..waypoints.len() {
        if waypoints[i].skipped {
            continue;
        }
        if i > 0 {
            let (left, right) = waypoints.split_at_mut(i);
            right[0].compute_leg_course(
                waypoints_of(i),
                Some(&left[i - 1]),
                waypoints_of(i - 1),
                radius_m,
            );
            // FG: `computeDynamicPosition(i)` right after the leg course, before
            // the *previous* waypoint's turn (which needs this position).
            compute_dynamic_position(&mut waypoints, plan, perf, i);
        }
        match next_valid(&waypoints, i as isize) {
            Some(next_index) => {
                let (left, right) = waypoints.split_at_mut(next_index);
                right[0].compute_leg_course(
                    waypoints_of(next_index),
                    Some(&left[i]),
                    waypoints_of(i),
                    radius_m,
                );
                if right[0].leg_course_valid {
                    let mut next_data = right[0].clone();
                    left[i].compute_turn(
                        radius_m,
                        constrain_leg_courses,
                        max_fly_by_turn_angle,
                        &mut next_data,
                    );
                    right[0].leg_course_true = next_data.leg_course_true;
                } else {
                    // FG: "next waypoint has indeterminate course. Let's create
                    // a sharp turn" (e.g. followed by ATC vectors)
                    let pos = left[i].pos.unwrap_or_default();
                    left[i].turn_entry_pos = pos;
                    left[i].turn_exit_pos = pos;
                }
            }
            None => {
                // final waypoint: fix up the turn positions
                let pos = waypoints[i].pos.unwrap_or_default();
                waypoints[i].turn_exit_pos = pos;
                waypoints[i].turn_entry_pos = pos;
            }
        }
        waypoints[i].path_distance_m = compute_distance_for_index(&waypoints, i);
    }

    let mut distance_along_m = Vec::with_capacity(waypoints.len());
    let mut total_m = 0.0;
    for w in &waypoints {
        total_m += w.path_distance_m;
        distance_along_m.push(total_m);
    }
    Path {
        waypoints,
        distance_along_m,
        total_m,
    }
}

fn next_valid(waypoints: &[WaypointPath], index: isize) -> Option<usize> {
    let mut i = index + 1;
    while i < waypoints.len() as isize {
        if !waypoints[i as usize].skipped {
            return Some(i as usize);
        }
        i += 1;
    }
    None
}

fn previous_valid(waypoints: &[WaypointPath], index: usize) -> Option<usize> {
    let mut i = index as isize - 1;
    while i >= 0 {
        if !waypoints[i as usize].skipped {
            return Some(i as usize);
        }
        i -= 1;
    }
    None
}

/// FG's `computeVNAVAltitudeFt`: the altitude a dynamic waypoint has.
///
/// Uses the distances computed **so far** (`waypoints[i].path_distance_m`), as
/// FG does: the geometry pass calls this while it is still building the path, and
/// the forward search of a descent can therefore see zeros for legs not yet
/// measured — FG's own behaviour, and the reason the altitude of a `hdgToAlt`
/// leg is an approximation when it is placed.
pub(crate) fn vnav_altitude_ft(
    waypoints: &[WaypointPath],
    plan: &FlightPlan,
    perf: &AircraftPerformance,
    index: usize,
) -> f64 {
    let Some(wpt) = plan.leg(index).map(|l| l.waypoint()) else {
        return 0.0;
    };
    let descending = wpt.flag(WPT_ARRIVAL) || (wpt.flag(WPT_APPROACH) && !wpt.flag(WPT_MISS));
    let distance_between = |from: usize, to: usize| -> f64 {
        waypoints
            .iter()
            .take(to + 1)
            .skip(from + 1)
            .map(|w| w.path_distance_m)
            .sum()
    };
    if descending {
        let Some(next) = find_next_known_altitude(plan, index) else {
            return 0.0;
        };
        let fixed = altitude_for_index(plan, next);
        perf.compute_previous_altitude(distance_between(index, next), fixed as i32) as f64
    } else {
        let Some(prev) = find_preceding_known_altitude(plan, index) else {
            return 0.0;
        };
        let fixed = altitude_for_index(plan, prev);
        perf.compute_next_altitude(distance_between(prev, index), fixed as i32) as f64
    }
}

fn find_preceding_known_altitude(plan: &FlightPlan, index: usize) -> Option<usize> {
    let wpt = plan.leg(index)?.waypoint();
    if wpt.altitude_restriction() == Restriction::At
        || matches!(wpt.kind, WaypointKind::Runway { .. })
    {
        return Some(index);
    }
    if index == 0 {
        log::warn!("findPreceedingKnownAltitude: no preceding altitude value found");
        return None;
    }
    find_preceding_known_altitude(plan, index - 1)
}

fn find_next_known_altitude(plan: &FlightPlan, index: usize) -> Option<usize> {
    let wpt = plan.leg(index)?.waypoint();
    if wpt.altitude_restriction() == Restriction::At
        || matches!(wpt.kind, WaypointKind::Runway { .. })
    {
        return Some(index);
    }
    if index + 1 >= plan.num_legs() {
        log::warn!("findNextKnownAltitude: no next altitude value found");
        return None;
    }
    find_next_known_altitude(plan, index + 1)
}

/// FG's `altitudeForIndex`: the restriction, or a runway's threshold.
fn altitude_for_index(plan: &FlightPlan, index: usize) -> f64 {
    let Some(wpt) = plan.leg(index).map(|l| l.waypoint()) else {
        return 0.0;
    };
    if wpt.altitude_restriction() != Restriction::None {
        return wpt.altitude_ft();
    }
    if matches!(wpt.kind, WaypointKind::Runway { .. }) {
        return wpt.elevation_ft();
    }
    log::warn!("altitudeForIndex: waypoint has no explicit altitude");
    0.0
}

/// FG's `computeDynamicPosition`: only `hdgToAlt` is computed — "fly this heading
/// until you reach this altitude", where the altitude comes from the VNAV profile
/// and the ground distance from `AircraftPerformance::distanceNmBetween`
/// (`routePath.cxx:643-666`).
fn compute_dynamic_position(
    waypoints: &mut [WaypointPath],
    plan: &FlightPlan,
    perf: &AircraftPerformance,
    index: usize,
) {
    let Some(wpt) = plan.leg(index).map(|l| l.waypoint()) else {
        return;
    };
    let WaypointKind::HeadingToAltitude {
        magnetic_heading_deg,
    } = wpt.kind
    else {
        return;
    };
    let Some(previous) = previous_valid(waypoints, index) else {
        log::warn!("couldn't compute position for dynamic waypoint: no preceding valid waypoint");
        return;
    };
    let start = waypoints[previous].turn_exit_pos;
    let vnav = vnav_altitude_ft(waypoints, plan, perf, index - 1) as i32;
    let distance_m =
        perf.distance_nm_between(vnav, wpt.altitude_ft() as i32) * crate::METRES_PER_NM;
    // FG adds the magnetic variation here; without a WMM the heading is used as
    // a true course (declared in `parse.rs`).
    let (lat, lon) = direct(start.lat, start.lon, magnetic_heading_deg, distance_m);
    waypoints[index].pos = Some(Geo::new(lat, lon));
}

/// FG's `computeDistanceForIndex`: the turn arcs are part of the leg.
fn compute_distance_for_index(waypoints: &[WaypointPath], index: usize) -> f64 {
    let w = &waypoints[index];
    if index == 0 || w.skipped || w.is_discontinuity() {
        return 0.0;
    }
    if w.ty == "via" {
        log::warn!("RoutePath::distanceForVia: a via should have been expanded");
        return 0.0;
    }
    let Some(prev) = previous_valid(waypoints, index) else {
        return 0.0;
    };
    let p = &waypoints[prev];
    let mut dist = distance_m(
        p.turn_exit_pos.lat,
        p.turn_exit_pos.lon,
        w.turn_entry_pos.lat,
        w.turn_entry_pos.lon,
    );
    dist += p.turn_path_distance_m;
    if !w.fly_over {
        dist += w.turn_path_distance_m;
    }
    dist
}
