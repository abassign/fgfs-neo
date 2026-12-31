//! # Mechanism: native reader for FlightGear's BTG (SimGear binobj) tiles
//!
//! `$FG_DATA/Scenery`/TerraSync terrain tiles are `.btg` / `.btg.gz` files in
//! SimGear's binary object format (`SGBinObject`, written by the scenery
//! generator and read by FG through `SGReaderWriterBTG` → `SGLoadBTG`). The
//! first version of this renderer shelled out to SimGear's `decode_binobj`
//! (BTG → OBJ text) and parsed the text; streaming tiles needs the file read
//! directly, in process.
//!
//! FG reference: `simgear/io/sg_binobj.cxx` (`SGBinObject::read_bin`,
//! `read_object`, `read_indices`) and `simgear/io/sg_binobj.hxx`.
//!
//! Contract:
//! - input: a `.btg` or `.btg.gz` file (gzip sniffed by magic bytes).
//! - header: `'S' 'G'` magic in the top two bytes of the first little-endian
//!   `u32`, version in the low 16 bits; versions 7–9 use `u16` counts/indices,
//!   version 10+ widen them to `u32` (FG's `version >= 10` rule);
//! - object types read: bounding sphere (0), vertex list (1), normal list (2),
//!   texcoord list (3), triangle faces (10), strips (11), fans (12). Colors,
//!   vertex-attribute lists and points are **parsed and skipped** (only their
//!   byte counts matter to advance; the attribute mask widens the per-vertex
//!   stride in `read_indices` and must be honoured);
//! - elements: each has a byte length; indices are `index_mask`-packed (bit 0
//!   vertices, bit 1 normals, bit 2 colors, bits 3–6 texture coordinate sets
//!   0–3). Sets 1–3 are consumed and ignored. A triangle whose three vertex
//!   indices are not all distinct is dropped (the WS2 zero-area fix in
//!   `read_indices`);
//! - normals are stored as three signed bytes, `b / 127.5 - 1`, normalized;
//! - output: the **same** `Scene` the OBJ path produces (see `terrain.rs`):
//!   vertices stay relative to `gbs_center`, which becomes `origin_ecef`.
//!
//! Verified by: `btg::tests::*` (synthetic v7/v10/gzip tiles, strips/fans,
//! VA stride) and the ignored differential test
//! `lowi_matches_decode_binobj_native` (compares this reader against SimGear's
//! `decode_binobj` + `obj` on a real tile when `DECODE` is set).
//!
//! Not supported: points (type 9), the vertex color list, overlay/vertex
//! attributes (consumed, not exposed), texture sets beyond 0.

use std::path::Path;

use anyhow::{Context, anyhow, bail};
use fg_scene::Scene;
use glam::Vec3;

use crate::materials::MaterialLibrary;
use crate::terrain::{self, MaterialGroups};

const SG_BOUNDING_SPHERE: u8 = 0;
const SG_VERTEX_LIST: u8 = 1;
const SG_NORMAL_LIST: u8 = 2;
const SG_TEXCOORD_LIST: u8 = 3;
const SG_POINTS: u8 = 9;
const SG_TRIANGLE_FACES: u8 = 10;
const SG_TRIANGLE_STRIPS: u8 = 11;
const SG_TRIANGLE_FANS: u8 = 12;

const SG_MATERIAL: u8 = 0;
const SG_INDEX_TYPES: u8 = 1;
const SG_VERT_ATTRIBS: u8 = 2;

const IDX_VERTICES: u8 = 0x01;
const IDX_NORMALS: u8 = 0x02;
const IDX_TEXCOORDS_0: u8 = 0x08;

/// One indexed geometry element (a face, a strip or a fan) and its material.
#[derive(Debug, Clone, Default)]
struct Element {
    verts: Vec<u32>,
    normals: Vec<u32>,
    texcoords: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
struct GeoGroup {
    material: String,
    elements: Vec<Element>,
}

/// The decoded content of one BTG tile.
#[derive(Debug, Clone, Default)]
pub struct Btg {
    pub version: u16,
    /// `gbs_center`: ECEF origin the vertices are relative to.
    pub origin: [f64; 3],
    pub radius: f32,
    pub nodes: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub texcoords: Vec<[f32; 2]>,
    faces: Vec<GeoGroup>,
    strips: Vec<GeoGroup>,
    fans: Vec<GeoGroup>,
}

impl Btg {
    /// Read a `.btg` / `.btg.gz` file (gzip detected from its magic bytes).
    pub fn read(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        let bytes =
            std::fs::read(path).with_context(|| format!("lettura BTG: {}", path.display()))?;
        let raw = if bytes.starts_with(&[0x1f, 0x8b]) {
            use std::io::Read;
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_end(&mut out)
                .with_context(|| format!("gunzip BTG: {}", path.display()))?;
            out
        } else {
            bytes
        };
        Self::parse(&raw).with_context(|| format!("parse BTG: {}", path.display()))
    }

    /// Parse the uncompressed BTG bytes.
    pub fn parse(data: &[u8]) -> anyhow::Result<Self> {
        let mut r = Reader { data, pos: 0 };
        let header = r.u32()?;
        if (header >> 24) as u8 != b'S' || ((header >> 16) & 0xff) as u8 != b'G' {
            bail!("magic BTG non valido: {header:#010x}");
        }
        let version = (header & 0xffff) as u16;
        if version < 7 {
            bail!("versione BTG {version} non supportata (atteso >= 7)");
        }
        let wide = version >= 10;
        let mut out = Btg {
            version,
            ..Default::default()
        };
        let _ctime = r.u32()?;
        let nobjects = if wide {
            r.u32()? as i64
        } else {
            r.u16()? as i64
        };
        for _ in 0..nobjects {
            let kind = r.u8()?;
            let (nprops, nelems) = if wide {
                (r.u32()? as usize, r.u32()? as usize)
            } else {
                (r.u16()? as usize, r.u16()? as usize)
            };
            if is_geometry(kind) {
                r.read_geometry(kind, nprops, nelems, wide, &mut out)?;
                continue;
            }
            // Plain lists and unknown objects share the generic framing.
            for _ in 0..nprops {
                let _ptype = r.u8()?;
                let n = r.nbytes()?;
                r.skip(n)?;
            }
            for _ in 0..nelems {
                let n = r.nbytes()?;
                let bytes = r.slice(n)?;
                match kind {
                    SG_BOUNDING_SPHERE => {
                        if bytes.len() >= 28 {
                            out.origin = [
                                f64::from_le_bytes(bytes[0..8].try_into().unwrap()),
                                f64::from_le_bytes(bytes[8..16].try_into().unwrap()),
                                f64::from_le_bytes(bytes[16..24].try_into().unwrap()),
                            ];
                            out.radius = f32::from_le_bytes(bytes[24..28].try_into().unwrap());
                        }
                    }
                    SG_VERTEX_LIST => {
                        out.nodes.reserve(bytes.len() / 12);
                        for c in bytes.chunks_exact(12) {
                            out.nodes.push([
                                f32::from_le_bytes(c[0..4].try_into().unwrap()),
                                f32::from_le_bytes(c[4..8].try_into().unwrap()),
                                f32::from_le_bytes(c[8..12].try_into().unwrap()),
                            ]);
                        }
                    }
                    SG_NORMAL_LIST => {
                        out.normals.reserve(bytes.len() / 3);
                        for c in bytes.chunks_exact(3) {
                            let n = Vec3::new(
                                f32::from(c[0]) / 127.5 - 1.0,
                                f32::from(c[1]) / 127.5 - 1.0,
                                f32::from(c[2]) / 127.5 - 1.0,
                            );
                            let n = n.normalize_or(Vec3::Z);
                            out.normals.push(n.to_array());
                        }
                    }
                    SG_TEXCOORD_LIST => {
                        out.texcoords.reserve(bytes.len() / 8);
                        for c in bytes.chunks_exact(8) {
                            out.texcoords.push([
                                f32::from_le_bytes(c[0..4].try_into().unwrap()),
                                f32::from_le_bytes(c[4..8].try_into().unwrap()),
                            ]);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }

    /// Build the renderer scene, with FG materials when a library is given.
    pub fn scene(&self, materials: Option<&MaterialLibrary>) -> anyhow::Result<Scene> {
        let mut groups = MaterialGroups::new();
        // Faces: windows of three; strips: alternating triangles; fans: fan from
        // vertex 0 — the same triangulation `decode_binobj` + `obj` produce.
        for g in &self.faces {
            for e in &g.elements {
                for (n, w) in e.verts.chunks_exact(3).enumerate() {
                    let base = n * 3;
                    let idx = [(base, w[0]), (base + 1, w[1]), (base + 2, w[2])];
                    self.push_triangle(&mut groups, &g.material, e, &idx)?;
                }
            }
        }
        for g in &self.strips {
            for e in &g.elements {
                for i in 0..e.verts.len().saturating_sub(2) {
                    let order = if i % 2 == 0 {
                        [i, i + 1, i + 2]
                    } else {
                        [i, i + 2, i + 1]
                    };
                    let idx = [
                        (order[0], e.verts[order[0]]),
                        (order[1], e.verts[order[1]]),
                        (order[2], e.verts[order[2]]),
                    ];
                    self.push_triangle(&mut groups, &g.material, e, &idx)?;
                }
            }
        }
        for g in &self.fans {
            for e in &g.elements {
                for i in 1..e.verts.len().saturating_sub(1) {
                    let idx = [(0, e.verts[0]), (i, e.verts[i]), (i + 1, e.verts[i + 1])];
                    self.push_triangle(&mut groups, &g.material, e, &idx)?;
                }
            }
        }
        terrain::scene_from_groups(Some(self.origin), groups, materials)
    }

    /// `idx` holds, per corner, `(position in the element, vertex index)`: the
    /// element's normal/texcoord arrays are indexed by the same position.
    fn push_triangle(
        &self,
        groups: &mut MaterialGroups,
        material: &str,
        e: &Element,
        idx: &[(usize, u32); 3],
    ) -> anyhow::Result<()> {
        let mut p = [[0.0f32; 3]; 3];
        let mut uv = [[0.0f32; 2]; 3];
        for (k, (slot, v)) in idx.iter().enumerate() {
            p[k] = *self.nodes.get(*v as usize).ok_or_else(|| {
                anyhow!("BTG: indice vertice {v} fuori lista ({})", self.nodes.len())
            })?;
            // The OBJ path prints one texcoord index per vertex, falling back to
            // 0 when the group has none: same here.
            let tc = e.texcoords.get(*slot).copied().unwrap_or(0) as usize;
            uv[k] = self.texcoords.get(tc).copied().unwrap_or([0.0, 0.0]);
        }
        let Some(face) = terrain::face_normal(p) else {
            return Ok(()); // zero-area triangle: dropped like the OBJ path
        };
        let mut corners = [([0.0f32; 3], face, [0.0f32; 2]); 3];
        for (k, (slot, _)) in idx.iter().enumerate() {
            let n = e
                .normals
                .get(*slot)
                .and_then(|i| self.normals.get(*i as usize).copied())
                .unwrap_or(face);
            corners[k] = (p[k], n, uv[k]);
        }
        groups
            .entry(material.to_string())
            .or_default()
            .push_triangle(corners);
        Ok(())
    }
}

fn is_geometry(kind: u8) -> bool {
    matches!(
        kind,
        SG_POINTS | SG_TRIANGLE_FACES | SG_TRIANGLE_STRIPS | SG_TRIANGLE_FANS
    )
}

impl Btg {
    fn add_group(&mut self, kind: u8, group: GeoGroup) {
        match kind {
            SG_TRIANGLE_FACES => self.faces.push(group),
            SG_TRIANGLE_STRIPS => self.strips.push(group),
            SG_TRIANGLE_FANS => self.fans.push(group),
            _ => {} // points are parsed and dropped
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn slice(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.data.len())
            .ok_or_else(|| anyhow!("BTG troncato: servono {n} byte a {}", self.pos))?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> anyhow::Result<()> {
        self.slice(n).map(|_| ())
    }
    fn u8(&mut self) -> anyhow::Result<u8> {
        Ok(self.slice(1)?[0])
    }
    fn u16(&mut self) -> anyhow::Result<u16> {
        Ok(u16::from_le_bytes(self.slice(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(self.slice(4)?.try_into().unwrap()))
    }
    fn nbytes(&mut self) -> anyhow::Result<usize> {
        Ok(self.u32()? as usize)
    }

    fn read_geometry(
        &mut self,
        kind: u8,
        nprops: usize,
        nelems: usize,
        wide: bool,
        out: &mut Btg,
    ) -> anyhow::Result<()> {
        // SimGear's defaults when the properties are absent.
        let mut idx_mask: u8 = if kind == SG_POINTS {
            IDX_VERTICES
        } else {
            IDX_VERTICES | IDX_TEXCOORDS_0
        };
        let mut va_mask: u32 = 0;
        let mut material = String::new();
        for _ in 0..nprops {
            let ptype = self.u8()?;
            let n = self.nbytes()?;
            let bytes = self.slice(n)?;
            match ptype {
                SG_MATERIAL => {
                    let s = bytes.split(|b| *b == 0).next().unwrap_or(bytes);
                    material = String::from_utf8_lossy(s).into_owned();
                }
                SG_INDEX_TYPES if bytes.len() == 1 => idx_mask = bytes[0],
                SG_VERT_ATTRIBS if bytes.len() == 4 => {
                    va_mask = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                _ => {}
            }
        }
        let mut group = GeoGroup {
            material,
            elements: Vec::with_capacity(nelems),
        };
        for _ in 0..nelems {
            let n = self.nbytes()?;
            let bytes = self.slice(n)?;
            let idx_bits = idx_mask.count_ones() as usize;
            if idx_bits == 0 {
                bail!("BTG: index mask senza bit impostati");
            }
            let va_bits = if kind == SG_POINTS {
                0
            } else {
                va_mask.count_ones() as usize
            };
            let width = if wide { 4 } else { 2 };
            let stride = width * (idx_bits + va_bits);
            if stride == 0 {
                continue;
            }
            let count = bytes.len() / stride;
            let mut el = Element::default();
            for i in 0..count {
                let mut off = i * stride;
                let mut next = || -> u32 {
                    let v = if wide {
                        u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
                    } else {
                        u32::from(u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap()))
                    };
                    off += width;
                    v
                };
                if idx_mask & IDX_VERTICES != 0 {
                    el.verts.push(next());
                }
                if idx_mask & IDX_NORMALS != 0 {
                    el.normals.push(next());
                }
                if idx_mask & 0x04 != 0 {
                    let _ = next(); // colors
                }
                for bit in [IDX_TEXCOORDS_0, 0x10, 0x20, 0x40] {
                    if idx_mask & bit != 0 {
                        let v = next();
                        if bit == IDX_TEXCOORDS_0 {
                            el.texcoords.push(v);
                        }
                    }
                }
                for _ in 0..va_bits {
                    let _ = next();
                }
            }
            // WS2.0 fix: drop zero-area triangles (two equal vertex indices).
            if kind != SG_POINTS
                && el.verts.len() == 3
                && (el.verts[0] == el.verts[1]
                    || el.verts[1] == el.verts[2]
                    || el.verts[2] == el.verts[0])
            {
                continue;
            }
            if !el.verts.is_empty() {
                group.elements.push(el);
            }
        }
        out.add_group(kind, group);
        Ok(())
    }
}
