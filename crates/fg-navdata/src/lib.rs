//! # Mechanism: the navigation database (airports and their runways)
//!
//! FlightGear answers the aircraft's navigation questions from **its own data**:
//! `$FG_ROOT/Airports/apt.dat(.gz)` (the X-Plane-derived airport database) is
//! loaded into `NavDataCache` and `airportinfo()`/`findAirportsWithinRange()`
//! (`NasalPositioned.cxx`) and the property `/sim/airport/closest-airport-id`
//! (`Main/positioninit.cxx`, `Environment/environment_mgr.cxx`) are answered
//! from it. The G91's pilot assistant selects the departure/landing runway that
//! way, so without this port the take-off procedure stops at "Search airport"
//! (C167, C169).
//!
//! Contract:
//! - the parser reads the **same file** FG reads, row codes 1/16/17 (airport),
//!   10 (v810 runway) and 100/101 (v850 runway, land and water); unknown row
//!   codes are ignored like FG does for the ones it does not need here;
//! - the airport's position is the **mean of its runway endpoints**, and an
//!   airport without runways is dropped — both are FG's rules
//!   (`Airports/apt_loader.cxx`, `finishAirport`);
//! - units are the ones the Nasal ghosts expose: airport elevation in
//!   **metres**, runway length/width in **metres**, heading in degrees true,
//!   positions in degrees. `apt.dat` gives elevation in feet and width in feet;
//! - the database is loaded in a **background thread** at start-up and re-read
//!   when the file changes or after [`REFRESH`] (a week), without ever blocking
//!   a frame. What was loaded last is published by the host in the property
//!   tree (`/sim/navdata/*`), and the nearest airport as FG's
//!   `/sim/airport/closest-airport-id`;
//! - a load error is reported (`/sim/navdata/error`) and the previous database
//!   stays in use: a missing file must not take navigation away from a running
//!   aircraft.
//!
//! FG reference: `src/Airports/apt_loader.cxx` (parser), `Airports/airport.cxx`
//! (position, minimum runway length), `src/Scripting/NasalPositioned.cxx`
//! (the members each object exposes).
//!
//! Verified by: `navdata_tests::{the_apt_dat_parser_follows_flightgear,
//! airports_without_runways_are_dropped_like_in_flightgear,
//! nearest_and_within_range_use_great_circle_distance,
//! a_gzipped_apt_dat_is_read_like_the_plain_one,
//! the_store_loads_in_the_background_and_reports_what_it_loaded,
//! the_load_date_is_a_civil_date}`.
//!
//! Next to the airports the store also reads FG's **navaids** (`Navaids/nav.dat`),
//! **fixes** (`fix.dat`) and **airways** (`awy.dat`): parsing is in
//! `navdata_navaids.rs`, and the queries ([`NavData::navaid`],
//! [`NavData::fixes_within`], [`NavData::airway`], …) are the API a route
//! planner needs. The *nav radio* computation (what FG publishes in
//! `/instrumentation/nav/*` from the selected frequency) is **not** here: it is
//! a subsystem, not data.
//!
//! Not supported (yet): comm frequencies (`Navaids/*comm*`), terrain elevation
//! (`geodinfo` answers `nil`).

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// FG's airport database, relative to `$FG_ROOT`. FG ships the compressed one;
/// a plain `apt.dat` next to it is accepted too (FG's `sg_gzifstream` reads any).
pub const APT_DAT: &str = "Airports/apt.dat.gz";

/// The airport database that exists in `fgdata`, compressed or plain.
pub fn apt_dat_path(fgdata: &Path) -> Option<PathBuf> {
    [APT_DAT, "Airports/apt.dat"]
        .iter()
        .map(|p| fgdata.join(p))
        .find(|p| p.is_file())
}

/// One nautical mile in metres (`SG_NM_TO_METER`).
pub const METRES_PER_NM: f64 = 1852.0;

/// Mean Earth radius, metres (IUGG). FG measures with the WGS84 geodesic
/// (Vincenty); on the distances that matter here (a runway, an airport) the
/// spherical answer differs by well under a metre per kilometre.
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// How often the database is re-read even when the file does not change.
pub const REFRESH: Duration = Duration::from_secs(7 * 24 * 3600);

/// How often the loader looks at the file while nothing changes.
const POLL: Duration = Duration::from_secs(3600);

mod apt_types;
pub use apt_types::{Airport, Helipad, Kind, Papi, Runway};

/// The database as loaded: airports, an index by identifier, and where/when it
/// came from.
#[derive(Clone, Debug)]
pub struct NavData {
    pub airports: Vec<Airport>,
    by_id: HashMap<String, usize>,
    pub navaids: Vec<Navaid>,
    by_navaid: HashMap<String, Vec<usize>>,
    pub fixes: Vec<Fix>,
    by_fix: HashMap<String, Vec<usize>>,
    pub airways: Vec<AirwaySegment>,
    by_airway: HashMap<String, Vec<usize>>,
    pub source: PathBuf,
    /// When this snapshot finished loading (the "data di ultimo caricamento").
    pub loaded: SystemTime,
}

impl Default for NavData {
    fn default() -> Self {
        NavData {
            airports: Vec::new(),
            by_id: HashMap::new(),
            navaids: Vec::new(),
            by_navaid: HashMap::new(),
            fixes: Vec::new(),
            by_fix: HashMap::new(),
            airways: Vec::new(),
            by_airway: HashMap::new(),
            source: PathBuf::new(),
            loaded: UNIX_EPOCH,
        }
    }
}

impl NavData {
    pub fn airport(&self, id: &str) -> Option<&Airport> {
        self.by_id.get(id).and_then(|i| self.airports.get(*i))
    }

    /// The airport nearest to a position, with its distance in nautical miles.
    pub fn nearest(&self, lat: f64, lon: f64) -> Option<(&Airport, f64)> {
        let mut best: Option<(&Airport, f64)> = None;
        for a in &self.airports {
            let d = distance_nm(lat, lon, a.lat, a.lon);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((a, d));
            }
        }
        best
    }

    /// Airports within `range_nm`, nearest first (FG's `findWithinRange` +
    /// `sortByRange`).
    pub fn within_range(&self, lat: f64, lon: f64, range_nm: f64) -> Vec<(&Airport, f64)> {
        let mut out: Vec<(&Airport, f64)> = self
            .airports
            .iter()
            .map(|a| (a, distance_nm(lat, lon, a.lat, a.lon)))
            .filter(|(_, d)| *d <= range_nm)
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }

    pub fn runway_count(&self) -> usize {
        self.airports.iter().map(|a| a.runways.len()).sum()
    }

    /// The first station with this identifier (FG's `findByIdent` looks at all
    /// of them and keeps the nearest; for a route planner the first is enough,
    /// [`NavData::navaids_named`] gives the rest).
    pub fn navaid(&self, id: &str) -> Option<&Navaid> {
        self.by_navaid
            .get(id)
            .and_then(|list| list.first())
            .and_then(|i| self.navaids.get(*i))
    }

    /// Every station with this identifier (the same ident exists in several
    /// countries).
    pub fn navaids_named(&self, id: &str) -> Vec<&Navaid> {
        self.by_navaid
            .get(id)
            .map(|list| list.iter().filter_map(|i| self.navaids.get(*i)).collect())
            .unwrap_or_default()
    }

    /// Stations within `range_nm`, nearest first, optionally by kind.
    pub fn navaids_within(
        &self,
        lat: f64,
        lon: f64,
        range_nm: f64,
        kind: Option<NavaidKind>,
    ) -> Vec<(&Navaid, f64)> {
        let mut out: Vec<(&Navaid, f64)> = self
            .navaids
            .iter()
            .filter(|n| kind.is_none_or(|k| n.kind == k))
            .map(|n| (n, distance_nm(lat, lon, n.lat, n.lon)))
            .filter(|(_, d)| *d <= range_nm)
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }

    pub fn nearest_navaid(
        &self,
        lat: f64,
        lon: f64,
        kind: Option<NavaidKind>,
    ) -> Option<(&Navaid, f64)> {
        self.navaids_within(lat, lon, f64::MAX, kind)
            .into_iter()
            .next()
    }

    /// Every waypoint with this identifier.
    pub fn fixes_named(&self, id: &str) -> Vec<&Fix> {
        self.by_fix
            .get(id)
            .map(|list| list.iter().filter_map(|i| self.fixes.get(*i)).collect())
            .unwrap_or_default()
    }

    /// Waypoints within `range_nm`, nearest first.
    pub fn fixes_within(&self, lat: f64, lon: f64, range_nm: f64) -> Vec<(&Fix, f64)> {
        let mut out: Vec<(&Fix, f64)> = self
            .fixes
            .iter()
            .map(|f| (f, distance_nm(lat, lon, f.lat, f.lon)))
            .filter(|(_, d)| *d <= range_nm)
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out
    }

    /// The segments of an airway, in file order (the graph a route planner
    /// walks); [`NavData::airway_chain`] is the same data in route order.
    pub fn airway(&self, name: &str) -> Vec<&AirwaySegment> {
        self.by_airway
            .get(name)
            .map(|list| list.iter().filter_map(|i| self.airways.get(*i)).collect())
            .unwrap_or_default()
    }

    /// The airways that pass through a station or a waypoint.
    pub fn airways_through(&self, ident: &str) -> Vec<&AirwaySegment> {
        self.airways
            .iter()
            .filter(|s| s.from == ident || s.to == ident)
            .collect()
    }

    /// Index a parsed list: every identifier may repeat (the same VOR ident in
    /// two countries), so the map holds lists.
    fn index(ids: impl Iterator<Item = String>, into: &mut HashMap<String, Vec<usize>>) {
        for (i, id) in ids.enumerate() {
            into.entry(id).or_default().push(i);
        }
    }
}

/// Index the airway segments by name: a line names one *or more* airways
/// (`A1-B2`, FG splits on `-`), so every part is indexed and `airway("A1")`
/// finds the line that only says `A1-B2`.
pub fn index_airways(segments: &[AirwaySegment], into: &mut HashMap<String, Vec<usize>>) {
    let names: Vec<(String, usize)> = segments
        .iter()
        .enumerate()
        .flat_map(|(i, a)| airways::split_names(&a.name).map(move |n| (n.to_string(), i)))
        .collect();
    for (name, i) in names {
        into.entry(name).or_default().push(i);
    }
}

/// Read a flight-sim data file: gzip by its magic bytes, so a plain `.dat`
/// works too (FG's `sg_gzifstream`).
fn read_dat_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut magic = [0u8; 2];
    let header = file.read(&mut magic).unwrap_or(0);
    let is_gzip = header == 2 && magic == [0x1f, 0x8b];
    // Rewind: a plain file must be read from its first byte (the header lines
    // are skipped by the parser, not by a read offset).
    file.rewind()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    let mut reader: Box<dyn Read> = if is_gzip {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    reader
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // Not UTF-8: these files carry names in the encoding of whoever submitted
    // them. FG reads bytes; we keep them, lossily — a label must not cost the
    // whole database.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A data file under `$FG_ROOT`, compressed or plain, or `None`.
fn read_dat(fgdata: &Path, name: &str) -> Option<String> {
    let plain = name.trim_end_matches(".gz").to_string();
    let path = [name.to_string(), plain]
        .into_iter()
        .map(|n| fgdata.join(n))
        .find(|p| p.is_file())?;
    match read_dat_file(&path) {
        Ok(text) => Some(text),
        Err(e) => {
            log::warn!("navdata: {e}");
            None
        }
    }
}

/// Load `$FG_ROOT/Airports/apt.dat(.gz)` (gzip detected by its magic bytes, so a
/// plain `apt.dat` works too).
pub fn load(fgdata: &Path, loaded: SystemTime) -> Result<NavData, String> {
    let path = apt_dat_path(fgdata).ok_or_else(|| {
        format!(
            "{} non trovato (né Airports/apt.dat)",
            fgdata.join(APT_DAT).display()
        )
    })?;
    let text = read_dat_file(&path)?;
    let mut data = from_dat_text(
        &text,
        read_dat(fgdata, "Navaids/nav.dat.gz").as_deref(),
        read_dat(fgdata, "Navaids/fix.dat.gz").as_deref(),
        read_dat(fgdata, "Navaids/awy.dat.gz").as_deref(),
    );
    data.source = path.clone();
    data.loaded = loaded;
    if data.airports.is_empty() {
        // An empty database is a **failure**, not an empty world: a truncated
        // or corrupt file must not take navigation away from a running
        // aircraft (the store keeps the previous snapshot).
        return Err(format!(
            "{}: nessun aeroporto (file corrotto o non leggibile?)",
            path.display()
        ));
    }
    Ok(data)
}

/// The same database, from the **text** of the four files: what the tests
/// build, and what a caller with its own copies of the data uses. Navaids,
/// fixes and airways are optional (an install without them still flies).
pub fn from_dat_text(
    apt_dat: &str,
    nav_dat: Option<&str>,
    fix_dat: Option<&str>,
    awy_dat: Option<&str>,
) -> NavData {
    let mut data = parse_apt_dat(apt_dat, PathBuf::new(), UNIX_EPOCH);
    let mut skipped = 0usize;
    if let Some(text) = nav_dat {
        let (mut list, bad) = parse_nav_dat(text);
        skipped += bad;
        data.navaids.append(&mut list);
    }
    if let Some(text) = fix_dat {
        let (mut list, bad) = parse_fix_dat(text);
        skipped += bad;
        data.fixes.append(&mut list);
    }
    if let Some(text) = awy_dat {
        let (mut list, bad) = parse_awy_dat(text);
        skipped += bad;
        data.airways.append(&mut list);
    }
    NavData::index(
        data.navaids.iter().map(|n| n.id.clone()),
        &mut data.by_navaid,
    );
    NavData::index(data.fixes.iter().map(|f| f.id.clone()), &mut data.by_fix);
    index_airways(&data.airways, &mut data.by_airway);
    if skipped > 0 {
        log::debug!("navdata: {skipped} righe ignorate (malformate o di tipo sconosciuto)");
    }
    data
}

/// What the loader reports to the tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub loaded: Option<SystemTime>,
    pub airports: usize,
    pub runways: usize,
    pub navaids: usize,
    pub fixes: usize,
    pub airways: usize,
    pub source: Option<PathBuf>,
    /// File timestamp of the data in use: a newer file means a new AIRAC or a
    /// TerraSync update, and triggers a reload.
    pub file_time: Option<SystemTime>,
    pub error: Option<String>,
    pub loading: bool,
}

/// The navigation database behind a `RwLock`, loaded and refreshed in the
/// background — a frame never waits for it.
pub struct Store {
    fgdata: PathBuf,
    data: RwLock<Option<Arc<NavData>>>,
    status: Mutex<Status>,
}

impl Store {
    /// Start the loader: the first read happens on its own thread, so the
    /// renderer can draw while the 80 MB of `apt.dat` are parsed.
    pub fn start(fgdata: &Path) -> Arc<Store> {
        let store = Arc::new(Store {
            fgdata: fgdata.to_path_buf(),
            data: RwLock::new(None),
            status: Mutex::new(Status::default()),
        });
        let background = Arc::clone(&store);
        std::thread::Builder::new()
            .name("fg-navdata".into())
            .spawn(move || {
                loop {
                    background.reload_if_stale();
                    std::thread::sleep(POLL);
                }
            })
            .ok();
        store
    }

    /// The snapshot in use, if the first load has finished.
    pub fn snapshot(&self) -> Option<Arc<NavData>> {
        self.data.read().ok().and_then(|d| d.clone())
    }

    /// Wait for the background load, bounded: a caller that cannot work without
    /// the data (the route manager resolving a plan's identifiers) asks here
    /// instead of starting a **second** load or reading an empty snapshot.
    /// Returns whatever is published when the wait ends.
    pub fn wait_ready(&self, timeout: Duration) -> Option<Arc<NavData>> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(data) = self.snapshot() {
                return Some(data);
            }
            if !self.status().loading || std::time::Instant::now() >= deadline {
                return self.snapshot();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn set_status(&self, f: impl FnOnce(&mut Status)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }

    /// Read the file if it changed, if nothing is loaded yet, or if the data in
    /// use is older than [`REFRESH`].
    pub fn reload_if_stale(&self) {
        let file_time = apt_dat_path(&self.fgdata)
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let current = self.status();
        let missing = current.loaded.is_none();
        let changed = current.file_time.is_some() && file_time != current.file_time;
        let stale = current
            .loaded
            .map(|t| t.elapsed().map(|e| e >= REFRESH).unwrap_or(true))
            .unwrap_or(true);
        if !(missing || changed || stale) {
            return;
        }
        self.reload_now();
    }

    /// Load now, on the calling thread (the background loop and the tests).
    pub fn reload_now(&self) {
        self.set_status(|s| s.loading = true);
        let started = SystemTime::now();
        match load(&self.fgdata, started) {
            Ok(data) => {
                let file_time = apt_dat_path(&self.fgdata)
                    .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
                log::info!(
                    "navdata: {} aeroporti / {} piste, {} radioassistenze, {} waypoint, {} segmenti di airway da {} ({} ms)",
                    data.airports.len(),
                    data.runway_count(),
                    data.navaids.len(),
                    data.fixes.len(),
                    data.airways.len(),
                    data.source.display(),
                    started.elapsed().map(|e| e.as_millis()).unwrap_or(0)
                );
                if let Ok(mut slot) = self.data.write() {
                    *slot = Some(Arc::new(data.clone()));
                }
                self.set_status(|s| {
                    s.loaded = Some(data.loaded);
                    s.airports = data.airports.len();
                    s.runways = data.runway_count();
                    s.navaids = data.navaids.len();
                    s.fixes = data.fixes.len();
                    s.airways = data.airways.len();
                    s.source = Some(data.source.clone());
                    s.file_time = file_time;
                    s.error = None;
                    s.loading = false;
                });
            }
            Err(error) => {
                // The previous database (if any) stays in use: navigation must
                // not disappear because a file is being rewritten.
                log::warn!("navdata: {error}");
                self.set_status(|s| {
                    s.error = Some(error);
                    s.loading = false;
                });
            }
        }
    }
}

/// Great-circle distance in nautical miles.
pub fn distance_nm(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    distance_m(lat1, lon1, lat2, lon2) / METRES_PER_NM
}

/// Great-circle distance in metres (haversine).
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.sqrt().clamp(0.0, 1.0).asin()
}

/// The point `distance_m` metres from (`lat`, `lon`) on the great circle with
/// initial bearing `bearing_deg` (`SGGeodesy::direct`, spherical form — the same
/// approximation as [`distance_m`]).
pub fn direct(lat: f64, lon: f64, bearing_deg: f64, distance_m: f64) -> (f64, f64) {
    let delta = distance_m / EARTH_RADIUS_M;
    let theta = bearing_deg.to_radians();
    let (p1, l1) = (lat.to_radians(), lon.to_radians());
    let p2 = (p1.sin() * delta.cos() + p1.cos() * delta.sin() * theta.cos()).asin();
    let l2 = l1 + (theta.sin() * delta.sin() * p1.cos()).atan2(delta.cos() - p1.sin() * p2.sin());
    let lon2 = ((l2.to_degrees() + 540.0) % 360.0) - 180.0;
    (p2.to_degrees(), lon2)
}

/// Initial true bearing from point 1 to point 2, degrees in `[0, 360)`.
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dl = (lon2 - lon1).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    let deg = y.atan2(x).to_degrees();
    if deg < 0.0 { deg + 360.0 } else { deg }
}

/// `YYYY-MM-DD` in UTC for the property `/sim/navdata/last-load-date`.
///
/// Civil-from-days (Howard Hinnant's algorithm), so no date crate is needed.
pub fn iso_date(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

mod apt;

mod airways;

mod navaids;

mod positioned;

pub use airways::{AirwayChain, AirwayNode, split_names};
pub use apt::parse_apt_dat;
pub use navaids::{
    AirwaySegment, Fix, Navaid, NavaidKind, parse_awy_dat, parse_fix_dat, parse_nav_dat,
};
pub use positioned::{Positioned, PositionedKind};

#[cfg(test)]
mod tests;
