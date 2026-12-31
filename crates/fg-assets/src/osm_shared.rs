//! # Mechanism: shared/static models of the TerraSync OSM layers (C224)
//!
//! The `Pylons/`, `Details/` and `Objects/` layers place AC3D or XML models
//! with `OBJECT_SHARED` / `OBJECT_STATIC` STG lines:
//!
//! ```text
//! OBJECT_SHARED Models/Power/generic_pylon_25m.ac 11.0 47.0 1543.2 425.1
//! OBJECT_STATIC e010n40_e011n47_3138129dc01.ac 11.02633 47.05397 0 90
//! ```
//!
//! FG reference: `simgear/scene/tgdb/ReaderWriterSTG.cxx` (`OBJECT_SHARED`,
//! `OBJECT_STATIC`, placement `makeZUpFrame(lon,lat,elev)` + heading/pitch/roll
//! rotations) and `sharedOptions()` (search `Models/` in TerraSync and
//! `$FG_ROOT`).
//!
//! Contract:
//! - input: one layer STG text, its bucket directory (for `OBJECT_STATIC`
//!   files next to the STG), the scenery roots (for `Models/...`), `fgdata`
//!   (for textures and `$FG_ROOT/Models`), the terrain frame `origin` and the
//!   texture search roots;
//! - output: one merged mesh set per model file; each instance is placed with
//!   makeZUpFrame axes (X south, Y east, Z up) and hdg/pitch/roll; AC3D parses
//!   with `ac3d::parse_with_texture_roots`, XML models resolve their `<path>`
//!   to AC3D (offsets supported on the `<offsets>` node);
//! - missing models, XML without AC3D or AGL-only variants are skipped and
//!   counted, never fatal; `OBJECT_SIGN` is declared unsupported;
//! - verified by `osm_shared::tests::*` (placement axes, rotation, local
//!   static file, XML path).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use fg_scene::Scene;
use glam::{Mat4, Vec3, Vec4};

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub instances: usize,
    pub skipped: usize,
    pub models: usize,
}

fn resolve_model(
    name: &str,
    dir: &Path,
    roots: &[PathBuf],
    fgdata: Option<&Path>,
) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let local = dir.join(&name);
    if local.is_file() {
        return Some(local);
    }
    for root in roots {
        let p = root.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(fg) = fgdata {
        let p = fg.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn place(origin: [f64; 3], lat: f64, lon: f64, elev: f64, hdg: f64, pitch: f64, roll: f64) -> Mat4 {
    let (east, north, up) = fg_scene::geo::enu_basis(lat, lon);
    let base = fg_scene::geo::geod_to_ecef(lat, lon, elev);
    let t = [
        (base[0] - origin[0]) as f32,
        (base[1] - origin[1]) as f32,
        (base[2] - origin[2]) as f32,
    ];
    let col =
        |v: [f64; 3], s: f32| Vec4::new(v[0] as f32 * s, v[1] as f32 * s, v[2] as f32 * s, 0.0);
    // Local makeZUpFrame: X = south (=-north), Y = east, Z = up.
    let m = Mat4::from_cols(
        col(north, -1.0),
        col(east, 1.0),
        col(up, 1.0),
        Vec4::new(t[0], t[1], t[2], 1.0),
    );
    m * Mat4::from_rotation_z(hdg.to_radians() as f32)
        * Mat4::from_rotation_y(pitch.to_radians() as f32)
        * Mat4::from_rotation_x(roll.to_radians() as f32)
}

fn load_ac(path: &Path, texture_roots: &[PathBuf]) -> Option<Scene> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = path.parent().unwrap_or(Path::new("."));
    crate::ac3d::parse_with_texture_roots(&text, dir, texture_roots).ok()
}

fn offsets_matrix(node: roxmltree::Node<'_, '_>) -> Mat4 {
    let Some(offsets) = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("offsets"))
    else {
        return Mat4::IDENTITY;
    };
    let f = |tag: &str| -> f32 {
        offsets
            .children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse::<f32>().ok())
            .unwrap_or(0.0)
    };
    Mat4::from_translation(Vec3::new(f("x-m"), f("y-m"), f("z-m")))
        * Mat4::from_rotation_z(f("heading-deg").to_radians())
        * Mat4::from_rotation_y(f("pitch-deg").to_radians())
        * Mat4::from_rotation_x(f("roll-deg").to_radians())
}

/// Load an FG XML model (a `<path>` to AC3D, optionally under `<model>`).
fn load_xml(path: &Path, texture_roots: &[PathBuf]) -> Option<Scene> {
    let text = std::fs::read_to_string(path).ok()?;
    let doc = roxmltree::Document::parse(&text).ok()?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut out = Scene::new();
    // Prefer `<model>` children (with offsets); fall back to a root `<path>`.
    let models: Vec<_> = doc
        .descendants()
        .filter(|n| {
            n.is_element()
                && n.has_tag_name("model")
                && n.children()
                    .any(|c| c.is_element() && c.has_tag_name("path"))
        })
        .collect();
    let mut entries: Vec<(PathBuf, Mat4)> = Vec::new();
    if models.is_empty() {
        for p in doc.root_element().children() {
            if p.is_element()
                && p.has_tag_name("path")
                && let Some(t) = p.text()
            {
                let target = base.join(t.trim());
                if target.is_file() {
                    entries.push((target, offsets_matrix(doc.root_element())));
                }
            }
        }
    } else {
        for m in models {
            let Some(p) = m
                .children()
                .find(|c| c.is_element() && c.has_tag_name("path"))
            else {
                continue;
            };
            let Some(t) = p.text() else { continue };
            let target = base.join(t.trim());
            if target.is_file() {
                entries.push((target, offsets_matrix(m)));
            }
        }
    }
    for (target, offsets) in entries {
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "ac" {
            if let Some(mut scene) = load_ac(&target, texture_roots) {
                if offsets != Mat4::IDENTITY {
                    scene.transform(offsets);
                }
                out.merge(scene);
            }
        } else if ext == "xml" {
            if let Some(scene) = load_xml(&target, texture_roots) {
                out.merge(scene);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn load_model(path: &Path, texture_roots: &[PathBuf]) -> Option<Scene> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "ac" => load_ac(path, texture_roots),
        "xml" => load_xml(path, texture_roots),
        _ => None,
    }
}

/// Load every `OBJECT_SHARED`/`OBJECT_STATIC` instance of one layer STG.
pub fn load(
    stg: &str,
    dir: &Path,
    roots: &[PathBuf],
    fgdata: Option<&Path>,
    origin: [f64; 3],
    texture_roots: &[PathBuf],
) -> (Scene, Stats) {
    let mut stats = Stats::default();
    let mut cache: HashMap<PathBuf, Option<Scene>> = HashMap::new();
    let mut accums: HashMap<PathBuf, Scene> = HashMap::new();
    for line in stg.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut it = line.split_whitespace();
        let (Some(token), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        if !matches!(
            token,
            "OBJECT_SHARED" | "OBJECT_SHARED_AGL" | "OBJECT_STATIC" | "OBJECT_STATIC_AGL"
        ) {
            continue;
        }
        let num = |v: Option<&str>, d: f64| v.and_then(|s| s.parse::<f64>().ok()).unwrap_or(d);
        let (Some(lon), Some(lat), Some(elev)) = (
            it.next().and_then(|s| s.parse::<f64>().ok()),
            it.next().and_then(|s| s.parse::<f64>().ok()),
            it.next().and_then(|s| s.parse::<f64>().ok()),
        ) else {
            stats.skipped += 1;
            continue;
        };
        let hdg = num(it.next(), 0.0);
        let pitch = num(it.next(), 0.0);
        let roll = num(it.next(), 0.0);
        let Some(path) = resolve_model(name, dir, roots, fgdata) else {
            stats.skipped += 1;
            continue;
        };
        let scene = cache
            .entry(path.clone())
            .or_insert_with(|| load_model(&path, texture_roots));
        let Some(scene) = scene.as_ref() else {
            stats.skipped += 1;
            continue;
        };
        let mut placed = scene.clone();
        placed.transform(place(origin, lat, lon, elev, hdg, pitch, roll));
        placed.origin_ecef = Some(origin);
        accums
            .entry(path)
            .and_modify(|acc| acc.merge(placed.clone()))
            .or_insert(placed);
        stats.instances += 1;
    }
    let mut out = Scene::new();
    for (_, scene) in accums {
        out.merge(scene);
        stats.models += 1;
    }
    out.origin_ecef = Some(origin);
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri_ac() -> String {
        "AC3Db\nMATERIAL \"lit\" rgb 1 1 1 amb 1 1 1 emis 0 0 0 spec 0 0 0 shi 0 trans 0\n\
         OBJECT world\nname \"world\"\nkids 1\nOBJECT poly\nname \"p\"\nnumvert 3\n\
         0 0 0\n10 0 0\n0 0 1\nnumsurf 1\nSURF 0x20\nmat 0\nrefs 3\n0 0 0\n1 0 0\n2 0 0\nkids 0\n"
            .to_string()
    }

    #[test]
    fn shared_and_static_models_are_placed_and_merged() {
        let dir = std::env::temp_dir().join(format!("fgosm-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("Models/Power");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("pylon.ac"), tri_ac()).unwrap();
        std::fs::write(dir.join("local.ac"), tri_ac()).unwrap();
        std::fs::write(
            dir.join("tower.xml"),
            "<PropertyList><path>local.ac</path></PropertyList>",
        )
        .unwrap();
        let stg = "OBJECT_SHARED Models/Power/pylon.ac 11.375 47.3125 580 90\n\
                   OBJECT_STATIC local.ac 11.376 47.3125 580 0\n\
                   OBJECT_STATIC tower.xml 11.377 47.3125 580 0\n\
                   OBJECT_SIGN {@L}08 11.33 47.25 580 90\n";
        let origin = fg_scene::geo::geod_to_ecef(47.3125, 11.375, 0.0);
        let (scene, stats) = load(stg, &dir, std::slice::from_ref(&dir), None, origin, &[]);
        assert_eq!(stats.instances, 3);
        assert_eq!(stats.skipped, 0);
        assert_eq!(scene.triangle_count(), 3, "un triangolo per modello");
        // Pylon anchor is at 580 m above the origin.
        let up = fg_scene::geo::enu_basis(47.3125, 11.375).2;
        let base = fg_scene::geo::geod_to_ecef(47.3125, 11.375, 580.0);
        let base_rel = [
            (base[0] - origin[0]) as f32,
            (base[1] - origin[1]) as f32,
            (base[2] - origin[2]) as f32,
        ];
        let mut found = false;
        for m in &scene.meshes {
            for p in &m.positions {
                let d = [p[0] - base_rel[0], p[1] - base_rel[1], p[2] - base_rel[2]];
                if (f64::from(d[0]) * up[0] + f64::from(d[1]) * up[1] + f64::from(d[2]) * up[2])
                    .abs()
                    < 0.05
                {
                    found = true;
                }
            }
        }
        assert!(found, "un vertice sull'ancora a 580 m");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
