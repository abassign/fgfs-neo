//! # Mechanism: CLI property and aircraft-root arguments
//!
//! `--prop path=value` values are typed like FG's property tree does (bool,
//! number, string); `--aircraft` lives in a `Models/` subfolder of the aircraft
//! directory, and the root is the folder above it (C80/F2).
//!
//! Contract: `parse_prop_value` returns Bool / Number / Text (no quoting);
//! `default_aircraft_root` returns the parent of `Models`, else the XML's
//! directory.

use std::path::{Path, PathBuf};

use fg_scene::props::PropValue;

pub fn default_aircraft_root(xml: &Path) -> PathBuf {
    let parent = xml.parent().unwrap_or_else(|| Path::new("."));
    if parent.file_name().and_then(|n| n.to_str()) == Some("Models") {
        parent.parent().unwrap_or(parent).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

pub fn parse_prop_value(s: &str) -> PropValue {
    if s.eq_ignore_ascii_case("true") {
        PropValue::Bool(true)
    } else if s.eq_ignore_ascii_case("false") {
        PropValue::Bool(false)
    } else if let Ok(v) = s.parse::<f64>() {
        PropValue::Number(v)
    } else {
        PropValue::Text(s.to_string())
    }
}
