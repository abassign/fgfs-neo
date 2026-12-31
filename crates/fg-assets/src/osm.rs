//! # Mechanism: OpenStreetMap scenery layers (FlightGear TerraSync)
//!
//! TerraSync ships OSM-derived geography as extra scenery layers next to the
//! terrain: `Roads/` (roads and railways) and `Buildings/` (osm2city meshes).
//! Each bucket has a `.stg` naming AC3D files with their anchor:
//!
//! ```text
//! OBJECT_ROAD_DETAILED e010n40_e011n47_3138120r02.ac 11.02639 47.21495 2013.63 0
//! ```
//!
//! FG reference: `simgear/scene/tgdb/ReaderWriterSTG.cxx` (`ROAD_ROUGH`,
//! `ROAD_DETAILED`, `RAILWAY_ROUGH`, `RAILWAY_DETAILED`, `BUILDING_MESH_*`)
//! and `OsgMath.hxx` (`makeZUpFrame`: local X = south, Y = east, Z = up).
//!
//! Contract:
//! - input: scenery roots (a root with `Roads/` and/or `Buildings/`), the
//!   bucket, the tile-frame ECEF `origin` and the options (`roads`,
//!   `railways`, `buildings`, `detailed`): detailed meshes are used when
//!   `detailed` is on, rough ones otherwise;
//! - each AC3D file is parsed with `ac3d::parse` (which already yields FG's
//!   makeZUpFrame local axes) and placed at its anchor `(lon, lat, elev,
//!   heading)` in the frame of `origin`; raw AC heights are relative to the
//!   anchor elevation (verified against the terrain: 4 m mean error in the
//!   Ötztal, C220);
//! - textures like `Textures/osm2city/roads.png` resolve from `fgdata`
//!   (passed as `texture_roots`) because TerraSync has no `Textures/`;
//! - output: `None` when the layer is off or no entry survives the filter; a
//!   missing layer/STG is not an error.
//!
//! Verified by: `osm::tests::*` (options toggle the STG tokens, the raw AC
//! frame is placed east/south/up as FG does, anchor elevation adds to height).
//! - `BUILDING_LIST` entries are passed to [`crate::osm_buildings`] (C223),
//!   so the dense procedural city fabric is rendered and casts shadows;
//! - Not supported: `TREE_LIST` forest lists, draped `LINE_FEATURE_LIST`,
//!   `OBJECT_SHARED` models of the other TerraSync layers (`Pylons`,
//!   `Details`, `Objects`), pitch/roll of STG entries.

use std::path::{Path, PathBuf};

use fg_props::Tree;
use fg_scene::Scene;
use glam::{Mat4, Vec4};

use crate::ac3d;
use crate::scenery::Bucket;

/// Which OSM layers to draw. All fields default on, like FlightGear's
/// `/sim/rendering/random-buildings` (C223: buildings include the procedural
/// `BUILDING_LIST` fabric).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsmOptions {
    pub roads: bool,
    pub railways: bool,
    pub buildings: bool,
    /// `Trees/` `TREE_LIST` forests (C224).
    pub trees: bool,
    /// `Pylons/` shared power pylons and generated pylon meshes (C224).
    pub pylons: bool,
    /// `Details/` poles and street furniture (C224).
    pub details: bool,
    /// `Objects/` airport/shared objects (C224).
    pub objects: bool,
    /// `true` → `*_DETAILED` meshes, `false` → `*_ROUGH`.
    pub detailed: bool,
    /// C230: night street-light mix (percentages) and brightness (0..200 %).
    pub night_warm_pct: u8,
    pub night_sodium_pct: u8,
    pub night_led_pct: u8,
    pub night_warm_br: u16,
    pub night_sodium_br: u16,
    pub night_led_br: u16,
}

impl Default for OsmOptions {
    fn default() -> Self {
        Self {
            roads: true,
            railways: true,
            buildings: true,
            trees: true,
            pylons: true,
            details: true,
            objects: true,
            detailed: true,
            night_warm_pct: 30,
            night_sodium_pct: 20,
            night_led_pct: 50,
            night_warm_br: 100,
            night_sodium_br: 100,
            night_led_br: 100,
        }
    }
}

impl OsmOptions {
    /// Read the live options from the property tree (`/sim/rendering/osm/*`),
    /// as published by the launcher's [OSM] tab.
    pub fn from_tree(tree: &Tree) -> Self {
        let d = Self::default();
        Self {
            roads: tree.get_bool("/sim/rendering/osm/roads", d.roads),
            railways: tree.get_bool("/sim/rendering/osm/railways", d.railways),
            buildings: tree.get_bool("/sim/rendering/osm/buildings", d.buildings),
            trees: tree.get_bool("/sim/rendering/osm/trees", d.trees),
            pylons: tree.get_bool("/sim/rendering/osm/pylons", d.pylons),
            details: tree.get_bool("/sim/rendering/osm/details", d.details),
            objects: tree.get_bool("/sim/rendering/osm/objects", d.objects),
            detailed: tree.get_bool("/sim/rendering/osm/detailed", d.detailed),
            night_warm_pct: tree
                .get_number(
                    "/sim/rendering/osm/night/warm-pct",
                    f64::from(d.night_warm_pct),
                )
                .clamp(0.0, 100.0) as u8,
            night_sodium_pct: tree
                .get_number(
                    "/sim/rendering/osm/night/sodium-pct",
                    f64::from(d.night_sodium_pct),
                )
                .clamp(0.0, 100.0) as u8,
            night_led_pct: tree
                .get_number(
                    "/sim/rendering/osm/night/led-pct",
                    f64::from(d.night_led_pct),
                )
                .clamp(0.0, 100.0) as u8,
            night_warm_br: tree
                .get_number("/sim/rendering/osm/night/warm-br", d.night_warm_br as f64)
                .clamp(0.0, 200.0) as u16,
            night_sodium_br: tree
                .get_number(
                    "/sim/rendering/osm/night/sodium-br",
                    d.night_sodium_br as f64,
                )
                .clamp(0.0, 200.0) as u16,
            night_led_br: tree
                .get_number("/sim/rendering/osm/night/led-br", d.night_led_br as f64)
                .clamp(0.0, 200.0) as u16,
        }
    }

    /// True when the scenery **geometry** options match: the six night-light
    /// sliders are excluded, because the shader reads them every frame and a
    /// change must not reload the OSM buckets.
    pub fn same_layers(&self, other: &Self) -> bool {
        self.roads == other.roads
            && self.railways == other.railways
            && self.buildings == other.buildings
            && self.trees == other.trees
            && self.pylons == other.pylons
            && self.details == other.details
            && self.objects == other.objects
            && self.detailed == other.detailed
    }

    /// Every layer off: skips the whole layer (used by synthetic tests).
    pub fn off() -> Self {
        Self {
            roads: false,
            railways: false,
            buildings: false,
            trees: false,
            pylons: false,
            details: false,
            objects: false,
            detailed: true,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Railway,
    Building,
}

/// Does this STG token name a mesh of a selected layer/detail level?
fn wanted_token(layer: &str, token: &str, opts: &OsmOptions) -> Option<Kind> {
    let detailed = opts.detailed;
    let building = if layer == "Pylons" {
        opts.pylons
    } else if layer == "Buildings" {
        opts.buildings
    } else {
        false
    };
    match token {
        "OBJECT_RAILWAY_DETAILED" if opts.railways && detailed => Some(Kind::Railway),
        "OBJECT_RAILWAY_ROUGH" if opts.railways => Some(Kind::Railway),
        "OBJECT_BUILDING_MESH_DETAILED" if building && detailed => Some(Kind::Building),
        "OBJECT_BUILDING_MESH_ROUGH" if building && !detailed => Some(Kind::Building),
        _ => None,
    }
}

/// Load the OSM meshes of one bucket into the frame of `origin`.
pub fn scene(
    roots: &[PathBuf],
    bucket: Bucket,
    origin: [f64; 3],
    fgdata: Option<&Path>,
    materials: Option<&crate::materials::MaterialLibrary>,
    opts: &OsmOptions,
) -> Option<Scene> {
    if !opts.roads
        && !opts.railways
        && !opts.buildings
        && !opts.trees
        && !opts.pylons
        && !opts.details
        && !opts.objects
    {
        return None;
    }
    let expanded = crate::scenery::expand_roots(roots);
    let mut texture_roots: Vec<PathBuf> = fgdata.into_iter().map(Path::to_path_buf).collect();
    texture_roots.extend(expanded.iter().cloned());
    let buildings_texture = fgdata
        .map(|d| d.join("Textures/buildings.png"))
        .filter(|p| p.is_file());
    let mut out = Scene::new();
    let mut files = 0usize;
    let mut procedural_buildings = 0usize;
    let mut skipped_buildings = 0usize;
    let mut trees = 0usize;
    let mut shared_objects = 0usize;
    let mut road_stats = crate::osm_roads::Stats::default();
    // C228: collision index of roads/railways/buildings for filtering
    // procedural houses and trees (projected onto the bucket ENU axes).
    let (be, bn, _) = fg_scene::geo::enu_basis(bucket.center_lat(), bucket.center_lon());
    let mut blocked = crate::osm_collide::FootprintIndex::new(8.0);
    // Roads + railways only (buildings may not overlap infrastructure, while
    // trees must avoid infrastructure *and* buildings).
    let mut infra = crate::osm_collide::FootprintIndex::new(8.0);
    let mut building_meshes: Vec<usize> = Vec::new();
    for layer in [
        "Roads",
        "Buildings",
        "Trees",
        "Pylons",
        "Details",
        "Objects",
    ] {
        let Some(dir) = expanded
            .iter()
            .map(|r| r.join(layer).join(bucket.base_path()))
            .find(|d| d.is_dir())
        else {
            continue;
        };
        let index = bucket.index().to_string();
        let stg = dir.join(format!("{index}.stg"));
        let stg = if stg.is_file() {
            stg
        } else {
            dir.join(format!("{index}.stg.gz"))
        };
        let Ok(text) = crate::scenery::read_maybe_gz(&stg) else {
            continue;
        };
        // Trees, pylons, details and objects have their own whole-STG loaders.
        match layer {
            "Trees" if opts.trees => {
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or("");
                    let mut it = line.split_whitespace();
                    let (Some(token), Some(name), Some(material)) =
                        (it.next(), it.next(), it.next())
                    else {
                        continue;
                    };
                    if token != "TREE_LIST" {
                        continue;
                    }
                    let num = |v: Option<&str>| v.and_then(|s| s.parse::<f64>().ok());
                    let mut rest = it;
                    let (Some(lon), Some(lat), Some(elev)) =
                        (num(rest.next()), num(rest.next()), num(rest.next()))
                    else {
                        continue;
                    };
                    let tree_mat = materials
                        .and_then(|m| m.tree(material))
                        .cloned()
                        .or_else(|| {
                            fgdata.and_then(|d| {
                                crate::materials::MaterialLibrary::load_at(d, lat, lon)
                                    .ok()
                                    .and_then(|lib| lib.tree(material).cloned())
                            })
                        })
                        .or_else(|| {
                            fgdata.and_then(crate::materials::MaterialLibrary::default_tree)
                        });
                    let Some(tree_mat) = tree_mat else {
                        continue;
                    };
                    let path = dir.join(name);
                    let block_tree = |p: [f32; 3]| blocked.blocked_world(p, be, bn, 0.3);
                    let (meshes, stats) = crate::osm_trees::load(
                        &path,
                        lat,
                        lon,
                        elev,
                        origin,
                        &tree_mat,
                        Some(&tree_mat.texture),
                        Some(&block_tree),
                    );
                    trees += stats.trees;
                    skipped_buildings += stats.skipped;
                    if !meshes.is_empty() {
                        files += 1;
                        for mesh in meshes {
                            out.push(mesh);
                        }
                    }
                }
                continue;
            }
            "Roads" if opts.roads => {
                let roads_tex = fgdata
                    .map(|d| d.join("Textures/osm2city/roads.png"))
                    .filter(|p| p.is_file());
                let (meshes, stats) = crate::osm_roads::process(
                    &text,
                    &dir,
                    origin,
                    opts.detailed,
                    roads_tex.as_deref(),
                );
                road_stats.components += stats.components;
                road_stats.caps += stats.caps;
                road_stats.seams += stats.seams;
                road_stats.junctions += stats.junctions;
                road_stats.patch_tris += stats.patch_tris;
                road_stats.marking_quads += stats.marking_quads;
                files += 1;
                for mesh in meshes {
                    if mesh.name != "osm_road_markings" {
                        blocked.add_mesh(&mesh, be, bn);
                        infra.add_mesh(&mesh, be, bn);
                    }
                    out.push(mesh);
                }
            }
            "Pylons" | "Details" | "Objects" => {
                let enabled = match layer {
                    "Pylons" => opts.pylons,
                    "Details" => opts.details,
                    _ => opts.objects,
                };
                if enabled {
                    let (scene, stats) = crate::osm_shared::load(
                        &text,
                        &dir,
                        &expanded,
                        fgdata,
                        origin,
                        &texture_roots,
                    );
                    shared_objects += stats.instances;
                    skipped_buildings += stats.skipped;
                    if !scene.is_empty() {
                        files += 1;
                        out.merge(scene);
                    }
                }
                if layer != "Pylons" {
                    continue;
                }
            }
            _ => {}
        }
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let mut it = line.split_whitespace();
            let (Some(token), Some(name)) = (it.next(), it.next()) else {
                continue;
            };
            // `BUILDING_LIST <file> <material> lon lat elev` (C223): procedural
            // buildings from a text list, anchored in the same bucket dir.
            if token == "BUILDING_LIST" {
                if !opts.buildings {
                    continue;
                }
                let _material = it.next();
                let num = |v: Option<&str>| v.and_then(|s| s.parse::<f64>().ok());
                let mut rest = it;
                let (Some(lon), Some(lat), Some(elev)) =
                    (num(rest.next()), num(rest.next()), num(rest.next()))
                else {
                    continue;
                };
                let path = dir.join(name);
                let block_bld = |p: [f32; 3]| infra.blocked_world(p, be, bn, 0.2);
                let (meshes, stats) = crate::osm_buildings::load(
                    &path,
                    lat,
                    lon,
                    elev,
                    origin,
                    buildings_texture.as_deref(),
                    Some(&block_bld),
                );
                procedural_buildings += stats.buildings;
                skipped_buildings += stats.skipped;
                if !meshes.is_empty() {
                    files += 1;
                    for mesh in meshes {
                        blocked.add_mesh(&mesh, be, bn);
                        building_meshes.push(out.meshes.len());
                        out.push(mesh);
                    }
                }
                continue;
            }
            if wanted_token(layer, token, opts).is_none() {
                continue;
            }
            let num = |v: Option<&str>| v.and_then(|s| s.parse::<f64>().ok());
            let mut rest = it;
            let (Some(lon), Some(lat), Some(elev)) =
                (num(rest.next()), num(rest.next()), num(rest.next()))
            else {
                continue;
            };
            let hdg = num(rest.next()).unwrap_or(0.0);
            let path = dir.join(name);
            let Ok(ac) = std::fs::read_to_string(&path) else {
                log::debug!("osm: mesh assente: {}", path.display());
                continue;
            };
            let mut mesh = match ac3d::parse_with_texture_roots(&ac, &dir, &texture_roots) {
                Ok(scene) => scene,
                Err(e) => {
                    log::debug!("osm: {}: {e:#}", path.display());
                    continue;
                }
            };
            place(&mut mesh, origin, lat, lon, elev, hdg);
            if layer == "Buildings" || layer == "Pylons" {
                // OSM AC materials carry placeholder colours ("default" is
                // rgb 0 0 0, "lit" white); FlightGear overrides them with
                // OSM_Road/OSM_Building effects. Using the raw AC colour
                // painted the mat-0 road bands black (many roads looked
                // missing, C227).
                for m in &mut mesh.meshes {
                    m.material.diffuse = [1.0, 1.0, 1.0];
                    m.material.ambient = [0.55, 0.55, 0.55];
                }
            }
            let first_building_mesh = out.meshes.len();
            if layer == "Buildings" {
                for m in &mesh.meshes {
                    blocked.add_mesh(m, be, bn);
                }
            } else if layer == "Roads" {
                // Railways (ROAD tokens are emitted by the C226/C227 task).
                for m in &mesh.meshes {
                    blocked.add_mesh(m, be, bn);
                    infra.add_mesh(m, be, bn);
                }
            }
            mesh.origin_ecef = Some(origin);
            out.merge(mesh);
            if layer == "Buildings" {
                building_meshes.extend(first_building_mesh..out.meshes.len());
            }
            files += 1;
        }
    }
    if out.is_empty() {
        return None;
    }
    if opts.roads && opts.buildings && !building_meshes.is_empty() {
        let (_, _, bu) = fg_scene::geo::enu_basis(bucket.center_lat(), bucket.center_lon());
        crate::osm_night::apply(&mut out.meshes, &building_meshes, be, bn, bu);
    }
    out.origin_ecef = Some(origin);
    log::debug!(
        "osm: bucket {} — {files} file, {} mesh, {} triangoli, {procedural_buildings} edifici procedurali, {trees} alberi, {shared_objects} oggetti condivisi, strade: {} tratti {} estremi {} incroci {} giunti {} triangoli {} strisce ({skipped_buildings} scartati)",
        bucket.index(),
        out.meshes.len(),
        out.triangle_count(),
        road_stats.components,
        road_stats.caps,
        road_stats.junctions,
        road_stats.seams,
        road_stats.patch_tris,
        road_stats.marking_quads
    );
    Some(out)
}

/// Place a parsed AC3D scene at its STG anchor.
///
/// `ac3d::parse` already rotated Y-up AC3D into FG's `makeZUpFrame` local
/// axes: local X = south (-north), Y = east, Z = up. The anchor is at
/// `(lat, lon, elev)` in ECEF; the result is relative to `origin` so the
/// viewer can merge it with the terrain in the same frame.
fn place(mesh: &mut Scene, origin: [f64; 3], lat: f64, lon: f64, elev: f64, hdg: f64) {
    let (east, north, up) = fg_scene::geo::enu_basis(lat, lon);
    let base = fg_scene::geo::geod_to_ecef(lat, lon, elev);
    let t = [
        base[0] - origin[0],
        base[1] - origin[1],
        base[2] - origin[2],
    ];
    let col =
        |v: [f64; 3], s: f32| Vec4::new(v[0] as f32 * s, v[1] as f32 * s, v[2] as f32 * s, 0.0);
    let m = Mat4::from_cols(
        col(north, -1.0),
        col(east, 1.0),
        col(up, 1.0),
        Vec4::new(t[0] as f32, t[1] as f32, t[2] as f32, 1.0),
    );
    let m = if hdg.abs() > 1e-9 {
        m * Mat4::from_rotation_z((hdg as f32).to_radians())
    } else {
        m
    };
    mesh.transform(m);
}

#[cfg(test)]
mod tests;
