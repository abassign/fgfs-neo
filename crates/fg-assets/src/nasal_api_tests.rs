//! Tests for the **FlightGear API surface** the aircraft calls directly:
//! the WGS84 ↔ ECEF pair, the `props.Node` members its gauges use, and the
//! `math` module (C169, C170).
//!
//! Kept apart from `nasal_host_tests.rs` because they are one mechanism — "what
//! FG's C libraries give a script" — and because that file is at the size limit.

use super::*;
// ---------------------------------------------------------------------------
// WG84 ↔ ECEF (`geodtocart`/`carttogeod`) and the `props.Node` members the
// aircraft's timers use (C169).
// ---------------------------------------------------------------------------

#[test]
fn wgs84_cart_and_geod_round_trip() {
    // FG's `geodtocart` is SimGear's `sgGeodToCart`: WGS84 ellipsoid, degrees
    // in, ECEF metres out. The numbers are FG's, and the aircraft's own
    // navigation maths (distances, courses) is built on them.
    let a = 6_378_137.0_f64;
    let b = a * (1.0 - 1.0 / 298.257_223_563);
    let equator = super::positioned_api::geod_to_cart(0.0, 0.0, 0.0);
    assert!((equator[0] - a).abs() < 1e-6, "{equator:?}");
    assert!(equator[1].abs() < 1e-6 && equator[2].abs() < 1e-6);
    let pole = super::positioned_api::geod_to_cart(90.0, 0.0, 0.0);
    assert!((pole[2] - b).abs() < 1e-3, "{pole:?}");

    // LOWI, the stand: there and back must close below a millimetre.
    let (lat, lon, alt) = (47.258_834_77, 11.330_978_76, 584.5);
    let xyz = super::positioned_api::geod_to_cart(lat, lon, alt);
    let back = super::positioned_api::cart_to_geod(xyz[0], xyz[1], xyz[2]);
    assert!((back[0] - lat).abs() < 1e-9, "lat {back:?}");
    assert!((back[1] - lon).abs() < 1e-9, "lon {back:?}");
    assert!((back[2] - alt).abs() < 1e-3, "alt {back:?}");
}

#[test]
fn geo_coord_to_cart_is_geodtocart() {
    // `fgdata/Nasal/geo.nas`'s `Coord._cupdate` is `geodtocart(...)` (reached
    // through `xyz()`/`x()`/`y()`/`z()`/`distance_to()`), and
    // `pilot_impact_control.nas` walks that path on every tick: without the two
    // globals that timer died with "undefined symbol: geodtocart" and the
    // impact-control half of the assistant never ran (C169).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var c = geo.Coord.new().set_latlon(47.25883477, 11.33097876, 584.5);
           var xyz = c.xyz();
           setprop("/prova/x", xyz[0]);
           setprop("/prova/lat", carttogeod(xyz[0], xyz[1], xyz[2])[0]);"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    let x = props
        .get("/prova/x")
        .and_then(|v| v.as_number())
        .unwrap_or_default();
    assert!(x.abs() > 4_000_000.0, "ECEF x ragionevole, trovato {x}");
    let lat = props
        .get("/prova/lat")
        .and_then(|v| v.as_number())
        .unwrap_or_default();
    assert!((lat - 47.258_834_77).abs() < 1e-6, "lat {lat}");
}

#[test]
fn remove_all_children_keeps_the_node_and_drops_the_children() {
    // `f_removeAllChildren` (`nasal-props.cxx`): the node stays, the children
    // go. `Nasal/Gauges/radio_ptr175.nas` redraws its dial with it; without the
    // member the gauge's timer raised "funzione Nasal non legata" (C169).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"setprop("/prova/keep/a", 1);
           setprop("/prova/keep/b", 2);
           var n = props.globals.getNode("/prova/keep");
           var same = n.removeAllChildren();
           setprop("/prova/same", same == n ? 1 : 0);
           setprop("/prova/children", size(n.getChildren("")));
           setprop("/prova/still-there", n != nil ? 1 : 0);"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    let one = Some(&fg_scene::props::PropValue::Number(1.0));
    assert_eq!(props.get("/prova/same"), one, "torna lo stesso nodo");
    assert_eq!(
        props.get("/prova/children"),
        Some(&fg_scene::props::PropValue::Number(0.0)),
        "nessun figlio"
    );
    assert_eq!(props.get("/prova/still-there"), one, "il nodo resta");
}

#[test]
fn add_child_appends_an_index_instead_of_reusing_the_name() {
    // `props.nas`: `addChild(name, min_index=0, append=1)` → the next free
    // index. With a "create <name>" reading, `radio_ptr175.nas`'s 22
    // `list.addChild("data")` produced **one** node and its timer died on
    // `list[1]` ("vector index 1 out of bounds", C169).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var n = props.globals.getNode("/prova/list", 1);
           for (var i = 1; i <= 3; i += 1) { n.addChild("data"); };
           var kids = n.getChildren("data");
           setprop("/prova/count", size(kids));
           setprop("/prova/paths", kids[0].getPath() ~ " " ~ kids[1].getPath() ~ " " ~ kids[2].getPath());"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    assert_eq!(
        props.get("/prova/count"),
        Some(&fg_scene::props::PropValue::Number(3.0))
    );
    let paths = props
        .get("/prova/paths")
        .map(|v| v.as_text().unwrap_or_default())
        .unwrap_or_default();
    assert_eq!(
        paths,
        "/prova/list/data[0] /prova/list/data[1] /prova/list/data[2]"
    );
    // `append=0` + `min_index`: the requested index, not the next one.
    rt.run_source(
        r#"var m = props.globals.getNode("/prova/list", 1);
           var c = m.addChild("data", 7, 0);
           setprop("/prova/forced", c.getPath());"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    let forced = props
        .get("/prova/forced")
        .map(|v| v.as_text().unwrap_or_default())
        .unwrap_or_default();
    assert_eq!(forced, "/prova/list/data[7]");
}

#[test]
fn the_math_module_follows_the_c_library() {
    // `simgear/nasal/mathlib.c`: angles in **degrees** (the C multiplies by
    // 180/π), `round` is `floor(x + 0.5)`, a missing argument is 0, and the
    // functions are reachable both as `math.x` and as globals (`math.nas` of
    // fgdata uses the bare `ln`, the aircraft use `abs`, `pow`, `sin`, …).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"setprop("/prova/acos", math.acos(0.5));
           setprop("/prova/round", math.round(2.5));
           setprop("/prova/round-neg", math.round(-2.5));
           setprop("/prova/asin", asin(1.0));
           setprop("/prova/pi", math.pi);
           setprop("/prova/clamp", math.clamp(5, 0, 1));
           setprop("/prova/mod", math.mod(-7, 3));
           setprop("/prova/abs", abs(-3));
           setprop("/prova/noarg", math.abs());"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    let num = |p: &str| props.get(p).and_then(|v| v.as_number()).unwrap_or(f64::NAN);
    assert!(
        (num("/prova/acos") - 60.0).abs() < 1e-9,
        "{}",
        num("/prova/acos")
    );
    assert_eq!(num("/prova/round"), 3.0, "floor(x + 0.5)");
    assert_eq!(num("/prova/round-neg"), -2.0, "floor(-2.5 + 0.5)");
    assert!((num("/prova/asin") - 90.0).abs() < 1e-9);
    assert!((num("/prova/pi") - std::f64::consts::PI).abs() < 1e-12);
    assert_eq!(num("/prova/clamp"), 1.0);
    assert!(
        (num("/prova/mod") - 2.0).abs() < 1e-9,
        "{}",
        num("/prova/mod")
    );
    assert_eq!(num("/prova/abs"), 3.0, "anche come globale");
    assert_eq!(num("/prova/noarg"), 0.0, "argomento mancante = 0");
}
