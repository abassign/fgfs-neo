//! Tests for the 3D airport lights (C232).

use super::*;
use crate::navdata::Kind;
use fg_navdata::{Helipad, Papi, Runway};

fn runway(id: &str, lat: f64, lon: f64, hdg: f64, len: f64) -> Runway {
    Runway {
        id: id.to_string(),
        lat,
        lon,
        heading_deg: hdg,
        length_m: len,
        width_m: 45.0,
        displaced_m: 0.0,
        stopway_m: 0.0,
        surface: 1,
        markings: 3,
        center_lights: 1,
        edge_lights: 2,
        auto_distance_remaining: 0,
        approach_lights: 0,
        tdz_lights: 0,
        reil: 1,
    }
}

/// One 1000 m east-west (heading 81°/261°) runway with a PAPI on 08.
fn fixture() -> Airport {
    let (lat0, lon0) = (47.2588, 11.3309);
    let len = 1000.0;
    let (lat1, lon1) = direct_geod(lat0, lon0, 81.0, len);
    let mut r1 = runway("08", lat0, lon0, 81.0, len);
    r1.approach_lights = 2; // MALSR
    let mut r2 = runway("26", lat1, lon1, 261.0, len);
    r2.reil = 0;
    r2.tdz_lights = 1;
    let papi_lat = 47.2598;
    let papi_lon = 11.3357;
    Airport {
        id: "TEST".into(),
        name: "Test Field".into(),
        lat: (lat0 + lat1) / 2.0,
        lon: (lon0 + lon1) / 2.0,
        elevation_m: 600.0,
        kind: Kind::Airport,
        runways: vec![r1, r2],
        helipads: vec![Helipad {
            id: "H1".into(),
            lat: 47.2550,
            lon: 11.3455,
            heading_deg: 357.0,
            length_m: 15.85,
            width_m: 15.85,
            surface: 15,
            markings: 0,
            shoulder: 0,
            edge_lights: 1,
        }],
        papis: vec![
            Papi {
                lat: papi_lat,
                lon: papi_lon,
                heading_deg: 81.0,
                glide_deg: 3.0,
                runway: "08".into(),
                kind: "PAPI-4L".into(),
                code: 2,
            },
            Papi {
                lat: 47.2590,
                lon: 11.3340,
                heading_deg: 81.0,
                glide_deg: 3.0,
                runway: "08".into(),
                kind: "VASI".into(),
                code: 1,
            },
            Papi {
                lat: 47.2600,
                lon: 11.3400,
                heading_deg: 81.0,
                glide_deg: 3.0,
                runway: String::new(),
                kind: "New WIG-WAG".into(),
                code: 6,
            },
        ],
    }
}

fn build_fixture() -> AirportLights {
    let airport = fixture();
    let ground = |_lat: f64, _lon: f64| Some(600.0);
    // Realistic scenery frame origin near the field (local f32 coordinates).
    let origin = fg_scene::geo::geod_to_ecef(47.2588, 11.3309, 0.0);
    build(&[airport], origin, &ground)
}

#[test]
fn runway_layout_has_edge_centerline_threshold_papi_and_reil() {
    let lights = build_fixture();
    let s = lights.stats;
    // Short runway (< 1200 m): 30 m spacing -> 34 intervals, 35 stations x 2.
    assert_eq!(s.edge, 70, "{s:?}");
    // 1000 m / 15 m = 66 intervals -> 67 centerline lights.
    assert_eq!(s.centerline, 67, "{s:?}");
    // Threshold bars on both ends: ceil(45/3)+1 = 16 units each.
    assert_eq!(s.threshold, 32, "{s:?}");
    // TDZ on the 26 end only: 150, 300, 450 m x 2 barrettes x 3 lamps = 18.
    assert_eq!(s.tdz, 18, "{s:?}");
    assert_eq!(s.papi, 4, "{s:?}");
    assert_eq!(s.reil, 1, "solo la testata 08 dichiara il REIL: {s:?}");
    // MALSR on the 08 end: 24 centerline lamps + 4 crossbars x 5 = 44,
    // plus 5 sequenced flashers; helipad perimeter 63.4 m / 3 m = 22.
    assert_eq!(s.approach, 44, "{s:?}");
    assert_eq!(s.flashers, 5, "{s:?}");
    assert_eq!(lights.flashers.len(), 5);
    assert_eq!(s.helipad, 22, "{s:?}");
    // VASI (code 1): 2 bars x 3 lamp fixtures = 6; wig-wag (code 6): 2 lamps.
    assert_eq!(s.vasi, 6, "{s:?}");
    assert_eq!(s.wigwag, 2, "{s:?}");
    assert_eq!(lights.wigwags.len(), 2);
    // 4 PAPI boxes + 2 VASI bars share the red/white unit list.
    assert_eq!(lights.papis.len(), 6);
    assert_eq!(lights.reils.len(), 1);
    // 3D objects: structure + at least one lamp shell per colour group.
    assert!(
        lights.scene.meshes.len() >= 3,
        "{}",
        lights.scene.meshes.len()
    );
    assert_eq!(lights.lamps.len(), lights.scene.meshes.len());
    let tris: usize = lights.scene.meshes.iter().map(|m| m.triangle_count()).sum();
    assert!(
        tris > 500,
        "le luci sono geometria 3D vera: {tris} triangoli"
    );
}

#[test]
fn reciprocity_is_not_doubled() {
    // The reciprocal end (26) must not generate a second set of lights.
    let lights = build_fixture();
    assert_eq!(lights.stats.edge, 70);
    assert_eq!(lights.papis.len(), 6);
}

#[test]
fn papi_is_red_below_and_two_white_two_red_on_the_glide_path() {
    let lights = build_fixture();
    let on_path = &lights.papis[0];
    let (vlat, vlon) = direct_geod(on_path.lat, on_path.lon, (81.0 + 180.0) % 360.0, 1000.0);
    let vat = on_path.elev_m + 1000.0 * (3.0f64.to_radians()).tan();
    let low_alt = on_path.elev_m - 50.0;
    let poses = lights.poses(1.0, Some((vlat, vlon, vat)), 0.0);
    let is_white = |p: &PapiUnit, poses: &[MeshPose]| {
        let e = p.emission(poses);
        e[1] > e[0] * 0.5
    };
    let whites: Vec<bool> = lights.papis[..4]
        .iter()
        .map(|p| is_white(p, &poses))
        .collect();
    assert_eq!(
        whites.iter().filter(|&&w| w).count(),
        2,
        "PAPI a 2 bianche / 2 rosse sul sentiero: {whites:?}"
    );
    let low = lights.poses(1.0, Some((vlat, vlon, low_alt)), 0.0);
    let whites_low = lights.papis.iter().filter(|p| is_white(p, &low)).count();
    assert_eq!(whites_low, 0, "sotto il sentiero tutto rosso");

    // VASI: on its own 3° path one bar is white and one red.
    let vasi = &lights.papis[4];
    let (slat, slon) = direct_geod(vasi.lat, vasi.lon, (81.0 + 180.0) % 360.0, 1000.0);
    let salt = vasi.elev_m + 1000.0 * (3.0f64.to_radians()).tan();
    let vposes = lights.poses(1.0, Some((slat, slon, salt)), 0.0);
    let vasi_whites = lights.papis[4..]
        .iter()
        .filter(|p| is_white(p, &vposes))
        .count();
    assert_eq!(vasi_whites, 1, "VASI a 1 bianca / 1 rossa sul sentiero");
}

#[test]
fn airport_lights_are_off_by_day_and_flash_at_night() {
    let lights = build_fixture();
    let day = lights.poses(0.0, Some((47.2588, 11.3309, 700.0)), 0.0);
    assert!(
        day.iter().all(|p| p.emission == [0.0; 3]),
        "di giorno nessuna luce accesa"
    );
    let night_on = lights.poses(1.0, None, 0.1);
    let night_off = lights.poses(1.0, None, 0.9);
    assert!(
        lights.reils[0].emission(&night_on)[0] > 1.0,
        "REIL acceso nella prima metà del secondo"
    );
    assert_eq!(
        lights.reils[0].emission(&night_off),
        [0.0; 3],
        "REIL spento nella seconda metà"
    );
    // Sequenced flashers: at t=0.1 the outer/early lamps are on, the inner
    // one is still off; at t=0.3 the innermost is on and the outer off.
    let f0 = lights.flashers[0].emission(&night_on);
    assert!(f0[0] > 1.0, "{f0:?}");
    let late = lights.poses(1.0, None, 0.3);
    assert_eq!(lights.flashers[0].emission(&late), [0.0; 3]);
    assert!(lights.flashers[4].emission(&late)[0] > 1.0);
    // Wig-wag: side 0 on in the first half-second, side 1 in the second.
    let w0 = lights.wigwags[0];
    let w1 = lights.wigwags[1];
    assert!(w0.emission(&night_on)[0] > 1.0 && w1.emission(&night_on) == [0.0; 3]);
    let other = lights.poses(1.0, None, 0.6);
    assert_eq!(w0.emission(&other), [0.0; 3]);
    assert!(w1.emission(&other)[0] > 1.0);
}

#[test]
fn distant_glow_shells_are_scaled_up_as_3d_geometry() {
    let lights = build_fixture();
    let lamp = lights
        .lamps
        .iter()
        .enumerate()
        .find(|(_, l)| l.radius > 0.0 && l.emission[0] > 0.0)
        .expect("una lampada con emissione");
    let center = Vec3::from_array(lamp.1.center);
    // Near the lamp (6 m): scale 1, identity pose.
    let near_eye = (center + Vec3::new(6.0, 0.0, 0.0)).to_array();
    let near = lights.poses_with_lod(1.0, None, 0.0, Some(near_eye), 0.0014);
    let s_near = near[lamp.0].model.transform_vector3(Vec3::X).length();
    assert!((s_near - 1.0).abs() < 0.01, "vicino: scala {s_near}");
    // Far (8 km): a 2.4 px angular size forces the sphere to scale up.
    let far_eye = (center + Vec3::new(8000.0, 0.0, 0.0)).to_array();
    let far = lights.poses_with_lod(1.0, None, 0.0, Some(far_eye), 0.0014);
    let s_far = far[lamp.0].model.transform_vector3(Vec3::X).length();
    assert!(s_far > 5.0, "lontano: scala {s_far}");
    // The pose keeps the glow centred on its lamp (no drift of the light).
    let moved = far[lamp.0].model.transform_point3(center);
    assert!((moved - center).length() < 1e-3, "{moved:?} vs {center:?}");
}

#[test]
fn the_angle_table_and_distance_reduction_shape_the_intensity() {
    let lights = build_fixture();
    let (idx, lamp) = lights
        .lamps
        .iter()
        .enumerate()
        .find(|(_, l)| l.radius > 0.0 && l.class == LightClass::Runway && l.emission[0] > 0.0)
        .expect("una luce di pista");
    let center = Vec3::from_array(lamp.center);
    let up = Vec3::from_array(lamp.up).normalize();
    let horizontal = (Vec3::X - up * up.x).normalize();
    let angles = LightAngles::default();
    let base = lights.poses_with_settings(
        1.0,
        None,
        0.0,
        Some((center + horizontal * 1000.0).to_array()),
        0.0,
        0.0,
        &angles,
    );
    let overhead = lights.poses_with_settings(
        1.0,
        None,
        0.0,
        Some((center + up * 500.0).to_array()),
        0.0,
        0.0,
        &angles,
    );
    let e_base = base[idx].emission[0];
    let e_over = overhead[idx].emission[0];
    assert!(e_base > 1.0, "{e_base}");
    let ratio = e_over / e_base;
    assert!(
        (0.1..=0.25).contains(&ratio),
        "dall'alto resta la luminosità locale (floor 0.18): {ratio}"
    );
    // Distance reduction: 5 km with coefficient 0.5 => 1/(1+2.5²) ~ 0.14.
    let far_eye = center + horizontal * 5000.0;
    let far =
        lights.poses_with_settings(1.0, None, 0.0, Some(far_eye.to_array()), 0.0, 0.5, &angles);
    let ratio_far = far[idx].emission[0] / e_base;
    assert!(
        (0.08..0.20).contains(&ratio_far),
        "riduzione a 5 km: {ratio_far}"
    );
}

#[test]
fn papi_follows_the_icao_four_colour_states_from_the_view_angle() {
    let lights = build_fixture();
    let lamp = &lights.lamps[lights.papis[0].mesh];
    let center = Vec3::from_array(lamp.center);
    let up = Vec3::from_array(lamp.up).normalize();
    let aim = Vec3::from_array(lamp.aim).normalize();
    let angles = LightAngles::default();
    let whites_at = |deg: f64| -> usize {
        let eye = center + aim * 1000.0 + up * (1000.0 * deg.to_radians().tan() as f32);
        let poses = lights.poses_with_settings(
            1.0,
            None,
            0.0,
            Some(eye.to_array()),
            0.0,
            DEFAULT_DISTANCE_REDUCTION,
            &angles,
        );
        lights.papis[..4]
            .iter()
            .filter(|p| {
                let e = p.emission(&poses);
                e[1] > e[0] * 0.5
            })
            .count()
    };
    // ICAO PAPI-4 transition angles: glide -30', -10', +10', +30' -> on the
    // 3.0° path 2 white / 2 red; below 1 white / 3 red; above 3 white / 1 red.
    assert_eq!(whites_at(2.0), 0, "ben sotto il sentiero: 4 rosse");
    assert_eq!(whites_at(2.7), 1, "poco sotto: 1 bianca / 3 rosse");
    assert_eq!(whites_at(3.0), 2, "sul sentiero: 2 bianche / 2 rosse");
    assert_eq!(whites_at(3.3), 3, "poco sopra: 3 bianche / 1 rossa");
    assert_eq!(whites_at(4.0), 4, "ben sopra: 4 bianche");
}

#[test]
fn replaceable_models_folder_loads_the_g91_edge_lamp_and_falls_back() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/airport-lights");
    let models = LightModels::load(&dir);
    assert!(
        models.loaded() >= 2,
        "edge.ac + edge-grass.ac: {}",
        models.loaded()
    );
    let edge = models.get(ModelKind::Edge).expect("edge.ac");
    assert!(
        edge.triangle_count() > 100,
        "{} triangoli",
        edge.triangle_count()
    );
    assert_eq!(edge.positions.len(), edge.normals.len());
    assert_eq!(edge.positions.len(), edge.uvs.len());
    assert!(
        edge.top_m > 0.25 && edge.top_m < 0.8,
        "altezza LEMIR14 inattesa: {}",
        edge.top_m
    );

    let airport = fixture();
    let ground = |_lat: f64, _lon: f64| Some(600.0);
    let origin = fg_scene::geo::geod_to_ecef(47.2588, 11.3309, 0.0);
    let with = build_with_models(std::slice::from_ref(&airport), origin, &ground, &models);
    let without = build_fixture();
    let tris =
        |l: &AirportLights| -> usize { l.scene.meshes.iter().map(|m| m.triangle_count()).sum() };
    assert!(
        tris(&with) > tris(&without) + 1000,
        "il modello LEMIR14 deve aggiungere geometria 3D: {} vs {}",
        tris(&with),
        tris(&without)
    );
    assert_eq!(with.stats.edge, without.stats.edge);
    assert_eq!(with.stats.fixtures, without.stats.fixtures);

    // Empty/missing folder: no models, procedural fallback still builds.
    let none = LightModels::load(std::path::Path::new("/nonexistent-airport-lights"));
    assert_eq!(none.loaded(), 0);
    let fallback = build_with_models(&[airport], origin, &ground, &none);
    assert_eq!(fallback.stats.fixtures, without.stats.fixtures);
}
