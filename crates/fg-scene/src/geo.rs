//! Geodetic helpers (WGS84) and aircraft placement on a scenery tile.
//!
//! FG scenery BTG vertices are stored as **ECEF offsets from the tile
//! `gbs_center`** (see `simgear/io/sg_binobj.cxx`). `decode_binobj` prints those
//! offsets in the OBJ `v` lines and the center in the `# gbs` line. To place an
//! aircraft at (lat, lon, alt, heading) we compute its ECEF position, subtract
//! the tile origin and express the model in the local ENU basis.

use glam::Vec3;

const WGS84_A: f64 = 6_378_137.0;
const WGS84_F: f64 = 1.0 / 298.257_223_563;

/// WGS84 geodetic -> ECEF (meters).
pub fn geod_to_ecef(lat_deg: f64, lon_deg: f64, alt_m: f64) -> [f64; 3] {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let sin_lat = lat.sin();
    let cos_lat = lat.cos();
    let n = WGS84_A / (1.0 - e2 * sin_lat * sin_lat).sqrt();
    [
        (n + alt_m) * cos_lat * lon.cos(),
        (n + alt_m) * cos_lat * lon.sin(),
        (n * (1.0 - e2) + alt_m) * sin_lat,
    ]
}

/// WGS84 ECEF -> geodetic (Bowring's method, sub-millimetre for our use).
pub fn ecef_to_geod(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let a = WGS84_A;
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let b = a * (1.0 - WGS84_F);
    let ep2 = (a * a - b * b) / (b * b);
    let p = (x * x + y * y).sqrt();
    let lon = y.atan2(x);
    if p < 1e-9 {
        let lat = if z >= 0.0 { 90.0 } else { -90.0 };
        return (lat, lon.to_degrees(), z.abs() - b);
    }
    let theta = (z * a).atan2(p * b);
    let (st, ct) = theta.sin_cos();
    let lat = (z + ep2 * b * st * st * st).atan2(p - e2 * a * ct * ct * ct);
    let sin_lat = lat.sin();
    let n = a / (1.0 - e2 * sin_lat * sin_lat).sqrt();
    let alt = p / lat.cos() - n;
    (lat.to_degrees(), lon.to_degrees(), alt)
}

/// Local ENU basis at a geodetic position: east, north, up (unit vectors).
pub fn enu_basis(lat_deg: f64, lon_deg: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let (sl, cl) = (lat.sin(), lat.cos());
    let (so, co) = (lon.sin(), lon.cos());
    let up = [cl * co, cl * so, sl];
    let east = [-so, co, 0.0];
    let north = [-sl * co, -sl * so, cl];
    (east, north, up)
}

/// Root transform (tile-origin frame) for a model in FG model space.
///
/// FG model space (after the AC3D loader's Y-up -> Z-up conversion) is
/// **X backward, Y right, Z up**: the nose of the G91 is at negative X, wheels
/// below Z=0, left wing at negative Y.
///
/// `alt_m` is the altitude of the **reference point** (the FDM reference point /
/// centre of gravity): the same value FG publishes in `/position/altitude-ft`
/// and that arrives in `FGNetFDM` packets - **not** the wheels altitude (1.45 m
/// lower on the G91). Ground contact comes from the model geometry (animated
/// pose), as in FG; using the lowest-point altitude as the reference moves the
/// aircraft by metres (C95).
///
/// `shift` (f64) is the floating origin: the resulting matrix is relative to
/// that point, so the f32 translation stays small (C97).
///
/// `heading_deg` is clockwise from north; `pitch_deg` is nose up and
/// `roll_deg` is right wing down. The returned matrix is applied per frame by
/// the renderer (F2), so the aircraft can move without re-uploading vertices.
#[allow(clippy::too_many_arguments)]
pub fn placement_matrix(
    origin_ecef: [f64; 3],
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
    heading_deg: f64,
    pitch_deg: f64,
    roll_deg: f64,
    shift: [f64; 3],
) -> glam::Mat4 {
    let p = geod_to_scene64(origin_ecef, lat_deg, lon_deg, alt_m);
    let offset = Vec3::new(
        (p[0] - shift[0]) as f32,
        (p[1] - shift[1]) as f32,
        (p[2] - shift[2]) as f32,
    );
    let (east, north, up) = enu_basis(lat_deg, lon_deg);
    let east = Vec3::from_array(east.map(|v| v as f32));
    let north = Vec3::from_array(north.map(|v| v as f32));
    let up = Vec3::from_array(up.map(|v| v as f32));
    let h = heading_deg.to_radians() as f32;

    // forward = north*cos(h) + east*sin(h)
    let forward = north * h.cos() + east * h.sin();
    // right = east*cos(h) - north*sin(h)  (left = -right)
    let right = east * h.cos() - north * h.sin();

    // pitch: rotate forward/up about right (nose up)
    let p = pitch_deg.to_radians() as f32;
    let (sp, cp) = (p.sin(), p.cos());
    let forward_p = forward * cp + up * sp;
    let up_p = up * cp - forward * sp;

    // roll: rotate right/up about the pitched forward axis (right wing down)
    let r = roll_deg.to_radians() as f32;
    let (sr, cr) = (r.sin(), r.cos());
    let right_r = right * cr - up_p * sr;
    let up_r = up_p * cr + right * sr;

    // local (x backward, y right, z up) -> world
    glam::Mat4::from_translation(offset)
        * glam::Mat4::from_mat3(glam::Mat3::from_cols(-forward_p, right_r, up_r))
}

/// Place a model at a geodetic position, heading clockwise from north, into the
/// ECEF-offset frame of a scenery tile (bakes the transform into the vertices).
///
/// Prefer [`placement_matrix`] for anything that moves; this stays for static
/// placement and as the reference used by the unit test.
pub fn place_at_origin(
    scene: &mut crate::Scene,
    origin_ecef: [f64; 3],
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
    heading_deg: f64,
) {
    let m = placement_matrix(
        origin_ecef,
        lat_deg,
        lon_deg,
        alt_m,
        heading_deg,
        0.0,
        0.0,
        [0.0, 0.0, 0.0],
    );
    scene.transform(m);
}

/// Scene-space point (relative to the tile origin) of a geodetic position.
pub fn geod_to_scene(origin_ecef: [f64; 3], lat_deg: f64, lon_deg: f64, alt_m: f64) -> Vec3 {
    let p = geod_to_ecef(lat_deg, lon_deg, alt_m);
    Vec3::new(
        (p[0] - origin_ecef[0]) as f32,
        (p[1] - origin_ecef[1]) as f32,
        (p[2] - origin_ecef[2]) as f32,
    )
}

/// Like [`geod_to_scene`] but in **f64**: this is the floating origin (C97).
///
/// In f32, 1,300 m away from the origin the step is 0.12 mm: two layers 0.2 mm
/// apart fight for the pixel and every camera movement reshuffles them (the
/// "noise" of engraved-letter panels). Keeping the `pos - origin` subtraction
/// in f64 and shifting the scene **close to the camera** before going f32
/// restores micrometre precision.
pub fn geod_to_scene64(origin_ecef: [f64; 3], lat_deg: f64, lon_deg: f64, alt_m: f64) -> [f64; 3] {
    let p = geod_to_ecef(lat_deg, lon_deg, alt_m);
    [
        p[0] - origin_ecef[0],
        p[1] - origin_ecef[1],
        p[2] - origin_ecef[2],
    ]
}

/// Scene point **relative to `shift`** (both computations in f64, final cast to
/// f32): this is where the floating origin is applied.
pub fn geod_to_scene_shifted(
    origin_ecef: [f64; 3],
    shift: [f64; 3],
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
) -> Vec3 {
    let p = geod_to_scene64(origin_ecef, lat_deg, lon_deg, alt_m);
    Vec3::new(
        (p[0] - shift[0]) as f32,
        (p[1] - shift[1]) as f32,
        (p[2] - shift[2]) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecef_equator() {
        let p = geod_to_ecef(0.0, 0.0, 0.0);
        assert!((p[0] - WGS84_A).abs() < 1e-6);
        assert!(p[1].abs() < 1e-6);
        assert!(p[2].abs() < 1e-6);
    }

    #[test]
    fn ecef_pole() {
        let b = WGS84_A * (1.0 - WGS84_F);
        let p = geod_to_ecef(90.0, 0.0, 0.0);
        assert!(p[0].abs() < 1e-6);
        assert!((p[2] - b).abs() < 1e-3);
    }

    #[test]
    fn placement_matches_baked_placement() {
        let mesh = || crate::Mesh {
            name: "m".into(),
            positions: vec![[0.0, 0.0, 0.0], [-5.0, 1.0, 0.0], [3.0, -2.0, 1.5]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0]; 3],
            indices: vec![0, 1, 2],
            material: crate::Material::default(),
            texture: None,
            blend: crate::Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
        };
        let origin = geod_to_ecef(47.25, 11.33, 0.0);
        let mut baked = crate::Scene::new();
        baked.push(mesh());
        place_at_origin(&mut baked, origin, 47.26, 11.34, 590.0, 80.0);

        let mut moved = crate::Scene::new();
        moved.push(mesh());
        let m = placement_matrix(origin, 47.26, 11.34, 590.0, 80.0, 0.0, 0.0, [0.0; 3]);
        moved.transform(m);

        for (a, b) in baked.meshes[0]
            .positions
            .iter()
            .zip(moved.meshes[0].positions.iter())
        {
            for k in 0..3 {
                assert!((a[k] - b[k]).abs() < 1e-2, "{a:?} != {b:?}");
            }
        }
    }

    #[test]
    fn pitch_moves_nose_up() {
        let origin = geod_to_ecef(47.25, 11.33, 0.0);
        let level = placement_matrix(origin, 47.25, 11.33, 590.0, 0.0, 0.0, 0.0, [0.0; 3]);
        let m = placement_matrix(origin, 47.25, 11.33, 590.0, 0.0, 10.0, 0.0, [0.0; 3]);
        let up = m.transform_point3(Vec3::new(0.0, 0.0, 10.0));
        let base = m.transform_point3(Vec3::ZERO);
        // model +X is backwards: the local up axis leans that way when pitched up
        let backward = level.transform_point3(Vec3::new(1.0, 0.0, 0.0)) - base;
        assert!((up - base).dot(backward) > 1.0);
        assert!(up.z < base.z + 9.9);
    }

    #[test]
    fn ecef_round_trip() {
        for (lat, lon, alt) in [(47.26, 11.33, 584.0), (-33.9, 151.2, 20.0), (0.0, 0.0, 0.0)] {
            let p = geod_to_ecef(lat, lon, alt);
            let (la, lo, al) = ecef_to_geod(p[0], p[1], p[2]);
            assert!((la - lat).abs() < 1e-6, "{la} vs {lat}");
            assert!((lo - lon).abs() < 1e-6, "{lo} vs {lon}");
            assert!((al - alt).abs() < 1e-2, "{al} vs {alt}");
        }
    }

    #[test]
    fn enu_is_orthonormal() {
        let (e, n, u) = enu_basis(47.0, 11.0);
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        assert!(dot(e, n).abs() < 1e-12);
        assert!((dot(e, e) - 1.0).abs() < 1e-12);
        assert!((dot(u, u) - 1.0).abs() < 1e-12);
    }
}
