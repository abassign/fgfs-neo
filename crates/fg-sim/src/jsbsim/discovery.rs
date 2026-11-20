//! # Mechanism: what the aircraft's JSBSim model declares
//!
//! The model XML is data, and it owns things the property tree must contain
//! *before* the FDM runs: the FDM file itself (`/sim/aero` in the aircraft's
//! `-set.xml`), the property nodes its systems declare (following `<system
//! file="…">`) and the number of engines. All three are read, never assumed.
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx` (`LoadModel(…, "/sim/aero", …)`),
//! `FGPropertyManager` (a model's `<property>` becomes a tree node when the FDM
//! loads), `FGJSBsim::Run()` (one `/engines/engine[i]` group per engine).
//!
//! Contract: a missing file is not an error (a model may have no such part);
//! every returned path is **absolute** (`/fdm/jsbsim/…` or `/…`) and sorted.
//!
//! Verified by: `declared_properties_follow_the_system_includes`,
//! `engine_count_follows_the_propulsion_include`,
//! `the_jsbsim_model_is_the_aircraft_file_or_its_convention`,
//! `the_aero_of_the_set_file_names_the_fdm_of_each_variant`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many `<system file="…">` levels the declaration scan follows.
const MAX_SYSTEM_DEPTH: usize = 4;

/// The JSBSim model XML of an aircraft.
///
/// FlightGear names it in the aircraft's own `-set.xml`: `FDM/JSBSim/JSBSim.cxx`
/// calls `LoadModel(…, fgGetString("/sim/aero"), …)`, so `<aero>MD-11F-PW</aero>`
/// means `<aereo>/MD-11F-PW.xml`. That is the rule here too, because it is the
/// only one that tells the **variants of a model** apart (the MD-11 has four, each
/// with its own FDM). Then the two naming conventions used by older aircraft:
/// `<name>.xml` and `<name>-JSBSim.xml` next to the model
/// (`G91-R1B.xml` -> `G91-R1B-JSBSim.xml`).
///
/// A file that already is a JSBSim config (`<fdm_config>`) is used as is.
pub fn model_xml_for(aircraft_xml: &Path, aircraft_root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(aircraft_xml).unwrap_or_default();
    if text.contains("<fdm_config") {
        return Some(aircraft_xml.to_path_buf());
    }
    let stem = aircraft_xml
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .trim_end_matches("-set")
        .trim_end_matches("-common")
        .to_string();
    // 1. `<aero>` of the aircraft (FG's rule).
    if let Some(aero) = aero_name(aircraft_root, &stem)
        && let Some(fdm) = fdm_file(aircraft_root, &aero)
    {
        return Some(fdm);
    }
    // 2./3. naming conventions next to the model.
    for name in [format!("{stem}.xml"), format!("{stem}-JSBSim.xml")] {
        let candidate = aircraft_root.join(name);
        if candidate != aircraft_xml && is_fdm_config(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// A file is a JSBSim model when it holds `<fdm_config>` (an aircraft's *visual*
/// XML, which may carry the same name, is a `<PropertyList>`).
fn is_fdm_config(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 8192];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    String::from_utf8_lossy(&head[..read]).contains("<fdm_config")
}

/// `/sim/aero` of the set file belonging to `stem` (`MD-11F-PW-set.xml`), read
/// without following `include=` (every aircraft we know declares it in place;
/// the fallbacks above cover the rest).
fn aero_name(aircraft_root: &Path, stem: &str) -> Option<String> {
    let set_file = aircraft_root.join(format!("{stem}-set.xml"));
    let text = std::fs::read_to_string(&set_file).ok()?;
    let doc = roxmltree::Document::parse(&text).ok()?;
    doc.descendants()
        .filter(|n| n.has_tag_name("sim"))
        .find_map(|sim| {
            sim.children()
                .find(|n| n.has_tag_name("aero"))
                .and_then(|aero| aero.text())
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        })
}

/// `<root>/<aero>.xml` (or `<aero>` as written, when it carries the extension).
fn fdm_file(aircraft_root: &Path, aero: &str) -> Option<PathBuf> {
    let path = aircraft_root.join(aero);
    let candidates = if path.extension().is_some() {
        vec![path]
    } else {
        vec![path.with_extension("xml"), path]
    };
    candidates.into_iter().find(|c| is_fdm_config(c))
}

/// Properties the aircraft's JSBSim model **declares**, as `/fdm/jsbsim/…`
/// paths with their initial value.
///
/// A JSBSim model owns a subtree of the property tree: `<property
/// value="0.0">systems/airbrake/automatic-cmd</property>` in the model XML and
/// in every `<system file="…">` it includes. In FlightGear those nodes exist as
/// soon as the FDM is loaded (they are the model's commands, integrators and
/// instrument outputs), and the aircraft's animations and `<condition>`s read
/// them: a path we never create looks like "the property is missing" and the
/// piece stays hidden.
///
/// The declaration carries no value for the state a model only names
/// (`<property>fcs/aileron-left-rad</property>`): JSBSim creates those at zero,
/// which is what [`declared_property`] returns.
///
/// `systems_dirs` are the `Systems/` folders JSBSim searches for `<system
/// file>` (the aircraft's own one and FG's shared
/// `Aircraft/Generic/JSBSim/Systems`).
pub fn declared_properties(model_xml: &Path, systems_dirs: &[PathBuf]) -> Vec<(String, f64)> {
    use std::collections::BTreeMap;
    let mut values: BTreeMap<String, f64> = BTreeMap::new();
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    while let Some((file, depth)) = pending.pop() {
        if seen.contains(&file) {
            continue;
        }
        seen.push(file.clone());
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                log::debug!(
                    "JSBSim: dichiarazioni di {} non lette ({e})",
                    file.display()
                );
                continue;
            }
        };
        let doc = match roxmltree::Document::parse(&text) {
            Ok(doc) => doc,
            Err(e) => {
                log::warn!("JSBSim: {} non è XML valido ({e})", file.display());
                continue;
            }
        };
        for node in doc.descendants().filter(|n| n.is_element()) {
            // A component (`<switch name="fcs/x">`, `<lag_filter name=…>`) owns
            // an output node just like a `<property>` does: JSBSim ties it when
            // the model loads. Only inside `<flight_control>`/`<system>`: a
            // `name` elsewhere is an object name (`<pointmass name="Airbrake">`,
            // `<axis name="ROLL">`), not a property.
            if !NOT_A_NODE.contains(&node.tag_name().name())
                && is_in_control_section(&node)
                && let Some(name) = node.attribute("name")
                // `…/gui/…` is the aircraft's **own** presentation state (the
                // engine-start message, the panel read-outs): scripts own it and
                // write strings into it. Seeding it as a number made every write
                // coerce to 0, so the message never appeared (C152).
                && !name.contains("/gui/")
                && let Some(path) = full_path(name)
            {
                values.entry(path).or_insert(0.0);
            }
            match node.tag_name().name() {
                "property" => {
                    if let Some((path, value)) = declared_property(&node) {
                        values.insert(path, value);
                    }
                }
                "system" => {
                    let Some(name) = node.attribute("file") else {
                        continue; // definition in place, no file to follow
                    };
                    if depth >= MAX_SYSTEM_DEPTH {
                        continue;
                    }
                    match find_system(name, &file, systems_dirs) {
                        Some(path) => pending.push((path, depth + 1)),
                        None => log::debug!("JSBSim: sistema {name:?} non trovato"),
                    }
                }
                _ => {}
            }
        }
    }
    values.into_iter().collect()
}

/// Elements that carry a `name` which is **not** a property node: the model's
/// own structure, the function/table definitions and the components' arguments.
const NOT_A_NODE: &[&str] = &[
    "fdm_config",
    "fileheader",
    "system",
    "channel",
    "function",
    "table",
    "tableData",
    "independentVar",
    "dependentVar",
    "property",
    "input",
    "output",
    "test",
    "default",
    "condition",
    "value",
    "min",
    "max",
    "range",
    "clipto",
];

/// Is this element inside a `<flight_control>` or a `<system>`? There the `name`
/// attribute *is* the property path; in `<aerodynamics>`/`<mass_balance>` it is
/// an object name.
fn is_in_control_section(node: &roxmltree::Node) -> bool {
    node.ancestors()
        .any(|a| a.is_element() && matches!(a.tag_name().name(), "flight_control" | "system"))
}

/// A declared name -> property path: absolute when it starts with `/` (JSBSim
/// writes those in the FG tree, e.g. `<switch name="/sim/sound/atc/enabled">`),
/// otherwise relative to the FDM's own subtree.
fn full_path(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/fdm/jsbsim/{name}")
    })
}

/// One `<property>` declaration: its path (the element text, or `name=`) and the
/// value (`value=`, a `<value>` child, or 0.0 when the model only names it).
fn declared_property(node: &roxmltree::Node) -> Option<(String, f64)> {
    let declared = node
        .attribute("name")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| node.text().map(str::trim).map(str::to_string))?;
    // `…/gui/…` is the aircraft's own presentation state, written by its scripts
    // (the engine-start message is a **string**): seeding it as a number made
    // every write coerce to 0 (C152).
    if declared.contains("/gui/") {
        return None;
    }
    let path = full_path(&declared)?;
    let raw = node.attribute("value").map(str::to_string).or_else(|| {
        node.children()
            .find(|c| c.is_element() && c.tag_name().name() == "value")
            .and_then(|c| c.text().map(|t| t.trim().to_string()))
    });
    let value = match raw.as_deref() {
        Some("true") => 1.0,
        Some("false") | None => 0.0,
        Some(text) => match text.parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                log::debug!("JSBSim: {path} = {text:?} non numerico, uso 0");
                0.0
            }
        },
    };
    Some((path, value))
}

/// How many engines the aircraft's JSBSim model has.
///
/// FlightGear publishes one `/engines/engine[i]/…` group per engine
/// (`FGJSBsim::Run()` loops over `Propulsion->GetNumEngines()`), so the renderer
/// has to know the same number: it has to create those nodes (JSBSim's input
/// socket only writes **existing** leaves) and fill them while it runs. The
/// count comes from the model's own `<propulsion>` block, following `file=`
/// includes, exactly like the property declarations.
///
/// Note that JSBSim *names* the indexed properties `propulsion/engine[i]/…`
/// while its catalog printer (and `getPath()`) elides `[0]`: the aircraft
/// `G91-R1B_HD` looked as if it had an engine without an index, and that
/// misreading produced a wrong overlay patch (C155).
pub fn engine_count(model_xml: &Path, systems_dirs: &[PathBuf]) -> usize {
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut engines = 0usize;
    while let Some((file, depth)) = pending.pop() {
        if seen.contains(&file) || depth > MAX_SYSTEM_DEPTH {
            continue;
        }
        seen.push(file.clone());
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(doc) = roxmltree::Document::parse(&text) else {
            continue;
        };
        for node in doc.descendants().filter(|n| n.is_element()) {
            if node.tag_name().name() != "propulsion" {
                continue;
            }
            match node.attribute("file") {
                // `<propulsion file="Systems/…">`: the engines are there.
                Some(name) => {
                    if let Some(path) = find_system(name, &file, systems_dirs) {
                        pending.push((path, depth + 1));
                    }
                }
                // Defined in place: count this block's engines.
                None => {
                    engines += node
                        .children()
                        .filter(|c| c.is_element() && c.tag_name().name() == "engine")
                        .count();
                }
            }
        }
    }
    engines
}

/// `<system file="X">` -> the file JSBSim loads: next to the including model,
/// then in its `Systems/`, then in the shared ones.
fn find_system(name: &str, from: &Path, systems_dirs: &[PathBuf]) -> Option<PathBuf> {
    let file = if name.ends_with(".xml") {
        name.to_string()
    } else {
        format!("{name}.xml")
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = from.parent() {
        candidates.push(parent.join(&file));
        candidates.push(parent.join("Systems").join(&file));
    }
    candidates.extend(systems_dirs.iter().map(|d| d.join(&file)));
    candidates.into_iter().find(|p| p.is_file())
}

/// Keep only the paths the model itself declares, and say how many it dropped.
///
/// Callers build the list of properties to stream from the **animations and the
/// aircraft's scripts**, which between them touch plenty of nodes that the model
/// does not own: the G91's `Nasal/load_modules.nas` creates
/// `systems/autopilot/landing-PID-ki` with `props.globals.initNode`, and the
/// autopilot writes it every frame. Measured 2026-11-20: of 517 paths the G91
/// needs, 135 are script-owned and 58 of the 77 names JSBSim complained about
/// appear **nowhere** in its XML.
///
/// This matters because JSBSim validates every `<output>` property **while
/// loading the model**, before any `--property` seed can exist: one path it
/// cannot resolve aborts the FDM, and the seed discovery then spends its time
/// on a property the model never wanted. Asking only for what the model
/// declares is the difference between "the G91 cannot run on its own" and "it
/// starts on the first try".
///
/// `declared` is [`declared_properties`] as a map; `paths` are JSBSim-relative
/// (`fcs/flap-pos-deg`) or absolute (`/engines/engine[0]/n1`).
pub fn keep_declared(declared: &BTreeMap<String, f64>, paths: &mut Vec<String>) -> usize {
    let asked = paths.len();
    paths.retain(|path| {
        declared.contains_key(path) || declared.contains_key(&format!("/fdm/jsbsim/{path}"))
    });
    let dropped = asked - paths.len();
    if dropped > 0 {
        log::info!(
            "FDM: {asked} properties asked; {} are declared by the model, {dropped} are \
             script-owned (not requested from the FDM)",
            paths.len()
        );
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsbsim::test_support::temp_dir;

    #[test]
    fn only_the_declared_paths_are_asked_of_the_fdm() {
        // A model with two of the model's own nodes and one script-owned name
        // (the G91's autopilot case): asking the FDM for the script's node
        // aborts its load, so it must not travel.
        let declared: std::collections::BTreeMap<String, f64> = [
            ("/fdm/jsbsim/fcs/flap-pos-deg".to_string(), 0.0),
            ("/engines/engine[0]/n1".to_string(), 0.0),
        ]
        .into_iter()
        .collect();
        let mut asked = vec![
            "fcs/flap-pos-deg".to_string(),
            "systems/autopilot/landing-PID-ki".to_string(),
            "/engines/engine[0]/n1".to_string(),
        ];
        assert_eq!(keep_declared(&declared, &mut asked), 1);
        assert_eq!(
            asked,
            vec![
                "fcs/flap-pos-deg".to_string(),
                "/engines/engine[0]/n1".to_string()
            ]
        );
        // Nothing declared: nothing asked (and no panic).
        let mut none = vec!["fcs/flap-pos-deg".to_string()];
        assert_eq!(keep_declared(&Default::default(), &mut none), 1);
        assert!(none.is_empty());
    }

    #[test]
    fn engine_count_follows_the_propulsion_include() {
        // Same layout as `G91-R1B_HD`: `<propulsion file="Systems/…">` with one
        // turbine and four JATO rockets.
        let dir = temp_dir("engines");
        std::fs::write(
            dir.join("prova-JSBSim.xml"),
            r#"<fdm_config name="prova">
                 <propulsion file="Systems/prova-propulsion"/>
               </fdm_config>"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("Systems")).unwrap();
        std::fs::write(
            dir.join("Systems/prova-propulsion.xml"),
            r#"<propulsion>
                 <engine file="A"><thruster file="direct"/></engine>
                 <engine file="B"><thruster file="direct"/></engine>
                 <engine file="C"><thruster file="direct"/></engine>
               </propulsion>"#,
        )
        .unwrap();
        let model = dir.join("prova-JSBSim.xml");
        assert_eq!(engine_count(&model, &[]), 3);
        // An unreachable include is not a number of engines.
        std::fs::remove_file(dir.join("Systems/prova-propulsion.xml")).unwrap();
        assert_eq!(engine_count(&model, &[]), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declared_properties_follow_the_system_includes() {
        // A JSBSim model owns its subtree: what it declares has to reach the
        // property tree, includes included (`<system file="...">`).
        let dir = temp_dir("declared");
        let systems = dir.join("Systems");
        std::fs::create_dir_all(&systems).unwrap();
        std::fs::write(
            dir.join("AC-JSBSim.xml"),
            r#"<fdm_config name="AC">
                 <property value="0.25">fcs/elevator-cmd-norm</property>
                 <property>fcs/aileron-left-rad</property>
                 <system file="AC-gear"/>
                 <system file="nowhere"/>
               </fdm_config>"#,
        )
        .unwrap();
        std::fs::write(
            systems.join("AC-gear.xml"),
            r#"<system name="Gear">
                 <property value="1.0">gear/gear-down</property>
                 <property value="true">gear/locked</property>
                 <property name="gear/last"><value>3.5</value></property>
               </system>"#,
        )
        .unwrap();
        let declared =
            declared_properties(&dir.join("AC-JSBSim.xml"), std::slice::from_ref(&systems));
        let get = |path: &str| declared.iter().find(|(p, _)| p == path).map(|(_, v)| *v);
        // The FDM subtree, both declaration forms and the bare name (zero).
        assert_eq!(get("/fdm/jsbsim/fcs/elevator-cmd-norm"), Some(0.25));
        assert_eq!(get("/fdm/jsbsim/fcs/aileron-left-rad"), Some(0.0));
        // The include is read, `<value>` children and booleans as well.
        assert_eq!(get("/fdm/jsbsim/gear/gear-down"), Some(1.0));
        assert_eq!(get("/fdm/jsbsim/gear/locked"), Some(1.0));
        assert_eq!(get("/fdm/jsbsim/gear/last"), Some(3.5));
        assert_eq!(declared.len(), 5);
        // Sorted, so the log and the tests do not depend on file order.
        assert!(declared.windows(2).all(|w| w[0].0 < w[1].0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_jsbsim_model_is_the_aircraft_file_or_its_convention() {
        let dir = temp_dir("modelxml");
        // `<name>.xml` next to `<name>-JSBSim.xml`: the convention wins.
        let aircraft = dir.join("AC.xml");
        std::fs::write(&aircraft, "<PropertyList></PropertyList>").unwrap();
        assert_eq!(model_xml_for(&aircraft, &dir), None);
        let jsb = dir.join("AC-JSBSim.xml");
        std::fs::write(&jsb, "<fdm_config/>").unwrap();
        assert_eq!(model_xml_for(&aircraft, &dir), Some(jsb.clone()));
        // A file that already is a JSBSim config is used as is.
        assert_eq!(model_xml_for(&jsb, &dir), Some(jsb));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_aero_of_the_set_file_names_the_fdm_of_each_variant() {
        let dir = temp_dir("aero");
        // The MD-11 case: four variants in one folder, each with its own FDM.
        let set = |aero: &str| {
            format!(
                "<PropertyList include=\"common.xml\"><sim><aero>{aero}</aero>\n<flight-model>jsb</flight-model></sim></PropertyList>"
            )
        };
        std::fs::write(dir.join("J-1-set.xml"), set("J-1")).unwrap();
        std::fs::write(dir.join("J-2-set.xml"), set("J-2")).unwrap();
        std::fs::create_dir_all(dir.join("Models")).unwrap();
        let model = dir.join("Models/J-1.xml");
        std::fs::write(&model, "<PropertyList></PropertyList>").unwrap();
        let fdm1 = dir.join("J-1.xml");
        let fdm2 = dir.join("J-2.xml");
        std::fs::write(&fdm1, "<fdm_config/>").unwrap();
        std::fs::write(&fdm2, "<fdm_config/>").unwrap();
        assert_eq!(model_xml_for(&model, &dir), Some(fdm1));
        // The same folder, the other variant: `/sim/aero` decides.
        let model2 = dir.join("Models/J-2.xml");
        std::fs::write(&model2, "<PropertyList></PropertyList>").unwrap();
        assert_eq!(model_xml_for(&model2, &dir), Some(fdm2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
