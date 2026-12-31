//! # Mechanism: the camera of an aircraft view (`G91-views.xml`, C80/C155)
//!
//! Turns a FlightGear `<view>` into a [`Camera`]: internal views (`lookfrom`)
//! use the declared offset/FOV/near/far; external views without offsets are a
//! chase behind the model centre; mouse-look orbits external views around the
//! aircraft and looks around in internal ones. The pass parameters (`light_dir`,
//! sky, fog, shadows, moon) are copied by `keep_passes`, so a view change never
//! resets the lighting.
//!
//! Contract: `(spec, aircraft_model, model_center, model_radius, up, aspect,
//! look_yaw, look_pitch, zoom)` → camera; the chase distance stays outside the
//! model; external far plane reaches the world (120 km, C179).
//!
//! FG reference: `FGViewer`/`View::recalcLookFrom` (C155 sign traps).

use glam::{Mat4, Vec3};

use fg_render::Camera;

/// Camera della vista dell'aereo (`/sim/view[n]`): gli offset sono espressi in
/// FG come x destra / y su / z indietro e vengono portati nello spazio del
/// modello (X indietro, Y destra, Z su) e poi nel mondo con la matrice radice.
#[allow(clippy::too_many_arguments)]
pub fn aircraft_camera(
    spec: &fg_assets::views::ViewSpec,
    aircraft_model: Mat4,
    model_center: Vec3,
    model_radius: f32,
    up: Vec3,
    aspect: f32,
    look_yaw_deg: f32,
    look_pitch_deg: f32,
    zoom: f32,
) -> Camera {
    // Vista esterna senza offset propri (le 1..6 di FG): è una **chase**
    // rispetto al baricentro del modello (+X = dietro), non all'origine.
    // Vista esterna senza offset propri (le `lookat` del G91): chase rispetto al
    // baricentro, a una distanza che sta **fuori** dal modello (+X = dietro).
    let chase = !spec.internal && spec.offset.iter().all(|v| v.abs() < 1e-6);
    let offset = if chase {
        let d = spec.chase_distance_m.abs().max(model_radius * 1.7).max(6.0);
        model_center + Vec3::new(d, 0.0, model_radius * 0.25 + 1.5)
    } else {
        Vec3::from_array(spec.model_offset())
    };
    let eye = aircraft_model.transform_point3(offset);
    let pitch = spec.pitch_offset_deg.to_radians();
    let heading = spec.heading_offset_deg.to_radians();
    // Forward in **model** axes (X aft, Y right, Z up), from FG's own rotation:
    // `View::recalcLookFrom` builds `fromYawPitchRollDeg(-heading, pitch, roll)`
    // in the simulation frame (x forward, y right, z **down**) and applies it to
    // +x. So a negative `pitch-offset-deg` looks **down** (the G91's cockpit view
    // has -12.6) and a positive `heading-offset-deg` turns **left** — both signs
    // were the wrong way round here, and the cockpit view looked at the sky
    // instead of the panel (C155).
    let mut forward = aircraft_model
        .transform_vector3(Vec3::new(
            -pitch.cos() * heading.cos(),
            -pitch.cos() * heading.sin(),
            pitch.sin(),
        ))
        .normalize();
    if !forward.is_finite() || forward.length_squared() < 1e-6 {
        forward = (aircraft_model.transform_point3(Vec3::new(-100.0, 0.0, 0.0)) - eye).normalize();
    }
    // Mouse-look (tasto destro) sopra la vista: imbardata attorno all'asse
    // verticale locale, poi beccheggio attorno all'asse destro.
    if look_yaw_deg.abs() > 1e-3 || look_pitch_deg.abs() > 1e-3 {
        let rot_y = Mat4::from_axis_angle(up, look_yaw_deg.to_radians());
        let right = forward.cross(up).normalize();
        let rot_p = Mat4::from_axis_angle(right, look_pitch_deg.to_radians());
        forward = (rot_p * rot_y).transform_vector3(forward).normalize();
    }
    let (target, eye, near, far) = if spec.internal {
        (
            eye + forward * 100.0,
            eye,
            spec.near_m.max(0.01),
            spec.far_m.max(1000.0),
        )
    } else {
        // Vista esterna: si guarda l'aereo (baricentro + target offset) e il
        // trascinamento del mouse **orbita attorno all'aereo**, non ruota lo
        // sguardo: prima il `look_*` veniva applicato a `forward`, che per una
        // vista esterna è inutile (la camera è `look_at(eye, target)`), quindi
        // trascinare non faceva assolutamente niente (C176).
        let mut center = model_center;
        center += Vec3::from_array(spec.model_target_offset());
        let target = aircraft_model.transform_point3(center);
        let mut eye = eye;
        if look_yaw_deg.abs() > 1e-3 || look_pitch_deg.abs() > 1e-3 {
            let arm = eye - target;
            let rot_y = Mat4::from_axis_angle(up, look_yaw_deg.to_radians());
            // L'asse destro dell'orbita: perpendicolare ad `up` e all'arm.
            let right = arm.cross(up).normalize_or(Vec3::X);
            let rot_p = Mat4::from_axis_angle(right, -look_pitch_deg.to_radians());
            eye = target + (rot_p * rot_y).transform_vector3(arm);
        }
        let dist = (target - eye).length().max(0.5);
        // Reach the world (120 km), not 100× camera-aircraft (C179).
        (
            target,
            eye,
            (dist * 0.01).max(0.05),
            spec.far_m.max(120_000.0).max(dist * 100.0),
        )
    };
    // zoom = fov della vista diviso il fattore della rotellina (clamp 3°..120°)
    if std::env::var_os("FG_LOG_CAMERA").is_some() {
        log::info!(
            "camera vista {}: chase={chase} eye={:?} target={:?} aereo={:?} dist={:.1} fov={:.0}°",
            spec.number,
            eye,
            target,
            aircraft_model.transform_point3(Vec3::ZERO),
            (target - eye).length(),
            spec.fov_deg
        );
    }
    let fov = (spec.fov_deg / zoom.max(0.01)).clamp(3.0, 120.0);
    let mut camera = Camera::look_dir(eye, forward, up, fov, aspect, near, far);
    camera.sky_up = up;
    if !spec.internal {
        // per le esterne il bersaglio è l'aereo, non l'infinito davanti
        camera = Camera::look_at_fov(eye, target, up, fov, aspect, near, far);
        camera.sky_up = up;
    }
    camera
}

/// Control-socket verbs `views enabled <csv>` and `view <number>`: the View
/// tab selects the subset for `V` and previews a view on the live renderer.
pub(crate) fn api_command(
    verb: &str,
    parts: &mut std::str::SplitWhitespace<'_>,
    scene: &mut Option<crate::window::WindowScene>,
    enabled: &mut Vec<i32>,
    zoom: &mut f32,
    yaw: &mut f32,
    pitch: &mut f32,
) -> String {
    if verb == "views" {
        let Some(command) = parts.next() else {
            return "error: use views enabled <n,n,…> | views reload".into();
        };
        if command == "reload" {
            // Re-read `/sim/view[n]` after the launcher edited a view's config
            // (FOV/offsets/pitch): the camera of the active view follows.
            let Some(scene) = scene.as_mut() else {
                return "error: no model".into();
            };
            let mut views = fg_assets::views::parse(&scene.props);
            if scene.ufo.is_some() && scene.has_aircraft {
                fg_assets::views::append_ufo_views(&mut views);
            }
            let current = scene.view.as_ref().map(|v| v.number);
            scene.views = views;
            if let Some(number) = current
                && let Some(spec) = scene.views.iter().find(|v| v.number == number).cloned()
            {
                fg_assets::views::apply(&spec, &mut scene.props);
                *zoom = 1.0;
                *yaw = 0.0;
                *pitch = 0.0;
                log::info!(
                    "vista {} «{}» ricaricata: fov={:.1}° offset={:?}",
                    spec.number,
                    spec.name,
                    spec.fov_deg,
                    spec.offset
                );
                scene.view = Some(spec);
            }
            return "ok".into();
        }
        if command != "enabled" {
            return "error: use views enabled <n,n,…> | views reload".into();
        }
        let list = parts.next().unwrap_or("-");
        *enabled = if list == "-" || list.is_empty() {
            Vec::new()
        } else {
            list.split(',')
                .filter_map(|s| s.trim().parse::<i32>().ok())
                .collect()
        };
        log::info!("viste abilitate: {enabled:?}");
        return "ok".into();
    }
    let number = parts.next().and_then(|s| s.parse::<i32>().ok());
    let Some(number) = number else {
        return "error: use view <number>".into();
    };
    let Some(scene) = scene.as_mut() else {
        return "error: no model".into();
    };
    let Some(spec) = scene.views.iter().find(|v| v.number == number).cloned() else {
        return format!("error: vista {number} inesistente");
    };
    fg_assets::views::apply(&spec, &mut scene.props);
    *zoom = 1.0;
    *yaw = 0.0;
    *pitch = 0.0;
    log::info!(
        "vista {} «{}» (anteprima dalla tab View): internal={} fov={:.0}°",
        spec.number,
        spec.name,
        spec.internal,
        spec.fov_deg
    );
    scene.view = Some(spec);
    "ok".into()
}

/// Next/previous view among the enabled subset (the View tab saves it).
/// Returns `(index, total, spec)` in the enabled list; `None` when empty.
pub fn next_enabled(
    views: &[fg_assets::views::ViewSpec],
    enabled: &[i32],
    current: Option<i32>,
    direction: i32,
) -> Option<(usize, usize, fg_assets::views::ViewSpec)> {
    let list: Vec<&fg_assets::views::ViewSpec> = views
        .iter()
        .filter(|v| enabled.contains(&v.number))
        .collect();
    if list.is_empty() {
        return None;
    }
    let pos = current.and_then(|n| list.iter().position(|v| v.number == n));
    let index = match pos {
        Some(i) => (i as i32 + direction).rem_euclid(list.len() as i32) as usize,
        None if direction > 0 => 0,
        None => list.len() - 1,
    };
    Some((index, list.len(), list[index].clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_assets::views::ViewSpec;

    fn spec(n: i32) -> ViewSpec {
        ViewSpec {
            number: n,
            ..Default::default()
        }
    }

    #[test]
    fn next_enabled_skips_disabled_and_wraps_both_ways() {
        let views = vec![spec(0), spec(1), spec(2), spec(7)];
        let enabled = vec![0, 2, 7];
        let (i, n, v) = next_enabled(&views, &enabled, Some(0), 1).unwrap();
        assert_eq!((i, n, v.number), (1, 3, 2));
        let (_, _, v) = next_enabled(&views, &enabled, Some(2), 1).unwrap();
        assert_eq!(v.number, 7);
        let (_, _, v) = next_enabled(&views, &enabled, Some(0), -1).unwrap();
        assert_eq!(v.number, 7);
        // A disabled current view starts at the first/last enabled one.
        let (_, _, v) = next_enabled(&views, &enabled, Some(1), 1).unwrap();
        assert_eq!(v.number, 0);
        assert!(next_enabled(&views, &[], Some(0), 1).is_none());
    }
}
