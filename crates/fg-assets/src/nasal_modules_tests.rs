//! Tests for the aircraft's **module loader** (C164): `io.load_nasal`,
//! `io.include`'s scope, the vendored `std` library and `/sim/aircraft-dir`.
//!
//! Kept apart from `nasal_host_tests.rs` because it is one mechanism — the
//! chain `load_modules.nas → modules.Module.load() → io.load_nasal →
//! pilot_assistant.nas` — and because that file is at the size limit.

use super::tests::temp_aircraft;
use super::*;

// ---------------------------------------------------------------------------
// The aircraft's module loader (C164): `io.load_nasal`, `io.include`'s scope,
// the vendored `std` library, and `/sim/aircraft-dir`.
// ---------------------------------------------------------------------------

#[test]
fn io_load_nasal_runs_the_file_as_a_module() {
    // `fgdata/Nasal/io.nas`: the file becomes a **module**, i.e. its `var`s are
    // the members of `globals.<namespace>`. `modules.Module.load()` reads
    // `globals[ns]["main"]` right after this call, so the variables must be
    // there *before* `io.load_nasal` returns.
    let dir = temp_aircraft(
        "<PropertyList/>",
        &[(
            "Nasal/autopilot/pilot_assistant.nas",
            "var answer = 42;\nvar main = func() { setprop(\"/prova/main\", 1); };\n",
        )],
    );
    let mut rt = NasalRuntime::new(vec![dir.clone()]);
    rt.run_source(
        r#"setprop("/prova/ok", io.load_nasal("Nasal/autopilot/pilot_assistant.nas", "pa"));"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    assert_eq!(
        props.get("/prova/ok"),
        Some(&fg_scene::props::PropValue::Number(1.0)),
        "io.load_nasal risponde 1 (il file è stato eseguito)"
    );
    let Some(fg_nasal::value::Value::Hash(ns)) = rt.it.globals.get("pa") else {
        panic!("globals.pa non è un hash");
    };
    let answer = ns
        .borrow()
        .get(&fg_nasal::value::Key::Str("answer".into()))
        .and_then(|v| v.to_num_value());
    assert_eq!(
        answer,
        Some(42.0),
        "i `var` del file sono membri del modulo"
    );
    // `main` non viene chiamato da `io.load_nasal`: lo chiama il loader.
    assert!(!props.contains_key("/prova/main"));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn io_load_nasal_without_a_namespace_uses_the_file_name() {
    // `io.load_nasal(file)`: il namespace è `split(".", split("/", file)[-1])[0]`.
    let dir = temp_aircraft(
        "<PropertyList/>",
        &[("Nasal/probe.nas", "var answer = 7;\n")],
    );
    let mut rt = NasalRuntime::new(vec![dir.clone()]);
    rt.run_source(
        r#"setprop("/prova/ok", io.load_nasal("Nasal/probe.nas"));"#,
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    assert!(
        rt.it.globals.get("probe").is_some(),
        "namespace dal nome file"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn io_load_nasal_of_a_missing_file_answers_zero() {
    // FG's `readfile` dies on a missing file; the caller (`modules.nas`) sees
    // "loading failed" (`0`), never a plausible 1.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"setprop("/prova/ok", io.load_nasal("/nonexistent/x.nas", "x"));"#,
        "probe.nas",
    );
    assert_eq!(
        rt.prop_map().get("/prova/ok"),
        Some(&fg_scene::props::PropValue::Number(0.0))
    );
}

#[test]
fn the_aircraft_module_loader_loads_and_calls_main() {
    // `modules.Module.load()` end to end, with the vendored `modules.nas` that
    // every aircraft's `load_modules.nas` uses: the G91's pilot assistant is
    // loaded exactly this way (C164).
    let dir = temp_aircraft(
        "<PropertyList/>",
        &[(
            "Nasal/autopilot/pilot_assistant.nas",
            "setprop(\"/prova/top-level\", 1);\n\
             var main = func(module) { setprop(\"/prova/main\", 1); };\n",
        )],
    );
    let path = dir.join("Nasal/autopilot");
    let mut rt = NasalRuntime::new(vec![dir.clone()]);
    rt.run_source(
        &format!(
            r#"var m = modules.Module.new("pilot_assistant");
               m.setFilePath("{}");
               m.setMainFile("pilot_assistant.nas");
               m.load();"#,
            path.display()
        ),
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    assert_eq!(
        props.get("/prova/top-level"),
        Some(&fg_scene::props::PropValue::Number(1.0)),
        "il file è stato eseguito"
    );
    assert_eq!(
        props.get("/prova/main"),
        Some(&fg_scene::props::PropValue::Number(1.0)),
        "il loader ha chiamato main()"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn io_include_lands_its_vars_in_the_including_namespace() {
    // `fgdata/Nasal/io.nas` runs the included file **in place**
    // (`call(bind(code, ns, fn), [], nil, ns)`): its `var`s belong to whoever
    // includes it. That is how `std.nas` gets `std.Vector` from
    // `Nasal/std/Vector.nas`; with the old queue-as-global execution the file's
    // variables vanished and `std.Vector` did not exist.
    let dir = temp_aircraft(
        "<PropertyList/>",
        &[
            ("Nasal/lib/answer.nas", "var answer = 42;\n"),
            (
                "Nasal/lib/main.nas",
                "io.include(\"Nasal/lib/answer.nas\");\n",
            ),
        ],
    );
    let mut rt = NasalRuntime::new(vec![dir.clone()]);
    rt.run_module("io.include(\"Nasal/lib/answer.nas\");", "main.nas", "lib");
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let Some(fg_nasal::value::Value::Hash(ns)) = rt.it.globals.get("lib") else {
        panic!("globals.lib non è un hash");
    };
    let answer = ns
        .borrow()
        .get(&fg_nasal::value::Key::Str("answer".into()))
        .and_then(|v| v.to_num_value());
    assert_eq!(answer, Some(42.0));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_vendored_std_library_gives_std_vector() {
    // `std.Vector.new` è la prima riga utile di `pilot_assistant.nas`: senza
    // `std` il file non si carica e l'assistente non esiste. I file di
    // `Nasal/std/` sono incorporati (`VENDORED_INCLUDES`) perché `std.nas` li
    // include per il percorso di FGData.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        "var v = std.Vector.new([1, 2, 3]);\n\
         setprop(\"/prova/vector\", std.Vector.new() != nil);\n\
         setprop(\"/prova/hash\", ishash(std.Hash.new()));",
        "probe.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    let one = Some(&fg_scene::props::PropValue::Number(1.0));
    assert_eq!(props.get("/prova/vector"), one);
    assert_eq!(props.get("/prova/hash"), one);
}

#[test]
fn with_set_file_publishes_the_aircraft_dir_before_the_scripts() {
    // FG sets `/sim/aircraft-dir` before Nasal and the aircraft's module loader
    // builds its paths from it; without it, `nil ~ "/Nasal/autopilot"` stops
    // `load_modules.nas` at its first load (C164).
    let dir = temp_aircraft("<PropertyList/>", &[("Nasal/x.nas", "var a = 1;\n")]);
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).expect("runtime");
    let tree = rt.tree_clone();
    assert_eq!(
        tree.get("/sim/aircraft-dir")
            .map(|v| v.as_string())
            .as_deref(),
        Some(dir.display().to_string().as_str())
    );
    // `/sim/speed-up` è l'altra proprietà d'ambiente che gli script usano come
    // numero: con `nil` l'assistente del G91 muore al secondo giro di timer.
    assert_eq!(
        tree.get("/sim/speed-up").map(|v| v.as_f64()),
        Some(1.0),
        "/sim/speed-up = 1.0 (FG: options.cxx)"
    );
    // `/sim/aircraft` è il nome del **set** (`aircraft.nas` ne fa `… ~ ".xml"`).
    assert_eq!(
        tree.get("/sim/aircraft").map(|v| v.as_string()).as_deref(),
        Some("test")
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn the_aircraft_camera_script_is_loaded_not_skipped() {
    // `ab-camera.nas` was skipped because `fgviewer/src/ab_camera.rs` replaced
    // it; that port was deleted (docs/backlog.md, fourth pass) and the rule
    // stayed behind, so the script never ran and
    // `sim/current-view/ab-camera/to/status` was `nil`. The G91's engine starter
    // waits for that handshake (`start_FastPreamble`: `cameraStatus == 0`), and
    // with `nil` the automatic start stood at "#1 -> start fast procedure"
    // forever, so the engines never spooled (C167).
    assert!(
        !skipped_script("G91-R1B_HD", "Nasal/AB-camera/ab-camera.nas"),
        "il port Rust non esiste più: lo script dell'aereo deve girare"
    );
}
