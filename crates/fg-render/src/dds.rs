//! Minimal DDS reader with a BC1/BC2/BC3 (DXT1/DXT3/DXT5) decoder.
//!
//! FG liveries are shipped as DDS: the G91 has DXT1 (opaque/1-bit alpha) and
//! BC5 normal maps. The `image` crate does not read DDS and the terminal has no
//! network, so this module decodes the formats we actually need (first mip
//! level, first surface) with no extra dependencies.
//!
//! Not supported (yet): BC4/BC5/BC6/BC7, cubemaps, volume textures. They return
//! an error, and the caller falls back to the white texture with a warning.

use std::path::Path;

use anyhow::{Context, bail};

/// Decoded image, tightly packed RGBA8.
#[derive(Debug)]
pub struct DdsImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DdsImage {
    pub fn into_rgba_image(self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.width, self.height, self.rgba)
            .expect("buffer RGBA coerente con le dimensioni")
    }
}

const MAGIC: &[u8; 4] = b"DDS ";
/// 4 (magic) + 124 (DDS_HEADER).
const HEADER_LEN: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Bc1,
    Bc2,
    Bc3,
    Rgba8,
}

/// Image dimensions without decoding the pixels (34 == "DDS "). Reads only
/// the 128-byte header: the orthophotos are 64 MB files and `upload()` asks
/// this once per mesh (185 meshes × 9 tiles = gigabytes otherwise).
pub fn dimensions(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; HEADER_LEN];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    parse_header(&head).ok().map(|h| (h.width, h.height))
}

/// Read a DDS file and decode the first mip level of the first surface.
pub fn decode_file(path: &Path) -> anyhow::Result<DdsImage> {
    let bytes = std::fs::read(path).with_context(|| format!("lettura DDS: {}", path.display()))?;
    decode(&bytes).with_context(|| format!("decode DDS: {}", path.display()))
}

pub fn decode(bytes: &[u8]) -> anyhow::Result<DdsImage> {
    let header = parse_header(bytes)?;
    let data = &bytes[HEADER_LEN..];
    let (w, h) = (header.width as usize, header.height as usize);
    if w == 0 || h == 0 {
        bail!("DDS senza dimensioni");
    }
    let mut rgba = vec![0u8; w * h * 4];
    match header.format {
        Format::Bc1 | Format::Bc2 | Format::Bc3 => {
            let block = if header.format == Format::Bc1 { 8 } else { 16 };
            let blocks_x = w.div_ceil(4);
            let blocks_y = h.div_ceil(4);
            let needed = blocks_x * blocks_y * block;
            if data.len() < needed {
                bail!(
                    "DDS troncato: {} byte per {} blocchi da {}",
                    data.len(),
                    blocks_x * blocks_y,
                    block
                );
            }
            for by in 0..blocks_y {
                for bx in 0..blocks_x {
                    let offset = (by * blocks_x + bx) * block;
                    let src = &data[offset..offset + block];
                    let mut texel = [[0u8; 4]; 16];
                    match header.format {
                        Format::Bc1 => decode_bc1(src, &mut texel),
                        Format::Bc2 => decode_bc2(src, &mut texel),
                        Format::Bc3 => decode_bc3(src, &mut texel),
                        _ => unreachable!(),
                    }
                    blit_block(&mut rgba, w, h, bx * 4, by * 4, &texel);
                }
            }
        }
        Format::Rgba8 => {
            let needed = w * h * 4;
            if data.len() < needed {
                bail!("DDS RGBA troncato: {} < {}", data.len(), needed);
            }
            rgba.copy_from_slice(&data[..needed]);
        }
    }
    Ok(DdsImage {
        width: header.width,
        height: header.height,
        rgba,
    })
}

/// Block-compressed format (what orthophotos are stored as).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockFormat {
    Bc1,
    Bc2,
    Bc3,
}

impl BlockFormat {
    pub fn block_bytes(self) -> usize {
        match self {
            BlockFormat::Bc1 => 8,
            _ => 16,
        }
    }
}

/// The first mip level of a block-compressed DDS, left compressed: an
/// orthophoto is 16384×8192 DXT1 (67 MB on disk, 512 MB decoded). Only
/// `wgpu::TextureFormat::Bc*` needs this path; small textures (liveries) keep
/// the decoded + CPU-mip route.
#[derive(Debug)]
pub struct RawBlocks {
    pub width: u32,
    pub height: u32,
    pub format: BlockFormat,
    pub bytes: Vec<u8>,
}

/// Read the first mip level of a block-compressed DDS, `Ok(None)` for formats
/// without a block layout (RGBA8) or cubemaps.
pub fn read_blocks(path: &Path) -> anyhow::Result<Option<RawBlocks>> {
    let bytes = std::fs::read(path).with_context(|| format!("lettura DDS: {}", path.display()))?;
    let header = parse_header(&bytes).with_context(|| format!("header DDS: {}", path.display()))?;
    let format = match header.format {
        Format::Bc1 => BlockFormat::Bc1,
        Format::Bc2 => BlockFormat::Bc2,
        Format::Bc3 => BlockFormat::Bc3,
        Format::Rgba8 => return Ok(None),
    };
    let bx = header.width.div_ceil(4) as usize;
    let by = header.height.div_ceil(4) as usize;
    let block = format.block_bytes();
    let needed = bx * by * block;
    let data = &bytes[HEADER_LEN..];
    if data.len() < needed {
        bail!(
            "DDS troncato: {} byte, servono {needed} per {}x{}",
            data.len(),
            header.width,
            header.height
        );
    }
    Ok(Some(RawBlocks {
        width: header.width,
        height: header.height,
        format,
        bytes: data[..needed].to_vec(),
    }))
}

struct Header {
    width: u32,
    height: u32,
    format: Format,
}

fn parse_header(bytes: &[u8]) -> anyhow::Result<Header> {
    if bytes.len() < HEADER_LEN {
        bail!("file DDS troppo corto: {} byte", bytes.len());
    }
    if &bytes[0..4] != MAGIC {
        bail!("magic DDS assente");
    }
    let u32_at = |o: usize| -> u32 {
        u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
    };
    if u32_at(4) != 124 {
        bail!("header DDS di dimensione inattesa: {}", u32_at(4));
    }
    let height = u32_at(12);
    let width = u32_at(16);
    let caps2 = u32_at(112);
    // DDSCAPS2_VOLUME (0x200000) / DDSCAPS2_CUBEMAP (0x200)
    if caps2 & 0x200 != 0 || caps2 & 0x0020_0000 != 0 {
        bail!("DDS cubemap/volume non supportato");
    }
    let pf_flags = u32_at(80);
    let fourcc = &bytes[84..88];
    let rgb_bits = u32_at(88);
    let format = if fourcc == b"DXT1" {
        Format::Bc1
    } else if fourcc == b"DXT3" {
        Format::Bc2
    } else if fourcc == b"DXT5" {
        Format::Bc3
    } else if fourcc != [0, 0, 0, 0] {
        bail!(
            "DDS formato non supportato: {}",
            String::from_utf8_lossy(fourcc)
        );
    } else if pf_flags & 0x40 != 0 && rgb_bits == 32 {
        // DDPF_RGB | DDPF_ALPHAPIXELS with 32 bits: assume BGRA/RGBA masks are
        // the usual ones and use the bytes as RGBA (best effort).
        Format::Rgba8
    } else {
        bail!("DDS pixel format senza fourcc e non RGBA8");
    };
    Ok(Header {
        width,
        height,
        format,
    })
}

fn blit_block(rgba: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, texel: &[[u8; 4]; 16]) {
    for ty in 0..4 {
        let y = y0 + ty;
        if y >= h {
            break;
        }
        for tx in 0..4 {
            let x = x0 + tx;
            if x >= w {
                break;
            }
            let src = texel[ty * 4 + tx];
            let dst = (y * w + x) * 4;
            rgba[dst..dst + 4].copy_from_slice(&src);
        }
    }
}

fn rgb565(c: u16) -> [u8; 3] {
    let r = (c >> 11) & 0x1f;
    let g = (c >> 5) & 0x3f;
    let b = c & 0x1f;
    [
        ((u32::from(r) * 255 + 15) / 31) as u8,
        ((u32::from(g) * 255 + 31) / 63) as u8,
        ((u32::from(b) * 255 + 15) / 31) as u8,
    ]
}

fn mix(a: [u8; 3], b: [u8; 3], wa: u32, wb: u32) -> [u8; 3] {
    let d = wa + wb;
    [
        ((u32::from(a[0]) * wa + u32::from(b[0]) * wb) / d) as u8,
        ((u32::from(a[1]) * wa + u32::from(b[1]) * wb) / d) as u8,
        ((u32::from(a[2]) * wa + u32::from(b[2]) * wb) / d) as u8,
    ]
}

/// BC1 colour block (8 bytes). `four_color` forces the 4-colour mode (BC2/BC3).
fn decode_bc1_color(src: &[u8], texel: &mut [[u8; 4]; 16], four_color: bool) {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let p0 = rgb565(c0);
    let p1 = rgb565(c1);
    let mut palette = [[0u8; 4]; 4];
    palette[0] = [p0[0], p0[1], p0[2], 255];
    palette[1] = [p1[0], p1[1], p1[2], 255];
    if four_color || c0 > c1 {
        palette[2] = {
            let c = mix(p0, p1, 2, 1);
            [c[0], c[1], c[2], 255]
        };
        palette[3] = {
            let c = mix(p0, p1, 1, 2);
            [c[0], c[1], c[2], 255]
        };
    } else {
        palette[2] = {
            let c = mix(p0, p1, 1, 1);
            [c[0], c[1], c[2], 255]
        };
        palette[3] = [0, 0, 0, 0];
    }
    let bits = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
    for (i, t) in texel.iter_mut().enumerate() {
        let idx = ((bits >> (2 * i)) & 0b11) as usize;
        *t = palette[idx];
    }
}

fn decode_bc1(src: &[u8], texel: &mut [[u8; 4]; 16]) {
    decode_bc1_color(src, texel, false);
}

fn decode_bc2(src: &[u8], texel: &mut [[u8; 4]; 16]) {
    let mut alpha_bits = 0u64;
    for (i, byte) in src.iter().take(8).enumerate() {
        alpha_bits |= u64::from(*byte) << (8 * i);
    }
    decode_bc1_color(&src[8..16], texel, true);
    for (i, t) in texel.iter_mut().enumerate() {
        let a = ((alpha_bits >> (4 * i)) & 0x0f) as u8;
        t[3] = a * 17;
    }
}

fn decode_bc3(src: &[u8], texel: &mut [[u8; 4]; 16]) {
    let a0 = src[0];
    let a1 = src[1];
    let mut palette = [0u8; 8];
    palette[0] = a0;
    palette[1] = a1;
    if a0 > a1 {
        for i in 0..6 {
            let w0 = 6 - i as u32;
            let w1 = 1 + i as u32;
            palette[2 + i] = ((u32::from(a0) * w0 + u32::from(a1) * w1 + 3) / 7) as u8;
        }
    } else {
        for i in 0..4 {
            let w0 = 4 - i as u32;
            let w1 = 1 + i as u32;
            palette[2 + i] = ((u32::from(a0) * w0 + u32::from(a1) * w1 + 2) / 5) as u8;
        }
        palette[6] = 0;
        palette[7] = 255;
    }
    let mut bits = 0u64;
    for (i, byte) in src.iter().skip(2).take(6).enumerate() {
        bits |= u64::from(*byte) << (8 * i);
    }
    decode_bc1_color(&src[8..16], texel, true);
    for (i, t) in texel.iter_mut().enumerate() {
        let idx = ((bits >> (3 * i)) & 0b111) as usize;
        t[3] = palette[idx];
    }
}

/// Ground size of one compressed block in pixels.
const BLOCK_PX: u32 = 4;

/// Box-filtered BC1 mip chain, generated **in the compressed domain**: each
/// step decodes the 2×2 source blocks (8×8 pixels), averages every 2×2 pixels
/// (one output texel), re-encodes the 4×4 block as BC1. Stops at the last
/// level whose dimensions are still a multiple of 4 (8×4 for a 16384×8192
/// orthophoto): wgpu requires block-aligned mip levels.
///
/// Why: a single-level 16384×8192 orthophoto minified over 10 km aliases into
/// shimmering noise (the "dirty green" and the distance detail problems); the
/// CPU mips of `texture.rs` would need the 512 MB RGBA decode this path exists
/// to avoid.
pub fn bc1_mip_chain(width: u32, height: u32, level0: &[u8]) -> Vec<Vec<u8>> {
    let mut levels = vec![level0.to_vec()];
    let (mut w, mut h) = (width, height);
    while w % 2 == 0 && h % 2 == 0 && w / 2 >= BLOCK_PX && h / 2 >= BLOCK_PX {
        let (nw, nh) = (w / 2, h / 2);
        let (sbx, sby) = (w.div_ceil(BLOCK_PX), h.div_ceil(BLOCK_PX));
        let (obx, oby) = (nw.div_ceil(BLOCK_PX), nh.div_ceil(BLOCK_PX));
        let mut out = vec![0u8; (obx * oby * 8) as usize];
        let src = levels.last().expect("almeno un livello");
        for oy in 0..oby {
            for ox in 0..obx {
                // Decode the 2×2 source blocks once (8×8 pixels), then box-
                // average each 2×2 to an output texel. Calling the block decoder
                // per output texel was 16× redundant.
                let mut src_px = [[0u8; 4]; 64];
                for sy in 0..2u32 {
                    for sx in 0..2u32 {
                        let bx = (ox * 2 + sx).min(sbx - 1);
                        let by = (oy * 2 + sy).min(sby - 1);
                        let off = ((by * sbx + bx) * 8) as usize;
                        let mut texels = [[0u8; 4]; 16];
                        decode_bc1_color(&src[off..off + 8], &mut texels, false);
                        for ty in 0..4u32 {
                            for tx in 0..4u32 {
                                let px = ((sy * 4 + ty) * 8 + sx * 4 + tx) as usize;
                                src_px[px] = texels[(ty * 4 + tx) as usize];
                            }
                        }
                    }
                }
                let mut px = [[0u8; 4]; 16];
                for ty in 0..4u32 {
                    for tx in 0..4u32 {
                        let mut acc = [0u32; 3];
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let p = src_px[((ty * 2 + dy) * 8 + tx * 2 + dx) as usize];
                                acc[0] += u32::from(p[0]);
                                acc[1] += u32::from(p[1]);
                                acc[2] += u32::from(p[2]);
                            }
                        }
                        px[(ty * 4 + tx) as usize] = [
                            (acc[0] / 4) as u8,
                            (acc[1] / 4) as u8,
                            (acc[2] / 4) as u8,
                            255,
                        ];
                    }
                }
                let k = ((oy * obx + ox) * 8) as usize;
                out[k..k + 8].copy_from_slice(&encode_bc1(&px));
            }
        }
        levels.push(out);
        w = nw;
        h = nh;
    }
    levels
}

fn to565(c: [u8; 3]) -> u16 {
    let r = (u16::from(c[0]) * 31 + 127) / 255;
    let g = (u16::from(c[1]) * 63 + 127) / 255;
    let b = (u16::from(c[2]) * 31 + 127) / 255;
    (r << 11) | (g << 5) | b
}

fn from565(c: u16) -> [u8; 3] {
    rgb565(c)
}

/// Encode 16 RGBA pixels as a 4-colour BC1 block.
fn encode_bc1(pixels: &[[u8; 4]; 16]) -> [u8; 8] {
    // Endpoints: the darkest and brightest pixels by luminance.
    let mut lo = 0usize;
    let mut hi = 0usize;
    let mut lo_l = u32::MAX;
    let mut hi_l = 0u32;
    for (i, p) in pixels.iter().enumerate() {
        let l = 299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]);
        if l < lo_l {
            lo_l = l;
            lo = i;
        }
        if l > hi_l {
            hi_l = l;
            hi = i;
        }
    }
    let mut c0 = to565([pixels[hi][0], pixels[hi][1], pixels[hi][2]]);
    let mut c1 = to565([pixels[lo][0], pixels[lo][1], pixels[lo][2]]);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    // c0 > c1 selects the 4-colour mode (no 1-bit alpha); nudge if equal.
    if c0 == c1 {
        if c0 > 0 {
            c1 -= 1;
        } else {
            c0 = 1;
        }
    }
    let (a, b) = (from565(c0), from565(c1));
    let pal = [a, b, mix(a, b, 2, 1), mix(a, b, 1, 2)];
    let mut idx: u32 = 0;
    for (i, p) in pixels.iter().enumerate() {
        let mut best = 0usize;
        let mut best_d = u32::MAX;
        for (k, q) in pal.iter().enumerate() {
            let d = {
                let dr = i32::from(p[0]) - i32::from(q[0]);
                let dg = i32::from(p[1]) - i32::from(q[1]);
                let db = i32::from(p[2]) - i32::from(q[2]);
                (dr * dr + dg * dg + db * db) as u32
            };
            if d < best_d {
                best_d = d;
                best = k;
            }
        }
        idx |= (best as u32) << (2 * i);
    }
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&idx.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(fourcc: &[u8; 4], w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0u8; HEADER_LEN];
        b[0..4].copy_from_slice(MAGIC);
        b[4..8].copy_from_slice(&124u32.to_le_bytes());
        b[12..16].copy_from_slice(&h.to_le_bytes());
        b[16..20].copy_from_slice(&w.to_le_bytes());
        b[80..84].copy_from_slice(&4u32.to_le_bytes()); // DDPF_FOURCC
        b[84..88].copy_from_slice(fourcc);
        b
    }

    #[test]
    fn bc1_four_color_block() {
        // c0 = pure red (0xF800), c1 = pure blue (0x001F), all pixels index 0.
        let mut block = Vec::new();
        block.extend_from_slice(&0xF800u16.to_le_bytes());
        block.extend_from_slice(&0x001Fu16.to_le_bytes());
        block.extend_from_slice(&0u32.to_le_bytes());
        let mut file = header(b"DXT1", 4, 4);
        file.extend_from_slice(&block);
        let img = decode(&file).unwrap();
        assert_eq!(img.width, 4);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
        // 16 pixels, all opaque red.
        assert!(img.rgba.chunks(4).all(|p| p == [255, 0, 0, 255]));
    }

    #[test]
    fn bc1_three_color_block_has_transparent_index() {
        // c0 < c1 -> 3 colours + transparent black.
        let mut block = Vec::new();
        block.extend_from_slice(&0x001Fu16.to_le_bytes());
        block.extend_from_slice(&0xF800u16.to_le_bytes());
        block.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let mut file = header(b"DXT1", 4, 4);
        file.extend_from_slice(&block);
        let img = decode(&file).unwrap();
        assert_eq!(&img.rgba[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn bc3_alpha_interpolation() {
        let mut src = [0u8; 16];
        src[0] = 0;
        src[1] = 255; // a0 <= a1 -> 6-alpha mode
        // all alpha indices 0 -> alpha = 0
        // colour block: c0 = c1 = white
        src[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes());
        src[10..12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let mut texel = [[0u8; 4]; 16];
        decode_bc3(&src, &mut texel);
        assert!(texel.iter().all(|t| t[3] == 0));
        assert_eq!(texel[0][0], 255);
    }

    #[test]
    fn rejects_unknown_fourcc() {
        let file = header(b"ATI2", 4, 4);
        let err = decode(&file).unwrap_err().to_string();
        assert!(err.contains("non supportato"), "{err}");
    }

    #[test]
    fn dimensions_match_header() {
        let mut file = header(b"DXT1", 8, 4);
        file.extend_from_slice(&[0u8; 16]); // two 8-byte blocks
        let h = parse_header(&file).unwrap();
        assert_eq!((h.width, h.height), (8, 4));
        assert_eq!(h.format, Format::Bc1);
    }

    #[test]
    fn truncated_data_is_rejected() {
        let file = header(b"DXT1", 4, 4); // no block payload
        assert!(decode(&file).is_err());
    }

    #[test]
    fn the_bc1_mip_chain_halves_and_keeps_the_mean_colour() {
        // 16×16 solid red: 16 blocks, then 4×4 blocks (8×8), then 4×4 (4×4).
        // The chain stops before 2×2 (sub-block mip).
        let mut block = [0u8; 8];
        block[0..2].copy_from_slice(&0xf800u16.to_le_bytes()); // red 565
        block[2..4].copy_from_slice(&0x0000u16.to_le_bytes());
        let level0: Vec<u8> = block.iter().copied().cycle().take(16 * 8).collect();
        let levels = bc1_mip_chain(16, 16, &level0);
        assert_eq!(levels.len(), 3);
        assert_eq!(levels[0].len(), 16 * 8);
        assert_eq!(levels[1].len(), 4 * 8);
        assert_eq!(levels[2].len(), 8);
        let mut texel = [[0u8; 4]; 16];
        decode_bc1_color(&levels[2], &mut texel, false);
        for t in texel {
            assert!(t[0] > 240 && t[1] < 20 && t[2] < 20, "colore {t:?}");
        }
    }
}
