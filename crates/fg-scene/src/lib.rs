//! Renderer-independent scene description.
//!
//! This is deliberately small and data-oriented: the renderer builds GPU
//! buffers from `Mesh`, and asset loaders (AC3D now, BTG/STG/XML later) only
//! produce `Scene`. No OSG/wgpu types here, so it can be unit-tested and
//! reused by tools.

use std::path::PathBuf;

use glam::{Mat4, Vec3};

/// Axis-aligned bounding box in local/scene coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for Aabb {
    fn default() -> Self {
        Self::empty()
    }
}

impl Aabb {
    /// An empty box: min > max, so `expand` works from scratch.
    pub fn empty() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x || self.min.y > self.max.y || self.min.z > self.max.z
    }

    pub fn expand_point(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn union(&mut self, other: &Aabb) {
        if other.is_empty() {
            return;
        }
        self.expand_point(other.min);
        self.expand_point(other.max);
    }

    pub fn center(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::ZERO
        } else {
            (self.min + self.max) * 0.5
        }
    }

    pub fn size(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::ZERO
        } else {
            self.max - self.min
        }
    }

    /// Radius of the sphere around the box.
    pub fn radius(&self) -> f32 {
        self.size().length() * 0.5
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub name: String,
    pub diffuse: [f32; 3],
    pub ambient: [f32; 3],
    pub emissive: [f32; 3],
    pub specular: [f32; 3],
    pub shininess: f32,
    pub opacity: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            name: "default".to_string(),
            diffuse: [0.8, 0.8, 0.8],
            ambient: [0.2, 0.2, 0.2],
            emissive: [0.0, 0.0, 0.0],
            specular: [0.0, 0.0, 0.0],
            shininess: 1.0,
            opacity: 1.0,
        }
    }
}

/// A light the aircraft declares (`<light>` in its model XMLs, C78).
///
/// Positions and directions are in **model space** (FG: X aft, Y right, Z up);
/// the renderer transforms them with the draw group's root matrix, so the same
/// data works for scenery lights later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub position: [f32; 3],
    /// rgb in 0..1
    pub color: [f32; 3],
    pub intensity: f32,
    /// Spot direction (model space); ignored for point lights.
    pub direction: [f32; 3],
    /// `<attenuation>`: constant, linear, quadratic (OSG/FG convention).
    pub attenuation: [f32; 3],
    pub spot: bool,
    pub spot_exponent: f32,
    /// World-space radius used to keep the shader finite: 1/(c+l*d+q*d²).
    pub range: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            color: [1.0; 3],
            intensity: 1.0,
            direction: [0.0, 0.0, -1.0],
            attenuation: [1.0, 0.0, 0.0],
            spot: false,
            spot_exponent: 1.0,
            range: 100.0,
        }
    }
}

/// How a mesh is composited (semantics of FG's effects, not their mechanism).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    #[default]
    Opaque,
    /// Ordinary alpha blending (glass, canopies, decals).
    Alpha,
    /// Additive (flames, light volumes, glowing bits).
    Additive,
    /// Coplanar decal (runway markings): alpha blended, drawn with a negative
    /// depth bias so it wins against the surface underneath.
    Decal,
}

/// One drawable chunk with a single material and optional texture.
#[derive(Clone, Debug)]
pub struct Mesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub material: Material,
    /// Resolved on-disk texture path, if the loader found it.
    pub texture: Option<PathBuf>,
    /// Transparency class, decided by the loader from AC3D `trans`, the
    /// `<transparency>` material blocks and the `<effect>` inheritance.
    pub blend: Blend,
    /// `false` for objects listed in `<animation><type>noshadow</type>`.
    pub casts_shadow: bool,
    /// Sampler wrap mode: FG's `<wrapu>/<wrapv>` (decals use clamp).
    pub wrap: bool,
    /// Draw both faces (AC3D `SURF 0x20`); otherwise back faces are culled,
    /// like SimGear's AC3D reader does for single-sided surfaces.
    pub double_sided: bool,
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn center(&self) -> Vec3 {
        self.bounds().center()
    }

    pub fn is_transparent(&self) -> bool {
        self.blend != Blend::Opaque || self.material.opacity < 0.999
    }

    pub fn bounds(&self) -> Aabb {
        let mut b = Aabb::empty();
        for p in &self.positions {
            b.expand_point(Vec3::from_array(*p));
        }
        b
    }
}

/// A scene is just a list of meshes plus a cached bounding box.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub bounds: Aabb,
    /// For scenery tiles: ECEF position of the local origin (`# gbs` in OBJ).
    /// None for aircraft models loaded from AC3D.
    pub origin_ecef: Option<[f64; 3]>,
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, mesh: Mesh) {
        self.bounds.union(&mesh.bounds());
        self.meshes.push(mesh);
    }

    pub fn add_mesh(&mut self, mesh: Mesh) {
        self.push(mesh);
    }

    pub fn recompute_bounds(&mut self) {
        self.bounds = Aabb::empty();
        for mesh in &self.meshes {
            self.bounds.union(&mesh.bounds());
        }
    }

    pub fn vertex_count(&self) -> usize {
        self.meshes.iter().map(|m| m.positions.len()).sum()
    }

    pub fn triangle_count(&self) -> usize {
        self.meshes.iter().map(Mesh::triangle_count).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty()
    }

    /// Append another scene. Keeps the first known ECEF origin.
    pub fn merge(&mut self, other: Scene) {
        if self.origin_ecef.is_none() {
            self.origin_ecef = other.origin_ecef;
        }
        self.bounds.union(&other.bounds);
        self.meshes.extend(other.meshes);
    }

    /// Apply an affine transform to positions and normals, then recompute bounds.
    pub fn transform(&mut self, m: Mat4) {
        let normal_matrix = m.inverse().transpose();
        for mesh in &mut self.meshes {
            for p in &mut mesh.positions {
                *p = m.transform_point3(Vec3::from_array(*p)).to_array();
            }
            for n in &mut mesh.normals {
                let v = normal_matrix.transform_vector3(Vec3::from_array(*n));
                *n = if v.length_squared() > 1e-20 {
                    v.normalize().to_array()
                } else {
                    [0.0, 1.0, 0.0]
                };
            }
        }
        self.recompute_bounds();
    }
}

/// Per-mesh pose for one frame: local transform plus material overrides.
///
/// Produced by the animation evaluator, uploaded to the GPU in the object
/// storage buffer. Defaults are neutral (identity/white/no emission).
#[derive(Clone, Copy, Debug)]
pub struct MeshPose {
    pub model: Mat4,
    /// Multiplier on the albedo (material `<diffuse>` animations).
    pub diffuse: [f32; 3],
    /// Additive emission (material `<emission>` animations, lamps).
    pub emission: [f32; 3],
    /// Multiplier on the ambient term (material `<ambient>` animations).
    pub ambient: [f32; 3],
    /// Multiplier on the specular term (material `<specular>` animations).
    pub specular: [f32; 3],
    /// 0 = invisible, 1 = opaque (material `<transparency>` animations).
    pub alpha: f32,
    /// `textranslate`: offset in unità di texture (u, v).
    pub uv_offset: [f32; 2],
    /// `texrotate`: rotazione delle UV in gradi attorno a `uv_center`.
    pub uv_rotate_deg: f32,
    pub uv_center: [f32; 2],
    /// Depth priority for **coplanar** surfaces (C96).
    ///
    /// A single global bias decides nothing: two layers a few micrometres apart
    /// fight for the pixel and the rounding wins, so the result changes when the
    /// scene is rotated/translated (the instrument-panel "noise"). Here every
    /// mesh carries its own stable rank (load order, i.e. FG's draw order): the
    /// vertex shader offsets z by `layer * eps`, making the order guaranteed.
    ///
    /// Note: absolute f32 coordinates were the real cause of that noise and are
    /// fixed by the floating origin (C97, docs/world-precision.md); this field
    /// is only a tie-break for *exactly* coplanar meshes.
    pub layer: f32,
}

impl Default for MeshPose {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            diffuse: [1.0; 3],
            emission: [0.0; 3],
            ambient: [1.0; 3],
            specular: [1.0; 3],
            alpha: 1.0,
            uv_offset: [0.0; 2],
            uv_rotate_deg: 0.0,
            uv_center: [0.5, 0.5],
            layer: 0.0,
        }
    }
}

impl MeshPose {
    pub fn from_model(model: Mat4) -> Self {
        Self {
            model,
            ..Default::default()
        }
    }

    /// Hidden `select` objects: zero-scale matrix, no fragments.
    pub fn hidden(model: Mat4) -> Self {
        Self {
            model: Mat4::from_scale(Vec3::ZERO) * model,
            ..Default::default()
        }
    }
}

pub mod geo;
pub mod ground;
pub mod props;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_aabb() {
        let b = Aabb::empty();
        assert!(b.is_empty());
        assert_eq!(b.center(), Vec3::ZERO);
    }

    #[test]
    fn bounds_from_mesh() {
        let mesh = Mesh {
            name: "t".into(),
            positions: vec![[0.0, 0.0, 0.0], [1.0, 2.0, 3.0]],
            normals: vec![[0.0, 1.0, 0.0]; 2],
            uvs: vec![[0.0, 0.0]; 2],
            indices: vec![0, 1, 0],
            material: Material::default(),
            texture: None,
            blend: crate::Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
        };
        let b = mesh.bounds();
        assert_eq!(b.min, Vec3::ZERO);
        assert_eq!(b.max, Vec3::new(1.0, 2.0, 3.0));
    }
}
