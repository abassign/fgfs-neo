//! Unit tests for the FlightGear Nasal bindings (`super`).
//!
//! Kept in their own file so `nasal_host.rs` stays about the mechanism: the
//! tests are ~500 lines and they were half of the file (ADR 0004 §4).

use super::*;

fn temp_aircraft(set_xml: &str, extra: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fg-host-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("test-set.xml"), set_xml).unwrap();
    for (name, src) in extra {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, src).unwrap();
    }
    dir
}

#[test]
fn setprop_getprop_between_nasal_and_properties() {
    let dir = temp_aircraft(
        r#"<PropertyList>
             <sim><speed type="double">2.5</speed></sim>
             <nasal><general><script>
               setprop("/result/double", getprop("/sim/speed") * 2);
               setprop("/result/name", "g91" ~ getprop("/sim/speed"));
             </script></general></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    let (ran, errs) = rt.run_aircraft_scripts(&set_file);
    assert_eq!((ran, errs), (1, 0), "errori: {:?}", rt.errors);
    let props = rt.prop_map();
    assert_eq!(
        props.get("/result/double"),
        Some(&fg_scene::props::PropValue::Number(5.0))
    );
    assert_eq!(
        props.get("/result/name"),
        Some(&fg_scene::props::PropValue::Text("g912.5".into()))
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn get_node_creates_the_node_when_asked_like_flightgear() {
    // FG's `props.globals.getNode(path, create)`: with `create` the node is
    // made and returned, so the idiom every aircraft uses
    // (`getNode("…", 1).getValue()`) works. Without it they got
    // `nil.getValue()` and the mechanism stopped — the G91 engine start.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var n = props.globals.getNode("/prova/nodo", 1);
           n.setValue(7);
           var creato = getprop("/prova/nodo");
           var assente = props.globals.getNode("/prova/mai-esistito");"#,
        "prova.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let map = rt.prop_map();
    assert_eq!(
        map.get("/prova/nodo").and_then(|v| v.as_number()),
        Some(7.0),
        "il nodo creato da getNode(path, 1) esiste e si può scrivere"
    );
    assert!(
        !map.contains_key("/prova/mai-esistito"),
        "senza create non si crea niente"
    );
    // Il nodo appena creato non ha un valore: `getValue()` deve restituire
    // nil, non un errore (in FG è così, e gli script degli aerei ci contano).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var nuovo = props.globals.getNode("/prova/nuovo", 1).getValue();"#,
        "prova2.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
}

#[test]
fn a_script_write_to_the_fdm_subtree_is_offered_as_a_command() {
    // È il percorso che l'avviamento motore del G91 usa per gli interruttori:
    // `setprop("/fdm/jsbsim/systems/…", 1)`. Il viewer li rimanda a JSBSim; qui
    // si verifica che l'host li esponga (C153).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"settimer(func { setprop("/fdm/jsbsim/systems/manual-switches/cockpit/sw-battery-trigger", 1); }, 0.1);"#,
        "prova.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    rt.discard_pending_changes();
    let _ = rt.take_written();
    rt.pump(0.2);
    let written = rt.take_written();
    assert!(
        written.iter().any(|(p, v)| p
            == "/fdm/jsbsim/systems/manual-switches/cockpit/sw-battery-trigger"
            && v.as_f64() == 1.0),
        "comandi scritti: {written:?}"
    );
}

#[test]
fn an_initial_listener_gets_a_real_node() {
    // `string.nas` does exactly this: `setlistener(path, func(n)
    // n.getBoolValue(), 1, 0)`. With `nil` as the argument the callback died
    // on the first turn.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var letto = nil;
           setlistener("/prova/flag", func(n) { letto = n.getBoolValue(); }, 1, 0);"#,
        "aereo.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    rt.pump(0.1);
    assert!(
        !rt.errors.iter().any(|e| e.contains("getBoolValue")),
        "la callback iniziale ha ricevuto un nodo: {:?}",
        rt.errors
    );
}

#[test]
fn overlays_patch_the_copy_and_say_how_many() {
    let rules = parse_overlays(
        "# commento\n\
         G91-R1B_HD|Nasal/Engine/engine_starter.nas|propulsion/engine[0]/n1|propulsion/engine/n1\n\
         \n\
         ALTRO|a.nas|x|y\n",
    );
    assert_eq!(rules.len(), 2, "regole: {rules:?}");
    assert_eq!(rules[0].aircraft, "G91-R1B_HD");
    assert_eq!(rules[0].file, "Nasal/Engine/engine_starter.nas");
    let src = "a = getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\");\n";
    let (patched, hits) = apply_rules(src, "G91-R1B_HD", "Nasal/Engine/engine_starter.nas", &rules);
    assert_eq!(hits, 1);
    assert!(patched.contains("propulsion/engine/n1"));
    assert!(!patched.contains("engine[0]"));
    // altro aereo o altro file: niente
    assert_eq!(apply_rules(src, "ALTRO", "x.nas", &rules).1, 0);
}

#[test]
fn a_script_reads_the_indexed_engine_path_unchanged() {
    // Nessuna regola tocca piu' l'avviamento del G91 (C155): il percorso
    // indicizzato e' quello giusto e il renderer lo pubblica.
    let src = "setprop(\"/prova/n1\", getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\"));";
    let (patched, hits) = apply_overlays(src, "G91-R1B_HD", "Nasal/Engine/engine_starter.nas");
    assert_eq!(hits, 0);
    assert_eq!(patched, src);
}

#[test]
fn loading_a_script_does_not_touch_the_aircraft_file() {
    // La copia caricata è quella corretta: il file su disco resta com'era
    // (l'aereo è la fonte di verità, anche con una regola che lo tocca).
    let dir = std::env::temp_dir().join(format!("fg-assets-overlay-{}", std::process::id()));
    let aircraft = dir.join("G91-R1B_HD/Nasal/Engine");
    std::fs::create_dir_all(&aircraft).expect("mkdir");
    let script = aircraft.join("engine_starter.nas");
    let original = "setprop(\"/prova/n1\", getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\"));";
    std::fs::write(&script, original).expect("write");
    let mut rt = NasalRuntime::new(vec![dir.join("G91-R1B_HD")]);
    assert!(rt.run_file("Aircraft/G91-R1B_HD/Nasal/Engine/engine_starter.nas"));
    assert_eq!(
        std::fs::read_to_string(&script).expect("read"),
        original,
        "il file dell'aereo non viene toccato"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_canvas_api_records_what_the_collimator_script_declares() {
    // The G91's `SFOM_83A_01.nas`, verbatim in the parts that matter.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var c = canvas.new({"name": "SFOM83A", "size": [512, 512], "mipmapping": 1});
           c.name = "SFOM83A";
           c.addPlacement({"node": "Collimator_glass_TargetDOWN"});
           c.setColorBackground(0.0, 0.1, 0.0, 0.2);
           var root = c.createGroup();
           var child = root.createChild("image")
               .setFile("Aircraft/…/Cross.png")
               .setTranslation(0, 0)
               .setSize(384, 384);
           var path = child.getPath();"#,
        "SFOM_83A_01.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let canvases = rt.canvases();
    assert_eq!(canvases.len(), 1, "una superficie");
    let c = &canvases[0];
    assert_eq!(c.name, "SFOM83A");
    assert_eq!(c.size, [512, 512]);
    assert_eq!(
        c.placements,
        vec!["Collimator_glass_TargetDOWN".to_string()]
    );
    assert_eq!(c.background[3], 0.2);
    assert_eq!(c.elements.len(), 2, "gruppo + immagine");
    assert_eq!(c.elements[0].kind, "group");
    assert_eq!(c.elements[1].kind, "image");
    assert!(
        c.elements[1]
            .file
            .as_deref()
            .unwrap_or("")
            .ends_with("Cross.png")
    );
    assert_eq!(c.elements[1].size, [384.0, 384.0]);
    assert_eq!(c.elements[1].parent, Some(0), "l'immagine sta nel gruppo");
}

#[test]
fn an_unknown_canvas_method_is_ignored_but_named() {
    // A Canvas method we do not draw must not stop the script, but the limit
    // has to be visible (the project rule: nothing fails silently).
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var c = canvas.new({"name": "x", "size": [8, 8]});
           c.setGradientFill({"start": [0, 0], "end": [1, 1]});
           var ok = 1;"#,
        "canvas.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let summary = rt.canvas_summary();
    assert!(
        summary.contains("Canvas.setGradientFill"),
        "il metodo ignorato è nominato: {summary}"
    );
}

#[test]
fn the_global_library_gives_string_and_geo_to_the_scripts() {
    // Aircraft scripts call `string.trim`, `string.uc`, `geo.Coord.new()`:
    // without the vendored library they raised `undefined symbol` and the
    // mechanism stopped.
    let mut rt = NasalRuntime::new(Vec::new());
    assert!(
        !rt.errors
            .iter()
            .any(|e| e.contains("string.nas") || e.contains("geo.nas")),
        "libreria globale: {:?}",
        rt.errors
    );
    rt.run_source(
        r#"var t = string.trim("  ciao  ");
           var u = string.uc("abc");
           var c = geo.Coord.new();
           c.set_latlon(47.0, 11.0, 500.0);"#,
        "aereo.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let map = rt.prop_map();
    let _ = map;
}

#[test]
fn aircraft_scripts_can_ask_for_a_dialog() {
    // Il G91 fa esattamente questo in `Nasal/menu.nas`:
    // `gui.Dialog.new(id, path).open()`.
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var d = gui.Dialog.new("sim/gui/dialogs/G91/Engine/dialog",
                                 "Aircraft/G91-R1B_HD/Dialogs/G91-Engine.xml");
           d.open();"#,
        "menu.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let asked = rt.take_pending_dialogs();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "sim/gui/dialogs/G91/Engine/dialog");
    assert!(asked[0].1.ends_with("Dialogs/G91-Engine.xml"));
    // prese e rimosse: la seconda lettura è vuota
    assert!(rt.take_pending_dialogs().is_empty());
}

#[test]
fn nested_array_assignment_and_open_like_the_g91_menu() {
    // `Nasal/menu.nas` does exactly this (its `dialogsMenu` table):
    //   t["F1Menu"] = [id, path, nil];
    //   t["F1Menu"][2] = gui.Dialog.new(t["F1Menu"][0], t["F1Menu"][1]);
    //   t["F1Menu"][2].open();
    let mut rt = NasalRuntime::new(Vec::new());
    rt.run_source(
        r#"var table = {};
           table["F1Menu"] = ["sim/x/dialog", "Aircraft/Dialogs/F1.xml", nil];
           table["F1Menu"][2] = gui.Dialog.new(table["F1Menu"][0], table["F1Menu"][1]);
           table["F1Menu"][2].open();"#,
        "menu.nas",
    );
    assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    let asked = rt.take_pending_dialogs();
    assert_eq!(asked.len(), 1, "asked: {asked:?}");
    assert!(asked[0].1.ends_with("F1.xml"));
}

#[test]
fn a_missing_node_is_nil_not_a_handle() {
    // FG: `nasal-props.cxx` `f_getNode` → `propNodeGhostCreate(c, n)`, and
    // `propNodeGhostCreate` starts with `if (!ghost) return naNil();`. So
    // `getNode(path, 0)` on a missing path is **nil** — a handle whose reads
    // are nil does not exist in this FlightGear, and implementing one makes
    // the G91's livery loop run for ever (its `while` ends on `!= nil`).
    // The C also returns nil for `getParent` of the root and for `getChild`.
    let dir = temp_aircraft(
        r#"<PropertyList>
             <nasal><script>
               var missing = props.globals.getNode("/nothing/here", 0);
               setprop("/result/is-nil", missing == nil ? 1 : 0);
               var child = nil;
               var root = props.globals;
               var parent = root.getParent();
               setprop("/result/parent-is-nil", parent == nil ? 1 : 0);
               var kid = root.getChild("nope");
               setprop("/result/child-is-nil", kid == nil ? 1 : 0);
               # and creating still works
               var made = props.globals.getNode("/nothing/here", 1);
               setprop("/result/made", made == nil ? 0 : 1);
               setprop("/result/value", made.getValue() == nil ? 1 : 0);
             </script></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    rt.run_aircraft_scripts(&set_file);
    let props = rt.prop_map();
    let num = |path: &str| match props.get(path) {
        Some(fg_scene::props::PropValue::Number(n)) => *n,
        other => panic!("{path}: {other:?}"),
    };
    assert_eq!(
        num("/result/is-nil"),
        1.0,
        "getNode(path, 0) di un nodo assente è nil"
    );
    assert_eq!(num("/result/parent-is-nil"), 1.0, "la radice non ha padre");
    assert_eq!(
        num("/result/child-is-nil"),
        1.0,
        "getChild di un figlio assente è nil"
    );
    assert_eq!(num("/result/made"), 1.0, "con create=1 il nodo esiste");
    assert_eq!(
        num("/result/value"),
        1.0,
        "creato senza valore: getValue() è nil"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn listeners_fire_after_the_change() {
    let dir = temp_aircraft(
        r#"<PropertyList>
             <sim><level type="int">1</level></sim>
             <nasal><script>
               setlistener("/sim/level", func(node) {
                 setprop("/result/seen", node.getValue() * 10);
               });
             </script></nasal>
           </PropertyList>"#,
        &[],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    rt.run_aircraft_scripts(&set_file);
    // nessun cambio: il listener non è ancora scattato
    assert!(!rt.prop_map().contains_key("/result/seen"));
    rt.with_host(|_, host| host.tree.set("/sim/level", PropValue::Int(4)));
    rt.pump(0.0);
    assert_eq!(
        rt.prop_map().get("/result/seen"),
        Some(&fg_scene::props::PropValue::Number(40.0))
    );
    std::fs::remove_dir_all(dir).ok();
}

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
fn io_include_and_included_files() {
    let dir = temp_aircraft(
        r#"<PropertyList>
             <nasal><script>
               io.include("Nasal/extra.nas");
               setprop("/result/after", getprop("/result/from-include"));
             </script></nasal>
           </PropertyList>"#,
        &[("Nasal/extra.nas", "setprop(\"/result/from-include\", 7);\n")],
    );
    let set_file = dir.join("test-set.xml");
    let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
    let (ran, errs) = rt.run_aircraft_scripts(&set_file);
    assert_eq!(errs, 0, "errori: {:?}", rt.errors);
    // il runtime conta lo script principale: l'include gira dentro
    // l'interprete (sincrono) e non passa dal contatore
    assert_eq!(ran, 1);
    // `io.include` è sincrono, come in FG: il file incluso è già eseguito
    assert_eq!(
        rt.prop_map().get("/result/after"),
        Some(&fg_scene::props::PropValue::Number(7.0))
    );
    rt.pump(0.0);
    let props = rt.prop_map();
    assert_eq!(
        props.get("/result/from-include"),
        Some(&fg_scene::props::PropValue::Number(7.0))
    );
    std::fs::remove_dir_all(dir).ok();
}

/// Isolamento di `props.Node` di fgdata, senza il viewer.
///
/// `#[ignore]`: richiede `$FG_ROOT`. Si lancia con
/// `FG_ROOT=… cargo test -p fg-assets -- --ignored props_node`
///
/// Ogni metodo è provato in una `run_source` **separata**: un errore non
/// nasconde i successivi, quindi il test dice *quali* membri del `props.Node`
/// di fgdata non funzionano sul nostro livello basso — la domanda che il trace
/// del renderer poneva senza rispondere.
#[test]
#[ignore]
fn props_node_from_fgdata_works_on_our_low_level() {
    let Ok(root) = std::env::var("FG_ROOT") else {
        eprintln!("FG_ROOT non impostato: test saltato");
        return;
    };
    let fg = std::path::PathBuf::from(root);
    let mut rt = NasalRuntime::new(vec![fg.clone()]);
    // Come `load_core`: ogni file è un **modulo**, e un modulo il cui hash
    // esiste già (`props`) lo arricchisce invece di sostituirlo.
    for f in ["Nasal/props.nas", "Nasal/globals.nas", "Nasal/string.nas"] {
        let path = fg.join(f);
        if path.exists() {
            let src = std::fs::read_to_string(&path).unwrap();
            let module = f.rsplit('/').next().unwrap().trim_end_matches(".nas");
            rt.run_module(&src, f, module);
        }
    }

    let cases = [
        (
            "valore",
            r#"var n = props.globals.getNode("/prova/n", 1); n.setValue(5); setprop("/r", n.getValue());"#,
        ),
        (
            "double",
            r#"var n = props.globals.getNode("/prova/n", 1); n.setDoubleValue(2.5); setprop("/r", n.getDoubleValue());"#,
        ),
        (
            "bool",
            r#"var n = props.globals.getNode("/prova/b", 1); n.setBoolValue(1); setprop("/r", n.getBoolValue());"#,
        ),
        (
            "int",
            r#"var n = props.globals.getNode("/prova/i", 1); n.setIntValue(3); setprop("/r", n.getIntValue());"#,
        ),
        (
            "path",
            r#"var n = props.globals.getNode("/prova/n", 1); setprop("/r", n.getPath());"#,
        ),
        (
            "nome",
            r#"var n = props.globals.getNode("/prova/n", 1); setprop("/r", n.getName());"#,
        ),
        (
            "tipo",
            r#"var n = props.globals.getNode("/prova/n", 1); setprop("/r", n.getType());"#,
        ),
        // In FG `getChild(nome, indice, crea=0)`: il secondo argomento è
        // l'**indice**, non "crea" (era l'errore della prima stesura).
        (
            "figlio",
            r#"var n = props.globals.getNode("/prova", 1); setprop("/r", n.getChild("n", 0).getName());"#,
        ),
        (
            "figli",
            r#"var n = props.globals.getNode("/prova", 1); setprop("/r", size(n.getChildren()));"#,
        ),
        (
            "initNode",
            r#"var n = props.globals.getNode("/prova", 1); setprop("/r", n.initNode("z", 1).getValue());"#,
        ),
        (
            "indice",
            r#"var n = props.globals.getNode("/prova/n", 1); setprop("/r", n.getIndex());"#,
        ),
        (
            "uguale",
            r#"var n = props.globals.getNode("/prova/n", 1); setprop("/r", n.equals(n));"#,
        ),
        (
            "nodeList",
            r#"setprop("/r", size(props.nodeList("/prova/n")));"#,
        ),
        // `wrapNode` vuole un **ghost** (`_getName(me._g, …)`), non un Node.
        (
            "wrapNode",
            r#"var w = props.wrapNode(_globals()); setprop("/r", w.getPath());"#,
        ),
        // Percorso **relativo**, come lo usa fgdata (nessun `..`).
        (
            "nodo-di-nodo",
            r#"var n = props.globals.getNode("/prova", 1); setprop("/r", n.getNode("n").getPath());"#,
        ),
    ];
    // `setlistener(..., initial=1)` in FG chiama la callback **subito**, non
    // alla fine del frame: `fgdata/Nasal/view.nas` ci conta (`m.reset()` legge
    // `me.list`, che la callback iniziale ha appena creato).
    rt.run_source(
        r#"setlistener("/prova/sync", func(n) setprop("/prova/sync-visto", 1), 1);
           setprop("/prova/sync-subito", getprop("/prova/sync-visto") == 1 ? 1 : 0);"#,
        "probe.nas",
    );
    if let Some(e) = rt.errors.last() {
        eprintln!("props.Node ROTTO -- setlistener iniziale: {e}");
    }
    eprintln!(
        "setlistener iniziale sincrono: {:?}",
        rt.prop_map().get("/prova/sync-subito")
    );

    let mut broken = Vec::new();
    for (name, src) in cases {
        rt.run_source(src, "probe.nas");
        if let Some(e) = rt.errors.last() {
            broken.push(format!("{name}: {e}"));
            rt.errors.clear();
        }
    }
    for b in &broken {
        eprintln!("props.Node ROTTO -- {b}");
    }
    assert!(broken.is_empty(), "membri rotti: {broken:#?}");
}
