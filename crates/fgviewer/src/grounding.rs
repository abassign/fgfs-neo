//! # Mechanism: the grounding check (model lowest point vs drawn terrain)
//!
//! FlightGear's contact comes from the geometry of the animated model, not
//! from the altitude of the FDM reference point (C99/C100): this module only
//! *measures* the distance between the lowest point of the model and the
//! terrain under it, so a parked aircraft that floats or sinks is visible in
//! the log without looking at a screenshot.
//!
//! Contract:
//! - input: the CPU terrain scene (tile coordinates, unshifted), the model
//!   scene with its animated poses and visibility, the root matrix and the
//!   floating origin (C97);
//! - heights are measured along the local vertical of `at_geod` (the scenery
//!   is ECEF: Z is not height);
//! - the terrain is sampled under the lowest mesh within 2 m
//!   (`ground_height_near`), because pavement and grass differ by metres at
//!   an apron edge;
//! - a reduced model (`--skip`) is reported as not checkable, not as a fault.
//!
//! FG reference: `simgear/scene/tgdb` ground cache (the same "height under the
//! wheel" question, answered from the terrain triangles).
//!
//! Verified by: `window::tests::*` (ground clamp) and the offscreen renders
//! that log the grounding line; no unit test of its own (it is a log format).

use glam::{Mat4, Vec3};

use fg_scene::MeshPose;

/// Terrain elevation (metres ASL) under the aircraft's **footprint**, sampled
/// from the drawn scene.
///
/// JSBSim's stand-alone physics has a single flat `<elevation>`: sampling only
/// the CG point (or a 4 m disk) misses the runway when a large triangle starts
/// at the threshold, and the aircraft settles metres below the drawn surface
/// (MiG-15bis at LOWI 26: 575.65 m instead of 578.3 m). Five points across the
/// model's horizontal extent, highest surface wins, so no wheel can be buried.
pub fn terrain_elevation_under(
    scene: &fg_scene::Scene,
    origin_ecef: [f64; 3],
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
    heading_deg: f64,
    footprint_m: f64,
) -> Option<f64> {
    let anchor = fg_scene::geo::geod_to_scene64(origin_ecef, lat_deg, lon_deg, alt_m);
    let frame = fg_scene::ground::LocalFrame::from_geod(
        Vec3::new(anchor[0] as f32, anchor[1] as f32, anchor[2] as f32),
        lat_deg,
        lon_deg,
    );
    let r = (footprint_m * 0.5).clamp(1.0, 15.0) as f32;
    let hdg = (heading_deg as f32).to_radians();
    let (fx, fy) = (hdg.sin() * r, hdg.cos() * r);
    let (rx, ry) = (hdg.cos() * r, -hdg.sin() * r);
    let mut best: Option<f32> = None;
    for (x, y) in [(0.0, 0.0), (fx, fy), (-fx, -fy), (rx, ry), (-rx, -ry)] {
        if let Some(h) = fg_scene::ground::ground_height_near(scene, &frame, x, y, 1.0) {
            best = Some(best.map_or(h, |old| old.max(h)));
        }
    }
    best.map(|h| alt_m + f64::from(h))
}

/// Grounding check: distance between the lowest point of the model and the
/// terrain right below it.
///
/// The model altitude (`--at`, `/position/altitude-ft`, `FGNetFDM`) is the
/// **reference point**, not the wheels: ground contact comes from the geometry
/// of the animated pose, as in FG. Here we only measure it: if the lowest point
/// is not on the terrain, the aircraft is sunk or floating. Apron can be metres
/// above the adjacent grass, so the terrain is sampled *under the wheel* within
/// a couple of metres.
/// Where the grounding check measures, and how the number has to be reported.
pub struct GroundCheck<'a> {
    /// Geodetic position the local vertical is built on.
    pub at_geod: (f64, f64),
    /// Floating origin of the root matrix (C97): the terrain keeps tile coords.
    pub shift: [f64; 3],
    /// Loaded with `--skip`: the lowest point may be another piece.
    pub reduced: bool,
    /// Restrict the check to mesh names containing this text.
    pub only: Option<&'a str>,
}

pub fn log_grounding(
    terrain: &fg_scene::Scene,
    models: &fg_scene::Scene,
    poses: &[MeshPose],
    visible: &[bool],
    root: Mat4,
    check: GroundCheck<'_>,
) {
    let GroundCheck {
        at_geod,
        shift,
        reduced,
        only,
    } = check;
    // The scene is ECEF: heights are measured along the local vertical, not Z.
    let frame = fg_scene::ground::LocalFrame::from_geod(Vec3::ZERO, at_geod.0, at_geod.1);
    let shift = Vec3::new(shift[0] as f32, shift[1] as f32, shift[2] as f32);
    // The five lowest meshes: without knowing *which* piece touches the ground,
    // "floating" and "sunk" are opinions without evidence.
    let mut per_mesh: Vec<(f32, Vec3, String)> = Vec::new();
    for (i, mesh) in models.meshes.iter().enumerate() {
        if !visible.get(i).copied().unwrap_or(true) {
            continue;
        }
        if let Some(f) = only {
            if !mesh.name.contains(f) {
                continue;
            }
        }
        let m = root * poses.get(i).map(|p| p.model).unwrap_or(Mat4::IDENTITY);
        let mut zmin = f32::INFINITY;
        let mut pmin = Vec3::ZERO;
        for p in &mesh.positions {
            // Tile coordinates: the model is placed in the shifted frame (C97).
            let w = m.transform_point3(Vec3::from_array(*p)) + shift;
            if w.z < zmin {
                zmin = w.z;
                pmin = frame.to_local(w);
            }
        }
        if zmin.is_finite() {
            per_mesh.push((pmin.z, pmin, mesh.name.clone()));
        }
    }
    per_mesh.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if per_mesh.is_empty() {
        return;
    }
    log::debug!(
        "grounding: lowest meshes {}",
        per_mesh
            .iter()
            .take(5)
            .map(|(z, p, n)| format!("{n} z={z:.2} en=({:.1},{:.1})", p.x, p.y))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let (lowest, at, who) = (per_mesh[0].0, per_mesh[0].1, per_mesh[0].2.as_str());
    let Some(ground) = fg_scene::ground::ground_height_near(terrain, &frame, at.x, at.y, 2.0)
    else {
        log::info!(
            "grounding: no terrain under {who} (x={:.1}, y={:.1})",
            at.x,
            at.y
        );
        return;
    };
    let delta = lowest - ground;
    if reduced {
        // Modello caricato senza alcune parti (`--skip`): il punto più basso
        // può essere un altro (senza carrello anteriore tocca un faro), quindi
        // l'appoggio non è verificabile. Si dice, non si allarma.
        log::info!(
            "grounding: not checkable on a reduced model (--skip): lowest {who} at {delta:+.2} m from the terrain"
        );
        return;
    }
    if delta < -0.08 {
        log::warn!(
            "grounding: {who} is {:.2} m BELOW the terrain (lowest z={lowest:.2} m, ground z={ground:.2} m): aircraft sunk",
            -delta
        );
    } else if delta > 0.35 {
        log::warn!(
            "grounding: {who} is {delta:.2} m above the terrain (lowest z={lowest:.2} m, ground z={ground:.2} m): aircraft floating - check the altitude convention"
        );
    } else {
        log::info!(
            "grounding: lowest {who} at {delta:+.3} m from the terrain (z={lowest:.2} m, ground z={ground:.2} m)"
        );
    }
}
