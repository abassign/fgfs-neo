//! # Mechanism: airport light 3D objects in the viewer (C232)
//!
//! Glue between the navigation database (`fg-navdata` airports and their
//! runway/PAPI rows), the 3D fixture generator (`fg-assets::airport_lights`)
//! and the renderer: builds the lights around the reference point, uploads
//! them, and computes the per-frame poses (day/night gating, PAPI red/white
//! from the viewer position, REIL flash).
//!
//! Contract:
//! - input: the navdata store (may still be loading: bounded wait), the
//!   scenery frame origin and terrain `Ground`, the reference geodetic point,
//!   the renderer;
//! - output: `None` when no airport is within range or there is no data;
//!   otherwise the uploaded scene plus its metadata;
//! - day/night uses the same `smoothstep(-0.25, 0.05, sun_el)` as
//!   `shaders/scene.wgsl`, so the lights switch on exactly when the shader's
//!   `(1 - daylight)` term rises;
//! - not supported yet: following the aircraft to a different airport while
//!   the window is open (the set is built around the start position).
//!
//! Verified by `fg_assets::airport_lights::tests::*` and the LOWI night
//! screenshot in `scripts/airport-lights-check.sh`.

use std::sync::Arc;
use std::time::Duration;

use fg_assets::airport_lights::{
    AirportLights, AngleRule, DEFAULT_DISTANCE_REDUCTION, LightAngles, LightModels,
    build_with_models,
};
use fg_assets::navdata::Store;
use fg_render::{Camera, GpuScene, Renderer};
use fg_scene::Scene;

/// Airports further than this from the reference point are not lit.
pub const RANGE_NM: f64 = 10.0;
/// In the live window the light set is rebuilt when the reference point has
/// moved this far from the centre it was built around.
pub const REBUILD_NM: f64 = 4.0;
/// Launcher/debug switches: 0 turns every airport light off; brightness
/// multiplies the emission (default 1).
pub const ENABLED_PATH: &str = "/sim/rendering/airport-lights/enabled";
pub const BRIGHTNESS_PATH: &str = "/sim/rendering/airport-lights/brightness";
/// Tower/PCL state: keep the lights on by day too (default true, C239).
pub const ALWAYS_ON_PATH: &str = "/sim/rendering/airport-lights/always-on";
/// Selected 5-state beam intensity multiplier (C236).
pub const INTENSITY_PATH: &str = "/sim/rendering/airport-lights/intensity";
/// Distance reduction coefficient per km (quadratic falloff), C236.
pub const DISTANCE_PATH: &str = "/sim/rendering/airport-lights/distance-reduction";
/// Prefix of the user-editable angle table (C236).
pub const ANGLES_PREFIX: &str = "/sim/rendering/airport-lights/angles";

/// Read the angle table from the live tree, falling back to the defaults.
pub fn angles_from_tree(props: &fg_props::Tree) -> LightAngles {
    let d = LightAngles::default();
    let rule = |class: &str, def: AngleRule| AngleRule {
        beam_deg: props
            .get_number(
                &format!("{ANGLES_PREFIX}/{class}/beam-deg"),
                f64::from(def.beam_deg),
            )
            .clamp(1.0, 90.0) as f32,
        azimuth_deg: props
            .get_number(
                &format!("{ANGLES_PREFIX}/{class}/azimuth-deg"),
                f64::from(def.azimuth_deg),
            )
            .clamp(1.0, 180.0) as f32,
        floor: props
            .get_number(
                &format!("{ANGLES_PREFIX}/{class}/floor"),
                f64::from(def.floor),
            )
            .clamp(0.0, 1.0) as f32,
    };
    LightAngles {
        runway: rule("runway", d.runway),
        approach: rule("approach", d.approach),
        papi: rule("papi", d.papi),
        reil: rule("reil", d.reil),
        wig_wag: rule("wigwag", d.wig_wag),
        helipad: rule("helipad", d.helipad),
    }
}

/// Distance reduction coefficient from the live tree.
pub fn distance_reduction_from_tree(props: &fg_props::Tree) -> f32 {
    props
        .get_number(DISTANCE_PATH, f64::from(DEFAULT_DISTANCE_REDUCTION))
        .clamp(0.0, 5.0) as f32
}

pub struct AirportLightsView {
    pub meta: AirportLights,
    pub gpu: GpuScene,
}

/// Minimum angular diameter (radians) of a 3D glow shell on screen: about
/// 2.4 px at the given viewport height and vertical FOV. The LOD scale in
/// `AirportLights::poses_with_lod` grows the spheres up to this size, so a
/// lamp is never a single sub-pixel dot on a 1440p/4K monitor.
pub fn min_light_angle(height: u32, fov_deg: f32) -> f32 {
    let pprad = height as f32 / (2.0 * (fov_deg.to_radians() * 0.5).tan().max(0.01));
    (2.4 / pprad.max(1.0)).clamp(0.0004, 0.004)
}

/// Night factor 0..1 from the camera's sun elevation, the shader's formula.
pub fn night_factor(camera: &Camera) -> f32 {
    let up = camera.sky_up.normalize_or(glam::Vec3::Y);
    let sun_el = camera.sun_dir.normalize_or(glam::Vec3::Y).dot(up);
    let t = ((sun_el + 0.25) / 0.30).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// Light gate from the frame camera and the live property tree.
///
/// 0 by day unless the visibility is below 5 km (FlightGear's
/// `GroundLightManager` turns runway lights on with low visibility too),
/// multiplied by the airport-lights brightness property. The panel can switch
/// everything off with `/sim/rendering/airport-lights/enabled=0`.
pub fn light_gate(camera: &Camera, props: &fg_props::Tree) -> f32 {
    if !props.get_bool(ENABLED_PATH, true) {
        return 0.0;
    }
    let brightness = props.get_number(BRIGHTNESS_PATH, 1.0).clamp(0.0, 4.0) as f32;
    if brightness <= 0.0 {
        return 0.0;
    }
    let intensity = props.get_number(INTENSITY_PATH, 1.0).clamp(0.0, 8.0) as f32;
    // Tower/PCL state: busy airports leave runway/PAPI/approach lights on by
    // day too. With the switch off they still turn on at night or when
    // visibility drops below 5 km (FG GroundLightManager).
    let always_on = props.get_bool(ALWAYS_ON_PATH, true);
    let night = night_factor(camera);
    let on = if always_on || crate::weather::visibility_from_tree(props) < 5000.0 {
        1.0
    } else {
        night
    };
    on * brightness * intensity
}

/// Rebuild the airport light set when the aircraft has left the previous
/// centre (`REBUILD_NM`), so flying to another airport lights it up.
/// Signature of the model assignments published by the launcher: when it
/// changes, the airport light set is rebuilt to load the new files.
pub fn models_signature(props: &fg_props::Tree) -> String {
    let prefix = "/sim/rendering/airport-lights/models";
    let n = props
        .get_number(&format!("{prefix}/count"), 0.0)
        .clamp(0.0, 200.0) as usize;
    let mut sig = format!("{n}");
    for i in 0..n {
        let field = |key: &str| {
            props
                .get_text(&format!("{prefix}/{i}/{key}"))
                .map(|s| s.to_string())
                .unwrap_or_default()
        };
        sig.push('|');
        sig.push_str(&field("light"));
        sig.push(':');
        sig.push_str(&field("file"));
        sig.push(':');
        sig.push_str(&field("use-type"));
    }
    sig
}

pub fn refresh_around(
    scene: &mut crate::window::WindowScene,
    renderer: &Renderer,
    at: Option<(f64, f64)>,
) {
    let Some((lat, lon)) = at else {
        return;
    };
    let sig = models_signature(&scene.props);
    let models_changed = scene.airport_models_sig.as_deref() != Some(sig.as_str());
    if !models_changed
        && let Some((rlat, rlon)) = scene.airport_lights_ref
        && fg_assets::navdata::distance_nm(rlat, rlon, lat, lon) < REBUILD_NM
    {
        return;
    }
    let (Some(origin), Some(ground)) = (scene.origin_ecef, scene.ground.as_ref()) else {
        return;
    };
    let loaded = load(
        scene.nav_store.as_ref(),
        origin,
        ground,
        lat,
        lon,
        renderer,
        &scene.props,
    );
    scene.airport_lights_ref = Some((lat, lon));
    scene.airport_models_sig = Some(sig);
    match loaded {
        Some(v) => {
            scene.airport_lights = Some(v.gpu);
            scene.airport_lights_meta = Some(v.meta);
        }
        None => {
            scene.airport_lights = None;
            scene.airport_lights_meta = None;
        }
    }
}

/// Build and upload the airport lights around `(lat, lon)`.
#[allow(clippy::too_many_arguments)]
pub fn load(
    store: Option<&Arc<Store>>,
    origin: [f64; 3],
    ground: &crate::window::Ground,
    lat: f64,
    lon: f64,
    renderer: &Renderer,
    props: &fg_props::Tree,
) -> Option<AirportLightsView> {
    let store = store?;
    let data = store.wait_ready(Duration::from_secs(5))?;
    let airports: Vec<_> = data
        .within_range(lat, lon, RANGE_NM)
        .into_iter()
        .map(|(a, _)| a.clone())
        .collect();
    if airports.is_empty() {
        return None;
    }
    let height = |qlat: f64, qlon: f64| ground.geod_height(origin, qlat, qlon);
    let models = LightModels::load_from_tree(props);
    if models.loaded() == 0 {
        log::info!(
            "airport lights: nessun modello 3D esterno in {} — fixture procedurali",
            models
                .root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "assets/airport-lights".into())
        );
    } else {
        log::info!(
            "airport lights: {} modelli 3D sostituibili da {}",
            models.loaded(),
            models
                .root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
    }
    let meta = build_with_models(&airports, origin, &height, &models);
    if meta.is_empty() {
        return None;
    }
    let gpu = match renderer.upload(&meta.scene) {
        Ok(gpu) => gpu,
        Err(e) => {
            log::warn!("airport lights: upload fallito: {e:#}");
            return None;
        }
    };
    log::info!(
        "airport lights: {} aeroporti, {} oggetti 3D (edge {}, centerline {}, soglia {}, TDZ {}, PAPI {}, VASI {}, REIL {}, avvicinamento {}, lampeggianti {}, eliporti {}, wig-wag {}), {} mesh, {} triangoli",
        airports.len(),
        meta.stats.fixtures,
        meta.stats.edge,
        meta.stats.centerline,
        meta.stats.threshold,
        meta.stats.tdz,
        meta.stats.papi,
        meta.stats.vasi,
        meta.stats.reil,
        meta.stats.approach,
        meta.stats.flashers,
        meta.stats.helipad,
        meta.stats.wigwag,
        meta.scene.meshes.len(),
        meta.scene.triangle_count()
    );
    Some(AirportLightsView { meta, gpu })
}

/// Headless/offscreen variant: indexes the terrain heights around `ref_geod`
/// and builds the lights (used by the `--out` bench path).
pub fn load_headless(
    store: Option<&Arc<Store>>,
    origin: Option<[f64; 3]>,
    terrain: &Scene,
    ref_geod: Option<(f64, f64)>,
    renderer: &Renderer,
    props: &fg_props::Tree,
) -> Option<AirportLightsView> {
    let (origin, (lat, lon)) = (origin?, ref_geod?);
    if terrain.is_empty() {
        return None;
    }
    let ground = crate::window::Ground::new(
        terrain,
        fg_scene::ground::LocalFrame::from_geod(glam::Vec3::ZERO, lat, lon),
    );
    load(store, origin, &ground, lat, lon, renderer, props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_props::Tree;
    use glam::Vec3;

    fn camera_at_sun(elevation_deg: f32) -> Camera {
        let mut cam = Camera::look_at_fov(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 45.0, 1.5, 0.1, 1000.0);
        let el = elevation_deg.to_radians();
        cam.sun_dir = Vec3::new(0.0, 0.3, el.sin()).normalize();
        cam.sky_up = Vec3::Z;
        cam
    }

    #[test]
    fn day_night_visibility_brightness_and_tower_switch_gate_the_lights() {
        let mut props = Tree::new();
        let day = camera_at_sun(45.0);
        let night = camera_at_sun(-20.0);
        // Default = tower/PCL state on: lights stay on by day too (C239).
        assert!(
            light_gate(&day, &props) > 0.99,
            "di default restano accese anche di giorno"
        );
        props.set(ALWAYS_ON_PATH, fg_props::PropValue::Bool(false));
        assert!(light_gate(&day, &props) < 0.01, "spente di giorno");
        assert!(light_gate(&night, &props) > 0.99, "accese di notte");
        // Low visibility turns them on even by day (FG GroundLightManager).
        props.set(
            "/environment/visibility-m",
            fg_props::PropValue::Float(3000.0),
        );
        assert!(
            light_gate(&day, &props) > 0.99,
            "accese con visibilità < 5 km"
        );
        props.set(
            "/environment/visibility-m",
            fg_props::PropValue::Float(55_000.0),
        );
        // Brightness multiplies, the switch turns everything off.
        props.set(BRIGHTNESS_PATH, fg_props::PropValue::Float(2.0));
        assert!((light_gate(&night, &props) - 2.0).abs() < 0.01);
        props.set(BRIGHTNESS_PATH, fg_props::PropValue::Float(1.0));
        props.set(ENABLED_PATH, fg_props::PropValue::Bool(false));
        assert_eq!(light_gate(&night, &props), 0.0);
    }

    #[test]
    fn the_angle_table_and_distance_coefficient_come_from_the_tree() {
        let mut props = Tree::new();
        let d = angles_from_tree(&props);
        assert_eq!(d, LightAngles::default());
        assert!((distance_reduction_from_tree(&props) - DEFAULT_DISTANCE_REDUCTION).abs() < 1e-6);
        props.set(
            "/sim/rendering/airport-lights/distance-reduction",
            fg_props::PropValue::Float(0.9),
        );
        props.set(
            "/sim/rendering/airport-lights/angles/runway/beam-deg",
            fg_props::PropValue::Float(25.0),
        );
        props.set(
            "/sim/rendering/airport-lights/angles/papi/azimuth-deg",
            fg_props::PropValue::Float(12.0),
        );
        props.set(
            "/sim/rendering/airport-lights/angles/runway/floor",
            fg_props::PropValue::Float(0.3),
        );
        let d = angles_from_tree(&props);
        assert_eq!(d.runway.beam_deg, 25.0);
        assert_eq!(d.runway.floor, 0.3);
        assert_eq!(d.papi.azimuth_deg, 12.0);
        assert!((distance_reduction_from_tree(&props) - 0.9).abs() < 1e-6);
    }
}
