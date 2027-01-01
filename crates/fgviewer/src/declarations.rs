//! # Mechanism: what the FDM declares, and when it must exist
//!
//! A JSBSim model owns a subtree of the property tree: loading it creates its
//! commands, integrators and instrument outputs (~1 800 nodes on the G91).
//! FlightGear does that **before** the aircraft's scripts run — `fg_init.cxx`,
//! `fgPostInitSubsystems()`: *"Initialize the Nasal interpreter. Do this last,
//! so that the loaded scripts see initialized state"*.
//!
//! Getting the order wrong is not cosmetic: a script that reads one of those
//! nodes with `getprop` gets `nil`, and in Nasal `nil` in arithmetic is an
//! error, not 0 — the callback dies. Measured 2026-11-20 on the G91: 954
//! properties at script time and 8 failed callbacks, then 2 779 and **1**.
//!
//! Contract:
//! * [`scan`] only **reads** the aircraft's XML (`<sim><aero>`, the model and its
//!   `<system file>` includes): no process is started, nothing is created;
//! * [`seed`] writes those nodes into the tree with the values the model
//!   declares, and is idempotent;
//! * `/gui/…` paths are skipped: that is the scripts' presentation state (a
//!   string), and seeding it as a number made every write coerce to 0 (C152).
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx::LoadModel`, `FGPropertyManager`.
//! Rules and traps: `docs/property-tree.md` §2.b, `docs/adr/0004` §5.

use std::collections::BTreeMap;
use std::path::Path;

use fg_props::{PropValue, Tree};

/// What the model declares, and how many engines it has.
#[derive(Debug, Default)]
pub struct Declarations {
    /// Absolute paths (`/fdm/jsbsim/…` or `/engines/engine[0]/n1`) → initial value.
    pub values: BTreeMap<String, f64>,
    pub engines: usize,
    /// The FG-side roots the model **reads** (`/controls`, `/gear`, …): writes
    /// there have to travel to the FDM child process (C162).
    pub roots: Vec<String>,
    /// Nodes the model names only in its `<output>` lists: JSBSim does not create
    /// them, but its systems read them (MiG-15bis `fcs/flap-torn`). Created in
    /// the tree only when absent, so the aircraft defaults are never overwritten.
    pub outputs: Vec<String>,
    /// Absolute FG-side paths the model's own systems write (`<output>/path</output>`):
    /// the renderer's instrument outputs must not be fed back over them (C249).
    pub written: Vec<String>,
}

/// Read the declarations of the aircraft's JSBSim model. Never starts anything.
pub fn scan(
    aircraft_xml: Option<&Path>,
    aircraft_root: Option<&Path>,
    fgdata: Option<&Path>,
) -> Declarations {
    let Some(xml) = aircraft_xml else {
        return Declarations::default();
    };
    let root = match aircraft_root {
        Some(root) => root.to_path_buf(),
        None => crate::default_aircraft_root(xml),
    };
    let Some(model) = fg_sim::jsbsim::model_xml_for(xml, &root) else {
        return Declarations::default();
    };
    let mut systems = vec![root.join("Systems")];
    if let Some(fg) = fgdata {
        systems.push(fg.join("Aircraft/Generic/JSBSim/Systems"));
    }
    let values: BTreeMap<String, f64> = fg_sim::jsbsim::declared_properties(&model, &systems)
        .into_iter()
        .collect();
    let outputs = fg_sim::jsbsim::output_properties(&model, &systems);
    let written = fg_sim::jsbsim::written_paths(&model, &systems);
    let engines = fg_sim::jsbsim::engine_count(&model, &systems);
    let roots = fg_sim::jsbsim::referenced_paths(&model, &systems);
    if !roots.is_empty() {
        log::info!(
            "FDM: the model reads {} FG-side paths: {}",
            roots.len(),
            roots.join(" ")
        );
    }
    if engines > 1 {
        log::info!(
            "FDM: {engines} motori nel modello: /engines/engine[0..{}] come in FG",
            engines - 1
        );
    }
    log::info!(
        "FDM: {} proprietà dichiarate da {} (create nell'albero prima degli script)",
        values.len(),
        model
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    Declarations {
        values,
        engines,
        roots,
        outputs,
        written,
    }
}

/// Put the declared nodes in the tree, **before** the aircraft's scripts run.
pub fn seed(tree: &mut Tree, decl: &Declarations) {
    for (path, value) in &decl.values {
        tree.set(path, PropValue::Float(*value));
    }
    // `<output>`-only nodes: JSBSim does not create them, but its systems read
    // them. Only when missing, so the `-set.xml` default (`serviceable = 1`)
    // stays in charge and is what gets seeded into the FDM.
    for path in &decl.outputs {
        if tree.get(path).is_none() {
            tree.set(path, PropValue::Float(0.0));
        }
    }
}

/// FG aliases under `/fdm/jsbsim/…` as `(source, target)` relative JSBSim
/// names: the aircraft's `-set.xml` aliases one FDM node onto another
/// (`<h-b_mac alias="/fdm/jsbsim/aero/h_b-mac-ft">`), and a stand-alone JSBSim
/// does not know FG aliases. A copy is added to `renderer-glue`.
pub fn jsbsim_aliases(tree: &Tree) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (path, target) in tree.aliases() {
        let Some(alias) = path.strip_prefix("/fdm/jsbsim/") else {
            continue;
        };
        let Some(source) = target.strip_prefix("/fdm/jsbsim/") else {
            continue;
        };
        if !alias.is_empty() && !source.is_empty() && alias != source {
            out.push((source.to_string(), alias.to_string()));
        }
    }
    out
}

/// The aircraft's state **before the FDM says anything**: FG publishes its own
/// group (`/orientation/*-deg`, `/position/*`, `/velocities/*`, the accelerations)
/// at startup, and the aircraft's initial listeners read it (C161).
///
/// The values come from the same initial condition the viewer was asked for
/// (`--at`/`--focus`), and the accelerations are the parked aircraft's: 1 g
/// through the pilot, 0 airspeed, standing on its gear. Everything here is
/// overwritten by the FDM's first state packet, so nothing invented survives.
pub fn fg_state(
    lat: f64,
    lon: f64,
    alt: f64,
    hdg: f64,
    aircraft_dir: &Path,
) -> Vec<(String, PropValue)> {
    let state = fg_sim::SimState {
        lat_deg: lat,
        lon_deg: lon,
        alt_m: alt,
        agl_m: 0.0,
        heading_deg: hdg,
        pitch_deg: 0.0,
        roll_deg: 0.0,
        gear_norm: 1.0,
        flap_norm: 0.0,
        vcas_kt: 0.0,
        climb_rate_fps: 0.0,
    };
    // **Typed**, not just numbers: FG creates these as bools, and a bool node is
    // what makes the aircraft's own `setprop(…, "true")` mean `true` instead of
    // `atof("true") == 0` (C163).
    let mut props: Vec<(String, PropValue)> = state
        .fg_props()
        .into_iter()
        .map(|(path, value)| (path, PropValue::Float(value)))
        .collect();
    // FG initialises this at options parsing (`Main/options.cxx`); the aircraft
    // JSBSim models read it with an absolute path (`/velocities/mach`).
    props.push(("/velocities/mach".to_string(), PropValue::Float(0.0)));
    props.push(("/accelerations/pilot-g".to_string(), PropValue::Float(1.0)));
    props.push((
        "/accelerations/pilot-gdamped".to_string(),
        PropValue::Float(1.0),
    ));
    // "Start on the ground", as the **aircraft's own** data defines it: the
    // G91's `-set.xml` carries a `<set-gear-down-script>` that does
    // `if(getprop("/sim/presets/onground")) { gear-down = true; brake-parking = 1 }`.
    // Current FG does not run that block (nothing references the tag any more),
    // but the state it describes is the one we place the aircraft in: on a
    // runway, wheels down. Without it the model's own gear system reports
    // `gear-down-status = 0`, `context/gears/on-ground` stays 0, and the
    // aircraft's take-off automation refuses to start (C162).
    props.push(("/sim/presets/onground".to_string(), PropValue::Bool(true)));
    props.push((
        "/controls/gear/gear-down".to_string(),
        PropValue::Bool(true),
    ));
    props.push((
        "/controls/gear/brake-parking".to_string(),
        PropValue::Bool(true),
    ));
    // FG sets this at startup and the aircraft's **module loader** builds its
    // include paths from it (`getprop("/sim/aircraft-dir") ~ "/Nasal/autopilot"`,
    // `load_modules.nas`): with `nil` the pilot assistant's file is never loaded
    // (C164).
    props.push((
        "/sim/aircraft-dir".to_string(),
        PropValue::String(aircraft_dir.to_string_lossy().as_ref().into()),
    ));
    props
}
