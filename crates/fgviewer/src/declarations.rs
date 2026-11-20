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
    let engines = fg_sim::jsbsim::engine_count(&model, &systems);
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
    Declarations { values, engines }
}

/// Put the declared nodes in the tree, **before** the aircraft's scripts run.
pub fn seed(tree: &mut Tree, decl: &Declarations) {
    for (path, value) in &decl.values {
        tree.set(path, PropValue::Float(*value));
    }
}
