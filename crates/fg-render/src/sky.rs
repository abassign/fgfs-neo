//! # Mechanism: the sky gradient colours for the current sun elevation
//!
//! `sky_colors` produces the linear-radiance horizon and zenith colours the sky
//! pass blends between, plus the sun intensity factor in `zenith.w` (the scene
//! shader reads the same `w` as "how much direct sun there is", so night drops
//! the ambient/direct light and leaves only lamps and the moon).
//!
//! Contract:
//! - input: the camera's `sun_dir` and `sky_up` (local vertical) plus
//!   `fog_density` (stored in `sky.w`, the sky pass derives visibility haze);
//! - output: `sky` = horizon rgb + fog density; `zenith` = zenith rgb + sun
//!   factor 0..1; at night the colours go to almost black (not a dark sunset),
//!   by day they are the colour set tuned against FG's noon screenshots;
//! - the sun disk, twilight glow and moon are shaded in `shaders/sky.wgsl`,
//!   using the same uniforms (`sun_dir`, `moon_dir`, `moon_phase`, `sky_up`).
//!
//! Verified by: `fg-render` screenshot checks and `fgviewer` ephemeris tests
//! (sun/moon positions); the gradient itself is a look-alike tuned on screen.

use glam::Vec3;

use crate::Camera;

/// Horizon/zenith colours for the current sun elevation (linear radiance).
/// A look-alike model tuned against FG screenshots, not Preetham.
pub(crate) fn sky_colors(camera: &Camera) -> ([f32; 4], [f32; 4]) {
    let up = camera.sky_up.normalize_or(Vec3::Z);
    let el = camera.sun_dir.normalize_or(Vec3::Y).dot(up);
    let t = ((el + 0.12) / 0.27).clamp(0.0, 1.0);
    let lerp = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    // Colours tuned against FG's noon sky with the A/B bench.
    // At the horizon the base is muted (the sky pass adds the warm glow on the
    // sun's side in `sky.wgsl`): a saturated orange everywhere mixed with the
    // blue zenith turned the whole twilight sky pink.
    let mut horizon = lerp([0.20, 0.14, 0.09], [0.13, 0.24, 0.40]);
    let mut zenith = lerp([0.015, 0.035, 0.10], [0.05, 0.12, 0.36]);
    // Night: with the sun well below the horizon the sky is not a darker sunset
    // but almost black, and the direct light is gone — that is what makes the
    // cockpit lamps (C171) and the nav lights the only light there is.
    let night = ((-el - 0.12) / 0.25).clamp(0.0, 1.0);
    let to_night = |c: [f32; 3], n: [f32; 3]| -> [f32; 3] {
        [
            c[0] + (n[0] - c[0]) * night,
            c[1] + (n[1] - c[1]) * night,
            c[2] + (n[2] - c[2]) * night,
        ]
    };
    // Deep night is almost black (C208): the old 0.012..0.045 horizon was a
    // visible navy grey after ACES, independent of the moon.
    horizon = to_night(horizon, [0.0006, 0.0009, 0.0022]);
    zenith = to_night(zenith, [0.0002, 0.0004, 0.0012]);
    // Direct sun: full above the horizon, gone at night (a smooth 0.12..0.02
    // band, so dusk still gets a lit landscape).
    let sun = ((el + 0.02) / 0.14).clamp(0.0, 1.0);
    (
        [horizon[0], horizon[1], horizon[2], camera.fog_density],
        [zenith[0], zenith[1], zenith[2], sun],
    )
}
