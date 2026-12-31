//! # Mechanism: the positioned queries FlightGear gives the scripts
//!
//! `geodinfo` (terrain at a point), `geodtocart` / `carttogeod` (WGS84 ↔ ECEF,
//! SimGear's `sgGeodToCart`/`sgCartToGeod`) — `NasalPositioned.cxx` registers
//! them as **globals** and `fgdata/Nasal/geo.nas` builds the whole `geo.Coord`
//! class on them (`_cupdate`/`_pupdate`, so `xyz()`, `x()`, `lat()`,
//! `distance_to()`).
//!
//! Contract:
//! - `geodinfo` answers **`nil`** when there is no terrain behind the host yet —
//!   FG's own "no data" answer, so the callers take their nil branch (never a
//!   plausible-looking elevation);
//! - the two conversions are SimGear's, WGS84 ellipsoid, **degrees** in and out
//!   for geodetic and metres for altitude/ECEF: the aircraft's navigation maths
//!   (distances, courses) is built on those numbers, so they have to match FG;
//! - a wrong argument count is FG's error (`geodtocart() expects 3 arguments`).
//!
//! FG reference: `src/Scripting/NasalPositioned.cxx` (`f_geodinfo`,
//! `f_geodtocart`, `f_carttogeod`).
//!
//! Verified by: `nasal_host_tests::wgs84_cart_and_geod_round_trip`,
//! `nasal_host_tests::geo_coord_to_cart_is_geodtocart` (the G91's
//! `pilot_impact_control.nas` walks that path on every tick, C169).
//!
//! `airportinfo()` and `findAirportsWithinRange()` are answered from the
//! **navigation database** ([`crate::navdata`], loaded from FG's
//! `Airports/apt.dat.gz`), and the objects they return expose the members FG's
//! ghosts expose (`id`, `name`, `lat`, `lon`, `elevation` in metres,
//! `runways{id: {id, lat, lon, length, width, heading}}`) — the G91's pilot
//! assistant selects its runway through exactly those (`pilot_assistant.nas`,
//! phase 10.0, C169).
//!
//! Not supported (yet): there is no terrain database, so `geodinfo` is `nil`,
//! and navaids/fixes/airways are still their own batch (`docs/nasal-api.md`).

use super::*;
use fg_nasal::value::{Hash, Key};
use fg_props::PropValue;

impl FgNasalHost {
    /// The three globals of this mechanism. `None` = not one of ours.
    pub(super) fn call_positioned(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        match name {
            // `f_geodinfo`: `[elevation_m, material]` or **nil** when the terrain
            // cannot answer — FG's own answer before the tile is loaded. No
            // terrain query behind the host yet, so this is the honest one.
            "geodinfo" => Ok(Value::Nil),
            // `f_geodtocart` / `f_carttogeod` (`NasalPositioned.cxx`): WGS84 ↔
            // ECEF metres, **degrees** in and out for geodetic.
            "geodtocart" | "carttogeod" => {
                let nums: Vec<Option<f64>> = args.iter().map(|v| v.to_num_value()).collect();
                let [Some(a), Some(b), Some(c)] = nums.as_slice() else {
                    // FG: `geodtocart() expects 3 arguments`.
                    return Err(format!("{name}() expects 3 arguments"));
                };
                let out = if name == "geodtocart" {
                    geod_to_cart(*a, *b, *c)
                } else {
                    cart_to_geod(*a, *b, *c)
                };
                Ok(Value::vec(out.iter().map(|n| Value::Num(*n)).collect()))
            }
            // `airportinfo([id | type | lat, lon])`: FG returns `nil` for an
            // unknown identifier (a legitimate "does this ICAO exist?") and for
            // "no airport nearby" — never an error.
            "airportinfo" => {
                let Some(store) = self.navdata.clone() else {
                    return Ok(Value::Nil);
                };
                let Some(data) = store.snapshot() else {
                    return Ok(Value::Nil);
                };
                let found = match args {
                    [] => self
                        .aircraft_position()
                        .and_then(|(lat, lon)| data.nearest(lat, lon).map(|(a, _)| a)),
                    [Value::Num(_), Value::Num(_)] => {
                        let (lat, lon) = (args[0].to_num_value(), args[1].to_num_value());
                        match (lat, lon) {
                            (Some(lat), Some(lon)) => data.nearest(lat, lon).map(|(a, _)| a),
                            _ => None,
                        }
                    }
                    [first, ..] => match first.to_str_value() {
                        Some(Value::Str(kind)) => {
                            match crate::navdata::Kind::from_type_string(&kind) {
                                Some(want) => {
                                    nearest_of_kind(&data, self.aircraft_position(), want)
                                }
                                // Not a type name: an identifier, hopefully.
                                None => data.airport(&kind),
                            }
                        }
                        _ => return Err("airportinfo() with invalid function arguments".into()),
                    },
                };
                Ok(found.map(airport_value).unwrap_or(Value::Nil))
            }
            // `findAirportsWithinRange([lat, lon,] range [, type])`, nearest
            // first (FG sorts by range).
            "findAirportsWithinRange" => {
                let Some(store) = self.navdata.clone() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let Some(data) = store.snapshot() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let mut idx = 0;
                let position = match (args.first(), args.get(1)) {
                    (Some(Value::Num(lat)), Some(Value::Num(lon))) => {
                        idx = 2;
                        (Some(*lat), Some(*lon))
                    }
                    _ => {
                        let p = self.aircraft_position();
                        (p.map(|p| p.0), p.map(|p| p.1))
                    }
                };
                let (Some(lat), Some(lon)) = position else {
                    return Ok(Value::vec(Vec::new()));
                };
                let Some(range) = args.get(idx).and_then(|v| v.to_num_value()) else {
                    return Err("findAirportsWithinRange expected range (in nm)".into());
                };
                let want = args
                    .get(idx + 1)
                    .and_then(|v| v.to_str_value())
                    .and_then(|v| match v {
                        Value::Str(s) => Some(s),
                        _ => None,
                    })
                    .and_then(|s| crate::navdata::Kind::from_type_string(&s));
                Ok(Value::vec(
                    data.within_range(lat, lon, range)
                        .into_iter()
                        .filter(|(a, _)| want.is_none_or(|w| a.kind == w))
                        .map(|(a, _)| airport_value(a))
                        .collect(),
                ))
            }
            // `navinfo([id | type | lat, lon])` (`NasalPositioned.cxx`): a
            // **vector** of stations, filtered by type when the first argument
            // is one (`vor`, `ndb`, `dme`, `tacan`, `ils`, `any`), by identifier
            // otherwise.
            "navinfo" => {
                let Some(data) = self.navdata_snapshot() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let mut idx = 0;
                let position = match (args.first(), args.get(1)) {
                    (Some(Value::Num(lat)), Some(Value::Num(lon))) => {
                        idx = 2;
                        (Some(*lat), Some(*lon))
                    }
                    _ => {
                        let p = self.aircraft_position();
                        (p.map(|p| p.0), p.map(|p| p.1))
                    }
                };
                let mut kind = None;
                let mut ident = None;
                if let Some(Value::Str(s)) = args.get(idx).and_then(|v| v.to_str_value()) {
                    match s.as_ref() {
                        "any" => {}
                        other => match crate::navdata::NavaidKind::from_type_string(other) {
                            Some(k) => kind = Some(k),
                            None => ident = Some(other.to_string()),
                        },
                    }
                }
                let list = match ident {
                    Some(id) => data
                        .navaids_named(&id)
                        .into_iter()
                        .filter(|n| kind.is_none_or(|k| n.kind == k))
                        .map(navaid_value)
                        .collect::<Vec<_>>(),
                    None => match (position.0, position.1) {
                        (Some(lat), Some(lon)) => data
                            .navaids_within(lat, lon, f64::MAX, kind)
                            .into_iter()
                            .take(20)
                            .map(|(n, _)| navaid_value(n))
                            .collect(),
                        _ => Vec::new(),
                    },
                };
                Ok(Value::vec(list))
            }
            // `findNavaidsWithinRange([lat, lon,] range [, type])`.
            "findNavaidsWithinRange" => {
                let Some(data) = self.navdata_snapshot() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let (position, idx) = match (args.first(), args.get(1)) {
                    (Some(Value::Num(lat)), Some(Value::Num(lon))) => ((Some(*lat), Some(*lon)), 2),
                    _ => {
                        let p = self.aircraft_position();
                        ((p.map(|p| p.0), p.map(|p| p.1)), 0)
                    }
                };
                let (Some(lat), Some(lon)) = position else {
                    return Ok(Value::vec(Vec::new()));
                };
                let Some(range) = args.get(idx).and_then(|v| v.to_num_value()) else {
                    return Err("findNavaidsWithinRange expected range (in nm)".into());
                };
                let kind = args
                    .get(idx + 1)
                    .and_then(|v| v.to_str_value())
                    .and_then(|v| match v {
                        Value::Str(s) => crate::navdata::NavaidKind::from_type_string(&s),
                        _ => None,
                    });
                Ok(Value::vec(
                    data.navaids_within(lat, lon, range, kind)
                        .into_iter()
                        .map(|(n, _)| navaid_value(n))
                        .collect(),
                ))
            }
            // `findNavaidsByID(ident [, type])`.
            "findNavaidsByID" => {
                let Some(data) = self.navdata_snapshot() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let Some(ident) =
                    args.first()
                        .and_then(|v| v.to_str_value())
                        .and_then(|v| match v {
                            Value::Str(s) => Some(s.to_string()),
                            _ => None,
                        })
                else {
                    return Ok(Value::vec(Vec::new()));
                };
                let kind = args
                    .get(1)
                    .and_then(|v| v.to_str_value())
                    .and_then(|v| match v {
                        Value::Str(s) => crate::navdata::NavaidKind::from_type_string(&s),
                        _ => None,
                    });
                Ok(Value::vec(
                    data.navaids_named(&ident)
                        .into_iter()
                        .filter(|n| kind.is_none_or(|k| n.kind == k))
                        .map(navaid_value)
                        .collect(),
                ))
            }
            // `findFixesByID(ident)`.
            "findFixesByID" => {
                let Some(data) = self.navdata_snapshot() else {
                    return Ok(Value::vec(Vec::new()));
                };
                let Some(ident) =
                    args.first()
                        .and_then(|v| v.to_str_value())
                        .and_then(|v| match v {
                            Value::Str(s) => Some(s.to_string()),
                            _ => None,
                        })
                else {
                    return Ok(Value::vec(Vec::new()));
                };
                Ok(Value::vec(
                    data.fixes_named(&ident)
                        .into_iter()
                        .map(fix_value)
                        .collect(),
                ))
            }
            other => Err(format!(
                "call_positioned: {other} non è di questo meccanismo"
            )),
        }
    }

    /// Publish what the navigation database knows, in FG's own names plus ours.
    ///
    /// - `/sim/airport/closest-airport-id`: FG's property
    ///   (`Main/positioninit.cxx`, `Environment/environment_mgr.cxx`), which the
    ///   aircraft's take-off procedure reads to pick its runway;
    /// - `/sim/navdata/*`: **ours** — which file, how many airports/runways, when
    ///   it was loaded (the maintainer's "data di ultimo caricamento"), whether a
    ///   load is running and the last error. Declared in the module header.
    ///
    /// Called every `dt` seconds of virtual time; the nearest-airport search runs
    /// only when the aircraft moved (or the database changed), and a property is
    /// written only when its value changes — a `set` is also an event (C160).
    pub(super) fn publish_navdata(&mut self, dt: f64) {
        let Some(store) = self.navdata.clone() else {
            return;
        };
        let status = store.status();
        let date = status
            .loaded
            .map(crate::navdata::iso_date)
            .unwrap_or_default();
        self.put_if_changed(
            "/sim/navdata/last-load-date",
            PropValue::String(date.as_str().into()),
        );
        let unix = status
            .loaded
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        self.put_if_changed("/sim/navdata/last-load-unix", PropValue::Float(unix));
        self.put_if_changed(
            "/sim/navdata/airports",
            PropValue::Float(status.airports as f64),
        );
        self.put_if_changed(
            "/sim/navdata/runways",
            PropValue::Float(status.runways as f64),
        );
        self.put_if_changed(
            "/sim/navdata/navaids",
            PropValue::Float(status.navaids as f64),
        );
        self.put_if_changed("/sim/navdata/fixes", PropValue::Float(status.fixes as f64));
        self.put_if_changed(
            "/sim/navdata/airways",
            PropValue::Float(status.airways as f64),
        );
        self.put_if_changed(
            "/sim/navdata/source",
            PropValue::String(
                status
                    .source
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
                    .as_str()
                    .into(),
            ),
        );
        self.put_if_changed("/sim/navdata/loading", PropValue::Bool(status.loading));
        self.put_if_changed(
            "/sim/navdata/error",
            PropValue::String(status.error.clone().unwrap_or_default().as_str().into()),
        );

        // Where the aircraft is: the search runs on the position the scripts see.
        let Some((lat, lon)) = self.aircraft_position() else {
            return;
        };
        // `dt` is per call; the search is cheap but pointless every frame.
        self.navdata_elapsed += dt;
        let moved = self
            .navdata_position
            .is_none_or(|(plat, plon)| crate::navdata::distance_m(plat, plon, lat, lon) > 250.0);
        if self.navdata_elapsed < 0.5 && !moved {
            return;
        }
        self.navdata_elapsed = 0.0;
        let Some(data) = store.snapshot() else {
            return;
        };
        self.navdata_position = Some((lat, lon));
        if let Some((airport, nm)) = data.nearest(lat, lon) {
            self.put_if_changed(
                "/sim/airport/closest-airport-id",
                PropValue::String(airport.id.as_str().into()),
            );
            self.put_if_changed(
                "/sim/navdata/closest-airport-distance-nm",
                PropValue::Float(nm),
            );
        }
    }

    /// Write a property only if its value differs (a `set` also fires listeners
    /// and is offered to the FDM as a command).
    fn put_if_changed(&mut self, path: &str, value: PropValue) {
        if self.tree.get(path).as_ref() == Some(&value) {
            return;
        }
        self.tree.set(path, value);
    }
}

/// Does `name` belong to this mechanism? The caller asks before calling.
pub(super) fn owns(name: &str) -> bool {
    matches!(
        name,
        "geodinfo"
            | "geodtocart"
            | "carttogeod"
            | "airportinfo"
            | "findAirportsWithinRange"
            | "navinfo"
            | "findNavaidsWithinRange"
            | "findNavaidsByID"
            | "findFixesByID"
    )
}

/// Semiasse maggiore e schiacciamento **WGS84**, gli stessi di SimGear
/// (`SG_EQUATORIAL_RADIUS_M`, `SG_EARTH_FLATTENING`): i numeri devono coincidere
/// con FG al metro, perché le distanze delle procedure di volo ne dipendono.
const WGS84_A: f64 = 6_378_137.0;
const WGS84_F: f64 = 1.0 / 298.257_223_563;

/// `sgGeodToCart`: lat/lon in **gradi**, quota in metri → ECEF in metri.
pub(super) fn geod_to_cart(lat_deg: f64, lon_deg: f64, alt_m: f64) -> [f64; 3] {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let n = WGS84_A / (1.0 - e2 * lat.sin() * lat.sin()).sqrt();
    [
        (n + alt_m) * lat.cos() * lon.cos(),
        (n + alt_m) * lat.cos() * lon.sin(),
        (n * (1.0 - e2) + alt_m) * lat.sin(),
    ]
}

/// `sgCartToGeod`: ECEF in metri → lat/lon in **gradi** e quota in metri.
///
/// È l'iterazione di SimGear (`sgCartToGeod`): stima iniziale della latitudine,
/// poi punto fisso su `atan2(z, p·(1 − e²·N/(N+h)))`. Su un punto a terra
/// converge in 3-4 giri, e l'andata/ritorno con `geod_to_cart` chiude sotto il
/// millimetro (test `wgs84_cart_and_geod_round_trip`).
pub(super) fn cart_to_geod(x: f64, y: f64, z: f64) -> [f64; 3] {
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let p = (x * x + y * y).sqrt();
    if p < 1e-9 {
        // Sull'asse: il polo, dove la longitudine non è definita.
        let b = WGS84_A * (1.0 - WGS84_F);
        return [if z >= 0.0 { 90.0 } else { -90.0 }, 0.0, z.abs() - b];
    }
    let lon = y.atan2(x);
    let mut lat = z.atan2(p * (1.0 - e2));
    let mut alt = 0.0;
    for _ in 0..6 {
        let sin = lat.sin();
        let n = WGS84_A / (1.0 - e2 * sin * sin).sqrt();
        alt = p / lat.cos() - n;
        lat = z.atan2(p * (1.0 - e2 * n / (n + alt)));
    }
    [lat.to_degrees(), lon.to_degrees(), alt]
}

/// Nearest airport of a kind, if the aircraft position is known.
fn nearest_of_kind(
    data: &crate::navdata::NavData,
    position: Option<(f64, f64)>,
    want: crate::navdata::Kind,
) -> Option<&crate::navdata::Airport> {
    let (lat, lon) = position?;
    data.airports
        .iter()
        .filter(|a| a.kind == want)
        .map(|a| (a, crate::navdata::distance_nm(lat, lon, a.lat, a.lon)))
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .map(|(a, _)| a)
}

/// An airport as FG's `airportGhostGetMember` presents it: a plain hash with the
/// same member names (`elevation` in **metres**, as the ghost converts).
fn airport_value(a: &crate::navdata::Airport) -> Value {
    let mut hash = Hash::new();
    let mut set = |k: &str, v: Value| hash.set(Key::Str(Rc::from(k)), v);
    set("id", Value::str(&a.id));
    set("name", Value::str(&a.name));
    set("lat", Value::Num(a.lat));
    set("lon", Value::Num(a.lon));
    set("elevation", Value::Num(a.elevation_m));
    // No METAR database yet: FG's `apt->getMetar()` is 0 without one.
    set("has_metar", Value::Num(0.0));
    set(
        "is_seaport",
        Value::Num((a.kind == crate::navdata::Kind::SeaplaneBase) as i32 as f64),
    );
    set(
        "is_heliport",
        Value::Num((a.kind == crate::navdata::Kind::Heliport) as i32 as f64),
    );
    let mut runways = Hash::new();
    for r in &a.runways {
        let mut rh = Hash::new();
        rh.set(Key::Str(Rc::from("id")), Value::str(&r.id));
        rh.set(Key::Str(Rc::from("lat")), Value::Num(r.lat));
        rh.set(Key::Str(Rc::from("lon")), Value::Num(r.lon));
        rh.set(Key::Str(Rc::from("heading")), Value::Num(r.heading_deg));
        rh.set(Key::Str(Rc::from("length")), Value::Num(r.length_m));
        rh.set(Key::Str(Rc::from("width")), Value::Num(r.width_m));
        runways.set(Key::Str(Rc::from(r.id.as_str())), Value::hash(rh));
    }
    set("runways", Value::hash(runways));
    // Empty, like FG on an airport without helipads.
    set("helipads", Value::hash(Hash::new()));
    Value::hash(hash)
}

/// The database snapshot, if one was handed over and has finished loading.
impl FgNasalHost {
    fn navdata_snapshot(&self) -> Option<std::sync::Arc<crate::navdata::NavData>> {
        self.navdata.as_ref()?.snapshot()
    }
}

/// A station as FG's `navaidGhostGetMember` presents it.
fn navaid_value(n: &crate::navdata::Navaid) -> Value {
    let mut hash = Hash::new();
    let mut set = |k: &str, v: Value| hash.set(Key::Str(Rc::from(k)), v);
    set("id", Value::str(&n.id));
    set("name", Value::str(&n.name));
    set("lat", Value::Num(n.lat));
    set("lon", Value::Num(n.lon));
    set("elevation", Value::Num(n.elevation_m));
    set("frequency-khz", Value::Num(n.freq_khz));
    set("range-nm", Value::Num(n.range_nm));
    set(
        "magnetic-variation-deg",
        Value::Num(n.magnetic_variation_deg),
    );
    set("type", Value::str(navaid_kind_name(n.kind)));
    Value::hash(hash)
}

/// FG's `typeString()` for a station.
fn navaid_kind_name(kind: crate::navdata::NavaidKind) -> &'static str {
    use crate::navdata::NavaidKind::*;
    match kind {
        Vor => "vor",
        Ndb => "ndb",
        Dme => "dme",
        Tacan => "tacan",
        Ils => "ils",
        Loc => "loc",
        GlideSlope => "gs",
        Marker => "marker",
    }
}

/// A waypoint as FG's `fixGhostGetMember` presents it.
fn fix_value(f: &crate::navdata::Fix) -> Value {
    let mut hash = Hash::new();
    hash.set(Key::Str(Rc::from("id")), Value::str(&f.id));
    hash.set(Key::Str(Rc::from("name")), Value::str(&f.id));
    hash.set(Key::Str(Rc::from("lat")), Value::Num(f.lat));
    hash.set(Key::Str(Rc::from("lon")), Value::Num(f.lon));
    Value::hash(hash)
}
