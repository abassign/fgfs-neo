//! # Mechanism: FG's HUD `<label>` (`$FG_ROOT/Huds/*.xml`, §2.2.1)
//!
//! A line of text at a point of the 640x480 HUD plane, whose value comes from one
//! property through an [`Input`] channel and whose text is FG's `sprintf`
//! format. This is what `Huds/developer.xml` uses for
//! `Airspeed   %5.0f Kts` / `Altitude    %5.0f ft` — the take-off readout.
//!
//! Contract:
//! * position `<x>`/`<y>` plus the offsets of the `<import>` that brought the
//!   item; the text sits **above** `y` (`y` grows upwards);
//! * `<halign>` left/center/right, FG's default `center`;
//! * `<format>` may have no conversion (`(TO)`): then it is literal text; a label
//!   with neither `<format>` nor `<input>` draws nothing;
//! * no `<format>` and a string property prints the property as it is (FG's
//!   `/position/latitude-string` labels);
//! * declared unsupported (counted by the loader, never silent): `<box>` and its
//!   `<pointer-*>`, `<blinking>`, `<prefix>`/`<postfix>`, `<digit>`.
//!
//! FG reference: `$FG_ROOT/Huds/*.xml`, `$FG_ROOT/Docs/README.hud` §2.2.1.
//! Verified by: `a_label_places_its_text_and_its_value`,
//! `a_label_without_a_format_prints_the_string`.

use fg_props::PropValue;
use fg_render::hud::{Align, Hud};

use super::format::{format_value, print_number};
use super::input::Input;
use super::{Cond, child, text_of};

/// One `<label>`: a line of text whose value comes from a property.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub align: Align,
    /// FG's `sprintf` format; empty means "print the property as it is".
    pub format: String,
    pub input: Input,
    pub condition: Option<Cond>,
}

impl Label {
    pub fn parse(node: &roxmltree::Node<'_, '_>, offset: [f32; 2]) -> Self {
        let num = |name: &str| {
            child(node, name)
                .map(|n| text_of(&n).parse::<f32>().unwrap_or(0.0))
                .unwrap_or(0.0)
        };
        Self {
            name: child(node, "name").map(|n| text_of(&n)).unwrap_or_default(),
            x: num("x") + offset[0],
            y: num("y") + offset[1],
            align: child(node, "halign")
                .map(|n| text_of(&n))
                .as_deref()
                .and_then(Align::from_name)
                .unwrap_or_default(),
            format: child(node, "format")
                .map(|n| text_of(&n))
                .unwrap_or_default(),
            input: Input::parse(child(node, "input").as_ref()),
            condition: child(node, "condition").and_then(|c| Cond::parse(&c)),
        }
    }

    /// The text of this frame, or `None` when the label has nothing to say.
    pub fn text(&self, value: Option<&PropValue>) -> Option<String> {
        match (value, self.format.is_empty()) {
            (Some(PropValue::String(s)), true) => Some(s.trim().to_string()),
            (Some(v), true) => Some(print_number(v.as_f64(), 2)),
            (None, true) => None,
            (_, false) => Some(format_value(&self.format, value)),
        }
    }

    /// Draw the label with the value of its input channel.
    pub fn draw(&self, value: Option<&PropValue>, color: [f32; 4], out: &mut Hud) {
        if let Some(text) = self.text(value) {
            out.text(self.x, self.y, self.align, color, &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(xml: &str) -> Label {
        let text = format!("<label>{xml}</label>");
        let doc = roxmltree::Document::parse(&text).unwrap();
        Label::parse(&doc.root_element(), [0.0, 0.0])
    }

    #[test]
    fn a_label_places_its_text_and_its_value() {
        let l = label(
            "<name>airspeed</name><x>-281</x><y>-137</y><halign>left</halign>\
             <format>Airspeed   %5.0f Kts</format>\
             <input><property>/velocities/airspeed-kt</property></input>",
        );
        assert_eq!((l.x, l.y), (-281.0, -137.0));
        assert_eq!(l.align, Align::Left);
        assert_eq!(l.input.property.as_deref(), Some("/velocities/airspeed-kt"));
        assert_eq!(
            l.text(Some(&PropValue::Float(112.4))).unwrap(),
            "Airspeed     112 Kts"
        );
        // No property at all: a label with a format still draws (literal text).
        let literal = label("<format>(TO)</format>");
        assert_eq!(literal.text(None).unwrap(), "(TO)");
        assert!(label("<name>nothing</name>").text(None).is_none());
    }

    #[test]
    fn a_label_without_a_format_prints_the_string() {
        let l = label("<input><property>/position/latitude-string</property></input>");
        assert_eq!(
            l.text(Some(&PropValue::String("N47 15.5".into()))).unwrap(),
            "N47 15.5"
        );
        // A number with no format is printed with FG's default decimals.
        assert_eq!(l.text(Some(&PropValue::Float(1.234))).unwrap(), "1.23");
    }
}
