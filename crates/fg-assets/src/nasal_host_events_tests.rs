//! Tests for the **events** side of the Nasal host: listeners, timers, and what
//! a write is (a command for the FDM *and* a notification for the listeners).
//!
//! Split from `nasal_host_tests.rs` when that file crossed the 700-line limit
//! (ADR 0004 §3): one file per mechanism.

use super::tests::temp_aircraft;
use super::*;

#[test]
fn a_value_mirrored_from_the_scene_wakes_the_listener_without_becoming_a_command() {
    // L'avviamento motore del G91 parte da un listener su
    // `/fdm/jsbsim/systems/starter/gui/autostart-activate`, che il pannello
    // scrive nello specchio scena→script: un valore che *non* è un comando
    // dello script, ma che deve comunque svegliare il listener (C155).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"setlistener("/fdm/jsbsim/systems/starter/gui/autostart-activate", func(node) {
               setprop("/prova/fase", node.getValue());
           });"#,
        "engine_starter.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    rt.pump(0.0);
    let _ = rt.take_written();
    let mut tree = fg_props::Tree::new();
    tree.set(
        "/fdm/jsbsim/systems/starter/gui/autostart-activate",
        PropValue::Int(1),
    );
    assert_eq!(rt.sync_from_tree(&tree, &["/fdm"]), 1);
    rt.pump(0.0);
    assert_eq!(
        rt.prop_map().get("/prova/fase"),
        Some(&fg_scene::props::PropValue::Number(1.0)),
        "il listener deve essere scattato sul valore dello specchio"
    );
    // …ma il valore dello specchio non torna all'FDM come comando.
    let written = rt.take_written();
    assert!(
        !written
            .iter()
            .any(|(p, _)| p.contains("autostart-activate")),
        "scritture: {written:?}"
    );
}

#[test]
fn timers_run_on_pump_and_honour_the_delay() {
    let dir = temp_aircraft(
        r#"<PropertyList>
             <nasal><script>
               settimer(func { setprop("/result/now", 1); }, 0.25);
             </script></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    rt.run_aircraft_scripts(&set_file);
    assert!(!rt.prop_map().contains_key("/result/now"));
    rt.pump(0.1); // non ancora scaduto
    assert!(!rt.prop_map().contains_key("/result/now"));
    rt.pump(0.2);
    assert_eq!(
        rt.prop_map().get("/result/now"),
        Some(&fg_scene::props::PropValue::Number(1.0))
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn init_node_fills_a_node_that_exists_without_a_value() {
    // `fgdata/Nasal/props.nas`: `initNode` keeps the value of a node that has a
    // **type** and sets it on one that has none. The G91's accelerometer does
    // `initNode("…/accelerometer/max", -9999, "DOUBLE")` on a node the animation
    // plan had already created empty: leaving it `nil` stopped that timer at
    // every tick with "nil used in numeric context" (C161).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.with_host(|_, host| host.tree.get_or_create("/sim/G91/gauge/accelerometer/max"));
    rt.with_host(|_, host| {
        host.tree
            .set("/sim/G91/gauge/accelerometer/reset", PropValue::Int(3))
    });
    rt.run_source(
        r#"
        props.globals.initNode("sim/G91/gauge/accelerometer/max", -9999, "DOUBLE");
        props.globals.initNode("sim/G91/gauge/accelerometer/reset", 0, "DOUBLE");
        props.globals.initNode("sim/G91/gauge/accelerometer/min", 9999);
        setprop("/result/max", getprop("/sim/G91/gauge/accelerometer/max"));
        setprop("/result/reset", getprop("/sim/G91/gauge/accelerometer/reset"));
        setprop("/result/min", getprop("/sim/G91/gauge/accelerometer/min"));
        "#,
        "accelerometer.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let map = rt.prop_map();
    assert_eq!(
        map.get("/result/max"),
        Some(&fg_scene::props::PropValue::Number(-9999.0)),
        "un nodo esistente ma vuoto riceve il valore"
    );
    assert_eq!(
        map.get("/result/reset"),
        Some(&fg_scene::props::PropValue::Number(3.0)),
        "un nodo che ha già un valore lo tiene"
    );
    assert_eq!(
        map.get("/result/min"),
        Some(&fg_scene::props::PropValue::Number(9999.0)),
        "il valore di default è quello passato, senza tipo"
    );
}

#[test]
fn a_write_from_a_timer_wakes_the_listener() {
    // C160: `ab-camera.nas` (the G91's own camera automation) is driven by a
    // listener on `…/to/set-position`, and the property is written by the
    // engine-start **timer**. In FG a `setprop` is one event — the value is a
    // command for the FDM *and* it wakes the listeners — so a write from a
    // callback must reach them too. It used to be swallowed by the command
    // bookkeeping (`take_written`/`discard_pending_changes`) and the camera
    // never moved.
    let dir = temp_aircraft(
        r#"<PropertyList>
             <nasal><script>
               setlistener("/sim/ab/request", func {
                   setprop("/result/camera", getprop("/sim/ab/request"));
               });
               settimer(func { setprop("/sim/ab/request", 7); }, 0.25);
             </script></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    rt.run_aircraft_scripts(&set_file);
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    rt.pump(0.3); // il timer scrive
    // Il giro del viewer: i comandi si prendono, il cambio non sparisce.
    let _ = rt.take_written();
    assert_eq!(
        rt.prop_map().get("/result/camera"),
        None,
        "il listener non deve essere ancora scattato"
    );
    rt.pump(0.1); // il cambio arriva ai listener
    assert_eq!(
        rt.prop_map().get("/result/camera"),
        Some(&fg_scene::props::PropValue::Number(7.0)),
        "una scrittura di un timer deve svegliare il listener"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn init_node_at_load_sets_the_value_like_flightgear() {
    // The G91's accelerometer: three `initNode` calls, two of them with a
    // **negative/large** number. Whatever the value is, the node must end up with
    // it — `nil` there stops the timer with "nil used in numeric context" (C161).
    let dir = temp_aircraft(
        r#"<PropertyList>
             <nasal><script>
               props.globals.initNode("sim/x/accelerometer/max", -9999, "DOUBLE");
               props.globals.initNode("sim/x/accelerometer/min", 9999, "DOUBLE");
               props.globals.initNode("sim/x/accelerometer/reset", 0, "DOUBLE");
               setprop("/result/max", getprop("sim/x/accelerometer/max"));
               setprop("/result/min", getprop("sim/x/accelerometer/min"));
               setprop("/result/reset", getprop("sim/x/accelerometer/reset"));
             </script></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    let (_, errs) = rt.run_aircraft_scripts(&set_file);
    assert_eq!(errs, 0, "errori: {:?}", rt.errors);
    let map = rt.prop_map();
    assert_eq!(
        map.get("/result/max"),
        Some(&fg_scene::props::PropValue::Number(-9999.0))
    );
    assert_eq!(
        map.get("/result/min"),
        Some(&fg_scene::props::PropValue::Number(9999.0))
    );
    assert_eq!(
        map.get("/result/reset"),
        Some(&fg_scene::props::PropValue::Number(0.0))
    );
    std::fs::remove_dir_all(dir).ok();
}
