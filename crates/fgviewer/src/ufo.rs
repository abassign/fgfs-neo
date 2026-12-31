//! # Mechanism: the built-in UFO viewpoint (C222/C227/C228)
//!
//! A free viewpoint (no 3D marker, not an aircraft): it starts at rest 300 m
//! above the terrain (standalone mode), always stays above the terrain and
//! moves in the direction the camera is looking.
//!
//! Controls (C228):
//! - arrow keys: movement directions relative to the view (up/down forward/
//!   backward, left/right strafe);
//! - PageUp / PageDown: rise / descend vertically;
//! - End (`Fine`): stop immediately (all speeds to zero);
//! - speed builds up while a direction key is held (15 m/s² acceleration in
//!   view space, capped by `/engines/engine/speed-max-mps`; released axes
//!   decelerate at 25 m/s²);
//! - right-drag mouse look still rotates the view (handled by the view
//!   camera); movement follows that look direction.
//!
//! Contract:
//! - input: `dt`, the property tree (`/engines/engine/speed-max-mps`),
//!   `set_view_basis(forward, right)` in local ENU and `set_move_input(f, r,
//!   u)` / `stop()` from the window, plus a ground-height query;
//! - output: `lat/lon/alt`, `placement(origin, shift)` and the published
//!   `/sim/ufo/*` (and `/position/*` when standalone);
//! - invariant: **alt >= ground(lat, lon) + GROUND_CLEARANCE_M** after every
//!   fixed 1/120 s step (no terrain query = no clamp);
//! - tests: `arrow_movement_accelerates_and_fine_stops`,
//!   `page_up_and_page_down_move_vertically`,
//!   `movement_follows_the_view_direction`, `ground_clamp_stops_descent`.
//!
//! Not supported: FG's Nasal UFO dialogs/scenery-object placement.

use fg_props::{PropValue, Tree};

/// FG's model-hz (`sim/model-hz = 120`).
pub const STEP_SECS: f64 = 1.0 / 120.0;
/// Minimum height above the terrain (metres).
pub const GROUND_CLEARANCE_M: f64 = 1.0;
/// Default maximum speed when `/engines/engine/speed-max-mps` is unset/zero.
pub const DEFAULT_SPEED_MAX_MPS: f64 = 2000.0;
/// Acceleration while a direction key is held, m/s².
const ACCEL_MPS2: f64 = 15.0;
/// Deceleration when the key is released, m/s².
const DECEL_MPS2: f64 = 25.0;

pub struct Ufo {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    /// Radians, clockwise from north (placement orientation).
    pub heading: f64,
    pub pitch: f64,
    pub roll: f64,
    /// Movement axes in the local ENU frame, set from the camera every frame.
    view_forward: [f64; 3],
    view_right: [f64; 3],
    /// Signed speeds along view forward / right / world up (m/s).
    speed_f: f64,
    speed_r: f64,
    speed_u: f64,
    input_f: f64,
    input_r: f64,
    input_u: f64,
    acc: f64,
    velocity_mps: f64,
    writes_position: bool,
}

impl Ufo {
    pub fn new(lat: f64, lon: f64, alt: f64, heading_deg: f64, _tree: &Tree) -> Self {
        let h = heading_deg.to_radians();
        Self {
            lat,
            lon,
            alt,
            heading: h.rem_euclid(std::f64::consts::TAU),
            pitch: 0.0,
            roll: 0.0,
            view_forward: [h.sin(), h.cos(), 0.0],
            view_right: [h.cos(), -h.sin(), 0.0],
            speed_f: 0.0,
            speed_r: 0.0,
            speed_u: 0.0,
            input_f: 0.0,
            input_r: 0.0,
            input_u: 0.0,
            acc: 0.0,
            velocity_mps: 0.0,
            writes_position: true,
        }
    }

    /// When true (default), `publish` writes `/position/*`, `/orientation/*`
    /// and `/velocities/*`; false when a real aircraft owns those properties.
    pub fn set_writes_position(&mut self, on: bool) {
        self.writes_position = on;
    }

    /// Set the camera look basis (forward may include pitch, right is
    /// horizontal) in local ENU coordinates.
    pub fn set_view_basis(&mut self, forward: [f64; 3], right: [f64; 3]) {
        let fl =
            (forward[0] * forward[0] + forward[1] * forward[1] + forward[2] * forward[2]).sqrt();
        if fl > 1e-9 {
            self.view_forward = [forward[0] / fl, forward[1] / fl, forward[2] / fl];
        }
        let rl = (right[0] * right[0] + right[1] * right[1]).sqrt();
        if rl > 1e-9 {
            self.view_right = [right[0] / rl, right[1] / rl, 0.0];
        }
    }

    /// Arrow directions: forward/back, right/left strafe, vertical up/down,
    /// each in -1..1. Speed accelerates while non-zero.
    pub fn set_move_input(&mut self, forward: f64, right: f64, up: f64) {
        self.input_f = forward.clamp(-1.0, 1.0);
        self.input_r = right.clamp(-1.0, 1.0);
        self.input_u = up.clamp(-1.0, 1.0);
    }

    /// End (`Fine`): immediate stop (zero speed and inputs).
    pub fn stop(&mut self) {
        self.input_f = 0.0;
        self.input_r = 0.0;
        self.input_u = 0.0;
        self.speed_f = 0.0;
        self.speed_r = 0.0;
        self.speed_u = 0.0;
        self.velocity_mps = 0.0;
    }

    /// Advance by `dt` wall-clock seconds in fixed 1/120 s steps, then publish.
    pub fn advance(&mut self, dt: f64, tree: &mut Tree, ground: impl Fn(f64, f64) -> Option<f64>) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.acc = (self.acc + dt.min(2.0)).min(2.0);
        let mut steps = 0;
        while self.acc >= STEP_SECS && steps < 240 {
            self.substep(STEP_SECS, tree, &ground);
            self.acc -= STEP_SECS;
            steps += 1;
        }
        if let Some(g) = ground(self.lat, self.lon) {
            let floor = g + GROUND_CLEARANCE_M;
            if self.alt < floor {
                self.alt = floor;
            }
        }
        self.publish(tree);
    }

    fn substep(&mut self, dt: f64, tree: &mut Tree, ground: &impl Fn(f64, f64) -> Option<f64>) {
        let mut speed_max = tree.get_number("/engines/engine/speed-max-mps", 0.0);
        if speed_max < 0.01 {
            speed_max = DEFAULT_SPEED_MAX_MPS;
            tree.set("/engines/engine/speed-max-mps", PropValue::Float(speed_max));
        }
        let accel = |cur: f64, input: f64| -> f64 {
            let target = input * speed_max;
            let rate = if input.abs() > 1e-9 {
                ACCEL_MPS2
            } else {
                DECEL_MPS2
            };
            cur + (target - cur).clamp(-rate * dt, rate * dt)
        };
        self.speed_f = accel(self.speed_f, self.input_f);
        self.speed_r = accel(self.speed_r, self.input_r);
        self.speed_u = accel(self.speed_u, self.input_u);

        let f = self.view_forward;
        let r = self.view_right;
        let d_e = (f[0] * self.speed_f + r[0] * self.speed_r) * dt;
        let d_n = (f[1] * self.speed_f + r[1] * self.speed_r) * dt;
        let dist = (d_e * d_e + d_n * d_n).sqrt();
        if dist > 1e-12 {
            let az = d_e.atan2(d_n).to_degrees();
            let (lat, lon) = fg_scene::geo::direct_geod(self.lat, self.lon, az, dist);
            self.lat = lat;
            self.lon = lon;
        }
        self.alt += (f[2] * self.speed_f + self.speed_u) * dt;
        self.velocity_mps = (self.speed_f * self.speed_f
            + self.speed_r * self.speed_r
            + self.speed_u * self.speed_u)
            .sqrt();

        if let Some(g) = ground(self.lat, self.lon) {
            let floor = g + GROUND_CLEARANCE_M;
            if self.alt < floor {
                self.alt = floor;
            }
        }
    }

    /// Publish the state into `/sim/ufo/*` (and `/position/*` when standalone).
    pub fn publish(&self, tree: &mut Tree) {
        let heading_deg = self.heading.to_degrees().rem_euclid(360.0);
        let alt_ft = self.alt / 0.3048;
        for (path, value) in [
            ("/sim/ufo/latitude-deg", self.lat),
            ("/sim/ufo/longitude-deg", self.lon),
            ("/sim/ufo/altitude-ft", alt_ft),
            ("/sim/ufo/heading-deg", heading_deg),
            ("/sim/ufo/pitch-deg", self.pitch.to_degrees()),
            ("/sim/ufo/roll-deg", self.roll.to_degrees()),
            ("/sim/ufo/speed-mps", self.velocity_mps),
        ] {
            tree.set(path, PropValue::Float(value));
        }
        if !self.writes_position {
            return;
        }
        let kts = self.velocity_mps * 1.943_844_494_384_445;
        for (path, value) in [
            ("/position/latitude-deg", self.lat),
            ("/position/longitude-deg", self.lon),
            ("/position/altitude-ft", alt_ft),
            ("/orientation/heading-deg", heading_deg),
            ("/orientation/pitch-deg", self.pitch.to_degrees()),
            ("/orientation/roll-deg", self.roll.to_degrees()),
            ("/velocities/groundspeed-kt", kts),
            ("/velocities/airspeed-kt", kts),
            ("/velocities/true-airspeed-kt", kts),
        ] {
            tree.set(path, PropValue::Float(value));
        }
    }

    /// Model matrix relative to the floating origin (fixed orientation).
    pub fn placement(&self, origin_ecef: [f64; 3], shift: [f64; 3]) -> glam::Mat4 {
        fg_scene::geo::placement_matrix(
            origin_ecef,
            self.lat,
            self.lon,
            self.alt,
            self.heading.to_degrees(),
            self.pitch.to_degrees(),
            self.roll.to_degrees(),
            shift,
        )
    }
}

/// Default properties of the UFO (`--prop` wins; missing values get FG's
/// defaults, speed limit 2000 m/s unless set).
pub fn defaults(tree: &mut Tree) {
    let set_if_missing = |tree: &mut Tree, path: &str, value: f64| {
        if tree.get(path).is_none() {
            tree.set(path, PropValue::Float(value));
        }
    };
    for (path, value) in [
        ("/sim/model/ufo/lateral-mps", 0.0),
        ("/sim/model/ufo/vertical-mps", 0.0),
    ] {
        set_if_missing(tree, path, value);
    }
    let speed = tree.get_number("/engines/engine/speed-max-mps", 0.0);
    if speed < 0.01 {
        tree.set(
            "/engines/engine/speed-max-mps",
            PropValue::Float(DEFAULT_SPEED_MAX_MPS),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        let mut tree = Tree::new();
        defaults(&mut tree);
        tree.set("/engines/engine/speed-max-mps", PropValue::Float(20.0));
        tree
    }

    #[test]
    fn arrow_movement_accelerates_and_fine_stops() {
        let mut tree = tree();
        let mut ufo = Ufo::new(47.2588, 11.3309, 600.0, 0.0, &tree);
        ufo.set_view_basis([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]);
        ufo.set_move_input(1.0, 0.0, 0.0);
        ufo.advance(1.0, &mut tree, |_, _| None);
        // 15 m/s² for 1 s, capped at 20 m/s.
        assert!(
            (ufo.velocity_mps - 15.0).abs() < 0.5,
            "v {}",
            ufo.velocity_mps
        );
        let lon_mid = ufo.lon;
        ufo.stop();
        ufo.advance(1.0, &mut tree, |_, _| None);
        assert_eq!(ufo.velocity_mps, 0.0);
        assert_eq!(ufo.lon, lon_mid, "Fine ferma subito l'UFO");
    }

    #[test]
    fn page_up_and_page_down_move_vertically() {
        let mut tree = tree();
        let mut ufo = Ufo::new(47.2588, 11.3309, 600.0, 0.0, &tree);
        ufo.set_move_input(0.0, 0.0, 1.0);
        ufo.advance(1.0, &mut tree, |_, _| None);
        let up = ufo.alt - 600.0;
        assert!(up > 6.0 && up < 10.0, "salita {up} m");
        let high = ufo.alt;
        ufo.set_move_input(0.0, 0.0, -1.0);
        ufo.advance(2.0, &mut tree, |_, _| None);
        ufo.advance(2.0, &mut tree, |_, _| None);
        assert!(
            ufo.alt < high - 20.0 && ufo.alt < 600.0,
            "discesa {}",
            ufo.alt
        );
    }

    #[test]
    fn movement_follows_the_view_direction() {
        let mut tree = tree();
        let mut ufo = Ufo::new(47.2588, 11.3309, 600.0, 0.0, &tree);
        // Look east: forward movement goes east, altitude unchanged.
        ufo.set_view_basis([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]);
        ufo.set_move_input(1.0, 0.0, 0.0);
        ufo.advance(2.0, &mut tree, |_, _| None);
        assert!((ufo.alt - 600.0).abs() < 1e-9);
        let metres =
            (ufo.lon - 11.3309).to_radians() * 6_371_000.0 * (47.2588_f64.to_radians().cos());
        assert!(metres > 20.0 && metres < 35.0, "east {metres} m");
        assert!((ufo.lat - 47.2588).abs() < 1e-6);
    }

    #[test]
    fn ground_clamp_stops_descent() {
        let mut tree = tree();
        tree.set("/engines/engine/speed-max-mps", PropValue::Float(100.0));
        let mut ufo = Ufo::new(47.2588, 11.3309, 650.0, 0.0, &tree);
        ufo.set_move_input(0.0, 0.0, -1.0);
        let mut min_alt = f64::INFINITY;
        for _ in 0..600 {
            ufo.advance(1.0 / 60.0, &mut tree, |_, _| Some(600.0));
            min_alt = min_alt.min(ufo.alt);
        }
        assert!(
            min_alt >= 600.0 + GROUND_CLEARANCE_M - 1e-9,
            "min {min_alt}"
        );
        assert!(
            ufo.alt < 610.0,
            "dovrebbe aver toccato il suolo: {}",
            ufo.alt
        );
    }
}
