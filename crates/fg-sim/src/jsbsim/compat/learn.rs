//! # JS-01: the seed "learning loop"
//!
//! **Workaround.** A stand-alone JSBSim aborts on the first property the model
//! reads that only FlightGear creates (`RunIC()` → `FGPropertyValue::GetValue()`),
//! so [`start_with_learning`] runs it, reads from the log which property it
//! complained about, seeds it with `--property=`, and retries; the answer is
//! cached per aircraft. It stops when the same property comes back (the model
//! depends on FG's tree: `--fg` is the answer) or after [`MAX_SEED_ATTEMPTS`].
//!
//! Why: measured 2026-11-20, the G91 asks for `bushkit`,
//! `/engines/engine[0]/n1` and the PHI instrument paths; the MD-11 asks for 119.
//! One round costs one JSBSim launch (~0.25 s).
//!
//! One thing this loop must **not** learn: the names of our own `<output>`
//! requests. JSBSim validates them while loading and drops the ones it does not
//! have with "No property by the name … has been defined", a sentence that reads
//! exactly like a missing seed (C158). Seeding those would create hundreds of
//! nodes the model never wanted, so [`without_our_outputs`] takes them out.
//!
//! Verified by: `reads_the_missing_property_from_the_log`,
//! `our_own_output_requests_are_not_learned`.
//!
//! Removal condition: `docs/backlog.md` §3 (FG's Nasal creates those properties)
//! or in-process physics sharing FG's tree (ADR 0002).
//!
//! Unsupported: a model whose missing property JSBSim never names (a `<script>`
//! `<set>` only throws) — the loop then ends at the first repeat.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::config::Config;
use super::super::process::Jsbsim;
use super::super::root::root_log;
use super::unrunnable::{forget_unrunnable, read_unrunnable, save_unrunnable};

/// Start the FDM, learning the FG-side properties the model needs.
///
/// FG aircraft models read properties FlightGear creates itself; a
/// stand-alone JSBSim aborts on the **first** one that is missing
/// (`RunIC()` → `FGPropertyValue::GetValue()`), so the way to find the whole
/// set is to run it, read which property it complained about, seed it and
/// retry. The list is cached per aircraft ([`Config::learned_path`]), so
/// only the first run pays for it.
pub(crate) fn start_with_learning(cfg: &Config, timeout: Duration) -> anyhow::Result<Jsbsim> {
    let mut cfg = cfg.clone();
    // A model already found un-runnable on its own costs no retries (see
    // `save_unrunnable`).
    if let Some(reason) = read_unrunnable(&cfg) {
        anyhow::bail!("{reason}");
    }
    let learned = read_learned(&cfg);
    merge_learned(&mut cfg.seed, learned);
    let mut attempts = 0;
    // The property that made the previous attempt abort. JSBSim does not
    // always name the offender (a `<script>` `<set>` only throws), so if the
    // same one comes back the list has stopped growing: the model depends on
    // FlightGear's own tree and no amount of retries will help. Fail fast
    // instead of spending a hundred JSBSim launches (~25 s) pretending.
    let mut previous: Option<String> = None;
    loop {
        attempts += 1;
        match Jsbsim::try_start(&cfg, timeout) {
            Ok(fdm) => {
                save_learned(&cfg, &cfg.seed);
                forget_unrunnable(&cfg);
                return Ok(fdm);
            }
            Err(e) => {
                // The log of **this** attempt: after a control-port failover the
                // root has another name, so the error carries its own path
                // (looking at `root_log` missed every property and turned a
                // learnable model into a dead FDM).
                let log = error_log_path(&e).unwrap_or_else(|| root_log(&cfg));
                let mut missing = without_our_outputs(missing_properties(&log), &cfg.stream_paths);
                // The property that aborted `RunIC()` is never one of our output
                // requests: keep it even when the same name is also streamed
                // (MiG-15bis `/velocities/mach` was read by a table and asked in
                // the CSV output, and filtering both dropped the real blocker).
                if let Some(fatal) = fatal_property(&log)
                    && !missing.contains(&fatal)
                {
                    missing.push(fatal);
                }
                let Some(property) = missing.last().cloned() else {
                    return Err(e);
                };
                // One round per property was the wrong shape: JSBSim
                // validates the whole `<output>` list while loading, so a
                // model with a hundred FlightGear-side properties cost a
                // hundred JSBSim launches (~0.25 s each) *and* the note it
                // printed last was the same every time — the renderer asked
                // that property to be streamed, so it stayed "missing" at
                // the end of the log and the real offender was never seeded.
                // Take them all.
                let learn = missing.len();
                if previous.as_deref() == Some(property.as_str()) {
                    let reason = format!(
                        "il modello {} chiede proprietà che solo FlightGear crea \
                         ({property}) e non ne nomina altre: l'FDM non è eseguibile in \
                         autonomia (usa --fg, o un aereo senza sistemi FG-only)",
                        cfg.model_xml.display()
                    );
                    save_unrunnable(&cfg, &reason);
                    anyhow::bail!("{reason}");
                }
                previous = Some(property.clone());
                if attempts >= MAX_SEED_ATTEMPTS {
                    // Hundreds of FlightGear-side properties: this model's
                    // systems live in FG's property tree (the MD-11 asks for
                    // 119 of them), which a stand-alone JSBSim does not have.
                    // Remember it so the next render does not pay again.
                    let reason = format!(
                        "il modello {} chiede più di {MAX_SEED_ATTEMPTS} proprietà che solo FlightGear crea \
                         (l'ultima: {property}): l'FDM non è eseguibile in autonomia",
                        cfg.model_xml.display()
                    );
                    save_unrunnable(&cfg, &reason);
                    anyhow::bail!("{reason}");
                }
                if attempts > 1 && attempts % 25 == 0 {
                    log::info!(
                        "FDM: {attempts} proprietà imparate finora (ultima: {property}) — \
                         il modello dipende da FlightGear, ogni giro è un avvio di JSBSim"
                    );
                } else {
                    log::debug!(
                        "FDM: il modello chiede {property} (che FG crea): lo passo come default e riprovo"
                    );
                }
                // A missing name can be relative to JSBSim's root (the model's
                // own `aero/h-b_mac`) or an FG-side absolute path: seed every
                // spelling JSBSim might look up, so the retry actually satisfies
                // the lookup instead of failing on the same property again.
                let mut seeds: Vec<(String, f64)> = Vec::new();
                for path in missing {
                    let value = default_seed(&path);
                    let mut variants = vec![path.clone()];
                    if let Some(rel) = path.strip_prefix('/') {
                        if !rel.starts_with("fdm/jsbsim/")
                            && !rel.starts_with("controls/")
                            && !rel.starts_with("sim/")
                            && !rel.starts_with("position/")
                            && !rel.starts_with("orientation/")
                        {
                            variants.push(format!("/fdm/jsbsim/{rel}"));
                        }
                    }
                    for v in variants {
                        seeds.push((v, value));
                    }
                }
                merge_seeds(&mut cfg.seed, seeds);
                if learn > 1 {
                    log::debug!("FDM: {learn} proprietà mancanti imparate in questo giro");
                }
            }
        }
    }
}

/// Drop the names we asked JSBSim to **stream** from the missing ones: a
/// property it cannot resolve as an `<output>` is reported like a missing seed,
/// but seeding it would create a node the model does not have (C158).
///
/// `requested` are JSBSim-relative (`systems/canopy/position`), the scraped names
/// absolute (`/systems/canopy/position`); both forms are compared.
fn without_our_outputs(missing: Vec<String>, requested: &[String]) -> Vec<String> {
    missing
        .into_iter()
        .filter(|path| {
            let relative = path.strip_prefix('/').unwrap_or(path);
            !requested.iter().any(|r| {
                let r = r.strip_prefix('/').unwrap_or(r);
                r == relative
            })
        })
        .collect()
}

/// How many times the seed discovery may add a property before giving up.
const MAX_SEED_ATTEMPTS: usize = 400;

/// Properties that must be *on* to be useful; everything else is learned as 0.
fn default_seed(property: &str) -> f64 {
    const ON: &[&str] = &[
        "/sim/fdm-initialized",
        "/sim/aircraft-is-singleplayer",
        "/controls/gear/gear-down",
    ];
    if ON.contains(&property) { 1.0 } else { 0.0 }
}

fn merge_seeds(seed: &mut Vec<(String, f64)>, more: Vec<(String, f64)>) {
    for (path, value) in more {
        match seed.iter_mut().find(|(p, _)| *p == path) {
            Some(slot) => slot.1 = value,
            None => seed.push((path, value)),
        }
    }
    seed.sort_by(|a, b| a.0.cmp(&b.0));
}

/// The cached list fills the **gaps only**.
///
/// What we compute ourselves — the model's own defaults, and the FG-side state of
/// the initial condition — is authoritative; the cache is a guess from past runs.
/// A `/controls/gear/gear-down=0` learned in a session where the gear was up
/// lowered nothing and, worse, *shadowed* the parked state, so JSBSim kept
/// `context/gears/on-ground = 0` and the aircraft's take-off automation refused
/// to start (C163).
fn merge_learned(seed: &mut Vec<(String, f64)>, learned: Vec<(String, f64)>) {
    for (path, value) in learned {
        if !seed.iter().any(|(p, _)| *p == path) {
            seed.push((path, value));
        }
    }
    seed.sort_by(|a, b| a.0.cmp(&b.0));
}

fn read_learned(cfg: &Config) -> Vec<(String, f64)> {
    let Ok(text) = std::fs::read_to_string(cfg.learned_path()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (path, value) = line.split_once('=')?;
            Some((path.trim().to_string(), value.trim().parse().ok()?))
        })
        .collect()
}

fn save_learned(cfg: &Config, seed: &[(String, f64)]) {
    let text: String = seed.iter().map(|(p, v)| format!("{p}={v}\n")).collect();
    if let Some(dir) = cfg.learned_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(cfg.learned_path(), text);
}

/// `… ; log: /path/to/jsbsim.log` from a start error.
fn error_log_path(error: &anyhow::Error) -> Option<PathBuf> {
    let text = format!("{error:#}");
    let path = text.rsplit("log: ").next()?.trim();
    path.ends_with("jsbsim.log").then(|| PathBuf::from(path))
}

/// Property named in JSBSim's fatal message, if any.
///
/// Two shapes, both from `FGPropertyManager`:
/// `No node found for /controls/gear/brake-left` and
/// `The property /controls/gear/brake-left does not exist.`
///
/// The name is not always a path: the deprecated `<sim-time-sec>` (an alias FG
/// keeps alive for models that still use it) is a **root** property, and skipping
/// it stopped the learning loop at the seventh property of the MD-11.
/// Every property this attempt reported missing, in log order (deduplicated).
///
/// Two shapes matter: the model's own systems (`No node found for …`), on which
/// the FDM aborts, and the properties the renderer itself asked to stream — an
/// `<output>` element lists them and JSBSim checks each one while loading the
/// model ("No property by the name … has been defined"). Seeding them all at
/// once is what makes the learning loop finish in a couple of rounds.
fn missing_properties(log: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    let start = text.len().saturating_sub(256 * 1024);
    let start = (start..text.len())
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(0);
    let tail = &text[start..];
    let mut out: Vec<String> = Vec::new();
    for line in tail.lines() {
        // `No property by the name … has been defined` is an `<output>` list
        // validation warning (JS-02/C158), not a missing node: the property the
        // model actually reads is reported by `RunIC()` and parsed by
        // `fatal_property`.
        for (marker, suffix) in [
            ("No node found for ", ""),
            ("The property ", " does not exist"),
        ] {
            let Some(rest) = line.split(marker).nth(1) else {
                continue;
            };
            let Some(path) = normalize_property(rest, suffix) else {
                continue;
            };
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.truncate(2000);
    out
}

/// The property whose missing lookup aborted `RunIC()` ("The property X does
/// not exist"), last one in the log.
fn fatal_property(log: &Path) -> Option<String> {
    let text = std::fs::read_to_string(log).ok()?;
    let start = text.len().saturating_sub(256 * 1024);
    let start = (start..text.len())
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(0);
    let mut out = None;
    for line in text[start..].lines() {
        let Some(rest) = line.split("The property ").nth(1) else {
            continue;
        };
        if let Some(path) = normalize_property(rest, " does not exist") {
            out = Some(path);
        }
    }
    out
}

/// JSBSim prints the name the model used. An aircraft's `Systems/*.xml` writes
/// `systems/gauges/…` (relative to the FDM root), while `--property=` and the
/// tree want `/systems/…`: seeding the relative name created a *different*
/// node. A name with no slash at all (`sim-time-sec`, an FG alias) is a JSBSim
/// root property and stays as it is.
fn normalize_property(rest: &str, suffix: &str) -> Option<String> {
    let rest = rest.trim().trim_end_matches('.');
    let rest = rest.strip_suffix(suffix).unwrap_or(rest).trim();
    let plausible = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '[' | ']'))
        && !rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    if !plausible {
        return None;
    }
    Some(if rest.contains('/') && !rest.starts_with('/') {
        format!("/{rest}")
    } else {
        rest.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsbsim::test_support::temp_dir;

    #[test]
    fn the_fatal_property_is_kept_even_when_it_is_streamed() {
        let dir = temp_dir("fatal-prop");
        let log = dir.join("jsbsim.log");
        std::fs::write(
            &log,
            "No node found for /velocities/mach\nFATAL ERROR\nThe message was: FGPropertyValue::GetValue() The property /velocities/mach does not exist.\n",
        )
        .unwrap();
        assert_eq!(fatal_property(&log).as_deref(), Some("/velocities/mach"));
        // The output-validation sentence is not a missing property.
        std::fs::write(
            &log,
            "  No property by the name tanks/attached_1 has been defined. This property will \n",
        )
        .unwrap();
        assert!(missing_properties(&log).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_the_missing_property_from_the_log() {
        let dir = temp_dir("missing");
        let log = dir.join("jsbsim.log");
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for /controls/gear/brake-left\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/controls/gear/brake-left")
        );
        std::fs::write(
            &log,
            "The message was: FGPropertyValue::GetValue() The property /sim/fdm-initialized does not exist.\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/sim/fdm-initialized")
        );
        // A root property (no slash): FG's `<sim-time-sec>` alias, which the
        // MD-11 still reads.
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for sim-time-sec\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("sim-time-sec")
        );
        // A relative name from an aircraft's `Systems/*.xml`: the model means
        // `/systems/…`, and seeding it without the leading slash was ignored.
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for systems/gauges/PHI/program/route-from-text\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/systems/gauges/PHI/program/route-from-text")
        );
        std::fs::write(&log, "everything fine\n").unwrap();
        assert!(missing_properties(&log).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_learned_default_never_overrides_what_we_computed() {
        // C163: the cache is a guess; the parked state is not.
        let mut seed = vec![("/controls/gear/gear-down".to_string(), 1.0)];
        merge_learned(
            &mut seed,
            vec![
                ("/controls/gear/gear-down".to_string(), 0.0),
                ("/bushkit".to_string(), 1.0),
            ],
        );
        assert_eq!(seed[0], ("/bushkit".to_string(), 1.0));
        assert!(seed.contains(&("/controls/gear/gear-down".to_string(), 1.0)));
    }

    #[test]
    fn our_own_output_requests_are_not_learned() {
        // JSBSim reports an `<output>` property it cannot resolve exactly like a
        // missing seed; only the seed has to be learned (C158).
        let missing = vec![
            "/systems/canopy/position".to_string(),
            "/systems/autopilot/gui/airport_radar".to_string(),
            "/bushkit".to_string(),
        ];
        let requested = vec![
            "systems/canopy/position".to_string(),
            "systems/autopilot/gui/airport_radar".to_string(),
        ];
        assert_eq!(without_our_outputs(missing, &requested), vec!["/bushkit"]);
    }
}
