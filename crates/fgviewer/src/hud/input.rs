//! # Mechanism: the HUD's input channel (`<input>`, `<damp>` and friends)
//!
//! Every HUD item reads its value through an *input channel*, and FG's rule is
//! written down in `$FG_ROOT/Docs/README.hud` §2.1.2:
//!
//! ```text
//! v = <property> * <factor> + <offset>
//! if (<damp>)     v = EWMA_lowpass(v, <damp>)
//! if (v < <min>)  v = <min>
//! if (v > <max>)  v = <max>
//! ```
//!
//! with `coeff = 1 - 1/10^<damp>` and `average = average*coeff + v*(1-coeff)`,
//! applied **once per frame** (not per second: FG's channel is stepped by the HUD
//! update, and a damp of 1 keeps 9/10 of the previous value). The average starts
//! at **zero** — FG does not seed it with the first sample — so a damped tape
//! ramps up over the first frames; that is FG's behaviour, not a bug here.
//!
//! Contract:
//! * [`Input::value`] returns the processed value, or `None` when the property is
//!   absent (an item with no input is legal: FG draws labels whose `<format>` is
//!   literal text, e.g. `(TO)`);
//! * the EWMA state lives in the caller ([`Input::value`] takes `&mut f64`), so a
//!   definition is immutable and shared by every frame while the filter keeps its
//!   memory — a reloaded HUD file starts from zero, as in FG;
//! * a **string** property is passed through untouched: `%s` formats it and a
//!   number-taking format prints it as text.
//!
//! FG reference: `src/HUD/hud.cxx` (`HudInputChannel::process`),
//! `$FG_ROOT/Docs/README.hud` §2.1.2.
//! Verified by: `the_channel_applies_factor_offset_and_clamp`,
//! `damp_one_keeps_nine_tenths`.

use fg_props::{PropValue, Tree};

use super::{child, text_of};

/// One `<input>` channel: the property and FG's preprocessing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub property: Option<String>,
    pub factor: f64,
    pub offset: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// `<damp>`: `0` = no filtering (FG's default).
    pub damp: f64,
}

impl Input {
    /// Read an `<input>`-shaped node (`<input>`, `<bank-input>`, …).
    pub fn parse(node: Option<&roxmltree::Node<'_, '_>>) -> Self {
        let Some(node) = node else {
            return Self {
                factor: 1.0,
                ..Default::default()
            };
        };
        let num = |name: &str| child(node, name).map(|n| text_of(&n));
        let property = child(node, "property")
            .map(|p| text_of(&p))
            .filter(|p| !p.is_empty());
        Self {
            property,
            factor: num("factor").and_then(|v| v.parse().ok()).unwrap_or(1.0),
            offset: num("offset").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            min: num("min").and_then(|v| v.parse().ok()),
            max: num("max").and_then(|v| v.parse().ok()),
            damp: num("damp").and_then(|v| v.parse().ok()).unwrap_or(0.0),
        }
    }

    /// The property of this channel read from `tree`, processed as FG does.
    /// `state` is the low-pass memory of this channel (ignored when `damp == 0`).
    pub fn value(&self, tree: &Tree, state: &mut f64) -> Option<PropValue> {
        let property = self.property.as_deref()?;
        let raw = tree.get(property)?;
        if let PropValue::String(s) = raw {
            // A string has no arithmetic: FG hands it to `%s` unchanged.
            return Some(PropValue::String(s));
        }
        let mut v = raw.as_f64() * self.factor + self.offset;
        if self.damp > 0.0 {
            let coeff = 1.0 - 1.0 / 10f64.powf(self.damp);
            *state = *state * coeff + v * (1.0 - coeff);
            v = *state;
        } else {
            *state = v;
        }
        if let Some(min) = self.min {
            v = v.max(min);
        }
        if let Some(max) = self.max {
            v = v.min(max);
        }
        Some(PropValue::Float(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(xml: &str) -> Input {
        let text = format!("<input>{xml}</input>");
        let doc = roxmltree::Document::parse(&text).unwrap();
        Input::parse(Some(&doc.root_element()))
    }

    fn tree(path: &str, value: f64) -> Tree {
        let mut tree = Tree::new();
        tree.set(path, PropValue::Float(value));
        tree
    }

    #[test]
    fn the_channel_applies_factor_offset_and_clamp() {
        let i = input(
            "<property>/sim/x</property><factor>2</factor><offset>-1</offset><min>0</min><max>10</max>",
        );
        let mut state = 0.0;
        let t = tree("/sim/x", 3.0);
        assert_eq!(i.value(&t, &mut state).unwrap().as_f64(), 5.0);
        // Clamped at both ends, as in README.hud §2.1.2.
        assert_eq!(
            i.value(&tree("/sim/x", 100.0), &mut state)
                .unwrap()
                .as_f64(),
            10.0
        );
        assert_eq!(
            i.value(&tree("/sim/x", -100.0), &mut state)
                .unwrap()
                .as_f64(),
            0.0
        );
        // A missing property is `None`: the item is skipped, not zeroed.
        assert!(i.value(&Tree::new(), &mut state).is_none());
    }

    #[test]
    fn damp_one_keeps_nine_tenths() {
        // FG's channel starts with an average of 0 (it is not seeded with the
        // first sample), so a damped value ramps up: 0.1*v on the first frame.
        let i = input("<property>/sim/x</property><damp>1</damp>");
        let mut state = 0.0;
        let v = i.value(&tree("/sim/x", 10.0), &mut state).unwrap().as_f64();
        assert!((v - 1.0).abs() < 1e-9, "{v}");
        // coeff = 0.9 -> 0.9*1 + 0.1*20 = 2.9, then 0.9*2.9 + 2 = 4.61.
        let v = i.value(&tree("/sim/x", 20.0), &mut state).unwrap().as_f64();
        assert!((v - 2.9).abs() < 1e-9, "{v}");
        let v = i.value(&tree("/sim/x", 20.0), &mut state).unwrap().as_f64();
        assert!((v - 4.61).abs() < 1e-9, "{v}");
    }

    #[test]
    fn a_string_property_is_passed_through() {
        let i = input("<property>/position/latitude-string</property>");
        let mut tree = Tree::new();
        tree.set(
            "/position/latitude-string",
            PropValue::String("N47 15.5".into()),
        );
        let mut state = 0.0;
        assert_eq!(
            i.value(&tree, &mut state),
            Some(PropValue::String("N47 15.5".into()))
        );
    }
}
