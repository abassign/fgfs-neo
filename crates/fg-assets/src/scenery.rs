//! # Mechanism: FlightGear's scenery tree — buckets, STG and terrain tiles
//!
//! FlightGear's world is a grid of **buckets** (`SGBucket`): 1/8 degree of
//! latitude high and a latitude-dependent longitude span (0.125° at the
//! equator, 0.25° at the Alps, wider toward the poles). Each bucket lives under
//! `Terrain/<e010n40>/<e011n47>/` and its entry point is `<index>.stg`, a text
//! file listing the BTG files of the tile (`OBJECT_BASE` = the terrain mesh,
//! `OBJECT <ICAO>.btg` = an airport terrain mesh) plus the placed models.
//! TerraSync (FG's own scenery download) is a directory in this layout.
//!
//! FG reference: `simgear/bucket/newbucket.cxx` (`SGBucket::innerSet`,
//! `gen_base_path`, `gen_index`, `sibling`, `sg_bucket_span`),
//! `simgear/scene/tgdb/ReaderWriterSTG.cxx` (`OBJECT_BASE`/`OBJECT`).
//!
//! Contract:
//! - `Bucket::from_geod` reproduces FG's arithmetic including its
//!   `floor(x + SG_EPSILON)` (a coordinate on a border belongs to the upper
//!   tile, as in FG) and the polar special cases;
//! - `tile_scene(root, bucket, materials)` resolves `Terrain/<base>/<index>.stg`
//!   (or `.stg.gz`), reads its terrain BTGs (`OBJECT_BASE` and any `OBJECT`
//!   whose name is a `.btg`), decodes them **natively** (`btg.rs`) and merges
//!   them in the first BTG's frame (their `gbs_center` origins differ);
//! - a `.btg(.gz)` next to the STG is accepted as a fallback when there is no
//!   STG, so a hand-made test tree works;
//! - `tile_scene_roots` also looks for the bucket's satellite orthophoto
//!   (`Orthophotos/<base>/<index>.dds` or `.png`, FG's `--fg-scenery` add-on
//!   layout) and, when photoscenery is on, replaces the material texture and
//!   UVs with it (`OrthophotoBounds::getTexCoord`); `lf_*` line features keep
//!   their own transparent textures so the painted markings stay;
//! - missing tiles return an error; the caller (the pager) decides whether a
//!   hole is fatal (it is not: the ocean has no tile).
//!
//! Verified by: `scenery::tests::*` (bucket indices against FG's arithmetic
//! for LOWI/Sydney, siblings, STG parsing on a temp tree).
//!
//! Not supported: STG models (`OBJECT_SHARED`, `BUILDING_LIST`, `TREE_LIST`,
//! `LINE_FEATURE_LIST`, …) — only terrain geometry is loaded; VPB `ws_*`
//! tiles; orthophotos that cross the 180th meridian (best effort).

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use fg_scene::Scene;

use crate::btg::Btg;
use crate::materials::MaterialLibrary;

/// A FlightGear scenery bucket (`SGBucket`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Bucket {
    /// Whole degrees of longitude base (`-180..179`).
    pub lon: i32,
    /// Whole degrees of latitude base (`-90..89`).
    pub lat: i32,
    /// Subdivision within the degree (`0..7`).
    pub x: u8,
    pub y: u8,
}

/// `SG_BUCKET_SPAN`: height of every bucket in degrees.
pub const BUCKET_SPAN: f64 = 0.125;
/// `SG_EPSILON` (simgear/constants.h).
const SG_EPSILON: f64 = 1e-7;

/// FG's `sg_bucket_span`: lon width of a bucket at latitude `l`.
pub fn bucket_span(l: f64) -> f64 {
    if l >= 89.0 {
        12.0
    } else if l >= 86.0 {
        4.0
    } else if l >= 83.0 {
        2.0
    } else if l >= 76.0 {
        1.0
    } else if l >= 62.0 {
        0.5
    } else if l >= 22.0 {
        0.25
    } else if l >= -22.0 {
        0.125
    } else if l >= -62.0 {
        0.25
    } else if l >= -76.0 {
        0.5
    } else if l >= -83.0 {
        1.0
    } else if l >= -86.0 {
        2.0
    } else if l >= -89.0 {
        4.0
    } else {
        12.0
    }
}

fn floor_eps(x: f64) -> i32 {
    (x + SG_EPSILON).floor() as i32
}

fn normalize_periodic(x: f64) -> f64 {
    let mut v = x;
    while v < -180.0 {
        v += 360.0;
    }
    while v >= 180.0 {
        v -= 360.0;
    }
    v
}

impl Bucket {
    /// `SGBucket::set_bucket(lon, lat)`: the bucket containing the position.
    pub fn from_geod(lat_deg: f64, lon_deg: f64) -> Self {
        let mut dlon = lon_deg;
        if !(-180.0..180.0).contains(&dlon) {
            dlon = normalize_periodic(dlon);
        }
        let dlat = lat_deg.clamp(-90.0, 90.0);
        let span = bucket_span(dlat);
        let mut lon = floor_eps(dlon);
        let x;
        if span <= 1.0 {
            x = floor_eps((dlon - f64::from(lon)) / span).clamp(0, 7) as u8;
        } else {
            lon = ((f64::from(lon) / span).floor() * span) as i32;
            x = 0;
        }
        let mut lat = floor_eps(dlat);
        let y;
        if lat == 90 {
            lat = 89;
            y = 7;
        } else {
            y = floor_eps((dlat - f64::from(lat)) * 8.0).clamp(0, 7) as u8;
        }
        Bucket { lon, lat, x, y }
    }

    /// `SGBucket(long index)`.
    pub fn from_index(index: i64) -> Self {
        let mut i = index;
        let lon = (i >> 14) as i32;
        i -= i64::from(lon) << 14;
        let lat = (i >> 6) as i32;
        i -= i64::from(lat) << 6;
        let y = (i >> 3) as u8;
        i -= i64::from(y) << 3;
        Bucket {
            lon: lon - 180,
            lat: lat - 90,
            x: i as u8,
            y,
        }
    }

    /// `SGBucket::gen_index()` (and `gen_index_str()` as a number).
    pub fn index(&self) -> i64 {
        (i64::from(self.lon + 180) << 14)
            + (i64::from(self.lat + 90) << 6)
            + (i64::from(self.y) << 3)
            + i64::from(self.x)
    }

    pub fn is_valid(&self) -> bool {
        (-180..180).contains(&self.lon) && (-90..90).contains(&self.lat) && self.x < 8 && self.y < 8
    }

    /// `SGBucket::gen_base_path()`: `e010n40/e011n47`.
    pub fn base_path(&self) -> String {
        let floor10 = |v: i32| -> i32 {
            if v < 0 && (v / 10) * 10 != v {
                ((v / 10) - 1) * 10
            } else {
                (v / 10) * 10
            }
        };
        let top_lon = floor10(self.lon);
        let top_lat = floor10(self.lat);
        let hem = if top_lon >= 0 { 'e' } else { 'w' };
        let pole = if top_lat >= 0 { 'n' } else { 's' };
        format!(
            "{hem}{:03}{pole}{:02}/{hem}{:03}{pole}{:02}",
            top_lon.abs(),
            top_lat.abs(),
            self.lon.abs(),
            self.lat.abs()
        )
    }

    /// Height of the bucket in degrees (always `SG_BUCKET_SPAN`).
    pub fn height(&self) -> f64 {
        BUCKET_SPAN
    }

    /// Centre latitude `SGBucket::get_center_lat`.
    pub fn center_lat(&self) -> f64 {
        f64::from(self.lat) + f64::from(self.y) / 8.0 + 0.5 * BUCKET_SPAN
    }

    /// `SGBucket::get_width`: longitude span at this latitude.
    pub fn width(&self) -> f64 {
        bucket_span(self.center_lat())
    }

    /// Centre longitude `SGBucket::get_center_lon`.
    pub fn center_lon(&self) -> f64 {
        let span = self.width();
        if span >= 1.0 {
            f64::from(self.lon) + span / 2.0
        } else {
            f64::from(self.lon) + f64::from(self.x) * span + span / 2.0
        }
    }

    pub fn center(&self) -> (f64, f64) {
        (self.center_lat(), self.center_lon())
    }

    /// `SGBucket::sibling(dx, dy)`: the bucket `dx`/`dy` tiles away, if it is
    /// inside the world. Note the latitude-step/longitude-span arithmetic is
    /// FG's: a sibling north of a band border can have a different width.
    pub fn sibling(&self, dx: i32, dy: i32) -> Option<Bucket> {
        if !self.is_valid() {
            return None;
        }
        let clat = self.center_lat() + f64::from(dy) * BUCKET_SPAN;
        if !(-90.0..=90.0).contains(&clat) {
            return None;
        }
        let span = bucket_span(clat);
        let lon = normalize_periodic(self.center_lon() + f64::from(dx) * span);
        let b = Bucket::from_geod(clat, lon);
        b.is_valid().then_some(b)
    }

    /// The `(2r+1)²` buckets around `self`, deduplicated and ordered by index
    /// (the ground below/above a band border can list the same bucket twice).
    pub fn around(&self, radius: u8) -> Vec<Bucket> {
        let r = i32::from(radius);
        let mut set = std::collections::BTreeSet::new();
        for dy in -r..=r {
            for dx in -r..=r {
                if let Some(b) = self.sibling(dx, dy) {
                    set.insert((b.index(), b));
                }
            }
        }
        set.into_iter().map(|(_, b)| b).collect()
    }
}

/// Read a text scenery file, transparently un-gzipping it (FG's `sg_gzifstream`).
pub(crate) fn read_maybe_gz(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("lettura {}", path.display()))?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_end(&mut out)
            .with_context(|| format!("gunzip {}", path.display()))?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    } else {
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Resolve a scenery-relative name to an existing file, trying `.gz` too (FG
/// opens the plain name first and then `<name>.gz`).
fn resolve_gz(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    let gz = dir.join(format!("{name}.gz"));
    gz.is_file().then_some(gz)
}

/// Expand a scenery root into the real roots inside it. A root may be a
/// FlightGear `--fg-scenery` directory (`Terrain/` and/or `Orthophotos/`), the
/// maintainer's `~/fgfs-scenery` (which holds `photoscenery/Orthophotos` and
/// `TerraSync/`-style trees), or a folder with `Scenery/`.
pub fn expand_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    };
    for root in roots {
        push(root.clone());
        push(root.join("photoscenery"));
        push(root.join("Scenery"));
        push(root.join("TerraSync"));
    }
    out
}

/// The terrain BTG files a tile's STG names (`OBJECT_BASE` and any `.btg`
/// `OBJECT`), searched in `roots` (earlier root wins). A root that has no tile
/// for this bucket is skipped; an error only when none has one.
pub fn terrain_files_in(roots: &[PathBuf], bucket: Bucket) -> anyhow::Result<Vec<PathBuf>> {
    let expanded = expand_roots(roots);
    let mut tried = Vec::new();
    for root in &expanded {
        let dir = root.join("Terrain").join(bucket.base_path());
        let index = bucket.index().to_string();
        let stg = resolve_gz(&dir, &format!("{index}.stg"));
        let mut names: Vec<String> = Vec::new();
        if let Some(stg) = stg {
            let text = read_maybe_gz(&stg)?;
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("");
                let mut it = line.split_whitespace();
                let (Some(token), Some(name)) = (it.next(), it.next()) else {
                    continue;
                };
                let is_btg = name.ends_with(".btg") || name.ends_with(".btg.gz");
                match token {
                    "OBJECT_BASE" => names.push(name.to_string()),
                    "OBJECT" if is_btg => names.push(name.to_string()),
                    _ => {}
                }
            }
        } else if let Some(btg) = resolve_gz(&dir, &format!("{index}.btg")) {
            return Ok(vec![btg]);
        }
        if names.is_empty() {
            tried.push(dir);
            continue;
        }
        let mut files = Vec::new();
        for name in names {
            let path = resolve_gz(&dir, &name)
                .ok_or_else(|| anyhow::anyhow!("tile {}: file assente: {name}", bucket.index()))?;
            files.push(path);
        }
        return Ok(files);
    }
    bail!(
        "tile {}: nessun terreno in {} (radici: {})",
        bucket.index(),
        tried
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        expanded
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `terrain_files_in` for a single root (tests and `--obj`-like callers).
pub fn terrain_files(root: &Path, bucket: Bucket) -> anyhow::Result<Vec<PathBuf>> {
    terrain_files_in(&[root.to_path_buf()], bucket)
}

/// The satellite orthophoto of `bucket`, if a root has
/// `Orthophotos/<base_path>/<index>.dds` (or `.png`), FG's `--fg-scenery`
/// add-on layout (`Orthophoto::fromBucket`, `OrthophotoManager.cxx`).
pub fn orthophoto_path(roots: &[PathBuf], bucket: Bucket) -> Option<PathBuf> {
    let index = bucket.index().to_string();
    let base = bucket.base_path();
    for root in expand_roots(roots) {
        for ext in ["dds", "png"] {
            let p = root
                .join("Orthophotos")
                .join(&base)
                .join(format!("{index}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Load one scenery tile (all its terrain BTGs) as a single `Scene` in the
/// first BTG's ECEF frame. With `photoscenery` the bucket's orthophoto, when
/// present in any root, replaces the material texture and its UVs (FG's
/// satellite overlay).
pub fn tile_scene_roots(
    roots: &[PathBuf],
    bucket: Bucket,
    materials: Option<&MaterialLibrary>,
    photoscenery: bool,
) -> anyhow::Result<Scene> {
    let files = terrain_files_in(roots, bucket)?;
    let photo = if photoscenery {
        orthophoto_path(roots, bucket)
    } else {
        None
    };
    let mut out: Option<Scene> = None;
    let mut reference: Option<[f64; 3]> = None;
    for path in files {
        let mut tile = Btg::read(&path)
            .with_context(|| format!("tile {}: {}", bucket.index(), path.display()))?
            .scene(materials)
            .with_context(|| format!("tile {}: scena da {}", bucket.index(), path.display()))?;
        // The orthophoto replaces the terrain materials (and the airport grass),
        // but `apply_orthophoto` keeps the airport pavements/markings: at 1 m/px
        // the satellite image turns the apron into a blurry smear seen from
        // 20 m, while the FG pavement textures stay crisp near the aircraft.
        if let Some(photo) = photo.as_deref() {
            apply_orthophoto(&mut tile, bucket, photo);
        }
        let origin = tile.origin_ecef.unwrap_or([0.0; 3]);
        let ref_origin = *reference.get_or_insert(origin);
        let offset = [
            origin[0] - ref_origin[0],
            origin[1] - ref_origin[1],
            origin[2] - ref_origin[2],
        ];
        if offset.iter().any(|v| v.abs() > 1e-9) {
            tile.transform(glam::Mat4::from_translation(glam::Vec3::new(
                offset[0] as f32,
                offset[1] as f32,
                offset[2] as f32,
            )));
        }
        match out.as_mut() {
            Some(scene) => scene.merge(tile),
            None => out = Some(tile),
        }
    }
    out.ok_or_else(|| anyhow::anyhow!("tile {}: vuoto", bucket.index()))
}

/// `tile_scene_roots` for a single root, no photoscenery.
pub fn tile_scene(
    root: &Path,
    bucket: Bucket,
    materials: Option<&MaterialLibrary>,
) -> anyhow::Result<Scene> {
    tile_scene_roots(&[root.to_path_buf()], bucket, materials, false)
}

/// Replace the flat material texture of the tile with its satellite
/// orthophoto, with FG's UV mapping (`OrthophotoBounds::getTexCoord`): u from
/// the bucket's west edge, v from its north edge, clamp-to-edge. The painted
/// line features (`lf_*`) keep their own transparent textures so the runway
/// markings stay readable on top of the photo.
fn apply_orthophoto(scene: &mut Scene, bucket: Bucket, photo: &Path) {
    let width = bucket.width();
    let height = bucket.height();
    let left = bucket.center_lon() - width / 2.0;
    let top = bucket.center_lat() + height / 2.0;
    let origin = scene.origin_ecef.unwrap_or([0.0; 3]);
    let mut vertices = 0usize;
    for mesh in &mut scene.meshes {
        // Painted lines, runway/apron pavement and ground lights stay on their
        // own FG textures (`lf_*`, `pa_*`, `pc_*`): they are the crisp detail
        // the airport needs from 20 m, where the satellite image is a blur.
        let name = mesh.material.name.as_str();
        if name.starts_with("lf_")
            || name.starts_with("pa_")
            || name.starts_with("pc_")
            || name.starts_with("RWY_")
        {
            continue;
        }
        if mesh.uvs.len() != mesh.positions.len() {
            mesh.uvs.resize(mesh.positions.len(), [0.0, 0.0]);
        }
        for (i, p) in mesh.positions.iter().enumerate() {
            let (lat, mut lon, _) = fg_scene::geo::ecef_to_geod(
                origin[0] + f64::from(p[0]),
                origin[1] + f64::from(p[1]),
                origin[2] + f64::from(p[2]),
            );
            // A bucket straddling the 180th meridian: the eastern part has
            // negative longitudes; bring it back next to the west edge.
            if lon < left - width / 2.0 {
                lon += 360.0;
            }
            let u = (lon - left) / width;
            let v = (top - lat) / height;
            mesh.uvs[i] = [u as f32, v as f32];
            vertices += 1;
        }
        mesh.texture = Some(photo.to_path_buf());
        mesh.wrap = false;
        mesh.material.diffuse = [1.0, 1.0, 1.0];
        if mesh.blend == fg_scene::Blend::Decal {
            mesh.blend = fg_scene::Blend::Opaque;
        }
    }
    log::info!(
        "fotoscenario: tile {} con {} ({} vertici)",
        bucket.index(),
        photo.file_name().unwrap_or_default().to_string_lossy(),
        vertices
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowi_bucket_matches_flightgears_index_and_path() {
        let b = Bucket::from_geod(47.25883477, 11.33097876);
        assert_eq!(b.index(), 3_138_129);
        assert_eq!(b.index().to_string(), "3138129");
        assert_eq!(b.base_path(), "e010n40/e011n47");
        let back = Bucket::from_index(3_138_129);
        assert_eq!(back, b);
        // The TERRA SYNC names next to it: 3138128/9/0 are the 3x3 block.
        for n in [3_138_128i64, 3_138_129, 3_138_130] {
            assert_eq!(Bucket::from_index(n).index(), n);
        }
    }

    #[test]
    fn southern_and_western_hemispheres_follow_the_same_arithmetic() {
        let s = Bucket::from_geod(-33.8688, 151.2093);
        assert_eq!((s.lon, s.lat, s.x, s.y), (151, -34, 0, 1));
        assert_eq!(s.index(), 5_426_696);
        assert_eq!(s.base_path(), "e150s40/e151s34");
        let w = Bucket::from_geod(-23.55, -46.63); // São Paulo
        assert_eq!((w.lon, w.lat), (-47, -24));
        assert_eq!(w.base_path(), "w050s30/w047s24");
        assert_eq!(Bucket::from_index(w.index()), w);
    }

    #[test]
    fn high_latitudes_widen_the_longitude_span() {
        // At 47°N a bucket is 0.25° wide; at 65°N 0.5°; at 80°N 1°.
        assert_eq!(bucket_span(47.0), 0.25);
        assert_eq!(bucket_span(65.0), 0.5);
        assert_eq!(bucket_span(80.0), 1.0);
        let north = Bucket::from_geod(65.0, 10.0);
        assert_eq!(north.width(), 0.5);
        assert_eq!(north.x, 0);
    }

    #[test]
    fn siblings_step_one_bucket_and_skip_the_poles() {
        let lowi = Bucket::from_geod(47.2588, 11.3309);
        let south = lowi.sibling(0, -1).unwrap();
        assert_eq!(south.index(), 3_138_121); // y=1 of the same degree
        assert_eq!(south.center_lat(), lowi.center_lat() - 0.125);
        let east = lowi.sibling(1, 0).unwrap();
        assert_eq!(east.x, 2);
        let north_pole = Bucket::from_geod(89.99, 0.0);
        assert!(north_pole.sibling(0, 1).is_none());
        // 3x3 deduplicated.
        let around = lowi.around(1);
        assert_eq!(around.len(), 9);
        assert!(around.iter().all(|b| b.is_valid()));
    }

    #[test]
    fn stg_names_the_terrain_and_airport_btgs_and_skips_models() {
        let dir = std::env::temp_dir().join(format!("fgscenery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bucket = Bucket::from_geod(47.2588, 11.3309);
        let tdir = dir.join("Terrain").join(bucket.base_path());
        std::fs::create_dir_all(&tdir).unwrap();
        std::fs::write(
            tdir.join("3138129.stg"),
            "OBJECT_BASE 3138129.btg\n\
             OBJECT LOWI.btg\n\
             OBJECT_SHARED Models/Airport/windsock.xml 11.34 47.25 570 0\n\
             BUILDING_LIST ./Buildings/e010n40/e011n47/3138129.stg\n",
        )
        .unwrap();
        std::fs::write(tdir.join("3138129.btg.gz"), b"x").unwrap();
        std::fs::write(tdir.join("LOWI.btg.gz"), b"x").unwrap();
        let files = terrain_files(&dir, bucket).unwrap();
        let names: Vec<String> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["3138129.btg.gz", "LOWI.btg.gz"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Minimal v7 BTG with one triangle centred on the origin passed.
    fn btg_triangle(origin: [f64; 3], material: &str) -> Vec<u8> {
        let mut b = Vec::new();
        let u16le = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
        let u32le = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        let f32le = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&v.to_le_bytes());
        let f64le = |b: &mut Vec<u8>, v: f64| b.extend_from_slice(&v.to_le_bytes());
        u32le(&mut b, 0x5347_0007);
        u32le(&mut b, 0);
        u16le(&mut b, 3);
        b.push(0);
        u16le(&mut b, 0);
        u16le(&mut b, 1);
        u32le(&mut b, 28);
        for v in origin {
            f64le(&mut b, v);
        }
        f32le(&mut b, 100.0);
        b.push(1);
        u16le(&mut b, 0);
        u16le(&mut b, 1);
        u32le(&mut b, 36);
        for v in [[-50.0f32, -50.0, 0.0], [50.0, -50.0, 0.0], [0.0, 50.0, 0.0]] {
            for x in v {
                f32le(&mut b, x);
            }
        }
        b.push(10);
        u16le(&mut b, 2);
        u16le(&mut b, 1);
        b.push(0);
        u32le(&mut b, material.len() as u32);
        b.extend_from_slice(material.as_bytes());
        b.push(1);
        u32le(&mut b, 1);
        b.push(0x01);
        u32le(&mut b, 6);
        for i in 0u16..3 {
            u16le(&mut b, i);
        }
        b
    }

    #[test]
    fn roots_are_expanded_and_the_orthophoto_maps_the_bucket_uvs() {
        let dir = std::env::temp_dir().join(format!("fgscenery-ortho-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bucket = Bucket::from_geod(47.2588, 11.3309);
        // root is a parent with photoscenery/Orthophotos + TerraSync/Terrain
        let photo_root = dir.join("photoscenery");
        let terrain_root = dir.join("TerraSync");
        std::fs::create_dir_all(&photo_root).unwrap();
        std::fs::create_dir_all(terrain_root.join("Terrain").join(bucket.base_path())).unwrap();
        let (lat, lon) = bucket.center();
        let origin = fg_scene::geo::geod_to_ecef(lat, lon, 0.0);
        std::fs::write(
            terrain_root
                .join("Terrain")
                .join(bucket.base_path())
                .join(format!("{}.stg", bucket.index())),
            format!("OBJECT_BASE {}.btg\n", bucket.index()),
        )
        .unwrap();
        std::fs::write(
            terrain_root
                .join("Terrain")
                .join(bucket.base_path())
                .join(format!("{}.btg", bucket.index())),
            btg_triangle(origin, "Grass"),
        )
        .unwrap();
        let odir = photo_root.join("Orthophotos").join(bucket.base_path());
        std::fs::create_dir_all(&odir).unwrap();
        let dds = odir.join(format!("{}.dds", bucket.index()));
        std::fs::write(&dds, b"DDS ").unwrap();
        let roots = vec![dir.clone()];
        assert!(orthophoto_path(&roots, bucket).is_some());
        let scene = tile_scene_roots(&roots, bucket, None, true).unwrap();
        let m = &scene.meshes[0];
        assert_eq!(m.texture.as_deref(), Some(dds.as_path()));
        assert!(!m.wrap);
        // Triangle vertices around the bucket centre -> u,v around 0.5
        for uv in &m.uvs {
            assert!(uv[0] > 0.4 && uv[0] < 0.6, "u {}", uv[0]);
            assert!(uv[1] > 0.4 && uv[1] < 0.6, "v {}", uv[1]);
        }
        // Without photoscenery the material texture/UVs are untouched.
        let plain = tile_scene_roots(&roots, bucket, None, false).unwrap();
        assert!(plain.meshes[0].texture.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
