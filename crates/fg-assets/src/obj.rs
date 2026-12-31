//! Wavefront OBJ loader for the `decode_binobj` output (FG scenery tiles).
//!
//! `build/simgear/simgear/io/decode_binobj` converts a BTG tile to OBJ with
//! 0-based indices (`v/vn/vt`), `# usemtl <material>` groups and `# gbs` line.
//! This loader is intentionally small: no MTL, no smoothing groups; terrain
//! colours come from the material name until the real material/texture system
//! lands in F1.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::anyhow;
use fg_scene::Scene;
use glam::Vec3;

use crate::terrain::{self, MaterialGroups};

struct Raw {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<[f32; 2]>,
    materials: MaterialGroups,
    current: String,
}

/// The tile ECEF origin (`# gbs` line), read without parsing the geometry.
/// Needed to pick the FG material region *before* loading the materials.
pub fn origin_of_file(path: &Path) -> Option<[f64; 3]> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines().take(200) {
        if let Some(rest) = line.trim().strip_prefix("# gbs ") {
            let nums: Vec<f64> = rest
                .split_whitespace()
                .take(3)
                .filter_map(|s| s.parse().ok())
                .collect();
            if nums.len() == 3 {
                return Some([nums[0], nums[1], nums[2]]);
            }
        }
    }
    None
}

pub fn parse(text: &str) -> anyhow::Result<Scene> {
    parse_with_materials(text, None)
}

/// Parse and attach FG textures by material name (`materials` may be `None`).
pub fn parse_with_materials(
    text: &str,
    materials: Option<&crate::materials::MaterialLibrary>,
) -> anyhow::Result<Scene> {
    let mut origin: Option<[f64; 3]> = None;
    let mut raw = Raw {
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        materials: BTreeMap::new(),
        current: "default".to_string(),
    };

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# gbs ") {
            let nums: Vec<f64> = rest
                .split_whitespace()
                .take(3)
                .filter_map(|s| s.parse().ok())
                .collect();
            if nums.len() == 3 {
                origin = Some([nums[0], nums[1], nums[2]]);
            }
            continue;
        }
        if let Some(name) = line.strip_prefix("# usemtl ") {
            raw.current = name.trim().to_string();
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let Some(kind) = it.next() else { continue };
        match kind {
            "v" => raw.positions.push(parse_vec3(it)?),
            "vn" => raw.normals.push(parse_vec3(it)?),
            "vt" => raw.uvs.push(parse_vec2(it)?),
            "f" => {
                let refs: Vec<TriRef> = it.map(parse_ref).collect::<anyhow::Result<_>>()?;
                raw.triangulate(&refs, false);
            }
            "ts" => {
                let refs: Vec<TriRef> = it.map(parse_ref).collect::<anyhow::Result<_>>()?;
                for i in 0..refs.len().saturating_sub(2) {
                    let tri = if i % 2 == 0 {
                        [refs[i], refs[i + 1], refs[i + 2]]
                    } else {
                        [refs[i], refs[i + 2], refs[i + 1]]
                    };
                    raw.triangulate(&tri, false);
                }
            }
            "tf" => {
                let refs: Vec<TriRef> = it.map(parse_ref).collect::<anyhow::Result<_>>()?;
                for i in 1..refs.len().saturating_sub(1) {
                    raw.triangulate(&[refs[0], refs[i], refs[i + 1]], false);
                }
            }
            // points are not rendered in F0/F1
            "pt" => {}
            _ => {}
        }
    }

    terrain::scene_from_groups(origin, raw.materials, materials)
        .map_err(|_| anyhow!("OBJ: nessuna geometria"))
}

#[derive(Clone, Copy, Debug)]
struct TriRef {
    vertex: usize,
    normal: Option<usize>,
    uv: Option<usize>,
}

impl Raw {
    fn triangulate(&mut self, refs: &[TriRef], _strip: bool) {
        if refs.len() < 3 {
            return;
        }
        let b = self.materials.entry(self.current.clone()).or_default();
        for tri in refs.windows(3) {
            let Some(p0) = self.positions.get(tri[0].vertex) else {
                continue;
            };
            let Some(p1) = self.positions.get(tri[1].vertex) else {
                continue;
            };
            let Some(p2) = self.positions.get(tri[2].vertex) else {
                continue;
            };
            let face_n = (*p1 - *p0).cross(*p2 - *p0);
            if face_n.length_squared() < 1e-20 {
                continue;
            }
            let face_n = face_n.normalize();
            let base = b.positions.len() as u32;
            for r in tri {
                let p = self.positions.get(r.vertex).copied().unwrap_or(Vec3::ZERO);
                let n = r
                    .normal
                    .and_then(|i| self.normals.get(i))
                    .copied()
                    .unwrap_or(face_n);
                let uv =
                    r.uv.and_then(|i| self.uvs.get(i))
                        .copied()
                        .unwrap_or([0.0, 0.0]);
                b.positions.push(p.to_array());
                b.normals.push(n.normalize().to_array());
                b.uvs.push(uv);
            }
            b.indices.extend([base, base + 1, base + 2]);
        }
    }
}

fn parse_vec3<'a>(mut it: impl Iterator<Item = &'a str>) -> anyhow::Result<Vec3> {
    let x = parse_f32(it.next())?;
    let y = parse_f32(it.next())?;
    let z = parse_f32(it.next())?;
    Ok(Vec3::new(x, y, z))
}

fn parse_vec2<'a>(mut it: impl Iterator<Item = &'a str>) -> anyhow::Result<[f32; 2]> {
    let u = parse_f32(it.next())?;
    let v = parse_f32(it.next())?;
    Ok([u, v])
}

fn parse_f32(s: Option<&str>) -> anyhow::Result<f32> {
    s.ok_or_else(|| anyhow!("OBJ: numero mancante"))?
        .parse()
        .map_err(|_| anyhow!("OBJ: numero non valido: {s:?}"))
}

fn parse_ref(s: &str) -> anyhow::Result<TriRef> {
    let mut parts = s.split('/');
    let vertex = parts
        .next()
        .ok_or_else(|| anyhow!("OBJ: ref vuota"))?
        .parse::<usize>()
        .map_err(|_| anyhow!("OBJ: indice vertice non valido: {s:?}"))?;
    let normal = parts.next().and_then(|v| v.parse::<usize>().ok());
    let uv = parts.next().and_then(|v| v.parse::<usize>().ok());
    Ok(TriRef { vertex, normal, uv })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_TRIS: &str = r#"
# FGFS Scenery
# gbs 0 0 0 10
v 0 0 0
v 1 0 0
v 0 1 0
v 1 1 0
vn 0 0 1
vn 0 0 1
vn 0 0 1
vt 0 0
vt 1 0
vt 0 1
vt 1 1
# usemtl Grass
f 0/0/0 1/1/1 2/2/2
# usemtl Rock
f 1/1/3 3/2/2 2/2/1
"#;

    /// Runway pavement (`pa_*`) is opaque, line features (`lf_*`) are decals,
    /// and the v flip of C65 stays: the runway designators depend on it.
    const RUNWAY: &str = r#"
# FGFS Scenery
# gbs 0 0 0 10
v 0 0 0
v 1 0 0
v 0 1 0
vn 0 0 1
vt 0 0
vt 1 0
vt 0 1
# usemtl pa_aim
f 0/0/0 1/0/1 2/0/2
# usemtl lf_sng_solid_white
f 0/0/1 1/0/1 2/0/2
"#;

    #[test]
    fn pavement_is_opaque_and_line_features_are_decals() {
        let scene = parse(RUNWAY).unwrap();
        let pavement = scene
            .meshes
            .iter()
            .find(|m| m.material.name == "pa_aim")
            .unwrap();
        assert_eq!(pavement.blend, fg_scene::Blend::Opaque);
        // OpenGL (v up) -> wgpu (v down).
        assert_eq!(pavement.uvs, [[0.0, 1.0], [1.0, 1.0], [0.0, 0.0]]);
    }

    #[test]
    fn line_feature_with_texture_uses_the_decal_pipeline() {
        // Texture files are only resolved by path here, no image decoding.
        let dir = std::env::temp_dir().join(format!("fgobj-decal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Materials")).unwrap();
        std::fs::create_dir_all(dir.join("Textures/Runway")).unwrap();
        std::fs::write(dir.join("Textures/Runway/line.png"), b"x").unwrap();
        std::fs::write(
            dir.join("Materials/m.xml"),
            r#"<PropertyList>
<material><name>lf_sng_solid_white</name><texture>Runway/line.png</texture></material>
<material><name>pa_aim</name><texture>Runway/line.png</texture></material>
</PropertyList>"#,
        )
        .unwrap();
        let lib = crate::materials::MaterialLibrary::load(&dir).unwrap();
        let scene = parse_with_materials(RUNWAY, Some(&lib)).unwrap();
        let blend = |name: &str| {
            scene
                .meshes
                .iter()
                .find(|m| m.material.name == name)
                .unwrap()
                .blend
        };
        assert_eq!(blend("lf_sng_solid_white"), fg_scene::Blend::Decal);
        assert_eq!(blend("pa_aim"), fg_scene::Blend::Opaque);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn groups_by_material_and_triangulates() {
        let scene = parse(TWO_TRIS).unwrap();
        assert_eq!(scene.meshes.len(), 2);
        assert_eq!(scene.triangle_count(), 2);
        let grass = scene
            .meshes
            .iter()
            .find(|m| m.material.name == "Grass")
            .unwrap();
        assert_eq!(grass.material.diffuse, [0.30, 0.50, 0.18]);
        assert_eq!(grass.indices.len(), 3);
        let rock = scene
            .meshes
            .iter()
            .find(|m| m.material.name == "Rock")
            .unwrap();
        assert_eq!(rock.material.diffuse, [0.42, 0.40, 0.38]);
    }
}
