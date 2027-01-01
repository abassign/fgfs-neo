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
//! * the nodes the aircraft's scripts **create themselves**
//!   (`props.globals.initNode("fdm/jsbsim/…")`) are the scripts' own, not the
//!   model's: JSBSim cannot resolve them (it does not have them), and asking for
//!   them only fills its log (C158).
//!
//! Nothing else is filtered. The model's XML is **not** the list of what JSBSim
//! has: `propulsion/engine[0]/n1|n2`, `gear/wow`, `position/h-sl-ft` are
//! computed by the FDM and never declared by the aircraft, and dropping them
//! left the G91's start machine reading `nil` and dying (C158). JSBSim drops the
//! properties it cannot resolve and the streams are realigned by label
//! (`fg_sim::jsbsim::stream`), so the datagram stays consistent either way.
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx` (`FGJSBsim::Run()` publishes
//! `/fdm/jsbsim/**`), `Nasal/load_modules.nas` for the script-owned nodes.
//!
//! Verified by: `the_scripts_own_what_they_init`, the run log (`FDM: N
//! properties asked (M of them created by the scripts)`) and `--fdm-seconds`,
//! which reports how many of them the process can read.

use std::collections::BTreeMap;
use std::path::Path;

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
            // I driver delle luci: li calcola l'FDM (l'impianto di illuminazione
            // dell'aereo) e li legge solo il renderer, quindi nessuna animazione
            // li nomina (C177).
            all.extend(l.light_paths());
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
    // FG's controls→FCS glue (C169): the aircraft's systems write `controls/…`
    // and JSBSim's engine reads `fcs/…-cmd-norm`; in FG the two are the same
    // tree, here the copy is ours (`fg_sim::jsbsim::glue`), so those controls
    // must travel in the stream.
    for path in fg_sim::jsbsim::glue::sources(engine_count) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    // Mach: JSBSim computes it (`velocities/mach`), FG publishes it and the
    // aircraft's ASI Mach needle / autopilot read it.
    if !paths.iter().any(|p| p == "velocities/mach") {
        paths.push("velocities/mach".to_string());
    }
    // The engine mirror (C155): the values FG copies onto
    // `/engines/engine[i]/…` come from these JSBSim properties, so they have
    // to travel in the stream (and therefore be classified).
    for path in fg_sim::jsbsim::engine_source_paths(engine_count) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    // `/gui/…` is **not** filtered out any more (C161). C152 feared that a
    // streamed `/gui/` value would overwrite the scripts' string with the model's
    // 0 — but the overlay already puts the script's copy back last
    // (`…/gui/…`, `window.rs`), and dropping the whole subtree left real model
    // properties out: `phi.nas` reads
    // `systems/autopilot/gui/phi-heading-button-on-off` on its **initial**
    // listener and got `nil` ("nil used in numeric context") on every start.
    // **I nodi che gli script creano da sé non si chiedono al FDM** (C158): sono
    // dello script, JSBSim non li ha, e ogni nome non risolto è una riga di
    // errore nel suo log. Tutto il resto si chiede e JSBSim scarta ciò che non
    // ha: i flussi si riallineano per etichetta (`fg_sim::jsbsim::stream`).
    let owned = aircraft_dir.map(nasal_fdm_owned).unwrap_or_default();
    let script_owned = paths
        .iter()
        .filter(|p| owned.iter().any(|o| o == *p))
        .count();
    if script_owned > 0 {
        paths.retain(|path| !owned.iter().any(|o| o == path));
        log::info!(
            "FDM: {} properties asked ({script_owned} of them created by the scripts)",
            paths.len() + script_owned
        );
    }
    // PROBE temporaneo (da rimuovere)
    for p in [
        "systems/autopilot/speed-pid-output-throttle",
        "systems/autopilot/speed-pid-output-throttle-lag",
        "controls/engines/engine[0]/throttle",
        "systems/autopilot/speed-throttle-active",
    ] {
        if !paths.contains(&p.to_string()) {
            paths.push(p.to_string());
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// The `/fdm/jsbsim/**` paths the aircraft's **Nasal** reads, as relative JSBSim
/// paths (`propulsion/engine/n2`, `systems/electric/bus[0]/V`, …).
///
/// A scan of the quoted literals in the aircraft's `.nas` files: it is the same
/// "publish what the aircraft reads" rule the animations already follow — the
/// difference is that a script's read is invisible to the animation plan, and a
/// `nil` there stops a whole procedure (C153).
pub fn nasal_fdm_reads(aircraft_dir: &Path) -> Vec<String> {
    // Two markers, not one: `getprop("fdm/jsbsim/…")` and
    // `getNode("fdm/jsbsim/…", 1)` are reads, `setprop` is a command
    // ([`nasal_fdm_written`]). Scanning the bare path used to pull both in and
    // then **truncate** the list at 256 — which silently dropped
    // `systems/electric/inv-primary/V`, the voltage the start procedure waits
    // for (C159).
    let mut paths = nasal_fdm_literals(aircraft_dir, "getprop(\"fdm/jsbsim/", 512);
    for path in nasal_fdm_literals(aircraft_dir, "getNode(\"fdm/jsbsim/", 512) {
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// The `/fdm/jsbsim/**` paths the aircraft's **scripts write**, as relative
/// JSBSim paths.
///
/// A `setprop("fdm/jsbsim/systems/electric/bus[2]/primary-inverter/sw", 1)` in
/// the aircraft's Nasal is a **command** to the physics, not telemetry from it:
/// it has to travel to the FDM child process (JS-07). That includes the paths
/// the FDM also publishes, which is where it used to get lost (C159).
pub fn nasal_fdm_written(aircraft_dir: &Path) -> Vec<String> {
    nasal_fdm_literals(aircraft_dir, "setprop(\"fdm/jsbsim/", 512)
}

/// The `/fdm/jsbsim/**` paths the aircraft's **script** creates itself
/// (`props.globals.initNode("fdm/jsbsim/…", …)`), as relative JSBSim paths.
///
/// In FG those nodes are the scripts' own state (`load_modules.nas`, the PHI and
/// autopilot namespaces): the FDM has no such property, so asking it to stream
/// one only earns a "No property by the name … has been defined" line (C158).
pub fn nasal_fdm_owned(aircraft_dir: &Path) -> Vec<String> {
    nasal_fdm_literals(aircraft_dir, "initNode(\"fdm/jsbsim/", 512)
}

/// Is this a path JSBSim can resolve, or a fragment of a Nasal expression?
///
/// The scan takes quoted literals, so string concatenation leaks in:
/// `"systems/gauges/PHI/convergency/route-" ~ i` yields `…/route-`, and
/// `"systems/gauges/radio/com1/chann/data["` yields an unterminated index.
/// JSBSim parses a `<output>` name with its own node-path reader and **throws**
/// on those (an "unknown exception" that kills the FDM at load, C158), so they
/// never travel.
fn plausible_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 120 || path.ends_with(['-', '.', '/', '[']) {
        return false;
    }
    let mut depth = 0i32;
    for c in path.chars() {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/') => {}
            _ => return false,
        }
    }
    depth == 0
}

/// Quoted `/fdm/jsbsim/…` literals that follow `marker` in every `.nas` file of
/// the aircraft (the marker's own trailing part is not part of the path).
fn nasal_fdm_literals(aircraft_dir: &Path, marker: &str, cap: usize) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![aircraft_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("nas") {
                files.push(path);
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (idx, _) in text.match_indices(marker) {
            let rest = &text[idx + marker.len()..];
            let end = rest
                .find(|c: char| {
                    !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '[' | ']' | '/' | '.'))
                })
                .unwrap_or(rest.len());
            let path = rest[..end].trim_end_matches(['.', '/']).to_string();
            if !plausible_path(&path) {
                continue;
            }
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.truncate(cap);
    out
}

/// Does the FDM read this path? ([`Declarations::roots`] lists what its model
/// references on the FG side.)
///
/// Two details, both measured: the comparison is on the **whole path**, so a
/// write under `/sim/G91/gauge/…` no longer travels just because the model reads
/// `/sim/time/elapsed-sec` (C166); and it ignores the `[n]` index, because a
/// model writes `/controls/engines/engine/throttle` for all engines while the
/// tree holds `/controls/engines/engine[0]/throttle` — JSBSim resolves the index
/// itself.
pub fn references(path: &str, roots: &[String]) -> bool {
    let plain = without_indices(path);
    roots.iter().any(|root| {
        let root = without_indices(root);
        plain == root || plain.starts_with(&format!("{root}/"))
    })
}

/// `…/engine[0]/throttle` → `…/engine/throttle` (see [`references`]).
fn without_indices(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut depth = 0usize;
    for c in path.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Which of the scripts' writes must travel to the FDM child process.
///
/// The rule (JS-07): what the aircraft's Nasal writes under `/fdm/jsbsim/**` is
/// a command — the switches, the throttles, the start sequence. Two things do
/// **not** travel:
///
/// * strings (the presentation state is not a physical quantity);
/// * the values the FDM itself publishes ([`fdm_paths`]), because sending them
///   back is a rimbalzo of what just arrived…
///
/// …except when the aircraft's own scripts write that path: then it is a
/// **command** on a node the FDM also reports (`bus[2]/primary-inverter/sw` is
/// declared by the model and streamed as telemetry), and dropping it left the
/// G91's start procedure at phase 12 forever: the inverter switch never closed
/// and the aircraft waited for a voltage that could not come (C159).
///
/// `written` are the paths as the Nasal tree has them (`/fdm/jsbsim/…`).
pub fn forwarded_writes(
    written: &[(String, fg_props::PropValue)],
    outputs: &[String],
    commands: &[String],
    roots: &[String],
) -> Vec<(String, f64)> {
    let mut batch: Vec<(String, f64)> = Vec::new();
    for (path, value) in written {
        if matches!(value, fg_props::PropValue::String(_)) {
            continue;
        }
        // The FDM's own subtree goes under its name; a root the model reads
        // (`/controls/gear/gear-down`) goes as the absolute path it wrote —
        // the same names share one tree in FG (C162).
        let (tail, absolute) = match path.strip_prefix("/fdm/jsbsim/") {
            Some(tail) => (tail, false),
            None if references(path, roots) => (path.as_str(), true),
            None => continue,
        };
        if !absolute {
            let published = outputs.iter().any(|o| o == tail);
            let command = commands.iter().any(|c| c == tail);
            if published && !command {
                continue;
            }
        }
        let link_path = if absolute {
            path.clone()
        } else {
            tail.to_string()
        };
        batch.push((link_path, value.as_f64()));
    }
    batch
}

/// `eval <hex>`: the control socket's line protocol splits on whitespace, so a
/// whole Nasal script (a dialog button's `<binding><script>`) has to travel
/// encoded (C164). Hex instead of base64: ten lines, no dependency.
pub fn from_hex(text: &str) -> Option<String> {
    if text.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = text
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// The mirror of [`from_hex`], for the test.
#[cfg(test)]
fn to_hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aircraft(tag: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fgviewer-fdmpaths-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(dir.join("Nasal")).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join("Nasal").join(name), text).unwrap();
        }
        dir
    }

    #[test]
    fn the_scripts_own_what_they_init() {
        // The G91's `load_modules.nas` / `engine_starter.nas` shape: one node the
        // script creates (not the FDM's) and one it reads (the FDM computes it).
        let dir = aircraft(
            "owned",
            &[(
                "start.nas",
                r#"
                var a = props.globals.initNode("fdm/jsbsim/systems/starter/gui/autostart-is-active",0,"INT");
                var n1 = getprop("fdm/jsbsim/propulsion/engine[0]/n1");
            "#,
            )],
        );
        assert_eq!(
            nasal_fdm_owned(&dir),
            vec!["systems/starter/gui/autostart-is-active".to_string()]
        );
        // A read is a read: the node the script *creates* is not telemetry, and
        // what it *writes* is a command (see `a_command_is_not_a_read`).
        assert_eq!(
            nasal_fdm_reads(&dir),
            vec!["propulsion/engine[0]/n1".to_string()]
        );
    }

    #[test]
    fn only_what_the_model_reads_travels() {
        // C166: the whole path, not the first segment. `/sim` used to send every
        // gauge and livery write to JSBSim as junk.
        let roots = vec![
            "/sim/time/elapsed-sec".to_string(),
            "/controls/gear/gear-down".to_string(),
            "/controls/engines/engine/throttle".to_string(),
        ];
        assert!(references("/controls/gear/gear-down", &roots));
        assert!(references("/sim/time/elapsed-sec", &roots));
        assert!(
            !references("/sim/G91/gauge/J8/flag_return", &roots),
            "la scrittura di uno strumento non deve andare all'FDM"
        );
        assert!(!references("/controls/gear/gear-up", &roots));
        // The model's spelling has no index; the tree's has (JSBSim resolves it).
        assert!(references("/controls/engines/engine[0]/throttle", &roots));
        assert!(references("/controls/engines/engine[3]/throttle", &roots));
    }

    #[test]
    fn a_script_survives_the_line_protocol() {
        // C164: `eval` carries a whole script, newlines and quotes included.
        let script = "setprop(\"a/b\", 1);\nif (getprop(\"x\") == 0) { print(\"ciao mondo\"); }";
        let hex = to_hex(script);
        assert!(!hex.contains(' '));
        assert_eq!(from_hex(&hex).as_deref(), Some(script));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }

    #[test]
    fn a_command_is_not_a_read() {
        // `setprop` is a command (it travels to the FDM), `getprop` is telemetry
        // (the FDM has to publish it). Mixing them in one list truncated it at
        // 256 paths and dropped the inverter voltage (C159).
        let dir = aircraft(
            "command",
            &[(
                "start.nas",
                r#"
                setprop("fdm/jsbsim/systems/electric/bus[2]/primary-inverter/sw",1);
                var v = getprop("fdm/jsbsim/systems/electric/inv-primary/V");
                var w = props.globals.getNode("fdm/jsbsim/systems/canopy/position",1).getValue();
                "#,
            )],
        );
        assert_eq!(
            nasal_fdm_written(&dir),
            vec!["systems/electric/bus[2]/primary-inverter/sw".to_string()]
        );
        assert_eq!(
            nasal_fdm_reads(&dir),
            vec![
                "systems/electric/inv-primary/V".to_string(),
                "systems/canopy/position".to_string()
            ]
        );
    }

    #[test]
    fn a_command_on_a_published_node_still_reaches_the_fdm() {
        // C159: `bus[2]/primary-inverter/sw` is declared by the model, so the FDM
        // streams it; the start procedure *writes* it. Both at once is the case
        // that used to be dropped.
        let num = fg_props::PropValue::Float(1.0);
        let text = fg_props::PropValue::String(std::rc::Rc::from("msg"));
        let written = vec![
            (
                "/fdm/jsbsim/systems/electric/bus[2]/primary-inverter/sw".to_string(),
                num.clone(),
            ),
            (
                "/fdm/jsbsim/systems/canopy/position".to_string(),
                num.clone(),
            ),
            (
                "/fdm/jsbsim/systems/starter/gui/autostart-message".to_string(),
                text,
            ),
            ("/sim/current-view/view-number".to_string(), num),
        ];
        let outputs = vec![
            "systems/electric/bus[2]/primary-inverter/sw".to_string(),
            "systems/canopy/position".to_string(),
        ];
        let commands = vec!["systems/electric/bus[2]/primary-inverter/sw".to_string()];
        assert_eq!(
            forwarded_writes(&written, &outputs, &commands, &[]),
            vec![(
                "systems/electric/bus[2]/primary-inverter/sw".to_string(),
                1.0
            )]
        );
        // A path nobody publishes is a plain command and travels as before.
        let only_commands = forwarded_writes(&written[..1], &[], &[], &[]);
        assert_eq!(only_commands.len(), 1);
        // A root the model reads travels with its absolute name (C162): the gear
        // handle is FG's, and JSBSim's gear system reads `/controls/gear/…`.
        let gear = vec![(
            "/controls/gear/gear-down".to_string(),
            fg_props::PropValue::Bool(true),
        )];
        assert_eq!(
            forwarded_writes(&gear, &[], &[], &["/controls".to_string()]),
            vec![("/controls/gear/gear-down".to_string(), 1.0)]
        );
        assert!(forwarded_writes(&gear, &[], &[], &[]).is_empty());
    }

    #[test]
    fn fragments_of_nasal_expressions_are_not_paths() {
        // The G91 writes these by concatenation (`"…/route-" ~ i`): JSBSim throws
        // on an unterminated index, so they must never reach an `<output>`.
        let dir = aircraft(
            "fragments",
            &[(
                "phi.nas",
                r#"
                var a = getprop("fdm/jsbsim/systems/gauges/PHI/convergency/route-");
                var b = getprop("fdm/jsbsim/systems/gauges/radio/com1/chann/data[");
                var c = getprop("fdm/jsbsim/propulsion/engine[0]/n1");
                "#,
            )],
        );
        assert_eq!(
            nasal_fdm_reads(&dir),
            vec!["propulsion/engine[0]/n1".to_string()]
        );
    }

    #[test]
    fn computed_properties_are_asked_of_the_fdm() {
        // C158: `propulsion/engine[0]/n1` is computed by JSBSim and never declared
        // by the aircraft, so the old `keep_declared` filter dropped it and the
        // start machine got `nil`. It has to travel.
        let dir = aircraft(
            "computed",
            &[(
                "start.nas",
                r#"var n1 = getprop("fdm/jsbsim/propulsion/engine[0]/n1");"#,
            )],
        );
        let declared: BTreeMap<String, f64> = BTreeMap::new();
        let paths = live_paths(None, Some(&dir), &declared, 0);
        assert!(
            paths.contains(&"propulsion/engine[0]/n1".to_string()),
            "{paths:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
