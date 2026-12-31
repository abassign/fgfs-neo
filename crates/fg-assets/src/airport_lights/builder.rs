//! Builder methods for the 3D airport light fixtures (C232-C235): 3D fixture
//! bodies, glow spheres (each one its own mesh for the distance LOD scale) and
//! dynamic meshes for PAPI/VASI/REIL/flashers/wig-wags.

use fg_scene::geo::{direct_geod, geod_to_scene64};
use glam::Vec3;

use super::geom::{Buf, Frame, frame_at};
use super::{
    GLOW_RADIUS, LAMP_WHITE, LAMP_YELLOW, LampColor, LightClass, LightModels, ModelKind, Stats,
};

pub(super) struct Builder<'a> {
    pub(super) origin: [f64; 3],
    pub(super) ground: &'a dyn Fn(f64, f64) -> Option<f64>,
    models: &'a LightModels,
    pub(super) fallback_elev: f64,
    pub(super) structure: Buf,
    pub(super) glow: Vec<GlowShell>,
    pub(super) dynamic: Vec<DynamicMesh>,
    pub(super) papis_pending: Vec<PendingPapi>,
    pub(super) reils_dyn: Vec<usize>,
    pub(super) flashers_pending: Vec<PendingFlasher>,
    pub(super) wigwags_pending: Vec<PendingWigWag>,
    pub(super) stats: Stats,
}

pub(super) struct PendingPapi {
    pub(super) dyn_id: usize,
    pub(super) lat: f64,
    pub(super) lon: f64,
    pub(super) elev_m: f64,
    pub(super) transition_deg: f64,
}

pub(super) struct PendingFlasher {
    pub(super) dyn_id: usize,
    pub(super) index: usize,
}

pub(super) struct PendingWigWag {
    pub(super) dyn_id: usize,
    pub(super) side: u8,
}

pub(super) struct GlowShell {
    pub(super) buf: Buf,
    pub(super) rgb: [f32; 3],
    pub(super) center: Vec3,
    pub(super) radius: f32,
    pub(super) class: LightClass,
    pub(super) up: Vec3,
    pub(super) aim: Vec3,
}

pub(super) struct DynamicMesh {
    pub(super) buf: Buf,
    pub(super) rgb: [f32; 3],
    pub(super) center: Vec3,
    pub(super) radius: f32,
    pub(super) class: LightClass,
    pub(super) up: Vec3,
    pub(super) aim: Vec3,
}

impl<'a> Builder<'a> {
    pub(super) fn new(
        origin: [f64; 3],
        ground: &'a dyn Fn(f64, f64) -> Option<f64>,
        models: &'a LightModels,
    ) -> Self {
        Self {
            origin,
            ground,
            models,
            fallback_elev: 0.0,
            structure: Buf::default(),
            glow: Vec::new(),
            dynamic: Vec::new(),
            papis_pending: Vec::new(),
            reils_dyn: Vec::new(),
            flashers_pending: Vec::new(),
            wigwags_pending: Vec::new(),
            stats: Stats::default(),
        }
    }

    pub(super) fn pos(&self, lat: f64, lon: f64, alt_m: f64) -> Vec3 {
        let p = geod_to_scene64(self.origin, lat, lon, alt_m);
        Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
    }

    pub(super) fn height(&self, lat: f64, lon: f64) -> f64 {
        (self.ground)(lat, lon).unwrap_or(self.fallback_elev)
    }

    /// Append a replaceable fixture model (AC3D, FG axes: X south, Y east,
    /// Z up) at `pos` aligned with the fixture heading frame; returns the
    /// model top height for the glow sphere, or `None` if that model slot is
    /// empty (caller draws its procedural fixture).
    pub(super) fn place_model(
        &mut self,
        kind: ModelKind,
        grass: bool,
        elevated: bool,
        pos: Vec3,
        f: Frame,
    ) -> Option<f32> {
        let template = self.models.select(kind, grass, elevated)?;
        let base = self.structure.positions.len() as u32;
        let world = |p: [f32; 3]| pos + f.fwd * (-p[0]) + f.right * p[1] + f.up * p[2];
        let dir = |v: [f32; 3]| (f.fwd * (-v[0]) + f.right * v[1] + f.up * v[2]).normalize_or(f.up);
        for (i, p) in template.positions.iter().enumerate() {
            self.structure.positions.push(world(*p).to_array());
            self.structure
                .normals
                .push(dir(template.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0])).to_array());
            self.structure
                .uvs
                .push(template.uvs.get(i).copied().unwrap_or([0.0, 0.0]));
        }
        for idx in &template.indices {
            self.structure.indices.push(base.saturating_add(*idx));
        }
        Some(template.top_m)
    }

    fn add_glow(
        &mut self,
        class: LightClass,
        color: LampColor,
        center: Vec3,
        radius: f32,
        up: Vec3,
        aim: Vec3,
    ) {
        let mut buf = Buf::default();
        buf.sphere(center, radius);
        self.glow.push(GlowShell {
            buf,
            rgb: color.rgb(),
            center,
            radius,
            class,
            up,
            aim,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn push_dynamic(
        &mut self,
        buf: Buf,
        rgb: [f32; 3],
        class: LightClass,
        center: Vec3,
        radius: f32,
        up: Vec3,
        aim: Vec3,
    ) -> usize {
        let id = self.dynamic.len();
        self.dynamic.push(DynamicMesh {
            buf,
            rgb,
            center,
            radius,
            class,
            up,
            aim,
        });
        id
    }

    /// Elevated edge/threshold/TDZ lamp: pole + lens glow shell.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pole_lamp(
        &mut self,
        lat: f64,
        lon: f64,
        alt_m: f64,
        heading: f64,
        color: LampColor,
        class: LightClass,
        grass: bool,
    ) {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let kind = if class == LightClass::Approach {
            ModelKind::Approach
        } else {
            ModelKind::Edge
        };
        let top = self.place_model(kind, grass, true, pos, f);
        let lens_z = if let Some(top) = top {
            (top * 0.92).max(0.12)
        } else {
            // Procedural: base flange, slender pole and lamp head with a visor.
            self.structure.cylinder(pos, f, 0.18, 0.05, 8);
            self.structure.cylinder(pos + up * 0.05, f, 0.075, 0.32, 6);
            self.structure.box_axes(
                pos + up * 0.41,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.13, 0.09, 0.13),
            );
            self.structure.box_axes(
                pos + up * 0.50 + f.right * 0.05,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.16, 0.025, 0.16),
            );
            0.50
        };
        self.add_glow(
            class,
            color,
            pos + up * lens_z,
            GLOW_RADIUS * 0.55,
            up,
            f.fwd,
        );
        self.stats.fixtures += 1;
    }

    /// Inset centreline/TDZ lamp: low base + glow shell just above ground.
    pub(super) fn inset_lamp(
        &mut self,
        lat: f64,
        lon: f64,
        alt_m: f64,
        heading: f64,
        color: LampColor,
        class: LightClass,
    ) {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let kind = if class == LightClass::Helipad {
            ModelKind::Helipad
        } else {
            ModelKind::Centerline
        };
        let lens_z = if let Some(top) = self.place_model(kind, false, false, pos, f) {
            (top * 0.9).max(0.05)
        } else {
            // Procedural: metal ring, dark recess and lens dome.
            self.structure.cylinder(pos, f, 0.24, 0.045, 10);
            self.structure.cylinder(pos + up * 0.045, f, 0.17, 0.025, 8);
            0.17
        };
        self.add_glow(
            class,
            color,
            pos + up * lens_z,
            GLOW_RADIUS * 0.42,
            up,
            f.fwd,
        );
        self.stats.fixtures += 1;
    }

    /// Threshold bar unit: green lens facing the approach, red facing the
    /// runway, in a small 3D housing.
    pub(super) fn threshold_lamp(&mut self, lat: f64, lon: f64, alt_m: f64, heading: f64) {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let lens_z = if let Some(top) = self.place_model(ModelKind::Threshold, false, true, pos, f)
        {
            (top * 0.88).max(0.10)
        } else {
            self.structure.box_axes(
                pos + up * 0.20,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.18, 0.20, 0.11),
            );
            0.46
        };
        for (color, sign) in [(LampColor::Green, -1.0), (LampColor::Red, 1.0)] {
            let c = pos + up * lens_z + f.fwd * (sign * 0.40);
            self.add_glow(LightClass::Runway, color, c, GLOW_RADIUS * 0.46, up, f.fwd);
        }
        self.stats.fixtures += 1;
    }

    /// One-sided bar lamp (threshold green facing the approach or runway-end
    /// red facing the runway), used when the threshold is displaced.
    pub(super) fn bar_lamp(
        &mut self,
        lat: f64,
        lon: f64,
        alt_m: f64,
        heading: f64,
        color: LampColor,
        sign: f32,
    ) {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let lens_z = if let Some(top) = self.place_model(ModelKind::Threshold, false, true, pos, f)
        {
            (top * 0.88).max(0.10)
        } else {
            self.structure.box_axes(
                pos + up * 0.20,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.18, 0.20, 0.11),
            );
            0.46
        };
        let c = pos + up * lens_z + f.fwd * (sign * 0.36);
        self.add_glow(LightClass::Runway, color, c, GLOW_RADIUS * 0.46, up, f.fwd);
        self.stats.fixtures += 1;
    }

    /// PAPI box: 3D housing, approach-facing lens (its own additive mesh so
    /// the colour can be updated per frame).
    pub(super) fn papi_box(&mut self, lat: f64, lon: f64, alt_m: f64, heading: f64) -> usize {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let lens = if let Some(top) = self.place_model(ModelKind::Papi, false, true, pos, f) {
            pos + up * (top * 0.82).max(0.10) - f.fwd * 0.20
        } else {
            self.structure.box_axes(
                pos + up * 0.35,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.65, 0.32, 0.20),
            );
            self.structure.cylinder(pos, f, 0.08, 0.35, 5);
            pos + up * 0.42 - f.fwd * 0.26
        };
        let radius = GLOW_RADIUS * 0.62;
        let mut buf = Buf::default();
        buf.sphere(lens, radius);
        let dyn_id = self.push_dynamic(buf, LAMP_WHITE, LightClass::Papi, lens, radius, up, -f.fwd);
        self.stats.fixtures += 1;
        self.stats.papi += 1;
        dyn_id
    }

    /// REIL pair at one runway end: two fixtures either side of the threshold,
    /// one additive mesh (they flash together).
    pub(super) fn reil_pair(
        &mut self,
        clat: f64,
        clon: f64,
        alt_m: f64,
        heading: f64,
        lateral: f64,
    ) {
        let mut buf = Buf::default();
        let radius = GLOW_RADIUS * 0.55;
        let mut centers = Vec::new();
        let group_frame = frame_at(clat, clon, heading);
        for sign in [-1.0, 1.0] {
            let (lat, lon) = direct_geod(clat, clon, heading + 90.0, sign * lateral);
            let pos = self.pos(lat, lon, alt_m);
            let f = frame_at(lat, lon, heading);
            let up = f.up;
            let lens_z = if let Some(top) = self.place_model(ModelKind::Reil, false, true, pos, f) {
                (top * 0.92).max(0.15)
            } else {
                self.structure.cylinder(pos, f, 0.15, 0.05, 8);
                self.structure.cylinder(pos + up * 0.05, f, 0.06, 0.45, 6);
                self.structure.box_axes(
                    pos + up * 0.54,
                    f.right,
                    up,
                    f.fwd,
                    Vec3::new(0.12, 0.08, 0.12),
                );
                0.58
            };
            let c = pos + up * lens_z;
            buf.sphere(c, radius);
            centers.push(c);
        }
        let center = (centers[0] + centers[1]) * 0.5;
        let group_radius = (centers[0] - centers[1]).length() * 0.5 + radius;
        let dyn_id = self.push_dynamic(
            buf,
            LAMP_WHITE,
            LightClass::Reil,
            center,
            group_radius,
            group_frame.up,
            group_frame.fwd,
        );
        self.stats.fixtures += 2;
        self.stats.reil += 1;
        self.reils_dyn.push(dyn_id);
    }

    /// One sequenced-flasher lamp of an approach lighting system: a 3D pole
    /// plus its own additive glow mesh (the sequence needs per-frame poses).
    pub(super) fn flasher(&mut self, lat: f64, lon: f64, alt_m: f64, heading: f64, index: usize) {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let lens_z = if let Some(top) = self.place_model(ModelKind::Flasher, false, true, pos, f) {
            (top * 0.92).max(0.15)
        } else {
            self.structure.cylinder(pos, f, 0.16, 0.05, 8);
            self.structure.cylinder(pos + up * 0.05, f, 0.06, 0.55, 6);
            self.structure.box_axes(
                pos + up * 0.64,
                f.right,
                up,
                f.fwd,
                Vec3::new(0.13, 0.08, 0.13),
            );
            0.66
        };
        let center = pos + up * lens_z;
        let radius = GLOW_RADIUS * 0.56;
        let mut buf = Buf::default();
        buf.sphere(center, radius);
        let dyn_id = self.push_dynamic(
            buf,
            LAMP_WHITE,
            LightClass::Approach,
            center,
            radius,
            up,
            f.fwd,
        );
        self.stats.fixtures += 1;
        self.stats.flashers += 1;
        self.flashers_pending.push(PendingFlasher { dyn_id, index });
    }

    /// VASI bar: three lamp boxes in a row plus one additive glow mesh (the
    /// bar turns red/white as a unit like a PAPI box).
    pub(super) fn vasi_bar(&mut self, lat: f64, lon: f64, alt_m: f64, heading: f64) -> usize {
        let pos = self.pos(lat, lon, alt_m);
        let f = frame_at(lat, lon, heading);
        let up = f.up;
        let mut buf = Buf::default();
        let radius = GLOW_RADIUS * 0.40;
        let mut centers = Vec::new();
        if let Some(top) = self.place_model(ModelKind::Vasi, false, true, pos, f) {
            let z = (top * 0.9).max(0.12);
            for off in [-2.5, 0.0, 2.5] {
                let c = pos + up * z + f.right * off;
                buf.sphere(c, radius);
                centers.push(c);
            }
        } else {
            self.structure.box_axes(
                pos + up * 0.32,
                f.right,
                up,
                f.fwd,
                Vec3::new(1.7, 0.28, 0.18),
            );
            self.structure.cylinder(pos, f, 0.07, 0.32, 5);
            for off in [-2.5, 0.0, 2.5] {
                let p = pos + up * 0.46 + f.right * off;
                self.structure
                    .box_axes(p, f.right, up, f.fwd, Vec3::new(0.22, 0.16, 0.12));
                let c = p - f.fwd * 0.20;
                buf.sphere(c, radius);
                centers.push(c);
            }
        }
        let center = (centers[0] + centers[1] + centers[2]) / 3.0;
        let group_radius = centers
            .iter()
            .map(|c| (*c - center).length())
            .fold(0.0f32, f32::max)
            + radius;
        let dyn_id = self.push_dynamic(
            buf,
            LAMP_WHITE,
            LightClass::Papi,
            center,
            group_radius,
            up,
            -f.fwd,
        );
        self.stats.fixtures += 3;
        self.stats.vasi += 3;
        dyn_id
    }

    /// Wig-wag (runway guard lights): two amber lamps 2.4 m apart, each its
    /// own additive mesh so they can flash alternately.
    pub(super) fn wig_wag(&mut self, lat: f64, lon: f64, alt_m: f64, heading: f64) {
        for (side, off) in [(0u8, -1.2), (1u8, 1.2)] {
            let (plat, plon) = direct_geod(lat, lon, heading + 90.0, off);
            let pos = self.pos(plat, plon, alt_m);
            let fpt = frame_at(plat, plon, heading);
            let lens_z =
                if let Some(top) = self.place_model(ModelKind::WigWag, false, true, pos, fpt) {
                    (top * 0.92).max(0.12)
                } else {
                    self.structure.cylinder(pos, fpt, 0.14, 0.04, 8);
                    self.structure
                        .cylinder(pos + fpt.up * 0.04, fpt, 0.055, 0.45, 6);
                    self.structure.box_axes(
                        pos + fpt.up * 0.53,
                        fpt.right,
                        fpt.up,
                        fpt.fwd,
                        Vec3::new(0.10, 0.07, 0.10),
                    );
                    0.56
                };
            let center = pos + fpt.up * lens_z;
            let radius = GLOW_RADIUS * 0.48;
            let mut buf = Buf::default();
            buf.sphere(center, radius);
            let dyn_id = self.push_dynamic(
                buf,
                LAMP_YELLOW,
                LightClass::WigWag,
                center,
                radius,
                fpt.up,
                fpt.fwd,
            );
            self.wigwags_pending.push(PendingWigWag { dyn_id, side });
            self.stats.fixtures += 1;
            self.stats.wigwag += 1;
        }
    }
}
