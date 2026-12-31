//! # Mechanism: the world — FlightGear scenery tiles around the aircraft
//!
//! The program's first terrain was one pre-decoded tile (`--obj`). This module
//! turns FlightGear's **own scenery tree** (TerraSync: `Terrain/…/*.stg` +
//! `*.btg.gz`, plus the airport BTGs the STG names) into the world around the
//! aircraft, and follows it while flying: whenever the aircraft enters a new
//! scenery bucket (`SGBucket`, 1/8° of latitude), the tiles outside the
//! `radius` neighbourhood are dropped and the new ones loaded.
//!
//! FG reference: `flightgear/src/Scenery/tilemgr.cxx` (the tile manager of the
//! simulator: requests tiles around `/position`, keeps the loaded ones within
//! range), `simgear/scene/tgdb/ReaderWriterSTG.cxx` (tile contents). The tile
//! math and the BTG/STG readers live in `fg-assets::scenery` and
//! `fg-assets::btg`.
//!
//! Contract:
//! - input: the scenery **roots** (later looked up across all of them: the
//!   terrain `Terrain/` of `~/.fgfs/TerraSync` and the satellite
//!   `Orthophotos/` of `~/fgfs-scenery/photoscenery`; a root that holds them
//!   in a subfolder is expanded by `fg-assets::scenery`), the aircraft's
//!   initial geodetic position, a radius in buckets (1 = the 3×3 block around
//!   the aircraft), the FG material library (optional) and whether the
//!   satellite orthophotos overlay the terrain;
//! - the tiles are merged **in one fixed ECEF frame**: the origin of the first
//!   loaded tile (`gbs_center`). Every tile is translated from its own origin
//!   in `f64` and baked as `f32` once, like the multi-tile OBJ path
//!   (`load_tiles`); the floating origin (C97) still follows the aircraft every
//!   frame, so only the camera-relative coordinates stay small;
//! - `follow(lat, lon)` returns a **new merged scene** only when the aircraft's
//!   bucket changed, otherwise `None` — the caller uploads it and replaces the
//!   terrain/ground;
//! - a missing tile (ocean, scenery outside the download) is not fatal: it is
//!   skipped (debug log). A corrupt tile is skipped with a warning. Only an
//!   empty area (no tile at all) is an error at start-up.
//!
//! Verified by: `world::tests::*` (bucket neighbourhood and re-centring on a
//! temporary scenery tree with synthetic BTG tiles).
//!
//! Not supported (yet): asynchronous loading (the re-centre parses and uploads
//! synchronously: measured hitch logged), per-tile GPU draw groups, STG models
//! (buildings/trees/roads/airports), tiles whose STG only names objects,
//! downloading missing tiles (a missing tile is skipped; the scenery roots are
//! auto-detected, the data must be on disk).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::bail;
use fg_assets::materials::MaterialLibrary;
use fg_assets::osm::{self, OsmOptions};
use fg_assets::scenery::{self, Bucket};
use fg_scene::Scene;
use glam::Mat4;

/// The scenery pager: the tiles currently loaded and the map frame.
pub struct World {
    /// Scenery roots in load order (terrain and `Orthophotos/` are looked up
    /// across all of them; the launcher passes `~/fgfs-scenery/photoscenery`
    /// and `~/.fgfs/TerraSync`, or `FG_SCENERY`).
    roots: Vec<PathBuf>,
    radius: u8,
    materials: Option<MaterialLibrary>,
    photoscenery: bool,
    /// ECEF origin of the merged scene frame (`gbs_center` of the first tile).
    origin: [f64; 3],
    /// Bucket the current tile set is centred on.
    center: Bucket,
    /// Loaded tiles, already baked in the frame of `origin`.
    tiles: BTreeMap<i64, Scene>,
    /// OSM layers (C220): options, FG data root for their textures and the
    /// loaded meshes (kept apart from the terrain so toggling a layer does
    /// not re-upload the world).
    osm: OsmOptions,
    fgdata: Option<PathBuf>,
    osm_tiles: BTreeMap<i64, Scene>,
}

impl World {
    /// Load the tiles around `(lat, lon)` and return the pager and the merged
    /// scene (in the first tile's ECEF frame).
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        roots: Vec<PathBuf>,
        lat: f64,
        lon: f64,
        radius: u8,
        materials: Option<MaterialLibrary>,
        photoscenery: bool,
        osm: OsmOptions,
        fgdata: Option<PathBuf>,
    ) -> anyhow::Result<(Self, Scene)> {
        let center = Bucket::from_geod(lat, lon);
        let wanted = center.around(radius);
        let t0 = Instant::now();
        let mut loaded: Vec<(i64, Bucket, Scene)> = Vec::new();
        for b in &wanted {
            match scenery::tile_scene_roots(&roots, *b, materials.as_ref(), photoscenery) {
                Ok(scene) => loaded.push((b.index(), *b, scene)),
                Err(e) => log::debug!("mondo: tile {} assente ({e:#})", b.index()),
            }
        }
        if loaded.is_empty() {
            bail!(
                "nessun tile di terreno attorno a lat={lat:.4} lon={lon:.4} in {} (cerco Terrain/{}/{})",
                roots
                    .iter()
                    .map(|r| r.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                center.base_path(),
                center.index()
            );
        }
        // Reference frame: the tile under the aircraft when it loaded, else the
        // first one (sorted by index, deterministic).
        let ref_idx = loaded
            .iter()
            .position(|(idx, ..)| *idx == center.index())
            .unwrap_or(0);
        let origin = loaded[ref_idx].2.origin_ecef.unwrap_or([0.0; 3]);
        let mut tiles = BTreeMap::new();
        for (idx, _, mut scene) in loaded {
            place_in_frame(&mut scene, origin);
            tiles.insert(idx, scene);
        }
        let mut world = Self {
            roots,
            radius,
            materials,
            photoscenery,
            origin,
            center,
            tiles,
            osm,
            fgdata,
            osm_tiles: BTreeMap::new(),
        };
        world.reload_osm();
        let merged = world.merge();
        let osm_meshes = world.merge_osm().map_or(0, |s| s.meshes.len());
        log::info!(
            "mondo: {} tile attorno a {} ({}) — {} mesh, {} triangoli, fotoscenario={}, OSM {} mesh, origine ECEF ({:.1}, {:.1}, {:.1}) [{:.1} ms]",
            world.tiles.len(),
            center.index(),
            center.base_path(),
            merged.meshes.len(),
            merged.triangle_count(),
            photoscenery,
            osm_meshes,
            origin[0],
            origin[1],
            origin[2],
            t0.elapsed().as_secs_f64() * 1000.0
        );
        Ok((world, merged))
    }

    /// Current OSM layer options.
    pub fn osm_options(&self) -> OsmOptions {
        self.osm
    }

    /// Replace the OSM options, reload the OSM tiles around the current bucket
    /// and return the new merged OSM scene (`None` when everything is off or
    /// no data is on disk).
    pub fn set_osm(&mut self, opts: OsmOptions) -> Option<Scene> {
        if opts == self.osm {
            return self.merge_osm();
        }
        self.osm = opts;
        self.reload_osm();
        self.merge_osm()
    }

    /// Keep the geometry but record new night-light slider values (C231):
    /// the shader reads them every frame, so no tile is reloaded.
    pub fn set_light_options(&mut self, opts: OsmOptions) {
        self.osm = opts;
    }

    /// Reload the OSM tiles for the current neighbourhood (and with the
    /// current options).
    fn reload_osm(&mut self) {
        self.osm_tiles.clear();
        let buckets = self.center.around(self.radius);
        self.load_osm_missing(&buckets);
    }

    fn load_osm_missing(&mut self, buckets: &[Bucket]) {
        if !(self.osm.roads
            || self.osm.railways
            || self.osm.buildings
            || self.osm.trees
            || self.osm.pylons
            || self.osm.details
            || self.osm.objects)
        {
            return;
        }
        let t0 = Instant::now();
        let mut files = 0usize;
        for bucket in buckets {
            let idx = bucket.index();
            if self.osm_tiles.contains_key(&idx) {
                continue;
            }
            if let Some(scene) = osm::scene(
                &self.roots,
                *bucket,
                self.origin,
                self.fgdata.as_deref(),
                self.materials.as_ref(),
                &self.osm,
            ) {
                files += scene.meshes.len();
                self.osm_tiles.insert(idx, scene);
            }
        }
        if files > 0 {
            log::info!(
                "osm: {} mesh in {} bucket ({:.1} ms, strade={} ferrovie={} edifici={} dettaglio={})",
                self.osm_tiles
                    .values()
                    .map(|s| s.meshes.len())
                    .sum::<usize>(),
                self.osm_tiles.len(),
                t0.elapsed().as_secs_f64() * 1000.0,
                self.osm.roads,
                self.osm.railways,
                self.osm.buildings,
                self.osm.detailed
            );
        }
    }

    /// Merge the loaded OSM tiles into one scene in the world frame.
    pub fn merge_osm(&self) -> Option<Scene> {
        if self.osm_tiles.is_empty() {
            return None;
        }
        let mut out = Scene::new();
        for scene in self.osm_tiles.values() {
            out.merge(scene.clone());
        }
        out.origin_ecef = Some(self.origin);
        Some(out)
    }

    /// Called every frame with the aircraft position: returns the new merged
    /// scene only when the aircraft crossed into another bucket.
    pub fn follow(&mut self, lat: f64, lon: f64) -> Option<Scene> {
        let b = Bucket::from_geod(lat, lon);
        if b == self.center {
            return None;
        }
        let t0 = Instant::now();
        let old_center = self.center;
        self.center = b;
        let wanted: std::collections::BTreeSet<i64> = b
            .around(self.radius)
            .into_iter()
            .map(|b| b.index())
            .collect();
        self.tiles.retain(|idx, _| wanted.contains(idx));
        self.osm_tiles.retain(|idx, _| wanted.contains(idx));
        let buckets = b.around(self.radius);
        self.load_osm_missing(&buckets);
        let mut loaded = 0usize;
        for bucket in buckets {
            let idx = bucket.index();
            if self.tiles.contains_key(&idx) {
                continue;
            }
            match scenery::tile_scene_roots(
                &self.roots,
                bucket,
                self.materials.as_ref(),
                self.photoscenery,
            ) {
                Ok(mut scene) => {
                    place_in_frame(&mut scene, self.origin);
                    self.tiles.insert(idx, scene);
                    loaded += 1;
                }
                Err(e) => log::debug!("mondo: tile {} assente ({e:#})", bucket.index()),
            }
        }
        if self.tiles.is_empty() {
            log::warn!(
                "mondo: nessun tile attorno a {} ({}) — il terreno resta quello di {}",
                b.index(),
                b.base_path(),
                old_center.index()
            );
            return None;
        }
        let merged = self.merge();
        log::info!(
            "mondo: centro {} -> {} ({} tile, +{loaded} caricati, {} triangoli) [{:.1} ms]",
            old_center.index(),
            b.index(),
            self.tiles.len(),
            merged.triangle_count(),
            t0.elapsed().as_secs_f64() * 1000.0
        );
        Some(merged)
    }

    /// Merge the loaded tiles (cloning them) into one scene in the fixed frame.
    fn merge(&self) -> Scene {
        let mut out = Scene::new();
        for scene in self.tiles.values() {
            out.merge(scene.clone());
        }
        out.origin_ecef = Some(self.origin);
        out
    }
}

/// Translate a tile from its own ECEF origin into `reference` (`f64` difference,
/// baked once as `f32` — the same rule as `fg_assets::load_tiles`).
fn place_in_frame(scene: &mut Scene, reference: [f64; 3]) {
    let Some(origin) = scene.origin_ecef else {
        return;
    };
    let offset = [
        origin[0] - reference[0],
        origin[1] - reference[1],
        origin[2] - reference[2],
    ];
    if offset.iter().any(|v| v.abs() > 1e-9) {
        scene.transform(Mat4::from_translation(glam::Vec3::new(
            offset[0] as f32,
            offset[1] as f32,
            offset[2] as f32,
        )));
    }
    scene.origin_ecef = Some(reference);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal v7 BTG with one terrain triangle and the given ECEF origin.
    fn btg_bytes(origin: [f64; 3]) -> Vec<u8> {
        let mut b = Vec::new();
        let u16le = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
        let u32le = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        let f32le = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&v.to_le_bytes());
        let f64le = |b: &mut Vec<u8>, v: f64| b.extend_from_slice(&v.to_le_bytes());
        u32le(&mut b, 0x5347_0007);
        u32le(&mut b, 0);
        u16le(&mut b, 3);
        // bounding sphere
        b.push(0);
        u16le(&mut b, 0);
        u16le(&mut b, 1);
        u32le(&mut b, 28);
        for v in origin {
            f64le(&mut b, v);
        }
        f32le(&mut b, 100.0);
        // vertices
        b.push(1);
        u16le(&mut b, 0);
        u16le(&mut b, 1);
        u32le(&mut b, 36);
        for v in [[0.0f32, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]] {
            for x in v {
                f32le(&mut b, x);
            }
        }
        // one Grass triangle (vertices only, index mask 0x01)
        b.push(10);
        u16le(&mut b, 2);
        u16le(&mut b, 1);
        b.push(0);
        u32le(&mut b, 5);
        b.extend_from_slice(b"Grass");
        b.push(1);
        u32le(&mut b, 1);
        b.push(0x01);
        u32le(&mut b, 6);
        for i in 0u16..3 {
            u16le(&mut b, i);
        }
        b
    }

    fn scenery_with_tile(root: &std::path::Path, bucket: Bucket, origin: [f64; 3]) {
        let dir = root.join("Terrain").join(bucket.base_path());
        std::fs::create_dir_all(&dir).unwrap();
        let name = format!("{}.stg", bucket.index());
        std::fs::write(
            dir.join(name),
            format!("OBJECT_BASE {}.btg\n", bucket.index()),
        )
        .unwrap();
        std::fs::write(
            dir.join(format!("{}.btg", bucket.index())),
            btg_bytes(origin),
        )
        .unwrap();
    }

    #[test]
    fn start_loads_the_3x3_block_and_centres_on_the_aircraft_bucket() {
        let root = std::env::temp_dir().join(format!("fgworld-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let c = Bucket::from_geod(47.2588, 11.3309);
        // only four tiles of the 3x3, each with its own ECEF origin
        for (dx, dy) in [(0i32, 0i32), (1, 0), (0, 1), (1, 1)] {
            let b = c.sibling(dx, dy).unwrap();
            scenery_with_tile(
                &root,
                b,
                [
                    1000.0 + f64::from(dx) * 50.0,
                    200.0 + f64::from(dy) * 60.0,
                    300.0,
                ],
            );
        }
        let (world, merged) = World::start(
            vec![root.clone()],
            47.2588,
            11.3309,
            1,
            None,
            false,
            OsmOptions::off(),
            None,
        )
        .unwrap();
        assert_eq!(world.tiles.len(), 4);
        assert_eq!(world.center, c);
        assert_eq!(merged.triangle_count(), 4);
        assert_eq!(merged.origin_ecef, Some(world.origin));
        // The centre tile is the frame: its vertices stay at their own coords.
        assert!((world.origin[0] - 1000.0).abs() < 1e-9);
        // A tile with a different origin is placed by the difference (50 m east).
        let max_x = merged.bounds.max.x;
        assert!(max_x > 55.0, "tile offset not applied: max_x={max_x}");

        // Crossing into the (0,1) bucket re-centres without losing the overlap.
        let mut w = world;
        let next = c.sibling(0, 1).unwrap().center();
        let scene = w
            .follow(next.0, next.1)
            .expect("new scene on centre change");
        assert_eq!(w.center, c.sibling(0, 1).unwrap());
        assert!(w.tiles.len() >= 2);
        assert!(scene.triangle_count() >= 2);
        // Same bucket again: nothing to do.
        let (lat, lon) = w.center.center();
        assert!(w.follow(lat, lon).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_area_is_an_error_naming_the_directory() {
        let root = std::env::temp_dir().join(format!("fgworld-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let err = World::start(
            vec![root.clone()],
            47.2588,
            11.3309,
            1,
            None,
            false,
            OsmOptions::off(),
            None,
        )
        .err()
        .expect("empty scenery must fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("nessun tile"), "{msg}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Real TerraSync check + paging measurement (ignored: needs the user's
    /// scenery). Run with:
    ///   cargo test -p fgviewer -- --ignored real_scenery_follow --nocapture
    #[test]
    #[ignore]
    fn real_scenery_follow() {
        let root = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".fgfs/TerraSync");
        if !root.is_dir() {
            return;
        }
        let t = std::time::Instant::now();
        let (mut world, merged) = World::start(
            vec![root],
            47.25883477,
            11.330976,
            1,
            None,
            true,
            OsmOptions::off(),
            None,
        )
        .unwrap();
        eprintln!(
            "start: {} tile, {} triangoli in {:.0} ms",
            world.tiles.len(),
            merged.triangle_count(),
            t.elapsed().as_secs_f64() * 1000.0
        );
        let start = world.center;
        let next = start.sibling(1, 0).unwrap().center();
        let t = std::time::Instant::now();
        let merged = world.follow(next.0, next.1).expect("new scene");
        eprintln!(
            "follow: centro {} -> {}, {} tile, {} triangoli in {:.0} ms",
            start.index(),
            world.center.index(),
            world.tiles.len(),
            merged.triangle_count(),
            t.elapsed().as_secs_f64() * 1000.0
        );
        assert_ne!(world.center, start);
        assert!(!merged.meshes.is_empty());
    }
}
