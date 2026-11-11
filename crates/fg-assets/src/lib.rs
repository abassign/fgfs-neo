//! Asset loaders for the FG data formats.
//!
//! F0 starts with AC3D (`.ac`) because it is text, self-contained and enough to
//! validate the whole pipeline (parser -> scene -> wgpu -> PNG). BTG/STG/XML
//! loaders will be added behind the same `Scene` output.

pub mod ac3d;
pub mod aircraft;
pub mod anim;
pub mod canvas;
pub mod commands;
pub mod dialog;
pub mod filter;
pub mod lights;
pub mod live;
pub mod livery;
pub mod materials;
pub mod menu;
pub mod nasal_host;
pub mod nasal_props_low;
pub mod obj;
pub mod prop_bridge;
pub mod submodels;
pub mod views;

use std::path::Path;

use anyhow::Context;
use fg_scene::Scene;

pub use filter::ModelFilter;

/// Load a FlightGear aircraft model tree (`<model><path>` + offsets).
pub fn load_aircraft_model(
    path: impl AsRef<Path>,
    aircraft_root: impl AsRef<Path>,
    filter: &ModelFilter,
    props: &fg_props::Tree,
) -> anyhow::Result<Scene> {
    let path = path.as_ref();
    aircraft::load_model_xml(path, aircraft_root.as_ref(), filter, props)
        .with_context(|| format!("modello aereo: {}", path.display()))
}

/// Load an aircraft model with its animation plan (F2, live parts).
pub fn load_aircraft_live(
    path: impl AsRef<Path>,
    aircraft_root: impl AsRef<Path>,
    filter: &ModelFilter,
) -> anyhow::Result<live::LiveModel> {
    let path = path.as_ref();
    live::load_live_model(path, aircraft_root.as_ref(), filter)
        .with_context(|| format!("modello aereo: {}", path.display()))
}

/// Load an OBJ produced by `decode_binobj` (FG scenery tile).
pub fn load_obj(path: impl AsRef<Path>) -> anyhow::Result<Scene> {
    load_obj_with_materials(path, None)
}

/// Same, resolving each material name to its FG texture.
pub fn load_obj_with_materials(
    path: impl AsRef<Path>,
    materials: Option<&materials::MaterialLibrary>,
) -> anyhow::Result<Scene> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("lettura OBJ: {}", path.display()))?;
    obj::parse_with_materials(&text, materials)
        .with_context(|| format!("parse OBJ: {}", path.display()))
}

/// Load a single AC3D file.
pub fn load_ac3d(path: impl AsRef<Path>) -> anyhow::Result<Scene> {
    load_ac3d_skip(path, &std::collections::HashSet::new())
}

/// Load an AC3D file skipping objects listed in `skip`.
pub fn load_ac3d_skip(
    path: impl AsRef<Path>,
    skip: &std::collections::HashSet<String>,
) -> anyhow::Result<Scene> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("lettura AC3D: {}", path.display()))?;
    ac3d::parse_with_skip(&text, path.parent().unwrap_or_else(|| Path::new(".")), skip)
        .with_context(|| format!("parse AC3D: {}", path.display()))
}
