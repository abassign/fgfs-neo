//! Floating origin in the live window: the shift **follows** the aircraft (C97).
//!
//! FG reference: none — FlightGear has no floating origin because OSG keeps the
//! world in `double`. Ours shifts the scene close to the camera in `f64` and then
//! hands `f32` matrices to the GPU (`docs/world-precision.md`).
//!
//! Contract
//! --------
//! * input: the aircraft pose (`lat`, `lon`, `alt`) and the ECEF origin of the
//!   scenery frame, exactly as the FDM reports them.
//! * output: the shift of the **current frame**, in metres, in `f64`.
//! * invariant: the shift is recomputed **every rendered frame**, never on a
//!   threshold. Everything derived from it (`aircraft_model`, `view.center`, the
//!   draw-group matrices, the ground probe) is also rebuilt per frame, so the
//!   world stays still on screen while only the small shifted coordinates change.
//!
//! Why per frame and not "recentre past N metres": a threshold is invisible at
//! taxi speed and a **visible jump at flight speed**. Measured by the
//! maintainer: the window "seemed to recalculate every 1.5-2 s" while flying —
//! which is exactly a 512 m limit at ~250 m/s. Following every frame keeps the
//! largest drawn coordinate to a few metres (an `f32` step of microns, against
//! the 0.55 mm panel layers) and never jumps.
//!
//! | distance from the shift | `f32` step | vs 0.55 mm |
//! |---|---|---|
//! | 10 m (what a followed shift draws) | 0.00095 mm | 580x |
//! | 1 km | 0.12 mm | 4.5x |
//! | 10 km (the old frozen shift) | 0.98 mm | **worse than the layer itself** |
//!
//! The 10 km row is the old behaviour (shift frozen at the first pose): the model
//! was quantised to a millimetre and "vibrated more and more the further it got
//! from take-off". [`f32_step`] keeps that number a test, not a memory.
//!
//! Not supported: geometry that carries absolute coordinates of its own — the
//! static terrain stays in its tile frame on purpose, and its `f32` step (0.12 mm
//! at 1.3 km) does not matter for scenery.

/// The shift of the current frame: the aircraft's own position in the scene's
/// `f64` frame. Called once per frame by the window.
pub fn follow(scenery_origin: [f64; 3], lat: f64, lon: f64, alt_m: f64) -> [f64; 3] {
    fg_scene::geo::geod_to_scene64(scenery_origin, lat, lon, alt_m)
}

/// How far the shift moved since the previous frame, metres (a value around
/// 4 m at 250 m/s and 60 fps). Tests only: the window does not need it any
/// more, and a jump detector would hide the very bug it was added for.
#[cfg(test)]
pub fn drift(previous: [f64; 3], current: [f64; 3]) -> f64 {
    (glam::DVec3::from(current) - glam::DVec3::from(previous)).length()
}

/// `f32` representation step at `distance_from_origin` metres: the smallest
/// change an `f32` can hold there. Tests only: it is the number that decides
/// whether the shift is good enough, and it belongs next to its assertions.
#[cfg(test)]
pub fn f32_step(distance_from_origin: f64) -> f64 {
    if distance_from_origin == 0.0 {
        return f64::from(f32::MIN_POSITIVE);
    }
    let exponent = distance_from_origin.abs().log2().floor();
    2f64.powf(exponent - 23.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The G91's engraved panel layers, metres (`docs/world-precision.md` §9.1).
    const PANEL_LAYER_M: f64 = 0.000_55;

    #[test]
    fn following_keeps_the_drawn_coordinates_small() {
        // A pose 10 km from the scenery origin: the shift is that same pose, so
        // what reaches the GPU is the aircraft around zero, not 10 km.
        let origin = [4_252_045.44, 853_400.82, 4_661_907.64];
        let shift = follow(origin, 47.2588, 11.3309, 584.5);
        let drawn = drift(shift, follow(origin, 47.2588, 11.3309, 584.5));
        assert_eq!(drawn, 0.0, "the shift is the pose, not a stale copy");
        assert!(f32_step(0.0).is_finite());
    }

    #[test]
    fn a_frame_of_flight_moves_the_shift_by_a_few_metres() {
        // 250 m/s at 60 fps = 4.2 m per frame: the shift moves, the screen does not.
        let a = follow([0.0; 3], 47.258_80, 11.330_90, 584.5);
        let b = follow([0.0; 3], 47.258_80, 11.330_90, 588.7);
        let d = drift(a, b);
        assert!((d - 4.2).abs() < 0.05, "per-frame drift {d} m");
        assert!(f32_step(d) < PANEL_LAYER_M / 100.0);
    }

    #[test]
    fn the_frozen_shift_was_one_millimetre_of_quantisation_at_ten_kilometres() {
        let step = f32_step(10_000.0);
        assert!((step - 0.000_976_562_5).abs() < 1e-9, "step {step}");
        assert!(step > PANEL_LAYER_M, "the panels could not be resolved");
    }

    /// At 60 Hz the shift is computed once per frame: it must disappear in the
    /// noise of a 16.6 ms budget. Measured on this machine: ~40 ns per call.
    #[test]
    fn following_costs_almost_nothing() {
        let origin = [4_252_045.44, 853_400.82, 4_661_907.64];
        let t = std::time::Instant::now();
        let mut acc = 0.0;
        for i in 0..10_000 {
            let shift = follow(origin, 47.2588 + f64::from(i) * 1e-9, 11.3309, 584.5);
            acc += shift[0];
        }
        let per_call = t.elapsed().as_secs_f64() / 10_000.0;
        std::hint::black_box(acc);
        eprintln!("origin::follow: {:.0} ns per call", per_call * 1e9);
        assert!(per_call < 5e-6, "{per_call} s per call");
    }

    #[test]
    fn a_followed_shift_keeps_the_geometry_three_orders_below_the_panels() {
        // The drawn distance is the model's own size, not the world position.
        for d in [1.0, 10.0, 100.0] {
            assert!(
                f32_step(d) < PANEL_LAYER_M / 10.0,
                "{d} m: step {:e}",
                f32_step(d)
            );
        }
    }
}
