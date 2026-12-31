//! Bench hooks: a camera that moves between accumulated frames.
//!
//! FG reference: none. This exists because the temporal accumulation
//! (`crates/fg-render/src/taa.rs`) has no reprojection, so a **still** render
//! can never show what the live window sees while the camera moves — the
//! engraved panel layers appear blended into each other while taxiing.
//! `--move-per-frame` advances the camera between the frames of one run, so the
//! sharp shot (`--frames 1`) and the moving one land on the same final pose and
//! the pixel diff isolates the history. Measurement and thresholds:
//! `docs/world-precision.md` §9, regression: `scripts/taa-motion-check.sh`.
//!
//! Contract
//! --------
//! * input: the per-frame step in metres (shifted frame) and the frame count.
//! * output: the camera of frame `i`, the last frame being the requested pose.
//! * invariant: frame `frames - 1` is exactly the base pose, so the A/B compares
//!   two renders of the same content.
//!
//! Supported: any step, including zero (the shot is then a converged still).
//! Not supported: changing the orientation per frame (rotation is covered by
//! the per-frame translation of the near geometry, and that is what ghosts).

use anyhow::bail;
use fg_render::Camera;
use glam::Vec3;

/// Camera displacement per accumulated frame, metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraStep(Vec3);

impl CameraStep {
    /// `--move-per-frame dx,dy,dz` (empty = static).
    pub fn parse(values: &[f32]) -> anyhow::Result<Self> {
        match values {
            [] => Ok(Self(Vec3::ZERO)),
            [x, y, z] => Ok(Self(Vec3::new(*x, *y, *z))),
            other => bail!("--move-per-frame: 3 values (dx,dy,dz), got {other:?}"),
        }
    }

    pub fn is_static(&self) -> bool {
        self.0 == Vec3::ZERO
    }

    /// The camera of frame `i` of `frames`: the step is counted back from the
    /// end, so the last frame is the requested pose.
    pub fn camera(&self, base: &Camera, frames: u32, i: u32) -> Camera {
        if self.is_static() {
            return *base;
        }
        let back = (frames - 1 - i) as f32;
        base.translated(-self.0 * back)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam() -> Camera {
        Camera::look_dir(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 45.0, 1.0, 0.05, 1000.0)
    }

    #[test]
    fn empty_is_static() {
        assert!(CameraStep::parse(&[]).unwrap().is_static());
    }

    #[test]
    fn a_wrong_arity_is_an_error() {
        assert!(CameraStep::parse(&[0.1, 0.0]).is_err());
    }

    #[test]
    fn the_last_frame_is_the_requested_pose() {
        let step = CameraStep::parse(&[0.02, 0.0, 0.0]).unwrap();
        let base = cam();
        assert_eq!(step.camera(&base, 13, 12).eye, base.eye);
        assert!((step.camera(&base, 13, 0).eye - base.eye).length() > 0.2);
    }

    #[test]
    fn static_steps_stay_exact() {
        let step = CameraStep::parse(&[]).unwrap();
        let base = cam();
        assert_eq!(step.camera(&base, 5, 0).eye, base.eye);
    }
}
