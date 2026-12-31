//! Where the route manager's guidance numbers come from (`Guidance::from_tree`).
//!
//! FG's own name is `/velocities/groundspeed-kt`; a stand-alone JSBSim publishes
//! `vg-kts`, and FG's net-FDM port carries the north/east components. The order
//! of preference and the fallback are the mechanism: an ETE computed from a
//! missing ground speed would be zero (or infinite), and no route should look
//! stalled because a property is spelled differently.

use fg_props::{PropValue, Tree};
use fg_route::Guidance;

#[test]
fn the_ground_speed_comes_from_the_best_source_available() {
    let mut tree = Tree::new();
    tree.set("/position/latitude-deg", PropValue::Float(47.26));
    tree.set("/position/longitude-deg", PropValue::Float(11.33));
    // Nothing at all: zero, and no panic.
    assert_eq!(Guidance::from_tree(&tree).ground_speed_kt, 0.0);

    // FG's own ground speed wins.
    tree.set("/velocities/groundspeed-kt", PropValue::Float(250.0));
    tree.set("/velocities/vg-kts", PropValue::Float(240.0));
    tree.set("/velocities/vc-kts", PropValue::Float(230.0));
    let g = Guidance::from_tree(&tree);
    assert_eq!(g.ground_speed_kt, 250.0);
    assert_eq!((g.lat, g.lon), (47.26, 11.33));
}

#[test]
fn a_standalone_fdm_is_read_from_its_own_names() {
    let mut tree = Tree::new();
    // JSBSim's ground speed.
    tree.set("/velocities/vg-kts", PropValue::Float(140.0));
    assert_eq!(Guidance::from_tree(&tree).ground_speed_kt, 140.0);

    // Without it, the north/east components: 100 fps each is ~83.8 kt.
    let mut tree = Tree::new();
    tree.set("/velocities/speed-north-fps", PropValue::Float(100.0));
    tree.set("/velocities/speed-east-fps", PropValue::Float(100.0));
    let gs = Guidance::from_tree(&tree).ground_speed_kt;
    assert!((gs - 83.79).abs() < 0.01, "ground speed: {gs}");

    // Last resort: calibrated airspeed (better than an ETE of zero).
    let mut tree = Tree::new();
    tree.set("/velocities/vc-kts", PropValue::Float(95.0));
    assert_eq!(Guidance::from_tree(&tree).ground_speed_kt, 95.0);
}
