//! The Canvas livery compositor: base + dirt + symbols into one cached PNG.
//!
//! Split from `livery.rs` (C216, `livery.rs` was over the 700-line hard limit):
//! this file only paints images, `livery.rs` keeps the FG livery mechanisms.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};

use super::{CanvasLayers, SymbolRecord};

/// Build (or reuse) the composited image of one canvas, loading the source
/// images with `load` (the default is the `image` crate: PNG/JPEG only).
pub fn compose_layer_with(
    aircraft_root: &Path,
    cache_dir: &Path,
    layers: &CanvasLayers,
    load: &dyn Fn(&Path) -> anyhow::Result<RgbaImage>,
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

    let mut image = load(&base)?;
    if let Some(dirty) = &dirty {
        let layer = load(dirty)?;
        let layer = fit(layer, image.width(), image.height());
        overlay(&mut image, &layer);
    }
    let (w, h) = image.dimensions();
    for (symbol, path) in &symbols {
        if symbol.kind != 1 {
            continue; // type 1 = image (the only one set_livery.nas draws)
        }
        let Ok(sprite) = load(path) else {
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

/// [`compose_layer_with`] using the plain `image` crate (PNG/JPEG).
pub fn compose_layer(
    aircraft_root: &Path,
    cache_dir: &Path,
    layers: &CanvasLayers,
) -> anyhow::Result<PathBuf> {
    compose_layer_with(aircraft_root, cache_dir, layers, &load_rgba_default)
}

pub(super) fn load_rgba_default(path: &Path) -> anyhow::Result<RgbaImage> {
    load_rgba(path)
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

pub(super) fn resolve(root: &Path, fg_path: &str) -> Option<PathBuf> {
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
