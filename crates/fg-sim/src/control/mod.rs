//! # Mechanism: FGFS control devices and aircraft control axes
//!
//! FlightGear acts on the aircraft through the properties `/controls/**`
//! (`FGControls`), which its input devices drive: joystick/HID
//! (`Input/Joysticks/*.xml`), Linux event devices (`Input/Event/**`),
//! keyboard and mouse (`FGMouseInput`, key bindings). Remote controls are
//! transports of the same device model (UDP/TCP), added by this port.
//!
//! Reference: FlightGear `src/FGControls.cxx` (`/controls/flight/*`,
//! `/controls/engines/*`, `/controls/gear/*`), `src/Input/FGMouseInput.cxx`,
//! `src/Input/Joystick.*`, and our copy table in
//! `fg-sim/src/jsbsim/glue.rs` (same paths and signs).
//!
//! Contract:
//! - one [`ControlAxis`] per FG axis, with its FG property path and range;
//! - every input source (physical joystick, virtual/browser device, future
//!   UDP/TCP endpoint) produces [`InputEvent`]s, never writes the tree itself;
//! - [`ControlManager::poll`] and the command methods return `(path, value)`
//!   writes for the FG property tree (clamped to the axis range);
//! - devices are described by [`DeviceKind`] + [`Transport`], so a new
//!   transport is an adapter of [`InputSource`], not a new mechanism;
//! - no `unsafe`; Linux joystick events are parsed from their 8-byte ABI.
//!
//! Verified by: `axis_paths_match_the_glue_table`, `virtual_axis_is_clamped`,
//! `js_event_parsing`, `proc_devices_classify_keyboard_mouse_and_joystick`.
//! Not supported yet: evdev reading (devices are discovered and reported),
//! UDP/TCP listeners (transport enum and source port are ready), per-aircraft
//! input profiles (the default four-axis mapping is used).

mod button;
mod calibration;
mod linux;
mod profile;
mod report;

pub use calibration::{
    AxisCalibration, BUTTON_ACTIONS, ButtonCalibration, ButtonMode, DeviceCalibration,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// One FlightGear control axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlAxis {
    Aileron,
    Elevator,
    Rudder,
    ElevatorTrim,
    AileronTrim,
    RudderTrim,
    Throttle,
    Flaps,
    Speedbrake,
    BrakeLeft,
    BrakeRight,
}

impl ControlAxis {
    /// All axes exposed by the Control tab, in display order.
    pub const ALL: &'static [ControlAxis] = &[
        Self::Aileron,
        Self::Elevator,
        Self::Rudder,
        Self::ElevatorTrim,
        Self::AileronTrim,
        Self::RudderTrim,
        Self::Throttle,
        Self::Flaps,
        Self::Speedbrake,
        Self::BrakeLeft,
        Self::BrakeRight,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Aileron => "aileron",
            Self::Elevator => "elevator",
            Self::Rudder => "rudder",
            Self::ElevatorTrim => "elevator-trim",
            Self::AileronTrim => "aileron-trim",
            Self::RudderTrim => "rudder-trim",
            Self::Throttle => "throttle",
            Self::Flaps => "flaps",
            Self::Speedbrake => "speedbrake",
            Self::BrakeLeft => "brake-left",
            Self::BrakeRight => "brake-right",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aileron => "Aileron",
            Self::Elevator => "Elevator",
            Self::Rudder => "Rudder",
            Self::ElevatorTrim => "Elevator trim",
            Self::AileronTrim => "Aileron trim",
            Self::RudderTrim => "Rudder trim",
            Self::Throttle => "Throttle",
            Self::Flaps => "Flaps",
            Self::Speedbrake => "Speedbrake",
            Self::BrakeLeft => "Brake left",
            Self::BrakeRight => "Brake right",
        }
    }

    /// FG property driven by this axis (`FGControls`, same names as glue.rs).
    pub fn path(self) -> &'static str {
        match self {
            Self::Aileron => "/controls/flight/aileron",
            Self::Elevator => "/controls/flight/elevator",
            Self::Rudder => "/controls/flight/rudder",
            Self::ElevatorTrim => "/controls/flight/elevator-trim",
            Self::AileronTrim => "/controls/flight/aileron-trim",
            Self::RudderTrim => "/controls/flight/rudder-trim",
            Self::Throttle => "/controls/engines/engine/throttle",
            Self::Flaps => "/controls/flight/flaps",
            Self::Speedbrake => "/controls/flight/speedbrake",
            Self::BrakeLeft => "/controls/gear/brake-left",
            Self::BrakeRight => "/controls/gear/brake-right",
        }
    }

    pub fn range(self) -> (f64, f64) {
        match self {
            Self::Aileron
            | Self::Elevator
            | Self::Rudder
            | Self::ElevatorTrim
            | Self::AileronTrim
            | Self::RudderTrim => (-1.0, 1.0),
            _ => (0.0, 1.0),
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        Self::ALL.iter().copied().find(|a| a.id() == t)
    }

    /// Match an FG property path (`/controls/flight/aileron`, …).
    pub fn from_path(path: &str) -> Option<Self> {
        let p = path.trim();
        let p = if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        };
        Self::ALL.iter().copied().find(|a| a.path() == p)
    }

    pub fn clamp(self, value: f64) -> f64 {
        let (min, max) = self.range();
        if value.is_finite() {
            value.clamp(min, max)
        } else {
            0.0
        }
    }
}

/// Kind of control device known to FGFS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Joystick,
    Event,
    Keyboard,
    Mouse,
    Network,
    Virtual,
}

impl DeviceKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Joystick => "joystick",
            Self::Event => "event",
            Self::Keyboard => "keyboard",
            Self::Mouse => "mouse",
            Self::Network => "network",
            Self::Virtual => "virtual",
        }
    }
}

/// Transport carrying the device events. UDP/TCP are the remote extensions:
/// an adapter only has to fill an [`InputSource`] and declare this transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Local,
    Window,
    Http,
    Udp,
    Tcp,
}

impl Transport {
    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Window => "window",
            Self::Http => "http",
            Self::Udp => "udp",
            Self::Tcp => "tcp",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub transport: Transport,
    pub path: Option<String>,
    pub status: String,
    pub readable: bool,
}

/// Raw event from an input source (normalized axes -1..1, buttons bool).
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    Axis { index: u32, value: f32 },
    Button { index: u32, pressed: bool },
}

/// Discrete action bound to a joystick button by an FG profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ButtonAction {
    Brakes {
        on: bool,
    },
    Gear {
        down: bool,
    },
    /// `controls.gearToggle()`: flip `/controls/gear/gear-down`.
    GearToggle,
}

#[derive(Clone, Debug)]
pub struct ButtonMapping {
    pub index: u32,
    pub action: ButtonAction,
}

/// Port for any device adapter: physical joystick today, UDP/TCP endpoints
/// tomorrow. The manager polls it from the viewer frame loop.
pub trait InputSource: Send {
    fn poll(&mut self) -> Vec<InputEvent>;
}

/// Write for the FG property tree.
pub type ControlWrite = (String, f64);

struct Physical {
    info: DeviceInfo,
    /// Key of this device's saved calibration: the device name when unique,
    /// `name_<occurrence>` when two identical models are connected, so each
    /// device keeps its own axes/buttons table.
    profile_key: String,
    axes: HashMap<u32, f64>,
    buttons: HashMap<u32, bool>,
    button_state: HashMap<u32, u8>,
    button_last: HashMap<u32, Instant>,
    source: Box<dyn InputSource>,
    last: HashMap<u32, f64>,
    cal: DeviceCalibration,
}

struct Capture {
    device: String,
    min: HashMap<u32, f64>,
    max: HashMap<u32, f64>,
}

/// All control devices and their mapping to FG control properties.
pub struct ControlManager {
    physical: Vec<Physical>,
    builtin: Vec<DeviceInfo>,
    virtual_axes: HashMap<ControlAxis, f64>,
    virtual_controls: HashMap<&'static str, f64>,
    fgdata: Option<PathBuf>,
    profiles: HashMap<String, DeviceCalibration>,
    capture: Option<Capture>,
    /// Last known `/controls/gear/gear-down`, for `controls.gearToggle()`
    /// (the T.Flight Stick X's gear button).
    gear_down: bool,
}

impl Default for ControlManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlManager {
    pub fn new() -> Self {
        Self::with_fgdata(None)
    }

    pub fn with_fgdata(fgdata: Option<PathBuf>) -> Self {
        let mut manager = Self {
            physical: Vec::new(),
            builtin: Vec::new(),
            virtual_axes: ControlAxis::ALL.iter().map(|a| (*a, 0.0)).collect(),
            virtual_controls: HashMap::from([
                ("gear-down", 0.0),
                ("brakes", 0.0),
                ("parking-brake", 0.0),
            ]),
            fgdata,
            profiles: HashMap::new(),
            capture: None,
            gear_down: false,
        };
        manager.refresh();
        manager
    }

    /// Rediscover local devices (hotplug: the Saitek can be plugged in while
    /// the viewer is running) and load the matching FG joystick profile.
    pub fn refresh(&mut self) {
        let discovered = linux::discover();
        // Per-name totals so identical joysticks get distinct calibration keys.
        let mut name_totals: HashMap<String, usize> = HashMap::new();
        for d in &discovered {
            if d.kind == DeviceKind::Joystick {
                *name_totals.entry(d.name.clone()).or_insert(0) += 1;
            }
        }
        let mut seen_names: HashMap<String, usize> = HashMap::new();
        let joystick_paths: Vec<String> = discovered
            .iter()
            .filter(|d| d.kind == DeviceKind::Joystick)
            .filter_map(|d| d.path.clone())
            .collect();
        self.physical.retain(|p| {
            p.info
                .path
                .as_deref()
                .is_none_or(|p| joystick_paths.iter().any(|x| x == p))
        });
        let mut builtin = Vec::new();
        for mut info in discovered {
            match info.kind {
                DeviceKind::Keyboard | DeviceKind::Mouse => {
                    info.transport = Transport::Window;
                    if info.status.is_empty() {
                        info.status = "finestra viewer".into();
                    }
                    if !builtin.iter().any(|b: &DeviceInfo| b.id == info.id) {
                        builtin.push(info);
                    }
                }
                DeviceKind::Joystick => {
                    let occurrence = seen_names.entry(info.name.clone()).or_insert(0);
                    let key = profile_key(
                        &info.name,
                        *occurrence,
                        name_totals.get(&info.name).copied().unwrap_or(1),
                    );
                    *occurrence += 1;
                    if let Some(existing) =
                        self.physical.iter_mut().find(|p| p.info.path == info.path)
                    {
                        existing.info.name = info.name;
                        existing.info.readable = info.readable;
                        existing.profile_key = key;
                        continue;
                    }
                    let Some(source) = linux::open_joystick(info.path.as_deref()) else {
                        info.status = "rilevato, non leggibile (gruppo input/permessi)".into();
                        builtin.push(info);
                        continue;
                    };
                    let profile = self
                        .fgdata
                        .as_deref()
                        .and_then(|fg| profile::match_profile(fg, &info.name));
                    let (default_cal, status) = match profile {
                        Some(p) => (
                            DeviceCalibration::from_profile(&p),
                            format!("attivo (profilo FG {})", p.file),
                        ),
                        None => (
                            DeviceCalibration::default_controls(),
                            "attivo (mappatura predefinita 4 assi)".into(),
                        ),
                    };
                    let cal = self.profiles.get(&key).cloned().unwrap_or(default_cal);
                    info.status = status;
                    let mut axes = HashMap::new();
                    for &i in cal.axes.keys() {
                        axes.insert(i, 0.0);
                    }
                    self.physical.push(Physical {
                        info,
                        profile_key: key,
                        axes,
                        buttons: HashMap::new(),
                        button_state: HashMap::new(),
                        button_last: HashMap::new(),
                        source,
                        last: HashMap::new(),
                        cal,
                    });
                }
                _ => {
                    if !builtin.iter().any(|b: &DeviceInfo| b.id == info.id) {
                        builtin.push(info);
                    }
                }
            }
        }
        self.builtin = builtin;
    }

    /// Live `/controls/gear/gear-down` state, so `gearToggle()` knows which
    /// way to flip (the caller reads it from the tree each frame).
    pub fn set_gear_down(&mut self, down: bool) {
        self.gear_down = down;
    }

    /// Poll physical sources; returns the FG property writes for changed axes
    /// and button transitions (default four-axis joystick mapping).
    pub fn poll(&mut self) -> Vec<ControlWrite> {
        let mut writes = Vec::new();
        let mut capture = self.capture.take();
        for dev in &mut self.physical {
            let events = dev.source.poll();
            for ev in events {
                match ev {
                    InputEvent::Axis { index, value } => {
                        let v = (f64::from(value)).clamp(-1.0, 1.0);
                        dev.axes.insert(index, v);
                        if let Some(cap) = capture.as_mut()
                            && (cap.device == dev.info.id || cap.device == dev.info.name)
                        {
                            let lo = cap.min.entry(index).or_insert(v);
                            *lo = lo.min(v);
                            let hi = cap.max.entry(index).or_insert(v);
                            *hi = hi.max(v);
                        }
                        let mapped = dev.cal.axes.get(&index).and_then(|c| c.map(v));
                        let Some((axis, mapped)) = mapped else {
                            continue;
                        };
                        let prev = dev.last.insert(index, mapped);
                        if prev.is_none_or(|p| (p - mapped).abs() > 1e-4) {
                            writes.push((axis.path().to_string(), axis.clamp(mapped)));
                        }
                    }
                    InputEvent::Button { index, pressed } => {
                        dev.buttons.insert(index, pressed);
                        let w = button::handle_button_event(
                            dev,
                            index,
                            pressed,
                            Instant::now(),
                            self.gear_down,
                        );
                        if let Some((_, value)) =
                            w.iter().find(|(p, _)| p == "/controls/gear/gear-down")
                        {
                            self.gear_down = *value >= 0.5;
                        }
                        writes.extend(w);
                    }
                }
            }
        }
        self.capture = capture;
        writes
    }

    /// Calibration commands: `start`, `stop`, `apply`.
    pub fn calibrate(&mut self, device: &str, action: &str) -> Result<(), String> {
        match action {
            "start" => {
                let Some(idx) = self.physical_index(device) else {
                    return Err(format!("dispositivo «{device}» non trovato"));
                };
                let dev = &self.physical[idx];
                let mut min = HashMap::new();
                let mut max = HashMap::new();
                for (&i, &v) in &dev.axes {
                    min.insert(i, v);
                    max.insert(i, v);
                }
                self.capture = Some(Capture {
                    device: dev.info.name.clone(),
                    min,
                    max,
                });
                Ok(())
            }
            "stop" => {
                self.capture = None;
                Ok(())
            }
            "apply" => {
                let Some(cap) = self.capture.take() else {
                    return Err("nessuna cattura in corso".into());
                };
                let Some(idx) = self.physical_index(&cap.device) else {
                    return Ok(());
                };
                {
                    let dev = &mut self.physical[idx];
                    for (axis, lo) in cap.min {
                        let hi = cap.max.get(&axis).copied().unwrap_or(lo);
                        if (hi - lo).abs() > 0.02 {
                            let entry = dev.cal.axes.entry(axis).or_default();
                            entry.min = lo;
                            entry.max = hi;
                            entry.center = entry.center.clamp(lo, hi);
                        }
                    }
                    let key = dev.profile_key.clone();
                    self.profiles.insert(key, dev.cal.clone());
                }
                Ok(())
            }
            other => Err(format!("calibrate: azione sconosciuta {other}")),
        }
    }

    /// Edit one calibration field of an axis: `action`, `min`, `center`,
    /// `max`, `deadzone`, `exponent`, `invert`.
    pub fn set_axis_cal(
        &mut self,
        device: &str,
        index: u32,
        field: &str,
        value: &str,
    ) -> Result<(), String> {
        let Some(idx) = self.physical_index(device) else {
            return Err(format!("dispositivo «{device}» non trovato"));
        };
        let dev = &mut self.physical[idx];
        let cal = dev.cal.axes.entry(index).or_default();
        let num = || {
            value
                .parse::<f64>()
                .map_err(|_| format!("valore non numerico: {value}"))
        };
        match field {
            "action" => {
                cal.action = if value == "none" || value.is_empty() {
                    None
                } else {
                    Some(
                        ControlAxis::parse(value)
                            .ok_or_else(|| format!("asse sconosciuto: {value}"))?
                            .id()
                            .to_string(),
                    )
                };
            }
            "min" => cal.min = num()?.clamp(-1.0, 1.0),
            "center" => cal.center = num()?.clamp(-1.0, 1.0),
            "max" => cal.max = num()?.clamp(-1.0, 1.0),
            "deadzone" => cal.deadzone = num()?.clamp(0.0, 0.95),
            "exponent" => cal.exponent = num()?.clamp(0.1, 10.0),
            "invert" => cal.invert = matches!(value, "1" | "true" | "True" | "yes"),
            other => return Err(format!("campo calibrazione sconosciuto: {other}")),
        }
        if cal.min > cal.max {
            std::mem::swap(&mut cal.min, &mut cal.max);
        }
        cal.center = cal.center.clamp(cal.min, cal.max);
        let key = dev.profile_key.clone();
        self.profiles.insert(key, dev.cal.clone());
        Ok(())
    }

    pub fn profiles(&self) -> &HashMap<String, DeviceCalibration> {
        &self.profiles
    }

    pub fn set_profiles(&mut self, profiles: HashMap<String, DeviceCalibration>) {
        self.profiles = profiles;
        for dev in &mut self.physical {
            if let Some(cal) = self.profiles.get(&dev.profile_key) {
                dev.cal = cal.clone();
            }
        }
    }

    fn physical_index(&self, device: &str) -> Option<usize> {
        self.physical
            .iter()
            .position(|p| p.info.id == device)
            .or_else(|| {
                self.physical
                    .iter()
                    .position(|p| p.info.name == device || p.profile_key == device)
            })
    }

    /// Set a virtual/browser axis (from the Control tab or a remote bridge).
    pub fn set_axis(
        &mut self,
        device: &str,
        axis: ControlAxis,
        value: f64,
    ) -> Result<Vec<ControlWrite>, String> {
        if device != "virtual" {
            return Err(format!("dispositivo «{device}» non controllabile"));
        }
        let v = axis.clamp(value);
        self.virtual_axes.insert(axis, v);
        Ok(vec![(axis.path().to_string(), v)])
    }

    /// Set a virtual discrete control: `gear-down` (0/1) or `brakes` (0/1).
    pub fn set_control(
        &mut self,
        device: &str,
        control: &str,
        value: f64,
    ) -> Result<Vec<ControlWrite>, String> {
        if device != "virtual" {
            return Err(format!("dispositivo «{device}» non controllabile"));
        }
        let v = if value >= 0.5 { 1.0 } else { 0.0 };
        match control {
            "gear-down" => {
                self.virtual_controls.insert("gear-down", v);
                Ok(vec![("/controls/gear/gear-down".to_string(), v)])
            }
            "brakes" => {
                self.virtual_controls.insert("brakes", v);
                Ok(vec![
                    (ControlAxis::BrakeLeft.path().to_string(), v),
                    (ControlAxis::BrakeRight.path().to_string(), v),
                ])
            }
            "parking-brake" => {
                self.virtual_controls.insert("parking-brake", v);
                Ok(vec![("/controls/gear/brake-parking".to_string(), v)])
            }
            other => Err(format!("controllo sconosciuto: {other}")),
        }
    }
}

/// Key of one device's saved calibration. A unique device uses its FG name
/// (the format already in `control-profiles.json`); two identical models get
/// `name_0`, `name_1`, … so they never share an axes/buttons table.
fn profile_key(name: &str, occurrence: usize, total: usize) -> String {
    if total <= 1 {
        name.to_string()
    } else {
        format!("{name}_{occurrence}")
    }
}

/// Shared state used by the joystick reader thread (tests can build one).
#[derive(Default)]
pub(crate) struct JsState {
    pub(crate) events: Vec<InputEvent>,
}

pub(crate) type JsShared = Arc<Mutex<JsState>>;

#[cfg(test)]
mod tests;
