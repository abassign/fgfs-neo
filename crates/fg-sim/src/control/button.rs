//! Latched/multistate button behaviour and button action writes.
//!
//! FG reference: joystick `<button>` bindings (`Input/Joysticks/*.xml`),
//! `property-cycle` / `property-scale`; stateful push-buttons are a calibrator
//! convention (momentary = pressed/released; bistable = toggle 0/1;
//! multistate = 0..5 cycle, quick double press returns to the initial state).
//!
//! Contract:
//! - momentary: press writes the action "on" value, release the "off" value;
//! - bistable: press toggles 0/1 and writes the state; release ignored;
//! - multistate: press advances 0..5 and writes the state (0..5) to a `prop:`
//!   action, or state>0 as on/off for fixed actions; release ignored;
//! - in both latched modes two presses within 400 ms reset to `initial_state`;
//! - `step_button`/`reset_button` are the UI test hooks returning the writes.
//!
//! Verified by: `latched_button_modes_and_double_press_reset`.
//! Not supported: per-state action tables (one action per button).

use std::time::{Duration, Instant};

use super::{BUTTON_ACTIONS, ButtonMode, ControlAxis, ControlManager, ControlWrite, Physical};

/// Property writes for a momentary button press/release.
pub(super) fn momentary_writes(action: &str, pressed: bool, gear_down: bool) -> Vec<ControlWrite> {
    let one = |path: &str, on: f64| (path.to_string(), on);
    match action {
        // `controls.gearToggle()`: flip the gear lever on press.
        "gear-toggle" => {
            if pressed {
                vec![one(
                    "/controls/gear/gear-down",
                    if gear_down { 0.0 } else { 1.0 },
                )]
            } else {
                Vec::new()
            }
        }
        "gear-down" => {
            if pressed {
                vec![one("/controls/gear/gear-down", 1.0)]
            } else {
                Vec::new()
            }
        }
        "gear-up" => {
            if pressed {
                vec![one("/controls/gear/gear-down", 0.0)]
            } else {
                Vec::new()
            }
        }
        "brakes" => {
            let v = if pressed { 1.0 } else { 0.0 };
            vec![
                one(ControlAxis::BrakeLeft.path(), v),
                one(ControlAxis::BrakeRight.path(), v),
            ]
        }
        "parking-brake" => vec![one(
            "/controls/gear/brake-parking",
            if pressed { 1.0 } else { 0.0 },
        )],
        other if other.starts_with("prop:") => {
            let path = other.trim_start_matches("prop:");
            vec![one(path, if pressed { 1.0 } else { 0.0 })]
        }
        _ => Vec::new(),
    }
}

/// Property writes for a latched state (0..5).
pub(super) fn state_writes(action: &str, state: u8) -> Vec<ControlWrite> {
    let v = f64::from(state);
    let one = |path: &str, on: f64| (path.to_string(), on);
    match action {
        "brakes" => {
            let on = if state > 0 { 1.0 } else { 0.0 };
            vec![
                one(ControlAxis::BrakeLeft.path(), on),
                one(ControlAxis::BrakeRight.path(), on),
            ]
        }
        "parking-brake" => vec![one(
            "/controls/gear/brake-parking",
            if state > 0 { 1.0 } else { 0.0 },
        )],
        "gear-down" => vec![one(
            "/controls/gear/gear-down",
            if state > 0 { 1.0 } else { 0.0 },
        )],
        "gear-up" => vec![one(
            "/controls/gear/gear-down",
            if state > 0 { 0.0 } else { 1.0 },
        )],
        other if other.starts_with("prop:") => {
            let path = other.trim_start_matches("prop:");
            vec![one(path, v.clamp(0.0, 5.0))]
        }
        _ => Vec::new(),
    }
}

pub(super) fn handle_button_event(
    dev: &mut Physical,
    index: u32,
    pressed: bool,
    now: Instant,
    gear_down: bool,
) -> Vec<ControlWrite> {
    let cal = dev.cal.buttons.get(&index).cloned().unwrap_or_default();
    let Some(action) = cal.action.as_deref() else {
        return Vec::new();
    };
    if cal.mode == ButtonMode::Momentary {
        return momentary_writes(action, pressed, gear_down);
    }
    if !pressed {
        return Vec::new();
    }
    let initial = cal.initial_state.min(5) as u8;
    let mut state = *dev.button_state.get(&index).unwrap_or(&initial);
    let fast_double = dev
        .button_last
        .get(&index)
        .is_some_and(|t| now.duration_since(*t) <= Duration::from_millis(400));
    if fast_double {
        state = initial;
        dev.button_last.remove(&index);
    } else {
        dev.button_last.insert(index, now);
        state = match cal.mode {
            ButtonMode::Bistable => {
                if state == 0 {
                    1
                } else {
                    0
                }
            }
            ButtonMode::MultiState => (state + 1) % 6,
            ButtonMode::Momentary => state,
        };
    }
    dev.button_state.insert(index, state);
    state_writes(action, state)
}

impl ControlManager {
    pub fn set_button_action(
        &mut self,
        device: &str,
        index: u32,
        action: &str,
    ) -> Result<(), String> {
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let value = if action == "none" || action.is_empty() {
            None
        } else if BUTTON_ACTIONS.iter().any(|(id, _)| *id == action) || action.starts_with("prop:")
        {
            Some(action.to_string())
        } else {
            return Err(format!("azione pulsante sconosciuta: {action}"));
        };
        let dev = &mut self.physical[idx];
        dev.cal.buttons.entry(index).or_default().action = value;
        let key = dev.profile_key.clone();
        self.profiles.insert(key, dev.cal.clone());
        Ok(())
    }

    pub fn set_button_mode(&mut self, device: &str, index: u32, mode: &str) -> Result<(), String> {
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let mode = match mode {
            "momentary" => ButtonMode::Momentary,
            "bistable" => ButtonMode::Bistable,
            "multistate" => ButtonMode::MultiState,
            other => return Err(format!("modo pulsante sconosciuto: {other}")),
        };
        let dev = &mut self.physical[idx];
        dev.cal.buttons.entry(index).or_default().mode = mode;
        let key = dev.profile_key.clone();
        self.profiles.insert(key, dev.cal.clone());
        Ok(())
    }

    pub fn set_button_initial(
        &mut self,
        device: &str,
        index: u32,
        value: u32,
    ) -> Result<(), String> {
        if value > 5 {
            return Err("stato iniziale fuori 0..5".into());
        }
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let dev = &mut self.physical[idx];
        dev.cal.buttons.entry(index).or_default().initial_state = value;
        let key = dev.profile_key.clone();
        self.profiles.insert(key, dev.cal.clone());
        Ok(())
    }

    /// UI test hook: one simulated press (advance/toggle state).
    pub fn step_button(&mut self, device: &str, index: u32) -> Result<Vec<ControlWrite>, String> {
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let dev = &mut self.physical[idx];
        let cal = dev.cal.buttons.get(&index).cloned().unwrap_or_default();
        let Some(action) = cal.action.as_deref() else {
            return Ok(Vec::new());
        };
        if cal.mode == ButtonMode::Momentary {
            return Ok(momentary_writes(action, true, false));
        }
        let initial = cal.initial_state.min(5) as u8;
        let state = *dev.button_state.get(&index).unwrap_or(&initial);
        let next = match cal.mode {
            ButtonMode::Bistable => {
                if state == 0 {
                    1
                } else {
                    0
                }
            }
            ButtonMode::MultiState => (state + 1) % 6,
            ButtonMode::Momentary => state,
        };
        dev.button_state.insert(index, next);
        Ok(state_writes(action, next))
    }

    /// UI reset: return to the initial state and write it.
    pub fn reset_button(&mut self, device: &str, index: u32) -> Result<Vec<ControlWrite>, String> {
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let dev = &mut self.physical[idx];
        let cal = dev.cal.buttons.get(&index).cloned().unwrap_or_default();
        let initial = cal.initial_state.min(5) as u8;
        dev.button_state.insert(index, initial);
        dev.button_last.remove(&index);
        let Some(action) = cal.action.as_deref() else {
            return Ok(Vec::new());
        };
        Ok(state_writes(action, initial))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::control::{
        ButtonCalibration, DeviceCalibration, DeviceInfo, DeviceKind, InputSource, Transport,
    };

    struct NoSource;
    impl InputSource for NoSource {
        fn poll(&mut self) -> Vec<super::super::InputEvent> {
            Vec::new()
        }
    }

    fn device(mode: ButtonMode, initial: u32) -> Physical {
        let mut cal = DeviceCalibration::default();
        cal.buttons.insert(
            5,
            ButtonCalibration {
                action: Some("prop:/controls/flight/flaps".into()),
                mode,
                initial_state: initial,
            },
        );
        Physical {
            profile_key: "Test".into(),
            info: DeviceInfo {
                id: "test".into(),
                name: "Test".into(),
                kind: DeviceKind::Joystick,
                transport: Transport::Local,
                path: None,
                status: String::new(),
                readable: true,
            },
            axes: HashMap::new(),
            buttons: HashMap::new(),
            button_state: HashMap::new(),
            button_last: HashMap::new(),
            source: Box::new(NoSource),
            last: HashMap::new(),
            cal,
        }
    }

    #[test]
    fn latched_button_modes_and_double_press_reset() {
        let now = Instant::now();
        // Multistate 0..5 starting at 0: presses 0→1→…→5→0.
        let mut dev = device(ButtonMode::MultiState, 0);
        for expect in 1..=5u8 {
            let t = now + Duration::from_millis(u64::from(expect) * 1000);
            let w = handle_button_event(&mut dev, 5, true, t, false);
            assert_eq!(w, vec![("/controls/flight/flaps".into(), expect as f64)]);
            assert_eq!(dev.button_state[&5], expect);
        }
        // Quick double press returns to the initial state instead of cycling.
        let t = now + Duration::from_millis(9000);
        dev.button_state.insert(5, 4);
        dev.button_last.remove(&5);
        let _ = handle_button_event(&mut dev, 5, true, t, false);
        let w = handle_button_event(&mut dev, 5, true, t + Duration::from_millis(150), false);
        assert_eq!(w, vec![("/controls/flight/flaps".into(), 0.0)]);
        assert_eq!(dev.button_state[&5], 0);
        // Bistable toggles 0/1; quick double press resets to initial 2.
        let mut dev = device(ButtonMode::Bistable, 2);
        let _ = handle_button_event(&mut dev, 5, true, t, false);
        let _ = handle_button_event(&mut dev, 5, true, t + Duration::from_millis(800), false);
        let _ = handle_button_event(&mut dev, 5, true, t + Duration::from_millis(1600), false);
        let w = handle_button_event(&mut dev, 5, true, t + Duration::from_millis(1650), false);
        assert_eq!(w, vec![("/controls/flight/flaps".into(), 2.0)]);
        assert_eq!(dev.button_state[&5], 2);
    }
}
