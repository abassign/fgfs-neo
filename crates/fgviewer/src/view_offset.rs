//! # Mechanism: runtime viewpoint pan (FG's `current-view/*-offset-m`)
//!
//! FG's `/sim/current-view/{x,y,z}-offset-m` moves the **eye** in camera space
//! (x right, y up, z back) while the direction stays; `adjust` is the property,
//! `base` the offset the active view already declares — FG keeps the declared
//! offset inside the property, so only the difference is a pan and a view swap
//! does not double it (C122).
//!
//! Contract: returns a camera shifted by the difference, same orientation and
//! passes; zero difference returns the camera unchanged.

use glam::Vec3;

use fg_render::Camera;

/// Runtime viewpoint offsets, FG style (C122): `/sim/current-view/{x,y,z}-offset-m`
/// moves the **eye** in camera space (x right, y up, z back) and the direction
/// stays, so the subject slides in the frame — the mouse turns, these move.
///
/// `adjust` is the property, `base` the offset the view already declares: FG
/// keeps the declared offset *inside* the property (`View` ties it to
/// `getAdjust*Offset_m`, which starts at the view's own value), so only the
/// difference is a pan and a view swap does not double the offset.
pub fn apply_view_offset(camera: &Camera, adjust: [f32; 3], base: [f32; 3]) -> Camera {
    let pan = Vec3::new(
        adjust[0] - base[0],
        adjust[1] - base[1],
        adjust[2] - base[2],
    );
    if pan.length_squared() <= 0.0 {
        return *camera;
    }
    let offset = camera.right * pan.x + camera.up * pan.y - camera.forward * pan.z;
    panned(camera, offset)
}

/// Same camera with the eye translated: the direction is kept, so the subject
/// slides in the frame instead of the view rotating (that is what the mouse
/// look does).
fn panned(camera: &Camera, offset: Vec3) -> Camera {
    if offset.length_squared() <= 0.0 {
        return *camera;
    }
    let mut moved = Camera::look_dir(
        camera.eye + offset,
        camera.forward,
        camera.up,
        camera.fov_deg,
        camera.aspect,
        camera.near,
        camera.far,
    );
    keep_passes(camera, &mut moved);
    moved
}

/// The pass parameters of a camera (`light_dir`, sky, fog, shadows) are decided
/// once: moving the eye must not reset them.
pub(crate) fn keep_passes(from: &Camera, to: &mut Camera) {
    to.light_dir = from.light_dir;
    to.sun_dir = from.sun_dir;
    to.moon_dir = from.moon_dir;
    to.moon_illumination = from.moon_illumination;
    to.moon_phase = from.moon_phase;
    to.sky_up = from.sky_up;
    to.fog_density = from.fog_density;
    to.night_light = from.night_light;
    to.sky_visible = from.sky_visible;
    to.shadows = from.shadows;
}
