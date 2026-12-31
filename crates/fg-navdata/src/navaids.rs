//! # Mechanism: the navaid/fix/airway parsers (part of [`crate::navdata`])
//!
//! The three files FlightGear loads next to `apt.dat`, with its row codes:
//!
//! * `Navaids/nav.dat(.gz)` — VOR (`3`), NDB (`2`), ILS/LOC (`4`, `5`), glide
//!   slope (`6`), markers (`7`/`8`/`9`), DME/TACAN (`12`/`13`)
//!   (`src/Navaids/navdb.cxx::processNavLine`, both the 810 and 1100 layouts);
//! * `Navaids/fix.dat(.gz)` — the five-letter waypoints, `lat lon ident`
//!   (`src/Navaids/fixlist.cxx`);
//! * `Navaids/awy.dat(.gz)` — the airways, one edge per line:
//!   `<from> <lat> <lon> <to> <lat> <lon> <type> <base-fl> <top-fl> <name>`
//!   (`src/Navaids/awynet.cxx`).
//!
//! Contract: the first two lines of every file are a header (`I`/`A` plus a
//! version string), `99` ends `nav.dat`, blank lines and `#` comments are
//! ignored, a malformed line is skipped (FG logs it and goes on — a bad line in
//! a 200 000-line file must not lose the other 199 999), and the units are the
//! ones the Nasal ghosts expose: positions in degrees, elevation and the ILS
//! slope in the file's own units converted to metres/degrees, frequencies in
//! **kHz** (ADF ×100, as FG does, so a lookup has one unit).
//!
//! Verified by: `navdata_tests::{the_nav_dat_parser_follows_flightgear,
//! the_fix_and_airway_files_give_the_route_planner_its_graph}`.

/// What a `nav.dat` row says the station is (`mapRobinTypeToFGPType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavaidKind {
    Vor,
    Ndb,
    Dme,
    Tacan,
    Ils,
    Loc,
    GlideSlope,
    /// Outer/middle/inner marker (`7`/`8`/`9`).
    Marker,
}

impl NavaidKind {
    /// FG's type strings, as `navinfo("vor")` / `findNavaidsWithinRange(…, "ndb")`
    /// accept them (`f_navinfo`).
    pub fn from_type_string(s: &str) -> Option<NavaidKind> {
        match s {
            "vor" => Some(NavaidKind::Vor),
            "ndb" => Some(NavaidKind::Ndb),
            "dme" => Some(NavaidKind::Dme),
            "tacan" => Some(NavaidKind::Tacan),
            "ils" => Some(NavaidKind::Ils),
            "loc" | "localizer" => Some(NavaidKind::Loc),
            "gs" | "glideslope" => Some(NavaidKind::GlideSlope),
            "marker" => Some(NavaidKind::Marker),
            _ => None,
        }
    }

    fn from_row(row: u32) -> Option<NavaidKind> {
        Some(match row {
            2 => NavaidKind::Ndb,
            3 => NavaidKind::Vor,
            4 => NavaidKind::Ils,
            5 => NavaidKind::Loc,
            6 => NavaidKind::GlideSlope,
            7..=9 => NavaidKind::Marker,
            12 | 13 => NavaidKind::Dme,
            _ => return None,
        })
    }
}

/// One station (`navaidGhostGetMember`).
#[derive(Clone, Debug, PartialEq)]
pub struct Navaid {
    pub id: String,
    pub name: String,
    pub kind: NavaidKind,
    pub lat: f64,
    pub lon: f64,
    /// Metres (FG stores feet, the ghost converts).
    pub elevation_m: f64,
    /// kHz: an ADF's 396 becomes 39 600, like FG multiplies it (`processNavLine`).
    pub freq_khz: f64,
    /// Reception range, nautical miles.
    pub range_nm: f64,
    /// Magnetic variation, degrees (the `multiuse` column for VORs/NDBs).
    pub magnetic_variation_deg: f64,
}

/// A waypoint (`fixGhostGetMember`).
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
}

/// One edge of an airway, as `awy.dat` writes it: enough for a route planner to
/// chain a flight plan without re-reading the file.
#[derive(Clone, Debug, PartialEq)]
pub struct AirwaySegment {
    pub name: String,
    pub from: String,
    pub from_lat: f64,
    pub from_lon: f64,
    pub to: String,
    pub to_lat: f64,
    pub to_lon: f64,
    /// Flight levels from the file (`base_fl`..`top_fl`), 0 when absent.
    pub base_fl: u32,
    pub top_fl: u32,
    /// Airway network: `1` low level (victor), `2` high level (jet) — FG's
    /// `Airway::Level`, which decides which network a `via` is looked up in.
    pub level: u32,
}

/// Parse `nav.dat`. Returns the stations (row codes FG knows) and how many rows
/// were ignored.
pub fn parse_nav_dat(text: &str) -> (Vec<Navaid>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (n, line) in text.lines().enumerate() {
        if n < 2 {
            continue; // `I`/`A` + version
        }
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // XP NAV1100 has 11 fields (the 11th may contain spaces), 810 has 9.
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 9 {
            if fields.first().is_some_and(|f| *f != "99") {
                skipped += 1;
            }
            continue;
        }
        let Ok(row) = fields[0].parse::<u32>() else {
            skipped += 1;
            continue;
        };
        let Some(kind) = NavaidKind::from_row(row) else {
            if row != 99 {
                skipped += 1;
            }
            continue;
        };
        let num = |i: usize| fields.get(i).and_then(|f| f.parse::<f64>().ok());
        let (Some(lat), Some(lon)) = (num(1), num(2)) else {
            skipped += 1;
            continue;
        };
        let elevation_ft = num(3).unwrap_or(0.0);
        let mut freq_khz = num(4).unwrap_or(0.0);
        if kind == NavaidKind::Ndb {
            freq_khz *= 100.0; // FG: ADF frequencies are multiplied by 100.
        }
        // 810: name = field 8 (it may contain spaces). 1100: `ENRT`/region in
        // 8/9 for the en-route stations, or `<airport> <region> <name>`.
        let name = if fields.len() > 9 {
            let (part, tail) = (fields[8], fields[10.min(fields.len() - 1)]);
            if matches!(row, 2 | 3 | 12 | 13) && part == "ENRT" {
                tail.to_string()
            } else {
                format!("{part} {tail}")
            }
        } else {
            fields[8..].join(" ")
        };
        out.push(Navaid {
            id: fields[7].to_string(),
            name,
            kind,
            lat,
            lon,
            elevation_m: elevation_ft * 0.3048,
            freq_khz,
            range_nm: num(5).unwrap_or(0.0),
            magnetic_variation_deg: num(6).unwrap_or(0.0),
        });
    }
    (out, skipped)
}

/// Parse `fix.dat`: `lat lon ident`, three header lines skipped.
pub fn parse_fix_dat(text: &str) -> (Vec<Fix>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (n, line) in text.lines().enumerate() {
        if n < 2 {
            continue;
        }
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.first().is_some_and(|f| *f == "99") {
            break;
        }
        if fields.len() < 3 {
            skipped += 1;
            continue;
        }
        let (Ok(lat), Ok(lon)) = (fields[0].parse::<f64>(), fields[1].parse::<f64>()) else {
            skipped += 1;
            continue;
        };
        out.push(Fix {
            id: fields[2].to_string(),
            lat,
            lon,
        });
    }
    (out, skipped)
}

/// Parse `awy.dat`: one edge per line (`from lat lon to lat lon type base top name`).
pub fn parse_awy_dat(text: &str) -> (Vec<AirwaySegment>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (n, line) in text.lines().enumerate() {
        if n < 2 {
            continue;
        }
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            skipped += 1;
            continue;
        }
        let num = |i: usize| fields.get(i).and_then(|f| f.parse::<f64>().ok());
        let (Some(from_lat), Some(from_lon), Some(to_lat), Some(to_lon)) =
            (num(1), num(2), num(4), num(5))
        else {
            skipped += 1;
            continue;
        };
        out.push(AirwaySegment {
            name: fields[9].to_string(),
            from: fields[0].to_string(),
            from_lat,
            from_lon,
            to: fields[3].to_string(),
            to_lat,
            to_lon,
            base_fl: fields[7].parse::<u32>().unwrap_or(0),
            top_fl: fields[8].parse::<u32>().unwrap_or(0),
            level: fields[6].parse::<u32>().unwrap_or(0),
        });
    }
    (out, skipped)
}
