//! # Mechanism: the directional light from FlightGear's ephemeris
//!
//! The sun direction is what FG publishes under `/ephemeris/sun/local`; when
//! no FlightGear writes it, the ephemeris port (`ephemeris.rs`) computes it
//! from `/sim/time/gmt` and the aircraft position. The shader wants the
//! direction the light travels, so the returned vector is `-to_sun`.
//!
//! Contract: `(props, lat, lon)` -> scene-frame direction *from* the sun, or
//! `None` when neither the property nor the ephemeris gives a sun position.

use fg_props::Tree;
use fg_scene::props::PropMap;
use fg_scene::props::get_number;
use glam::Vec3;

pub fn sun_light_dir(props: &PropMap, lat_deg: f64, lon_deg: f64) -> Option<Vec3> {
    let mut x = get_number(props, "/ephemeris/sun/local/x", f64::NAN);
    let mut y = get_number(props, "/ephemeris/sun/local/y", f64::NAN);
    let mut z = get_number(props, "/ephemeris/sun/local/z", f64::NAN);
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        // Nobody wrote the ephemeris (no FlightGear attached): FG's own
        // `/sim/time/gmt` is enough to know where the sun is (ephemeris.rs).
        let gmt = props
            .get("/sim/time/gmt")
            .and_then(|v| v.as_text().map(str::to_owned))
            .unwrap_or_default();
        let v = crate::ephemeris::sun_local(&gmt, lat_deg, lon_deg)?;
        [x, y, z] = v;
    }
    let (e, n, u) = fg_scene::geo::enu_basis(lat_deg, lon_deg);
    let vec = |b: [f64; 3], k: f64| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) * k as f32;
    let to_sun = vec(n, x) + vec(e, y) + vec(u, z);
    let to_sun = to_sun.normalize_or(Vec3::Y);
    Some(-to_sun)
}

/// Negative component of the sun when nobody wrote the ephemeris: the viewer's
/// own tree carries `/sim/time/gmt` (a `--prop` from the launcher) while the FDM
/// snapshot does not, so the live light is computed from `Scene::props`.
pub fn light_from_tree(props: &Tree, lat_deg: f64, lon_deg: f64) -> Option<Vec3> {
    let mut x = props.get_number("/ephemeris/sun/local/x", f64::NAN);
    let mut y = props.get_number("/ephemeris/sun/local/y", f64::NAN);
    let mut z = props.get_number("/ephemeris/sun/local/z", f64::NAN);
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        // No FlightGear attached: the sun comes from FG's own `/sim/time/gmt`
        // (crate::ephemeris), so a night flight needs only that property.
        let gmt = match props.get("/sim/time/gmt") {
            Some(fg_props::PropValue::String(text)) => text.to_string(),
            Some(other) => other.as_f64().to_string(),
            None => String::new(),
        };
        let v = crate::ephemeris::sun_local(&gmt, lat_deg, lon_deg)?;
        [x, y, z] = v;
    }
    let (e, n, u) = fg_scene::geo::enu_basis(lat_deg, lon_deg);
    let vec = |b: [f64; 3], k: f64| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) * k as f32;
    let to_sun = (vec(n, x) + vec(e, y) + vec(u, z)).normalize_or(Vec3::Y);
    Some(-to_sun)
}

/// The moon in scene coordinates: `(direction towards it, illuminated
/// fraction 0..1, phase 0..1)`.
///
/// FG's own `/ephemeris/moon/local/*` wins when present (a live FG session);
/// otherwise the moon comes from `ephemeris::moon` on `/sim/time/gmt` and the
/// geodetic position — the same source that gives the sun at night.
pub fn moon_from_tree(props: &Tree, lat_deg: f64, lon_deg: f64) -> Option<(Vec3, f32, f32)> {
    let mut x = props.get_number("/ephemeris/moon/local/x", f64::NAN);
    let mut y = props.get_number("/ephemeris/moon/local/y", f64::NAN);
    let mut z = props.get_number("/ephemeris/moon/local/z", f64::NAN);
    let gmt = props
        .get_text("/sim/time/gmt")
        .map(|t| t.to_string())
        .unwrap_or_default();
    let computed = crate::ephemeris::moon(&gmt, lat_deg, lon_deg);
    let (illum, phase) = match computed {
        Some(m) if !x.is_finite() || !y.is_finite() || !z.is_finite() => {
            [x, y, z] = m.local;
            (m.illumination, m.phase)
        }
        Some(m) => (m.illumination, m.phase),
        None => {
            let p = props.get_number("/ephemeris/moon/phase", f64::NAN);
            if !x.is_finite() || !y.is_finite() || !z.is_finite() || !p.is_finite() {
                return None;
            }
            ((1.0 - (2.0 * std::f64::consts::PI * p).cos()) * 0.5, p)
        }
    };
    let (e, n, u) = fg_scene::geo::enu_basis(lat_deg, lon_deg);
    let vec = |b: [f64; 3], k: f64| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) * k as f32;
    let to_moon = (vec(n, x) + vec(e, y) + vec(u, z)).normalize_or(Vec3::Y);
    Some((to_moon, illum as f32, phase as f32))
}

/// Copy the moon state into a camera (sky pass + night light).
pub fn apply_moon(camera: &mut fg_render::Camera, props: &Tree, lat_deg: f64, lon_deg: f64) {
    if let Some((dir, illum, phase)) = moon_from_tree(props, lat_deg, lon_deg) {
        camera.moon_dir = dir;
        camera.moon_illumination = illum;
        camera.moon_phase = phase;
    }
}

/// Publish FG's ephemeris properties when no FlightGear is attached:
/// `/ephemeris/sun/local/{x,y,z}`, `/ephemeris/moon/local/{x,y,z}` and
/// `/ephemeris/moon/phase` (signed difference in ecliptic longitude, radians,
/// as SimGear's `MoonPos::getPhase`). Aircraft lights read `moon/phase` in
/// their `<dim-factor>` (the G91's `canopy-ambient-gray-moon`).
pub fn publish_ephemeris(props: &mut Tree, lat_deg: f64, lon_deg: f64) {
    let gmt = props
        .get_text("/sim/time/gmt")
        .map(|t| t.to_string())
        .unwrap_or_default();
    let Some(sun) = crate::ephemeris::sun_local(&gmt, lat_deg, lon_deg) else {
        return;
    };
    let Some(moon) = crate::ephemeris::moon(&gmt, lat_deg, lon_deg) else {
        return;
    };
    let set = |props: &mut Tree, path: &str, v: f64| {
        props.set(path, fg_props::PropValue::Float(v));
    };
    for (i, axis) in ["x", "y", "z"].iter().enumerate() {
        set(props, &format!("/ephemeris/sun/local/{axis}"), sun[i]);
        set(
            props,
            &format!("/ephemeris/moon/local/{axis}"),
            moon.local[i],
        );
    }
    // 0 = new, 0.5 = full → signed ecliptic-longitude difference in radians.
    let p = std::f64::consts::TAU * moon.phase;
    let phase = if p > std::f64::consts::PI {
        p - std::f64::consts::TAU
    } else {
        p
    };
    set(props, "/ephemeris/moon/phase", phase);
    set(
        props,
        "/ephemeris/moon/phase-angle",
        (std::f64::consts::PI - phase).rem_euclid(std::f64::consts::TAU),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moon_comes_from_gmt_when_ephemeris_is_absent() {
        let mut tree = Tree::new();
        tree.set(
            "/sim/time/gmt",
            fg_props::PropValue::String("2026-06-29T23:00:00".into()),
        );
        let (dir, illum, phase) = moon_from_tree(&tree, 47.25, 11.33).expect("moon");
        eprintln!("moon dir={dir:?} illum={illum} phase={phase}");
        assert!(illum > 0.95);
        let up = fg_scene::geo::enu_basis(47.25, 11.33).2;
        let up = Vec3::new(up[0] as f32, up[1] as f32, up[2] as f32);
        assert!(dir.dot(up) > 0.1, "moon above horizon: {:?}", dir.dot(up));
    }
}
