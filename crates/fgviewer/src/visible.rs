//! Which meshes cover the view: `FG_DUMP_VISIBLE=1` (diagnostic).
//!
//! FG reference: none. It exists because a defect report can say *"a solid grey
//! plane invades the cabin"* and no amount of reading the aircraft data names
//! the mesh: the trigger can be live only (an FDM property, a Nasim script, an
//! animation). This prints, once per interval, the meshes whose projected
//! bounding box covers most of the frame — name, transparency class, triangles
//! and world-space size — so the report comes back with the *object* in it.
//!
//! Contract
//! --------
//! * input: the draw groups and the camera of the frame being rendered.
//! * output: one line per mesh, largest screen coverage first, capped at
//!   [`TOP`] entries; nothing is drawn differently and no state changes.
//! * invariant: coverage comes from the mesh's *rest-pose* bounds (`local_bounds`,
//!   the value the GPU culls with), so an animated matrix that blows a mesh up is
//!   **not** visible here — that case is caught by the loader's own
//!   "mesh fuori scala" warnings, not by this dump.
//!
//! Supported: any number of groups; off-screen and behind-the-camera meshes are
//! dropped.
//! Not supported: per-triangle coverage (a huge but hollow mesh would rank as if
//! it were solid), and transparency (the per-frame alpha lives in the object
//! buffer, not here).

use fg_render::{Camera, DrawGroup};
use glam::{Mat4, Vec3};

/// How many meshes to print.
pub const TOP: usize = 12;

/// True when the diagnostic is enabled (`FG_DUMP_VISIBLE=1`).
pub fn enabled() -> bool {
    std::env::var_os("FG_DUMP_VISIBLE").is_some()
}

/// [`dump`], throttled to one line set every [`INTERVAL`] so a windowed run can
/// be reproduced without drowning the log.
pub fn dump_if_due(groups: &[DrawGroup<'_>], camera: &Camera) {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    const INTERVAL: Duration = Duration::from_secs(2);
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    if !enabled() {
        return;
    }
    let last = LAST.get_or_init(|| Mutex::new(None));
    let Ok(mut last) = last.lock() else { return };
    if last.is_some_and(|t| t.elapsed() < INTERVAL) {
        return;
    }
    *last = Some(Instant::now());
    dump(groups, camera);
}

/// Print the meshes covering the most of the frame, largest first.
pub fn dump(groups: &[DrawGroup<'_>], camera: &Camera) {
    let mut rows: Vec<(f32, String)> = Vec::new();
    for group in groups {
        for mesh in &group.scene.meshes {
            let Some((cover, lo, hi)) = coverage(
                &group.model,
                mesh.local_bounds.min,
                mesh.local_bounds.max,
                camera,
            ) else {
                continue;
            };
            if cover < 0.005 {
                continue;
            }
            let size = (hi - lo).abs();
            rows.push((
                cover,
                format!(
                    "{:5.1}% «{}» {:?} {} tri, {:.2}x{:.2}x{:.2} m",
                    cover * 100.0,
                    mesh.name,
                    mesh.blend,
                    mesh.triangles,
                    size.x,
                    size.y,
                    size.z
                ),
            ));
        }
    }
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    log::info!(
        "visibile: {} mesh nel fotogramma, prime {}",
        rows.len(),
        TOP.min(rows.len())
    );
    for (_, line) in rows.iter().take(TOP) {
        log::info!("visibile: {line}");
    }
}

/// Screen coverage of a world-space box (0..1 of the frame) and its world size.
fn coverage(model: &Mat4, min: Vec3, max: Vec3, camera: &Camera) -> Option<(f32, Vec3, Vec3)> {
    if min.x > max.x {
        return None; // empty AABB
    }
    let (lo, hi) = (model.transform_point3(min), model.transform_point3(max));
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for corner in 0..8u8 {
        let p = Vec3::new(
            if corner & 1 == 0 { min.x } else { max.x },
            if corner & 2 == 0 { min.y } else { max.y },
            if corner & 4 == 0 { min.z } else { max.z },
        );
        let clip = camera.view_proj * (*model * p.extend(1.0));
        if clip.w <= 1e-4 {
            return None; // straddles the eye: not a plane on screen
        }
        let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, 0.0);
        x0 = x0.min(ndc.x);
        y0 = y0.min(ndc.y);
        x1 = x1.max(ndc.x);
        y1 = y1.max(ndc.y);
    }
    let (cx0, cx1) = (x0.max(-1.0), x1.min(1.0));
    let (cy0, cy1) = (y0.max(-1.0), y1.min(1.0));
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    let cover = (cx1 - cx0) * (cy1 - cy0) / 4.0;
    Some((cover, lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> Camera {
        Camera::look_at(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.0, 0.05, 1000.0)
    }

    #[test]
    fn a_plane_in_front_covers_the_view() {
        let (cover, _, _) = coverage(
            &Mat4::IDENTITY,
            Vec3::new(-1.0, -1.0, -2.0),
            Vec3::new(1.0, 1.0, -2.0),
            &camera(),
        )
        .expect("in front");
        assert!(cover > 0.9, "cover {cover}");
    }

    #[test]
    fn a_plane_behind_the_eye_is_dropped() {
        assert!(
            coverage(
                &Mat4::IDENTITY,
                Vec3::new(-1.0, -1.0, 1.0),
                Vec3::new(1.0, 1.0, 2.0),
                &camera()
            )
            .is_none()
        );
    }

    #[test]
    fn a_small_plane_off_to_the_side_is_small() {
        let (cover, _, _) = coverage(
            &Mat4::IDENTITY,
            Vec3::new(-1.0, -0.1, -4.0),
            Vec3::new(-0.8, 0.1, -4.0),
            &camera(),
        )
        .expect("in view");
        assert!(cover < 0.05, "cover {cover}");
    }

    #[test]
    fn the_world_size_is_the_matrix_scaled_box() {
        let scaled = Mat4::from_scale(Vec3::splat(3.0));
        let (_, lo, hi) = coverage(
            &scaled,
            Vec3::new(-1.0, -1.0, -2.0),
            Vec3::new(1.0, 1.0, -2.0),
            &camera(),
        )
        .expect("in front");
        assert!(((hi - lo).abs() - Vec3::new(6.0, 6.0, 0.0)).length() < 1e-4);
    }
}
