//! View manager: the aircraft's `/sim/view[n]` list, the subset `V` cycles and
//! the per-aircraft edits of the views (FOV, offsets, pitch/heading).
//!
//! FG reference: aircraft `-views.xml` (`/sim/view[n]`), `View::setView`; the
//! active-view selection and view edits are renderer settings stored per
//! aircraft in `~/.config/fgfs-renderer/view-profiles.json`.
//!
//! Contract:
//! - `GET /api/views?aircraft=…` returns the views of the aircraft XML with
//!   `enabled`, `path` (the node: `/sim/view` for an unnamed view, `/sim/view[n]`
//!   otherwise), `fov_deg`, `offset`, `pitch_offset_deg`, `heading_offset_deg`;
//!   saved edits are applied before parsing, so the list shows what the renderer
//!   will use;
//! - `POST /api/views {"aircraft":…, "enabled":[0,1,2]}` saves the subset and
//!   sends `views enabled 0,1,2` (or `-` for none) to the live viewer;
//! - `POST /api/views {"aircraft":…, "edits": {"/sim/view[0]/config/x-offset-m":
//!   "0.2", …}}` saves the edits (per aircraft), sends `set <path> <value>` and
//!   `views reload` to the live viewer; `{"reset_edits": true}` clears them;
//! - `enabled_csv` / `merged_overrides` let `/api/run` pass the saved subset as
//!   `--views-enabled` and the edits as `--prop`;
//! - `Ctrl+V` (initial view) is always available; `V`/`Shift+V` only cycle the
//!   enabled views.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{Shared, aircraft_tree, config_dir, load_props, query_param, viewer_api};

fn profiles_path() -> PathBuf {
    config_dir().join("view-profiles.json")
}

/// One aircraft's saved views state. `enabled = None` means "all enabled".
#[derive(Clone, Debug, Default)]
struct Profile {
    enabled: Option<Vec<i32>>,
    /// Property path → value text (the viewer's `set <path> <value>` format).
    edits: BTreeMap<String, String>,
}

fn read_profiles() -> BTreeMap<String, Profile> {
    let Some(text) = std::fs::read_to_string(profiles_path()).ok() else {
        return BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return BTreeMap::new();
    };
    let Some(map) = value.as_object() else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (aircraft, entry) in map {
        let mut profile = Profile::default();
        match entry {
            // Legacy schema: `"G91-R1B_HD/G91-R1B": [0, 1, 7]`.
            Value::Array(list) => {
                profile.enabled = Some(
                    list.iter()
                        .filter_map(Value::as_i64)
                        .map(|n| n as i32)
                        .collect(),
                );
            }
            Value::Object(obj) => {
                if let Some(list) = obj.get("enabled").and_then(Value::as_array) {
                    profile.enabled = Some(
                        list.iter()
                            .filter_map(Value::as_i64)
                            .map(|n| n as i32)
                            .collect(),
                    );
                }
                if let Some(edits) = obj.get("edits").and_then(Value::as_object) {
                    for (path, v) in edits {
                        profile
                            .edits
                            .insert(path.clone(), value_text(v).to_string());
                    }
                }
            }
            _ => {}
        }
        out.insert(aircraft.clone(), profile);
    }
    out
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn write_profiles(profiles: &BTreeMap<String, Profile>) -> Result<()> {
    let mut map = serde_json::Map::new();
    for (aircraft, profile) in profiles {
        let mut obj = serde_json::Map::new();
        if let Some(list) = &profile.enabled {
            obj.insert("enabled".into(), json!(list));
        }
        if !profile.edits.is_empty() {
            obj.insert("edits".into(), json!(profile.edits));
        }
        map.insert(aircraft.clone(), Value::Object(obj));
    }
    let path = profiles_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creo {}", dir.display()))?;
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&map).context("serializzo viste")?,
    )
    .with_context(|| format!("scrivo {}", path.display()))?;
    Ok(())
}

/// Saved enabled views for an aircraft (None = profile absent → all enabled).
pub fn enabled_for(aircraft: &str) -> Option<Vec<i32>> {
    read_profiles()
        .get(aircraft)
        .and_then(|p| p.enabled.clone())
}

/// CSV for `--views-enabled`; `Some("")` means "none enabled".
pub fn enabled_csv(aircraft: &str) -> Option<String> {
    enabled_for(aircraft).map(|list| {
        list.iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// The view edits of this aircraft as `--prop` pairs, merged over the Property
/// tab overrides (view edits win: they are the more specific dialogue).
pub fn merged_overrides(
    aircraft: &str,
    overrides: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut merged = overrides.clone();
    if let Some(profile) = read_profiles().get(aircraft) {
        for (path, value) in &profile.edits {
            merged.insert(path.clone(), value.clone());
        }
    }
    merged.into_iter().collect()
}

/// Apply the saved view edits to a copy of the aircraft tree, so parsing sees
/// the same values the renderer will get.
fn apply_edits(tree: &mut fg_props::Tree, edits: &BTreeMap<String, String>) {
    for (path, value) in edits {
        let t = value.trim();
        let v = if t.eq_ignore_ascii_case("true") {
            fg_props::PropValue::Bool(true)
        } else if t.eq_ignore_ascii_case("false") {
            fg_props::PropValue::Bool(false)
        } else if let Ok(f) = t.parse::<f64>() {
            fg_props::PropValue::Float(f)
        } else {
            fg_props::PropValue::String(t.into())
        };
        tree.set(path, v);
    }
}

/// `GET /api/views?aircraft=…`
pub(super) fn api_views(sh: &Shared, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    // The built-in UFO pointer has no `-set.xml` (C222); its views live in
    // `fg_assets::views::builtin_ufo_views`, the same list the viewer uses.
    if aircraft == "UFO" {
        let views = fg_assets::views::builtin_ufo_views();
        let saved = enabled_for(&aircraft);
        let current = viewer_api("get /sim/current-view/view-number")
            .and_then(|s| s.trim().parse::<i32>().ok());
        return Ok(json!({
            "aircraft": aircraft,
            "current": current,
            "views": views.iter().map(|v| json!({
                "number": v.number,
                "path": v.node,
                "name": v.name,
                "internal": v.internal,
                "from_model": v.from_model,
                "fov_deg": v.fov_deg,
                "offset": v.offset,
                "pitch_offset_deg": v.pitch_offset_deg,
                "heading_offset_deg": v.heading_offset_deg,
                "enabled": saved.as_ref().is_none_or(|s| s.contains(&v.number)),
            })).collect::<Vec<_>>(),
            "note": "viste integrate dell'UFO (puntatore 3D) · V scorre le viste attive, CTRL-V torna alla vista iniziale",
        }));
    }
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let mut tree = aircraft_tree(cache);
    let profile = read_profiles().get(&aircraft).cloned().unwrap_or_default();
    apply_edits(&mut tree, &profile.edits);
    let mut views = fg_assets::views::parse(&tree);
    // Combined mode (aircraft + UFO pointer): the viewer appends the two UFO
    // viewpoints as 900/901; list them here too when the page asks (`ufo=1`).
    if query_param(query, "ufo").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) {
        fg_assets::views::append_ufo_views(&mut views);
    }
    let saved = profile.enabled.clone();
    let current =
        viewer_api("get /sim/current-view/view-number").and_then(|s| s.trim().parse::<i32>().ok());
    Ok(json!({
        "aircraft": aircraft,
        "current": current,
        "views": views.iter().map(|v| json!({
            "number": v.number,
            "path": v.node,
            "name": v.name,
            "internal": v.internal,
            "from_model": v.from_model,
            "fov_deg": v.fov_deg,
            "offset": v.offset,
            "pitch_offset_deg": v.pitch_offset_deg,
            "heading_offset_deg": v.heading_offset_deg,
            "enabled": saved.as_ref().is_none_or(|s| s.contains(&v.number)),
        })).collect::<Vec<_>>(),
        "edits": profile.edits,
        "note": "da /sim/view[n] dell'aereo · FOV e offset si modificano qui (salvati per aereo) · V scorre le viste attive, CTRL-V torna alla vista iniziale",
    }))
}

/// `POST /api/views` — save the enabled subset / view edits and update the live
/// viewer.
pub(super) fn api_views_set(sh: &Shared, body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).context("JSON della richiesta")?;
    let aircraft = v
        .get("aircraft")
        .and_then(Value::as_str)
        .context("aircraft mancante")?
        .to_string();
    let has_enabled = v.get("enabled").is_some();
    let mut enabled: Vec<i32> = v
        .get("enabled")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_i64)
                .map(|n| n as i32)
                .collect()
        })
        .unwrap_or_default();
    enabled.sort_unstable();
    enabled.dedup();
    let show = v.get("show").and_then(Value::as_i64).map(|n| n as i32);
    let edits = v.get("edits").and_then(Value::as_object).cloned();
    let reset_edits = v
        .get("reset_edits")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut profiles = read_profiles();
    let profile = profiles.entry(aircraft.clone()).or_default();
    if has_enabled {
        profile.enabled = Some(enabled.clone());
    }
    let mut changed: Vec<(String, String)> = Vec::new();
    if let Some(map) = &edits {
        for (path, value) in map {
            let text = value_text(value);
            if profile.edits.get(path) != Some(&text) {
                profile.edits.insert(path.clone(), text.clone());
                changed.push((path.clone(), text));
            }
        }
    }
    if reset_edits {
        // Restore the unedited values from the aircraft's cached tree (the edits
        // live in the profile, not in the property cache), so a live viewer goes
        // back to the XML values rather than keeping the last edit.
        let originals: BTreeMap<String, String> = sh
            .props
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref().filter(|c| c.aircraft == aircraft).map(|c| {
                    c.entries
                        .iter()
                        .map(|(k, (_, value))| (k.clone(), value.clone()))
                        .collect()
                })
            })
            .unwrap_or_default();
        for path in profile.edits.keys() {
            if let Some(value) = originals.get(path) {
                changed.push((path.clone(), value.clone()));
            }
        }
        profile.edits.clear();
    }
    let saved_edits = profile.edits.clone();
    write_profiles(&profiles)?;

    let mut live = false;
    let mut answer = None;
    if has_enabled {
        let csv = if enabled.is_empty() {
            "-".to_string()
        } else {
            enabled
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        answer = viewer_api(&format!("views enabled {csv}"));
        live = answer.as_deref() == Some("ok");
    }
    if !changed.is_empty() || reset_edits {
        // Push the edits to the live viewer and make its camera re-read the
        // view node (`views reload`); the original values are still in the
        // aircraft XML, so a field left empty goes back to the file value.
        for (path, value) in &changed {
            let _ = viewer_api(&format!("set {path} {value}"));
        }
        answer = viewer_api("views reload");
        if answer.as_deref() == Some("ok") {
            live = true;
        }
    }
    if let Some(number) = show {
        answer = viewer_api(&format!("view {number}"));
        live = answer.as_deref() == Some("ok");
    }
    Ok(json!({
        "ok": true,
        "aircraft": aircraft,
        "enabled": enabled,
        "show": show,
        "edits": saved_edits,
        "live": live,
        "answer": answer,
    }))
}
