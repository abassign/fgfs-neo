//! AC3D (`.ac`) loader.
//!
//! Supports the subset produced by Blender's AC3D exporter and used by FG
//! aircraft: MATERIAL, OBJECT (world/group/poly), name, texture, numvert,
//! numsurf/SURF/mat/refs, kids, loc/rot/scale.
//!
//! Geometry is flattened to triangles with per-corner normals. Smooth
//! shading follows SimGear's AC3D reader: surfaces with the `SURF 0x10`
//! (shaded) flag are smoothed per original vertex using the object's
//! `crease` angle (default 61°), so curved panels don't show the polygon
//! facets while hard edges stay sharp.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use fg_scene::{Aabb, Material, Mesh, Scene};
use glam::{Mat4, Vec3};

/// Parse an AC3D document. `base_dir` is used to resolve texture files.
pub fn parse(text: &str, base_dir: &Path) -> anyhow::Result<Scene> {
    parse_with_skip(text, base_dir, &std::collections::HashSet::new())
}

/// Parse an AC3D document, also looking for textures under `texture_roots`
/// (FG's `$FG_ROOT` holds `Textures/osm2city/*` for scenery meshes, C220).
pub fn parse_with_texture_roots(
    text: &str,
    base_dir: &Path,
    texture_roots: &[PathBuf],
) -> anyhow::Result<Scene> {
    parse_full(
        text,
        base_dir,
        &std::collections::HashSet::new(),
        texture_roots,
    )
}

/// Parse an AC3D document, skipping objects whose name is in `skip`.
pub fn parse_with_skip(
    text: &str,
    base_dir: &Path,
    skip: &std::collections::HashSet<String>,
) -> anyhow::Result<Scene> {
    parse_full(text, base_dir, skip, &[])
}

fn parse_full(
    text: &str,
    base_dir: &Path,
    skip: &std::collections::HashSet<String>,
    texture_roots: &[PathBuf],
) -> anyhow::Result<Scene> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    let mut parser = Parser {
        lines,
        pos: 0,
        base_dir,
        texture_roots: texture_roots.to_vec(),
        materials: Vec::new(),
        meshes: BTreeMap::new(),
        skip: skip.clone(),
    };
    parser.run()?;
    let mut scene = parser.finish()?;
    // AC3D/Blender files are Y-up; FG model space is Z-up (X backward, Y right,
    // Z up). Rotate +90 deg around X: (x, y, z) -> (x, -z, y).
    scene.transform(glam::Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2));
    Ok(scene)
}

#[derive(Clone, Debug)]
struct RawSurface {
    material: usize,
    refs: Vec<(u32, f32, f32)>,
    /// `SURF` flag bit 0x10 ("shaded" in AC3D): smooth this surface.
    smooth: bool,
    /// `SURF` flag bit 0x20 ("two sided"): draw both faces.
    two_sided: bool,
}

/// One triangle corner before normals are resolved (see [`smooth_normals`]).
struct Corner {
    /// Index in the AC3D object's vertex pool (shared by adjacent surfaces).
    vertex: u32,
    /// Unnormalised polygon normal (cross-product sum = normal * 2 * area).
    weighted: Vec3,
    smooth: bool,
    cos_crease: f32,
}

#[derive(Default)]
struct MeshBuilder {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
    corners: Vec<Corner>,
}

struct Parser<'a> {
    lines: Vec<String>,
    pos: usize,
    base_dir: &'a Path,
    texture_roots: Vec<PathBuf>,
    materials: Vec<Material>,
    /// (texture path, material index, object name, two-sided) -> geometry
    meshes: BTreeMap<(Option<PathBuf>, usize, String, bool), MeshBuilder>,
    skip: std::collections::HashSet<String>,
}

impl Parser<'_> {
    fn run(&mut self) -> anyhow::Result<()> {
        if self.lines.is_empty() {
            bail!("file AC3D vuoto");
        }
        if !self.lines[0].starts_with("AC3D") {
            bail!("intestazione AC3D mancante: {:?}", self.lines[0]);
        }
        self.pos = 1;

        while self.pos < self.lines.len() {
            let line = self.lines[self.pos].clone();
            let tok = tokens(&line);
            match tok.first().map(String::as_str) {
                Some("MATERIAL") => {
                    self.materials.push(parse_material(&tok)?);
                    self.pos += 1;
                }
                Some("OBJECT") => {
                    self.parse_object(Mat4::IDENTITY)?;
                }
                Some("") => self.pos += 1,
                Some(other) => {
                    log::warn!("AC3D: token inatteso a livello top: {other}");
                    self.pos += 1;
                }
                None => self.pos += 1,
            }
        }
        Ok(())
    }

    /// Parse one OBJECT and its children. On entry `lines[pos]` is `OBJECT ...`.
    fn parse_object(&mut self, parent: Mat4) -> anyhow::Result<()> {
        let header = tokens(&self.lines[self.pos]);
        let kind = header.get(1).cloned().unwrap_or_default();
        self.pos += 1;

        let mut name = String::new();
        let mut texture: Option<PathBuf> = None;
        let mut verts: Vec<Vec3> = Vec::new();
        let mut surfaces: Vec<RawSurface> = Vec::new();
        let mut local = Mat4::IDENTITY;
        let mut kids = 0usize;
        // SimGear's AC3D reader default; `<object> crease <deg>` overrides it.
        let mut crease_angle = 61.0f32;

        while self.pos < self.lines.len() {
            let line = self.lines[self.pos].clone();
            let tok = tokens(&line);
            match tok.first().map(String::as_str) {
                Some("name") => {
                    name = tok.get(1).cloned().unwrap_or_default();
                    self.pos += 1;
                }
                Some("data") => {
                    // "data N" is followed by the <name>.mesh line
                    self.pos += 2;
                }
                Some("texture") => {
                    let t = tok.get(1).cloned().unwrap_or_default();
                    if !t.is_empty() {
                        texture = resolve_texture(self.base_dir, &t, &self.texture_roots);
                        if texture.is_none() {
                            log::debug!("AC3D: texture non trovata: {t}");
                        }
                    }
                    self.pos += 1;
                }
                Some("texrep") => {
                    self.pos += 1;
                }
                Some("numvert") => {
                    let n: usize = tok.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                    self.pos += 1;
                    verts.reserve(n);
                    for _ in 0..n {
                        let l = self
                            .lines
                            .get(self.pos)
                            .ok_or_else(|| anyhow!("AC3D: vertici troncati"))?;
                        verts.push(parse_vec3(l)?);
                        self.pos += 1;
                    }
                }
                Some("numsurf") => {
                    let n: usize = tok.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                    self.pos += 1;
                    for _ in 0..n {
                        surfaces.push(self.parse_surface()?);
                    }
                }
                Some("kids") => {
                    kids = tok.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                    self.pos += 1;
                    break;
                }
                Some("loc") => {
                    let t = parse_vec3(&line)?;
                    local = Mat4::from_translation(t) * local;
                    self.pos += 1;
                }
                Some("scale") => {
                    let s = parse_vec3(&line)?;
                    local = Mat4::from_scale(s) * local;
                    self.pos += 1;
                }
                Some("rot") => {
                    let r = parse_vec3(&line)?;
                    local = Mat4::from_euler(
                        glam::EulerRot::XYZ,
                        r.x.to_radians(),
                        r.y.to_radians(),
                        r.z.to_radians(),
                    ) * local;
                    self.pos += 1;
                }
                Some("crease") => {
                    crease_angle = tok
                        .get(1)
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(crease_angle);
                    self.pos += 1;
                }
                Some("url") | Some("hidden") | Some("locked") | Some("subdiv") => {
                    self.pos += 1;
                }
                Some("OBJECT") | Some("MATERIAL") => break,
                Some(other) => {
                    log::debug!("AC3D: token ignorato in OBJECT: {other}");
                    self.pos += 1;
                }
                None => break,
            }
        }

        // Build this object's geometry with the composed transform.
        let normalized = name.trim_end_matches(".mesh").to_string();
        let skip_this = self
            .skip
            .iter()
            .any(|p| normalized == *p || normalized.starts_with(p.as_str()));
        if !skip_this && !surfaces.is_empty() && !verts.is_empty() {
            let model = parent * local;
            self.add_geometry(&name, texture, &model, &verts, &surfaces, crease_angle);
        }

        // Children are parsed after "kids", with this object's transform as parent.
        for _ in 0..kids {
            if self.pos >= self.lines.len() {
                break;
            }
            if !self.lines[self.pos].starts_with("OBJECT") {
                bail!(
                    "AC3D: atteso OBJECT figlio, trovato {:?}",
                    self.lines[self.pos]
                );
            }
            self.parse_object(parent * local)?;
        }

        let _ = kind;
        Ok(())
    }

    fn parse_surface(&mut self) -> anyhow::Result<RawSurface> {
        // SURF 0x10 (bit 0x10 = shaded/smooth, like SimGear's SurfaceShaded)
        let surf = self
            .lines
            .get(self.pos)
            .ok_or_else(|| anyhow!("AC3D: SURF mancante"))?;
        if !surf.starts_with("SURF") {
            bail!("AC3D: atteso SURF, trovato {surf:?}");
        }
        let flags = tokens(surf)
            .get(1)
            .map(|f| parse_surf_flags(f))
            .unwrap_or(0);
        let smooth = flags & 0x10 != 0;
        let two_sided = flags & 0x20 != 0;
        self.pos += 1;

        let mut material = 0usize;
        if let Some(l) = self.lines.get(self.pos) {
            if let Some(v) = l.strip_prefix("mat ") {
                material = v.trim().parse().unwrap_or(0);
                self.pos += 1;
            }
        }

        let refs_line = self
            .lines
            .get(self.pos)
            .ok_or_else(|| anyhow!("AC3D: refs mancante"))?;
        let count: usize = refs_line
            .strip_prefix("refs ")
            .ok_or_else(|| anyhow!("AC3D: atteso refs, trovato {refs_line:?}"))?
            .trim()
            .parse()
            .unwrap_or(0);
        self.pos += 1;

        let mut refs = Vec::with_capacity(count);
        for _ in 0..count {
            let l = self
                .lines
                .get(self.pos)
                .ok_or_else(|| anyhow!("AC3D: refs troncate"))?;
            let t = tokens(l);
            let idx: u32 = t.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            let u: f32 = t.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            let v: f32 = t.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            refs.push((idx, u, v));
            self.pos += 1;
        }

        Ok(RawSurface {
            material,
            refs,
            smooth,
            two_sided,
        })
    }

    fn add_geometry(
        &mut self,
        name: &str,
        texture: Option<PathBuf>,
        model: &Mat4,
        verts: &[Vec3],
        surfaces: &[RawSurface],
        crease_angle: f32,
    ) {
        let cos_crease = crease_angle.to_radians().cos();
        for surf in surfaces {
            // Surfaces reference a global material list: key the mesh by
            // (texture, material) so each drawable has exactly one material.
            let mat = surf.material.min(self.materials.len().saturating_sub(1));
            let key = (texture.clone(), mat, name.to_string(), surf.two_sided);
            let entry = self.meshes.entry(key).or_default();

            // Transform the polygon corners once, then triangulate with
            // ear clipping: AC3D panels are often concave, and a naive fan
            // produces triangles outside the panel ("spikes").
            let mut world: Vec<Vec3> = Vec::with_capacity(surf.refs.len());
            let mut ok = true;
            for (idx, _, _) in &surf.refs {
                match verts.get(*idx as usize) {
                    Some(p) => world.push(model.transform_point3(*p)),
                    None => {
                        log::warn!("AC3D: indice vertice fuori range in {name}");
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            // One weighted normal per polygon (normal * 2 * area), as
            // SimGear does: all corners of the polygon share it and the
            // smoothing groups accumulate these.
            let origin = world[0];
            let mut weighted = Vec3::ZERO;
            for i in 2..world.len() {
                weighted += (world[i - 1] - origin).cross(world[i] - origin);
            }
            if weighted.length_squared() < 1e-20 {
                continue;
            }
            for tri in triangulate(&world) {
                let (_, u0, v0) = surf.refs[tri[0]];
                let (_, u1, v1) = surf.refs[tri[1]];
                let (_, u2, v2) = surf.refs[tri[2]];
                let (a, b, c) = (world[tri[0]], world[tri[1]], world[tri[2]]);
                let base = entry.positions.len() as u32;
                entry
                    .positions
                    .extend([a.to_array(), b.to_array(), c.to_array()]);
                entry.uvs.extend([[u0, v0], [u1, v1], [u2, v2]]);
                entry
                    .corners
                    .extend([tri[0], tri[1], tri[2]].map(|k| Corner {
                        vertex: surf.refs[k].0,
                        weighted,
                        smooth: surf.smooth,
                        cos_crease,
                    }));
                entry.indices.extend([base, base + 1, base + 2]);
            }
        }
    }

    fn finish(self) -> anyhow::Result<Scene> {
        let mut scene = Scene::new();
        for ((texture, mat_idx, name, two_sided), mut builder) in self.meshes {
            smooth_normals(&mut builder);
            // AC3D textures follow the OpenGL convention (v = 0 at the bottom);
            // wgpu samples with v = 0 at the top. Without this flip the whole
            // livery maps to the wrong part of the atlas (verified on the G91:
            // tiger stripes, flag and serial only line up after the flip).
            for uv in &mut builder.uvs {
                uv[1] = 1.0 - uv[1];
            }
            if builder.indices.is_empty() {
                continue;
            }
            debug_assert_eq!(builder.normals.len(), builder.positions.len());
            let material = self.materials.get(mat_idx).cloned().unwrap_or_default();
            // AC3D `trans` is the only transparency hint inside the file; the
            // XML loader refines this from `<transparency>`/`<effect>`.
            let blend = if material.opacity < 0.999 {
                fg_scene::Blend::Alpha
            } else {
                fg_scene::Blend::Opaque
            };
            scene.push(Mesh {
                name,
                positions: builder.positions,
                normals: builder.normals,
                uvs: builder.uvs,
                indices: builder.indices,
                material,
                texture,
                blend,
                casts_shadow: true,
                wrap: true,
                double_sided: two_sided,
                night_color: Vec::new(),
            });
        }
        scene.bounds = scene_bounds(&scene.meshes);
        Ok(scene)
    }
}

/// Parse an AC3D `SURF` flag word (`0x10`, `0X1A`, or decimal).
fn parse_surf_flags(token: &str) -> u32 {
    let token = token.trim();
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).unwrap_or(0)
    } else {
        token.parse().unwrap_or(0)
    }
}

/// Per-corner normals with SimGear's crease-angle smoothing.
///
/// Corners of smooth (`SURF 0x10`) surfaces that share the same original
/// vertex are grouped when their weighted polygon normals are within the
/// object's crease angle; each group gets the normalised sum. Flat corners
/// keep their own polygon normal. This is the same algorithm as
/// `VertexData::smoothNormals` in SimGear's `ReaderWriterAC3D.cxx`.
fn smooth_normals(builder: &mut MeshBuilder) {
    builder.normals = vec![[0.0, 0.0, 1.0]; builder.positions.len()];
    for (i, corner) in builder.corners.iter().enumerate() {
        if !corner.smooth {
            builder.normals[i] = unit(corner.weighted);
        }
    }

    let mut smooth: Vec<(u32, usize)> = builder
        .corners
        .iter()
        .enumerate()
        .filter(|(_, corner)| corner.smooth)
        .map(|(i, corner)| (corner.vertex, i))
        .collect();
    smooth.sort_unstable_by_key(|(vertex, _)| *vertex);

    let mut start = 0;
    while start < smooth.len() {
        let vertex = smooth[start].0;
        let mut end = start;
        while end < smooth.len() && smooth[end].0 == vertex {
            end += 1;
        }
        let slots: Vec<usize> = smooth[start..end].iter().map(|(_, i)| *i).collect();
        let cos_crease = builder.corners[slots[0]].cos_crease;

        // Transitive grouping of the corners within the crease angle.
        let mut set = vec![usize::MAX; slots.len()];
        let mut sets = 0usize;
        for seed in 0..slots.len() {
            if set[seed] != usize::MAX {
                continue;
            }
            let id = sets;
            sets += 1;
            set[seed] = id;
            let mut stack = vec![seed];
            while let Some(current) = stack.pop() {
                let a = builder.corners[slots[current]].weighted;
                for other in 0..slots.len() {
                    if set[other] != usize::MAX {
                        continue;
                    }
                    let b = builder.corners[slots[other]].weighted;
                    if cos_crease * a.length() * b.length() <= a.dot(b) {
                        set[other] = id;
                        stack.push(other);
                    }
                }
            }
        }

        let mut sums = vec![Vec3::ZERO; sets];
        for (k, slot) in slots.iter().enumerate() {
            sums[set[k]] += builder.corners[*slot].weighted;
        }
        for (k, slot) in slots.iter().enumerate() {
            builder.normals[*slot] = unit(sums[set[k]]);
        }
        start = end;
    }
}

fn unit(v: Vec3) -> [f32; 3] {
    if v.length_squared() > 1e-20 {
        v.normalize().to_array()
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Ear-clipping triangulation of a 3D polygon (returns indices into `points`).
fn triangulate(points: &[Vec3]) -> Vec<[usize; 3]> {
    if points.len() < 3 {
        return Vec::new();
    }
    if points.len() == 3 {
        return vec![[0, 1, 2]];
    }
    let mut n = Vec3::ZERO;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        n.x += (a.y - b.y) * (a.z + b.z);
        n.y += (a.z - b.z) * (a.x + b.x);
        n.z += (a.x - b.x) * (a.y + b.y);
    }
    if n.length_squared() < 1e-20 {
        return fan(points.len());
    }
    let (ax, ay) = if n.x.abs() >= n.y.abs() && n.x.abs() >= n.z.abs() {
        (1, 2)
    } else if n.y.abs() >= n.z.abs() {
        (0, 2)
    } else {
        (0, 1)
    };
    let flat: Vec<f64> = points
        .iter()
        .flat_map(|p| [f64::from(p[ax]), f64::from(p[ay])])
        .collect();
    match earcutr::earcut(&flat, &[], 2) {
        // Earcut emits CCW triangles in the projected plane; depending on the
        // sign of the dominant normal component that can be the opposite
        // winding of the polygon. The shader flips normals for back faces
        // (`front_facing`), so the triangles must keep the polygon's winding.
        Ok(idx) if idx.len() >= 3 => idx
            .chunks_exact(3)
            .map(|c| {
                let cross = (points[c[1]] - points[c[0]]).cross(points[c[2]] - points[c[0]]);
                if cross.dot(n) < 0.0 {
                    [c[0], c[2], c[1]]
                } else {
                    [c[0], c[1], c[2]]
                }
            })
            .collect(),
        _ => fan(points.len()),
    }
}

fn fan(n: usize) -> Vec<[usize; 3]> {
    (1..n.saturating_sub(1)).map(|i| [0, i, i + 1]).collect()
}

fn scene_bounds(meshes: &[Mesh]) -> Aabb {
    let mut b = Aabb::empty();
    for m in meshes {
        b.union(&m.bounds());
    }
    b
}

fn parse_material(tok: &[String]) -> anyhow::Result<Material> {
    let mut m = Material::default();
    if tok.len() < 2 {
        bail!("MATERIAL senza nome");
    }
    m.name = tok[1].clone();

    let mut i = 2;
    while i < tok.len() {
        let key = tok[i].as_str();
        let nums = |from: usize, n: usize| -> Option<Vec<f32>> {
            tok.get(from..from + n)?
                .iter()
                .map(|s| s.parse::<f32>().ok())
                .collect()
        };
        match key {
            "rgb" | "amb" | "emis" | "spec" => {
                if let Some(v) = nums(i + 1, 3) {
                    match key {
                        "rgb" => m.diffuse = [v[0], v[1], v[2]],
                        "amb" => m.ambient = [v[0], v[1], v[2]],
                        "emis" => m.emissive = [v[0], v[1], v[2]],
                        "spec" => m.specular = [v[0], v[1], v[2]],
                        _ => {}
                    }
                    i += 4;
                } else {
                    i += 1;
                }
            }
            "shi" => {
                m.shininess = nums(i + 1, 1).map(|v| v[0]).unwrap_or(m.shininess);
                i += 2;
            }
            "trans" => {
                m.opacity = nums(i + 1, 1).map(|v| 1.0 - v[0]).unwrap_or(m.opacity);
                i += 2;
            }
            _ => i += 1,
        }
    }
    Ok(m)
}

fn parse_vec3(line: &str) -> anyhow::Result<Vec3> {
    let nums: Vec<f32> = line
        .split_whitespace()
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() < 3 {
        bail!("AC3D: attesi 3 numeri in {line:?}");
    }
    Ok(Vec3::new(nums[0], nums[1], nums[2]))
}

fn resolve_texture(base: &Path, name: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    let p = base.join(&name);
    if p.is_file() {
        return Some(p);
    }
    // FG often references a texture in the sibling/aircraft texture dirs.
    for up in ["..", "../..", "../../.."] {
        let p = base.join(up).join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    for root in roots {
        let p = root.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Split a line into tokens, keeping quoted strings together.
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                if quoted {
                    out.push(std::mem::take(&mut cur));
                    quoted = false;
                } else {
                    quoted = true;
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRI: &str = r#"
AC3Db
MATERIAL "red" rgb 1 0 0  amb 0.2 0.2 0.2  emis 0 0 0  spec 0.5 0.5 0.5  shi 64 trans 0
OBJECT world
name "world"
kids 1
OBJECT poly
name "tri"
numvert 3
0 0 0
1 0 0
0 1 0
numsurf 1
SURF 0x10
mat 0
refs 3
0 0 0
1 1 0
2 0 1
kids 0
"#;

    #[test]
    fn parses_one_triangle() {
        let scene = parse(TRI, Path::new(".")).unwrap();
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(scene.triangle_count(), 1);
        assert_eq!(scene.vertex_count(), 3);
        assert!((scene.bounds.min - Vec3::ZERO).length() < 1e-5);
        // after Y-up -> Z-up: (0,1,0) becomes (0,0,1)
        assert!((scene.bounds.max - Vec3::new(1.0, 0.0, 1.0)).length() < 1e-5);
        assert_eq!(scene.meshes[0].material.diffuse, [1.0, 0.0, 0.0]);
    }

    /// Two triangles at 90°, sharing the v0-v1 edge.
    fn roof(crease: f32, smooth_flags: &str) -> Scene {
        let doc = format!(
            r#"
AC3Db
MATERIAL "m" rgb 1 1 1  amb 0.2 0.2 0.2  emis 0 0 0  spec 0.5 0.5 0.5  shi 64 trans 0
OBJECT world
name "world"
kids 1
OBJECT poly
name "roof"
crease {crease}
numvert 4
0 0 0
1 0 0
0 1 0
0 0 -1
numsurf 2
SURF {smooth_flags}
mat 0
refs 3
0 0 0
1 1 0
2 0 1
SURF {smooth_flags}
mat 0
refs 3
0 0 0
1 1 0
3 0 1
kids 0
"#
        );
        parse(&doc, Path::new(".")).unwrap()
    }

    fn normals_at_origin(scene: &Scene) -> Vec<Vec3> {
        let mesh = &scene.meshes[0];
        let mut out = Vec::new();
        for (i, p) in mesh.positions.iter().enumerate() {
            if Vec3::from_array(*p).length() < 1e-5 {
                out.push(Vec3::from_array(mesh.normals[i]));
            }
        }
        out
    }

    #[test]
    fn smooth_flag_averages_normals_within_crease() {
        // 90° dihedral, crease 120 → the shared corner gets one normal.
        let scene = roof(120.0, "0x10");
        let normals = normals_at_origin(&scene);
        assert_eq!(normals.len(), 2);
        assert!(
            normals[0].dot(normals[1]) > 0.999,
            "normali non mediate: {normals:?}"
        );
    }

    #[test]
    fn sharp_edge_stays_flat_below_crease() {
        // Same geometry, crease 30 → the two faces keep their own normals.
        let scene = roof(30.0, "0x10");
        let normals = normals_at_origin(&scene);
        assert_eq!(normals.len(), 2);
        assert!(
            normals[0].dot(normals[1]) < 0.5,
            "bordo netto mediato: {normals:?}"
        );
    }

    #[test]
    fn unshaded_surface_keeps_face_normals() {
        // SURF 0x0 = not shaded: no smoothing even with a huge crease.
        let scene = roof(180.0, "0x0");
        let normals = normals_at_origin(&scene);
        assert_eq!(normals.len(), 2);
        assert!(normals[0].dot(normals[1]) < 0.5);
    }

    #[test]
    fn tokens_keep_quoted_names() {
        let t = tokens(r#"MATERIAL "white with space" rgb 1 1 1"#);
        assert_eq!(t[1], "white with space");
    }
}
