//! The built-in GPS in LEG mode (LNAV): what it publishes and when it sequences.
//!
//! FG reference: `src/Instrumentation/gps.cxx` (`doSequence`, `getLegMagCourse`,
//! `updateRouteData`), `rnav_waypt_controller.cxx` (`LegCtl`'s overflight cone,
//! defaults 0.02 / 1.0 / 90°).

use std::sync::Arc;

use fg_navdata::{NavData, from_dat_text};
use fg_props::Tree;
use fg_route::performance::AircraftPerformance;
use fg_route::waypoint::Geo;
use fg_route::{FlightPlan, Gps, GpsConfig, GpsMode, RouteManager};

const FIX_DAT: &str = "I
600 fixture
47.000000 011.000000 ALPHA
47.000000 012.000000 BRAVO
47.000000 013.000000 CHARLIE
99
";

fn database() -> Arc<NavData> {
    Arc::new(from_dat_text(
        "I\n1000 f\n1 600 0 0 LOWW Wien\n100 45.00 1 0 0.25 1 1 0 11 47.00000000 11.00000000 0 0 3 0 0 0 29 47.01000000 11.02000000 0 0 3 0 0 0\n",
        None,
        Some(FIX_DAT),
        None,
    ))
}

/// A route heading east along 47° N: ALPHA → BRAVO → CHARLIE, one degree each.
fn manager() -> RouteManager {
    let nav = database();
    let mut plan = FlightPlan::new(Some(nav));
    for id in ["ALPHA", "BRAVO", "CHARLIE"] {
        let w = plan
            .waypoint_from_string(id, Some(Geo::new(47.0, 11.0)), false)
            .expect("fix");
        plan.insert_waypoint(-1, w);
    }
    plan.activate();
    let mut mgr = RouteManager::new(AircraftPerformance::from_icao_category('B'));
    mgr.set_plan(plan);
    mgr.activate();
    mgr
}

#[test]
fn the_leg_course_is_what_is_published() {
    let mut mgr = manager();
    let mut gps = Gps::new(GpsConfig::default());
    gps.follow_plan();
    // Three miles west of ALPHA, on the leg: the GPS publishes the *leg* course
    // (FG's `getLegMagCourse`), not a bearing recomputed from the aircraft.
    let here = Geo::new(47.0, 11.0 - 3.0 / 60.0 / 47.0f64.to_radians().cos());
    let fix = gps.update(&mut mgr, here, 0.0);
    assert!((fix.true_bearing_deg - 90.0).abs() < 0.5, "verso est: 090");
    // On the leg: no cross-track, CDI centred.
    assert!(
        fix.course_error_nm.abs() < 0.05,
        "xtrack {}",
        fix.course_error_nm
    );
    assert!(fix.cdi_deflection.abs() < 0.2, "cdi {}", fix.cdi_deflection);
    let leg_course = mgr.plan().unwrap().leg(0).unwrap().course_deg();
    assert!((fix.desired_course_deg - leg_course).abs() < 1e-9);

    let mut tree = Tree::new();
    gps.publish(&mut tree, &mgr, &fix);
    assert_eq!(
        tree.get_text("/instrumentation/gps/mode").as_deref(),
        Some("leg")
    );
    assert_eq!(
        tree.get_text("/instrumentation/gps/wp/wp[1]/id").as_deref(),
        Some("ALPHA")
    );
    assert!(
        (tree.get_number("/instrumentation/gps/wp/wp[1]/distance-nm", -1.0) - 3.0).abs() < 0.1,
        "distanza dal waypoint attivo"
    );
    assert!(
        tree.get_bool("/instrumentation/gps/wp/wp[1]/to-flag", false),
        "3 nm prima del waypoint: ancora «to»"
    );
}

#[test]
fn a_waypoint_is_passed_inside_the_overflight_cone() {
    let mut mgr = manager();
    let mut gps = Gps::new(GpsConfig::default());
    gps.follow_plan();
    // 2 nm before ALPHA (still outside the 1.02 nm arm distance): ahead.
    let near = Geo::new(47.0, 11.0 - 2.0 / 60.0 / 47.0f64.to_radians().cos());
    let fix = gps.update(&mut mgr, near, 0.0);
    assert!(fix.to_flag, "2 nm prima: ancora davanti");
    assert!(!fix.sequenced);

    // 0.5 nm before it: inside the arm distance, on course → still ahead.
    let arm = Geo::new(47.0, 11.0 - 0.5 / 60.0 / 47.0f64.to_radians().cos());
    let fix = gps.update(&mut mgr, arm, 0.0);
    assert!(fix.to_flag, "0.5 nm sull'allineamento: davanti");

    // Inside 0.02 nm: passed, and the plan advances to BRAVO.
    let over = Geo::new(47.0, 11.0 - 0.01 / 60.0 / 47.0f64.to_radians().cos());
    let fix = gps.update(&mut mgr, over, 0.0);
    assert!(!fix.to_flag, "dentro il cono: passato");
    assert!(fix.sequenced);
    assert_eq!(mgr.plan().unwrap().current_index(), 1, "lega successiva");
}

#[test]
fn sequencing_advances_the_leg_and_ends_the_plan() {
    let mut mgr = manager();
    let mut gps = Gps::new(GpsConfig::default());
    gps.follow_plan();
    // Fly the whole route: each waypoint is passed exactly on top of it.
    for (i, lon) in [11.0, 12.0, 13.0].into_iter().enumerate() {
        let here = Geo::new(47.0, lon);
        let fix = gps.update(&mut mgr, here, 0.0);
        assert!(fix.sequenced, "waypoint {i} passato");
        assert_eq!(
            mgr.plan().unwrap().current_index(),
            if i < 2 { i as i32 + 1 } else { -1 },
            "indice dopo il waypoint {i}"
        );
    }
    // End of the plan: FG finishes it and the GPS leaves LEG mode.
    assert_eq!(gps.mode, GpsMode::Off);
    let mut tree = Tree::new();
    let fix = gps.update(&mut mgr, Geo::new(47.0, 13.5), 0.0);
    gps.publish(&mut tree, &mgr, &fix);
    assert_eq!(
        tree.get_text("/instrumentation/gps/mode").as_deref(),
        Some("obs"),
        "fine rotta: non più in LEG"
    );
}

#[test]
fn a_waypoint_left_sideways_is_passed_when_the_cone_is_armed() {
    let mut mgr = manager();
    let mut gps = Gps::new(GpsConfig::default());
    gps.follow_plan();
    // 0.5 nm north of ALPHA: inside the arm distance, 90° off the leg course.
    let off = Geo::new(47.0 + 0.5 / 60.0, 11.0);
    let fix = gps.update(&mut mgr, off, 0.0);
    assert!(!fix.to_flag, "fuori dal cono: passato");
    assert!(fix.sequenced);
    assert_eq!(mgr.plan().unwrap().current_index(), 1);
}
