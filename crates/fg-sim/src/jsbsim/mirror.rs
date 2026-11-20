//! # Mechanism: FG's engine group mirror
//!
//! FlightGear's FDM glue copies the engine state from JSBSim onto
//! `/engines/engine[i]/…` after every step (`FGJSBsim::Run()`), and the
//! aircraft's own tables read it back — some with an absolute path inside a
//! `<function>` (`ORPHEUS_MK_803.xml` drives its spool-up lookup from
//! `/engines/engine[0]/n1|n2`). A stand-alone JSBSim publishes the same numbers
//! as `propulsion/engine[i]/…`, so the bridge maps one onto the other
//! (C154/C155).
//!
//! Contract: the table is the **only** place the two spellings meet; every
//! source maps to exactly one target, and every target is seeded (`set` on
//! JSBSim's socket only writes existing leaves).
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx::Run()` (the copy), `FGJSBsim` getters.
//!
//! Verified by: `the_engine_mirror_names_match_flightgears`,
//! `the_engine_mirror_has_a_source_and_a_seeded_target_per_engine`.
//!
//! Quarantine: JS-05.

/// The FG-side engine values FlightGear's FDM glue copies from JSBSim
/// (`FGJSBsim::Run()`): `(FG name, JSBSim name, scale)`.
///
/// This is what the *aircraft* reads back. A model also reads some of them
/// **inside its own tables** with an absolute path (`ORPHEUS_MK_803.xml` drives
/// its spool-up lookup from `/engines/engine[0]/n1|n2`), so without this mirror
/// those tables see a constant 0 and the engine can never leave idle (C154).
///
/// Only the fields a **stand-alone** JSBSim exposes as properties are listed:
/// FG also writes `running`, `starter`, `cutoff`, `egt-degf`, `nozzle-pos-norm`, …
/// from C++ getters that have no property in the model.
pub const ENGINE_MIRROR: &[(&str, &str, f64)] = &[
    ("n1", "n1", 1.0),
    ("n2", "n2", 1.0),
    // FG spells thrust `thrust_lb`, JSBSim `thrust-lbs`.
    ("thrust_lb", "thrust-lbs", 1.0),
    ("fuel-flow-gph", "fuel-flow-rate-gph", 1.0),
    // `fuel-flow_pph` in FG, pounds **per second** in JSBSim.
    ("fuel-flow_pph", "fuel-flow-rate-pps", 3600.0),
];

/// The JSBSim paths (relative to `/fdm/jsbsim`) the mirror reads: they have to be
/// in the CSV stream, otherwise the bridge never sees the values.
pub fn engine_source_paths(count: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(count * ENGINE_MIRROR.len());
    for index in 0..count {
        for (_, source, _) in ENGINE_MIRROR {
            out.push(format!("propulsion/engine[{index}]/{source}"));
        }
    }
    out
}

/// The FG-side nodes (`/engines/engine[i]/…`, **absolute** for JSBSim) to seed
/// with 0 so the mirror's `set` finds a leaf to write.
pub fn engine_mirror_seeds(count: usize) -> Vec<(String, f64)> {
    let mut out = Vec::with_capacity(count * ENGINE_MIRROR.len());
    for index in 0..count {
        for (target, _, _) in ENGINE_MIRROR {
            out.push((format!("/engines/engine[{index}]/{target}"), 0.0));
        }
    }
    out
}

/// Where a streamed FDM value goes on the FG side of the engine, if anywhere:
/// `propulsion/engine[0]/n2` -> `("/engines/engine[0]/n2", 1.0)`.
pub fn engine_mirror_target(path: &str) -> Option<(String, f64)> {
    let rest = path.strip_prefix("propulsion/engine[")?;
    let (index, field) = rest.split_once("]/")?;
    // A non-numeric index is a different naming, not this mirror's business.
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (target, _, scale) = ENGINE_MIRROR
        .iter()
        .find(|(_, source, _)| *source == field)?;
    Some((format!("/engines/engine[{index}]/{target}"), *scale))
}

/// The tree entry a streamed JSBSim value produces on FG's side, already scaled
/// (`propulsion/engine[0]/fuel-flow-rate-pps`, 0.17 -> `/engines/engine[0]/fuel-flow_pph`, 612).
///
/// FG's glue does the same copy in `FGJSBsim::Run()`, so the tree gets the value
/// the aircraft reads; the FDM's own `/engines/…` node gets the *same* number,
/// because a model's tables read it with an absolute path (JS-05). One function,
/// one scaling: the two cannot drift.
pub fn engine_mirror_value(path: &str, value: f64) -> Option<(String, f64)> {
    let (target, scale) = engine_mirror_target(path)?;
    Some((target, value * scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_mirror_names_match_flightgears() {
        // The aircraft's own tables read `/engines/engine[0]/n1|n2`: the source
        // is the indexed JSBSim property, the target keeps FG's spelling.
        assert_eq!(
            engine_mirror_target("propulsion/engine[0]/n2"),
            Some(("/engines/engine[0]/n2".to_string(), 1.0))
        );
        assert_eq!(
            engine_mirror_target("propulsion/engine[2]/thrust-lbs"),
            Some(("/engines/engine[2]/thrust_lb".to_string(), 1.0))
        );
        // FG's `fuel-flow_pph`, JSBSim's pounds per second.
        assert_eq!(
            engine_mirror_target("propulsion/engine[0]/fuel-flow-rate-pps"),
            Some(("/engines/engine[0]/fuel-flow_pph".to_string(), 3600.0))
        );
        // Unindexed paths (the catalog's spelling) and foreign paths stay out.
        assert_eq!(engine_mirror_target("propulsion/engine/n1"), None);
        assert_eq!(engine_mirror_target("systems/canopy/position"), None);
        assert_eq!(engine_mirror_target("propulsion/engine[0]/nope"), None);
    }

    #[test]
    fn the_mirrored_value_is_scaled_once_for_both_sides() {
        // The tree entry and the FDM node carry the same number: the pps -> pph
        // factor is applied here, not at one of the two write sites.
        assert_eq!(
            engine_mirror_value("propulsion/engine[0]/fuel-flow-rate-pps", 0.1687531),
            Some((
                "/engines/engine[0]/fuel-flow_pph".to_string(),
                0.1687531 * 3600.0
            ))
        );
        assert_eq!(
            engine_mirror_value("propulsion/engine[0]/n1", 40.0),
            Some(("/engines/engine[0]/n1".to_string(), 40.0))
        );
        assert_eq!(engine_mirror_value("fcs/flap-pos-deg", 1.0), None);
        // The factor is applied exactly once: pps -> pph is 3600.
    }

    #[test]
    fn the_engine_mirror_has_a_source_and_a_seeded_target_per_engine() {
        let sources = engine_source_paths(2);
        assert_eq!(sources.len(), 2 * ENGINE_MIRROR.len());
        assert!(sources.contains(&"propulsion/engine[1]/n1".to_string()));
        let seeds = engine_mirror_seeds(2);
        assert!(seeds.contains(&("/engines/engine[1]/n2".to_string(), 0.0)));
        // Every seeded target is what a source maps to: one mechanism, no drift.
        for source in &sources {
            let (target, _) = engine_mirror_target(source).expect("source maps to a target");
            assert!(seeds.iter().any(|(path, _)| *path == target));
        }
    }
}
