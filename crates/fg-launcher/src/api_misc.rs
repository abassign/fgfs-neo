//! # Mechanism: small launcher API actions (prepare, memory, tilde paths)
//!
//! `POST /api/prepare` decodes a BTG tile to OBJ (fallback when no scenery
//! root exists), `POST /api/memory` merges the page's state into
//! `launcher-memory.json`, `GET /api/gauge-uv` reads the live and remembered
//! UV gauge phosphorescent scale (C212), and `expand_tilde` resolves `~/dir` for
//! paths typed in the page (the user is not a shell).
//!
//! Contract: prepare/prepare-tile answers `{"ok": true}` or an error naming the
//! missing tile; memory keeps every group that was not sent; tilde expansion
//! only touches a leading `~/`.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::{Memory, Shared, home};

pub fn api_prepare(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let value: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let tile = value
        .get("tile")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| sh.tile());
    if !tile.is_file() {
        bail!("tile non trovato: {}", tile.display());
    }
    sh.prepare(&tile, &Shared::obj())?;
    Ok(json!({"ok": true}))
}
/// `POST /api/memory` — the page's selections, merged into
/// `launcher-memory.json` (a group that is not sent stays as it was).
pub fn api_memory(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    if body.is_empty() {
        bail!("memoria vuota");
    }
    let newer: Memory = serde_json::from_slice(body).context("JSON della memoria")?;
    let weather_changed = newer.weather.is_some();
    let before_time = sh.memory().options.map(|o| o.time_gmt);
    sh.remember(newer);
    // A running renderer window must change its haze now, not at the next start:
    // push the weather properties through the viewer control socket.
    let mut live = false;
    if weather_changed && let Some(wx) = sh.memory().weather {
        live = wx.push_live();
    }
    // The time of the *Scena* tab is `/sim/time/gmt`: FG's property, so a
    // running window re-bases its clock/sun at once.
    let after_time = sh.memory().options.map(|o| o.time_gmt);
    let mut time_live = false;
    if let Some(t) = after_time.filter(|t| !t.trim().is_empty())
        && before_time.as_deref() != Some(t.as_str())
    {
        time_live =
            crate::viewer_api(&format!("set /sim/time/gmt {}", t.trim())).as_deref() == Some("ok");
    }
    Ok(json!({
        "ok": true,
        "memory": sh.memory(),
        "weather_live": live,
        "time_live": time_live,
    }))
}
/// `GET /api/gauge-uv` — the UV gauge phosphorescent reduction scale
/// (`sim/G91/gauges/phosphorescent-scale`, C212), both the value the running
/// viewer currently has and the one remembered for the next launch.
pub fn api_gauge_uv(sh: &Arc<Shared>) -> Value {
    let path = "/sim/G91/gauges/phosphorescent-scale";
    let live = crate::viewer_api(&format!("get {path}")).and_then(|s| s.trim().parse::<f64>().ok());
    let stored = sh.memory().options.and_then(|m| m.gauge_uv_scale);
    json!({"path": path, "live": live, "stored": stored})
}

/// `~/dir` → `$HOME/dir`: the user types a path, not a shell command.
pub fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(path),
    }
}
