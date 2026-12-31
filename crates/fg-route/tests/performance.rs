//! The vertical profile and the units: `AircraftPerformance`, `restrictions`.
//!
//! Every number here is FG's (`src/Aircraft/AircraftPerformance.cxx`): the
//! default bracket tables, the standard atmosphere the CAS→Mach conversion
//! uses, and the unit conversions of `src/Navaids/route.cxx`.

use fg_route::performance::{
    AircraftPerformance, Bracket, ground_speed_for_mach, knots_from_mach_at_altitude,
    mach_from_ias, mach_from_knots, oat_c_for_altitude_ft,
};
use fg_route::restrictions::{
    RouteRestriction, RouteUnits, convert_altitude_units, convert_speed_units,
};

#[test]
fn the_default_profiles_are_flightgears() {
    let c = AircraftPerformance::from_icao_category('C');
    let table: Vec<(i32, i32, i32, f64, bool)> = c
        .brackets()
        .iter()
        .map(|b| {
            (
                b.at_or_below_ft,
                b.climb_fpm,
                b.descent_fpm,
                b.speed,
                b.is_mach,
            )
        })
        .collect();
    assert_eq!(
        table,
        vec![
            (4000, 1800, 1800, 150.0, false),
            (10000, 1800, 1800, 200.0, false),
            (18000, 1200, 1800, 270.0, false),
            (60000, 800, 1200, 0.80, true),
        ]
    );
    // A/B/D/E differ from C exactly where FG's tables differ.
    let a = AircraftPerformance::from_icao_category('A');
    assert_eq!(a.brackets().len(), 2);
    assert_eq!(a.brackets()[0].speed, 75.0, "GA category A");
    let e = AircraftPerformance::from_icao_category('E');
    assert!(e.brackets()[3].is_mach);
    assert_eq!(e.brackets()[3].speed, 0.87, "jet category E");
    // Anything else falls back to the D/E table (FG's default arm).
    let other = AircraftPerformance::from_icao_category('Z');
    assert_eq!(other.brackets(), e.brackets());
}

#[test]
fn the_atmosphere_functions_are_the_standard_ones() {
    assert!((oat_c_for_altitude_ft(0) - 15.0).abs() < 1e-9);
    assert!((oat_c_for_altitude_ft(36_089) + 56.5).abs() < 0.1);
    // Speed of sound at sea level ≈ 661 kt; at 35 000 ft (ISA) ≈ 576 kt.
    let mach1 = knots_from_mach_at_altitude(1.0, 0.0);
    assert!(
        (mach1 - 661.48).abs() < 1.0,
        "mach 1 al livello del mare: {mach1}"
    );
    let mach1_hi = knots_from_mach_at_altitude(1.0, 35_000.0);
    assert!((mach1_hi - 576.0).abs() < 3.0, "mach 1 a FL350: {mach1_hi}");
    // The two conversions are each other's inverse.
    for alt in [0.0, 5_000.0, 20_000.0, 35_000.0] {
        let m = mach_from_knots(knots_from_mach_at_altitude(0.78, alt), alt);
        assert!((m - 0.78).abs() < 1e-6, "alt {alt}");
    }
    // CAS→Mach rises with altitude (thinner air, same IAS).
    let low = mach_from_ias(250.0, 0);
    let high = mach_from_ias(250.0, 35_000);
    assert!(high > low && low > 0.3, "ias 250: {low} → {high}");
    // Mach → TAS uses the same speed of sound.
    assert!((ground_speed_for_mach(0, 1.0) - mach1).abs() < 1e-9);
}

#[test]
fn climb_and_descent_walk_the_brackets_like_flightgear() {
    // One bracket: 1000 ft/min, 120 kt CAS at every altitude (approximately,
    // since the air thins): the distances are the mean speed over the time.
    let perf = AircraftPerformance::from_brackets(vec![Bracket::new(10_000, 1000, 1000, 120.0)]);
    let time = perf.time_between(2000, 8000); // 6000 ft at 1000 fpm
    assert!((time - 360.0).abs() < 1e-9, "sei minuti: {time}");
    let nm = perf.distance_nm_between(2000, 8000);
    assert!(nm > 5.0 && nm < 20.0, "distanza di salita: {nm}");
    // Climbing further takes longer and further than the distance above.
    assert!(perf.time_between(2000, 9000) > time);
    assert!(perf.distance_nm_between(2000, 9000) > nm);
    // Zero climb: zero distance and time.
    assert_eq!(perf.time_between(5000, 5000), 0.0);
    assert!(perf.distance_nm_between(5000, 5000).abs() < 1e-9);
    // A descent is the mirror of a climb (same rate, same speeds).
    assert!((perf.time_between(8000, 2000) - time).abs() < 1e-9);
    assert!((perf.distance_nm_between(8000, 2000) - nm).abs() < 1e-9);
}

#[test]
fn the_vnav_altitude_matches_the_climb_profile() {
    let perf = AircraftPerformance::from_brackets(vec![
        Bracket::new(10_000, 1000, 1000, 120.0),
        Bracket::mach(60_000, 500, 800, 0.78),
    ]);
    // A short climb: still inside the first bracket, so the altitude is the
    // rate times the time it takes to cover the distance.
    let one_mile = 1852.0;
    let alt = perf.compute_next_altitude(one_mile, 2000);
    assert!(alt > 2000 && alt < 10_000, "salita dopo 1 nm: {alt}");
    // A longer one crosses the bracket ceiling and lands in the next one.
    let long = perf.compute_next_altitude(100_000.0, 2000);
    assert!(long > 10_000, "salita lunga: {long}");
    // More distance, more altitude: the profile is monotonic.
    assert!(perf.compute_next_altitude(20_000.0, 2000) > alt);
    // Beyond the whole profile it stops at the ceiling instead of recursing
    // for ever (FG's own recursion cannot terminate there).
    assert_eq!(perf.compute_next_altitude(20_000_000.0, 2000), 60_000);
    // Descending is the mirror: `computePreviousAltitude` answers "where am I
    // 1 nm *before* a descent to 8000 ft" — above 8000, not below (FG adds the
    // descent rate times the time).
    let down = perf.compute_previous_altitude(one_mile, 8000);
    assert!(
        down > 8000 && down < 10_000,
        "prima di 1 nm dal punto: {down}"
    );
    assert_eq!(perf.compute_previous_altitude(20_000_000.0, 8000), 0);
}

#[test]
fn the_performance_data_comes_from_the_aircraft() {
    let mut tree = fg_props::Tree::new();
    // What an aircraft's -set.xml provides (FG reads the same names).
    tree.set(
        "/aircraft/performance/bracket[0]/at-or-below-ft",
        fg_props::PropValue::Int(5000),
    );
    tree.set(
        "/aircraft/performance/bracket[0]/climb-rate-fpm",
        fg_props::PropValue::Int(700),
    );
    tree.set(
        "/aircraft/performance/bracket[0]/descent-rate-fpm",
        fg_props::PropValue::Int(900),
    );
    tree.set(
        "/aircraft/performance/bracket[0]/speed-ias-knots",
        fg_props::PropValue::Int(90),
    );
    tree.set(
        "/aircraft/performance/bracket[1]/at-or-below-ft",
        fg_props::PropValue::Int(60000),
    );
    tree.set(
        "/aircraft/performance/bracket[1]/climb-rate-fpm",
        fg_props::PropValue::Int(500),
    );
    tree.set(
        "/aircraft/performance/bracket[1]/descent-rate-fpm",
        fg_props::PropValue::Int(700),
    );
    tree.set(
        "/aircraft/performance/bracket[1]/speed-mach",
        fg_props::PropValue::Float(0.72),
    );
    let perf = AircraftPerformance::from_props(&tree);
    assert_eq!(perf.brackets().len(), 2);
    assert_eq!(perf.brackets()[0].climb_fpm, 700);
    assert!(perf.brackets()[1].is_mach);
    assert_eq!(perf.brackets()[1].speed, 0.72);

    // Without brackets, the ICAO category decides; without that, the tags.
    let mut tree = fg_props::Tree::new();
    tree.set(
        "/aircraft/performance/icao-category",
        fg_props::PropValue::String("A".into()),
    );
    assert_eq!(
        AircraftPerformance::from_props(&tree).brackets()[0].speed,
        75.0
    );
    let mut tree = fg_props::Tree::new();
    tree.set(
        "/sim/tags/tag[0]",
        fg_props::PropValue::String("jet".into()),
    );
    let perf = AircraftPerformance::from_props(&tree);
    assert_eq!(perf.brackets()[3].speed, 0.87, "tag 'jet' → categoria E");
}

#[test]
fn units_round_trip_like_flightgear() {
    // Altitudes: feet, metres, flight levels (rounded to 100 ft).
    assert_eq!(
        convert_altitude_units(RouteUnits::Feet, RouteUnits::Meter, 10_000.0),
        3048.0
    );
    assert_eq!(
        convert_altitude_units(RouteUnits::FlightLevel, RouteUnits::Feet, 330.0),
        33_000.0
    );
    assert_eq!(
        convert_altitude_units(RouteUnits::Feet, RouteUnits::FlightLevel, 33_460.0),
        335.0,
        "un livello di volo è arrotondato"
    );
    // DEFAULT_UNITS is feet for an altitude.
    assert_eq!(
        convert_altitude_units(RouteUnits::Meter, RouteUnits::Default, 1000.0),
        3280.839895013123
    );
    // Speeds: knots ↔ Mach through the atmosphere at that altitude.
    let m = convert_speed_units(RouteUnits::Knots, RouteUnits::Mach, 30_000.0, 450.0);
    assert!(m > 0.7 && m < 0.9, "450 kt a FL300: mach {m}");
    let back = convert_speed_units(RouteUnits::Mach, RouteUnits::Knots, 30_000.0, m);
    assert!((back - 450.0).abs() < 1e-6);
    // km/h is a plain factor.
    let kph = convert_speed_units(RouteUnits::Knots, RouteUnits::Kph, 0.0, 100.0);
    assert!((kph - 185.2).abs() < 1e-6, "100 kt = 185.2 km/h: {kph}");
}

#[test]
fn an_unknown_restriction_is_an_error() {
    assert_eq!(RouteRestriction::parse("at"), Ok(RouteRestriction::At));
    assert_eq!(
        RouteRestriction::parse(" MACH "),
        Ok(RouteRestriction::SpeedMach)
    );
    assert_eq!(RouteRestriction::parse(""), Ok(RouteRestriction::None));
    assert!(RouteRestriction::parse("descend-sharply").is_err());
    assert_eq!(RouteRestriction::At.as_str(), "at");
    assert!(RouteRestriction::SpeedMach.is_mach());
    assert!(RouteRestriction::At.is_altitude());
    assert!(!RouteRestriction::None.is_altitude());
}
