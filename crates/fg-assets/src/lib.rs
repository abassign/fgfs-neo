//! Asset loaders for the FG data formats.
//!
//! F0 starts with AC3D (`.ac`) because it is text, self-contained and enough to
//! validate the whole pipeline (parser -> scene -> wgpu -> PNG). BTG/STG/XML
//! loaders will be added behind the same `Scene` output.

pub mod ac3d;
pub mod aircraft;
pub mod airport_lights;
pub mod anim;
pub mod btg;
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
pub mod osm;
pub mod osm_buildings;
pub mod osm_collide;
pub mod osm_night;
pub mod osm_roads;
pub mod osm_shared;
pub mod osm_trees;
pub mod prop_bridge;
pub mod scenery;
pub mod submodels;
pub mod terrain;
pub mod views;

use std::path::Path;

use anyhow::Context;
use fg_scene::Scene;

pub use filter::ModelFilter;

/// The navigation database lives in its own crate since A17 (`fg-navdata`):
/// it has no dependency on the scene (or on anything else) and the route
/// planner (`fg-route`) needs it without the asset loaders. The name is kept
/// so the Nasal bindings and the binaries read `crate::navdata::…` as before.
pub use fg_navdata as navdata;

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

/// Load **several** scenery tiles into one scene, each in the first tile's frame.
///
/// `decode_binobj` writes every tile in coordinates relative to **its own**
/// `# gbs` ECEF origin, so two neighbouring tiles are not comparable as they
/// are written. The scene frame is the ECEF frame translated by the tile origin
/// (`fg_scene::geo::geod_to_scene`), so placing tile *k* in the first tile's
/// frame is the pure translation `origin_k - origin_0`, computed in f64 and
/// baked once as f32. A 3x3 block spans ~40 km, where the f32 step is ~4 mm —
/// two orders of magnitude below the terrain's own resolution, and the floating
/// origin still moves the whole scene next to the camera before drawing.
///
/// The **first** tile is the reference: pass the one whose frame you mean, the
/// others are placed around it. A tile without `# gbs` can only be used alone
/// (one tile = its own coordinates are the scene).
pub fn load_tiles(
    paths: &[std::path::PathBuf],
    materials: Option<&materials::MaterialLibrary>,
) -> anyhow::Result<Scene> {
    let mut out = Scene::new();
    // One tangent plane per tile (the parser projects the world-mapped UVs on
    // the tile's own origin), so the merge must not move the vertices *before*
    // they are parsed: parse, then translate.
    let mut reference: Option<[f64; 3]> = None;
    for path in paths {
        let mut tile = load_obj_with_materials(path, materials)?;
        let Some(origin) = tile.origin_ecef else {
            anyhow::ensure!(
                paths.len() == 1,
                "{}: OBJ senza riga '# gbs', non si può comporre con gli altri (l'origine ECEF è ciò che li allinea)",
                path.display()
            );
            out.merge(tile);
            continue;
        };
        let reference = *reference.get_or_insert(origin);
        let offset = [
            origin[0] - reference[0],
            origin[1] - reference[1],
            origin[2] - reference[2],
        ];
        if offset.iter().any(|v| v.abs() > 1e-9) {
            tile.transform(glam::Mat4::from_translation(glam::Vec3::new(
                offset[0] as f32,
                offset[1] as f32,
                offset[2] as f32,
            )));
        }
        out.merge(tile);
    }
    Ok(out)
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

#[cfg(test)]
mod tile_tests {
    use super::*;
    use std::path::PathBuf;

    /// A one-triangle tile whose `# gbs` is the given ECEF origin and whose
    /// vertices span `x` in `0..size` metres (tile-local, as `decode_binobj`
    /// writes them).
    fn tile(dir: &std::path::Path, name: &str, origin: [f64; 3], size: f32) -> PathBuf {
        let path = dir.join(name);
        let text = format!(
            "# FGFS Scenery\n# Version 7\n# gbs {:.9} {:.9} {:.9}\n\
             # usemtl Grass\nv 0 0 0\nv {size} 0 0\nv 0 {size} 0\nvn 0 0 1\nf 0//0 1//0 2//0\n",
            origin[0], origin[1], origin[2]
        );
        std::fs::write(&path, text).expect("scrivi OBJ finto");
        path
    }

    #[test]
    fn adjacent_tiles_are_placed_by_their_own_origin() {
        // Two tiles of the Innsbruck block (`e011n47/3138130` and its eastern
        // neighbour `3138131`): same latitude, 1/8 degree of longitude apart.
        // Each OBJ is written around its own origin, so without the placement the
        // second tile would land on top of the first - the "island" look.
        let dir = std::env::temp_dir().join(format!("fg-tiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lat = 47.3125;
        let lon = 11.25;
        let first = tile(
            &dir,
            "a.obj",
            fg_scene::geo::geod_to_ecef(lat, lon, 0.0),
            100.0,
        );
        let second = tile(
            &dir,
            "b.obj",
            fg_scene::geo::geod_to_ecef(lat, lon + 0.125, 0.0),
            100.0,
        );
        let scene = load_tiles(&[first, second], None).expect("due tile");
        assert_eq!(scene.meshes.len(), 2, "un mesh per tile");
        // The reference frame is the **first** tile's origin (written with 9
        // decimals, so the comparison is micrometres).
        let reference = scene.origin_ecef.expect("origine del primo tile");
        let expected = fg_scene::geo::geod_to_ecef(lat, lon, 0.0);
        for axis in 0..3 {
            assert!(
                (reference[axis] - expected[axis]).abs() < 1e-6,
                "origine {reference:?} != {expected:?}"
            );
        }
        // The second tile starts where the first ends: 1/8 degree of longitude
        // at 47.3 deg is ~9.42 km east. The scene frame is the **ECEF** frame
        // translated (see `geod_to_scene`), so the offset is a 3D ECEF vector:
        // project it on the local ENU to say it in metres north/east.
        let a_origin = fg_scene::geo::geod_to_ecef(lat, lon, 0.0);
        let b_origin = fg_scene::geo::geod_to_ecef(lat, lon + 0.125, 0.0);
        let d = [
            b_origin[0] - a_origin[0],
            b_origin[1] - a_origin[1],
            b_origin[2] - a_origin[2],
        ];
        let (east, north, up) = fg_scene::geo::enu_basis(lat, lon);
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let expected = 0.125 * 111_320.0 * lat.to_radians().cos();
        assert!(
            (dot(d, east) - expected).abs() < 100.0,
            "est {:.0} m",
            dot(d, east)
        );
        assert!(dot(d, north).abs() < 10.0, "nord {:.0} m", dot(d, north));
        assert!(dot(d, up).abs() < 30.0, "su {:.0} m", dot(d, up));
        // …and the translation is baked into the second tile's vertices.
        let b = scene.meshes[1].bounds();
        for (axis, (got, want)) in b.min.to_array().iter().zip(d.iter()).enumerate() {
            assert!(
                (f64::from(*got) - want).abs() < 1.0,
                "asse {axis}: {got:.1} m, atteso {want:.1} m"
            );
        }
        // Not stacked on top of each other (the bug this fixes): the two tile
        // centres are ~9.4 km apart, while each tile is 141 m across.
        let distance = (b.center() - scene.meshes[0].bounds().center()).length();
        assert!(
            (f64::from(distance) - expected).abs() < 200.0,
            "centri a {distance:.0} m, attesi ~{expected:.0} m"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tile_without_an_origin_cannot_be_composed() {
        let dir = std::env::temp_dir().join(format!("fg-tiles-no-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("no-gbs.obj");
        std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n").unwrap();
        let with_origin = tile(&dir, "a.obj", [1.0, 2.0, 3.0], 10.0);
        assert!(load_tiles(&[with_origin.clone(), path.clone()], None).is_err());
        // Alone it is fine: its own coordinates are the scene.
        assert!(load_tiles(&[path], None).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
