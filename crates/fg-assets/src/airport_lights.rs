//! # Mechanism: airport light fixtures as 3D objects (C232)
//!
//! The airport lights are **real 3D objects**, not 2D sprites: every light is
//! a fixture (base/pole/housing, dark metal) plus an emissive 3D lens/glow
//! shell, placed from FlightGear's own airport data. The glow comes from the
//! HDR bloom chain (`fg-render/src/bloom.rs`), exactly like the aircraft lamps.
//!
//! FG reference: `$FG_ROOT/Airports/apt.dat(.gz)` (X-Plane format, the file
//! FlightGear's `Airports/apt_loader.cxx` reads) row 100 for runway geometry
//! and light flags (`center_lights`, `edge_lights`, `approach`, `tdz`, `reil`,
//! displaced threshold) and row 21 for PAPI/VASI positions and glide angles
//! (FlightGear's C++ loader ignores row 21; the data ships in the same file).
//! Layout follows ICAO Annex 14: 60 m edge spacing with the last
//! `min(600 m, L/3)` yellow, 15 m centerline (white, red/white then red toward
//! the ends), threshold bars (green to the approach, red to the runway), TDZ
//! pairs, 4-box PAPI (`transition = glide + (i-1.5) × 20'`), REIL at the
//! threshold sides.
//!
//! Contract:
//! - input: airports from `fg-navdata`, the scenery frame ECEF `origin`, and a
//!   ground-height provider `(lat, lon) -> Option<f64>` (falls back to the
//!   airport elevation); heights are sampled on the runway centreline so the
//!   fixtures follow the longitudinal slope instead of the noisy DEM edge;
//! - output: one `fg_scene::Scene` in the scenery frame (same coordinates as
//!   the terrain/OSM scenes), plus the per-mesh base emission and the PAPI/REIL
//!   metadata needed for live colour/flash;
//! - the structure is one opaque mesh (casts no shadow); the lamp lenses/glow
//!   shells are additive 3D meshes, invisible by day (material diffuse 0) and
//!   lit by the per-frame poses (`AirportLights::poses`);
//! - PAPI units and REIL pairs keep their own mesh so each can turn red/white
//!   or flash independently;
//! - no renderer/wgpu dependency.
//!
//! Verified by: `airport_lights::tests::*` (counts and layout on a synthetic
//! runway, PAPI red/white at the glide path, day/night gating, no duplicate
//! reciprocal runway, approach systems and helipad perimeter).
//!
//! Row 21 also carries VASI (codes 1/5), simplified PAPI (code 4) and
//! wig-wags (code 6, runway guard lights, alternating yellow).
//!
//! Not supported yet: taxiway edge/centerline lights (need `apt.dat.ws3`
//! light codes, sparse in the data).

use fg_navdata::{Airport, distance_m};
use fg_scene::geo::direct_geod;
use fg_scene::{Blend, Material, MeshPose, Scene};
use glam::{Mat4, Vec3};

mod approach;
mod geom;
mod runway;
use approach::add_helipad;
use geom::{additive_material, scene_mesh};
use runway::{add_runway, find_reciprocal};

/// Linear radiance of the emissive lenses: above the bloom threshold (1.4) so
/// the lamp reads as a light with a halo instead of a flat white dot.
pub const EMISSIVE_GAIN: f32 = 6.0;

pub const LAMP_WHITE: [f32; 3] = [1.0, 0.96, 0.88];
pub const LAMP_GREEN: [f32; 3] = [0.15, 1.0, 0.35];
pub const LAMP_RED: [f32; 3] = [1.0, 0.10, 0.06];
pub const LAMP_YELLOW: [f32; 3] = [1.0, 0.78, 0.12];

const STRUCT_DIFFUSE: [f32; 3] = [0.20, 0.21, 0.23];
const STRUCT_AMBIENT: [f32; 3] = [0.55, 0.55, 0.55];
/// Radius of the 3D glow shell around a lamp (about 0.6 m across the lamp
/// head before the LOD scaling): a real 3D sphere, scaled per frame by
/// `poses_with_lod` so that distant lights never fall below a couple of
/// pixels on high-resolution monitors (no point sprites).
const GLOW_RADIUS: f32 = 0.62;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum LampColor {
    White,
    Green,
    Red,
    Yellow,
}

impl LampColor {
    fn rgb(self) -> [f32; 3] {
        match self {
            LampColor::White => LAMP_WHITE,
            LampColor::Green => LAMP_GREEN,
            LampColor::Red => LAMP_RED,
            LampColor::Yellow => LAMP_YELLOW,
        }
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub fixtures: usize,
    pub edge: usize,
    pub centerline: usize,
    pub threshold: usize,
    pub tdz: usize,
    pub papi: usize,
    pub reil: usize,
    /// Approach lighting system fixtures (C233).
    pub approach: usize,
    /// Sequenced flasher ("rabbit") lamps (C233).
    pub flashers: usize,
    /// Helipad perimeter lamps (C233).
    pub helipad: usize,
    /// VASI lamp fixtures (C234).
    pub vasi: usize,
    /// Wig-wag (runway guard) lamps (C234).
    pub wigwag: usize,
}

/// Base emission of one mesh (zero for the structure), plus the world-space
/// centre/radius and angular frame for the LOD, angle and distance response.
#[derive(Clone, Copy, Debug)]
pub struct LampMesh {
    pub emission: [f32; 3],
    pub center: [f32; 3],
    pub radius: f32,
    pub class: LightClass,
    /// Local vertical at the lamp (world scene frame).
    pub up: [f32; 3],
    /// Horizontal unit vector toward the approach (used by PAPI/VASI azimuth).
    pub aim: [f32; 3],
}

/// One PAPI box: its mesh index and the geometry needed to choose red/white.
#[derive(Clone, Copy, Debug)]
pub struct PapiUnit {
    pub mesh: usize,
    pub lat: f64,
    pub lon: f64,
    pub elev_m: f64,
    pub transition_deg: f64,
}

impl PapiUnit {
    /// Emission of this box in the given frame poses.
    pub fn emission(&self, poses: &[MeshPose]) -> [f32; 3] {
        poses.get(self.mesh).map(|p| p.emission).unwrap_or([0.0; 3])
    }
}

/// One REIL pair (both lamps of one runway end flash together).
#[derive(Clone, Copy, Debug)]
pub struct ReilUnit {
    pub mesh: usize,
    pub phase: f32,
}

impl ReilUnit {
    /// Emission of the pair in the given frame poses.
    pub fn emission(&self, poses: &[MeshPose]) -> [f32; 3] {
        poses.get(self.mesh).map(|p| p.emission).unwrap_or([0.0; 3])
    }
}

/// One sequenced-flasher lamp: `index` 0 is the outermost, 4 the innermost
/// (the flash runs toward the threshold).
#[derive(Clone, Copy, Debug)]
pub struct FlasherUnit {
    pub mesh: usize,
    pub index: usize,
}

impl FlasherUnit {
    /// Emission of this flasher in the given frame poses.
    pub fn emission(&self, poses: &[MeshPose]) -> [f32; 3] {
        poses.get(self.mesh).map(|p| p.emission).unwrap_or([0.0; 3])
    }
}

/// One wig-wag lamp: `side` 0 and 1 flash alternately (runway guard lights).
#[derive(Clone, Copy, Debug)]
pub struct WigWagUnit {
    pub mesh: usize,
    pub side: u8,
}

impl WigWagUnit {
    /// Emission of this lamp in the given frame poses.
    pub fn emission(&self, poses: &[MeshPose]) -> [f32; 3] {
        poses.get(self.mesh).map(|p| p.emission).unwrap_or([0.0; 3])
    }
}

/// Airport lights in the scenery frame, with what the viewer needs to drive
/// them (day/night, PAPI/VASI colours, REIL/wig-wag/approach flashing).
pub struct AirportLights {
    pub scene: Scene,
    pub lamps: Vec<LampMesh>,
    pub papis: Vec<PapiUnit>,
    pub reils: Vec<ReilUnit>,
    pub flashers: Vec<FlasherUnit>,
    pub wigwags: Vec<WigWagUnit>,
    pub stats: Stats,
}

impl AirportLights {
    pub fn is_empty(&self) -> bool {
        self.scene.meshes.is_empty()
    }

    /// Per-mesh poses for the frame: `gate` is the light gate (0 by day and
    /// at night, 1 at full night, the viewer's brightness multiplier may push
    /// it above 1), `viewer` is the geodetic eye/aircraft position for the
    /// PAPI sectors, `time_s` drives the REIL (1 Hz) and approach flashers.
    pub fn poses(&self, gate: f32, viewer: Option<(f64, f64, f64)>, time_s: f32) -> Vec<MeshPose> {
        self.poses_with_lod(gate, viewer, time_s, None, 0.0)
    }

    /// Distance LOD with the default angle table and no distance reduction.
    pub fn poses_with_lod(
        &self,
        gate: f32,
        viewer: Option<(f64, f64, f64)>,
        time_s: f32,
        eye_scene: Option<[f32; 3]>,
        min_angle_rad: f32,
    ) -> Vec<MeshPose> {
        self.poses_with_settings(
            gate,
            viewer,
            time_s,
            eye_scene,
            min_angle_rad,
            0.0,
            &LightAngles::default(),
        )
    }

    /// Full per-frame poses: day/night gate, PAPI/VASI colours, REIL/flasher/
    /// wig-wag timing, the regulator angle table (`angles`) with the local
    /// floor visible from above, the distance reduction coefficient and the
    /// 3D glow-shell LOD scale.
    #[allow(clippy::too_many_arguments)]
    pub fn poses_with_settings(
        &self,
        gate: f32,
        viewer: Option<(f64, f64, f64)>,
        time_s: f32,
        eye_scene: Option<[f32; 3]>,
        min_angle_rad: f32,
        distance_reduction: f32,
        angles: &LightAngles,
    ) -> Vec<MeshPose> {
        let gate = gate.max(0.0);
        let mut poses = vec![MeshPose::default(); self.scene.meshes.len()];
        for (i, lamp) in self.lamps.iter().enumerate() {
            if let Some(pose) = poses.get_mut(i) {
                pose.emission = lamp.emission.map(|v| v * gate);
            }
        }
        // PAPI/VASI: colour from the viewing angle in the lamp's vertical
        // plane (ICAO Annex 14, 5.3.5): white above the unit's transition
        // angle, red below; the four boxes are spaced 20' so the glide path
        // shows 2 white + 2 red. With a scene eye (UFO, cockpit, orbit camera)
        // this is literally the viewpoint angle; the geodetic viewer is the
        // fallback for callers that only have lat/lon/alt.
        for papi in &self.papis {
            let angle_deg: f64 = if let Some(eye) = eye_scene {
                let Some(lamp) = self.lamps.get(papi.mesh) else {
                    continue;
                };
                let center = Vec3::from_array(lamp.center);
                let up = Vec3::from_array(lamp.up).normalize_or(Vec3::Y);
                let aim = Vec3::from_array(lamp.aim);
                let aim_h = (aim - up * aim.dot(up)).normalize_or(aim);
                let rel = Vec3::from_array(eye) - center;
                let dz = rel.dot(up);
                let horizontal = rel - up * dz;
                let along = horizontal.dot(aim_h);
                // ICAO Annex 14: transition angles are measured in the vertical
                // plane through the approach direction; project onto that axis
                // (when the observer is behind the boxes, fall back to distance).
                let angle_deg = if along > 1.0 {
                    dz.atan2(along).to_degrees()
                } else {
                    dz.atan2(horizontal.length().max(1e-3)).to_degrees()
                };
                f64::from(angle_deg)
            } else if let Some((lat, lon, alt)) = viewer {
                let d = distance_m(papi.lat, papi.lon, lat, lon).max(1.0);
                (alt - papi.elev_m).atan2(d).to_degrees()
            } else {
                f64::NAN
            };
            let white = angle_deg.is_finite() && angle_deg > papi.transition_deg;
            let rgb = if white { LAMP_WHITE } else { LAMP_RED };
            if let Some(pose) = poses.get_mut(papi.mesh) {
                pose.emission = rgb.map(|v| v * EMISSIVE_GAIN * gate);
            }
        }
        for reil in &self.reils {
            let on = (time_s + reil.phase).rem_euclid(1.0) < 0.5;
            if let Some(pose) = poses.get_mut(reil.mesh) {
                pose.emission = if on {
                    LAMP_WHITE.map(|v| v * EMISSIVE_GAIN * gate)
                } else {
                    [0.0; 3]
                };
            }
        }
        // Sequenced flashers: 5 lamps run from the outer one toward the
        // threshold once per second, 60 ms apart, 120 ms each.
        let cycle = time_s.rem_euclid(1.0);
        for flasher in &self.flashers {
            let start = flasher.index as f32 * 0.06;
            let on = cycle >= start && cycle < start + 0.12;
            if let Some(pose) = poses.get_mut(flasher.mesh) {
                pose.emission = if on {
                    LAMP_WHITE.map(|v| v * EMISSIVE_GAIN * gate)
                } else {
                    [0.0; 3]
                };
            }
        }
        // Wig-wag runway guard lights: alternating yellow, 1 Hz.
        let half = time_s.rem_euclid(1.0) < 0.5;
        for w in &self.wigwags {
            let on = half == (w.side == 0);
            if let Some(pose) = poses.get_mut(w.mesh) {
                pose.emission = if on {
                    LAMP_YELLOW.map(|v| v * EMISSIVE_GAIN * gate)
                } else {
                    [0.0; 3]
                };
            }
        }
        if let Some(eye) = eye_scene {
            let eye = Vec3::from_array(eye);
            for (i, lamp) in self.lamps.iter().enumerate() {
                if lamp.radius <= 0.0 || poses[i].emission == [0.0; 3] {
                    continue;
                }
                let center = Vec3::from_array(lamp.center);
                let to_eye = eye - center;
                let dist = to_eye.length().max(1.0);
                let vhat = to_eye / dist;
                let up = Vec3::from_array(lamp.up).normalize_or(Vec3::Y);
                let elev_deg = vhat.dot(up).clamp(-1.0, 1.0).asin().to_degrees();
                let h = vhat - up * vhat.dot(up);
                let az_deg = if h.length_squared() > 1e-8 {
                    let aim = Vec3::from_array(lamp.aim);
                    let a = (aim - up * aim.dot(up)).normalize_or(aim);
                    h.normalize().dot(a).clamp(-1.0, 1.0).acos().to_degrees()
                } else {
                    0.0
                };
                let rule = angles.rule(lamp.class);
                let angular = angle_factor(elev_deg, az_deg, &rule);
                let distance = distance_factor(distance_reduction, dist);
                let factor = angular * distance;
                poses[i].emission = poses[i].emission.map(|v| v * factor);
                if min_angle_rad > 0.0 {
                    let target_diameter = min_angle_rad * dist;
                    let scale = (target_diameter / (2.0 * lamp.radius)).clamp(1.0, 96.0);
                    if scale > 1.001 {
                        poses[i].model = Mat4::from_translation(center)
                            * Mat4::from_scale(Vec3::splat(scale))
                            * Mat4::from_translation(-center);
                    }
                }
            }
        }
        poses
    }
}

mod builder;
mod models;
mod settings;
#[cfg(test)]
mod tests;

use builder::{Builder, PendingPapi};
pub use models::{LightModels, ModelKind, ModelMesh};
pub use settings::{
    AngleRule, DEFAULT_DISTANCE_REDUCTION, LightAngles, LightClass, angle_factor, distance_factor,
};
impl<'a> Builder<'a> {
    fn finish(self) -> AirportLights {
        let mut scene = Scene::new();
        let mut lamps = Vec::new();
        if !self.structure.is_empty() {
            scene.push(scene_mesh(
                self.structure,
                "airport_lights_structure",
                Material {
                    name: "airport_lights_structure".into(),
                    diffuse: STRUCT_DIFFUSE,
                    ambient: STRUCT_AMBIENT,
                    emissive: [0.0; 3],
                    specular: [0.25; 3],
                    shininess: 24.0,
                    opacity: 1.0,
                },
                Blend::Opaque,
            ));
            lamps.push(LampMesh {
                emission: [0.0; 3],
                center: [0.0; 3],
                radius: 0.0,
                class: LightClass::Runway,
                up: [0.0, 1.0, 0.0],
                aim: [1.0, 0.0, 0.0],
            });
        }
        for (idx, shell) in self.glow.into_iter().enumerate() {
            if shell.buf.is_empty() {
                continue;
            }
            scene.push(scene_mesh(
                shell.buf,
                &format!("airport_lights_glow_{idx}"),
                additive_material(shell.rgb),
                Blend::Additive,
            ));
            lamps.push(LampMesh {
                emission: shell.rgb.map(|v| v * EMISSIVE_GAIN),
                center: shell.center.to_array(),
                radius: shell.radius,
                class: shell.class,
                up: shell.up.to_array(),
                aim: shell.aim.to_array(),
            });
        }
        let mut dyn_mesh = Vec::with_capacity(self.dynamic.len());
        for (idx, dm) in self.dynamic.into_iter().enumerate() {
            let mesh_index = scene.meshes.len();
            scene.push(scene_mesh(
                dm.buf,
                &format!("airport_lights_dyn_{idx}"),
                additive_material(dm.rgb),
                Blend::Additive,
            ));
            lamps.push(LampMesh {
                emission: dm.rgb.map(|v| v * EMISSIVE_GAIN),
                center: dm.center.to_array(),
                radius: dm.radius,
                class: dm.class,
                up: dm.up.to_array(),
                aim: dm.aim.to_array(),
            });
            dyn_mesh.push(mesh_index);
        }
        let papis = self
            .papis_pending
            .into_iter()
            .map(|p| PapiUnit {
                mesh: dyn_mesh.get(p.dyn_id).copied().unwrap_or(0),
                lat: p.lat,
                lon: p.lon,
                elev_m: p.elev_m,
                transition_deg: p.transition_deg,
            })
            .collect();
        let reils = self
            .reils_dyn
            .iter()
            .map(|&dyn_id| ReilUnit {
                mesh: dyn_mesh.get(dyn_id).copied().unwrap_or(0),
                phase: 0.0,
            })
            .collect();
        let flashers = self
            .flashers_pending
            .into_iter()
            .map(|f| FlasherUnit {
                mesh: dyn_mesh.get(f.dyn_id).copied().unwrap_or(0),
                index: f.index,
            })
            .collect();
        let wigwags = self
            .wigwags_pending
            .into_iter()
            .map(|w| WigWagUnit {
                mesh: dyn_mesh.get(w.dyn_id).copied().unwrap_or(0),
                side: w.side,
            })
            .collect();
        scene.recompute_bounds();
        AirportLights {
            scene,
            lamps,
            papis,
            reils,
            flashers,
            wigwags,
            stats: self.stats,
        }
    }
}

/// Build the 3D airport lights of the airports around the aircraft, using the
/// procedural fixtures (no external models).
pub fn build(
    airports: &[Airport],
    origin: [f64; 3],
    ground: &dyn Fn(f64, f64) -> Option<f64>,
) -> AirportLights {
    build_with_models(airports, origin, ground, &LightModels::default())
}

/// Build using the replaceable fixture models in `models` (missing slots fall
/// back to the procedural 3D fixtures).
pub fn build_with_models(
    airports: &[Airport],
    origin: [f64; 3],
    ground: &dyn Fn(f64, f64) -> Option<f64>,
    models: &LightModels,
) -> AirportLights {
    let mut b = Builder::new(origin, ground, models);
    for apt in airports {
        b.fallback_elev = apt.elevation_m;
        for r in &apt.runways {
            // Each physical runway appears twice (one row per landing
            // direction): keep the end with heading < 180° and pair it with
            // its reciprocal record.
            if r.heading_deg >= 180.0 {
                continue;
            }
            let far = direct_geod(r.lat, r.lon, r.heading_deg, r.length_m);
            let recip = find_reciprocal(apt, r, far);
            add_runway(&mut b, apt, r, recip);
        }
        for hp in &apt.helipads {
            add_helipad(&mut b, hp);
        }
        // Wig-wags are not tied to a runway record: row 21 code 6, global.
        for papi in apt.papis.iter().filter(|p| p.code == 6) {
            let h = b.height(papi.lat, papi.lon);
            b.wig_wag(papi.lat, papi.lon, h, papi.heading_deg);
        }
    }
    b.finish()
}
