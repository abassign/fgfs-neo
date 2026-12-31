//! # Mechanism: a terrain tile as a scene (materials, world-mapped UVs)
//!
//! FlightGear's scenery triangles are grouped by **material name**; the material
//! definition in `$FG_ROOT/Materials` decides the texture and the ground size
//! of one texture repeat (metres). Both terrain loaders — `obj` (the
//! `decode_binobj` text dump) and `btg` (the native SimGear binobj file) — hand
//! their triangles to this module, which applies FG's rules once:
//!
//! Contract:
//! - input: the tile's ECEF origin (`gbs_center`), triangles grouped by material
//!   name, and the FG material library (optional: without it the tile keeps the
//!   flat placeholder colours);
//! - a material with a texture is drawn textured (diffuse 1,1,1); a material
//!   without one gets the placeholder palette;
//! - runway/pavement materials (`pa_*`, `pc_*`) are opaque; line features
//!   (`lf_*`) are decals (alpha blend + depth bias);
//! - the texture coordinates are OpenGL (v up) -> wgpu (v down) flipped; when
//!   the tile carries no per-vertex texture coordinates (a constant UV, as
//!   `decode_binobj` writes for WS2 tiles), they are generated from the vertex
//!   position projected on the tile origin's tangent plane, divided by the
//!   material's ground size — FG's world-mapped terrain materials;
//! - terrain is two-sided (`double_sided`): tile winding varies between WS2
//!   files and culling would drop whole tiles.
//!
//! FG reference: `simgear/scene/tgdb/SGTexturedTriangleBin.cxx` and
//! `SGMaterialLib`/`SGMaterialCache` (material selection), `SGTileGeometryBin.cxx`
//! (surface geometry).
//!
//! Verified by: `terrain::tests::*`, `obj::tests::*`, `btg::tests::*`.
//!
//! Not supported: texture overlays, grain/gradients, multiple texture slots,
//! the vertex color list (terrain materials are name + texture here).

use std::collections::BTreeMap;

use fg_scene::{Material, Mesh, Scene};
use glam::Vec3;

use crate::materials::MaterialLibrary;

/// Per-material geometry, already expanded to independent triangles (each
/// triangle contributes its own three vertices; `indices` are 0,1,2…).
#[derive(Default, Debug)]
pub struct MaterialGroup {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl MaterialGroup {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Append one triangle with its three (position, normal, uv) corners.
    pub fn push_triangle(&mut self, corners: [([f32; 3], [f32; 3], [f32; 2]); 3]) {
        let base = self.positions.len() as u32;
        for (p, n, uv) in corners {
            self.positions.push(p);
            self.normals.push(n);
            self.uvs.push(uv);
        }
        self.indices.extend([base, base + 1, base + 2]);
    }
}

pub type MaterialGroups = BTreeMap<String, MaterialGroup>;

/// Build the scene of one terrain tile from its per-material triangles.
pub fn scene_from_groups(
    origin: Option<[f64; 3]>,
    groups: MaterialGroups,
    materials: Option<&MaterialLibrary>,
) -> anyhow::Result<Scene> {
    // Terrain triangles carry no useful texture coordinates (UV index always
    // 0): FG computes them from the world position, so we do the same,
    // projecting on the local tangent plane of the tile origin.
    let tangent: Option<(Vec3, Vec3)> = origin.map(|o| {
        let up = Vec3::new(o[0] as f32, o[1] as f32, o[2] as f32).normalize_or(Vec3::Z);
        let east = up.cross(Vec3::Z).normalize_or(Vec3::X);
        let north = up.cross(east).normalize_or(Vec3::Y);
        (east, north)
    });

    let mut scene = Scene::new();
    for (name, b) in groups {
        if b.indices.is_empty() {
            continue;
        }
        let entry = materials.and_then(|lib| lib.texture(&name));
        // FG's runway/pavement materials (`pa_*`, `pc_*`) are OPAQUE
        // geometry: every segment carries its own 0..1 mapping of the zone
        // texture (threshold, aiming point, touchdown zone, rest...), so the
        // atlas must be drawn as-is. Only the line features (`lf_*`) are
        // alpha overlays: their textures are transparent PNGs repeated along
        // the painted line and they sit on top of the pavement, hence the
        // decal pipeline (alpha blend + negative depth bias).
        let texture = entry.map(|e| e.texture.clone());
        let blend_kind = if texture.is_some() && name.starts_with("lf_") {
            fg_scene::Blend::Decal
        } else {
            fg_scene::Blend::Opaque
        };
        let mut uvs = b.uvs;
        // Same OpenGL (v up) -> wgpu (v down) flip as the AC3D loader: the
        // runway designators and displaced-threshold chevrons were upside
        // down otherwise.
        let first_uv = uvs.first().copied().unwrap_or([0.0, 0.0]);
        // A constant UV means the BTG had no per-vertex texture coordinates
        // (SimGear uses a constant tcScale in that case): generate them from
        // the position, like FG's world-mapped materials.
        let constant_uv = uvs.iter().all(|uv| *uv == first_uv);
        for uv in &mut uvs {
            uv[1] = 1.0 - uv[1];
        }
        if constant_uv && let (Some(entry), Some((east, north))) = (entry, tangent) {
            uvs = b
                .positions
                .iter()
                .map(|p| {
                    let v = Vec3::from_array(*p);
                    [v.dot(east) / entry.xsize, v.dot(north) / entry.ysize]
                })
                .collect();
        }
        let material = Material {
            name: name.clone(),
            // A real texture replaces the per-material flat colour.
            diffuse: if texture.is_some() {
                [1.0, 1.0, 1.0]
            } else {
                terrain_color(&name)
            },
            // Terrain colours live in `diffuse`; the ambient channel is only
            // the shader's occlusion factor (0.8 = neutral, as the AC3D
            // default), not a colour.
            ambient: [0.8; 3],
            ..Material::default()
        };
        if let Some(tex) = &texture {
            log::debug!(
                "terreno {name} tex={}",
                tex.file_name().unwrap_or_default().to_string_lossy()
            );
        }
        scene.push(Mesh {
            name,
            positions: b.positions,
            normals: b.normals,
            uvs,
            indices: b.indices,
            material,
            texture,
            blend: blend_kind,
            casts_shadow: true,
            wrap: entry.map(|e| e.wrap).unwrap_or(true),
            // Terrain is a two-sided surface here: culling would drop tiles
            // whose winding differs between WS2 files.
            double_sided: true,
            night_color: Vec::new(),
        });
    }
    if scene.is_empty() {
        anyhow::bail!("nessuna geometria nel terreno");
    }
    scene.bounds = scene_bounds(&scene.meshes);
    scene.origin_ecef = origin;
    Ok(scene)
}

/// Geometric face normal of a triangle (zero-ish => degenerate).
pub fn face_normal(p: [[f32; 3]; 3]) -> Option<[f32; 3]> {
    let [a, b, c] = p.map(Vec3::from_array);
    let n = (b - a).cross(c - a);
    if n.length_squared() < 1e-20 {
        None
    } else {
        let n = n.normalize();
        Some([n.x, n.y, n.z])
    }
}

pub fn scene_bounds(meshes: &[Mesh]) -> fg_scene::Aabb {
    let mut b = fg_scene::Aabb::empty();
    for m in meshes {
        b.union(&m.bounds());
    }
    b
}

/// Placeholder palette until WS2 material textures are loaded.
fn terrain_color(name: &str) -> [f32; 3] {
    let n = name.to_ascii_lowercase();
    if n.contains("runway") || n.starts_with("pa_") || n.starts_with("lf_") {
        if n.contains("yellow") {
            [0.85, 0.7, 0.1]
        } else {
            [0.85, 0.85, 0.85]
        }
    } else if n.contains("evergreen") {
        [0.06, 0.20, 0.08]
    } else if n.contains("mixedforest") || n.contains("forest") {
        [0.12, 0.28, 0.10]
    } else if n.contains("grass") || n.contains("crop") {
        [0.30, 0.50, 0.18]
    } else if n.contains("heath") {
        [0.38, 0.32, 0.16]
    } else if n.contains("rock") || n.contains("barren") {
        [0.42, 0.40, 0.38]
    } else if n.contains("glacier") || n.contains("snow") {
        [0.90, 0.92, 0.95]
    } else if n.contains("stream") || n.contains("water") {
        [0.10, 0.28, 0.50]
    } else if n.contains("road") || n.contains("freeway") || n.contains("asphalt") {
        [0.16, 0.16, 0.18]
    } else if n.contains("dirt") || n.contains("sand") {
        [0.45, 0.36, 0.24]
    } else {
        [0.45, 0.45, 0.45]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_builds_one_mesh_with_its_material() {
        let mut groups = MaterialGroups::new();
        let mut g = MaterialGroup::default();
        g.push_triangle([
            ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0]),
            ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0]),
        ]);
        groups.insert("Grass".into(), g);
        let scene = scene_from_groups(Some([0.0, 0.0, 0.0]), groups, None).unwrap();
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(scene.triangle_count(), 1);
        assert_eq!(scene.meshes[0].material.name, "Grass");
        assert_eq!(scene.meshes[0].material.diffuse, [0.30, 0.50, 0.18]);
        assert!(scene.meshes[0].double_sided);
        // v flipped for wgpu.
        assert_eq!(scene.meshes[0].uvs[0], [0.0, 1.0]);
    }

    #[test]
    fn a_degenerate_triangle_has_no_face_normal() {
        assert!(face_normal([[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]).is_none());
        assert_eq!(
            face_normal([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            Some([0.0, 0.0, 1.0])
        );
    }
}
