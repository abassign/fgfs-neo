//! # Mechanism: the `apt.dat` airport parser (part of [`crate::navdata`])
//!
//! Row codes 1/16/17 (airport), 10 (v810 runway), 100/101 (v850 runway, land
//! and water) and 21 (PAPI/VASI), with FlightGear's rules: position = mean of
//! the runway ends, an airport without runways is dropped, the first
//! definition of an identifier wins (`Airports/apt_loader.cxx`). The row 100
//! light flags and row 21 PAPI/VASI rows feed the 3D airport lights (C232);
//! FlightGear's C++ loader ignores row 21, the data ships in the same file.
//!
//! Verified by: `navdata_tests::{the_apt_dat_parser_follows_flightgear,
//! airports_without_runways_are_dropped_like_in_flightgear}`.

use super::*;

/// Parse `apt.dat` text. `source`/`loaded` are recorded so the tree can say
/// where the data came from and when.
pub fn parse_apt_dat(text: &str, source: PathBuf, loaded: SystemTime) -> NavData {
    let mut data = NavData {
        source,
        loaded,
        ..NavData::default()
    };
    // The airport being read: `None` between airports, or while one that cannot
    // be placed (no runway, duplicate id) is skipped.
    let mut current: Option<Airport> = None;
    // FG accumulates the runway endpoints here and divides at the next header.
    let mut lat_sum = 0.0;
    let mut lon_sum = 0.0;
    let mut ends = 0usize;
    // apt.dat starts with two header lines ("I"/"A" and a version number).
    for (n, line) in text.lines().enumerate() {
        if n < 2 {
            continue;
        }
        let line = line.trim_end_matches('\r');
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(row) = tokens.first().and_then(|t| t.parse::<u32>().ok()) else {
            continue;
        };
        match row {
            1 | 16 | 17 => {
                finish(&mut data, &mut current, lat_sum, lon_sum, ends);
                lat_sum = 0.0;
                lon_sum = 0.0;
                ends = 0;
                // `1 <elev ft> <deprecated> <deprecated> <id> <name…>`
                if tokens.len() < 5 {
                    continue;
                }
                let id = tokens[4].to_string();
                if data.by_id.contains_key(&id) {
                    // FG keeps the first definition of an identifier.
                    continue;
                }
                let elevation_ft = tokens[1].parse::<f64>().unwrap_or(0.0);
                let name = tokens[5.min(tokens.len() - 1)..].join(" ");
                current = Some(Airport {
                    id,
                    name,
                    lat: 0.0,
                    lon: 0.0,
                    elevation_m: elevation_ft * 0.3048,
                    kind: Kind::from_row(row),
                    runways: Vec::new(),
                    papis: Vec::new(),
                    helipads: Vec::new(),
                });
            }
            // v810 runway: `10 <lat> <lon> <elev ft> <heading> <length ft>
            // <width ft> <id> …` — FG still reads it, so do we.
            10 => {
                let Some(airport) = current.as_mut() else {
                    continue;
                };
                if tokens.len() < 8 {
                    continue;
                }
                let num = |i: usize| tokens[i].parse::<f64>().unwrap_or(0.0);
                let (lat, lon) = (num(1), num(2));
                lat_sum += lat;
                lon_sum += lon;
                ends += 1;
                airport.runways.push(Runway {
                    id: tokens[7].to_string(),
                    lat,
                    lon,
                    heading_deg: num(4),
                    length_m: num(5) * 0.3048,
                    width_m: num(6) * 0.3048,
                    displaced_m: 0.0,
                    stopway_m: 0.0,
                    surface: 0,
                    markings: 0,
                    center_lights: 0,
                    edge_lights: 0,
                    auto_distance_remaining: 0,
                    approach_lights: 0,
                    tdz_lights: 0,
                    reil: 0,
                });
            }
            // v850 runway / water runway:
            // `100 <width ft> … <id1> <lat1> <lon1> … <id2> <lat2> <lon2> …`
            100 | 101 => {
                let Some(airport) = current.as_mut() else {
                    continue;
                };
                // FG requires 26 fields (two runway ends with all their flags).
                if tokens.len() < 26 {
                    continue;
                }
                let num = |i: usize| tokens[i].parse::<f64>().unwrap_or(0.0);
                let int = |i: usize| tokens[i].parse::<u8>().unwrap_or(0);
                // v850 row 100: width and displaced/stopway are **metres**,
                // like `apt_loader.cxx::parseRunwayLine850` hands them to
                // `FGRunwayBase` (`widthM()` returns the field unchanged).
                let width_m = num(1);
                let ends_of_runway = [(tokens[8], num(9), num(10)), (tokens[17], num(18), num(19))];
                // Length and heading are the geodesic inverse between the two
                // ends, exactly like `SGGeodesy::inverse` in the loader.
                let (id1, lat1, lon1) = ends_of_runway[0];
                let (id2, lat2, lon2) = ends_of_runway[1];
                let length = distance_m(lat1, lon1, lat2, lon2);
                let heading = bearing_deg(lat1, lon1, lat2, lon2);
                let ends_meta = [
                    (id1, lat1, lon1, heading, 11, 13, 14, 15, 16),
                    (
                        id2,
                        lat2,
                        lon2,
                        (heading + 180.0) % 360.0,
                        20,
                        22,
                        23,
                        24,
                        25,
                    ),
                ];
                for (id, lat, lon, hdg, displ, markings, approach, tdz, reil) in ends_meta {
                    if id.is_empty() {
                        continue;
                    }
                    lat_sum += lat;
                    lon_sum += lon;
                    ends += 1;
                    airport.runways.push(Runway {
                        id: id.to_string(),
                        lat,
                        lon,
                        heading_deg: hdg,
                        length_m: length,
                        width_m,
                        displaced_m: num(displ),
                        stopway_m: num(displ + 1),
                        surface: int(2),
                        center_lights: int(5),
                        edge_lights: int(6),
                        auto_distance_remaining: int(7),
                        markings: int(markings),
                        approach_lights: int(approach),
                        tdz_lights: int(tdz),
                        reil: int(reil),
                    });
                }
            }
            // Helipad row (C233): `102 <id> <lat> <lon> <heading> <length m>
            // <width m> <surface> <markings> <shoulder> <smoothness> <edge lights>`
            // (same columns as `apt_loader.cxx::parseHelipadLine850`).
            102 => {
                let Some(airport) = current.as_mut() else {
                    continue;
                };
                if tokens.len() < 12 {
                    continue;
                }
                let num = |i: usize| tokens[i].parse::<f64>().unwrap_or(0.0);
                let int = |i: usize| tokens[i].parse::<u8>().unwrap_or(0);
                airport.helipads.push(Helipad {
                    id: tokens[1].to_string(),
                    lat: num(2),
                    lon: num(3),
                    heading_deg: num(4),
                    length_m: num(5),
                    width_m: num(6),
                    surface: int(7),
                    markings: int(8),
                    shoulder: int(9),
                    edge_lights: int(11),
                });
            }
            // PAPI/VASI row: `21 <lat> <lon> <code> <heading> <glide>
            // <runway> <type…>` (the runway token is missing on some rows of
            // the newer file: then the identifier is empty and the type text
            // carries the runway name).
            21 => {
                let Some(airport) = current.as_mut() else {
                    continue;
                };
                if tokens.len() < 6 {
                    continue;
                }
                let num = |i: usize| tokens[i].parse::<f64>().unwrap_or(0.0);
                let code = tokens[3].parse::<u8>().unwrap_or(0);
                let rest = tokens.get(6..).unwrap_or(&[]);
                let looks_like_runway = rest.first().is_some_and(|t| {
                    !t.contains("PAPI") && !t.contains("VASI") && !t.contains("WIG")
                });
                let (runway, kind) = if looks_like_runway {
                    (rest[0].to_string(), rest[1..].join(" "))
                } else {
                    (String::new(), rest.join(" "))
                };
                airport.papis.push(Papi {
                    lat: num(1),
                    lon: num(2),
                    heading_deg: num(4),
                    glide_deg: num(5),
                    runway,
                    kind,
                    code,
                });
            }
            _ => {}
        }
    }
    finish(&mut data, &mut current, lat_sum, lon_sum, ends);
    data
}

/// Close an airport: position = mean of the runway ends; no runway, no airport
/// (`apt_loader.cxx::finishAirport` logs "no runways … skipping").
fn finish(
    data: &mut NavData,
    current: &mut Option<Airport>,
    lat_sum: f64,
    lon_sum: f64,
    ends: usize,
) {
    let Some(mut airport) = current.take() else {
        return;
    };
    if ends == 0 || airport.runways.is_empty() {
        return;
    }
    airport.lat = lat_sum / ends as f64;
    airport.lon = lon_sum / ends as f64;
    let index = data.airports.len();
    data.by_id.insert(airport.id.clone(), index);
    data.airports.push(airport);
}
