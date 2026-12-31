//! # Mechanism: the built-in GPS in LEG mode (LNAV)
//!
//! `GPS` is the instrumentation that turns a flight plan into something an
//! autopilot can follow: it tracks the active leg, publishes the numbers
//! (`/instrumentation/gps/wp/wp[1]/*`, `desired-course-deg`), and **sequences**
//! the plan — advances the current leg when the waypoint has been passed
//! (`src/Instrumentation/gps.cxx` 399-700, `rnav_waypt_controller.cxx` `LegCtl`).
//!
//! Contract (FG's, mode LEG only):
//! - the published course is the **leg course** (`getLegMagCourse` =
//!   `currentLeg()->courseDeg()`), not a bearing re-computed from the aircraft:
//!   that is what a CDI shows and what the autopilot's course loop holds;
//! - the waypoint has been passed per the **overflight cone** of `LegCtl`:
//!   inside `over-flight-distance-nm` (0.02) → passed; inside
//!   `over-flight-arm-distance-nm` (1.0) with a course deviation larger than
//!   `over-flight-arm-angle-deg` (90°) → passed; otherwise still ahead. The three
//!   are FG's defaults, the same properties (`/instrumentation/gps/config/*`);
//! - **sequencing** is FG's built-in one (`doSequence`): `currentIndex + 1`, and
//!   at the last leg the plan ends (`FlightPlan::finish`, GPS leaves LEG mode);
//! - a dynamic leg has no waypoint position of its own: the GPS reads the
//!   **path's** position (that is where `computeDynamicPosition` put it), so a
//!   `hdgToAlt` leg can be tracked like any other.
//!
//! FG reference: `gps.cxx` (`updateCurrentWpNode`, `wp1Changed`, `doSequence`,
//! `updateRouteData`), `rnav_waypt_controller.cxx` (`LegCtl::update`'s cone,
//! `overflightDistanceM`/`ArmDistanceM`/`ArmAngleDeg`).
//!
//! Verified by: `tests/gps.rs::{the_leg_course_is_what_is_published,
//! a_waypoint_is_passed_inside_the_overflight_cone,
//! sequencing_advances_the_leg_and_ends_the_plan}`.
//!
//! Not supported: OBS and Direct-To modes (`selectOBSMode`, `directTo` and their
//! controllers), the fly-by turn controller's cross-track guidance (only the
//! sequencing part of the cone is ported), the CDI deflection properties, and
//! the GPS's own search/definition screens.

use fg_props::{PropValue, Tree};

use crate::manager::RouteManager;
use crate::names;
use crate::waypoint::Geo;

/// FG's `GPS::Config` defaults for the overflight cone (`gps.cxx:64-66`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpsConfig {
    /// `cdi-max-deflection-nm`: the CDI's full scale, in nm. FG's default is
    /// `3.0`, i.e. **linear** deflection (`cdiDeflectionIsAngular` is
    /// `maxDeflectionNm <= 0`).
    pub cdi_max_deflection_nm: f64,
    /// `over-flight-distance-nm`: inside this, the waypoint is passed.
    pub over_flight_nm: f64,
    /// `over-flight-arm-distance-nm`: inside this, the cone is armed.
    pub over_flight_arm_nm: f64,
    /// `over-flight-arm-angle-deg`: a course deviation larger than this, while
    /// armed, means the aircraft is leaving the cone (passed).
    pub over_flight_arm_deg: f64,
}

impl Default for GpsConfig {
    fn default() -> Self {
        GpsConfig {
            cdi_max_deflection_nm: 3.0,
            over_flight_nm: 0.02,
            over_flight_arm_nm: 1.0,
            over_flight_arm_deg: 90.0,
        }
    }
}

/// What the GPS is doing (`/instrumentation/gps/mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpsMode {
    /// No active leg (FG's `selectOBSMode` after the end of a plan; OBS itself is
    /// not implemented, so the mode is simply not LEG).
    #[default]
    Off,
    Leg,
}

impl GpsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            GpsMode::Off => "obs",
            GpsMode::Leg => "leg",
        }
    }
}

/// One update's worth of guidance (`updateRouteData`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fix {
    /// Where the active waypoint is (the path's position).
    pub target: Option<Geo>,
    pub distance_nm: f64,
    pub true_bearing_deg: f64,
    /// `bearing-mag-deg`: the same, less the magnetic variation.
    pub mag_bearing_deg: f64,
    pub desired_course_deg: f64,
    /// `course-deviation-deg`: bearing to the fix minus its desired track.
    pub course_deviation_deg: f64,
    /// `course-error-nm`: the cross-track error (positive right of track).
    pub course_error_nm: f64,
    /// `cdi-deflection`, in navradio units (-10 … +10).
    pub cdi_deflection: f64,
    /// The magnetic variation used for the magnetic variants.
    pub magvar_deg: f64,
    /// Still ahead of the aircraft (`wp/wp[1]/to-flag`).
    pub to_flag: bool,
    /// The cone says the waypoint is passed: the plan advanced.
    pub sequenced: bool,
}

/// The GPS: a mode and the cone's parameters. All the state is the plan's.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gps {
    pub mode: GpsMode,
    pub config: GpsConfig,
}

impl Gps {
    pub fn new(config: GpsConfig) -> Gps {
        Gps {
            mode: GpsMode::Off,
            config,
        }
    }

    /// Follow the plan: called when the route manager publishes a new active leg
    /// (`GPS::currentWaypointChanged`).
    pub fn follow_plan(&mut self) {
        self.mode = GpsMode::Leg;
    }

    /// `GPS::update` + `doSequence`: one frame of LEG-mode guidance.
    ///
    /// The manager owns the plan *and* its cached path, so a dynamic leg is
    /// tracked where the geometry pass placed it (`RouteManager::position_of`).
    pub fn update(&mut self, mgr: &mut RouteManager, here: Geo, magvar_deg: f64) -> Fix {
        if self.mode != GpsMode::Leg {
            return Fix::default();
        }
        let Some(index) = mgr.plan().map(|p| p.current_index()).filter(|i| *i >= 0) else {
            return Fix::default();
        };
        let index = index as usize;
        let Some(target) = mgr.position_of(index) else {
            return Fix::default();
        };
        // The "waypoint origin": the previous leg, or the aircraft itself when
        // the first leg is active (`GPS::_wp0_position`).
        let origin = if index > 0 {
            mgr.position_of(index - 1).unwrap_or(here)
        } else {
            here
        };
        let distance_nm = fg_navdata::distance_nm(here.lat, here.lon, target.lat, target.lon);
        let course_to_target = fg_navdata::bearing_deg(here.lat, here.lon, target.lat, target.lon);

        // FG publishes the **leg** course (`getLegMagCourse`); when the leg has
        // none (first leg, discontinuity), the course origin→fix is the truth.
        let Some(plan) = mgr.plan() else {
            return Fix::default();
        };
        let desired = plan
            .leg(index)
            .map(|l| l.course_deg())
            .filter(|c| *c != 0.0)
            .unwrap_or_else(|| {
                fg_navdata::bearing_deg(origin.lat, origin.lon, target.lat, target.lon)
            });
        let course_dev = normalize_range(course_to_target - desired, -180.0, 180.0);

        // FG's `LegCtl` cone (`rnav_waypt_controller.cxx` line 475).
        let inside = distance_nm < self.config.over_flight_nm;
        let armed = distance_nm < self.config.over_flight_arm_nm + self.config.over_flight_nm;
        let leaving = course_dev.abs() > self.config.over_flight_arm_deg;
        let to_flag = !(inside || (armed && leaving));
        // Cross-track: the perpendicular offset from the leg, which is what the
        // CDI shows. FG's `LegCtl` gets it from the turn-center geometry; the
        // distance times the sine of the course deviation is the same quantity
        // and needs no abeam point.
        let course_error_nm = distance_nm * course_dev.to_radians().sin();
        // `getCDIDeflection`: FG's default is the **linear** mode
        // (`cdi-max-deflection-nm` 3.0), rescaled to navradio's -10 … +10.
        let cdi_deflection = if self.config.cdi_max_deflection_nm > 0.0 {
            (course_error_nm / self.config.cdi_max_deflection_nm).clamp(-1.0, 1.0) * 10.0
        } else {
            course_dev.clamp(-10.0, 10.0)
        };
        let mut fix = Fix {
            target: Some(target),
            distance_nm,
            true_bearing_deg: course_to_target,
            mag_bearing_deg: course_to_target - magvar_deg,
            desired_course_deg: desired,
            course_deviation_deg: course_dev,
            course_error_nm,
            cdi_deflection,
            magvar_deg,
            to_flag,
            sequenced: false,
        };
        if !to_flag {
            // `GPS::doSequence`, built-in sequencing: the next leg, or the end of
            // the plan (`FlightPlan::finish`, then GPS leaves LEG mode).
            let plan = mgr.plan_mut().expect("a plan with a current leg");
            let next = index as i32 + 1;
            if next >= plan.num_legs() as i32 {
                plan.finish();
                self.mode = GpsMode::Off;
            } else {
                let _ = plan.set_current_index(next);
            }
            fix.sequenced = true;
        }
        fix
    }

    /// Publish the GPS subtree, FG's own names
    /// (`/instrumentation/gps/{mode,desired-course-deg,wp/wp[1]/*}`).
    pub fn publish(&self, tree: &mut Tree, mgr: &RouteManager, fix: &Fix) {
        tree.set(
            &format!("{}/mode", names::GPS),
            PropValue::String(self.mode.as_str().into()),
        );
        if self.mode != GpsMode::Leg {
            return;
        }
        tree.set(
            &format!("{}/desired-course-deg", names::GPS),
            PropValue::Float(fix.desired_course_deg),
        );
        let base = format!("{}/wp/wp[1]", names::GPS);
        if let Some(leg) = mgr.plan().and_then(|p| p.current_leg()) {
            tree.set(
                &format!("{base}/id"),
                PropValue::String(leg.waypoint().ident.clone().into()),
            );
        }
        if let Some(target) = fix.target {
            tree.set(
                &format!("{base}/latitude-deg"),
                PropValue::Float(target.lat),
            );
            tree.set(
                &format!("{base}/longitude-deg"),
                PropValue::Float(target.lon),
            );
        }
        tree.set(
            &format!("{base}/distance-nm"),
            PropValue::Float(fix.distance_nm),
        );
        // FG's names, from `GPS::bind`: `bearing-true-deg`/`bearing-mag-deg`,
        // `course-deviation-deg`, `course-error-nm`.
        tree.set(
            &format!("{base}/bearing-true-deg"),
            PropValue::Float(fix.true_bearing_deg),
        );
        tree.set(
            &format!("{base}/bearing-mag-deg"),
            PropValue::Float(fix.mag_bearing_deg),
        );
        tree.set(
            &format!("{base}/course-deviation-deg"),
            PropValue::Float(fix.course_deviation_deg),
        );
        tree.set(
            &format!("{base}/course-error-nm"),
            PropValue::Float(fix.course_error_nm),
        );
        tree.set(
            &format!("{}/cdi-deflection", names::GPS),
            PropValue::Float(fix.cdi_deflection),
        );
        // The leg's own trio (`wp/wp[1]`'s siblings under `wp`).
        tree.set(
            &format!("{}/wp/leg-distance-nm", names::GPS),
            PropValue::Float(fix.distance_nm),
        );
        tree.set(
            &format!("{}/wp/leg-true-course-deg", names::GPS),
            PropValue::Float(fix.desired_course_deg),
        );
        tree.set(
            &format!("{}/wp/leg-mag-course-deg", names::GPS),
            PropValue::Float(fix.desired_course_deg - fix.magvar_deg),
        );
        tree.set(&format!("{base}/to-flag"), PropValue::Bool(fix.to_flag));
        tree.set(&format!("{base}/from-flag"), PropValue::Bool(!fix.to_flag));
        tree.set(
            &format!("{}/rnav-controller-status", names::GPS),
            PropValue::String(if fix.to_flag { "to" } else { "from" }.into()),
        );
    }
}

/// `SG_NORMALIZE_RANGE`.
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
