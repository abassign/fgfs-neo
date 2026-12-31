//! Mouse picking for `<pick>` animations (C102).
//!
//! FG attaches a pick callback to the *objects* named by the animation
//! (`simgear/scene/model/SGPickAnimation.cxx`); a mouse hit runs the `<binding>`s
//! of the matching `<action>`. Here the same happens with a CPU ray:
//!
//! 1. the pixel becomes a ray through the camera;
//! 2. the ray is brought into each candidate mesh's local space (inverse of
//!    `aircraft_model * pose`), so the vertices are used untransformed;
//! 3. AABB first, then Möller-Trumbore on the triangles; the nearest hit wins.
//!
//! Only the objects referenced by `<pick>` are tested (136 in the G91), so a
//! click costs a scan over a handful of small meshes.

use fg_assets::live::{KnobScope, PickScope};
use fg_render::Camera;
use fg_scene::{MeshPose, Scene};
use glam::{Mat4, Vec3};

/// Ray through a pixel, in the same space the GPU rendered (shifted scene).
///
/// It is unprojected from `view_proj` on purpose: building it from
/// `forward`/`right`/`up` + fov silently disagrees with what was drawn when
/// `up` is not exactly perpendicular to `forward` (a cockpit view pitched 35°
/// down is ~3° off - a miss on a 16 mm switch 0.8 m away).
pub fn ray(camera: &Camera, width: u32, height: u32, x: f32, y: f32) -> (Vec3, Vec3) {
    let ndc_x = 2.0 * (x / width as f32) - 1.0;
    let ndc_y = 1.0 - 2.0 * (y / height as f32);
    let inv = camera.view_proj.inverse();
    let near = inv.project_point3(Vec3::new(ndc_x, ndc_y, 0.0));
    let far = inv.project_point3(Vec3::new(ndc_x, ndc_y, 1.0));
    let mut dir = (far - near).normalize_or(camera.forward);
    if dir.dot(camera.forward) < 0.0 {
        dir = -dir; // depth range reversed (DirectX convention)
    }
    (camera.eye, dir)
}

/// One clickable object: which mesh, and which `<pick>` declared it.
/// What an object does when the mouse is on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// `<pick>`: click, index into `LiveModel::picks()`.
    Pick(usize),
    /// `<knob>`/`<slider>`: drag or wheel, index into `LiveModel::knobs()`.
    Knob(usize),
}

#[derive(Clone, Debug)]
pub struct Target {
    pub mesh: usize,
    pub name: String,
    pub handle: Handle,
}

/// All the clickable objects of the loaded model.
#[derive(Clone, Debug, Default)]
pub struct Picker {
    pub targets: Vec<Target>,
}

impl Picker {
    /// Resolve the object names of every `<pick>` to mesh indices.
    ///
    /// Matching is by exact name (the animation ops do the same) **within the
    /// meshes the pick's file covers**: FG's callback is attached to the node
    /// group of the animation, so it only sees its own subtree. A pick whose
    /// objects are not in the model (a variant that is not loaded) contributes
    /// nothing.
    pub fn build(scene: &Scene, picks: &[PickScope], knobs: &[KnobScope]) -> Self {
        let mut targets = Vec::new();
        let mut add = |scope_first: usize, first_end: usize, names: &[String], handle: Handle| {
            let end = first_end.min(scene.meshes.len());
            for name in names {
                let want = normalize(name);
                for (mesh, m) in scene.meshes.iter().enumerate().take(end).skip(scope_first) {
                    if normalize(&m.name) == want {
                        targets.push(Target {
                            mesh,
                            name: m.name.clone(),
                            handle,
                        });
                    }
                }
            }
        };
        for (i, scope) in picks.iter().enumerate() {
            add(scope.first, scope.end, &scope.pick.objects, Handle::Pick(i));
        }
        // Knobs come first so that, on an object carrying both, the more
        // specialised control wins (FG orders by node path depth; we cannot
        // recover that across two lists).
        for (i, scope) in knobs.iter().enumerate() {
            add(scope.first, scope.end, &scope.knob.objects, Handle::Knob(i));
        }
        Self { targets }
    }

    /// Every handle that can fire on the mesh of `target`, deepest first.
    ///
    /// FG walks the node path from the leaf up and the **first** callback that
    /// accepts the button wins (FGMouseInput::ActivePickCallbacks::init). We
    /// approximate the graph depth with the load order: the animations collected
    /// while loading a container come before those of its children, so the list
    /// is walked backwards (deepest/most specialised first).
    pub fn handles_on(&self, target: usize) -> Vec<Handle> {
        let mesh = self.targets[target].mesh;
        let mut out: Vec<Handle> = Vec::new();
        for t in self.targets.iter().rev() {
            if t.mesh == mesh && !out.contains(&t.handle) {
                out.push(t.handle);
            }
        }
        out
    }

    /// Nearest pickable mesh hit by the ray (`origin`, `dir` in scene space).
    ///
    /// `dir` need not be normalised; the returned index is into `targets`.
    #[allow(clippy::too_many_arguments)]
    pub fn hit(
        &self,
        scene: &Scene,
        poses: &[MeshPose],
        visible: &[bool],
        root: Mat4,
        origin: Vec3,
        dir: Vec3,
    ) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        // Several picks can name the same object (the switch's own file plus a
        // container): the triangles are tested once per mesh, not per pick.
        let mut tested = vec![false; scene.meshes.len()];
        for (i, t) in self.targets.iter().enumerate() {
            if tested[t.mesh] {
                continue;
            }
            tested[t.mesh] = true;
            let mesh = &scene.meshes[t.mesh];
            if !visible.get(t.mesh).copied().unwrap_or(true) {
                continue;
            }
            let m = root * poses.get(t.mesh).map(|p| p.model).unwrap_or(Mat4::IDENTITY);
            let inv = m.inverse();
            let o = inv.transform_point3(origin);
            let d = inv.transform_vector3(dir);
            if d.length_squared() < 1e-12 {
                continue;
            }
            // Cheap rejection first: the local AABB.
            let aabb_hit = ray_hits_aabb(o, d, mesh.bounds().min, mesh.bounds().max);
            if log::log_enabled!(log::Level::Trace) {
                log::trace!(
                    "pick «{}»: aabb {:?}..{:?} o={:?} d={:?} aabb_hit={aabb_hit}",
                    mesh.name,
                    mesh.bounds().min,
                    mesh.bounds().max,
                    o,
                    d
                );
            }
            if !aabb_hit {
                continue;
            }
            let mesh_hit = ray_mesh(o, d, &mesh.positions, &mesh.indices);
            if log::log_enabled!(log::Level::Trace) {
                log::trace!(
                    "pick «{}»: mesh_hit={mesh_hit:?} tri={}",
                    mesh.name,
                    mesh.indices.len() / 3
                );
            }
            if let Some(t_hit) = mesh_hit {
                // `t` is a multiple of the ray parameter: same scale for every
                // mesh (the local direction is not normalised), so it compares.
                if best.map(|(bt, _)| t_hit < bt).unwrap_or(true) {
                    best = Some((t_hit, i));
                }
            }
        }
        best.map(|(_, i)| i)
    }
}

fn normalize(name: &str) -> String {
    // Animation object names are compared case-insensitively and without the
    // AC3D " (Meshed)" suffix differences introduced by re-export.
    name.trim().to_ascii_lowercase()
}

/// Slab test.
fn ray_hits_aabb(o: Vec3, d: Vec3, min: Vec3, max: Vec3) -> bool {
    let inv = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
    let t0 = (min - o) * inv;
    let t1 = (max - o) * inv;
    let tmin = t0.min(t1).max_element();
    let tmax = t0.max(t1).min_element();
    tmax >= tmin.max(0.0)
}

/// Möller-Trumbore over the indexed triangle list; returns the ray parameter.
fn ray_mesh(o: Vec3, d: Vec3, positions: &[[f32; 3]], indices: &[u32]) -> Option<f32> {
    let mut best: Option<f32> = None;
    for tri in indices.chunks_exact(3) {
        let a = Vec3::from_array(positions[tri[0] as usize]);
        let b = Vec3::from_array(positions[tri[1] as usize]);
        let c = Vec3::from_array(positions[tri[2] as usize]);
        let e1 = b - a;
        let e2 = c - a;
        let p = d.cross(e2);
        let det = e1.dot(p);
        if det.abs() < 1e-12 {
            continue;
        }
        let inv_det = 1.0 / det;
        let tv = o - a;
        let u = tv.dot(p) * inv_det;
        if !(-1e-6..=1.0 + 1e-6).contains(&u) {
            continue;
        }
        let q = tv.cross(e1);
        let v = d.dot(q) * inv_det;
        if v < -1e-6 || u + v > 1.0 + 1e-6 {
            continue;
        }
        let t = e2.dot(q) * inv_det;
        if t > 0.0 && best.map(|bt| t < bt).unwrap_or(true) {
            best = Some(t);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_scene::{Blend, Material};

    fn scope(objects: &[&str]) -> PickScope {
        PickScope {
            first: 0,
            end: usize::MAX,
            pick: fg_assets::anim::Pick {
                objects: objects.iter().map(|s| (*s).to_string()).collect(),
                visible: true,
                condition: None,
                actions: Vec::new(),
                release: Vec::new(),
                hover: Vec::new(),
                cursor: None,
            },
        }
    }

    fn quad() -> Scene {
        // A 2x2 panel on the z = 0 plane, two triangles.
        let mut scene = Scene::new();
        scene.push(fg_scene::Mesh {
            name: "sw (Meshed)".into(),
            positions: vec![
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [1.0, 1.0, 0.0],
                [-1.0, 1.0, 0.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Material::default(),
            texture: None,
            blend: Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
            night_color: Vec::new(),
        });
        scene
    }

    #[test]
    fn ray_through_the_panel_hits() {
        let scene = quad();
        let picker = Picker::build(&scene, &[scope(&["sw (Meshed)"])], &[]);
        assert_eq!(picker.targets.len(), 1);
        let poses = vec![MeshPose::default()];
        let hit = picker.hit(
            &scene,
            &poses,
            &[true],
            Mat4::IDENTITY,
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::new(0.0, 0.0, -1.0),
        );
        assert_eq!(hit, Some(0));
    }

    #[test]
    fn ray_outside_or_behind_misses() {
        let scene = quad();
        let picker = Picker::build(&scene, &[scope(&["sw (Meshed)"])], &[]);
        let poses = vec![MeshPose::default()];
        // Outside the panel
        assert_eq!(
            picker.hit(
                &scene,
                &poses,
                &[true],
                Mat4::IDENTITY,
                Vec3::new(5.0, 0.0, 5.0),
                Vec3::new(0.0, 0.0, -1.0)
            ),
            None
        );
        // Pointing away
        assert_eq!(
            picker.hit(
                &scene,
                &poses,
                &[true],
                Mat4::IDENTITY,
                Vec3::new(0.0, 0.0, 5.0),
                Vec3::new(0.0, 0.0, 1.0)
            ),
            None
        );
        // Hidden mesh is not pickable
        assert_eq!(
            picker.hit(
                &scene,
                &poses,
                &[false],
                Mat4::IDENTITY,
                Vec3::new(0.0, 0.0, 5.0),
                Vec3::new(0.0, 0.0, -1.0)
            ),
            None
        );
    }

    #[test]
    fn a_pick_only_sees_its_own_subtree() {
        // Two files, each with an object of the same name (the G91 has three
        // `sw_south`): the pick of the first file must not grab the second.
        let mut scene = quad();
        let mut second = scene.meshes[0].clone();
        second.name = "sw (Meshed)".into();
        second.positions.iter_mut().for_each(|p| p[0] += 10.0);
        scene.push(second);

        let mut first_file = scope(&["sw (Meshed)"]);
        first_file.first = 0;
        first_file.end = 1;
        let mut second_file = scope(&["sw (Meshed)"]);
        second_file.first = 1;
        second_file.end = 2;
        let picker = Picker::build(&scene, &[first_file, second_file], &[]);
        assert_eq!(picker.targets.len(), 2);
        assert_eq!(picker.targets[0].handle, Handle::Pick(0));
        assert_eq!(picker.targets[1].handle, Handle::Pick(1));
        assert_eq!(picker.targets[0].mesh, 0);
        assert_eq!(picker.targets[1].mesh, 1);
    }

    #[test]
    fn every_pick_on_the_same_object_is_a_candidate() {
        // FG fires the first callback of the node path that accepts the button;
        // the list has to contain all of them, deepest first (load order is
        // reversed because containers are collected before their children).
        let scene = quad();
        let picker = Picker::build(
            &scene,
            &[scope(&["sw (Meshed)"]), scope(&["sw (Meshed)"])],
            &[],
        );
        assert_eq!(picker.handles_on(0), vec![Handle::Pick(1), Handle::Pick(0)]);
    }

    #[test]
    fn the_object_is_found_through_the_root_matrix() {
        let scene = quad();
        let picker = Picker::build(&scene, &[scope(&["sw (Meshed)"])], &[]);
        // The aircraft sits 10 m away: the panel is at x = 10, still facing +z.
        let root = Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(
            picker.hit(
                &scene,
                &[MeshPose::default()],
                &[true],
                root,
                Vec3::new(10.0, 0.0, 5.0),
                Vec3::new(0.0, 0.0, -1.0)
            ),
            Some(0)
        );
        // ... and the same ray misses when it is not aimed at the panel.
        assert_eq!(
            picker.hit(
                &scene,
                &[MeshPose::default()],
                &[true],
                root,
                Vec3::new(0.0, 0.0, 5.0),
                Vec3::new(0.0, 0.0, -1.0)
            ),
            None
        );
    }
}

#[cfg(test)]
mod ray_tests {
    use super::*;

    /// A flat quad in the z = 0 plane, 4 cm across: the shape of a cockpit plate
    /// (and of the knob faces the report could not grab).
    fn quad() -> (Vec<[f32; 3]>, Vec<u32>) {
        (
            vec![
                [-0.02, -0.02, 0.0],
                [0.02, -0.02, 0.0],
                [0.02, 0.02, 0.0],
                [-0.02, 0.02, 0.0],
            ],
            vec![0, 1, 2, 0, 2, 3],
        )
    }

    #[test]
    fn a_ray_through_the_centre_hits_a_flat_plate() {
        let (pos, idx) = quad();
        assert!(ray_hits_aabb(
            Vec3::new(0.0, 0.0, 0.5),
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(-0.02, -0.02, 0.0),
            Vec3::new(0.02, 0.02, 0.0),
        ));
        let t = ray_mesh(
            Vec3::new(0.0, 0.0, 0.5),
            Vec3::new(0.0, 0.0, -1.0),
            &pos,
            &idx,
        );
        assert!(t.is_some(), "centre ray misses the plate: {t:?}");
    }

    #[test]
    fn an_axis_parallel_ray_still_hits_the_zero_thickness_aabb() {
        // The slab test divides by d = 0: it must not reject a flat plate.
        assert!(ray_hits_aabb(
            Vec3::new(0.0, 0.0, 0.5),
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(-0.02, -0.02, 0.0),
            Vec3::new(0.02, 0.02, 0.0),
        ));
    }

    #[test]
    fn a_ray_beside_the_plate_misses_it() {
        let (pos, idx) = quad();
        assert!(
            ray_mesh(
                Vec3::new(0.5, 0.0, 0.5),
                Vec3::new(0.0, 0.0, -1.0),
                &pos,
                &idx
            )
            .is_none()
        );
    }
}
