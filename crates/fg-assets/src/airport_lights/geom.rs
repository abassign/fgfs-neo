//! Geometry primitives for the 3D airport light fixtures (C232).

use fg_scene::geo::enu_basis;
use fg_scene::{Blend, Material, Mesh};
use glam::Vec3;

use super::EMISSIVE_GAIN;

#[derive(Default)]
pub(super) struct Buf {
    pub(super) positions: Vec<[f32; 3]>,
    pub(super) normals: Vec<[f32; 3]>,
    pub(super) uvs: Vec<[f32; 2]>,
    pub(super) indices: Vec<u32>,
}

impl Buf {
    pub(super) fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    fn push_vertex(&mut self, p: Vec3, n: Vec3) -> u32 {
        let i = self.positions.len() as u32;
        self.positions.push(p.to_array());
        self.normals.push(n.normalize_or(Vec3::Y).to_array());
        self.uvs.push([0.0, 0.0]);
        i
    }

    pub(super) fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, n: Vec3) {
        let i = self.push_vertex(a, n);
        self.push_vertex(b, n);
        self.push_vertex(c, n);
        self.push_vertex(d, n);
        self.indices
            .extend_from_slice(&[i, i + 1, i + 2, i, i + 2, i + 3]);
    }

    pub(super) fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3) {
        let n = (b - a).cross(c - a);
        let i = self.push_vertex(a, n);
        self.push_vertex(b, n);
        self.push_vertex(c, n);
        self.indices.extend_from_slice(&[i, i + 1, i + 2]);
    }

    /// Axis-aligned (to the fixture frame) box: `c` centre, `ax/ay/az` the
    /// local right/up/forward axes, `half` the half extents along them.
    pub(super) fn box_axes(&mut self, c: Vec3, ax: Vec3, ay: Vec3, az: Vec3, half: Vec3) {
        let (x, y, z) = (ax * half.x, ay * half.y, az * half.z);
        let p = |sx: f32, sy: f32, sz: f32| c + x * sx + y * sy + z * sz;
        // +ax / -ax
        self.quad(
            p(1.0, -1.0, 1.0),
            p(1.0, -1.0, -1.0),
            p(1.0, 1.0, -1.0),
            p(1.0, 1.0, 1.0),
            ax,
        );
        self.quad(
            p(-1.0, -1.0, -1.0),
            p(-1.0, -1.0, 1.0),
            p(-1.0, 1.0, 1.0),
            p(-1.0, 1.0, -1.0),
            -ax,
        );
        // +ay / -ay
        self.quad(
            p(-1.0, 1.0, 1.0),
            p(1.0, 1.0, 1.0),
            p(1.0, 1.0, -1.0),
            p(-1.0, 1.0, -1.0),
            ay,
        );
        self.quad(
            p(-1.0, -1.0, -1.0),
            p(1.0, -1.0, -1.0),
            p(1.0, -1.0, 1.0),
            p(-1.0, -1.0, 1.0),
            -ay,
        );
        // +az / -az
        self.quad(
            p(-1.0, -1.0, 1.0),
            p(1.0, -1.0, 1.0),
            p(1.0, 1.0, 1.0),
            p(-1.0, 1.0, 1.0),
            az,
        );
        self.quad(
            p(1.0, -1.0, -1.0),
            p(-1.0, -1.0, -1.0),
            p(-1.0, 1.0, -1.0),
            p(1.0, 1.0, -1.0),
            -az,
        );
    }

    pub(super) fn cylinder(
        &mut self,
        base: Vec3,
        f: Frame,
        radius: f32,
        height: f32,
        sides: usize,
    ) {
        let (ax, ay, az) = (f.right, f.up, f.fwd);
        let sides = sides.max(3);
        let ring = |k: usize, h: f32| {
            let a = std::f32::consts::TAU * k as f32 / sides as f32;
            base + ax * (a.cos() * radius) + az * (a.sin() * radius) + ay * h
        };
        for k in 0..sides {
            let (a0, a1) = (ring(k, 0.0), ring(k + 1, 0.0));
            let (b0, b1) = (ring(k, height), ring(k + 1, height));
            let mid = (a0 + a1) * 0.5 - base - ay * 0.0;
            let n = mid - ay * mid.dot(ay);
            self.quad(a0, a1, b1, b0, n);
            // top cap fan (base is the axis centre at `height`)
            let top = base + ay * height;
            self.tri(top, b0, b1);
        }
    }

    /// Low-poly 3D sphere (6 x 4 quads = 48 triangles): the glow shell of a
    /// lamp. A round shell reads as a lamp at high resolution, unlike a
    /// single-pixel point sprite.
    pub(super) fn sphere(&mut self, center: Vec3, radius: f32) {
        const SEG: usize = 6;
        const RINGS: usize = 4;
        let point = |ring: usize, seg: usize| -> Vec3 {
            let theta = std::f32::consts::PI * (-0.5 + ring as f32 / RINGS as f32);
            let phi = std::f32::consts::TAU * seg as f32 / SEG as f32;
            center
                + Vec3::new(
                    theta.cos() * phi.cos() * radius,
                    theta.sin() * radius,
                    theta.cos() * phi.sin() * radius,
                )
        };
        for ring in 0..RINGS {
            for seg in 0..SEG {
                let a = point(ring, seg);
                let b = point(ring, seg + 1);
                let c = point(ring + 1, seg + 1);
                let d = point(ring + 1, seg);
                self.tri(a, b, c);
                self.tri(a, c, d);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub(super) right: Vec3,
    pub(super) up: Vec3,
    pub(super) fwd: Vec3,
}

pub(super) fn frame_at(lat: f64, lon: f64, heading_deg: f64) -> Frame {
    let (e, n, u) = enu_basis(lat, lon);
    let east = Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32);
    let north = Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32);
    let up = Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32).normalize();
    let h = (heading_deg as f32).to_radians();
    let fwd = (north * h.cos() + east * h.sin()).normalize_or(north);
    let right = fwd.cross(up).normalize_or(east);
    Frame { right, up, fwd }
}

pub(super) fn additive_material(rgb: [f32; 3]) -> Material {
    Material {
        name: "airport_lights_glow".into(),
        // Black diffuse: the additive pass adds only the pose emission, so by
        // day (emission 0) the glow shell contributes exactly nothing.
        diffuse: [0.0; 3],
        ambient: [0.0; 3],
        emissive: rgb.map(|v| v * EMISSIVE_GAIN),
        specular: [0.0; 3],
        shininess: 1.0,
        opacity: 1.0,
    }
}

pub(super) fn scene_mesh(buf: Buf, name: &str, material: Material, blend: Blend) -> Mesh {
    Mesh {
        name: name.to_string(),
        positions: buf.positions,
        normals: buf.normals,
        uvs: buf.uvs,
        indices: buf.indices,
        material,
        texture: None,
        night_color: Vec::new(),
        blend,
        casts_shadow: false,
        wrap: true,
        double_sided: true,
    }
}
