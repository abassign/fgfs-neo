//! The temporal accumulation pass: pipeline, jitter sequence and how stale the
//! history is (C97, the temporal class).
//!
//! FG reference: none — this is our own accumulation pass (`shaders/taa.wgsl`),
//! which has no motion vectors: the history is sampled at the same UV.
//!
//! Contract
//! --------
//! * input: the camera of the current frame and the size of the internal HDR
//!   target; the previous frame's un-jittered `view_proj` is remembered here.
//! * output: the largest screen-space displacement, in pixels, of the geometry
//!   1 m / 10 m / 100 m along the view axis. The closest sample dominates and is
//!   where the cockpit panels live (engraved layers 0.55 mm apart), so it is the
//!   honest measure of "how far the history has been left behind".
//! * invariant: `f32::INFINITY` until the first frame has been recorded or after
//!   [`MotionGate::reset`]: with no history the caller must not blend one in.
//!
//! Why it exists: while the camera moves, a stale history averaged into the
//! current frame makes two coplanar panel layers appear *blended into each
//! other* — the "mixing" seen while taxiing. Variance clipping does not help,
//! because the 3x3 window of the current frame already contains both layers.
//! Measured (G91 cockpit, 1200x800, 13 frames, 0.02 m/frame): 4.159% of the
//! pixels more than 20 levels away from a sharp render before the gate, 0.754%
//! after — the still level is 0.628%. Details in `docs/world-precision.md` §9.
//!
//! Supported: any camera motion (translation, rotation, both).
//! Not supported: acquiring motion of *animated geometry* with a still camera
//! (needles, rotors): the gate only sees the camera, so those still ghost.

use std::cell::Cell;

use glam::{Mat4, Vec3};

use crate::Camera;

/// The TAA shader (`shaders/taa.wgsl`).
pub const SHADER: &str = include_str!("../../../shaders/taa.wgsl");

/// Distances along the view axis used to sample the displacement, metres.
const SAMPLE_DISTANCES: [f32; 3] = [1.0, 10.0, 100.0];

/// Remembers the previous pose and reports the history's staleness.
#[derive(Debug, Default)]
pub struct MotionGate {
    prev_view_proj: Cell<Option<Mat4>>,
}

impl MotionGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the previous pose: the next [`MotionGate::update`] reports an
    /// infinite displacement (no history may be blended in).
    pub fn reset(&self) {
        self.prev_view_proj.set(None);
    }

    /// Displacement of the current pose against the one recorded last time, in
    /// pixels of a `width` x `height` target. Also records the current pose.
    ///
    /// The *un-jittered* matrix must be passed (`Camera::view_proj`): the
    /// sub-pixel TAA jitter is not motion.
    pub fn update(&self, camera: &Camera, width: u32, height: u32) -> f32 {
        let Some(prev) = self.prev_view_proj.get() else {
            self.prev_view_proj.set(Some(camera.view_proj));
            return f32::INFINITY;
        };
        let half = Vec3::new(width.max(1) as f32, height.max(1) as f32, 0.0) * 0.5;
        let mut max_px = 0.0f32;
        for d in SAMPLE_DISTANCES {
            let p = camera.eye + camera.forward * d;
            if let (Some(a), Some(b)) = (ndc(&prev, p), ndc(&camera.view_proj, p)) {
                max_px = max_px.max(((a - b) * half).length());
            }
        }
        self.prev_view_proj.set(Some(camera.view_proj));
        max_px
    }
}

fn ndc(m: &Mat4, p: Vec3) -> Option<Vec3> {
    let c = *m * p.extend(1.0);
    if c.w.abs() < 1e-9 {
        return None;
    }
    Some(Vec3::new(c.x / c.w, c.y / c.w, 0.0))
}

/// Bind group of the pass: current frame, history, sampler, parameters.
pub fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    current: &wgpu::TextureView,
    previous: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    params: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("taa"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(current),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(previous),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: params.as_entire_binding(),
            },
        ],
    })
}

/// Fullscreen blend pipeline (no depth, replace).
pub fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("taa layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("taa"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Halton sequence value in [0,1) for the sub-pixel jitter.
pub fn halton(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera(eye: Vec3) -> Camera {
        Camera::look_dir(eye, Vec3::NEG_Z, Vec3::Y, 45.0, 1.0, 0.05, 10_000.0)
    }

    #[test]
    fn no_history_is_infinite() {
        let gate = MotionGate::new();
        let px = gate.update(&camera(Vec3::ZERO), 1920, 1080);
        assert!(px.is_infinite(), "no history yet: {px}");
    }

    #[test]
    fn same_pose_is_zero() {
        let gate = MotionGate::new();
        let c = camera(Vec3::ZERO);
        gate.update(&c, 1920, 1080);
        assert_eq!(gate.update(&c, 1920, 1080), 0.0);
    }

    #[test]
    fn a_metre_of_sideways_step_is_dozens_of_pixels() {
        // 1 m sideways with the nearest sample 1 m ahead: tan(45 deg) of the
        // half-width is 1 m, so the step is about a half image: >= 0.5 * width.
        let gate = MotionGate::new();
        gate.update(&camera(Vec3::ZERO), 1000, 1000);
        let px = gate.update(&camera(Vec3::new(1.0, 0.0, 0.0)), 1000, 1000);
        assert!(px > 250.0, "a metre at 1 m is huge: {px} px");
    }

    #[test]
    fn two_centimetres_at_the_panel_is_above_one_pixel() {
        // 0.02 m sideways, nearest sample 1 m ahead, 1200 px wide, 45 deg fov:
        // 0.02 rad-ish of the half-width ~ 0.02 * 600 = 12 px. Taxiing speed.
        let gate = MotionGate::new();
        gate.update(&camera(Vec3::ZERO), 1200, 800);
        let px = gate.update(&camera(Vec3::new(0.02, 0.0, 0.0)), 1200, 800);
        assert!(px > 1.0, "the panel moves more than a pixel: {px} px");
    }

    #[test]
    fn reset_forgets_the_pose() {
        let gate = MotionGate::new();
        let c = camera(Vec3::ZERO);
        gate.update(&c, 800, 600);
        assert_eq!(gate.update(&c, 800, 600), 0.0);
        gate.reset();
        assert!(gate.update(&c, 800, 600).is_infinite());
    }
}
