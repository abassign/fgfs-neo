//! FlightGear aircraft model tree: compatibility wrapper around [`crate::live`].
//!
//! The geometry and animation plan are loaded by `live::load_live_model`; this
//! module keeps the F1 entry point (`Scene` with the animations baked once) and
//! the XML helpers shared by the loaders.

use std::path::{Path, PathBuf};

use anyhow::Context;
use fg_scene::Scene;
use glam::{Mat4, Vec3};

use crate::live::load_live_model;

/// Load an aircraft model and apply its animations once (static scene).
pub fn load_model_xml(
    path: &Path,
    aircraft_root: &Path,
    filter: &crate::ModelFilter,
    props: &fg_props::Tree,
) -> anyhow::Result<Scene> {
    let mut live = load_live_model(path, aircraft_root, filter)
        .with_context(|| format!("modello aereo: {}", path.display()))?;
    // Livree: `<animation><type>material</type>` con `<texture-prop>` (C71).
    let model_dir = path.parent().unwrap_or(aircraft_root);
    live.apply_textures(props, model_dir, aircraft_root);
    Ok(live.bake(props))
}

/// Resolve an FG model path (`Aircraft/<name>/...`, relative or absolute).
pub(crate) fn resolve_path(base: &Path, root: &Path, fg_path: &str) -> Option<PathBuf> {
    let normalized = fg_path.replace('\\', "/");
    let p = Path::new(&normalized);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }

    if let Some(rest) = normalized.strip_prefix("Aircraft/") {
        if let Some((_name, tail)) = rest.split_once('/') {
            let candidate = root.join(tail);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let candidate = base.join(&normalized);
    if candidate.is_file() {
        return Some(candidate);
    }
    let candidate = root.join(&normalized);
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

pub(crate) fn direct_text(node: roxmltree::Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|c| c.is_element() && c.has_tag_name(tag))
        .and_then(|c| c.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn read_offsets(node: roxmltree::Node<'_, '_>) -> Mat4 {
    let Some(offsets) = node
        .children()
        .find(|c| c.is_element() && c.has_tag_name("offsets"))
    else {
        return Mat4::IDENTITY;
    };
    let f = |tag: &str| -> f32 {
        direct_text(offsets, tag)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0)
    };
    let x = f("x-m");
    let y = f("y-m");
    let z = f("z-m");
    let pitch = f("pitch-deg").to_radians();
    let roll = f("roll-deg").to_radians();
    let yaw = f("heading-deg").to_radians();
    Mat4::from_translation(Vec3::new(x, y, z))
        * Mat4::from_rotation_z(yaw)
        * Mat4::from_rotation_y(pitch)
        * Mat4::from_rotation_x(roll)
}
