//! # Mechanism: [Airport] tab settings and `airport-lights.json` (C236)
//!
//! The airport-light parameters every user can tune in the launcher's
//! **[Airport]** tab and make permanent in their installation:
//! `~/.config/fgfs-renderer/airport-lights.json` (or `$XDG_CONFIG_HOME`).
//!
//! Contract:
//! - JSON schema: `models` (3D file + usage type per light family),
//!   `enabled`, `always_on` (tower/PCL "lights on by day" state),
//!   `brightness`, 5-state beam intensity
//!   (`intensity_step` 0..4 plus the 5 values in `intensity_steps`),
//!   `distance_reduction` (quadratic coefficient per km) and the editable
//!   angle table (`angles.<class>.{beam_deg, azimuth_deg, floor}` for runway,
//!   approach, papi, reil, wigwag, helipad);
//! - `GET /api/airport` returns the settings plus `path`;
//! - `POST /api/airport` validates/clamps, writes the JSON file atomically
//!   enough for this use (temp + rename) and pushes every value to the live
//!   viewer as `/sim/rendering/airport-lights/*` properties;
//! - `/api/run` passes the same properties as `--prop` so a new viewer starts
//!   with the user's saved configuration;
//! - a missing or unreadable file falls back to the defaults and is not an
//!   error (the first change creates it).

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{config_dir, viewer_api};

/// Class keys of the angle table, in UI order.
pub const CLASSES: [&str; 6] = ["runway", "approach", "papi", "reil", "wigwag", "helipad"];
pub const LIGHT_FAMILIES: [&str; 10] = [
    "edge",
    "centerline",
    "threshold",
    "papi",
    "vasi",
    "approach",
    "flasher",
    "reil",
    "wigwag",
    "helipad",
];
pub const MODEL_USES: [&str; 5] = ["erba", "cemento", "alto", "piano", "nessuno"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelEntry {
    pub light: String,
    pub file: String,
    #[serde(default = "default_none_use")]
    pub use_type: String,
}

fn default_none_use() -> String {
    "nessuno".into()
}

fn default_models() -> Vec<ModelEntry> {
    let mut rows = vec![
        ModelEntry {
            light: "edge".into(),
            file: "edge.ac".into(),
            use_type: "cemento".into(),
        },
        ModelEntry {
            light: "edge".into(),
            file: "edge-grass.ac".into(),
            use_type: "erba".into(),
        },
    ];
    for light in LIGHT_FAMILIES {
        if light == "edge" {
            continue;
        }
        rows.push(ModelEntry {
            light: light.into(),
            file: String::new(),
            use_type: "nessuno".into(),
        });
    }
    rows
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AngleRule {
    pub beam_deg: f64,
    pub azimuth_deg: f64,
    pub floor: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AngleTable {
    pub runway: AngleRule,
    pub approach: AngleRule,
    pub papi: AngleRule,
    pub reil: AngleRule,
    pub wigwag: AngleRule,
    pub helipad: AngleRule,
}

impl AngleTable {
    fn keys_mut(&mut self) -> [(&'static str, &mut AngleRule); 6] {
        [
            ("runway", &mut self.runway),
            ("approach", &mut self.approach),
            ("papi", &mut self.papi),
            ("reil", &mut self.reil),
            ("wigwag", &mut self.wigwag),
            ("helipad", &mut self.helipad),
        ]
    }
}

fn rule(beam: f64, azimuth: f64, floor: f64) -> AngleRule {
    AngleRule {
        beam_deg: beam,
        azimuth_deg: azimuth,
        floor,
    }
}

impl Default for AngleTable {
    fn default() -> Self {
        Self {
            runway: rule(10.0, 180.0, 0.12),
            approach: rule(8.0, 180.0, 0.08),
            papi: rule(10.0, 10.0, 0.05),
            reil: rule(10.0, 180.0, 0.06),
            wigwag: rule(10.0, 180.0, 0.06),
            helipad: rule(18.0, 180.0, 0.12),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AirportSettings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Tower/PCL state: keep runway, PAPI and approach lights on by day too
    /// (normal for busy airports). Default true.
    #[serde(default = "default_true")]
    pub always_on: bool,
    #[serde(default = "default_one")]
    pub brightness: f64,
    /// Selected state of the 5-state beam intensity button (0..4).
    #[serde(default = "default_step")]
    pub intensity_step: usize,
    /// The five intensity multipliers shown in the table.
    #[serde(default = "default_steps")]
    pub intensity_steps: [f64; 5],
    /// Quadratic distance reduction coefficient per km.
    #[serde(default = "default_distance")]
    pub distance_reduction: f64,
    #[serde(default)]
    pub angles: AngleTable,
    /// Per-light 3D model assignments (C241).
    #[serde(default = "default_models")]
    pub models: Vec<ModelEntry>,
}

fn default_version() -> u32 {
    4
}
fn default_true() -> bool {
    true
}
fn default_one() -> f64 {
    1.0
}
fn default_step() -> usize {
    2
}
fn default_steps() -> [f64; 5] {
    [0.4, 0.65, 1.0, 1.4, 1.9]
}
fn default_distance() -> f64 {
    0.45
}

impl Default for AirportSettings {
    fn default() -> Self {
        Self {
            version: 4,
            enabled: true,
            always_on: true,
            brightness: 1.0,
            intensity_step: 2,
            intensity_steps: default_steps(),
            distance_reduction: default_distance(),
            angles: AngleTable::default(),
            models: default_models(),
        }
    }
}

/// Schema migrations: v1 → v2 narrows the default beams (10°/8° instead of
/// 18°/12°) when the saved rows still equal the old defaults; v2 → v3 adds the
/// `always_on` tower/PCL state (default true). Customised rows, distance and
/// intensity choices are preserved.
fn migrate(mut cfg: AirportSettings) -> AirportSettings {
    if cfg.version < 2 {
        let old = AngleTable::default_v1();
        let new = AngleTable::default();
        if cfg.angles.runway == old.runway {
            cfg.angles.runway = new.runway;
        }
        if cfg.angles.approach == old.approach {
            cfg.angles.approach = new.approach;
        }
        if cfg.angles.papi == old.papi {
            cfg.angles.papi = new.papi;
        }
        if cfg.angles.reil == old.reil {
            cfg.angles.reil = new.reil;
        }
        if cfg.angles.wigwag == old.wigwag {
            cfg.angles.wigwag = new.wigwag;
        }
        if cfg.angles.helipad == old.helipad {
            cfg.angles.helipad = new.helipad;
        }
        cfg.version = 2;
    }
    if cfg.version < 3 {
        cfg.always_on = true;
        cfg.version = 3;
    }
    if cfg.version < 4 {
        cfg.models = default_models();
        cfg.version = 4;
    }
    cfg
}

impl AngleTable {
    fn default_v1() -> Self {
        Self {
            runway: rule(18.0, 180.0, 0.18),
            approach: rule(12.0, 180.0, 0.10),
            papi: rule(12.0, 10.0, 0.06),
            reil: rule(15.0, 180.0, 0.08),
            wigwag: rule(15.0, 180.0, 0.08),
            helipad: rule(25.0, 180.0, 0.15),
        }
    }
}

impl AirportSettings {
    /// Keep every value inside the ranges the viewer expects (an edited JSON
    /// file must never break the renderer).
    pub fn sanitize(&mut self) {
        self.brightness = self.brightness.clamp(0.0, 4.0);
        for v in &mut self.intensity_steps {
            *v = v.clamp(0.0, 5.0);
        }
        self.intensity_step = self.intensity_step.min(4);
        self.distance_reduction = self.distance_reduction.clamp(0.0, 5.0);
        for (_, r) in self.angles.keys_mut() {
            r.beam_deg = r.beam_deg.clamp(1.0, 90.0);
            r.azimuth_deg = r.azimuth_deg.clamp(1.0, 180.0);
            r.floor = r.floor.clamp(0.0, 1.0);
        }
        self.models.truncate(64);
        self.models.retain_mut(|m| {
            m.light = m.light.trim().to_lowercase();
            if !LIGHT_FAMILIES.contains(&m.light.as_str()) {
                return false;
            }
            m.use_type = m.use_type.trim().to_lowercase();
            if !MODEL_USES.contains(&m.use_type.as_str()) {
                m.use_type = "nessuno".into();
            }
            m.file = safe_model_name(&m.file);
            true
        });
    }

    /// The selected beam intensity multiplier.
    pub fn intensity(&self) -> f64 {
        self.intensity_steps[self.intensity_step.min(4)]
    }

    /// Properties sent to the viewer (sorted by path).
    pub fn props(&self) -> Vec<(String, String)> {
        let base = "/sim/rendering/airport-lights";
        let mut out = vec![
            (
                format!("{base}/enabled"),
                if self.enabled { "1" } else { "0" }.into(),
            ),
            (
                format!("{base}/always-on"),
                if self.always_on { "1" } else { "0" }.into(),
            ),
            (
                format!("{base}/brightness"),
                format!("{:.4}", self.brightness),
            ),
            (
                format!("{base}/intensity"),
                format!("{:.4}", self.intensity()),
            ),
            (
                format!("{base}/distance-reduction"),
                format!("{:.4}", self.distance_reduction),
            ),
        ];
        let rules = [
            &self.angles.runway,
            &self.angles.approach,
            &self.angles.papi,
            &self.angles.reil,
            &self.angles.wigwag,
            &self.angles.helipad,
        ];
        for (class, r) in CLASSES.iter().zip(rules) {
            out.push((
                format!("{base}/angles/{class}/beam-deg"),
                format!("{:.3}", r.beam_deg),
            ));
            out.push((
                format!("{base}/angles/{class}/azimuth-deg"),
                format!("{:.3}", r.azimuth_deg),
            ));
            out.push((
                format!("{base}/angles/{class}/floor"),
                format!("{:.4}", r.floor),
            ));
        }
        // C241: per-light 3D model assignments.
        out.push((
            format!("{base}/models/count"),
            self.models.len().to_string(),
        ));
        for (i, m) in self.models.iter().enumerate() {
            out.push((format!("{base}/models/{i}/light"), m.light.clone()));
            out.push((format!("{base}/models/{i}/file"), m.file.clone()));
            out.push((format!("{base}/models/{i}/use-type"), m.use_type.clone()));
        }
        out
    }
}

fn settings_path() -> PathBuf {
    config_dir().join("airport-lights.json")
}

/// Load the user's JSON file (or the defaults when absent/invalid).
pub fn load() -> AirportSettings {
    let path = settings_path();
    let mut cfg: AirportSettings = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    cfg = migrate(cfg);
    cfg.sanitize();
    cfg
}

/// Save to the user's JSON file (atomic temp + rename) after sanitising.
pub fn save(cfg: &AirportSettings) -> Result<PathBuf> {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creo la cartella {}", parent.display()))?;
    }
    let mut clean = cfg.clone();
    clean.sanitize();
    let text = serde_json::to_string_pretty(&clean).context("serializzo airport-lights.json")?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("scrivo {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("rinomino {}", path.display()))?;
    Ok(path)
}

/// Basename-only, safe `.ac` file name for uploaded models.
fn safe_model_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let clean: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    if clean.to_lowercase().ends_with(".ac") && clean.len() > 3 {
        clean
    } else {
        String::new()
    }
}

/// Uploaded model folder in the user's installation.
pub fn models_dir() -> PathBuf {
    config_dir().join("airport-lights")
}

/// `POST /api/airport/model`: save an uploaded `.ac` file into the user's
/// models folder; the JSON assignment then references its file name.
pub(super) fn api_model_upload(body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).context("JSON upload modello")?;
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    let name = safe_model_name(name);
    if name.is_empty() {
        anyhow::bail!("nome modello non valido (serve un file .ac)");
    }
    let content = v.get("content").and_then(Value::as_str).unwrap_or("");
    if content.is_empty() {
        anyhow::bail!("file modello vuoto");
    }
    if content.len() > 8 * 1024 * 1024 {
        anyhow::bail!("file modello troppo grande (> 8 MB)");
    }
    let dir = models_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creo {}", dir.display()))?;
    let path = dir.join(&name);
    std::fs::write(&path, content).with_context(|| format!("scrivo {}", path.display()))?;
    Ok(json!({
        "ok": true,
        "name": name,
        "path": path.display().to_string(),
    }))
}

/// `GET /api/airport`
pub(super) fn api_get() -> Value {
    let cfg = load();
    let mut value = serde_json::to_value(&cfg).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("path".into(), json!(settings_path().display().to_string()));
    }
    value
}

/// Push all settings to the viewer's live control socket.
fn push_live(cfg: &AirportSettings) -> bool {
    let mut all_ok = true;
    for (path, value) in cfg.props() {
        let answer = viewer_api(&format!("set {path} {value}"));
        if answer.as_deref() != Some("ok") {
            all_ok = false;
        }
    }
    all_ok
}

/// `POST /api/airport`
pub(super) fn api_set(body: &[u8]) -> Result<Value> {
    let mut cfg: AirportSettings =
        serde_json::from_slice(body).context("JSON delle impostazioni aeroporto")?;
    cfg.sanitize();
    let path = save(&cfg)?;
    let live = push_live(&cfg);
    Ok(json!({
        "ok": true,
        "path": path.display().to_string(),
        "live": live,
        "settings": cfg,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_the_five_states_are_distinct() {
        let d = AirportSettings::default();
        let mut d2 = d.clone();
        d2.sanitize();
        assert_eq!(d, d2);
        let mut steps = d.intensity_steps;
        steps.sort_by(|a, b| a.total_cmp(b));
        for w in steps.windows(2) {
            assert!(w[0] < w[1], "i 5 stati devono essere diversi e crescenti");
        }
        assert_eq!(d.intensity(), d.intensity_steps[d.intensity_step]);
    }

    #[test]
    fn the_json_round_trips_and_clamps_bad_values() {
        let mut cfg = AirportSettings {
            intensity_step: 99,
            distance_reduction: -3.0,
            ..AirportSettings::default()
        };
        cfg.angles.papi.azimuth_deg = 400.0;
        cfg.angles.runway.floor = 2.0;
        cfg.sanitize();
        assert_eq!(cfg.intensity_step, 4);
        assert_eq!(cfg.distance_reduction, 0.0);
        assert_eq!(cfg.angles.papi.azimuth_deg, 180.0);
        assert_eq!(cfg.angles.runway.floor, 1.0);
        let text = serde_json::to_string_pretty(&cfg).unwrap();
        let back: AirportSettings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, cfg);
        let props = cfg.props();
        assert!(
            props
                .iter()
                .any(|(p, v)| p.ends_with("/intensity") && v == "1.9000")
        );
        assert!(
            props
                .iter()
                .any(|(p, _)| p.ends_with("/angles/runway/beam-deg"))
        );
        assert_eq!(
            props.len(),
            5 + CLASSES.len() * 3 + 1 + cfg.models.len() * 3
        );
        assert!(
            props
                .iter()
                .any(|(p, v)| p.ends_with("/always-on") && v == "1")
        );
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn version_1_defaults_migrate_to_the_narrower_beams_and_keep_user_values() {
        let old = AirportSettings {
            version: 1,
            angles: AngleTable::default_v1(),
            distance_reduction: 0.9,
            intensity_step: 4,
            ..AirportSettings::default()
        };
        let migrated = migrate(old);
        assert_eq!(migrated.version, 4);
        assert_eq!(
            migrated.models,
            default_models(),
            "v3 -> v4: tabella modelli"
        );
        assert!(
            migrated.always_on,
            "v2 -> v3: stato torre acceso di default"
        );
        assert_eq!(migrated.distance_reduction, 0.9);
        assert_eq!(migrated.intensity_step, 4);
        assert_eq!(migrated.angles, AngleTable::default());
        // A customised row is kept even in an old-version file.
        let mut custom = AirportSettings {
            version: 1,
            angles: AngleTable::default_v1(),
            ..AirportSettings::default()
        };
        custom.angles.runway.beam_deg = 22.0;
        let migrated = migrate(custom);
        assert_eq!(migrated.angles.runway.beam_deg, 22.0);
        assert_eq!(migrated.angles.approach, AngleTable::default().approach);
    }
}
