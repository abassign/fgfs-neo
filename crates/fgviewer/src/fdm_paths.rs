//! # Mechanism: which properties this aircraft needs from the FDM
//!
//! The list the `<output>` streams carry, and therefore what the animations and
//! the aircraft's own scripts can read back as `/fdm/jsbsim/**`. It is built
//! from three sources, in this order:
//!
//! 1. **the animations** — every path a `<condition>`, a `<translate>`,
//!    `<rotate>` or an instrument reads (a part driven by a JSBSim value we do
//!    not publish simply never moves);
//! 2. **the aircraft's Nasal** — paths no animation touches (`propulsion/…/n1`
//!    for the start-up state machine, the bus voltages); without them `getprop`
//!    returns `nil` and the scripts stop;
//! 3. **the engine mirror** — FG's `/engines/engine[i]/…` glue (C155).
//!
//! Then two filters, both mandatory (measured on the G91, 2026-11-20):
//!
//! * `/gui/…` is the **scripts'** presentation state (the start-up message is a
//!   string): publishing it from the FDM overwrites it with 0 every frame (C152);
//! * only what the model **declares** goes to JSBSim: 135 of the G91's 517 paths
//!   are nodes its scripts create, and asking the FDM for them aborts its load
//!   (`fg_sim::jsbsim::keep_declared`).
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx` (`FGJSBsim::Run()` publishes
//! `/fdm/jsbsim/**`), `Nasal/load_modules.nas` for the script-owned nodes.
//!
//! Verified by: the run log (`FDM: N properties asked; … M are script-owned`)
//! and `--fdm-seconds`, which reports how many of them the process can read.

use std::collections::BTreeMap;
use std::path::Path;

use crate::nasal_fdm_reads;
use fg_assets::live::LiveModel;

//
// **Every** property the animations read, not just the `<condition>` ones:
// a `<translate>`/`<rotate>` driven by a JSBSim value that we never publish
// stays at its default, so the part either does not move or moves only when
// something else happens to touch it - the "jerky moving objects" report.
// The FDM is authoritative for these paths, so they are fetched even when the
// tree already has a (stale) value.
pub fn live_paths(
    live: Option<&LiveModel>,
    aircraft_dir: Option<&Path>,
    declared: &BTreeMap<String, f64>,
    engine_count: usize,
) -> Vec<String> {
    let mut paths: Vec<String> = live
        .as_ref()
        .map(|l| {
            let mut all = l.condition_paths();
            all.extend(l.animation_paths());
            all
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.starts_with("/fdm/jsbsim/"))
        .map(|p| p.trim_start_matches("/fdm/jsbsim/").to_string())
        .collect();
    // **Ciò che leggono gli script dell'aereo.** Le animazioni dichiarano le
    // proprietà JSBSim che disegnano; il Nasal dell'aereo ne legge altre che
    // nessuna animazione tocca (`propulsion/engine/n1|n2` per la macchina a
    // fasi dell'avviamento, le tensioni dei bus, …). Se non le pubblichiamo,
    // `getprop` torna `nil` e la regia si ferma: si raccolgono dai sorgenti.
    for path in aircraft_dir.map(nasal_fdm_reads).unwrap_or_default() {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    // Le tensioni dei bus: non le legge nessuna animazione, ma le legge
    // l'impianto elettrico dell'aereo (e da lì gli strumenti: senza tensione
    // i giroscopi restano in bandiera). Si pubblicano solo se il modello le
    // calcola davvero.
    for i in 0..3 {
        let path = format!("systems/electric/bus[{i}]/V");
        if declared.contains_key(&format!("/fdm/jsbsim/{path}")) && !paths.contains(&path) {
            paths.push(path);
        }
    }
    // The engine mirror (C155): the values FG copies onto
    // `/engines/engine[i]/…` come from these JSBSim properties, so they have
    // to travel in the stream (and therefore be classified).
    for path in fg_sim::jsbsim::engine_source_paths(engine_count) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    // `/gui/…` is the **scripts'** presentation state (the engine-start
    // message is a string): publishing it from the FDM overwrites that string
    // with the model's numeric 0 on every frame. C152 removed the seed, this
    // is the same rule for the stream.
    paths.retain(|path| !path.contains("/gui/"));
    // **Non chiedere a JSBSim ciò che non ha** (vedi
    // `fg_sim::jsbsim::keep_declared`): la lista viene dalle animazioni e da
    // ciò che gli script dell'aereo toccano, e JSBSim valida ogni
    // `<output>` *caricando il modello*, prima che esista un seed.
    fg_sim::jsbsim::keep_declared(declared, &mut paths);
    paths.sort();
    paths.dedup();
    paths
}
