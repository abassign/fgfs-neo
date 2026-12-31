//! Replaceable 3D airport-light fixture models with usage types (C240/C241).
//!
//! Models live in a dedicated folder of the installation
//! (`assets/airport-lights/`) and/or the user's configuration folder
//! (`~/.config/fgfs-renderer/airport-lights/`), so a user can drop a newer
//! model and restart the viewer: no rebuild needed. The launcher's [Airport]
//! tab lets the user assign a file and a **usage type** to each light family:
//!
//! - `erba`     airport in grass (runway surface turf/dirt/gravel/lakebed)
//! - `cemento`  airport in concrete/asphalt (paved runway)
//! - `alto`     elevated fixture (edge, threshold, PAPI, approach, REIL, …)
//! - `piano`    flat/inset fixture (centerline, TDZ, helipad)
//! - `nessuno`  no model, procedural 3D fixture
//!
//! File names / assignment come from the live properties
//! `/sim/rendering/airport-lights/models/<i>/{light,file,use-type}` (published
//! by the launcher from `airport-lights.json`); without those properties the
//! loader falls back to the canonical files in `assets/airport-lights/`
//! (`edge.ac` = erba? no: concrete, `edge-grass.ac` = grass, `centerline.ac`
//! = piano, the rest = alto).
//!
//! Convention (FG `makeZUpFrame` / `ac3d::parse`): local X = south, Y = east,
//! Z = up, metres, origin at the base. The model is merged into the dark
//! structure mesh; the emissive 3D glow sphere is placed at the model top.

use std::path::{Path, PathBuf};

/// Light family the user assigns a model to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelKind {
    Edge,
    Centerline,
    Threshold,
    Papi,
    Vasi,
    Approach,
    Flasher,
    Reil,
    WigWag,
    Helipad,
}

impl ModelKind {
    pub fn key(self) -> &'static str {
        match self {
            ModelKind::Edge => "edge",
            ModelKind::Centerline => "centerline",
            ModelKind::Threshold => "threshold",
            ModelKind::Papi => "papi",
            ModelKind::Vasi => "vasi",
            ModelKind::Approach => "approach",
            ModelKind::Flasher => "flasher",
            ModelKind::Reil => "reil",
            ModelKind::WigWag => "wigwag",
            ModelKind::Helipad => "helipad",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        ModelKind::all().into_iter().find(|k| k.key() == key)
    }

    pub fn all() -> [ModelKind; 10] {
        [
            ModelKind::Edge,
            ModelKind::Centerline,
            ModelKind::Threshold,
            ModelKind::Papi,
            ModelKind::Vasi,
            ModelKind::Approach,
            ModelKind::Flasher,
            ModelKind::Reil,
            ModelKind::WigWag,
            ModelKind::Helipad,
        ]
    }

    /// Canonical file name in `assets/airport-lights/` for the legacy loader.
    pub fn canonical_file(self) -> &'static str {
        match self {
            ModelKind::Edge => "edge.ac",
            ModelKind::Centerline => "centerline.ac",
            ModelKind::Threshold => "threshold.ac",
            ModelKind::Papi => "papi.ac",
            ModelKind::Vasi => "vasi.ac",
            ModelKind::Approach => "approach.ac",
            ModelKind::Flasher => "flasher.ac",
            ModelKind::Reil => "reil.ac",
            ModelKind::WigWag => "wigwag.ac",
            ModelKind::Helipad => "helipad.ac",
        }
    }
}

/// Type of use of a model file (the five states in the [Airport] table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelUse {
    Grass,
    Concrete,
    High,
    Flat,
    None,
}

impl ModelUse {
    pub fn key(self) -> &'static str {
        match self {
            ModelUse::Grass => "erba",
            ModelUse::Concrete => "cemento",
            ModelUse::High => "alto",
            ModelUse::Flat => "piano",
            ModelUse::None => "nessuno",
        }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "erba" => Some(ModelUse::Grass),
            "cemento" => Some(ModelUse::Concrete),
            "alto" => Some(ModelUse::High),
            "piano" => Some(ModelUse::Flat),
            "nessuno" => Some(ModelUse::None),
            _ => None,
        }
    }
}

/// One parsed fixture model, in FG local axes (X south, Y east, Z up).
#[derive(Clone, Debug, Default)]
pub struct ModelMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// Highest point above the model base, metres (where the lens/glow sits).
    pub top_m: f32,
}

impl ModelMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// One loaded (family, file, use) assignment.
#[derive(Clone, Debug)]
pub struct ModelEntry {
    pub family: ModelKind,
    pub usage: ModelUse,
    pub mesh: ModelMesh,
}

/// The replaceable models known to the airport-light generator.
#[derive(Clone, Debug, Default)]
pub struct LightModels {
    entries: Vec<ModelEntry>,
    pub root: Option<PathBuf>,
    /// True when the assignments came from the launcher properties (so an
    /// empty list means "no models", not "use the default folder").
    pub configured: bool,
}

/// Search order for model files: explicit env override, user config folder
/// (`~/.config/fgfs-renderer/airport-lights/`), cwd `assets/airport-lights`,
/// then `assets/airport-lights` above the executable.
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("FG_AIRPORT_LIGHTS_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("fgfs-renderer/airport-lights"));
    if let Some(dir) = user {
        dirs.push(dir);
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("assets/airport-lights"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut p = exe.parent().map(Path::to_path_buf);
        while let Some(dir) = p {
            dirs.push(dir.join("assets/airport-lights"));
            p = dir.parent().map(Path::to_path_buf);
        }
    }
    dirs
}

impl LightModels {
    /// Load the canonical files of one folder (used by tests/embedding and as
    /// the fallback when the launcher did not send model properties).
    pub fn load(dir: &Path) -> Self {
        let mut models = Self {
            entries: Vec::new(),
            root: Some(dir.to_path_buf()),
            configured: false,
        };
        let canonical = [
            (ModelKind::Edge, ModelUse::Concrete),
            (ModelKind::Centerline, ModelUse::Flat),
            (ModelKind::Threshold, ModelUse::High),
            (ModelKind::Papi, ModelUse::High),
            (ModelKind::Vasi, ModelUse::High),
            (ModelKind::Approach, ModelUse::High),
            (ModelKind::Flasher, ModelUse::High),
            (ModelKind::Reil, ModelUse::High),
            (ModelKind::WigWag, ModelUse::High),
            (ModelKind::Helipad, ModelUse::Flat),
        ];
        for (family, usage) in canonical {
            models.add_file(dir, family, family.canonical_file(), usage);
        }
        models.add_file(dir, ModelKind::Edge, "edge-grass.ac", ModelUse::Grass);
        models
    }

    fn add_file(&mut self, dir: &Path, family: ModelKind, file: &str, usage: ModelUse) {
        let path = dir.join(file);
        if !path.is_file() {
            return;
        }
        match load_ac(&path) {
            Some(mesh) if !mesh.indices.is_empty() => {
                log::info!(
                    "airport lights: modello {} ({} vertici, {} triangoli, alto {:.2} m, uso {})",
                    path.display(),
                    mesh.positions.len(),
                    mesh.triangle_count(),
                    mesh.top_m,
                    usage.key()
                );
                self.entries.push(ModelEntry {
                    family,
                    usage,
                    mesh,
                });
            }
            _ => log::warn!("airport lights: modello illeggibile {}", path.display()),
        }
    }

    /// Default search (first folder that contains at least one `.ac`).
    pub fn load_default() -> Self {
        for dir in search_dirs() {
            if !dir.is_dir() {
                continue;
            }
            let loaded = Self::load(&dir);
            if !loaded.entries.is_empty() {
                return loaded;
            }
        }
        Self::default()
    }

    /// Load the assignments published by the launcher in the property tree;
    /// when the launcher is not involved, fall back to `load_default()`.
    pub fn load_from_tree(props: &fg_props::Tree) -> Self {
        let prefix = "/sim/rendering/airport-lights/models";
        if props.get(&format!("{prefix}/count")).is_none() {
            return Self::load_default();
        }
        let n = props
            .get_number(&format!("{prefix}/count"), 0.0)
            .clamp(0.0, 200.0) as usize;
        let dirs = search_dirs();
        let mut models = Self {
            entries: Vec::new(),
            root: dirs.iter().find(|d| d.is_dir()).cloned(),
            configured: true,
        };
        for i in 0..n {
            let field = |key: &str| -> String {
                props
                    .get_text(&format!("{prefix}/{i}/{key}"))
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            };
            let Some(family) = ModelKind::from_key(field("light").trim()) else {
                continue;
            };
            let Some(usage) = ModelUse::from_key(field("use-type").trim()) else {
                continue;
            };
            let file = field("file").trim().to_string();
            if usage == ModelUse::None || file.is_empty() || file.contains("..") {
                continue;
            }
            let name = Path::new(&file)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            if let Some(dir) = dirs.iter().find(|d| d.join(&name).is_file())
                && let Some(mesh) = load_ac(&dir.join(&name))
                && !mesh.indices.is_empty()
            {
                log::info!(
                    "airport lights: {} -> {} ({}, uso {}, {} triangoli)",
                    family.key(),
                    name,
                    usage.key(),
                    dir.display(),
                    mesh.triangle_count()
                );
                models.entries.push(ModelEntry {
                    family,
                    usage,
                    mesh,
                });
            }
        }
        models
    }

    pub fn loaded(&self) -> usize {
        self.entries.len()
    }

    /// First model of a family (compatibility helper for tests).
    pub fn get(&self, kind: ModelKind) -> Option<&ModelMesh> {
        self.entries
            .iter()
            .find(|e| e.family == kind)
            .map(|e| &e.mesh)
    }

    /// Choose the model for a fixture: grass vs paved surface and elevated
    /// vs flat mounting, from the user's usage assignments.
    pub fn select(&self, family: ModelKind, grass: bool, elevated: bool) -> Option<&ModelMesh> {
        let find = |usage: ModelUse| {
            self.entries
                .iter()
                .find(|e| e.family == family && e.usage == usage)
                .map(|e| &e.mesh)
        };
        if !elevated {
            find(ModelUse::Flat).or_else(|| find(ModelUse::Concrete))
        } else if grass {
            find(ModelUse::Grass)
                .or_else(|| find(ModelUse::High))
                .or_else(|| find(ModelUse::Concrete))
        } else {
            find(ModelUse::Concrete)
                .or_else(|| find(ModelUse::High))
                .or_else(|| find(ModelUse::Grass))
        }
    }
}

fn load_ac(path: &Path) -> Option<ModelMesh> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let scene = crate::ac3d::parse_with_texture_roots(&text, dir, &[]).ok()?;
    let mut out = ModelMesh::default();
    let mut top = f32::NEG_INFINITY;
    for mesh in &scene.meshes {
        let base = out.positions.len() as u32;
        for (i, p) in mesh.positions.iter().enumerate() {
            out.positions.push(*p);
            out.normals
                .push(mesh.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]));
            out.uvs.push(mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]));
            top = top.max(p[2]);
        }
        out.indices
            .extend(mesh.indices.iter().map(|i| base.saturating_add(*i)));
    }
    if out.positions.is_empty() {
        return None;
    }
    out.top_m = if top.is_finite() { top } else { 0.4 };
    Some(out)
}
