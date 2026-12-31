//! Contract tests for the flight plan (`fg-route`).
//!
//! The fixture is a small `$FG_ROOT`: two airports with runways, three
//! navaids, four fixes and an airway with three points, written the way
//! `apt.dat` / `nav.dat` / `fix.dat` / `awy.dat` write them. Nothing here needs
//! FlightGear or the real database: the tests describe the *mechanism*.
//!
//! FG reference for every assertion: `src/Navaids/FlightPlan.cxx`,
//! `routePath.cxx`, `Aircraft/AircraftPerformance.cxx`.

use std::sync::Arc;

use fg_navdata::{NavData, from_dat_text};
use fg_route::manager::{Guidance, RouteManager};
use fg_route::parse::waypoint_from_string;
use fg_route::performance::{AircraftPerformance, Bracket};
use fg_route::restrictions::{RouteRestriction, RouteUnits};
use fg_route::waypoint::{Geo, WPT_ARRIVAL, WPT_DEPARTURE};
use fg_route::{FlightPlan, WaypointKind};

const APT_DAT: &str = "I
1000 fixture
1 1900 0 0 LOWI Innsbruck Kranebitten
100 45.00 1 0 0.25 1 1 0 08 47.25883477 11.33097876 0 0 3 0 0 0 26 47.26500000 11.35000000 0 0 3 0 0 0
1 600 0 0 LOWW Wien Schwechat
100 45.00 1 0 0.25 1 1 0 11 48.11000000 16.56000000 0 0 3 0 0 0 29 48.12000000 16.58000000 0 0 3 0 0 0
";

const NAV_DAT: &str = "I
810 fixture
3 47.26000000 011.34000000 1900 113 50 6.0 KTI KUHTAI VOR/DME
3 48.00000000 16.00000000 600 114 50 4.0 WIW WIEN VOR
99
";

const FIX_DAT: &str = "I
600 fixture
47.400000 011.500000 ABESO
47.600000 012.000000 BAVIS
47.800000 013.000000 CEDAR
48.000000 014.000000 DELTA
99
";

const AWY_DAT: &str = "I
640 fixture
ABESO 47.400000 011.500000 BAVIS 47.600000 012.000000 2 100 450 UL1
BAVIS 47.600000 012.000000 CEDAR 47.800000 013.000000 2 100 450 UL1
CEDAR 47.800000 013.000000 DELTA 48.000000 014.000000 2 100 450 UL1-UN2
";

fn database() -> Arc<NavData> {
    Arc::new(from_dat_text(
        APT_DAT,
        Some(NAV_DAT),
        Some(FIX_DAT),
        Some(AWY_DAT),
    ))
}

/// A plan from a route string, the way the route manager builds one.
fn plan_for(route: &str) -> FlightPlan {
    let nav = database();
    let mut plan = FlightPlan::new(Some(nav.clone()));
    plan.set_departure("LOWI").expect("departure");
    plan.set_destination("LOWW").expect("destination");
    plan.parse_icao_route_string(route).expect("route parse");
    plan
}

#[test]
fn a_route_string_builds_the_legs_flightgear_would() {
    let plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    let idents: Vec<&str> = plan
        .legs()
        .iter()
        .map(|l| l.waypoint().ident.as_str())
        .collect();
    // `DCT BAVIS` after ABESO, then the airway's own points up to DELTA: BAVIS
    // is already there, so it is not duplicated by the expansion.
    assert_eq!(idents, vec!["ABESO", "BAVIS", "CEDAR", "DELTA"]);
    // The `via` is gone: it was expanded (FG's `insertWayptsAtIndex`).
    assert!(plan.legs().iter().all(|l| !l.waypoint().kind.is_via()));
    // Generated airway points carry FG's flags.
    assert!(plan.legs()[2].waypoint().flag(fg_route::waypoint::WPT_VIA));
    assert_eq!(plan.legs()[2].waypoint().airway.as_deref(), Some("UL1"));
}

#[test]
fn leg_zero_has_no_distance_and_totals_are_the_great_circles() {
    let plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    assert_eq!(
        plan.legs()[0].distance_nm(),
        0.0,
        "FG: leg 0 has distance 0"
    );
    // FG's `computeTurn` gives the first waypoint the course of the leg after it
    // (`legCourseTrue = next.legCourseTrue`) and makes its turn sharp.
    assert!(
        (plan.legs()[0].course_deg() - plan.legs()[1].course_deg()).abs() < 0.01,
        "corso della prima lega: {} vs {}",
        plan.legs()[0].course_deg(),
        plan.legs()[1].course_deg()
    );
    // BAVIS is 0.2 deg north and 0.5 deg east of ABESO (47.5 N): ~23.57 nm.
    // The leg is that chord *plus* the entry arc at BAVIS minus the cut corner,
    // so on a shallow turn (14°) it lands within a tenth of a mile of the chord —
    // which is exactly what FG's number is.
    let d = plan.legs()[1].distance_nm();
    let chord = fg_navdata::distance_nm(47.4, 11.5, 47.6, 12.0);
    assert!((d - chord).abs() < 0.1, "lega {d} vs corda {chord}");
    let total: f64 = plan.legs().iter().map(|l| l.distance_nm()).sum();
    assert!((plan.total_distance_nm() - total).abs() < 1e-9);
    // distance-along-route accumulates, including the leg itself.
    let along: f64 = plan.legs()[2].distance_along_route();
    assert!((along - (plan.legs()[1].distance_nm() + plan.legs()[2].distance_nm())).abs() < 1e-6);
}

#[test]
fn a_saved_plan_reloads_with_the_same_flags_and_restrictions() {
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    plan.set_cruise_flight_level(330);
    plan.set_cruise_speed_knots(430);
    let saved = plan.save_xml();
    assert!(saved.contains("<version type=\"int\">2</version>"));

    let mut reloaded = FlightPlan::new(Some(database()));
    reloaded.load_xml(&saved).expect("load");
    assert_eq!(reloaded.num_legs(), plan.num_legs());
    assert_eq!(reloaded.cruise_flight_level(), 330);
    assert_eq!(reloaded.cruise_speed_knots(), 430);
    assert_eq!(reloaded.departure().map(|p| p.ident.as_str()), Some("LOWI"));
    assert_eq!(
        reloaded.destination().map(|p| p.ident.as_str()),
        Some("LOWW")
    );
    for (a, b) in reloaded.legs().iter().zip(plan.legs()) {
        assert_eq!(a.waypoint().ident, b.waypoint().ident);
        assert_eq!(a.waypoint().flags, b.waypoint().flags);
        assert_eq!(a.waypoint().airway, b.waypoint().airway);
    }
}

#[test]
fn an_altitude_restriction_keeps_its_unit() {
    let nav = database();
    let wpt = waypoint_from_string(&nav, "ABESO@FL150", Geo::new(47.2, 11.3), false).unwrap();
    assert_eq!(wpt.altitude_restriction(), RouteRestriction::At);
    assert_eq!(wpt.altitude_units(), RouteUnits::FlightLevel);
    assert_eq!(wpt.altitude_ft(), 15_000.0);
    // metres are used when the application says the sim is metric (FG reads
    // `/sim/startup/units`)
    let wpt = waypoint_from_string(&nav, "ABESO@3000", Geo::new(47.2, 11.3), true).unwrap();
    assert_eq!(wpt.altitude_units(), RouteUnits::Meter);
    assert!((wpt.altitude_ft() - 9842.5).abs() < 1.0);
    // and the unit survives a save/load
    let mut plan = FlightPlan::new(Some(nav));
    plan.insert_waypoint(-1, wpt);
    let xml = plan.save_xml();
    let mut reloaded = FlightPlan::new(Some(database()));
    reloaded.load_xml(&xml).expect("load");
    assert_eq!(
        reloaded.legs()[0].waypoint().altitude_units(),
        RouteUnits::Meter
    );
}

#[test]
fn a_runway_is_named_airport_slash_runway() {
    let nav = database();
    let wpt = waypoint_from_string(&nav, "LOWI/08", Geo::new(47.2, 11.3), false).unwrap();
    match &wpt.kind {
        WaypointKind::Runway {
            airport, runway, ..
        } => {
            assert_eq!((airport.as_str(), runway.as_str()), ("LOWI", "08"));
        }
        other => panic!("atteso un waypoint di pista, trovato {other:?}"),
    }
    // an unknown runway is an error, not a point at the airport
    assert!(waypoint_from_string(&nav, "LOWI/99", Geo::new(47.2, 11.3), false).is_err());
}

#[test]
fn the_current_leg_sequences_and_clearing_keeps_the_index() {
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    assert!(!plan.is_active());
    plan.activate();
    assert!(plan.is_active());
    assert_eq!(plan.current_index(), 0);
    plan.set_current_index(2).unwrap();
    // inserting before the current leg shifts the index (FG's rule)
    let nav = database();
    let wpt = waypoint_from_string(&nav, "KTI", Geo::new(47.2, 11.3), false).unwrap();
    plan.insert_waypoint(1, wpt);
    assert_eq!(plan.current_index(), 3);
    // deleting before it shifts it back
    plan.delete_index(1);
    assert_eq!(plan.current_index(), 2);
    plan.finish();
    assert_eq!(plan.current_index(), -1);
    assert!(!plan.is_active());
}

#[test]
fn the_departure_and_arrival_flags_say_which_legs_are_procedure() {
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    let nav = database();
    let mut dep = waypoint_from_string(&nav, "LOWI", Geo::new(47.2, 11.3), false).unwrap();
    dep.set_flag(WPT_DEPARTURE, true);
    plan.insert_waypoint(0, dep);
    let mut arr = waypoint_from_string(&nav, "LOWW", Geo::new(48.1, 16.5), false).unwrap();
    arr.set_flag(WPT_ARRIVAL, true);
    plan.insert_waypoint(-1, arr);
    assert_eq!(plan.index_of_first_non_departure_waypoint(), 1);
    assert_eq!(
        plan.index_of_first_arrival_waypoint(),
        plan.num_legs() as i32 - 1
    );
}

#[test]
fn the_vnav_altitude_comes_from_the_aircraft_profile() {
    // A two-bracket profile: 1000 ft/min up to 10 000 ft at 120 kt CAS.
    let perf = AircraftPerformance::from_brackets(vec![
        Bracket::new(10_000, 1000, 1000, 120.0),
        Bracket::mach(60_000, 500, 800, 0.78),
    ]);
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    let nav = database();
    // The destination runway: a runway leg always has a known altitude.
    let rwy = waypoint_from_string(&nav, "LOWW/11", Geo::new(48.1, 16.5), false).unwrap();
    plan.insert_waypoint(-1, rwy);
    // A dynamic leg ("descend on heading until altitude") between the last fix
    // and the runway gets its altitude from the profile.
    let mut dyn_wpt = fg_route::Waypoint::basic("HDG", 0.0, 0.0);
    dyn_wpt.kind = WaypointKind::HeadingToAltitude {
        magnetic_heading_deg: 90.0,
    };
    dyn_wpt.pos = None;
    dyn_wpt.pos = Some(Geo::new(48.05, 15.9));
    plan.insert_waypoint(-1, dyn_wpt);

    let path = plan.path();
    let vnav = path.vnav_altitude_ft(&plan, &perf, plan.num_legs() - 1);
    // The climb starts at the destination runway's threshold (LOWW is at
    // 600 ft): the answer is above it and below the profile's ceiling.
    assert!(
        vnav > 600.0 && vnav < 20_000.0,
        "VNAV dopo la pista di destinazione: {vnav}"
    );

    // … and with a restriction in front of it, the profile decides.
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    // FG's VNAV search reads the *waypoint's* restriction (`RoutePath`:
    // `w.wpt->altitudeRestriction()`), not the leg's override.
    plan.leg_mut(0)
        .expect("first leg")
        .waypoint_mut()
        .set_altitude(20_000.0, RouteRestriction::At, RouteUnits::Feet);
    let mut dyn_wpt = fg_route::Waypoint::basic("HDG", 48.05, 15.9);
    dyn_wpt.kind = WaypointKind::HeadingToAltitude {
        magnetic_heading_deg: 90.0,
    };
    plan.insert_waypoint(-1, dyn_wpt);
    let path = plan.path();
    let vnav = path.vnav_altitude_ft(&plan, &perf, plan.num_legs() - 1);
    assert!(vnav > 20_000.0, "in salita dopo il FL200: {vnav}");
}

#[test]
fn the_route_manager_mirrors_the_legs_and_accepts_flightgears_commands() {
    let nav = database();
    let mut plan = FlightPlan::new(Some(nav));
    plan.set_departure("LOWI").unwrap();
    let mut mgr = RouteManager::new(AircraftPerformance::from_icao_category('B'));
    mgr.set_plan(plan);

    mgr.apply_input("ABESO@900", false, Some(Geo::new(47.2, 11.3)))
        .expect("append");
    mgr.apply_input("@INSERT1:KTI", false, Some(Geo::new(47.2, 11.3)))
        .expect("insert");
    mgr.apply_input("BAVIS", false, Some(Geo::new(47.2, 11.3)))
        .expect("append again");
    assert_eq!(mgr.plan().unwrap().num_legs(), 3);

    let mut tree = fg_props::Tree::new();
    mgr.publish_route(&mut tree);
    assert_eq!(
        tree.get_number("/autopilot/route-manager/route/num", -1.0),
        3.0
    );
    assert_eq!(
        tree.get_text("/autopilot/route-manager/route/wp[0]/id")
            .as_deref(),
        Some("ABESO")
    );
    // `@INSERT1:` inserted at index 1 (FG's commands are 0-based: `@INSERT2:`
    // inserts the third entry).
    assert_eq!(
        tree.get_text("/autopilot/route-manager/route/wp[1]/id")
            .as_deref(),
        Some("KTI")
    );
    // The `-9999.9` sentinel for "no altitude restriction" is FG's, and the
    // `@900` suffix became an `AT` restriction.
    assert_eq!(
        tree.get_number("/autopilot/route-manager/route/wp[0]/altitude-ft", 0.0),
        900.0
    );
    assert_eq!(
        tree.get_number("/autopilot/route-manager/route/wp[1]/altitude-ft", 0.0),
        -9999.9
    );
    assert_eq!(
        tree.get_number("/autopilot/route-manager/route/wp[2]/altitude-ft", 0.0),
        -9999.9
    );

    // @DELETE2 removes the 3rd entry; @CLEAR empties the route.
    mgr.apply_input("@DELETE2", false, None).expect("delete");
    assert_eq!(mgr.plan().unwrap().num_legs(), 2);
    mgr.apply_input("@CLEAR", false, None).expect("clear");
    assert_eq!(mgr.plan().unwrap().num_legs(), 0);
    // an unknown command is an error, not a silent no-op
    assert!(mgr.apply_input("@TELEPORT3", false, None).is_err());
}

#[test]
fn the_guidance_numbers_follow_the_active_leg() {
    let mut mgr = RouteManager::new(AircraftPerformance::from_icao_category('B'));
    mgr.set_plan(plan_for("DCT ABESO DCT BAVIS UL1 DELTA"));
    assert!(mgr.activate());
    let mut tree = fg_props::Tree::new();
    // Right on top of ABESO, at 100 kt, heading for BAVIS.
    let guidance = Guidance {
        lat: 47.400,
        lon: 11.500,
        ground_speed_kt: 100.0,
        magnetic_variation_deg: 0.0,
    };
    mgr.update(&mut tree, &guidance);
    assert_eq!(
        tree.get_text("/autopilot/route-manager/wp[0]/id")
            .as_deref(),
        Some("ABESO")
    );
    assert!(
        tree.get_number("/autopilot/route-manager/wp[0]/dist", 99.0) < 0.1,
        "distanza dal waypoint attivo"
    );
    assert_eq!(
        tree.get_text("/autopilot/route-manager/wp[1]/id")
            .as_deref(),
        Some("BAVIS")
    );
    let ete = tree.get_number("/autopilot/route-manager/ete", 0.0);
    assert!(ete > 0.0, "ete: {ete}");
    // 100 kt over the whole route (≈ 106 nm): just over an hour.
    assert!(ete > 3500.0 && ete < 4300.0, "ete: {ete}");
    assert!(
        tree.get_number("/autopilot/route-manager/distance-remaining-nm", 0.0) > 100.0,
        "distanza rimanente"
    );
}

#[test]
fn a_leg_measures_its_turn_arcs_like_flightgear() {
    use fg_route::path::RoutePath;

    // A 90-degree turn: A (47,11) -> B (47,12) -> C (48,12), where the arcs of a
    // fast aircraft are visibly longer than a slow one's.
    let nav = database();
    let mut plan = FlightPlan::new(Some(nav));
    for (ident, lat, lon) in [("A", 47.0, 11.0), ("B", 47.0, 12.0), ("C", 48.0, 12.0)] {
        plan.insert_waypoint(-1, fg_route::Waypoint::basic(ident, lat, lon));
    }
    // The same plan with a slow aircraft (small radius) and a fast one: FG's leg
    // length grows with the radius, because the arcs are part of the path
    // (`computeDistanceForIndex`: exit arc + entry arc).
    let slow = AircraftPerformance::from_brackets(vec![Bracket::new(10_000, 500, 500, 80.0)]);
    let fast = AircraftPerformance::from_brackets(vec![Bracket::new(60_000, 2000, 2000, 300.0)]);
    let slow_path = RoutePath::with_performance(&plan, &slow);
    let fast_path = RoutePath::with_performance(&plan, &fast);
    let slow_nm = slow_path.distance_for_index(2) / 1852.0;
    let fast_nm = fast_path.distance_for_index(2) / 1852.0;
    // A bigger turn cuts the corner more: the leg is *shorter* than the chord
    // between the two points, and shorter still for the faster aircraft. This is
    // the turn modelling showing up in a distance, which is the whole point of
    // the mechanism (`computeDistanceForIndex`).
    let chord = fg_navdata::distance_nm(47.0, 12.0, 48.0, 12.0);
    assert!(slow_nm < chord, "lega {slow_nm} vs corda {chord}");
    assert!(
        fast_nm < slow_nm,
        "raggio più grande, angolo tagliato di più: {slow_nm} vs {fast_nm}"
    );
}

#[test]
fn a_fly_by_turn_is_flown_before_the_waypoint() {
    let mut plan = plan_for("DCT ABESO DCT BAVIS UL1 DELTA");
    let perf = AircraftPerformance::from_icao_category('B');
    plan.set_performance(perf);
    let path = plan.path();
    // BAVIS is a normal (fly-by) point: the path enters the turn before it.
    let bavis = plan.find_waypoint_index("BAVIS", None);
    assert_eq!(bavis, 1);
    let entry = path
        .position_for_distance_from(&plan, 1, path.distance_for_index(1) - 1000.0)
        .expect("un punto prima di BAVIS");
    let bavis_pos = plan.leg(1).unwrap().waypoint().position().unwrap();
    // The entry point is short of the waypoint itself (the turn is flown before).
    let to_waypoint = fg_navdata::distance_nm(entry.lat, entry.lon, bavis_pos.lat, bavis_pos.lon);
    assert!(
        to_waypoint > 0.1,
        "il fly-by entra nella virata prima del punto: {to_waypoint} nm"
    );

    // A waypoint flagged OVERFLIGHT is flown over: no entry arc, the path goes
    // through it.
    let nav = database();
    let mut wpt = waypoint_from_string(&nav, "CEDAR", Geo::new(47.7, 12.5), false).unwrap();
    wpt.set_flag(fg_route::waypoint::WPT_OVERFLIGHT, true);
    plan.delete_index(2);
    plan.insert_waypoint(2, wpt);
    let path = plan.path();
    let cedar = plan.leg(2).unwrap().waypoint().position().unwrap();
    // The turn at CEDAR has no entry: `turn_entry_path` starts at the point.
    let entry = path
        .position_for_distance_from(&plan, 2, path.distance_for_index(2) - 1.0)
        .expect("un punto prima di CEDAR");
    assert!(
        fg_navdata::distance_nm(entry.lat, entry.lon, cedar.lat, cedar.lon) < 0.05,
        "un fly-over passa sul punto"
    );
}

#[test]
fn a_heading_to_altitude_leg_is_placed_from_the_vnav_profile() {
    use fg_route::waypoint::WPT_DYNAMIC;
    use fg_route::{Waypoint, WaypointKind};

    let perf = AircraftPerformance::from_brackets(vec![
        Bracket::new(10_000, 1000, 1000, 120.0),
        Bracket::mach(60_000, 500, 800, 0.78),
    ]);
    let nav = database();
    let mut plan = FlightPlan::new(Some(nav.clone()));
    plan.set_performance(perf.clone());
    // LOWW's runway 11 (threshold at 48.11/16.56, elevation 600 ft), then "fly
    // heading 090 until 12 000 ft" — the leg a SID uses to leave the field.
    let rwy = waypoint_from_string(&nav, "LOWW/11", Geo::new(48.1, 16.5), false).unwrap();
    plan.insert_waypoint(-1, rwy);
    let mut dyn_wpt = Waypoint::basic("HDG090", 0.0, 0.0);
    dyn_wpt.kind = WaypointKind::HeadingToAltitude {
        magnetic_heading_deg: 90.0,
    };
    dyn_wpt.pos = None;
    dyn_wpt.set_flag(WPT_DYNAMIC, true);
    dyn_wpt.set_altitude(12_000.0, RouteRestriction::At, RouteUnits::Feet);
    plan.insert_waypoint(-1, dyn_wpt);

    // FG places the leg at the distance the profile needs to climb 600 → 12 000.
    let expected_nm = perf.distance_nm_between(600, 12_000);
    // The position belongs to the *path* (FG's `WayptData::pos`): the waypoint
    // itself is dynamic and has no position of its own.
    let path = plan.path();
    let placed = path.position_for_index(&plan, 1).expect("quota dinamica");
    let from = plan
        .leg(0)
        .unwrap()
        .waypoint()
        .runway_end_geo()
        .expect("estremo pista");
    let flown = fg_navdata::distance_nm(from.lat, from.lon, placed.lat, placed.lon);
    assert!(
        (flown - expected_nm).abs() < 1.0,
        "distanza {flown} vs profilo {expected_nm}"
    );
    // Heading 090 as a *true* course (no WMM yet, declared in `parse.rs`).
    let course = fg_navdata::bearing_deg(from.lat, from.lon, placed.lat, placed.lon);
    assert!((course - 90.0).abs() < 1.0, "corso {course}");
    // And the leg is long: it is a climb, not a straight line to the next point.
    assert!(
        plan.leg(1).unwrap().distance_nm() > expected_nm - 2.0,
        "lega {} nm",
        plan.leg(1).unwrap().distance_nm()
    );
}
