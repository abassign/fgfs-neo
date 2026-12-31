//! # Mechanism: OSM forests (`TREE_LIST`, C224)
//!
//! TerraSync `Trees/` lists plant positions per material (`DeciduousBroadCover`,
//! `SubUrban`, `Town`, `Urban`, …); FlightGear draws them as crossed
//! billboards textured by the material's `<tree-texture>` atlas
//! (`Materials/regions/*.xml`, `TreeBin.cxx`, `Shaders/HDR/tree.vert`).
//! This port emits static crossed quads batched per 1 km cell, using the
//! `Blend::Cutout` alpha-tested opaque path in the renderer.
//!
//! Contract:
//! - input: one `TREE_LIST` file, the anchor `(lat, lon, elev)` from the STG
//!   line, the terrain frame `origin` and the material (`TreeTexture`); line
//!   format `X Y Z [A B C]`; makeZUpFrame axes: X south, Y east, Z up (Z is
//!   absolute when the STG anchor elevation is 0, as in TerraSync `Trees/`);
//! - output: crossed vertical quads, deterministic variety/rotation/scale per
//!   tree position (hash), UV sub-strip of the atlas (1/varieties wide,
//!   0.234 tall as `TreeBin.cxx`), `Blend::Cutout`, no shadow casting;
//! - malformed lines are skipped and counted; a missing file is not an error;
//! - not supported: wind shear, seasonal autumn/snow rows, Voronoi forest
//!   thinning, LOD by `<tree-range-m>`.
//!
//! Verified by `osm_trees::tests::*` (parsing, anchor axes, 4 triangles/tree,
//! atlas UV inside one variety strip).

use std::collections::BTreeMap;
use std::path::Path;

use fg_scene::{Blend, Material, Mesh};

use crate::materials::TreeTexture;

const CELL_M: f64 = 1000.0;

#[derive(Clone, Copy, Debug)]
struct Tree {
    x: f64,
    y: f64,
    z: f64,
}

impl Tree {
    fn parse(line: &str) -> Option<Self> {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return None;
        }
        let mut it = line.split_whitespace();
        let x = it.next()?.parse::<f64>().ok()?;
        let y = it.next()?.parse::<f64>().ok()?;
        let z = it.next()?.parse::<f64>().ok()?;
        (x.is_finite() && y.is_finite() && z.is_finite()).then_some(Self { x, y, z })
    }
}

#[derive(Default)]
struct Chunk {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

/// Deterministic hash in [0, 1) from a tree position.
fn hash01(x: f64, y: f64, z: f64) -> f64 {
    let mut h = (x * 127.1 + y * 311.7 + z * 74.7).to_bits();
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    (h & 0xffff) as f64 / 65536.0
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub trees: usize,
    pub skipped: usize,
}

/// Parse a `TREE_LIST` file and emit one mesh per 1 km cell.
#[allow(clippy::too_many_arguments)]
pub fn load(
    path: &Path,
    anchor_lat: f64,
    anchor_lon: f64,
    anchor_elev: f64,
    origin: [f64; 3],
    mat: &TreeTexture,
    texture: Option<&Path>,
    blocked: Option<&dyn Fn([f32; 3]) -> bool>,
) -> (Vec<Mesh>, Stats) {
    let Ok(text) = crate::scenery::read_maybe_gz(path) else {
        log::debug!("osm: tree list assente: {}", path.display());
        return (Vec::new(), Stats::default());
    };
    let base = fg_scene::geo::geod_to_ecef(anchor_lat, anchor_lon, anchor_elev);
    let anchor = [
        base[0] - origin[0],
        base[1] - origin[1],
        base[2] - origin[2],
    ];
    let (east, north, up) = fg_scene::geo::enu_basis(anchor_lat, anchor_lon);
    let varieties = f64::from(mat.varieties.max(1.0));
    let mut cells: BTreeMap<(i32, i32), Chunk> = BTreeMap::new();
    let mut stats = Stats::default();
    for line in text.lines() {
        let Some(t) = Tree::parse(line) else {
            if !line.trim().is_empty() && !line.trim_start().starts_with('#') {
                stats.skipped += 1;
            }
            continue;
        };
        // makeZUpFrame: local X = south, Y = east, Z = up (C223 axis fix).
        let east_m = t.y;
        let north_m = -t.x;
        let up_m = t.z;
        let pos = [
            (anchor[0] + east[0] * east_m + north[0] * north_m + up[0] * up_m) as f32,
            (anchor[1] + east[1] * east_m + north[1] * north_m + up[1] * up_m) as f32,
            (anchor[2] + east[2] * east_m + north[2] * north_m + up[2] * up_m) as f32,
        ];
        if let Some(block) = blocked
            && block(pos)
        {
            stats.skipped += 1;
            continue;
        }
        let h = hash01(t.x, t.y, t.z);
        let variety = ((h * varieties).floor() as usize).min(varieties as usize - 1);
        let u0 = variety as f64 / varieties;
        let u1 = (variety as f64 + 1.0) / varieties;
        let scale = 0.6 + 0.6 * hash01(t.y, t.z, t.x);
        let height = f64::from(mat.height_m) * scale;
        let width = f64::from(mat.width_m) * scale;
        let angle = hash01(t.z, t.x, t.y) * std::f64::consts::PI;
        let key = ((t.x / CELL_M).floor() as i32, (t.y / CELL_M).floor() as i32);
        let chunk = cells.entry(key).or_default();
        // Two crossed vertical quads (4 triangles per tree); UV strip 0.234
        // high, V flipped like the AC3D loader (wgpu v=0 is the top row).
        let mut add_quad = |theta: f32| {
            let dir_e = theta.cos();
            let dir_n = theta.sin();
            let dx = east[0] as f32 * dir_e + north[0] as f32 * dir_n;
            let dy = east[1] as f32 * dir_e + north[1] as f32 * dir_n;
            let dz = east[2] as f32 * dir_e + north[2] as f32 * dir_n;
            let half = width * 0.5;
            let hf = height as f32;
            let p0 = [
                pos[0] - dx * half as f32,
                pos[1] - dy * half as f32,
                pos[2] - dz * half as f32,
            ];
            let p1 = [
                pos[0] + dx * half as f32,
                pos[1] + dy * half as f32,
                pos[2] + dz * half as f32,
            ];
            let top = [up[0] as f32, up[1] as f32, up[2] as f32];
            let p2 = [
                p1[0] + top[0] * hf,
                p1[1] + top[1] * hf,
                p1[2] + top[2] * hf,
            ];
            let p3 = [
                p0[0] + top[0] * hf,
                p0[1] + top[1] * hf,
                p0[2] + top[2] * hf,
            ];
            let base_i = chunk.positions.len() as u32;
            for p in [p0, p1, p2, p3] {
                chunk.positions.push(p);
                chunk.normals.push(top);
            }
            chunk.uvs.extend_from_slice(&[
                [u0 as f32, 1.0],
                [u1 as f32, 1.0],
                [u1 as f32, 1.0 - 0.234],
                [u0 as f32, 1.0 - 0.234],
            ]);
            chunk.indices.extend_from_slice(&[
                base_i,
                base_i + 1,
                base_i + 2,
                base_i,
                base_i + 2,
                base_i + 3,
            ]);
        };
        add_quad(angle as f32);
        add_quad(angle as f32 + std::f32::consts::FRAC_PI_2);
        stats.trees += 1;
    }
    let mut out = Vec::with_capacity(cells.len());
    let tex = texture.unwrap_or(&mat.texture);
    for ((cx, cy), chunk) in cells {
        if chunk.indices.is_empty() {
            continue;
        }
        out.push(Mesh {
            name: format!("osm_trees_{cx}_{cy}"),
            positions: chunk.positions,
            normals: chunk.normals,
            uvs: chunk.uvs,
            indices: chunk.indices,
            material: Material {
                name: "OSMTrees".into(),
                diffuse: [0.85, 0.9, 0.8],
                ambient: [0.45, 0.5, 0.45],
                ..Default::default()
            },
            texture: Some(tex.to_path_buf()),
            blend: Blend::Cutout,
            casts_shadow: false,
            wrap: true,
            double_sided: true,
            night_color: Vec::new(),
        });
    }
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trees_use_south_east_axes_and_cutout_quads() {
        let dir = std::env::temp_dir().join(format!("fgosm-trees-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("trees.txt");
        std::fs::write(&file, "100 200 50\n# commento\n500 200 52\n").unwrap();
        let mat = TreeTexture {
            texture: dir.join("trees.png"),
            varieties: 8.0,
            height_m: 20.0,
            width_m: 10.0,
            range_m: 1000.0,
        };
        let origin = fg_scene::geo::geod_to_ecef(47.3, 11.4, 0.0);
        let (meshes, stats) = load(&file, 47.3, 11.4, 0.0, origin, &mat, None, None);
        assert_eq!(stats.trees, 2);
        assert_eq!(stats.skipped, 0);
        assert!(
            meshes
                .iter()
                .all(|m| m.blend == Blend::Cutout && !m.casts_shadow)
        );
        assert_eq!(meshes[0].triangle_count(), 8, "2 alberi × 4 triangoli");
        // A tree at X=100 (south), Y=200 (east) is 200 m east and 100 m south.
        let anchor = fg_scene::geo::geod_to_ecef(47.3, 11.4, 0.0);
        let (e, n, _) = fg_scene::geo::enu_basis(47.3, 11.4);
        let p = meshes[0].positions[0];
        let rel = [
            f64::from(p[0]) - (anchor[0] - origin[0]),
            f64::from(p[1]) - (anchor[1] - origin[1]),
            f64::from(p[2]) - (anchor[2] - origin[2]),
        ];
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!((dot(rel, e) - 200.0).abs() < 10.0, "east {}", dot(rel, e));
        assert!((dot(rel, n) + 100.0).abs() < 10.0, "north {}", dot(rel, n));
        // UVs lie in one strip of the atlas [0, 1], V flipped.
        for uv in &meshes[0].uvs {
            assert!(uv[0] >= 0.0 && uv[0] <= 1.0, "u {uv:?}");
            assert!(uv[1] > 0.7 && uv[1] <= 1.0, "v {uv:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
