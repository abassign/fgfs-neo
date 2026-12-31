//! Bridge to a running FlightGear instance (F2).
//!
//! Two transports are implemented:
//!
//! * **httpd JSON** (`GET /json/<path>?d=N`, [`FgClient`]): one request for the
//!   whole tree costs FG about a frame, so polling is expensive;
//! * **websocket mirror** (`/PropertyTreeMirror/<path>`, [`mirror`]): FG pushes
//!   the tree once and then only the changed values (~10 Hz), which is what the
//!   live viewer uses by default. Shared memory comes later.
//!
//! [`paths`] resolves where the *external* FlightGear trees live (data, build,
//! aircraft): run time, never compile time.

pub mod control;
pub mod jsbsim;
pub mod live;
pub mod mirror;
pub mod net_fdm;
pub mod paths;
pub mod rates;
pub mod weather;
pub mod ws;

pub use mirror::{Delta, MirrorTree, PropertyMirror};

use std::time::Duration;

use anyhow::{Context, anyhow};
use fg_scene::props::{PropMap, PropValue};

#[derive(Clone, Debug)]
pub struct SimState {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
    /// Height of the reference point above the ground, from the FDM (`h-agl`).
    /// Used to check that the visual model is actually standing on the ground.
    pub agl_m: f64,
    pub heading_deg: f64,
    pub pitch_deg: f64,
    pub roll_deg: f64,
    pub gear_norm: f64,
    pub flap_norm: f64,
    /// Calibrated airspeed, knots (the airspeed indicator's source).
    pub vcas_kt: f64,
    /// Climb rate, feet per second (the vertical-speed indicator's source).
    pub climb_rate_fps: f64,
}

impl SimState {
    /// What FlightGear publishes about its own state, with **FG's names**
    /// (`/orientation/*-deg`, `/position/*`, `/velocities/*`).
    ///
    /// In FG the `FGInterface`/FDM glue writes this group after every step and
    /// the aircraft reads it everywhere — `Nasal/Ambient/ambient_data.nas` takes
    /// the sun angle from `/orientation/heading-deg|pitch-deg`, the accelerometer
    /// gauge from `/accelerations/pilot-gdamped`. The *FG* transport already
    /// carried these (`NetFdm::props`); a stand-alone JSBSim only sends the state
    /// packet, so the loop has to publish the same group or `getprop` returns
    /// `nil` and the scripts stop with "nil used in numeric context" (C161).
    ///
    /// Only what the state actually knows: no invented values.
    pub fn fg_props(&self) -> Vec<(String, f64)> {
        vec![
            ("/orientation/heading-deg".to_string(), self.heading_deg),
            ("/orientation/pitch-deg".to_string(), self.pitch_deg),
            ("/orientation/roll-deg".to_string(), self.roll_deg),
            ("/position/latitude-deg".to_string(), self.lat_deg),
            ("/position/longitude-deg".to_string(), self.lon_deg),
            ("/position/altitude-ft".to_string(), self.alt_m / 0.3048),
            ("/position/altitude-agl-ft".to_string(), self.agl_m / 0.3048),
            ("/velocities/vc-kts".to_string(), self.vcas_kt),
            ("/velocities/climb-fps".to_string(), self.climb_rate_fps),
            ("/gear/gear/position-norm".to_string(), self.gear_norm),
        ]
    }
}

/// One coherent read: position/attitude plus the animated properties.
#[derive(Debug)]
pub struct Snapshot {
    pub state: SimState,
    pub props: PropMap,
}

/// FG's current view, for A/B screenshots (`--fg-view`).
///
/// `quat` is FG's `mViewOrientation` (`sim/current-view/debug/orientation-*`):
/// it maps ECEF directions into the OpenGL camera frame (x right, y up, z back).
pub struct ViewState {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
    pub quat: [f32; 4],
    pub fov_deg: f32,
}

#[derive(Clone)]
pub struct FgClient {
    base: String,
    agent: ureq::Agent,
}

impl FgClient {
    /// `host:port`, e.g. `127.0.0.1:8080`.
    pub fn new(addr: &str) -> anyhow::Result<Self> {
        let base = if addr.starts_with("http://") || addr.starts_with("https://") {
            addr.trim_end_matches('/').to_string()
        } else {
            format!("http://{}", addr.trim_end_matches('/'))
        };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(1500)))
            .build()
            .into();
        Ok(Self { base, agent })
    }

    fn get_json(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        self.get_json_depth(path, 0)
    }

    /// Whole property tree in one request (`/json/?d=N`).
    fn get_json_root(&self, depth: u32) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/json/?d={}", self.base, depth);
        self.get_json_url(&url)
    }

    fn get_json_depth(&self, path: &str, depth: u32) -> anyhow::Result<serde_json::Value> {
        let url = format!("{}/json/{}?d={}", self.base, path, depth);
        self.get_json_url(&url)
    }

    fn get_json_url(&self, url: &str) -> anyhow::Result<serde_json::Value> {
        let mut res = self
            .agent
            .get(url)
            .call()
            .with_context(|| format!("FG non raggiungibile: {url}"))?;
        let body = res
            .body_mut()
            .read_to_string()
            .with_context(|| format!("lettura risposta FG: {url}"))?;
        serde_json::from_str(&body).with_context(|| format!("JSON FG non valido: {url}"))
    }

    /// Set a property via `POST /json/<path>` (`{"value": …}`).
    ///
    /// Used for FG's own knobs, not for flight controls: the renderer only
    /// reads state today.
    pub fn set_value(&self, path: &str, value: serde_json::Value) -> anyhow::Result<()> {
        let url = format!("{}/json/{}", self.base, path.trim_matches('/'));
        let body = serde_json::json!({ "value": value }).to_string();
        self.agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(body)
            .with_context(|| format!("scrittura di {path} in FG"))?;
        Ok(())
    }

    /// Run an FG command through FG's httpd: `POST /run.cgi?value=<command>`
    /// with the arguments as `{"children":[{"name":k,"value":v}, …]}`.
    ///
    /// This is the **only write path** into a running FlightGear (the property
    /// mirror websocket is read-only), and it is how a cockpit `<pick>` reaches
    /// the real simulation: FG executes the very same `<binding>`, so JSBSim
    /// sees the input and publishes back the position the switch is drawn at.
    /// Reference: `flightgear/src/Network/http/RunUriHandler.cxx`; the argument
    /// shape is the one `tools/fg-panels/serve.py` proved against a live FG.
    pub fn run_command(&self, command: &str, args: &[(String, String)]) -> anyhow::Result<String> {
        let url = format!("{}/run.cgi?value={}", self.base, command);
        let children: Vec<serde_json::Value> = args
            .iter()
            .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
            .collect();
        let body = serde_json::json!({ "children": children }).to_string();
        let mut res = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(body)
            .with_context(|| format!("FG /run.cgi {command}"))?;
        let text = res
            .body_mut()
            .read_to_string()
            .with_context(|| format!("lettura risposta FG: {url}"))?;
        Ok(text.trim().to_string())
    }

    /// FG only propagates value changes to **parent** listeners when
    /// `/sim/property-locking/parent_listeners` is on (`props.cxx`:
    /// `s_property_change_parent_listeners`); without it a mirror of `/` would
    /// only see changes under `/sim` (which sets `VALUE_CHANGED_DOWN`).
    pub fn enable_parent_listeners(&self) -> anyhow::Result<()> {
        self.set_value(
            "/sim/property-locking/parent_listeners",
            serde_json::Value::Bool(true),
        )
    }

    pub fn get_f64(&self, path: &str) -> anyhow::Result<f64> {
        let v = self.get_json(path)?;
        v.get("value")
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| anyhow!("proprieta' FG senza valore numerico: {path}"))
    }

    pub fn get_bool(&self, path: &str) -> anyhow::Result<bool> {
        let v = self.get_json(path)?;
        v.get("value")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| anyhow!("proprieta' FG senza valore booleano: {path}"))
    }

    /// Fetch a set of property subtrees and flatten them into a `PropMap`.
    pub fn props(&self, roots: &[(&str, u32)]) -> anyhow::Result<PropMap> {
        let mut map = PropMap::new();
        for (root, depth) in roots {
            let value = self.get_json_depth(root, *depth)?;
            flatten_props(&value, &mut map);
        }
        Ok(map)
    }

    /// Read the state and the property subtrees needed by the animations.
    pub fn snapshot(&self, roots: &[(&str, u32)]) -> anyhow::Result<Snapshot> {
        Ok(Snapshot {
            state: self.state()?,
            props: self.props(roots)?,
        })
    }

    /// One HTTP request for the **whole** property tree at `depth`.
    ///
    /// FG's httpd is served from the main loop: every request costs about one
    /// frame (~47 ms measured), so asking for one tree is far cheaper than
    /// 9 subtrees + 8 single properties. The state is derived from the same
    /// snapshot, so it is coherent with the animations.
    pub fn snapshot_tree(&self, depth: u32) -> anyhow::Result<Snapshot> {
        let value = self.get_json_root(depth)?;
        let mut props = PropMap::new();
        flatten_props(&value, &mut props);
        let state = state_from_props(&props)?;
        Ok(Snapshot { state, props })
    }

    /// Current view pose (eye + absolute orientation + field of view).
    pub fn view(&self) -> anyhow::Result<ViewState> {
        let value = self.get_json_depth("sim/current-view", 4)?;
        let mut props = PropMap::new();
        flatten_props(&value, &mut props);
        let num = |path: &str| {
            props
                .get(path)
                .and_then(PropValue::as_number)
                .ok_or_else(|| anyhow!("vista FG senza {path}"))
        };
        Ok(ViewState {
            lat_deg: num("/sim/current-view/viewer-lat-deg")?,
            lon_deg: num("/sim/current-view/viewer-lon-deg")?,
            alt_m: num("/sim/current-view/viewer-elev-ft")? * 0.3048,
            quat: [
                num("/sim/current-view/debug/orientation-w")? as f32,
                num("/sim/current-view/debug/orientation-x")? as f32,
                num("/sim/current-view/debug/orientation-y")? as f32,
                num("/sim/current-view/debug/orientation-z")? as f32,
            ],
            fov_deg: num("/sim/current-view/field-of-view")? as f32,
        })
    }

    pub fn state(&self) -> anyhow::Result<SimState> {
        let lat_deg = self.get_f64("position/latitude-deg")?;
        let lon_deg = self.get_f64("position/longitude-deg")?;
        let alt_ft = self.get_f64("position/altitude-ft")?;
        let heading_deg = self.get_f64("orientation/heading-deg")?;
        let pitch_deg = self.get_f64("orientation/pitch-deg")?;
        let roll_deg = self.get_f64("orientation/roll-deg")?;

        // Optional properties: an older FG build may not expose them.
        let gear_norm = self
            .get_f64("gear/gear-position-norm")
            .or_else(|_| self.get_bool("controls/gear/gear-down").map(f64::from))
            .unwrap_or(0.0);
        let flap_norm = self
            .get_f64("surface-positions/flap-pos-norm")
            .unwrap_or(0.0);

        let agl_ft = self.get_f64("position/altitude-agl-ft").unwrap_or(0.0);

        Ok(SimState {
            lat_deg,
            lon_deg,
            alt_m: alt_ft * 0.3048,
            agl_m: agl_ft * 0.3048,
            heading_deg,
            pitch_deg,
            roll_deg,
            gear_norm,
            flap_norm,
            vcas_kt: self.get_f64("velocities/vc-kts").unwrap_or(0.0),
            climb_rate_fps: self.get_f64("velocities/vertical-speed-fps").unwrap_or(0.0),
        })
    }
}

pub(crate) fn state_from_props(props: &PropMap) -> anyhow::Result<SimState> {
    let num = |path: &str| -> anyhow::Result<f64> {
        props
            .get(path)
            .and_then(PropValue::as_number)
            .ok_or_else(|| anyhow!("proprieta' FG assente o non numerica: {path}"))
    };
    let gear_norm = props
        .get("/gear/gear-position-norm")
        .and_then(PropValue::as_number)
        .or_else(|| {
            props
                .get("/controls/gear/gear-down")
                .and_then(PropValue::as_bool)
                .map(|b| if b { 1.0 } else { 0.0 })
        })
        .unwrap_or(0.0);
    let flap_norm = props
        .get("/surface-positions/flap-pos-norm")
        .and_then(PropValue::as_number)
        .unwrap_or(0.0);
    Ok(SimState {
        lat_deg: num("/position/latitude-deg")?,
        lon_deg: num("/position/longitude-deg")?,
        alt_m: num("/position/altitude-ft")? * 0.3048,
        agl_m: props
            .get("/position/altitude-agl-ft")
            .and_then(PropValue::as_number)
            .unwrap_or(0.0)
            * 0.3048,
        heading_deg: num("/orientation/heading-deg")?,
        pitch_deg: num("/orientation/pitch-deg")?,
        roll_deg: num("/orientation/roll-deg")?,
        gear_norm,
        flap_norm,
        vcas_kt: props
            .get("/velocities/vc-kts")
            .and_then(PropValue::as_number)
            .unwrap_or(0.0),
        climb_rate_fps: props
            .get("/velocities/vertical-speed-fps")
            .and_then(PropValue::as_number)
            .unwrap_or(0.0),
    })
}

fn flatten_props(node: &serde_json::Value, map: &mut PropMap) {
    if let (Some(path), Some(value)) = (
        node.get("path").and_then(serde_json::Value::as_str),
        node.get("value"),
    ) {
        let value = match value {
            serde_json::Value::Number(n) => n.as_f64().map(PropValue::Number),
            serde_json::Value::Bool(b) => Some(PropValue::Bool(*b)),
            serde_json::Value::String(s) => Some(PropValue::Text(s.clone())),
            _ => None,
        };
        if let Some(value) = value {
            map.insert(path.to_string(), value);
        }
    }
    if let Some(children) = node.get("children").and_then(serde_json::Value::as_array) {
        for child in children {
            flatten_props(child, map);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_is_published_with_flightgears_names() {
        // FG's `FGInterface` writes this group after every step; a stand-alone
        // JSBSim only sends the state packet, so the loop publishes it (C161).
        let state = SimState {
            lat_deg: 47.2588,
            lon_deg: 11.3309,
            alt_m: 584.5,
            agl_m: 1.5,
            heading_deg: 80.0,
            pitch_deg: 2.0,
            roll_deg: -1.0,
            gear_norm: 1.0,
            flap_norm: 0.0,
            vcas_kt: 0.0,
            climb_rate_fps: 0.0,
        };
        let props: std::collections::HashMap<String, f64> = state.fg_props().into_iter().collect();
        assert_eq!(props["/orientation/heading-deg"], 80.0);
        assert_eq!(props["/orientation/pitch-deg"], 2.0);
        assert_eq!(props["/orientation/roll-deg"], -1.0);
        assert_eq!(props["/position/latitude-deg"], 47.2588);
        // Feet, like every FG altitude.
        assert_eq!(props["/position/altitude-ft"], 584.5 / 0.3048);
        assert_eq!(props["/position/altitude-agl-ft"], 1.5 / 0.3048);
        assert_eq!(props["/gear/gear/position-norm"], 1.0);
    }
}
