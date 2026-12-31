//! # Mechanism: one waypoint's turn (FG's `WayptData`)
//!
//! The geometry of a single turn: the entry/exit arcs, the fly-by/fly-over
//! decision, the compensation turn when the following course is constrained, and
//! the arc points a map draws. The pass that runs these over a whole plan is
//! [`crate::turn`].
//!
//! Contract (FG's, ported):
//! - `turn_entry_angle`/`turn_exit_angle` are signed degrees; a positive angle
//!   is a right-hand turn (`copysign(90, angle)` picks the center side);
//! - a fly-by splits the turn angle in half between the entry and the exit arc
//!   and puts both centers in the same place; a fly-over keeps the whole angle on
//!   the exit side and adds a compensation turn when the next course is fixed;
//! - the entry/exit positions are on the circle, not on the chord — that is why
//!   a leg is shorter than the two chords when a corner is cut;
//! - `point_along_exit_path`/`point_along_entry_path` answer "where am I N
//!   metres into this turn", which is what `pointAlongRoute` needs.
//!
//! FG reference: `src/Navaids/routePath.cxx` `WayptData` (lines 235-660) plus
//! `turnCenterOverflight`, `turnCenterFlyBy`, `turnCenterAndAngleFromExit`.
//!
//! Verified by: `contract_route.rs::a_fly_by_turn_is_flown_before_the_waypoint`,
//! `contract_route.rs::a_leg_measures_its_turn_arcs_like_flightgear`.

use fg_navdata::{bearing_deg, direct, distance_m};

use crate::waypoint::{Geo, WPT_DYNAMIC, WPT_OVERFLIGHT, Waypoint};

/// One waypoint's path data (FG's `WayptData`).
#[derive(Clone, Debug)]
pub struct WaypointPath {
    /// `Waypt::type()`: the string that drives most of the special cases.
    pub(crate) ty: String,
    ident: String,
    is_runway: bool,
    runway_heading_deg: f64,
    runway_end: Option<Geo>,
    pub(crate) fly_over: bool,
    dynamic: bool,
    pub pos: Option<Geo>,
    pub turn_entry_pos: Geo,
    pub turn_exit_pos: Geo,
    turn_entry_center: Geo,
    turn_exit_center: Geo,
    pub turn_entry_angle: f64,
    pub turn_exit_angle: f64,
    pub turn_radius: f64,
    pub leg_course_true: f64,
    pub path_distance_m: f64,
    pub turn_path_distance_m: f64,
    overflight_compensation_angle: f64,
    pub has_entry: bool,
    pub leg_course_valid: bool,
    pub skipped: bool,
}

impl WaypointPath {
    pub(crate) fn new(wpt: Option<&Waypoint>) -> WaypointPath {
        let kind = wpt.map(|w| w.kind.clone());
        let is_runway = matches!(kind, Some(crate::waypoint::WaypointKind::Runway { .. }));
        let runway_heading_deg = match &kind {
            Some(crate::waypoint::WaypointKind::Runway { heading_deg, .. }) => *heading_deg,
            _ => 0.0,
        };
        WaypointPath {
            ty: kind.map(|k| k.as_str().to_string()).unwrap_or_default(),
            ident: wpt.map(|w| w.ident.clone()).unwrap_or_default(),
            is_runway,
            runway_heading_deg,
            runway_end: wpt.and_then(|w| w.runway_end_geo()),
            fly_over: wpt.is_some_and(|w| w.flag(WPT_OVERFLIGHT)),
            dynamic: wpt.is_some_and(|w| w.flag(WPT_DYNAMIC)),
            pos: None,
            turn_entry_pos: Geo::default(),
            turn_exit_pos: Geo::default(),
            turn_entry_center: Geo::default(),
            turn_exit_center: Geo::default(),
            turn_entry_angle: 0.0,
            turn_exit_angle: 0.0,
            turn_radius: 0.0,
            leg_course_true: 0.0,
            path_distance_m: 0.0,
            turn_path_distance_m: 0.0,
            overflight_compensation_angle: 0.0,
            has_entry: false,
            leg_course_valid: false,
            skipped: false,
        }
    }

    pub(crate) fn is_discontinuity(&self) -> bool {
        self.ty == "discontinuity"
    }

    /// FG's `isCourseConstrained`.
    pub(crate) fn is_course_constrained(&self) -> bool {
        matches!(
            self.ty.as_str(),
            "hdgToAlt" | "radialIntercept" | "dmeIntercept"
        )
    }

    /// `initPass0`: static positions (`hdgToAlt` is dynamic: it gets its position
    /// from the VNAV profile, which this pass does not have — see the header).
    pub(crate) fn init_pass0(&mut self, wpt: Option<&Waypoint>) {
        let Some(wpt) = wpt else { return };
        if wpt.flag(WPT_DYNAMIC) {
            // "presumption is that we always overfly such a waypoint"; the
            // position comes later, from the VNAV profile
            // (`compute_dynamic_position` in `turn.rs`).
            if self.ty == "hdgToAlt" {
                self.fly_over = true;
            } else {
                log::warn!(
                    "RoutePath: dynamic leg type {} is not implemented, skipped",
                    self.ty
                );
                self.skipped = true;
            }
            return;
        }
        if self.is_discontinuity() {
            return;
        }
        self.pos = wpt.position();
    }

    /// `initPass1`: leg courses between two known positions, duplicate detection.
    pub(crate) fn init_pass1(
        &mut self,
        previous: Option<&WaypointPath>,
        previous_wpt: Option<&Waypoint>,
    ) {
        if self.ty == "via" {
            return; // a via never gets a leg course
        }
        let (Some(previous), Some(previous_wpt)) = (previous, previous_wpt) else {
            return;
        };
        if self.pos.is_none() || !previous.pos.is_some() || self.leg_course_valid {
            return;
        }
        let pos = self.pos.unwrap_or_default();
        let prev_pos = previous.pos.unwrap_or_default();
        // FG's duplicate check: `prevWP->matches(wpt)`.
        if previous_wpt.matches(&self.ident, Some(pos)) {
            self.skipped = true;
        }
        if previous.is_runway {
            let start = previous.runway_end.unwrap_or(prev_pos);
            self.leg_course_true = bearing_deg(start.lat, start.lon, pos.lat, pos.lon);
            self.leg_course_valid = true;
        } else if self.is_discontinuity() {
            // keep the path across a discontinuity sharp: no leg course
        } else if !self.is_runway {
            self.leg_course_true = bearing_deg(prev_pos.lat, prev_pos.lon, pos.lat, pos.lon);
            self.leg_course_valid = true;
        }
    }

    /// `computeLegCourse`.
    pub(crate) fn compute_leg_course(
        &mut self,
        wpt: Option<&Waypoint>,
        previous: Option<&WaypointPath>,
        previous_wpt: Option<&Waypoint>,
        radius_m: f64,
    ) {
        if self.leg_course_valid || self.ty == "via" || self.is_discontinuity() {
            return;
        }
        let (Some(previous), Some(wpt)) = (previous, wpt) else {
            log::warn!("RoutePath: asked to compute leg course, but previous is invalid");
            return;
        };
        let Some(prev_pos) = previous.pos else {
            log::warn!("RoutePath: asked to compute leg course, but previous is invalid");
            return;
        };
        if self.is_runway {
            self.fly_over = true;
            let threshold = wpt.position().unwrap_or_default();
            let info = turn_center_and_angle_from_exit(
                threshold,
                self.runway_heading_deg,
                radius_m,
                prev_pos,
            );
            if info.valid {
                self.leg_course_true = info.inbound_course_deg;
                self.turn_entry_angle = info.turn_angle_deg;
                self.turn_entry_center = info.turn_center;
                self.turn_radius = radius_m;
                self.has_entry = true;
                self.turn_entry_pos =
                    self.point_on_entry_turn_from_heading(info.inbound_course_deg);
            } else {
                self.leg_course_true =
                    bearing_deg(prev_pos.lat, prev_pos.lon, threshold.lat, threshold.lon);
            }
            self.leg_course_valid = true;
            return;
        }
        // the previous waypoint's *departure end* when it is a runway
        let start = match previous_wpt.and_then(|w| w.runway_end_geo()) {
            Some(end) => end,
            None => prev_pos,
        };
        if let Some(pos) = self.pos {
            self.leg_course_true = bearing_deg(start.lat, start.lon, pos.lat, pos.lon);
            self.leg_course_valid = true;
        } else if self.is_course_constrained() {
            if let Some(heading) = wpt.heading_radial_deg() {
                self.leg_course_true = heading; // see the header: no WMM yet
                self.leg_course_valid = true;
            }
        }
    }

    fn point_on_entry_turn_from_heading(&self, heading_deg: f64) -> Geo {
        let p = cpsign(90.0, self.turn_entry_angle);
        let (lat, lon) = direct(
            self.turn_entry_center.lat,
            self.turn_entry_center.lon,
            heading_deg - p,
            self.turn_radius,
        );
        Geo::new(lat, lon)
    }

    fn point_on_exit_turn_from_heading(&self, heading_deg: f64) -> Geo {
        let p = cpsign(90.0, self.turn_exit_angle);
        let (lat, lon) = direct(
            self.turn_exit_center.lat,
            self.turn_exit_center.lon,
            heading_deg - p,
            self.turn_radius,
        );
        Geo::new(lat, lon)
    }

    fn path_distance_for_turn_angle(radius_m: f64, angle_deg: f64) -> f64 {
        radius_m * angle_deg.abs().to_radians()
    }

    /// `computeTurn`: the turn at this waypoint, which may re-bend the next leg.
    pub(crate) fn compute_turn(
        &mut self,
        radius_m: f64,
        constrain_leg_course: bool,
        max_fly_by_turn_angle_deg: f64,
        next: &mut WaypointPath,
    ) {
        let pos = self.pos.unwrap_or_default();
        if self.leg_course_valid {
            self.turn_exit_angle = if self.is_runway {
                next.leg_course_true - self.runway_heading_deg
            } else {
                next.leg_course_true - self.leg_course_true
            };
        } else if self.is_runway {
            self.leg_course_valid = true;
            self.turn_exit_angle = next.leg_course_true - self.runway_heading_deg;
            self.leg_course_true = self.runway_heading_deg;
            self.fly_over = true;
        } else {
            // first leg, no course of its own: adopt the next one (sharp)
            self.leg_course_valid = true;
            self.leg_course_true = next.leg_course_true;
            self.turn_exit_angle = 0.0;
            self.turn_exit_pos = pos;
            self.fly_over = true;
            return;
        }

        self.turn_exit_angle = normalize_range(self.turn_exit_angle, -180.0, 180.0);
        self.turn_radius = radius_m;

        if !self.fly_over && self.turn_exit_angle.abs() > max_fly_by_turn_angle_deg {
            self.fly_over = true;
        }

        if self.fly_over {
            if self.is_runway {
                let end = self.runway_end.unwrap_or(pos);
                self.turn_exit_center = turn_center_overflight(
                    end,
                    self.runway_heading_deg,
                    self.turn_exit_angle,
                    self.turn_radius,
                );
            } else {
                self.turn_entry_pos = pos;
                self.turn_exit_center = turn_center_overflight(
                    pos,
                    self.leg_course_true,
                    self.turn_exit_angle,
                    self.turn_radius,
                );
            }
            self.turn_exit_pos = self.point_on_exit_turn_from_heading(next.leg_course_true);

            if next.dynamic {
                // no compensation needed: the next point is dynamic
                self.turn_path_distance_m = WaypointPath::path_distance_for_turn_angle(
                    self.turn_radius,
                    self.turn_exit_angle,
                );
                return;
            }
            let xtk = self.turn_radius * (1.0 - self.turn_exit_angle.to_radians().cos());
            if constrain_leg_course || next.is_course_constrained() {
                // Next course is constrained: swing back onto it with a
                // compensation turn.
                let ratio = ((self.turn_radius - xtk * 0.5) / self.turn_radius).clamp(-1.0, 1.0);
                let mut theta = ratio.acos().to_degrees();
                theta = cpsign(theta, self.turn_exit_angle);
                self.turn_exit_angle += theta;

                let p = cpsign(90.0, self.turn_exit_angle);
                let offset_angle = self.leg_course_true + self.turn_exit_angle - p;
                let (tc2_lat, tc2_lon) = direct(
                    self.turn_exit_center.lat,
                    self.turn_exit_center.lon,
                    offset_angle,
                    self.turn_radius * 2.0,
                );
                let (lat, lon) =
                    direct(tc2_lat, tc2_lon, next.leg_course_true + p, self.turn_radius);
                self.turn_exit_pos = Geo::new(lat, lon);
                self.overflight_compensation_angle = -theta;
                self.turn_path_distance_m = WaypointPath::path_distance_for_turn_angle(
                    self.turn_radius,
                    self.turn_exit_angle,
                ) + WaypointPath::path_distance_for_turn_angle(
                    self.turn_radius,
                    self.overflight_compensation_angle,
                );
            } else {
                // Next course can be adjusted: widen this turn and bend the next
                // leg to match.
                let dist_along_path =
                    self.turn_exit_angle.to_radians().abs().sin().min(1.0) * self.turn_radius;
                let next_pos = next.pos.unwrap_or_default();
                let next_leg_distance =
                    distance_m(pos.lat, pos.lon, next_pos.lat, next_pos.lon) - dist_along_path;
                let mut increase_angle = (xtk / next_leg_distance).atan().to_degrees();
                increase_angle = cpsign(increase_angle, self.turn_exit_angle);
                self.turn_exit_angle += increase_angle;
                self.turn_exit_pos = self
                    .point_on_exit_turn_from_heading(self.leg_course_true + self.turn_exit_angle);
                next.leg_course_true = bearing_deg(
                    self.turn_exit_pos.lat,
                    self.turn_exit_pos.lon,
                    next_pos.lat,
                    next_pos.lon,
                );
                self.turn_path_distance_m = WaypointPath::path_distance_for_turn_angle(
                    self.turn_radius,
                    self.turn_exit_angle,
                );
            }
        } else {
            self.has_entry = true;
            self.turn_entry_center = turn_center_fly_by(
                pos,
                self.leg_course_true,
                self.turn_exit_angle,
                self.turn_radius,
            );
            self.turn_exit_angle *= 0.5;
            self.turn_entry_angle = self.turn_exit_angle;
            self.turn_exit_center = self.turn_entry_center;
            self.turn_entry_pos = self.point_on_entry_turn_from_heading(self.leg_course_true);
            self.turn_exit_pos = self.point_on_exit_turn_from_heading(next.leg_course_true);
            self.turn_path_distance_m =
                WaypointPath::path_distance_for_turn_angle(self.turn_radius, self.turn_entry_angle);
        }
    }

    /// `turnEntryPath`: the points of the entry arc (~3° steps).
    pub fn turn_entry_path(&self, out: &mut Vec<Geo>) {
        if !self.has_entry || self.turn_entry_angle.abs() < 0.5 {
            out.push(self.pos.unwrap_or(self.turn_entry_pos));
            return;
        }
        let steps = (self.turn_entry_angle.abs() / 3.0).round().max(1.0) as i32;
        let step = self.turn_entry_angle / steps as f64;
        let mut h = self.leg_course_true;
        for _ in 0..steps {
            out.push(self.point_on_entry_turn_from_heading(h));
            h += step;
        }
    }

    /// `turnExitPath`: the points of the exit arc, then the compensation turn.
    pub fn turn_exit_path(&self, out: &mut Vec<Geo>) {
        if self.turn_exit_angle.abs() < 0.5 {
            out.push(self.turn_exit_pos);
            return;
        }
        let steps = (self.turn_exit_angle.abs() / 3.0).round().max(1.0) as i32;
        let mut step = self.turn_exit_angle / steps as f64;
        let mut h = self.leg_course_true
            + if self.fly_over {
                0.0
            } else {
                self.turn_entry_angle
            };
        if self.is_runway {
            h = self.runway_heading_deg;
        }
        for _ in 0..steps {
            out.push(self.point_on_exit_turn_from_heading(h));
            h += step;
        }
        // FG's compensation walk: advance a chord, then turn by the step.
        if self.fly_over && self.overflight_compensation_angle != 0.0 {
            let steps = (self.overflight_compensation_angle.abs() / 3.0)
                .round()
                .max(1.0) as i32;
            step = self.overflight_compensation_angle / steps as f64;
            let step_dist = (step.abs() / 360.0) * std::f64::consts::TAU * self.turn_radius;
            let mut p = *out.last().unwrap_or(&self.turn_exit_pos);
            for _ in 0..steps {
                h += step;
                let (lat, lon) = direct(p.lat, p.lon, h, step_dist);
                p = Geo::new(lat, lon);
                out.push(p);
            }
        }
    }

    pub(crate) fn point_along_exit_path(&self, distance_m: f64) -> Geo {
        let basic =
            WaypointPath::path_distance_for_turn_angle(self.turn_radius, self.turn_exit_angle);
        if distance_m > basic {
            let p = cpsign(90.0, self.turn_exit_angle);
            let theta = ((distance_m - basic) / self.turn_radius).to_degrees();
            let (tc2_lat, tc2_lon) = direct(
                self.turn_exit_center.lat,
                self.turn_exit_center.lon,
                self.leg_course_true + self.turn_exit_angle - p,
                self.turn_radius * 2.0,
            );
            let theta = cpsign(theta, self.overflight_compensation_angle);
            let (lat, lon) = direct(
                tc2_lat,
                tc2_lon,
                self.leg_course_true + self.turn_exit_angle + theta + p,
                self.turn_radius,
            );
            return Geo::new(lat, lon);
        }
        let mut theta = (distance_m / self.turn_radius).to_degrees();
        theta = cpsign(theta, self.turn_exit_angle);
        let inbound = self.leg_course_true
            + if self.fly_over {
                0.0
            } else {
                self.turn_exit_angle
            };
        self.point_on_exit_turn_from_heading(inbound + theta)
    }

    pub(crate) fn point_along_entry_path(&self, distance_m: f64) -> Geo {
        let mut theta = (distance_m / self.turn_radius).to_degrees();
        theta = cpsign(theta, self.turn_entry_angle);
        self.point_on_entry_turn_from_heading(self.leg_course_true + theta)
    }
}

/// FG's `turnCenterOverflight`.
fn turn_center_overflight(pt: Geo, in_heading_deg: f64, turn_angle_deg: f64, radius_m: f64) -> Geo {
    let p = cpsign(90.0, turn_angle_deg);
    let (lat, lon) = direct(pt.lat, pt.lon, in_heading_deg + p, radius_m);
    Geo::new(lat, lon)
}

/// FG's `turnCenterFlyBy`: the center sits on the bisector, `radius / cos(half)`.
fn turn_center_fly_by(pt: Geo, in_heading_deg: f64, turn_angle_deg: f64, radius_m: f64) -> Geo {
    let half_angle = turn_angle_deg * 0.5;
    let offset = radius_m / half_angle.to_radians().cos();
    let p = cpsign(90.0, turn_angle_deg);
    let (lat, lon) = direct(pt.lat, pt.lon, in_heading_deg + half_angle + p, offset);
    Geo::new(lat, lon)
}

struct TurnInfo {
    turn_center: Geo,
    inbound_course_deg: f64,
    turn_angle_deg: f64,
    valid: bool,
}

/// FG's `turnCenterAndAngleFromExit`: the entry turn that ends on a known exit
/// position and heading (a runway: the threshold and its heading are given, the
/// approach path is not).
fn turn_center_and_angle_from_exit(
    pt: Geo,
    out_heading_deg: f64,
    radius_m: f64,
    origin: Geo,
) -> TurnInfo {
    let bearing_to_exit = bearing_deg(origin.lat, origin.lon, pt.lat, pt.lon);
    let turn_angle = normalize_range(out_heading_deg - bearing_to_exit, -180.0, 180.0);
    let p = cpsign(90.0, turn_angle);
    let (center_lat, center_lon) = direct(pt.lat, pt.lon, out_heading_deg + p, radius_m);
    let mut r = TurnInfo {
        turn_center: Geo::new(center_lat, center_lon),
        inbound_course_deg: 0.0,
        turn_angle_deg: 0.0,
        valid: false,
    };
    let distance_to_center = distance_m(origin.lat, origin.lon, center_lat, center_lon);
    if distance_to_center < radius_m {
        log::warn!("turnCenterAndAngleFromExit: origin point too close to turn center");
        return r;
    }
    let course_to_center = bearing_deg(origin.lat, origin.lon, center_lat, center_lon);
    let mut theta = (radius_m / distance_to_center).asin().to_degrees();
    theta = -cpsign(theta, turn_angle);
    r.inbound_course_deg = normalize_range(course_to_center + theta, 0.0, 360.0);
    r.turn_angle_deg = out_heading_deg - r.inbound_course_deg;
    if r.turn_angle_deg > 0.0 {
        if turn_angle < 0.0 {
            r.turn_angle_deg -= 360.0;
        }
    } else if turn_angle > 0.0 {
        r.turn_angle_deg += 360.0;
    }
    r.valid = true;
    r
}

/// `copysign` on magnitudes (`f64::copysign` needs the sign of zero right, which
/// is what FG's `copysign(90, angle)` relies on).
fn cpsign(magnitude: f64, sign: f64) -> f64 {
    magnitude.abs().copysign(sign)
}

/// FG's `SG_NORMALIZE_RANGE`.
fn normalize_range(value: f64, min: f64, max: f64) -> f64 {
    let mut v = value;
    let span = max - min;
    while v >= max {
        v -= span;
    }
    while v < min {
        v += span;
    }
    v
}
