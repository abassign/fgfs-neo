//! Terrain height under a point (a vertical ray through the scene).
//!
//! Used by the aircraft **grounding** check: if the lowest point of the model
//! is not at the terrain height below it, the aircraft is sunk or floating - a
//! defect that shows up as "the aircraft cut in half" by the runway. In FG the
//! same data comes from SimGear's ground cache (`FGInterface::get_agl_ft`);
//! here the triangles are already in memory.
//!
//! Watch the frame: the scene is **ECEF** (tile `# gbs` origin), so Z is not the
//! local height. All heights here are measured in a [`LocalFrame`]
//! (east/north/up) built on the aircraft: without it, a Z comparison is off by
//! metres over a kilometre.
//!
//! Geometry only: no renderer, no wgpu (`fg-scene` rules).

use glam::Vec3;

use crate::Scene;

/// Local ENU basis used to measure heights: `up` is the local vertical.
#[derive(Clone, Copy, Debug)]
pub struct LocalFrame {
    pub origin: Vec3,
    pub east: Vec3,
    pub north: Vec3,
    pub up: Vec3,
}

impl LocalFrame {
    /// Frame with Z = up (already vertical scenes, tests).
    pub fn identity(origin: Vec3) -> Self {
        Self {
            origin,
            east: Vec3::X,
            north: Vec3::Y,
            up: Vec3::Z,
        }
    }

    /// Local vertical frame from the aircraft's geodetic position.
    pub fn from_geod(origin: Vec3, lat_deg: f64, lon_deg: f64) -> Self {
        let (east, north, up) = crate::geo::enu_basis(lat_deg, lon_deg);
        Self {
            origin,
            east: Vec3::from_array(east.map(|v| v as f32)),
            north: Vec3::from_array(north.map(|v| v as f32)),
            up: Vec3::from_array(up.map(|v| v as f32)),
        }
    }

    /// From scene coordinates to (east, north, up) relative to `origin`.
    pub fn to_local(&self, p: Vec3) -> Vec3 {
        let d = p - self.origin;
        Vec3::new(d.dot(self.east), d.dot(self.north), d.dot(self.up))
    }
}

/// Height of the **highest** surface covering `(x, y)` (local east/north
/// coordinates); `None` if no triangle contains the point.
///
/// `None` must be treated as "no data", never as zero: at LOWI the terrain is at
/// ~583 m, not at 0.
pub fn ground_height(scene: &Scene, frame: &LocalFrame, x: f32, y: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for mesh in &scene.meshes {
        for tri in mesh.indices.chunks_exact(3) {
            let pts = [
                frame.to_local(Vec3::from_array(mesh.positions[tri[0] as usize])),
                frame.to_local(Vec3::from_array(mesh.positions[tri[1] as usize])),
                frame.to_local(Vec3::from_array(mesh.positions[tri[2] as usize])),
            ];
            if let Some(z) = triangle_height(pts[0], pts[1], pts[2], x, y) {
                best = Some(best.map_or(z, |old: f32| old.max(z)));
            }
        }
    }
    best
}

/// Height of the highest surface **within `radius` metres** of `(x, y)`.
///
/// This is the right measure for grounding: the lowest point of the model (a
/// wheel) is a single point and the terrain there can be a pavement edge with a
/// step a few centimetres away (at LOWI the apron is ~2.5 m above the adjacent
/// grass). Both the triangles covering `(x, y)` and their vertices within
/// `radius` count, so a wheel on a triangle edge does not fall into a hole.
pub fn ground_height_near(
    scene: &Scene,
    frame: &LocalFrame,
    x: f32,
    y: f32,
    radius: f32,
) -> Option<f32> {
    let r2 = radius * radius;
    let mut best: Option<f32> = None;
    for mesh in &scene.meshes {
        for tri in mesh.indices.chunks_exact(3) {
            let pts = [
                frame.to_local(Vec3::from_array(mesh.positions[tri[0] as usize])),
                frame.to_local(Vec3::from_array(mesh.positions[tri[1] as usize])),
                frame.to_local(Vec3::from_array(mesh.positions[tri[2] as usize])),
            ];
            let (minx, maxx) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                (lo.min(p.x), hi.max(p.x))
            });
            let (miny, maxy) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                (lo.min(p.y), hi.max(p.y))
            });
            if x < minx - radius || x > maxx + radius || y < miny - radius || y > maxy + radius {
                continue;
            }
            let mut hit = triangle_height(pts[0], pts[1], pts[2], x, y);
            for p in pts {
                if (p.x - x) * (p.x - x) + (p.y - y) * (p.y - y) <= r2 {
                    hit = Some(hit.map_or(p.z, |z: f32| z.max(p.z)));
                }
            }
            if let Some(z) = hit {
                best = Some(best.map_or(z, |old: f32| old.max(z)));
            }
        }
    }
    best
}

/// Height of triangle `abc` at `(x, y)` if it contains the point (edges
/// included: a ray on an edge must find the triangle, not fall through).
fn triangle_height(a: Vec3, b: Vec3, c: Vec3, x: f32, y: f32) -> Option<f32> {
    // 2D barycentric: the determinant sign gives which side of the edge.
    let det = (b.y - c.y) * (a.x - c.x) + (c.x - b.x) * (a.y - c.y);
    if det.abs() < 1e-9 {
        return None; // triangle seen edge-on in plan view
    }
    let u = ((b.y - c.y) * (x - c.x) + (c.x - b.x) * (y - c.y)) / det;
    let v = ((c.y - a.y) * (x - c.x) + (a.x - c.x) * (y - c.y)) / det;
    let w = 1.0 - u - v;
    let eps = 1e-4;
    if u < -eps || v < -eps || w < -eps {
        return None;
    }
    Some(u * a.z + v * b.z + w * c.z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Blend, Material, Mesh};

    fn tri(name: &str, positions: Vec<[f32; 3]>) -> Mesh {
        let n = positions.len();
        Mesh {
            name: name.into(),
            positions,
            normals: vec![[0.0, 0.0, 1.0]; n],
            uvs: vec![[0.0, 0.0]; n],
            indices: (0..n as u32).collect(),
            material: Material::default(),
            texture: None,
            blend: Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
        }
    }

    fn scene_with(positions: Vec<[f32; 3]>) -> Scene {
        let mut scene = Scene::new();
        scene.push(tri("terrain", positions));
        scene
    }

    fn frame() -> LocalFrame {
        LocalFrame::identity(Vec3::ZERO)
    }

    #[test]
    fn flat_triangle_has_its_own_height() {
        let scene = scene_with(vec![[0.0, 0.0, 5.0], [10.0, 0.0, 5.0], [0.0, 10.0, 5.0]]);
        assert_eq!(ground_height(&scene, &frame(), 1.0, 1.0), Some(5.0));
    }

    #[test]
    fn slope_is_interpolated() {
        // z = x: halfway across the triangle the height is 5
        let scene = scene_with(vec![[0.0, 0.0, 0.0], [10.0, 0.0, 10.0], [0.0, 10.0, 0.0]]);
        let z = ground_height(&scene, &frame(), 5.0, 0.0).unwrap();
        assert!((z - 5.0).abs() < 1e-4, "z={z}");
        let z = ground_height(&scene, &frame(), 0.0, 5.0).unwrap();
        assert!(z.abs() < 1e-4, "z={z}");
    }

    #[test]
    fn outside_is_none() {
        let scene = scene_with(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        assert_eq!(ground_height(&scene, &frame(), 5.0, 5.0), None);
    }

    #[test]
    fn near_sees_the_pavement_edge() {
        // grass at 580.6 under the aircraft and pavement at 583.1 one metre
        // away: "grounded" means the pavement, not the exact grass point.
        let mut scene = scene_with(vec![
            [-50.0, -50.0, 580.6],
            [50.0, -50.0, 580.6],
            [50.0, 50.0, 580.6],
            [-50.0, 50.0, 580.6],
        ]);
        scene.push(tri(
            "pavement",
            vec![[1.0, 0.0, 583.1], [12.0, 0.0, 583.1], [1.0, 12.0, 583.1]],
        ));
        let f = frame();
        assert_eq!(ground_height(&scene, &f, 0.0, 0.0), Some(580.6));
        assert_eq!(ground_height_near(&scene, &f, 0.0, 0.0, 2.0), Some(583.1));
        assert_eq!(ground_height_near(&scene, &f, 0.0, 0.0, 0.5), Some(580.6));
    }

    #[test]
    fn local_frame_projects_onto_the_local_vertical() {
        // 1 km north and 100 m up: scene Z is not the height, the frame is.
        let f = LocalFrame {
            origin: Vec3::ZERO,
            east: Vec3::X,
            north: Vec3::new(0.0, 0.0, 1.0),
            up: Vec3::new(0.0, -1.0, 0.0),
        };
        let p = f.to_local(Vec3::new(3.0, -100.0, 1000.0));
        assert!((p.x - 3.0).abs() < 1e-4);
        assert!((p.y - 1000.0).abs() < 1e-4);
        assert!((p.z - 100.0).abs() < 1e-4);
    }
}
