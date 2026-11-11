//! Flat property map used by animation evaluation (renderer side).
//!
//! Keys are FG property paths (`/controls/gear/gear-down`). Values come from
//! `fg-sim` (JSON snapshot of a running FG) or from `--prop path=value`.

use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum PropValue {
    Number(f64),
    Bool(bool),
    Text(String),
}

impl PropValue {
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            // FG's httpd JSON sends some properties (notably bool) as strings.
            Self::Text(s) => parse_text_number(s),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Number(v) => Some(*v != 0.0),
            Self::Text(s) => s
                .trim()
                .parse::<bool>()
                .ok()
                .or_else(|| parse_text_number(s).map(|v| v != 0.0)),
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s),
            _ => None,
        }
    }
}

fn parse_text_number(s: &str) -> Option<f64> {
    let s = s.trim();
    s.parse::<f64>().ok().or(match s {
        "true" => Some(1.0),
        "false" => Some(0.0),
        _ => None,
    })
}

pub type PropMap = HashMap<String, PropValue>;

pub fn normalize_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    }
}

pub fn get_number(props: &PropMap, path: &str, default: f64) -> f64 {
    props
        .get(&normalize_path(path))
        .and_then(PropValue::as_number)
        .unwrap_or(default)
}

pub fn get_bool(props: &PropMap, path: &str, default: bool) -> bool {
    props
        .get(&normalize_path(path))
        .and_then(PropValue::as_bool)
        .unwrap_or(default)
}

pub fn get_text<'a>(props: &'a PropMap, path: &str) -> Option<&'a str> {
    props
        .get(&normalize_path(path))
        .and_then(PropValue::as_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_values_behave_like_numbers() {
        // FG sends bool properties as JSON strings ("true"/"false").
        assert_eq!(PropValue::Text("true".into()).as_number(), Some(1.0));
        assert_eq!(PropValue::Text("false".into()).as_number(), Some(0.0));
        assert_eq!(PropValue::Text(" 0.5 ".into()).as_number(), Some(0.5));
        assert_eq!(PropValue::Text("false".into()).as_bool(), Some(false));
        assert_eq!(PropValue::Text("1".into()).as_bool(), Some(true));
    }

    #[test]
    fn lookup_is_normalized() {
        let mut props = PropMap::new();
        props.insert(
            "/controls/switches/door".into(),
            PropValue::Text("true".into()),
        );
        assert_eq!(get_number(&props, "controls/switches/door", 0.0), 1.0);
        assert!(get_bool(&props, "/controls/switches/door", false));
    }
}
