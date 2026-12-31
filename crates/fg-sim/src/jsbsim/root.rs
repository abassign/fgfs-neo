//! # Mechanism: the scratch root JSBSim expects
//!
//! JSBSim loads `<root>/aircraft/<name>/<name>.xml` and searches `<root>/engine`
//! and `<root>/systems`, so [`prepare_root`] rebuilds that layout in our cache
//! (symlinks only: the aircraft folder stays the single source of truth) and
//! writes the model **copy** JSBSim reads, with the renderer's own
//! `<input>`/`<output>` elements ([`with_inputs_and_outputs`]).
//!
//! FG reference: `FGFDMExec::LoadModel` reads `<input>`/`<output>` from the
//! aircraft config; the `--root` layout is JSBSim's own.
//!
//! Invariants: the aircraft's files are never written; the root is derived data
//! and is rebuilt from scratch at every start (leftovers would break `symlink`).
//!
//! Verified by: `root_layout_uses_symlinks_and_keeps_the_model_copy`,
//! `io_elements_go_inside_the_fdm_config`.
//!
//! Quarantine: the aircraft's `<output>` blocks are dropped — JS-02, see
//! [`super::compat::rewrite`].

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::compat::rewrite::without_outputs;
use super::config::{Config, init_xml};
use super::os::{cache_root, link_dir_xml, sanitize, symlink};

/// Scratch root of this run: `<cache>/<aircraft>-p<renderer pid>-<fdm>-<ctrl>`.
///
/// The owner's pid is **part of the label** so `ps` says who started that JSBSim
/// (two viewers of the same aircraft would otherwise be indistinguishable), and
/// the aircraft prefix is what [`kill_stale_jsbsim`] matches (C127).
pub fn root_dir(cfg: &Config) -> PathBuf {
    cache_root().join(format!(
        "{}-p{}-{}-{}",
        sanitize(&cfg.aircraft_name),
        std::process::id(),
        cfg.fdm_port,
        cfg.ctrl_port
    ))
}

/// Remove scratch roots of this aircraft whose owner is gone: a renderer killed
/// with a signal cannot clean up, and its directory would stay for ever.
pub(super) fn prune_dead_roots(aircraft: &str) {
    let prefix = format!("{}-p", sanitize(aircraft));
    let Ok(dir) = std::fs::read_dir(cache_root()) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(pid) = rest.split('-').next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
            log::debug!("FDM: root orfano {name} rimosso");
        }
    }
}

pub(super) fn root_log(cfg: &Config) -> PathBuf {
    root_dir(cfg).join("jsbsim.log")
}

/// Build the directory layout JSBSim expects, out of symlinks.
///
/// `<root>/aircraft/<name>/<name>.xml` is a copy of the model XML with the
/// renderer's `<input>`/`<output>` elements appended; everything else is
/// symlinked (the aircraft folder and FG's shared `Engines`/`Systems` stay the
/// single source of truth).
pub fn prepare_root(cfg: &Config) -> anyhow::Result<PathBuf> {
    let root = root_dir(cfg);
    prune_dead_roots(&cfg.aircraft_name);
    // The root is derived data: rebuild it every time. Leftovers from a
    // previous run (dangling symlinks to a deleted temp dir, a model of another
    // aircraft) would otherwise make `symlink()` fail with EEXIST.
    let _ = std::fs::remove_dir_all(&root);
    let aircraft = root.join("aircraft").join(&cfg.aircraft_name);
    std::fs::create_dir_all(&aircraft).with_context(|| format!("mkdir {}", aircraft.display()))?;
    std::fs::create_dir_all(root.join("engine"))?;
    std::fs::create_dir_all(root.join("systems"))?;

    // Aircraft folder: symlink every entry, then the model XML under the name
    // JSBSim loads. Directories (Systems/, Engine/, …) are symlinked whole.
    // **Never** symlink the model copy's own name: when the model file is
    // `<name>.xml` (MiG-15bis), writing the copy would follow the symlink and
    // overwrite the aircraft's XML in the user's folder (source of truth is
    // never written, contract).
    let model_copy = aircraft.join(format!("{}.xml", cfg.aircraft_name));
    if let Ok(entries) = std::fs::read_dir(&cfg.aircraft_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let target = aircraft.join(&name);
            if target == model_copy {
                continue;
            }
            if !target.exists() {
                symlink(&entry.path(), &target)?;
            }
        }
    }
    // Defensive: a leftover file/symlink at the copy path must not redirect the
    // write (a previous root layout could have created it).
    match std::fs::symlink_metadata(&model_copy) {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            std::fs::remove_file(&model_copy)
                .with_context(|| format!("rimozione {}", model_copy.display()))?;
        }
        _ => {}
    }
    let xml = std::fs::read_to_string(&cfg.model_xml)
        .with_context(|| format!("lettura {}", cfg.model_xml.display()))?;
    std::fs::write(&model_copy, with_inputs_and_outputs(&xml, cfg))
        .with_context(|| format!("scrittura {}", model_copy.display()))?;

    // Shared engines/systems from FG data, plus the aircraft's own systems.
    let generic = cfg.fgdata.join("Aircraft/Generic/JSBSim");
    link_dir_xml(&generic.join("Engines"), &root.join("engine"))?;
    link_dir_xml(&cfg.fgdata.join("Engines"), &root.join("engine"))?;
    link_dir_xml(&generic.join("Systems"), &root.join("systems"))?;
    link_dir_xml(&cfg.aircraft_dir.join("Systems"), &root.join("systems"))?;

    // FG's controls→FCS glue needs its input nodes to **exist when the model is
    // loaded**: in FG they are `FGControls`' tied properties (created before the
    // model runs), here nothing creates them, so JSBSim's `<output>` list drops
    // the column ("No node found for controls/engines/engine/throttle") and the
    // aircraft's own systems have no node to write — the engine stays at idle
    // whatever the autopilot asks (C169). `--property` does not help: FG's
    // JSBSim wrapper applies it only to names containing "simulation"
    // (`src/FDM/JSBSim/JSBSim.cpp`). A `<property>` declaration in a system does
    // create it, at load, before the outputs are set up.
    std::fs::write(
        root.join("systems/renderer-glue.xml"),
        glue_system(&cfg.glue_inputs, &cfg.glue_aliases),
    )?;
    std::fs::write(root.join("init.xml"), init_xml(&cfg.initial))?;
    Ok(root)
}

/// The model XML with the renderer's I/O elements: JSBSim reads `<input>` and
/// `<output>` from the aircraft config (`FGFDMExec::LoadModel`).
fn with_inputs_and_outputs(xml: &str, cfg: &Config) -> String {
    let (xml, dropped) = without_outputs(xml);
    if dropped > 0 {
        log::info!(
            "FDM: {dropped} blocchi <output> dell'aereo tolti dalla copia: sono liste di \
             log per JSBSim in piedi, con proprietà che crea FlightGear (il G91 elenca gli \
             strumenti PHI), e JSBSim si ferma al caricamento del modello"
        );
    }
    let xml = xml.as_str();
    // CSV property stream: one datagram per step with every animated property,
    // so nothing has to be polled (C106). JSBSim writes the sim time first, then
    // the `<property>` children in document order.
    // One `<output>` per rate class (or a single one carrying everything).
    let specs: Vec<(u16, u32, &Vec<String>)> = if cfg.streams.is_empty() {
        if cfg.stream_paths.is_empty() {
            Vec::new()
        } else {
            vec![(cfg.stream_port, cfg.rate_hz, &cfg.stream_paths)]
        }
    } else {
        cfg.streams
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| (s.port, s.rate_hz, &s.paths))
            .collect()
    };
    let mut stream = String::new();
    for (port, rate, paths) in specs {
        let mut props = String::new();
        for path in paths {
            props.push_str(&format!("        <property>{path}</property>\n"));
        }
        stream.push_str(&format!(
            "    <output name=\"127.0.0.1\" type=\"SOCKET\" port=\"{port}\" protocol=\"UDP\" rate=\"{rate}\">\n{props}    </output>\n"
        ));
    }
    // FG's controls→FCS glue: the system that *declares* its input nodes at load
    // (see `prepare_root`), so the CSV stream can resolve them.
    let _ = &cfg.glue_inputs;
    let elements = format!(
        "\n    <!-- renderer 2026 (C73/C106): state via FGNetFDM, commands via SOCKET, \
         animated properties via a CSV stream -->\n    \
         <input type=\"SOCKET\" port=\"{}\"/>\n    \
         <output name=\"127.0.0.1\" type=\"FLIGHTGEAR\" port=\"{}\" protocol=\"udp\" rate=\"{}\"/>\n{stream}",
        cfg.ctrl_port, cfg.fdm_port, cfg.rate_hz
    );
    // The glue's nodes must exist **before** the aircraft's systems are parsed:
    // in FG `FGControls` creates them, then the model loads and its
    // `<switch><output>/controls/…</output>` finds them. Creating them later
    // (or letting the FCS create them) leaves the switch writing a node the
    // stream does not publish (C169).
    let glue = if cfg.glue_inputs.is_empty() {
        String::new()
    } else {
        "\n    <system file=\"renderer-glue\"/><!-- renderer 2026: FG's control nodes, C169 -->\n"
            .to_string()
    };
    // After the opening tag of `<fdm_config>` — the *first child* of the model,
    // so the nodes exist before the aircraft's systems are parsed. (Slicing at
    // the first `>` of the file put it before `<fdm_config>`, outside the
    // document element: JSBSim answered "terminated with an unknown exception",
    // which the `tests/g91_throttle_glue.rs` diagnostic caught.)
    let with_glue = match xml.find("<fdm_config").and_then(|at| xml[at..].find('>')) {
        Some(at) => {
            let at = xml[..]
                .find("<fdm_config")
                .map(|start| start + at)
                .unwrap_or_default();
            format!("{}{}{}", &xml[..at + 1], glue, &xml[at + 1..])
        }
        None => xml.to_string(),
    };
    match with_glue.rfind("</fdm_config>") {
        Some(at) => format!("{}{}{}", &with_glue[..at], elements, &with_glue[at..]),
        None => with_glue,
    }
}

/// The `<system>` that creates the glue's input nodes, with FG's defaults (0).
/// The names keep the leading `/`: that is the node the aircraft's systems write
/// (FG's own tree), not the `/fdm/jsbsim/…` one a relative name would reach.
fn glue_system(properties: &[String], aliases: &[(String, String)]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\"?>\n<!-- renderer 2026: the nodes FlightGear creates for the aircraft (C169) -->\n<system name=\"renderer-glue\">\n",
    );
    for property in properties {
        out.push_str(&format!(
            "  <property value=\"0.0\">{property}</property>\n"
        ));
    }
    // FG aliases: copy the target into the alias node every step, so a model
    // that reads the alias (`aero/h-b_mac`) sees the same value FG gives it.
    for (i, (source, alias)) in aliases.iter().enumerate() {
        out.push_str(&format!("  <property value=\"0.0\">{alias}</property>\n"));
        out.push_str(&format!(
            "  <channel name=\"renderer-alias-{i}\">\n    <fcs_function name=\"renderer/alias-{i}\">\n      <function>\n        <product>\n          <property>{source}</property>\n          <value>1.0</value>\n        </product>\n      </function>\n      <output>{alias}</output>\n    </fcs_function>\n  </channel>\n"
        ));
    }
    out.push_str("</system>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsbsim::Initial;
    use crate::jsbsim::test_support::temp_dir;

    #[test]
    fn the_model_copy_never_overwrites_the_aircraft_model() {
        // The model file is `<name>.xml` itself (MiG-15bis): the scratch root
        // used to symlink it and then write the copy through the symlink,
        // mutating the aircraft folder at every run.
        let dir = temp_dir("model-copy");
        let aircraft = dir.join("AC");
        std::fs::create_dir_all(&aircraft).unwrap();
        let source = aircraft.join("AC.xml");
        let original = "<fdm_config name=\"AC\">\n  <flight_control name=\"f\"/>\n</fdm_config>\n";
        std::fs::write(&source, original).unwrap();
        let cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: dir.join("fgdata"),
            aircraft_dir: aircraft.clone(),
            aircraft_name: "AC".into(),
            model_xml: source.clone(),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            glue_inputs: Vec::new(),
            glue_aliases: Vec::new(),
            fdm_port: 5510,
            ctrl_port: 5511,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: Vec::new(),
            streams: Vec::new(),
        };
        let root = prepare_root(&cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
        let copy = root.join("aircraft/AC/AC.xml");
        let meta = std::fs::symlink_metadata(&copy).unwrap();
        assert!(meta.is_file() && !meta.file_type().is_symlink());
        assert!(std::fs::read_to_string(&copy).unwrap().contains("<input"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn io_elements_go_inside_the_fdm_config() {
        let cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: PathBuf::from("/fgdata"),
            aircraft_dir: PathBuf::from("/ac"),
            aircraft_name: "G91-R1B".into(),
            model_xml: PathBuf::from("/ac/G91-R1B-JSBSim.xml"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            glue_inputs: Vec::new(),
            glue_aliases: Vec::new(),
            fdm_port: 5510,
            ctrl_port: 5511,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: vec!["fcs/flap-pos-deg".to_string()],
            streams: Vec::new(),
        };
        let xml = with_inputs_and_outputs("<fdm_config>\n</fdm_config>\n", &cfg);
        assert!(xml.contains(r#"<input type="SOCKET" port="5511"/>"#));
        assert!(xml.contains(r#"type="FLIGHTGEAR" port="5510" protocol="udp" rate="128""#));
        // CSV property stream: one datagram per step with every animated property.
        assert!(xml.contains(r#"type="SOCKET" port="5513" protocol="UDP" rate="128""#));
        assert!(xml.contains("<property>fcs/flap-pos-deg</property>"));
        assert!(xml.trim_end().ends_with("</fdm_config>"));
    }

    #[test]
    fn root_layout_uses_symlinks_and_keeps_the_model_copy() {
        let dir = temp_dir("root");
        let aircraft = dir.join("aircraft-src");
        let fgdata = dir.join("fgdata");
        std::fs::create_dir_all(aircraft.join("Systems")).unwrap();
        std::fs::create_dir_all(fgdata.join("Aircraft/Generic/JSBSim/Engines")).unwrap();
        std::fs::create_dir_all(fgdata.join("Aircraft/Generic/JSBSim/Systems")).unwrap();
        std::fs::create_dir_all(fgdata.join("Engines")).unwrap();
        std::fs::write(
            aircraft.join("G91-R1B-JSBSim.xml"),
            "<fdm_config></fdm_config>",
        )
        .unwrap();
        std::fs::write(aircraft.join("Systems/my-system.xml"), "<x/>").unwrap();
        std::fs::write(
            fgdata.join("Aircraft/Generic/JSBSim/Engines/shared-engine.xml"),
            "<x/>",
        )
        .unwrap();

        let cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: fgdata.clone(),
            aircraft_dir: aircraft.clone(),
            aircraft_name: "TESTJSB".into(),
            model_xml: aircraft.join("G91-R1B-JSBSim.xml"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            glue_inputs: Vec::new(),
            glue_aliases: Vec::new(),
            fdm_port: 6610,
            ctrl_port: 6611,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: vec!["fcs/flap-pos-deg".to_string()],
            streams: Vec::new(),
        };
        let root = prepare_root(&cfg).expect("root JSBSim");
        let model = root.join("aircraft/TESTJSB/TESTJSB.xml");
        let text = std::fs::read_to_string(&model).unwrap();
        assert!(text.contains("<input type=\"SOCKET\""));
        assert!(root.join("aircraft/TESTJSB/Systems/my-system.xml").exists());
        assert!(root.join("engine/shared-engine.xml").exists());
        assert!(root.join("systems/my-system.xml").exists());
        assert!(root.join("init.xml").is_file());
        // The source folder is untouched (the model XML is a copy).
        assert_eq!(
            std::fs::read_to_string(aircraft.join("G91-R1B-JSBSim.xml")).unwrap(),
            "<fdm_config></fdm_config>"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
