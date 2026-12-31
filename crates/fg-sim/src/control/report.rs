//! JSON report of the Control tab: devices, live values, calibration curves.

use serde_json::{Map, Value, json};

use super::*;

impl ControlManager {
    /// JSON report for the launcher Control tab. `live` reads current values
    /// from the viewer property tree.
    pub fn report(&self, live: impl Fn(&str) -> f64) -> Value {
        let mut devices = Vec::new();
        let axes: Vec<Value> = ControlAxis::ALL
            .iter()
            .map(|a| {
                let (min, max) = a.range();
                json!({
                    "id": a.id(), "name": a.label(),
                    "value": live(a.path()),
                    "min": min, "max": max,
                })
            })
            .collect();
        let actions = json!({
            "axes": ControlAxis::ALL.iter().map(|a| {
                let (min, max) = a.range();
                json!({
                    "id": a.id(), "label": a.label(), "path": a.path(),
                    "min": min, "max": max,
                })
            }).collect::<Vec<_>>(),
            "buttons": BUTTON_ACTIONS.iter().map(|(id, label)| {
                json!({ "id": id, "label": label })
            }).collect::<Vec<_>>(),
        });
        devices.push(json!({
            "id": "virtual",
            "name": "Control tab (virtuale)",
            "kind": DeviceKind::Virtual.id(),
            "transport": Transport::Http.id(),
            "path": Value::Null,
            "status": "attivo",
            "axes": axes,
            "buttons": [
                {"id": "gear-down", "name": "Carrello giù", "value": live("/controls/gear/gear-down") >= 0.5},
                {"id": "brakes", "name": "Freni ruota", "value": live(ControlAxis::BrakeLeft.path()) >= 0.5},
                {"id": "parking-brake", "name": "Freno di stazionamento", "value": live("/controls/gear/brake-parking") >= 0.5},
            ],
        }));
        for dev in &self.physical {
            let capturing = self
                .capture
                .as_ref()
                .is_some_and(|c| c.device == dev.info.id || c.device == dev.info.name);
            let mut keys: Vec<u32> = dev
                .axes
                .keys()
                .chain(dev.cal.axes.keys())
                .copied()
                .collect();
            keys.sort_unstable();
            keys.dedup();
            let axes: Vec<Value> = keys
                .into_iter()
                .map(|idx| {
                    let cal = dev.cal.axes.get(&idx);
                    let mut obj = Map::new();
                    obj.insert("id".into(), json!(format!("axis{idx}")));
                    obj.insert("name".into(), json!(format!("Asse {idx}")));
                    obj.insert(
                        "value".into(),
                        json!(dev.axes.get(&idx).copied().unwrap_or(0.0)),
                    );
                    obj.insert("min".into(), json!(-1.0));
                    obj.insert("max".into(), json!(1.0));
                    obj.insert("action".into(), json!(cal.and_then(|c| c.action.clone())));
                    if let Some(c) = cal {
                        obj.insert(
                            "cal".into(),
                            json!({
                                "min": c.min, "center": c.center, "max": c.max,
                                "deadzone": c.deadzone, "exponent": c.exponent,
                                "invert": c.invert,
                            }),
                        );
                    }
                    if capturing && let Some(cap) = &self.capture {
                        if let Some(v) = cap.min.get(&idx) {
                            obj.insert("raw_min".into(), json!(v));
                        }
                        if let Some(v) = cap.max.get(&idx) {
                            obj.insert("raw_max".into(), json!(v));
                        }
                    }
                    Value::Object(obj)
                })
                .collect();
            let mut bkeys: Vec<u32> = dev
                .buttons
                .keys()
                .chain(dev.cal.buttons.keys())
                .copied()
                .collect();
            bkeys.sort_unstable();
            bkeys.dedup();
            let buttons: Vec<Value> = bkeys
                .into_iter()
                .map(|idx| {
                    let cal = dev.cal.buttons.get(&idx);
                    let mode = cal.map(|b| b.mode).unwrap_or_default();
                    let initial = cal.map(|b| b.initial_state).unwrap_or(0);
                    let state = dev.button_state.get(&idx).copied().unwrap_or(initial as u8);
                    json!({
                        "id": format!("button{idx}"),
                        "name": format!("Pulsante {idx}"),
                        "value": dev.buttons.get(&idx).copied().unwrap_or(false),
                        "action": cal.and_then(|b| b.action.clone()),
                        "mode": match mode {
                            ButtonMode::Momentary => "momentary",
                            ButtonMode::Bistable => "bistable",
                            ButtonMode::MultiState => "multistate",
                        },
                        "initial_state": initial,
                        "state": state,
                        "states": 6,
                    })
                })
                .collect();
            let mut obj = Map::new();
            obj.insert("id".into(), json!(dev.info.id));
            obj.insert("name".into(), json!(dev.info.name));
            obj.insert("kind".into(), json!(dev.info.kind.id()));
            obj.insert("transport".into(), json!(dev.info.transport.id()));
            obj.insert("path".into(), json!(dev.info.path));
            obj.insert("status".into(), json!(dev.info.status));
            obj.insert("readable".into(), json!(dev.info.readable));
            obj.insert("axes".into(), Value::Array(axes));
            obj.insert("buttons".into(), Value::Array(buttons));
            obj.insert("capturing".into(), json!(capturing));
            devices.push(Value::Object(obj));
        }
        for info in &self.builtin {
            devices.push(json!({
                "id": info.id, "name": info.name,
                "kind": info.kind.id(), "transport": info.transport.id(),
                "path": info.path, "status": info.status,
                "readable": info.readable, "axes": [], "buttons": [],
            }));
        }
        json!({ "devices": devices, "actions": actions })
    }
}
