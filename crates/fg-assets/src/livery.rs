//! Aircraft liveries: FG's model-XML mechanism and the G91 Canvas composite.
//!
//! Two different things are called "livery" in FlightGear:
//!
//! 1. **model XML** — `<animation><type>material</type>` with
//!    `<property-base>`/`<texture-prop>`/`<texture>`: the aircraft's livery XML
//!    writes a file name into a property and the animation replaces the texture
//!    of the listed objects (c172p and most modern aircraft). Implemented in
//!    [`crate::live::LiveModel::apply_textures`] (C71).
//!
//! 2. **Canvas** — the G91 paints its skin in Nasal (`Nasal/set_livery.nas`):
//!    two 4096² canvases ("Fuselage" and "Wing") get the base livery image, an
//!    optional dirt layer and the registration/logo symbols, then the canvas is
//!    bound to the model objects (`addPlacement({"node": …})`). This module
//!    reproduces that composite **offline** into a cached PNG, so the renderer
//!    keeps one texture per mesh (C71).
//!
//! The composite is cached in `assets/cache/livery/<hash>.png`: the source
//! images are 4k and rebuilding them on every start would cost seconds.

use std::path::{Path, PathBuf};

use fg_scene::Scene;
use image::{Rgba, RgbaImage};

/// What the Canvas of one layer is made of (values as `set_livery.nas` reads
/// them, all from `/sim/<aereo>/liveries/active/*`).
#[derive(Clone, Debug, Default)]
pub struct CanvasLayers {
    pub base: Option<String>,
    pub dirty: Option<String>,
    /// `dirty_set`: the dirt layer is only *shown* when this is on.
    pub dirty_set: bool,
    /// Folder of the symbol images (`symbols_path`).
    pub symbols_dir: Option<String>,
    /// `symbol_01`…`symbol_05` records (see [`SymbolRecord`]).
    pub symbols: Vec<String>,
}

impl CanvasLayers {
    /// Nothing to composite (no base image).
    pub fn is_empty(&self) -> bool {
        self.base.is_none()
    }
}

/// One `symbol_0N` record (`set_livery.nas`):
///
/// ```text
/// 1|0.507,0.033,0|0.853,0.348,1|0.632,0.0,16.0|1|px-NASA_logo.svg.png
/// type | x_dx,y_dx,mirror_dx | x_sx,y_sx,mirror_sx | scale,rotation,reduction | layer | file
/// ```
///
/// The renderer only needs what the Nasal code actually applies: position and
/// scale for the two sides (dx = right, sx = left), a horizontal mirror flag,
/// the `reduction` (image size = canvas/reduction) and the layer (1 = fuselage,
/// 2 = wing).
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolRecord {
    pub kind: i32,
    pub x_dx: f32,
    pub y_dx: f32,
    pub mirror_dx: f32,
    pub x_sx: f32,
    pub y_sx: f32,
    pub mirror_sx: f32,
    pub scale: f32,
    pub reduction: f32,
    pub layer: i32,
    pub file: String,
}

impl SymbolRecord {
    /// `None` for an empty or malformed record (FG logs an error and skips it).
    pub fn parse(record: &str) -> Option<Self> {
        let fields: Vec<&str> = record.split('|').map(str::trim).collect();
        if fields.len() < 6 {
            return None;
        }
        let mut nums = [0.0f32; 9];
        let mut n = 0;
        for group in fields[1..4].iter() {
            for value in group.split(',') {
                *nums.get_mut(n)? = value.trim().parse().ok()?;
                n += 1;
            }
        }
        let kind: i32 = fields[0].parse().ok()?;
        let layer: i32 = fields[4].parse().ok()?;
        let file = fields.get(5)?.to_string();
        if file.is_empty() {
            return None;
        }
        Some(Self {
            kind,
            x_dx: nums[0],
            y_dx: nums[1],
            // 0/1 in the record, but the sign is what matters (see set_livery).
            mirror_dx: if nums[2] > 0.0 { -1.0 } else { 1.0 },
            x_sx: nums[3],
            y_sx: nums[4],
            mirror_sx: if nums[5] > 0.0 { -1.0 } else { 1.0 },
            scale: nums[6],
            // nums[7] is `rotation`, which set_livery.nas never applies.
            reduction: nums[8],
            layer,
            file,
        })
    }
}

/// Fields a livery catalog entry carries to `<base>/active/` (the list
/// `set_livery.nas` copies in `getActiveData`). Anything else in the entry is
/// ignored: these are the values the renderer (and the Canvas composite) use.
const LIVERY_FIELDS: &[&str] = &[
    "livery_001",
    "livery_002",
    "dirty_001",
    "dirty_002",
    "dirty_set",
    "normalmap_enabled",
    "symbols_path",
    "symbol_01",
    "symbol_02",
    "symbol_03",
    "symbol_04",
    "symbol_05",
    "name_short",
    "name_long",
    "diffuse",
    "specular",
    "metallic",
    "roughness",
    "tacan_nav_active_state",
    "recognition_gauges",
    "advanced_gauges",
];

/// Activate the livery chosen by `<base>/active/id`, copying the matching
/// `<base>/livery[n]` entry into `<base>/active/*`.
///
/// The aircraft's own script does this when the **id listener** fires
/// (`set_livery.nas`), which in FlightGear happens when the livery is picked.
/// Standalone the id is already at its default, so no change is ever seen and
/// the Canvas data never reaches `/active` — with this call the renderer gets
/// the same values FG would have written. Returns the activated id.
pub fn activate_livery_catalog(tree: &mut fg_props::Tree, base: &str) -> Option<i64> {
    let base = base.trim_end_matches('/');
    // The catalog uses indexed children (`livery[1]`, `livery[2]`, ...) with no
    // element at index 0, so a path lookup for `livery` would miss it.
    let root = tree.get_node(base)?;
    let entries = tree.children(root, Some("livery"));
    if entries.is_empty() {
        return None;
    }
    let wanted = tree.get_number(&format!("{base}/active/id"), -1.0) as i64;
    let chosen = entries
        .iter()
        .find(|id| tree.get_number(&format!("{}/id", tree.path_of(**id)), -2.0) as i64 == wanted)
        .copied()
        .or_else(|| {
            // id 0 means "not chosen yet" for FG too: take the first entry.
            (wanted <= 0).then(|| entries[0])
        })?;
    let prefix = tree.path_of(chosen);
    let mut copied = 0usize;
    // Tutti i campi scalari dell'entry, non una lista: `set_livery.nas` copia i
    // suoi (`livery_00N`, `dirty_00N`, `PANR1`, `diffuse`, `symbol_0N`, …) e un
    // campo nuovo scritto dall'autore dell'aereo deve arrivare in `active/`
    // senza che noi lo si conosca — è quello che decide **quali pezzi si
    // vedono** (es. il muso "PINOCCHIO" con `PANR1`).
    for field in tree.children(chosen, None) {
        let path = tree.path_of(field);
        let name = path.rsplit('/').next().unwrap_or_default();
        if LIVERY_FIELDS.contains(&name) {
            continue; // già copiato sotto, con la stessa logica
        }
        if let Some(value) = tree.get_value(field) {
            tree.set(&format!("{base}/active/{name}"), value.clone());
            copied += 1;
        }
    }
    for field in LIVERY_FIELDS {
        if let Some(value) = tree.get(&format!("{prefix}/{field}")) {
            tree.set(&format!("{base}/active/{field}"), value);
            copied += 1;
        }
    }
    let id = tree.get_number(&format!("{prefix}/id"), 0.0) as i64;
    tree.set(&format!("{base}/active/id"), fg_props::PropValue::Int(id));
    log::info!("livery: attivata la livrea {id} ({copied} valori dal catalogo {base}/livery)");
    Some(id)
}

/// Replace `..._001`/`..._002` placeholder textures with the livery images.
///
/// Kept as the fallback when the property tree has no Canvas data (no Nasal
/// run, old snapshot): it only knows the G91's `ITA_2_*` placeholders.
pub fn apply_livery(
    scene: &mut Scene,
    aircraft_root: &Path,
    livery_001: Option<&str>,
    livery_002: Option<&str>,
) -> usize {
    let fallback_001 = aircraft_root.join("Models/Liveries/ITA_2_37_001.png");
    let fallback_002 = aircraft_root.join("Models/Liveries/ITA_2_37_002.png");
    let l1 = livery_001
        .and_then(|p| resolve(aircraft_root, p))
        .or_else(|| fallback_001.is_file().then_some(fallback_001));
    let l2 = livery_002
        .and_then(|p| resolve(aircraft_root, p))
        .or_else(|| fallback_002.is_file().then_some(fallback_002));

    remap(scene, l1, l2)
}

/// Apply the **Canvas** livery: base + dirt + symbols composited into one PNG
/// per layer, cached under `cache_dir`.
///
/// Returns how many meshes were remapped (0 when there is no base image or the
/// composite is not possible without DDS decoding).
pub fn apply_canvas_livery(
    scene: &mut Scene,
    aircraft_root: &Path,
    cache_dir: &Path,
    layers_001: &CanvasLayers,
    layers_002: &CanvasLayers,
) -> anyhow::Result<usize> {
    let mut images = [None, None];
    for (slot, layers) in images.iter_mut().zip([layers_001, layers_002]) {
        if layers.is_empty() {
            continue;
        }
        match compose_layer(aircraft_root, cache_dir, layers) {
            Ok(path) => *slot = Some(path),
            Err(e) => log::warn!(
                "livery Canvas: {}, uso la texture del modello ({e:#})",
                layers.base.as_deref().unwrap_or("?")
            ),
        }
    }
    let [l1, l2] = images;
    if l1.is_none() && l2.is_none() {
        return Ok(0);
    }
    Ok(remap(scene, l1, l2))
}

fn remap(scene: &mut Scene, l1: Option<PathBuf>, l2: Option<PathBuf>) -> usize {
    let mut remapped = 0;
    for mesh in &mut scene.meshes {
        if let Some(path) = &mesh.texture {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name.starts_with("ITA_2_") {
                let target = if name.contains("_001") {
                    l1.clone()
                } else if name.contains("_002") {
                    l2.clone()
                } else {
                    None
                };
                if let Some(target) = target {
                    mesh.texture = Some(target);
                    remapped += 1;
                    continue;
                }
            }
        }

        // **Niente euristica sul nome.** Prima le mesh senza texture venivano
        // rimappate alla livrea se il nome conteneva `wing`/`flap`/`fuselage`:
        // il quadrante «Flap Percent Extended» della cabina del G91 finiva
        // dipinto con la pelle esterna (chiazze viola/blu, C98). In FG un oggetto
        // senza texture usa il **materiale**, e le texture vere arrivano dal
        // modello (`<texture-prop>`, C71) o dalla Canvas (C96).
    }
    remapped
}

/// Build (or reuse) the composited image of one canvas.
fn compose_layer(
    aircraft_root: &Path,
    cache_dir: &Path,
    layers: &CanvasLayers,
) -> anyhow::Result<PathBuf> {
    let base = layers
        .base
        .as_deref()
        .and_then(|p| resolve(aircraft_root, p))
        .ok_or_else(|| anyhow::anyhow!("immagine base non trovata"))?;
    let dirty = layers
        .dirty
        .as_deref()
        .filter(|_| layers.dirty_set)
        .and_then(|p| resolve(aircraft_root, p));
    let symbols: Vec<(SymbolRecord, PathBuf)> = layers
        .symbols
        .iter()
        .filter_map(|r| SymbolRecord::parse(r))
        .filter_map(|s| {
            let path = layers
                .symbols_dir
                .as_deref()
                .and_then(|dir| resolve(aircraft_root, &format!("{dir}/{}", s.file)))?;
            Some((s, path))
        })
        .collect();

    // Cache key: sources (path + mtime + size) plus the layer parameters.
    let mut key = format!(
        "{:?}|{}|{:?}|{:?}",
        base,
        dirty.is_some(),
        symbols.len(),
        layers.dirty_set
    );
    for path in [Some(&base), dirty.as_ref()]
        .into_iter()
        .flatten()
        .chain(symbols.iter().map(|(_, p)| p))
    {
        let meta = std::fs::metadata(path).ok();
        key.push_str(&format!(
            "|{}:{}:{}",
            path.display(),
            meta.as_ref().map(|m| m.len()).unwrap_or(0),
            meta.as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0)
        ));
    }
    let hash = fnv1a(key.as_bytes());
    let out = cache_dir.join(format!("{hash:016x}.png"));
    if out.is_file() {
        return Ok(out);
    }

    let mut image = load_rgba(&base)?;
    if let Some(dirty) = &dirty {
        let layer = load_rgba(dirty)?;
        let layer = fit(layer, image.width(), image.height());
        overlay(&mut image, &layer);
    }
    let (w, h) = image.dimensions();
    for (symbol, path) in &symbols {
        if symbol.kind != 1 {
            continue; // type 1 = image (the only one set_livery.nas draws)
        }
        let Ok(sprite) = load_rgba(path) else {
            log::warn!("livery Canvas: simbolo illeggibile {}", path.display());
            continue;
        };
        let reduction = if symbol.reduction > 0.0 {
            symbol.reduction
        } else {
            16.0
        };
        let scale = if symbol.scale > 0.01 {
            symbol.scale
        } else {
            1.0
        };
        // Canvas: setSize(res/reduction) then setScale(mirror*1.2*scale, scale).
        let sprite_h = (w as f32 / reduction * scale).round().max(1.0) as u32;
        let sprite_w = (sprite_h as f32 * 1.2).round().max(1.0) as u32;
        let sprite = fit(sprite, sprite_w, sprite_h);
        for (x, y, mirror) in [
            (symbol.x_dx, symbol.y_dx, symbol.mirror_dx),
            (symbol.x_sx, symbol.y_sx, symbol.mirror_sx),
        ] {
            let sprite = if mirror < 0.0 {
                image::imageops::flip_horizontal(&sprite)
            } else {
                sprite.clone()
            };
            let px = (x * w as f32).round() as i64;
            let py = (y * h as f32).round() as i64;
            blit(&mut image, &sprite, px, py);
        }
    }

    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    image
        .save(&out)
        .map_err(|e| anyhow::anyhow!("scrittura {}: {e}", out.display()))?;
    log::info!(
        "livery Canvas: {} ({}x{}, {} simboli{})",
        out.display(),
        w,
        h,
        symbols.len(),
        if dirty.is_some() { ", sporco" } else { "" }
    );
    Ok(out)
}

fn load_rgba(path: &Path) -> anyhow::Result<RgbaImage> {
    let img = image::open(path).map_err(|e| anyhow::anyhow!("apertura {}: {e}", path.display()))?;
    Ok(img.to_rgba8())
}

/// Resize to `w`x`h` when the layer does not match the canvas (Triangle is
/// enough: the layers are already at canvas size in FG).
fn fit(image: RgbaImage, w: u32, h: u32) -> RgbaImage {
    if image.width() == w && image.height() == h {
        return image;
    }
    image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle)
}

/// Alpha-over `layer` onto `base` (canvas draws layers in order, each with its
/// own alpha).
fn overlay(base: &mut RgbaImage, layer: &RgbaImage) {
    for (x, y, pixel) in layer.enumerate_pixels() {
        let a = f32::from(pixel[3]) / 255.0;
        if a <= 0.0 {
            continue;
        }
        let dst = base.get_pixel_mut(x, y);
        let mix = |src: u8, dst: u8| -> u8 {
            (f32::from(src) * a + f32::from(dst) * (1.0 - a)).round() as u8
        };
        *dst = Rgba([
            mix(pixel[0], dst[0]),
            mix(pixel[1], dst[1]),
            mix(pixel[2], dst[2]),
            dst[3].max(pixel[3]),
        ]);
    }
}

/// Alpha-blit `sprite` at (`x`, `y`), clipping at the canvas edges.
fn blit(base: &mut RgbaImage, sprite: &RgbaImage, x: i64, y: i64) {
    let (w, h) = (base.width() as i64, base.height() as i64);
    for (sx, sy, pixel) in sprite.enumerate_pixels() {
        let a = f32::from(pixel[3]) / 255.0;
        if a <= 0.0 {
            continue;
        }
        let (dx, dy) = (x + i64::from(sx), y + i64::from(sy));
        if dx < 0 || dy < 0 || dx >= w || dy >= h {
            continue;
        }
        let dst = base.get_pixel_mut(dx as u32, dy as u32);
        *dst = Rgba([
            (f32::from(pixel[0]) * a + f32::from(dst[0]) * (1.0 - a)).round() as u8,
            (f32::from(pixel[1]) * a + f32::from(dst[1]) * (1.0 - a)).round() as u8,
            (f32::from(pixel[2]) * a + f32::from(dst[2]) * (1.0 - a)).round() as u8,
            dst[3].max(pixel[3]),
        ]);
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn resolve(root: &Path, fg_path: &str) -> Option<PathBuf> {
    let normalized = fg_path.replace('\\', "/");
    let p = Path::new(&normalized);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    if let Some(rest) = normalized.strip_prefix("Aircraft/") {
        if let Some((_name, tail)) = rest.split_once('/') {
            let candidate = root.join(tail);
            if let Some(found) = with_png_fallback(candidate) {
                return Some(found);
            }
        }
    }
    for candidate in [
        root.join(&normalized),
        root.join("Models/Liveries").join(&normalized),
    ] {
        if let Some(found) = with_png_fallback(candidate) {
            return Some(found);
        }
    }
    None
}

/// Prefer the PNG sibling of a `.dds` reference: FG ships both for most
/// liveries, and PNG needs no block decoder (and keeps full quality).
pub(crate) fn with_png_fallback(path: PathBuf) -> Option<PathBuf> {
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    if is_dds {
        let png = path.with_extension("png");
        if png.is_file() {
            return Some(png);
        }
    }
    if path.is_file() {
        return Some(path);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_sibling_wins_over_dds() {
        let dir = std::env::temp_dir().join(format!("fgassets-png-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dds = dir.join("tex.dds");
        let png = dir.join("tex.png");
        std::fs::write(&dds, b"x").unwrap();
        std::fs::write(&png, b"x").unwrap();
        assert_eq!(with_png_fallback(dds.clone()), Some(png.clone()));
        assert_eq!(with_png_fallback(dir.join("nope.dds")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_symbol_record() {
        let r = SymbolRecord::parse(
            "1|0.507,0.033,0|0.853,0.348,1|0.632,0.0,16.0|1|px-NASA_logo.svg.png",
        )
        .expect("record valido");
        assert_eq!(r.kind, 1);
        assert!((r.x_dx - 0.507).abs() < 1e-6);
        assert!((r.y_dx - 0.033).abs() < 1e-6);
        assert_eq!(r.mirror_dx, 1.0, "0 = nessuno specchio (dx)");
        assert_eq!(r.mirror_sx, -1.0, "1 = specchiato (sx)");
        assert!((r.scale - 0.632).abs() < 1e-6);
        assert!((r.reduction - 16.0).abs() < 1e-6);
        assert_eq!(r.layer, 1);
        assert_eq!(r.file, "px-NASA_logo.svg.png");

        assert!(SymbolRecord::parse("").is_none());
        assert!(SymbolRecord::parse("1|0.5,0.5|0.5,0.5").is_none());
        assert!(SymbolRecord::parse("1|a,b,c|d,e,f|g,h,i|1|x.png").is_none());
    }

    #[test]
    fn activation_copies_every_scalar_field_of_the_entry() {
        // Il G91 decide il muso "PINOCCHIO" con `PANR1`, e i quadranti con
        // `recognition_gauges`/`advanced_gauges`: se non arrivano in `active/`
        // delle parti non compaiono (era il caso di PANR1, C76).
        let xml = r#"<PropertyList><sim><G91><liveries>
            <livery n="1">
                <id type="int">4</id>
                <PANR1 type="float">1.0</PANR1>
                <recognition_gauges type="int">0</recognition_gauges>
                <livery_001 type="string">Aircraft/X/Models/Liveries/ITA_prot_001.dds</livery_001>
                <campo_nuovo type="float">0.25</campo_nuovo>
            </livery>
            <livery n="2">
                <id type="int">3</id>
                <PANR1 type="float">0.0</PANR1>
            </livery>
            <active><id type="int">4</id></active>
        </liveries></G91></sim></PropertyList>"#;
        let mut tree = fg_props::Tree::new();
        tree.load_xml(xml, "/").unwrap();
        let id = activate_livery_catalog(&mut tree, "/sim/G91/liveries").expect("catalogo");
        assert_eq!(id, 4);
        assert_eq!(tree.get_number("/sim/G91/liveries/active/PANR1", -1.0), 1.0);
        assert_eq!(
            tree.get_number("/sim/G91/liveries/active/campo_nuovo", -1.0),
            0.25
        );
        assert_eq!(
            tree.get_text("/sim/G91/liveries/active/livery_001")
                .map(|t| t.to_string()),
            Some("Aircraft/X/Models/Liveries/ITA_prot_001.dds".to_string())
        );
    }

    #[test]
    fn composites_base_dirty_and_symbol_into_a_png() {
        let dir = std::env::temp_dir().join(format!("fgassets-canvas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Liveries/symbols")).unwrap();

        // 16x16 red base, fully opaque.
        let base = RgbaImage::from_pixel(16, 16, Rgba([255, 0, 0, 255]));
        base.save(dir.join("Liveries/base.png")).unwrap();
        let mut dirty = RgbaImage::from_pixel(16, 16, Rgba([0, 0, 0, 0]));
        for x in 0..8 {
            for y in 0..8 {
                dirty.put_pixel(x, y, Rgba([0, 255, 0, 128]));
            }
        }
        dirty.save(dir.join("Liveries/dirty.png")).unwrap();
        // A 4x4 blue symbol, drawn twice (dx at 0,0 and sx at 0.5,0.5).
        let sprite = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 255, 255]));
        sprite.save(dir.join("Liveries/symbols/s.png")).unwrap();

        let layers = CanvasLayers {
            base: Some("Liveries/base.png".into()),
            dirty: Some("Liveries/dirty.png".into()),
            dirty_set: true,
            symbols_dir: Some("Liveries/symbols".into()),
            symbols: vec!["1|0.0,0.0,0|0.5,0.5,0|0.25,0.0,2.0|1|s.png".into()],
        };
        let cache = dir.join("cache");
        let out = compose_layer(&dir, &cache, &layers).expect("composite");
        assert!(out.is_file(), "PNG scritto in {}", out.display());

        let composed = image::open(&out).unwrap().to_rgba8();
        assert_eq!(composed.dimensions(), (16, 16));
        let green = composed.get_pixel(3, 3); // dentro lo sporco, fuori dal simbolo
        assert!(
            green[1] > 100 && green[0] < 200,
            "sporco mescolato: {green:?}"
        );
        let clean = composed.get_pixel(12, 12);
        assert_eq!(*clean, Rgba([255, 0, 0, 255]), "fuori dallo sporco");
        // Sprite: 16/reduction(2)*scale(0.25) = 2 px high, 1.2x wide = 2 px.
        let symbol = composed.get_pixel(0, 0);
        assert_eq!(*symbol, Rgba([0, 0, 255, 255]), "simbolo in (0,0)");
        let second = composed.get_pixel(8, 8);
        assert_eq!(*second, Rgba([0, 0, 255, 255]), "simbolo sx in (0.5,0.5)");

        // Same input, second call: served from the cache (no error, same path).
        let again = compose_layer(&dir, &cache, &layers).expect("cache");
        assert_eq!(out, again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dirty_layer_is_ignored_when_not_shown() {
        let dir = std::env::temp_dir().join(format!("fgassets-dirty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Liveries")).unwrap();
        RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255]))
            .save(dir.join("Liveries/base.png"))
            .unwrap();
        RgbaImage::from_pixel(4, 4, Rgba([0, 255, 0, 255]))
            .save(dir.join("Liveries/dirty.png"))
            .unwrap();
        let mut layers = CanvasLayers {
            base: Some("Liveries/base.png".into()),
            dirty: Some("Liveries/dirty.png".into()),
            dirty_set: false,
            ..Default::default()
        };
        let cache = dir.join("cache");
        let out = compose_layer(&dir, &cache, &layers).unwrap();
        let img = image::open(&out).unwrap().to_rgba8();
        assert_eq!(*img.get_pixel(0, 0), Rgba([255, 0, 0, 255]));
        // ... and the cache key changes when the flag is flipped.
        layers.dirty_set = true;
        let dirty = compose_layer(&dir, &cache, &layers).unwrap();
        assert_ne!(out, dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
