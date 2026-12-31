//! # Mechanism: the G91 store stations (code -> JSBSim station type properties)
//!
//! The configurator's store code (`450`, `900`, `mk81`, …) is turned into the
//! `/fdm/jsbsim/systems/store/stations/*/type` values the aircraft's own
//! systems read; the mapping comes from `Systems/G91-store.xml`, which is data.
//!
//! Contract: input the store code, output the `(subtree, type)` pairs to set;
//! unknown codes select nothing (`Vec::new()`).

/// Station type per store, as assigned by the G91 configurator
/// (`Aircraft/.../Systems/G91-store.xml`). The external Mk81 rack uses its own
/// station pair; the other stores hang on the internal stations.
pub fn store_props(code: &str) -> Vec<(&'static str, &'static str)> {
    match code {
        "450" => vec![("dx/internal", "10"), ("sx/internal", "10")],
        "pan" => vec![("dx/internal", "11"), ("sx/internal", "11")],
        "900" => vec![("dx/internal", "12"), ("sx/internal", "12")],
        "mk81" => vec![
            ("dx/external", "20"),
            ("sx/external", "20"),
            ("dx/internal", "20"),
            ("sx/internal", "20"),
        ],
        "mk82" => vec![("dx/internal", "21"), ("sx/internal", "21")],
        _ => Vec::new(),
    }
}
