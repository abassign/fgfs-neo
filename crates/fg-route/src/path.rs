//! # Mechanism: the route's path — leg course, leg length, VNAV altitude
//!
//! `RoutePath` is the object that turns a list of legs into a *path*: the course
//! of each leg, how long it is (turn arcs included, [`crate::turn`]), the
//! distance from the departure point, the position at an arbitrary distance, and
//! the **VNAV altitude** of a dynamic waypoint (`computeVNAVAltitudeFt`), which
//! is what makes a "descend to 5000 ft by ABESO" leg flyable.
//!
//! Contract:
//! - leg 0 has distance 0 and course 0 (FG's `computeDistanceForIndex` and the
//!   fact that no leg course is computed for index 0) — a plan's first waypoint
//!   is where the aircraft *is*, not a leg;
//! - a discontinuity has distance 0 and no course (the route stops there);
//! - a **dynamic** waypoint gets its altitude from the profile: climbing, the
//!   last known altitude behind it plus `computeNextAltitude` over the distance;
//!   descending (arrival/approach), the next known altitude ahead plus
//!   `computePreviousAltitude` — FG's rule, including the "a runway always has a
//!   known altitude (its threshold)" base case;
//! - an index out of range is `0`/`None`, never a panic: the route manager
//!   mirrors legs while the plan is being edited;
//! - the turn radius comes from the aircraft's profile at altitude 0, so a plan's
//!   lengths change with the performance data — exactly as in FG, where
//!   `RoutePath` builds its own `AircraftPerformance` from the tree.
//!
//! FG reference: `src/Navaids/routePath.cxx` (1 289 lines): `commonInit` and the
//! turn geometry are [`crate::turn`]; `computeDistanceForIndex`,
//! `trackForIndex`, `distanceBetweenIndices`, `positionForDistanceFrom` and
//! `computeVNAVAltitudeFt` are here.
//!
//! Verified by: `contract_route.rs::a_leg_measures_its_turn_arcs_like_flightgear`,
//! `contract_route.rs::the_vnav_altitude_comes_from_the_aircraft_profile`.

use crate::performance::AircraftPerformance;
use crate::plan::FlightPlan;
use crate::turn;
use crate::waypoint::Geo;

/// One leg's path data, as the plan caches it (`Leg::_courseDeg` & co.).
#[derive(Clone, Copy, Debug, Default)]
pub struct LegPath {
    /// Length of the leg, metres, turn arcs included (FG's `pathDistanceM`).
    pub distance_m: f64,
    /// True course of the leg, degrees (`legCourseTrue`); 0 when not valid.
    pub course_deg: f64,
    pub course_valid: bool,
    /// Distance from the first waypoint, metres (`distanceAlongRoute`).
    pub distance_along_m: f64,
}

/// The path of a plan, computed once per edit.
#[derive(Clone, Debug, Default)]
pub struct RoutePath {
    legs: Vec<LegPath>,
    total_m: f64,
    geometry: turn::Path,
}

impl RoutePath {
    /// The path of a plan, with the performance the plan carries (FG's
    /// `RoutePath` reads `/aircraft/performance/*` itself).
    pub fn new(plan: &FlightPlan) -> RoutePath {
        match plan.performance() {
            Some(perf) => RoutePath::with_performance(plan, perf),
            None => RoutePath::with_performance(plan, &AircraftPerformance::default()),
        }
    }

    /// The same, with an explicit profile (the route manager's, or a test's).
    pub fn with_performance(plan: &FlightPlan, perf: &AircraftPerformance) -> RoutePath {
        let geometry = turn::build(
            plan,
            perf,
            plan.follow_leg_track_to_fix(),
            plan.max_fly_by_turn_angle(),
        );
        let mut legs = Vec::with_capacity(geometry.len());
        for i in 0..geometry.len() {
            let distance_m = geometry.distance_for_index(i as isize);
            let course_deg = geometry.track_for_index(i as isize);
            legs.push(LegPath {
                distance_m,
                course_deg,
                course_valid: course_deg != 0.0
                    || geometry
                        .waypoints
                        .get(i)
                        .is_some_and(|w| w.leg_course_valid),
                distance_along_m: geometry.distance_along_m.get(i).copied().unwrap_or(0.0),
            });
        }
        RoutePath {
            legs,
            total_m: geometry.total_m,
            geometry,
        }
    }

    /// The turn geometry, for a map (`turn_entry_path`/`turn_exit_path`).
    pub fn geometry(&self) -> &turn::Path {
        &self.geometry
    }

    /// FG's `trackForIndex`.
    pub fn track_for_index(&self, index: isize) -> f64 {
        self.geometry.track_for_index(index)
    }

    /// FG's `distanceForIndex`, in **metres** (`pathDistanceM`).
    pub fn distance_for_index(&self, index: isize) -> f64 {
        self.geometry.distance_for_index(index)
    }

    /// FG's `distanceBetweenIndices`, metres.
    pub fn distance_between_indices(&self, from: isize, to: isize) -> f64 {
        self.geometry.distance_between_indices(from, to)
    }

    /// The position of a leg (FG's `positionForIndex`): the **path's** position,
    /// which is where a dynamic leg was placed — the waypoint itself has none
    /// (`HeadingToAltitude::position()` returns an invalid `SGGeod` in FG too).
    pub fn position_for_index(&self, _plan: &FlightPlan, index: isize) -> Option<Geo> {
        if index < 0 || index as usize >= self.legs.len() {
            return None;
        }
        self.geometry
            .waypoints
            .get(index as usize)
            .and_then(|w| w.pos)
    }

    /// FG's `positionForDistanceFrom`: a point at a distance from a leg, along
    /// the flown path.
    pub fn position_for_distance_from(
        &self,
        plan: &FlightPlan,
        index: isize,
        distance_m: f64,
    ) -> Option<Geo> {
        self.geometry
            .position_for_distance_from(index, distance_m)
            .or_else(|| self.position_for_index(plan, index))
    }

    /// `FlightPlan::pointAlongRoute`: `offset_nm` after (or before) a waypoint.
    pub fn point_along_route(
        &self,
        plan: &FlightPlan,
        index: isize,
        offset_nm: f64,
    ) -> Option<Geo> {
        let distance = self.distance_for_distance_from(index);
        self.position_for_distance_from(plan, index, distance + offset_nm * crate::METRES_PER_NM)
    }

    /// The distance from the route's start to the *end* of leg `index` — what
    /// `pointAlongRoute` offsets from (FG uses the next leg's distance for a
    /// forward offset, this leg's for a backward one).
    fn distance_for_distance_from(&self, index: isize) -> f64 {
        self.geometry
            .distance_along_m
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(0.0)
    }

    /// Total distance of the route, metres, missed-approach legs included (the
    /// plan's own total excludes them, FG's rule).
    pub fn total_m(&self) -> f64 {
        self.total_m
    }

    /// Cached per-leg data (the plan's `Leg::courseDeg`/`distanceNm`).
    pub fn legs(&self) -> &[LegPath] {
        &self.legs
    }

    /// FG's `computeVNAVAltitudeFt`: the altitude a dynamic waypoint has, from
    /// the profile and the nearest known altitude around it (the walk itself
    /// lives in [`crate::turn`], because the geometry pass needs it too: that is
    /// how FG places an `hdgToAlt` leg).
    pub fn vnav_altitude_ft(
        &self,
        plan: &FlightPlan,
        perf: &AircraftPerformance,
        index: usize,
    ) -> f64 {
        turn::vnav_altitude_ft(&self.geometry.waypoints, plan, perf, index)
    }
}
