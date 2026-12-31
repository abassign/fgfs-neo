//! # Mechanism: FlightGear's HUD `<condition>` (SimGear's `condition.cxx`)
//!
//! A HUD item may carry a `<condition>`: false means the item is not drawn. The
//! HUD data uses exactly the comparison nodes SimGear builds for model gates, so
//! this is the same subset as `fg-assets`' animation conditions, re-read here
//! because the HUD is a different data file with its own loader.
//!
//! Contract: a **missing property is false**, never an error (the data asks for
//! `/instrumentation/gps/mode`, which only aircraft with a GPS publish); `<equals>`
//! compares as text when the property is a string (`obs`) and as a number
//! otherwise; anything else in the file makes the item hidden rather than
//! crashing the frame.
//!
//! FG reference: SimGear `simgear/scene/model/condition.cxx::doComparison`.
//! Verified by: `a_missing_property_is_false`, `and_or_not_combine_like_simgear`.

use fg_props::{PropValue, Tree};

use super::{child, text_of};

/// The `<condition>` subset of SimGear's `condition.cxx` that the HUD data uses.
#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    /// A bare `<property>`: true when it is a non-zero number / `true`.
    Truthy(String),
    Equals(String, String),
    Greater(String, f64),
    GreaterEqual(String, f64),
    Less(String, f64),
    And(Vec<Cond>),
    Or(Vec<Cond>),
    Not(Box<Cond>),
}

impl Cond {
    pub(super) fn parse(node: &roxmltree::Node<'_, '_>) -> Option<Self> {
        match node.tag_name().name() {
            "condition" => node
                .children()
                .find(|c| c.is_element())
                .and_then(|c| Self::parse(&c)),
            "property" => Some(Self::Truthy(text_of(node))),
            "equals" => Some(Self::Equals(
                text_of(&child(node, "property")?),
                text_of(&child(node, "value")?),
            )),
            "greater-than" => Some(Self::Greater(
                text_of(&child(node, "property")?),
                text_of(&child(node, "value")?).trim().parse().ok()?,
            )),
            "greater-than-equals" => Some(Self::GreaterEqual(
                text_of(&child(node, "property")?),
                text_of(&child(node, "value")?).trim().parse().ok()?,
            )),
            "less-than" => Some(Self::Less(
                text_of(&child(node, "property")?),
                text_of(&child(node, "value")?).trim().parse().ok()?,
            )),
            "and" => Some(Self::And(children(node).collect())),
            "or" => Some(Self::Or(children(node).collect())),
            "not" => Some(Self::Not(Box::new(
                node.children()
                    .find(|c| c.is_element())
                    .and_then(|c| Self::parse(&c))?,
            ))),
            _ => None,
        }
    }

    /// Evaluate against the property tree. A missing property is `false`, never
    /// an error: `Huds/Sets/gps.xml` asks for `/instrumentation/gps/mode`, which
    /// only exists for aircraft with a GPS.
    pub fn eval(&self, tree: &Tree) -> bool {
        match self {
            Self::Truthy(path) => match tree.get(path) {
                Some(PropValue::Bool(b)) => b,
                Some(v) => v.as_f64() != 0.0,
                None => false,
            },
            Self::Equals(path, value) => match tree.get(path) {
                Some(PropValue::String(s)) => s.trim() == value.trim(),
                Some(v) => v.as_f64() == value.trim().parse::<f64>().unwrap_or(f64::NAN),
                None => false,
            },
            Self::Greater(path, value) => tree.get_number(path, f64::NAN) > *value,
            Self::GreaterEqual(path, value) => tree.get_number(path, f64::NAN) >= *value,
            Self::Less(path, value) => tree.get_number(path, f64::NAN) < *value,
            Self::And(c) => c.iter().all(|c| c.eval(tree)),
            Self::Or(c) => c.iter().any(|c| c.eval(tree)),
            Self::Not(c) => !c.eval(tree),
        }
    }
}

fn children<'a, 'i>(node: &'a roxmltree::Node<'a, 'i>) -> impl Iterator<Item = Cond> + 'a {
    node.children()
        .filter(|c| c.is_element())
        .filter_map(|c| Cond::parse(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cond(xml: &str) -> Cond {
        let text = format!("<condition>{xml}</condition>");
        let doc = roxmltree::Document::parse(&text).unwrap();
        Cond::parse(&doc.root_element()).unwrap()
    }

    #[test]
    fn a_missing_property_is_false() {
        let tree = Tree::new();
        assert!(
            !cond(
                "<equals><property>/instrumentation/gps/mode</property><value>obs</value></equals>"
            )
            .eval(&tree)
        );
        assert!(!cond("<property>/sim/does-not-exist</property>").eval(&tree));
    }

    #[test]
    fn and_or_not_combine_like_simgear() {
        let mut tree = Tree::new();
        tree.set("/instrumentation/gps/mode", PropValue::String("obs".into()));
        tree.set("/orientation/pitch-deg", PropValue::Float(-5.0));
        let is_obs =
            "<equals><property>/instrumentation/gps/mode</property><value>obs</value></equals>";
        assert!(cond(is_obs).eval(&tree));
        assert!(!cond(&format!("<not>{is_obs}</not>")).eval(&tree));
        assert!(cond(&format!("<and>{is_obs}<greater-than><property>/orientation/pitch-deg</property><value>-10</value></greater-than></and>")).eval(&tree));
        assert!(!cond(&format!("<or><not>{is_obs}</not><less-than><property>/orientation/pitch-deg</property><value>-10</value></less-than></or>")).eval(&tree));
    }

    #[test]
    fn a_numeric_property_compares_as_a_number() {
        let mut tree = Tree::new();
        tree.set("/fdm/jsbsim/velocities/vc-kts", PropValue::Float(120.0));
        assert!(cond("<greater-than-equals><property>/fdm/jsbsim/velocities/vc-kts</property><value>120</value></greater-than-equals>").eval(&tree));
        assert!(!cond("<greater-than><property>/fdm/jsbsim/velocities/vc-kts</property><value>120</value></greater-than>").eval(&tree));
    }
}
