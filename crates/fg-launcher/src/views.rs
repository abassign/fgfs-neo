//! View manager: the aircraft's `/sim/view[n]` list and which views `V` cycles.
//!
//! FG reference: aircraft `-views.xml` (`/sim/view[n]`), `View::setView`; the
//! active-view selection is a renderer setting stored per aircraft in
//! `~/.config/fgfs-renderer/view-profiles.json`.
//!
//! Contract:
//! - `GET /api/views?aircraft=…` returns the views of the aircraft XML plus
//!   `enabled` (default true when the aircraft has no saved profile);
//! - `POST /api/views {"aircraft":…, "enabled":[0,1,2]}` saves the subset and
//!   sends `views enabled 0,1,2` (or `-` for none) to the live viewer;
//! - `enabled_csv` lets `/api/run` pass the saved subset as
//!   `--views-enabled` to a new viewer;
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

fn read_profiles() -> BTreeMap<String, Vec<i32>> {
    std::fs::read_to_string(profiles_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Saved enabled views for an aircraft (None = profile absent → all enabled).
pub fn enabled_for(aircraft: &str) -> Option<Vec<i32>> {
    read_profiles().get(aircraft).cloned()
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
                "name": v.name,
                "internal": v.internal,
                "from_model": v.from_model,
                "fov_deg": v.fov_deg,
                "offset": v.offset,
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
    let tree = aircraft_tree(cache);
    let views = fg_assets::views::parse(&tree);
    let saved = enabled_for(&aircraft);
    let current =
        viewer_api("get /sim/current-view/view-number").and_then(|s| s.trim().parse::<i32>().ok());
    Ok(json!({
        "aircraft": aircraft,
        "current": current,
        "views": views.iter().map(|v| json!({
            "number": v.number,
            "name": v.name,
            "internal": v.internal,
            "from_model": v.from_model,
            "fov_deg": v.fov_deg,
            "offset": v.offset,
            "enabled": saved.as_ref().is_none_or(|s| s.contains(&v.number)),
        })).collect::<Vec<_>>(),
        "note": "da /sim/view[n] dell'aereo · V scorre le viste attive, CTRL-V torna alla vista iniziale",
    }))
}

/// `POST /api/views` — save the enabled subset and update the live viewer.
pub(super) fn api_views_set(sh: &Shared, body: &[u8]) -> Result<Value> {
    let _ = sh;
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
    let mut live = false;
    let mut answer = None;
    if has_enabled {
        let mut profiles = read_profiles();
        profiles.insert(aircraft.clone(), enabled.clone());
        let path = profiles_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creo {}", dir.display()))?;
        }
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&profiles).context("serializzo viste")?,
        )
        .with_context(|| format!("scrivo {}", path.display()))?;
    }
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
    if let Some(number) = show {
        answer = viewer_api(&format!("view {number}"));
        live = answer.as_deref() == Some("ok");
    }
    Ok(json!({
        "ok": true,
        "aircraft": aircraft,
        "enabled": enabled,
        "show": show,
        "live": live,
        "answer": answer,
    }))
}
