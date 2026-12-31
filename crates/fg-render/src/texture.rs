//! # Mechanism: GPU textures (decode, mips, compressed orthophotos, cache)
//!
//! FG textures are PNG or DDS (BC1/BC2/BC3 liveries, and the **satellite
//! orthophotos** of the photoscenery add-on: one DDS per scenery bucket, up to
//! 16384×8192 DXT1 = 512 MB decoded). The small textures are decoded to RGBA8
//! and get a CPU box-filtered mip chain; the orthophotos are uploaded **still
//! compressed** (1/8 of the memory, no decode), which is the only way a 3×3
//! block fits next to the aircraft's own 600 MB of vertices.
//!
//! Contract:
//! - DDS files larger than [`COMPRESSED_MIN_BYTES`] with a BC1/BC2/BC3 layout
//!   and an adapter that supports `TEXTURE_COMPRESSION_BC` go through the
//!   compressed path (one mip level; the sampler is linear/anisotropic);
//! - every other image (PNG, small DDS, RGBA8 DDS, adapters without BC) is
//!   decoded to RGBA8sRGB with the 2×2 box mip chain, exactly as before;
//! - the bind group is cached across `upload()` calls, keyed by
//!   `(path, wrap)`, with a last-used generation: the terrain paging re-uploads
//!   the merged scene every bucket crossing, and the orthophotos of the tiles
//!   that stayed loaded must not be read twice. Entries unused for two upload
//!   generations are dropped from the cache (the GPU bind groups they handed
//!   out stay alive inside the `GpuScene`s that hold them);
//! - a texture that cannot be read or decoded logs a warning and returns the
//!   white bind group; a texture under 64×64 is a Canvas placeholder and is
//!   ignored like FG's generated liveries.
//!
//! FG reference: `simgear/scene/util/OrthophotoManager.cxx` (one DDS/PNG per
//! scenery bucket, clamp-to-edge, no wrap) and the terrain shader's
//! `orthophoto_tex` overlay (`Shaders/HDR/terrain_default.frag`).
//!
//! Not supported: DDS mip maps beyond level 0 for compressed textures (BC
//! files are uploaded at level 0 only), BC4/BC5/BC6/BC7, cubemaps, volumes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::Renderer;
use crate::dds;

/// Above this size a DDS is uploaded compressed (if it is BC1/2/3): a 67 MB
/// orthophoto is 16384×8192, decoding it to RGBA8 would need 512 MB + mips.
const COMPRESSED_MIN_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) struct Cache {
    generation: Cell<u64>,
    entries: RefCell<HashMap<(PathBuf, bool), (u64, wgpu::BindGroup)>>,
}

impl Cache {
    pub(crate) fn new() -> Self {
        Self {
            generation: Cell::new(0),
            entries: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn begin_upload(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    /// Keep the textures used in this or the previous upload generation.
    pub(crate) fn end_upload(&self) {
        let g = self.generation.get();
        self.entries
            .borrow_mut()
            .retain(|_, (used, _)| *used + 2 >= g);
    }

    pub(crate) fn bind_group(
        &self,
        renderer: &Renderer,
        path: &Path,
        wrap: bool,
    ) -> anyhow::Result<wgpu::BindGroup> {
        let key = (path.to_path_buf(), wrap);
        if let Some((used, bg)) = self.entries.borrow_mut().get_mut(&key) {
            *used = self.generation.get();
            return Ok(bg.clone());
        }
        let bg = create_bind_group(renderer, path, wrap)?;
        self.entries
            .borrow_mut()
            .insert(key, (self.generation.get(), bg.clone()));
        Ok(bg)
    }

    /// Lightmap texture (night emissive map, C229): same cache, separate
    /// `lightmap_layout`; missing images fall back to the black texture.
    pub(crate) fn lightmap_group(
        &self,
        renderer: &Renderer,
        path: &Path,
        wrap: bool,
    ) -> wgpu::BindGroup {
        let key = (path.to_path_buf(), wrap);
        if let Some((used, bg)) = self.entries.borrow_mut().get_mut(&key) {
            *used = self.generation.get();
            return bg.clone();
        }
        let bg = match image::open(path).map(|i| i.to_rgba8()) {
            Ok(img) => {
                let (w, h) = img.dimensions();
                if w < 16 || h < 16 {
                    renderer.black_lightmap_bind_group.clone()
                } else {
                    upload_image_with_layout(renderer, &img, wrap, &renderer.lightmap_layout)
                }
            }
            Err(e) => {
                log::warn!("lightmap non caricata ({}): {}", path.display(), e);
                renderer.black_lightmap_bind_group.clone()
            }
        };
        self.entries
            .borrow_mut()
            .insert(key, (self.generation.get(), bg.clone()));
        bg
    }
}

pub(crate) fn white_bind_group(r: &Renderer) -> wgpu::BindGroup {
    r.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("white"),
        layout: &r.texture_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&r.white_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&r.sampler),
            },
        ],
    })
}

fn bind_group_for(r: &Renderer, view: &wgpu::TextureView, wrap: bool) -> wgpu::BindGroup {
    bind_group_for_layout(r, view, wrap, &r.texture_layout)
}

fn bind_group_for_layout(
    r: &Renderer,
    view: &wgpu::TextureView,
    wrap: bool,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::BindGroup {
    r.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("texture"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(if wrap {
                    &r.sampler
                } else {
                    &r.clamp_sampler
                }),
            },
        ],
    })
}

fn create_bind_group(r: &Renderer, path: &Path, wrap: bool) -> anyhow::Result<wgpu::BindGroup> {
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    if is_dds {
        let large = std::fs::metadata(path)
            .map(|m| m.len() >= COMPRESSED_MIN_BYTES)
            .unwrap_or(false);
        if large
            && r.device
                .features()
                .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
            && let Some(bc) = dds::read_blocks(path)?
        {
            return match compressed_bind_group(r, path, &bc, wrap) {
                Ok(bg) => Ok(bg),
                Err(e) => {
                    log::warn!("texture compressa non caricata ({}): {e}", path.display());
                    Ok(white_bind_group(r))
                }
            };
        }
    }
    let loaded: anyhow::Result<image::RgbaImage> = if is_dds {
        dds::decode_file(path).map(dds::DdsImage::into_rgba_image)
    } else {
        image::open(path)
            .map(|i| i.to_rgba8())
            .map_err(anyhow::Error::from)
    };
    let img = match loaded {
        Ok(img) => img,
        Err(e) => {
            log::warn!("texture non caricata ({}): {}", path.display(), e);
            return Ok(white_bind_group(r));
        }
    };
    let (w, h) = img.dimensions();
    if w < 64 || h < 64 {
        log::debug!(
            "texture placeholder ignorata: {} ({}x{})",
            path.display(),
            w,
            h
        );
        return Ok(white_bind_group(r));
    }
    Ok(bind_group_for_image(r, &img, wrap))
}

/// Upload an RGBA image as a texture with a CPU box-filtered mip chain.
/// Used both by the file cache above and by live Canvas surfaces (C215).
pub(crate) fn bind_group_for_image(
    r: &Renderer,
    img: &image::RgbaImage,
    wrap: bool,
) -> wgpu::BindGroup {
    upload_image_with_layout(r, img, wrap, &r.texture_layout)
}

fn upload_image_with_layout(
    r: &Renderer,
    img: &image::RgbaImage,
    wrap: bool,
    layout: &wgpu::BindGroupLayout,
) -> wgpu::BindGroup {
    let (w, h) = img.dimensions();
    let mips = mip_chain(img);
    let mip_count = mips.len() as u32;
    let texture = r.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("texture image"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, mip) in mips.iter().enumerate() {
        let (mw, mh) = mip.dimensions();
        r.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            mip.as_raw(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * mw),
                rows_per_image: Some(mh),
            },
            wgpu::Extent3d {
                width: mw,
                height: mh,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    bind_group_for_layout(r, &view, wrap, layout)
}

fn compressed_bind_group(
    r: &Renderer,
    path: &Path,
    raw: &dds::RawBlocks,
    wrap: bool,
) -> anyhow::Result<wgpu::BindGroup> {
    use dds::BlockFormat;
    let limit = r.device.limits().max_texture_dimension_2d;
    if raw.width > limit || raw.height > limit {
        anyhow::bail!(
            "{}×{} oltre il massimo della GPU ({limit})",
            raw.width,
            raw.height
        );
    }
    let format = match raw.format {
        BlockFormat::Bc1 => wgpu::TextureFormat::Bc1RgbaUnormSrgb,
        BlockFormat::Bc2 => wgpu::TextureFormat::Bc2RgbaUnormSrgb,
        BlockFormat::Bc3 => wgpu::TextureFormat::Bc3RgbaUnormSrgb,
    };
    // BC1 generates its box-filtered mip chain in the compressed domain
    // (`dds::bc1_mip_chain`): a single-level orthophoto minified over kilometres
    // shimmers into noise. BC2/BC3 stay at level 0 (not used by orthophotos).
    let levels = if raw.format == BlockFormat::Bc1 {
        dds::bc1_mip_chain(raw.width, raw.height, &raw.bytes)
    } else {
        vec![raw.bytes.clone()]
    };
    let texture = r.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&format!("{} (bc)", path.display())),
        size: wgpu::Extent3d {
            width: raw.width,
            height: raw.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let block = raw.format.block_bytes() as u32;
    let (mut mw, mut mh) = (raw.width, raw.height);
    for (level, bytes) in levels.iter().enumerate() {
        let bx = mw.div_ceil(4);
        let by = mh.div_ceil(4);
        r.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bx * block),
                rows_per_image: Some(by),
            },
            wgpu::Extent3d {
                width: mw,
                height: mh,
                depth_or_array_layers: 1,
            },
        );
        mw = (mw / 2).max(1);
        mh = (mh / 2).max(1);
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Ok(bind_group_for(r, &view, wrap))
}

/// Successive 2x2 box-filtered mip levels down to 1x1.
fn mip_chain(img: &image::RgbaImage) -> Vec<image::RgbaImage> {
    let mut levels = vec![img.clone()];
    loop {
        let last = levels.last().expect("almeno un livello");
        let (w, h) = last.dimensions();
        if w <= 1 && h <= 1 {
            break;
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = image::RgbaImage::new(nw, nh);
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                for dy in 0..2 {
                    for dx in 0..2 {
                        let sx = (x * 2 + dx).min(w - 1);
                        let sy = (y * 2 + dy).min(h - 1);
                        let p = last.get_pixel(sx, sy);
                        for c in 0..4 {
                            acc[c] += u32::from(p[c]);
                        }
                        n += 1;
                    }
                }
                let px = image::Rgba([
                    (acc[0] / n) as u8,
                    (acc[1] / n) as u8,
                    (acc[2] / n) as u8,
                    (acc[3] / n) as u8,
                ]);
                next.put_pixel(x, y, px);
            }
        }
        levels.push(next);
    }
    levels
}

pub(crate) fn texture_is_placeholder(path: &Path) -> bool {
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    let dims = if is_dds {
        dds::dimensions(path)
    } else {
        image::image_dimensions(path).ok()
    };
    match dims {
        Some((w, h)) => w < 64 || h < 64,
        None => true,
    }
}
