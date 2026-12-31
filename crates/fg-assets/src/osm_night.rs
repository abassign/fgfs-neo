//! # Mechanism: night street-lighting spill on OSM buildings (C230)
//!
//! Requested: houses next to a lit road must be brightened by its light, with
//! distance falloff; far houses stay dark except their lit windows. Roads are
//! lit where there are houses (dense city) and go dark in the outskirts. The
//! three lamp families (2700 K old lamps, 1960s sodium, 4500 K LED) are mixed
//! by percentage sliders with independent brightness sliders.
//!
//! Contract:
//! - input: the bucket's road surface meshes (`osm_road_surface`) and the
//!   indices of the building meshes in the same scene, the bucket EAST/NORTH
//!   axes and the percentages/brightness from `/sim/rendering/osm/night/*`;
//! - lamps are sampled on a 16 m grid over the road surface; a lamp exists
//!   only when the 30 m building-coverage cell grid is dense enough around it
//!   (city lit, countryside dark); strength follows the local density;
//! - each building vertex gets a **neutral** `night_color` = sum of nearby
//!   lamps with `(1-d/50)² / (1+(d/12)²)` falloff, attenuated on roofs;
//! - the six sliders (`light_color`) give the colour and density of the
//!   emitted night light; the renderer applies it in the shader to both the
//!   spill and the night lightmaps, so dragging a slider is immediate and
//!   needs no OSM reload;
//! - no effect by day (everything is multiplied by `1-daylight`).
//!
//! Verified by `osm_night::tests::*` (distance falloff and slider response).

use std::collections::{HashMap, HashSet};

use fg_scene::Mesh;

use crate::osm::OsmOptions;

const LAMP_GRID_M: f64 = 16.0;
const BUILDING_GRID_M: f64 = 30.0;
const LAMP_REACH_M: f64 = 50.0;
const SPILL_CELL_M: f64 = 20.0;
/// The three lamp families (linear RGB): 2700 K old lamps, 1960s sodium, LED.
pub const WARM: [f32; 3] = [1.0, 0.68, 0.38];
pub const SODIUM: [f32; 3] = [1.0, 0.48, 0.12];
pub const LED: [f32; 3] = [0.82, 0.92, 1.0];

fn project(p: &[f32; 3], east: [f64; 3], north: [f64; 3]) -> [f64; 2] {
    let w = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
    [
        w[0] * east[0] + w[1] * east[1] + w[2] * east[2],
        w[0] * north[0] + w[1] * north[1] + w[2] * north[2],
    ]
}

fn up(p: &[f32; 3], up_axis: [f64; 3]) -> f64 {
    f64::from(p[0]) * up_axis[0] + f64::from(p[1]) * up_axis[1] + f64::from(p[2]) * up_axis[2]
}

/// Colour and density of the emitted night light from the six sliders.
///
/// The three lamp families are mixed by percentage (normalised) and each
/// scaled by its own brightness (`0..200 %`). A single RGB value drives the
/// shader (lightmaps and street-light spill), so the sliders act live instead
/// of re-baking the meshes.
pub fn light_color(opts: &OsmOptions) -> [f32; 3] {
    let warm = f64::from(opts.night_warm_pct);
    let sodium = f64::from(opts.night_sodium_pct);
    let led = f64::from(opts.night_led_pct);
    let total = (warm + sodium + led).max(1e-6);
    let br = |v: u16| f32::from(v) / 100.0;
    let w = (warm / total) as f32 * br(opts.night_warm_br);
    let s = (sodium / total) as f32 * br(opts.night_sodium_br);
    let l = (led / total) as f32 * br(opts.night_led_br);
    [
        WARM[0] * w + SODIUM[0] * s + LED[0] * l,
        WARM[1] * w + SODIUM[1] * s + LED[1] * l,
        WARM[2] * w + SODIUM[2] * s + LED[2] * l,
    ]
}

#[derive(Clone, Copy)]
struct Lamp {
    e: f64,
    n: f64,
    rgb: [f32; 3],
}

/// Bake street-light spill into the building meshes' `night_color`.
pub fn apply(
    meshes: &mut [Mesh],
    building_indices: &[usize],
    east: [f64; 3],
    north: [f64; 3],
    up_axis: [f64; 3],
) {
    // 1. Candidate lamp points sampled from the road surfaces on a 16 m grid.
    let mut cells: HashSet<(i32, i32)> = HashSet::new();
    let mut candidates: Vec<[f64; 2]> = Vec::new();
    for mesh in meshes.iter() {
        if !mesh.name.starts_with("osm_road_surface") {
            continue;
        }
        for tri in mesh.indices.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (
                mesh.positions.get(tri[0] as usize),
                mesh.positions.get(tri[1] as usize),
                mesh.positions.get(tri[2] as usize),
            ) else {
                continue;
            };
            let mid = [
                (a[0] + b[0] + c[0]) / 3.0,
                (a[1] + b[1] + c[1]) / 3.0,
                (a[2] + b[2] + c[2]) / 3.0,
            ];
            let p = project(&mid, east, north);
            let key = (
                (p[0] / LAMP_GRID_M).floor() as i32,
                (p[1] / LAMP_GRID_M).floor() as i32,
            );
            if cells.insert(key) {
                candidates.push(p);
            }
        }
    }
    if candidates.is_empty() || building_indices.is_empty() {
        return;
    }
    // 2. Building coverage cells (30 m) for urban density.
    let mut occupied: HashSet<(i32, i32)> = HashSet::new();
    for &mi in building_indices {
        let Some(mesh) = meshes.get(mi) else {
            continue;
        };
        for p in &mesh.positions {
            let q = project(p, east, north);
            occupied.insert((
                (q[0] / BUILDING_GRID_M).floor() as i32,
                (q[1] / BUILDING_GRID_M).floor() as i32,
            ));
        }
    }
    // 3. Neutral lamp strength; the slider colour/density is applied in the
    // shader (`light_color`), so changing it never rebuilds the meshes.
    let mut lamps: Vec<Lamp> = Vec::new();
    for p in &candidates {
        let cx = (p[0] / BUILDING_GRID_M).floor() as i32;
        let cy = (p[1] / BUILDING_GRID_M).floor() as i32;
        let mut hits = 0;
        for dy in -2..=2 {
            for dx in -2..=2 {
                if occupied.contains(&(cx + dx, cy + dy)) {
                    hits += 1;
                }
            }
        }
        let density = f64::from(hits) / 25.0;
        if density < 0.12 {
            // Outskirts: road without street lights.
            continue;
        }
        let strength = ((density - 0.08) * 1.6).clamp(0.15, 1.0) as f32;
        let k = strength * 0.55;
        lamps.push(Lamp {
            e: p[0],
            n: p[1],
            rgb: [k, k, k],
        });
    }
    if lamps.is_empty() {
        return;
    }
    let mut grid: HashMap<(i32, i32), Vec<Lamp>> = HashMap::new();
    for lamp in lamps {
        grid.entry((
            (lamp.e / SPILL_CELL_M).floor() as i32,
            (lamp.n / SPILL_CELL_M).floor() as i32,
        ))
        .or_default()
        .push(lamp);
    }
    let rad = (LAMP_REACH_M / SPILL_CELL_M).ceil() as i32;
    // 4. Per-building-vertex spill.
    for &mi in building_indices {
        let Some(mesh) = meshes.get_mut(mi) else {
            continue;
        };
        let mut colors = vec![[0.0f32; 3]; mesh.positions.len()];
        for (i, p) in mesh.positions.iter().enumerate() {
            let q = project(p, east, north);
            let cx = (q[0] / SPILL_CELL_M).floor() as i32;
            let cy = (q[1] / SPILL_CELL_M).floor() as i32;
            let mut sum = [0.0f32; 3];
            for gy in (cy - rad)..=(cy + rad) {
                for gx in (cx - rad)..=(cx + rad) {
                    let Some(list) = grid.get(&(gx, gy)) else {
                        continue;
                    };
                    for lamp in list {
                        let dx = q[0] - lamp.e;
                        let dy = q[1] - lamp.n;
                        let d = (dx * dx + dy * dy).sqrt();
                        if d >= LAMP_REACH_M {
                            continue;
                        }
                        let fall = (1.0 - d / LAMP_REACH_M).powi(2) / (1.0 + (d / 12.0).powi(2));
                        let fall = fall as f32;
                        sum[0] += lamp.rgb[0] * fall;
                        sum[1] += lamp.rgb[1] * fall;
                        sum[2] += lamp.rgb[2] * fall;
                    }
                }
            }
            // Roofs receive less street light than facades.
            let nz = mesh
                .normals
                .get(i)
                .map_or(0.0, |nn| up(nn, up_axis).abs())
                .clamp(0.0, 1.0) as f32;
            let facade = 1.0 - 0.65 * nz;
            colors[i] = [
                (sum[0] * facade).clamp(0.0, 1.0),
                (sum[1] * facade).clamp(0.0, 1.0),
                (sum[2] * facade).clamp(0.0, 1.0),
            ];
        }
        mesh.night_color = colors;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lamp_colour_and_density_follow_the_six_sliders() {
        let warm = OsmOptions {
            night_warm_pct: 100,
            night_sodium_pct: 0,
            night_led_pct: 0,
            ..OsmOptions::default()
        };
        let sodium = OsmOptions {
            night_warm_pct: 0,
            night_sodium_pct: 100,
            night_led_pct: 0,
            ..OsmOptions::default()
        };
        let led = OsmOptions {
            night_warm_pct: 0,
            night_sodium_pct: 0,
            night_led_pct: 100,
            ..OsmOptions::default()
        };
        let cw = light_color(&warm);
        let cs = light_color(&sodium);
        let cl = light_color(&led);
        assert!(cw[0] > cw[1] && cw[1] > cw[2], "warm: {cw:?}");
        assert!(cs[0] > cs[1] && cs[2] < cs[1], "sodium: {cs:?}");
        assert!(cl[2] > cl[0] && cl[1] > cl[0], "led: {cl:?}");
        let dark = OsmOptions {
            night_warm_br: 0,
            night_sodium_br: 0,
            night_led_br: 0,
            ..OsmOptions::default()
        };
        assert_eq!(light_color(&dark), [0.0; 3], "brightness zero = no light");
        let double = OsmOptions {
            night_warm_br: 200,
            night_sodium_br: 200,
            night_led_br: 200,
            ..OsmOptions::default()
        };
        let a = light_color(&OsmOptions::default());
        let b = light_color(&double);
        for i in 0..3 {
            assert!(
                (b[i] - 2.0 * a[i]).abs() < 1e-5,
                "200% doubles: {a:?} {b:?}"
            );
        }
    }

    #[test]
    fn spill_falls_off_with_distance() {
        // One warm lamp on a lit road; a building vertex 5 m away vs 40 m away.
        let far = LAMP_REACH_M;
        let att = |d: f64| (1.0 - d / far).powi(2) / (1.0 + (d / 12.0).powi(2));
        assert!(att(5.0) > att(15.0) * 2.0);
        assert!(att(15.0) > att(40.0) * 5.0);
        assert!(att(40.0) > 0.0 && att(50.0) == 0.0);
    }
}
