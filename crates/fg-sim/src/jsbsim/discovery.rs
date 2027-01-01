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
            // `<output>` blocks are logging lists, not declarations: JS-02 removes
            // them from the model copy (they name properties only FlightGear
            // creates), so their `<property>` entries must not become declarations
            // — doing so seeded 0 over the aircraft's `-set.xml` defaults and hid
            // nodes from JSBSim (MiG-15bis: `systems/canopy/serviceable` was
            // declared 0 instead of the set-file 1, so JSBSim aborted on RunIC).
            if node
                .ancestors()
                .any(|a| a.is_element() && a.tag_name().name() == "output")
            {
                continue;
            }
            // A component (`<switch name="fcs/x">`, `<lag_filter name=…>`) owns
            // an output node just like a `<property>` does: JSBSim ties it when
            // the model loads. Only inside `<flight_control>`/`<system>`: a
            // `name` elsewhere is an object name (`<pointmass name="Airbrake">`,
            // `<axis name="ROLL">`), not a property.
            if !NOT_A_NODE.contains(&node.tag_name().name())
                && is_in_control_section(&node)
                && let Some(name) = node.attribute("name")
                // `…/gui/…` is **not** skipped (C161): everything declared is
                // numeric (see `declared_property`), and the model's `/gui/` flag
                // nodes are read by the scripts at load — `phi.nas` reads
                // `systems/autopilot/gui/phi-heading-button-on-off` before
                // anything writes it, and a `nil` there killed its listener.
                && let Some(path) = full_path(name)
            {
                values.entry(path).or_insert(0.0);
            }
            // `<property>` is also an **operand** inside a function expression
            // (`<product><property>aero/qbar-psf</property>…`): it reads a node,
            // it does not declare one. Treating those as declarations seeded 0
            // over the aircraft defaults and hid real nodes from JSBSim
            // (MiG-15bis `gear/unit[0]/pos-norm-real` aborted RunIC).
            let operand = node
                .ancestors()
                .any(|a| a.is_element() && OPERAND_CONTAINERS.contains(&a.tag_name().name()));
            match node.tag_name().name() {
                "property" if !operand => {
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

/// Properties the model names only in its `<output>` logging lists.
///
/// JSBSim's stand-alone binary does not create these nodes, but the model's own
/// systems read them (MiG-15bis: `fcs/flap-torn`, `systems/canopy/serviceable`).
/// In FlightGear they exist in the shared tree; here the renderer creates them
/// (only if absent — the aircraft's `-set.xml` default wins) and seeds them into
/// the child process.
pub fn output_properties(model_xml: &Path, systems_dirs: &[PathBuf]) -> Vec<String> {
    use std::collections::BTreeSet;
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    while let Some((file, depth)) = pending.pop() {
        if seen.contains(&file) {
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
            match node.tag_name().name() {
                "property" => {
                    if node
                        .ancestors()
                        .any(|a| a.is_element() && a.tag_name().name() == "output")
                        && let Some((path, _)) = declared_property(&node)
                    {
                        out.insert(path);
                    }
                }
                "system" => {
                    let Some(name) = node.attribute("file") else {
                        continue;
                    };
                    if depth >= MAX_SYSTEM_DEPTH {
                        continue;
                    }
                    if let Some(path) = find_system(name, &file, systems_dirs) {
                        pending.push((path, depth + 1));
                    }
                }
                _ => {}
            }
        }
    }
    out.into_iter().collect()
}

/// Ancestors whose `<property>` children are function operands, not declarations.
const OPERAND_CONTAINERS: &[&str] = &[
    "function",
    "product",
    "sum",
    "difference",
    "quotient",
    "pow",
    "abs",
    "sin",
    "cos",
    "tan",
    "sqrt",
    "exp",
    "ln",
    "log",
    "max",
    "min",
    "condition",
];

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
    // A declaration is an `f64`: a script's **string** state is never declared
    // (the engine-start message is created by `initNode(..., "STRING")`), so
    // seeding a `/gui/` *number* cannot coerce it — and the model's own flags
    // there have to exist before the scripts (C161, C152).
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

/// The property **paths** the model reads from outside its own subtree
/// (`/controls/gear/gear-down`, `/instrumentation/altimeter/setting-inhg`, …),
/// sorted and deduplicated.
///
/// FlightGear and the FDM share one tree, so a model's `<default
/// value="/controls/gear/gear-down"/>` is a *reference* to the FG side and any
/// write there is seen by the physics. With a stand-alone JSBSim the only channel
/// is the control socket, so the bridge has to know which FG-side writes travel:
/// measured on the G91, 27 `/instrumentation`, 16 `/rendering`, 10 `/sim`,
/// 10 `/controls`, plus `/position`, `/velocities`, `/orientation`, `/autopilot`.
/// Without them the gear handle never reached the gear system and
/// `context/gears/on-ground` stayed 0 (C162).
///
/// The **whole path** is returned, not its first segment: `/sim` alone made every
/// write the scripts make under `/sim/**` (the G91's gauges, the livery, the
/// views) travel to JSBSim as junk nodes (C166). JSBSim's own subtree is not
/// listed — that one travels under the `/fdm/jsbsim/` prefix itself.
///
/// Only absolute references in **element text** and `value=` are collected: the
/// model's own relative names are its own `/fdm/jsbsim` subtree.
/// Absolute FG-side properties the model's own systems **write**
/// (`<output>/path</output>` text in a system). They are inputs from FG's point
/// of view and outputs from JSBSim's: the renderer must not feed them back (the
/// G91 altimeter writes `/instrumentation/altimeter/setting-inhg` from its own
/// knob, C249).
pub fn written_paths(model_xml: &Path, systems_dirs: &[PathBuf]) -> Vec<String> {
    use std::collections::BTreeSet;
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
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
            if node.has_tag_name("output")
                && let Some(text) = node.text()
            {
                let path = text.trim();
                if path.starts_with('/') && !path.contains(' ') {
                    out.insert(path.trim_end_matches('/').to_string());
                }
            }
            if node.has_tag_name("system")
                && let Some(name) = node.attribute("file")
                && depth < MAX_SYSTEM_DEPTH
                && let Some(path) = find_system(name, &file, systems_dirs)
            {
                pending.push((path, depth + 1));
            }
        }
    }
    out.into_iter().collect()
}

pub fn referenced_paths(model_xml: &Path, systems_dirs: &[PathBuf]) -> Vec<String> {
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    let add = |text: &str, paths: &mut Vec<String>| {
        let text = text.trim();
        let Some(rest) = text.strip_prefix('/') else {
            return;
        };
        let Some(first) = rest.split('/').next().filter(|r| !r.is_empty()) else {
            return;
        };
        // JSBSim's own subtree is handled by the `/fdm/jsbsim/` prefix itself.
        if first == "fdm" {
            return;
        }
        let path = text.trim_end_matches('/').to_string();
        // A `<default value="/controls/gear/brake-parking == 0">` carries a
        // JSBSim *expression*, not a node name: it can never match a write.
        if path.contains(' ') || path.contains('=') || path.contains('<') {
            return;
        }
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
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
            if let Some(value) = node.attribute("value") {
                add(value, &mut paths);
            }
            if let Some(text) = node.text() {
                add(text, &mut paths);
            }
            if node.has_tag_name("system")
                && let Some(name) = node.attribute("file")
                && depth < MAX_SYSTEM_DEPTH
                && let Some(path) = find_system(name, &file, systems_dirs)
            {
                pending.push((path, depth + 1));
            }
        }
    }
    paths.sort();
    paths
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

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
