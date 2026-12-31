//! FlightGear joystick input profiles (`$FG_ROOT/Input/Joysticks/**.xml`).
//!
//! FG selects a profile by matching its `<name>` entries against the OS device
//! name (`Input/Joysticks/Saitek/X52.xml` lists e.g. "Saitek Saitek X52 Flight
//! Control System"). We parse the same files, keeping only what maps an axis or
//! button to a control:
//!
//! - `<axis n="…">` (or document order) → `property-scale` (`<property>`,
//!   `<factor>`, `<power>`) or `nasal` `controls.throttleAxis()`;
//! - `<button n="…">` → `nasal` `controls.applyBrakes(0|1)` and
//!   `controls.gearUp()/gearDown()`;
//! - all other bindings (views, radios, menus) are left to the viewer; they are
//!   listed as unsupported in the Control tab via the device status.
//!
//! Reference: FG `src/Input/Joystick.cxx` / `JoystickConfig.cxx`,
//! `$FG_ROOT/Input/Joysticks/Default/four-axis-joystick.xml`.
//! Verified by: `profile_axes_and_buttons_are_parsed`.

use std::path::{Path, PathBuf};

use roxmltree::{Document, Node};

use super::{ButtonAction, ButtonMapping, ControlAxis};

#[derive(Clone, Debug)]
pub struct AxisMapping {
    pub index: u32,
    pub axis: ControlAxis,
    pub factor: f64,
    pub power: f64,
    pub bias: f64,
    pub gain: f64,
}

impl AxisMapping {
    pub fn map(&self, raw: f64) -> f64 {
        let v = (raw * self.factor).clamp(-1.0, 1.0);
        let shaped = v.signum() * v.abs().powf(self.power);
        self.bias + self.gain * shaped
    }
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub file: String,
    pub axes: Vec<AxisMapping>,
    pub buttons: Vec<ButtonMapping>,
}

/// Find the profile whose `<name>` matches `device_name` and parse it.
pub fn match_profile(fgdata: &Path, device_name: &str) -> Option<Profile> {
    let root = fgdata.join("Input").join("Joysticks");
    let mut files = Vec::new();
    collect_xml(&root, &mut files);
    files.sort();
    let wanted = device_name.trim();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if !text
            .to_ascii_lowercase()
            .contains(&wanted.to_ascii_lowercase())
        {
            continue;
        }
        let Ok(doc) = Document::parse(&text) else {
            continue;
        };
        if !names(doc.root_element())
            .iter()
            .any(|n| n.eq_ignore_ascii_case(wanted))
        {
            continue;
        }
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .into_owned();
        return Some(parse_profile(doc.root_element(), rel));
    }
    None
}

fn collect_xml(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_xml(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
        {
            out.push(path);
        }
    }
}

fn names(root: Node<'_, '_>) -> Vec<String> {
    root.children()
        .filter(|n| n.is_element() && n.has_tag_name("name"))
        .filter_map(|n| n.text().map(|t| t.trim().to_string()))
        .collect()
}

fn text(node: Option<Node<'_, '_>>, tag: &str) -> Option<String> {
    node?
        .children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(|t| t.trim().to_string())
}

fn number(node: Option<Node<'_, '_>>, tag: &str, default: f64) -> f64 {
    text(node, tag)
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(default)
}

/// XML node index like SGPropertyNode's loader: `<axis n="N">` sets the
/// index, an element without `n` takes the next free one. `<number>` (see
/// [`platform_index`]) can then override it.
fn xml_index(node: Node<'_, '_>, counter: &mut u32) -> Option<u32> {
    match node
        .attribute("n")
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        Some(index) => {
            *counter = (*counter).max(index + 1);
            Some(index)
        }
        None => {
            let index = *counter;
            *counter += 1;
            Some(index)
        }
    }
}

/// FG `FGJoystickInput.cxx`: when `<number>` is present its platform child
/// (`<unix>` on Linux) replaces the XML index, and a platform not listed is
/// skipped. The T.Flight Stick X uses it to give the throttle axis 3 and the
/// rudder axis 2 (Windows swaps them), so document order is wrong.
fn platform_index(node: Node<'_, '_>) -> Option<Option<u32>> {
    let number = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("number"))?;
    let unix = number
        .children()
        .find(|n| n.is_element() && n.has_tag_name("unix"))
        .and_then(|n| n.text())
        .and_then(|t| t.trim().parse::<u32>().ok());
    Some(unix)
}

fn parse_profile(root: Node<'_, '_>, file: String) -> Profile {
    let mut axes = Vec::new();
    let mut axis_counter = 0u32;
    for node in root
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("axis"))
    {
        let Some(doc_index) = xml_index(node, &mut axis_counter) else {
            continue;
        };
        let index = match platform_index(node) {
            Some(Some(index)) => index,
            Some(None) => continue, // only other platforms: not for Linux
            None => doc_index,
        };
        if let Some(m) = parse_axis(node, index) {
            axes.push(m);
        }
    }
    let mut buttons = Vec::new();
    let mut button_counter = 0u32;
    for node in root
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("button"))
    {
        let Some(doc_index) = xml_index(node, &mut button_counter) else {
            continue;
        };
        let index = match platform_index(node) {
            Some(Some(index)) => index,
            Some(None) => continue,
            None => doc_index,
        };
        let binding = node
            .children()
            .find(|n| n.is_element() && n.has_tag_name("binding"));
        let script = text(binding, "script").unwrap_or_default();
        let action = if script.contains("applyBrakes") {
            let off = script.contains("applyBrakes(0)");
            Some(ButtonAction::Brakes { on: !off })
        } else if script.contains("gearToggle") {
            Some(ButtonAction::GearToggle)
        } else if script.contains("gearDown") {
            Some(ButtonAction::Gear { down: true })
        } else if script.contains("gearUp") {
            Some(ButtonAction::Gear { down: false })
        } else {
            None
        };
        if let Some(action) = action {
            buttons.push(ButtonMapping { index, action });
        }
    }
    Profile {
        file,
        axes,
        buttons,
    }
}

fn parse_axis(node: Node<'_, '_>, index: u32) -> Option<AxisMapping> {
    let binding = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("binding"))?;
    let command = text(Some(binding), "command")?;
    if command == "property-scale" {
        let property = text(Some(binding), "property")?;
        let axis = ControlAxis::from_path(&property)?;
        // FG `property-scale` (`fg_commands.cxx`): `<squared>true</squared>`
        // is `power` 2 when `<power>` is absent.
        let squared = text(Some(binding), "squared")
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
        let power = text(Some(binding), "power")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(if squared { 2.0 } else { 1.0 });
        return Some(AxisMapping {
            index,
            axis,
            factor: number(Some(binding), "factor", 1.0),
            power: power.max(0.01),
            bias: 0.0,
            gain: 1.0,
        });
    }
    if command == "nasal" {
        let script = text(Some(binding), "script").unwrap_or_default();
        if script.contains("throttleAxis") {
            return Some(AxisMapping {
                index,
                axis: ControlAxis::Throttle,
                factor: 1.0,
                power: 1.0,
                // FG `controls.throttleAxis()`: (1 - value) / 2
                bias: 0.5,
                gain: -0.5,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_flight_stick_x_uses_unix_axis_numbers_and_squared() {
        // Shape of $FG_ROOT/Input/Joysticks/ThrustMaster/T-Flight-Stick-X.xml:
        // the throttle/rudder axes carry `<number><unix>N</unix></number>`
        // (3 and 2: document order would swap them), the two stick axes use
        // `<squared>true</squared>` and button 7 is `controls.gearToggle()`.
        let xml = r#"<PropertyList>
            <name type="string">T.Flight Stick X</name>
            <name type="string">Thrustmaster T.Flight Stick X</name>
            <axis n="0"><binding><command>property-scale</command>
                <property>/controls/flight/aileron</property>
                <squared type="bool">true</squared></binding></axis>
            <axis n="1"><binding><command>property-scale</command>
                <property>/controls/flight/elevator</property>
                <factor>-1.0</factor><squared type="bool">true</squared></binding></axis>
            <axis><number><windows>2</windows><unix>3</unix></number>
                <binding><command>nasal</command>
                <script>controls.throttleAxis()</script></binding></axis>
            <axis><number><windows>3</windows><unix>2</unix></number>
                <binding><command>property-scale</command>
                <property>/controls/flight/rudder</property></binding></axis>
            <axis><number><windows>7</windows></number>
                <low><binding><command>property-adjust</command>
                <property>/sim/current-view/goal-pitch-offset-deg</property>
                <step>-2</step></binding></low></axis>
            <axis><number><unix>5</unix></number>
                <low><binding><command>property-adjust</command>
                <property>/sim/current-view/goal-pitch-offset-deg</property>
                <step>2</step></binding></low></axis>
            <button n="0"><binding><command>nasal</command>
                <script>controls.applyBrakes(1)</script></binding>
                <mod-up><binding><command>nasal</command>
                <script>controls.applyBrakes(0)</script></binding></mod-up></button>
            <button n="7"><binding><command>nasal</command>
                <script>controls.gearToggle()</script></binding></button>
        </PropertyList>"#;
        let doc = Document::parse(xml).unwrap();
        let p = parse_profile(
            doc.root_element(),
            "ThrustMaster/T-Flight-Stick-X.xml".into(),
        );
        let mut axes: Vec<_> = p
            .axes
            .iter()
            .map(|a| (a.index, a.axis, a.factor, a.power))
            .collect();
        axes.sort_by_key(|a| a.0);
        assert_eq!(axes.len(), 4, "{axes:?}");
        assert_eq!(axes[0], (0, ControlAxis::Aileron, 1.0, 2.0));
        assert_eq!(axes[1], (1, ControlAxis::Elevator, -1.0, 2.0));
        assert_eq!(axes[2].0, 2);
        assert_eq!(axes[2].1, ControlAxis::Rudder);
        assert_eq!(axes[3].0, 3);
        assert_eq!(axes[3].1, ControlAxis::Throttle);
        let throttle = p.axes.iter().find(|a| a.index == 3).unwrap();
        assert!((throttle.map(0.0) - 0.5).abs() < 1e-9);
        assert!(
            p.buttons
                .iter()
                .any(|b| b.index == 0 && matches!(b.action, ButtonAction::Brakes { on: true }))
        );
        assert!(
            p.buttons
                .iter()
                .any(|b| b.index == 7 && matches!(b.action, ButtonAction::GearToggle))
        );
    }

    #[test]
    fn profile_names_match_case_insensitively() {
        let dir = std::env::temp_dir().join(format!("fgjoystick-{}", std::process::id()));
        let joysticks = dir.join("Input/Joysticks/ThrustMaster");
        std::fs::create_dir_all(&joysticks).unwrap();
        std::fs::write(
            joysticks.join("T-Flight-Stick-X.xml"),
            r#"<PropertyList>
                <name>Thrustmaster T.Flight Stick X</name>
                <axis n="0"><binding><command>property-scale</command>
                    <property>/controls/flight/aileron</property></binding></axis>
            </PropertyList>"#,
        )
        .unwrap();
        let p = match_profile(&dir, "thrustmaster t.flight stick x").expect("profilo");
        assert_eq!(p.axes.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_axes_and_buttons_are_parsed() {
        let xml = r#"<PropertyList>
            <name>Test Stick</name>
            <axis n="0"><binding><command>property-scale</command>
                <property>/controls/flight/aileron</property><power>2</power></binding></axis>
            <axis n="1"><binding><command>property-scale</command>
                <property>/controls/flight/elevator</property><factor>-1.0</factor></binding></axis>
            <axis n="2"><binding><command>nasal</command>
                <script>controls.throttleAxis()</script></binding></axis>
            <axis n="5"><binding><command>property-scale</command>
                <property>/controls/flight/rudder</property></binding></axis>
            <button n="5"><binding><command>nasal</command>
                <script>controls.applyBrakes(1)</script></binding>
                <mod-up><binding><command>nasal</command>
                <script>controls.applyBrakes(0)</script></binding></mod-up></button>
            <button n="8"><binding><command>nasal</command>
                <script>controls.gearUp()</script></binding></button>
        </PropertyList>"#;
        let doc = Document::parse(xml).unwrap();
        let p = parse_profile(doc.root_element(), "test.xml".into());
        assert_eq!(p.axes.len(), 4);
        assert_eq!(p.axes[0].axis, ControlAxis::Aileron);
        assert_eq!(p.axes[1].axis, ControlAxis::Elevator);
        assert_eq!(p.axes[1].factor, -1.0);
        assert_eq!(p.axes[2].axis, ControlAxis::Throttle);
        assert!((p.axes[2].map(0.0) - 0.5).abs() < 1e-9);
        assert!((p.axes[2].map(1.0) - 0.0).abs() < 1e-9);
        assert_eq!(p.axes[3].index, 5);
        assert_eq!(p.axes[3].axis, ControlAxis::Rudder);
        assert!(
            p.buttons
                .iter()
                .any(|b| b.index == 5 && matches!(b.action, ButtonAction::Brakes { on: true }))
        );
        assert!(
            p.buttons
                .iter()
                .any(|b| b.index == 8 && matches!(b.action, ButtonAction::Gear { down: false }))
        );
    }
}
