//! Per-device calibration profiles: curves, axis actions, button actions.
//!
//! FG reference: joystick axis calibration in FG's input dialog
//! (`src/Input/Joystick.cxx`: dead-band/exponent/invert) and `FGControls`
//! property paths (`/controls/**`). The curve is applied to the raw normalized
//! js axis (-1..1):
//!
//! 1. `invert` negates the raw value;
//! 2. `[min, center, max]` maps the observed raw range to -1..0..+1 (clamped);
//! 3. a dead zone around 0 and the `exponent` (expo curve) shape it;
//! 4. the bound action maps -1..1 to its own range (bipolar `-1..1`, unipolar
//!    `0..1` with `(n + 1) / 2`).
//!
//! Contract: every field is persisted as JSON in
//! `~/.config/fgfs-renderer/control-profiles.json`; a missing profile means the
//! default from the FG profile (or the default four-axis mapping). No `unsafe`.
//!
//! Verified by: `curve_shapes_deadzone_and_expo`, `axis_calibration_maps_ranges`.
//! Not supported: multi-point splines (the curve is min/center/max + expo).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ControlAxis;

/// Calibration curve + bound action of one physical axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AxisCalibration {
    /// Bound FG control axis id (`"aileron"`, …), absent = unbound.
    pub action: Option<String>,
    pub min: f64,
    pub center: f64,
    pub max: f64,
    pub deadzone: f64,
    pub exponent: f64,
    pub invert: bool,
}

impl Default for AxisCalibration {
    fn default() -> Self {
        Self {
            action: None,
            min: -1.0,
            center: 0.0,
            max: 1.0,
            deadzone: 0.05,
            exponent: 1.0,
            invert: false,
        }
    }
}

impl AxisCalibration {
    /// Curve: raw (-1..1) → normalized (-1..1).
    pub fn curve(&self, raw: f64) -> f64 {
        let r = if self.invert { -raw } else { raw };
        let r = r.clamp(-1.0, 1.0);
        let mut v = if r >= self.center {
            if self.max - self.center > 1e-6 {
                (r - self.center) / (self.max - self.center)
            } else {
                0.0
            }
        } else if self.center - self.min > 1e-6 {
            (r - self.center) / (self.center - self.min)
        } else {
            0.0
        };
        v = v.clamp(-1.0, 1.0);
        let dz = self.deadzone.clamp(0.0, 0.95);
        if v.abs() <= dz {
            v = 0.0;
        } else {
            v = v.signum() * ((v.abs() - dz) / (1.0 - dz));
        }
        let expo = self.exponent.clamp(0.1, 10.0);
        v.signum() * v.abs().powf(expo)
    }

    /// Curve + output mapping for the bound action.
    pub fn map(&self, raw: f64) -> Option<(ControlAxis, f64)> {
        let action = self.action.as_deref()?;
        let axis = ControlAxis::parse(action)?;
        let n = self.curve(raw);
        let (lo, _) = axis.range();
        let out = if lo < 0.0 {
            n
        } else {
            ((n + 1.0) / 2.0).clamp(0.0, 1.0)
        };
        Some((axis, out))
    }
}

/// How a physical button behaves when pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonMode {
    /// Pressed = 1, released = 0 (the default, momentary).
    #[default]
    Momentary,
    /// Press toggles between state 0 and 1; release ignored.
    Bistable,
    /// Each press advances state 0→1→…→5→0; release ignored.
    MultiState,
}

/// Calibration/binding of one physical button.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ButtonCalibration {
    /// `gear-down`, `gear-up`, `brakes`, `prop:<path>`, or none.
    pub action: Option<String>,
    /// Momentary (pressed/released) or latched (bistable / multistate 0..5).
    #[serde(default)]
    pub mode: ButtonMode,
    /// State the button returns to with a quick double press / reset (0..5).
    #[serde(default)]
    pub initial_state: u32,
}

/// All calibration data of one device (keyed by device name).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceCalibration {
    #[serde(default)]
    pub axes: BTreeMap<u32, AxisCalibration>,
    #[serde(default)]
    pub buttons: BTreeMap<u32, ButtonCalibration>,
}

impl DeviceCalibration {
    pub fn from_profile(p: &super::profile::Profile) -> Self {
        let mut out = Self::default();
        for m in &p.axes {
            let unipolar = m.gain.abs() > 0.0 && m.gain < 0.0;
            out.axes.insert(
                m.index,
                AxisCalibration {
                    action: Some(m.axis.id().to_string()),
                    min: -1.0,
                    center: 0.0,
                    max: 1.0,
                    deadzone: 0.0,
                    exponent: m.power,
                    invert: m.factor < 0.0 || unipolar,
                },
            );
        }
        for b in &p.buttons {
            let action = match b.action {
                super::ButtonAction::Brakes { .. } => "brakes",
                super::ButtonAction::Gear { down: true } => "gear-down",
                super::ButtonAction::Gear { down: false } => "gear-up",
                super::ButtonAction::GearToggle => "gear-toggle",
            };
            out.buttons.insert(
                b.index,
                ButtonCalibration {
                    action: Some(action.to_string()),
                    ..Default::default()
                },
            );
        }
        out
    }

    /// Default four-axis mapping when FG has no matching profile.
    pub fn default_controls() -> Self {
        let mut out = Self::default();
        let entries = [
            (0, "aileron", false, 2.0),
            (1, "elevator", true, 2.0),
            (2, "throttle", true, 1.0),
            (3, "rudder", false, 2.0),
        ];
        for (index, action, invert, exponent) in entries {
            out.axes.insert(
                index,
                AxisCalibration {
                    action: Some(action.to_string()),
                    deadzone: 0.0,
                    exponent,
                    invert,
                    ..Default::default()
                },
            );
        }
        out.buttons.insert(
            0,
            ButtonCalibration {
                action: Some("brakes".to_string()),
                ..Default::default()
            },
        );
        out
    }
}

/// Button action catalog: fixed FGControls actions from the property tree.
pub const BUTTON_ACTIONS: &[(&str, &str)] = &[
    ("gear-down", "Carrello giù (set gear-down=1)"),
    ("gear-up", "Carrello su (set gear-down=0)"),
    ("brakes", "Freni ruota (premuto = 1, rilasciato = 0)"),
    ("parking-brake", "Freno di stazionamento (0/1)"),
    ("gear-toggle", "Carrello su/giù (toggle)"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_shapes_deadzone_and_expo() {
        let c = AxisCalibration {
            deadzone: 0.1,
            exponent: 2.0,
            ..Default::default()
        };
        assert_eq!(c.curve(0.0), 0.0);
        assert_eq!(c.curve(0.05), 0.0);
        let v = c.curve(1.0);
        assert!((v - 1.0).abs() < 1e-9);
        let v = c.curve(0.5);
        assert!(v > 0.1 && v < 0.3, "expo curve: {v}");
        let inv = AxisCalibration {
            invert: true,
            ..Default::default()
        };
        assert!(inv.curve(0.5) < 0.0);
    }

    #[test]
    fn axis_calibration_maps_ranges() {
        let mut c = AxisCalibration {
            action: Some("throttle".into()),
            invert: true,
            deadzone: 0.0,
            ..Default::default()
        };
        assert!((c.map(1.0).unwrap().1 - 0.0).abs() < 1e-9);
        assert!((c.map(-1.0).unwrap().1 - 1.0).abs() < 1e-9);
        c.action = Some("aileron".into());
        c.invert = false;
        assert!((c.map(0.5).unwrap().1 - 0.5).abs() < 1e-9);
        // Narrow mechanical range: min 0.2 / max 0.8 maps to full travel.
        let narrow = AxisCalibration {
            action: Some("aileron".into()),
            min: 0.2,
            center: 0.5,
            max: 0.8,
            deadzone: 0.0,
            ..Default::default()
        };
        assert!((narrow.map(0.8).unwrap().1 - 1.0).abs() < 1e-9);
        assert!((narrow.map(0.2).unwrap().1 + 1.0).abs() < 1e-9);
    }
}
