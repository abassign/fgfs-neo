//! # Mechanism: control devices wired to the live viewer
//!
//! The device manager lives in `fg-sim::control` (ports/adapters); this module
//! is the viewer adapter: it exposes the device report on the control socket
//! (`devices`), accepts virtual-device commands (`control ...`) and writes the
//! resulting `/controls/**` values into the live tree and the FDM.
//!
//! Reference: FlightGear `FGControls` (`/controls/flight/*`,
//! `/controls/engines/engine/throttle`, `/controls/gear/*`), same paths/signs as
//! `fg-sim/src/jsbsim/glue.rs`.
//!
//! Contract:
//! - `report` returns one JSON line followed by `.` (control-socket protocol);
//! - `command` parses `<device> axis <axis> <value>` or
//!   `<device> set <control> <value>` and returns the property writes;
//! - `apply_writes` writes the tree and forwards a `Set` to the FDM when the
//!   path is `/fdm/jsbsim/**` or a root the model reads (C162).
//!
//! Verified by: viewer live check (`devices`/`control` on the socket) and
//! fg-sim control unit tests.
//! Not supported here: UDP/TCP listeners (future adapters in fg-sim).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use std::collections::HashMap;

use fg_props::{PropValue, Tree};
use fg_sim::control::{ControlAxis, ControlManager, DeviceCalibration};
use serde_json::json;

use crate::interact;

pub struct Runtime {
    manager: ControlManager,
    last_scan: Instant,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Runtime {
    pub fn new(fgdata: Option<PathBuf>) -> Self {
        let mut manager = ControlManager::with_fgdata(fgdata);
        if let Some(path) = profiles_path()
            && let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(profiles) = serde_json::from_str::<HashMap<String, DeviceCalibration>>(&text)
        {
            manager.set_profiles(profiles);
        }
        Self {
            manager,
            last_scan: Instant::now(),
        }
    }

    fn save_profiles(&self) {
        let Some(path) = profiles_path() else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_string_pretty(self.manager.profiles()) {
            Ok(text) => {
                if let Err(e) = std::fs::write(&path, text) {
                    log::warn!("profili controllo {}: {e}", path.display());
                }
            }
            Err(e) => log::warn!("profili controllo: {e}"),
        }
    }

    /// Live `/controls/gear/gear-down`, read once per frame so a
    /// `gearToggle()` button flips the current value.
    pub fn set_gear_down(&mut self, down: bool) {
        self.manager.set_gear_down(down);
    }

    /// Poll physical devices; changed axes/buttons return property writes.
    /// Rescans for hotplug (a joystick connected while the viewer runs).
    pub fn poll(&mut self) -> Vec<(String, f64)> {
        if self.last_scan.elapsed() >= Duration::from_secs(2) {
            self.last_scan = Instant::now();
            self.manager.refresh();
        }
        self.manager.poll()
    }

    /// JSON report for the launcher Control tab, terminated by `.`.
    pub fn report(&mut self, props: &Tree) -> String {
        let mut value = self.manager.report(|path| props.get_number(path, 0.0));
        // Actions already present in the FG property tree (`/controls/**`):
        // the calibrator can bind a button to any numeric control property.
        let mut paths: Vec<String> = props
            .flatten()
            .into_keys()
            .filter(|p| p.starts_with("/controls/"))
            .collect();
        paths.sort();
        paths.dedup();
        paths.truncate(200);
        if let Some(obj) = value.as_object_mut() {
            obj.insert("property_actions".into(), json!(paths));
        }
        format!("{value}\n.")
    }

    /// Control-socket command body after the `control` verb.
    pub fn command(&mut self, text: &str) -> Result<Vec<(String, f64)>, String> {
        let p: Vec<&str> = text.split_whitespace().collect();
        if p.len() < 3 {
            return Err("uso: <device> axis <asse> <valore> | <device> set <controllo> <valore> | <device> cal ...".into());
        }
        let (device, verb) = (p[0], p[1]);
        let result = match verb {
            "axis" if p.len() == 4 => {
                let axis = ControlAxis::parse(p[2])
                    .ok_or_else(|| format!("asse sconosciuto: {}", p[2]))?;
                let value = number(p[3])?;
                self.manager.set_axis(device, axis, value)
            }
            "set" if p.len() == 4 => {
                let value = number(p[3])?;
                self.manager.set_control(device, p[2], value)
            }
            "calibrate" if p.len() == 3 => self.manager.calibrate(device, p[2]).map(|_| Vec::new()),
            "cal" if p.get(2) == Some(&"axis") && p.len() == 6 => {
                let index = index(p[3])?;
                self.manager
                    .set_axis_cal(device, index, p[4], p[5])
                    .map(|_| Vec::new())
            }
            "cal" if p.get(2) == Some(&"button") && p.len() >= 5 => {
                let index = index(p[3])?;
                match p[4] {
                    "action" if p.len() >= 6 => self
                        .manager
                        .set_button_action(device, index, p[5])
                        .map(|_| Vec::new()),
                    "mode" if p.len() >= 6 => self
                        .manager
                        .set_button_mode(device, index, p[5])
                        .map(|_| Vec::new()),
                    "initial" if p.len() >= 6 => {
                        let value = p[5]
                            .parse::<u32>()
                            .map_err(|_| format!("stato non numerico: {}", p[5]))?;
                        self.manager
                            .set_button_initial(device, index, value)
                            .map(|_| Vec::new())
                    }
                    "reset" => self.manager.reset_button(device, index),
                    "step" => self.manager.step_button(device, index),
                    _ if p.len() == 5 => self
                        .manager
                        .set_button_action(device, index, p[4])
                        .map(|_| Vec::new()),
                    other => Err(format!("sottocomando button sconosciuto: {other}")),
                }
            }
            _ => Err(format!("comando control non valido: {text}")),
        };
        match result {
            Ok(writes) => {
                if matches!(verb, "cal" | "calibrate") {
                    self.save_profiles();
                }
                Ok(writes)
            }
            Err(e) => Err(e),
        }
    }
}

fn number(text: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .map_err(|_| format!("valore non numerico: {text}"))
}

fn index(text: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .map_err(|_| format!("indice non numerico: {text}"))
}

fn profiles_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("fgfs-renderer").join("control-profiles.json"))
}

/// Write the control property values and forward the FDM commands.
pub fn apply_writes(
    props: &mut Tree,
    fdm: Option<&interact::FdmSender>,
    roots: &[String],
    mut writes: Vec<(String, f64)>,
) {
    // FG's default `controls.applyBrakes` behaviour: pressing the wheel brakes
    // also cancels the parking brake (`/sim/controls/brake-cancels-parking-brake`,
    // defaults.xml = true). The G91 starts on the ground with brake-parking=1
    // (its set-gear-down-script), so without this the aircraft stays braked even
    // when the wheel-brake control is released (C200).
    let cancels = props.get_bool("/sim/controls/brake-cancels-parking-brake", true);
    if cancels
        && writes.iter().any(|(path, value)| {
            *value > 0.5
                && (path == ControlAxis::BrakeLeft.path() || path == ControlAxis::BrakeRight.path())
        })
        && !writes
            .iter()
            .any(|(p, _)| p == "/controls/gear/brake-parking")
    {
        writes.push(("/controls/gear/brake-parking".to_string(), 0.0));
    }
    for (path, value) in writes {
        props.set(&path, PropValue::Float(value));
        if let Some(tx) = fdm {
            // FGControls → FCS: JSBSim reads fcs/*-cmd-norm, not the FG-side
            // controls path (same rules/signs as jsbsim::glue::RULES).
            if let Some(rule) = fg_sim::jsbsim::glue::RULES
                .iter()
                .find(|r| r.source == path)
            {
                let _ = tx.send(interact::FdmCommand::Set(
                    rule.target.to_string(),
                    value * rule.scale,
                ));
            }
            let is_rule = fg_sim::jsbsim::glue::RULES.iter().any(|r| r.source == path);
            let tail = match path.strip_prefix("/fdm/jsbsim/") {
                Some(tail) => Some(tail.to_string()),
                None if is_rule || crate::fdm_paths::references(&path, roots) => Some(path.clone()),
                None => None,
            };
            if let Some(tail) = tail {
                let _ = tx.send(interact::FdmCommand::Set(tail, value));
            }
        }
    }
}
