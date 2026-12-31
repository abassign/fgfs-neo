//! Unit tests for the control device manager (see `mod.rs`).

use super::*;

#[test]
fn axis_paths_match_the_glue_table() {
    let rules = &crate::jsbsim::glue::RULES;
    for axis in ControlAxis::ALL {
        assert!(
            rules.iter().any(|r| r.source == axis.path()),
            "{} non è nella tabella glue",
            axis.path()
        );
    }
    assert_eq!(ControlAxis::parse("aileron"), Some(ControlAxis::Aileron));
    assert_eq!(ControlAxis::Throttle.range(), (0.0, 1.0));
}

#[test]
fn virtual_axis_is_clamped_and_reported() {
    let mut m = ControlManager::new();
    let w = m.set_axis("virtual", ControlAxis::Aileron, 9.0).unwrap();
    assert_eq!(w, vec![("/controls/flight/aileron".into(), 1.0)]);
    let w = m.set_axis("virtual", ControlAxis::Throttle, -5.0).unwrap();
    assert_eq!(w, vec![("/controls/engines/engine/throttle".into(), 0.0)]);
    assert!(m.set_axis("other", ControlAxis::Rudder, 0.0).is_err());
    let w = m.set_control("virtual", "brakes", 1.0).unwrap();
    assert_eq!(w.len(), 2);
    let report = m.report(|path| if path.ends_with("aileron") { 0.25 } else { 0.0 });
    let virtual_dev = &report["devices"][0];
    assert_eq!(virtual_dev["id"], "virtual");
    assert!(
        virtual_dev["axes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == "aileron" && a["value"] == 0.25)
    );
}

#[test]
fn js_event_parsing() {
    // js_event: u32 time, i16 value, u8 type, u8 number (little endian).
    let mut buf = [0u8; 8];
    buf[4..6].copy_from_slice(&(-12345i16).to_le_bytes());
    buf[6] = 2; // JS_EVENT_AXIS
    buf[7] = 1;
    assert_eq!(
        linux::parse_js_event(&buf),
        Some(InputEvent::Axis {
            index: 1,
            value: -12345.0 / 32767.0
        })
    );
    buf[4..6].copy_from_slice(&1i16.to_le_bytes());
    buf[6] = 1; // JS_EVENT_BUTTON
    buf[7] = 3;
    assert_eq!(
        linux::parse_js_event(&buf),
        Some(InputEvent::Button {
            index: 3,
            pressed: true
        })
    );
    buf[6] = 0x80 | 2; // init flag + axis
    assert!(matches!(
        linux::parse_js_event(&buf),
        Some(InputEvent::Axis { .. })
    ));
    buf[6] = 0; // JS_EVENT_INIT alone: ignored
    assert_eq!(linux::parse_js_event(&buf), None);
}

#[test]
fn proc_devices_classify_keyboard_mouse_and_joystick() {
    let text = r#"I: Bus=0003 Vendor=046d Product=c339 Version=0111
N: Name="Logitech PRO Gaming Keyboard"
H: Handlers=sysrq kbd leds event6

I: Bus=0003 Vendor=046d Product=407f Version=0111
N: Name="Logitech G502"
H: Handlers=sysrq kbd leds event2 mouse0

I: Bus=0003 Vendor=06a3 Product=0763 Version=0111
N: Name="Saitek X52"
H: Handlers=js0 event9
"#;
    let devs = linux::parse_proc_devices(text);
    assert!(
        devs.iter()
            .any(|d| d.kind == DeviceKind::Keyboard && d.name.contains("Logitech"))
    );
    assert!(
        devs.iter()
            .any(|d| d.kind == DeviceKind::Mouse && d.name.contains("G502"))
    );
    let joy = devs
        .iter()
        .find(|d| d.kind == DeviceKind::Joystick)
        .unwrap();
    assert!(joy.name.contains("Saitek"));
    assert_eq!(joy.path.as_deref(), Some("/dev/input/js0"));
}

struct DummySource;
impl InputSource for DummySource {
    fn poll(&mut self) -> Vec<InputEvent> {
        Vec::new()
    }
}

fn fake_device(id: &str, name: &str, key: &str, cal: DeviceCalibration) -> Physical {
    Physical {
        info: DeviceInfo {
            id: id.into(),
            name: name.into(),
            kind: DeviceKind::Joystick,
            transport: Transport::Local,
            path: Some(format!("/dev/input/{id}")),
            status: String::new(),
            readable: true,
        },
        profile_key: key.into(),
        axes: HashMap::new(),
        buttons: HashMap::new(),
        button_state: HashMap::new(),
        button_last: HashMap::new(),
        source: Box::new(DummySource),
        last: HashMap::new(),
        cal,
    }
}

#[test]
fn every_control_device_keeps_its_own_axes_and_buttons_table() {
    let mut m = ControlManager {
        physical: vec![
            fake_device(
                "js:0",
                "Saitek Saitek X52 Flight Control System",
                "Saitek Saitek X52 Flight Control System",
                DeviceCalibration::default_controls(),
            ),
            fake_device(
                "js:1",
                "Thrustmaster T.Flight Stick X",
                "Thrustmaster T.Flight Stick X",
                DeviceCalibration::default(),
            ),
        ],
        builtin: Vec::new(),
        virtual_axes: ControlAxis::ALL.iter().map(|a| (*a, 0.0)).collect(),
        virtual_controls: HashMap::new(),
        fgdata: None,
        profiles: HashMap::new(),
        capture: None,
        gear_down: false,
    };
    m.set_axis_cal("js:0", 0, "action", "aileron").unwrap();
    m.set_axis_cal("js:1", 0, "action", "rudder").unwrap();
    m.set_button_action("js:0", 5, "brakes").unwrap();
    m.set_button_action("js:1", 5, "gear-down").unwrap();
    assert_eq!(m.profiles.len(), 2, "una tabella salvata per dispositivo");
    let x52 = &m.profiles["Saitek Saitek X52 Flight Control System"];
    let tf = &m.profiles["Thrustmaster T.Flight Stick X"];
    assert_eq!(x52.axes[&0].action.as_deref(), Some("aileron"));
    assert_eq!(tf.axes[&0].action.as_deref(), Some("rudder"));
    assert_eq!(x52.buttons[&5].action.as_deref(), Some("brakes"));
    assert_eq!(tf.buttons[&5].action.as_deref(), Some("gear-down"));
    let report = m.report(|_| 0.0);
    let devices = report["devices"].as_array().unwrap();
    let device_axes_action = |id: &str| -> Option<String> {
        devices
            .iter()
            .find(|d| d["id"] == id)?
            .get("axes")?
            .as_array()?
            .iter()
            .find(|a| a["id"] == "axis0")?
            .get("action")?
            .as_str()
            .map(str::to_string)
    };
    assert_eq!(device_axes_action("js:0").as_deref(), Some("aileron"));
    assert_eq!(device_axes_action("js:1").as_deref(), Some("rudder"));
    // Reloading the saved map restores each device from its own entry.
    let saved = m.profiles.clone();
    for dev in &mut m.physical {
        dev.cal = DeviceCalibration::default();
    }
    m.set_profiles(saved);
    assert_eq!(
        m.physical[0].cal.axes[&0].action.as_deref(),
        Some("aileron")
    );
    assert_eq!(m.physical[1].cal.axes[&0].action.as_deref(), Some("rudder"));
    // Two identical models get distinct keys (`name_0`, `name_1`).
    assert_eq!(profile_key("T.Flight Stick X", 0, 1), "T.Flight Stick X");
    assert_eq!(profile_key("T.Flight Stick X", 0, 2), "T.Flight Stick X_0");
    assert_eq!(profile_key("T.Flight Stick X", 1, 2), "T.Flight Stick X_1");
}
