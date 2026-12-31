//! fg-launcher — launcher locale per il renderer 2026.
//!
//! Porta in Rust la *logica* del launcher di FlightGear (QML/JS): scelta
//! dell'aereo, della scena e della camera, poi avvio di `fgviewer`.
//! La UI è una pagina web servita in locale (niente Qt/QML, niente
//! dipendenze GUI nuove): `http://127.0.0.1:8040/`.
//!
//! Azioni: compila `fgviewer`, prepara l'OBJ del tile (decode_binobj),
//! render offscreen o in finestra, A/B con FlightGear, avvio di FG con httpd,
//! stop. Log e anteprima PNG nella pagina.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod aircraft;
mod airport;
mod api_misc;
mod control;
mod events;
mod launcher_scenery;
mod lights;
mod port_pid;
mod presets;
mod stores;
mod views;
mod weather;

use api_misc::{api_memory, api_prepare, expand_tilde};
use launcher_scenery::terrain_root_of;
use port_pid::launcher_answers;
use presets::PRESETS;
use stores::store_props;
use weather::WeatherMemory;
const INDEX: &str = include_str!("web/index.html");
const MAX_LOG: usize = 200_000;

// ---------------------------------------------------------------------------
// Modello
// ---------------------------------------------------------------------------

#[derive(Parser, Debug)]
#[command(
    name = "fg-launcher",
    about = "Launcher locale per il renderer FGFS 2026"
)]
struct Args {
    /// Porta HTTP locale.
    #[arg(long, default_value_t = 8040)]
    port: u16,

    /// Apri il browser all'avvio (`--open` oppure `--open=false`).
    #[arg(long, num_args = 0..=1, default_missing_value = "true", default_value_t = false)]
    open: bool,

    /// Se un launcher è già attivo su questa porta, chiudilo e riavvialo.
    /// Senza, quello già attivo viene **riusato** (e il browser ci porta sopra).
    #[arg(long)]
    restart: bool,

    /// Folder holding the aircraft (`<name>/<name>-set.xml`). Without it the
    /// usual paths are tried; the page can change it at runtime anyway.
    #[arg(long)]
    aircraft_root: Option<PathBuf>,

    /// FlightGear scenery roots (repeatable): `~/fgfs-scenery/photoscenery`,
    /// `~/.fgfs/TerraSync`, … Without it: `FG_SCENERY` or the auto-detected
    /// folders of `fg_sim::paths::scenery_roots()`.
    #[arg(long, value_name = "DIR", action = clap::ArgAction::Append)]
    scenery: Vec<PathBuf>,
}

#[derive(Clone)]
struct Aircraft {
    /// Set name (`G91-R1B`): what the renderer and FlightGear call the aircraft.
    name: String,
    /// `<folder>/<set>`, the **unique** key of a variant: two folders can hold a
    /// set with the same name (`G91-R1B_HD/G91-R1B` and `G91-R1B_HDR/G91-R1B`),
    /// and with the name alone the page could not tell them apart.
    key: String,
    dir: PathBuf,
    xml: PathBuf,
    /// The `-set.xml` FlightGear reads for this variant.
    set_file: PathBuf,
}

/// The aircraft folder the launcher scans, plus where else it looked.
///
/// Kept behind a `Mutex` (and not copied into `Shared` once at start-up) because
/// the page can point the launcher at another folder without a restart: on a
/// clean checkout `$HOME/fgfs-airplane` may not exist at all, and an empty
/// "Aereo" list that only an argument can fix is not a usable launcher.
#[derive(Clone)]
struct AircraftCatalog {
    root: PathBuf,
    /// Every folder that was tried (first with aircraft wins), shown in the UI.
    candidates: Vec<PathBuf>,
    /// What the scan found: one entry per aircraft folder, with its set files
    /// and their splash images (`aircraft.rs`).
    catalog: aircraft::Catalog,
}
impl AircraftCatalog {
    /// Flat view — set name, folder, model XML — for the renderer and the
    /// property/menu/dialog code, which know nothing about families.
    fn flat(&self) -> Vec<Aircraft> {
        self.catalog
            .aircraft
            .iter()
            .flat_map(|model| {
                model.variants.iter().map(|variant| Aircraft {
                    name: variant.set.clone(),
                    key: format!("{}/{}", model.dir, variant.set),
                    dir: model.folder.clone(),
                    xml: variant
                        .model
                        .clone()
                        .unwrap_or_else(|| variant.set_file.clone()),
                    set_file: variant.set_file.clone(),
                })
            })
            .collect()
    }

    fn variants(&self) -> usize {
        self.catalog
            .aircraft
            .iter()
            .map(|model| model.variants.len())
            .sum()
    }
}

/// The operator's state, in `~/.config/fgfs-renderer/launcher-memory.json`.
///
/// The launcher is a **preparation and launch** tool: the aircraft, the scene,
/// the camera, the loads and the last render are settings of that tool, not of
/// one browser profile. Written by the page (on every change, debounced) and by
/// `/api/run` (the values actually used), read at start-up; a field that is
/// missing means "the launcher default", so the file can grow without breaking
/// an older one.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Memory {
    #[serde(default = "memory_version")]
    version: u32,
    /// When it was last written (ISO-8601, UTC).
    #[serde(default)]
    saved: String,
    /// `<folder>/<set>` of the last aircraft launched (or selected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aircraft: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aircraft_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<SceneMemory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camera: Option<CameraMemory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    options: Option<OptionsMemory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weather: Option<WeatherMemory>,
    /// Folder the viewer's F3 screenshots go to (set by F3/Shift+F3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    screenshot_dir: Option<PathBuf>,
}
fn memory_version() -> u32 {
    1
}
impl Default for Memory {
    fn default() -> Self {
        Self {
            version: memory_version(),
            saved: String::new(),
            aircraft: None,
            aircraft_root: None,
            scene: None,
            camera: None,
            options: None,
            weather: None,
            screenshot_dir: None,
        }
    }
}
impl Memory {
    /// Overlay what `newer` carries, keeping the rest: the page may send one
    /// group (a change in the camera) without repeating the others.
    fn merge(&mut self, newer: Memory) {
        if newer.aircraft.is_some() {
            self.aircraft = newer.aircraft;
        }
        if newer.aircraft_root.is_some() {
            self.aircraft_root = newer.aircraft_root;
        }
        if let Some(scene) = newer.scene {
            match &mut self.scene {
                Some(current) => {
                    // `/api/run` sets the coordinates it used but does not know
                    // the preset id: keep the one the page had.
                    if !scene.preset.is_empty() {
                        current.preset = scene.preset;
                    }
                    if !scene.tile.is_empty() {
                        current.tile = scene.tile;
                    }
                    current.lat = scene.lat;
                    current.lon = scene.lon;
                    current.alt = scene.alt;
                    current.hdg = scene.hdg;
                }
                None => self.scene = Some(scene),
            }
        }
        if let Some(camera) = newer.camera {
            self.camera = Some(camera);
        }
        if let Some(options) = newer.options {
            self.options = Some(options);
        }
        if newer.weather.is_some() {
            self.weather = newer.weather;
        }
        if newer.screenshot_dir.is_some() {
            self.screenshot_dir = newer.screenshot_dir;
        }
        self.saved = iso8601_now();
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SceneMemory {
    #[serde(default)]
    preset: String,
    lat: f64,
    lon: f64,
    alt: f64,
    hdg: f64,
    #[serde(default)]
    tile: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CameraMemory {
    width: u32,
    height: u32,
    distance: f64,
    yaw: f64,
    pitch: f64,
    frames: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view: Option<i32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct OptionsMemory {
    #[serde(default)]
    full: bool,
    #[serde(default)]
    stores: String,
    #[serde(default)]
    window: bool,
    #[serde(default)]
    live: bool,
    #[serde(default = "default_true")]
    physics: bool,
    #[serde(default)]
    fg_host: String,
    /// `/sim/time/gmt` of the last run (empty = system clock).
    #[serde(default)]
    time_gmt: String,
    /// Visual sensitivity in EV stops (log2 exposure, `/sim/rendering/exposure-ev`, C208).
    #[serde(default)]
    exposure_ev: f64,
    /// UV gauge phosphorescent reduction scale
    /// (`sim/G91/gauges/phosphorescent-scale`, C212): `None` = the aircraft's
    /// own value (1/15 under fgfs-neo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gauge_uv_scale: Option<f64>,
    /// [OSM] tab (C220): OpenStreetMap layers from TerraSync (`Roads/`,
    /// `Buildings/`), passed as `/sim/rendering/osm/*` properties.
    #[serde(default = "default_true")]
    osm_roads: bool,
    #[serde(default = "default_true")]
    osm_railways: bool,
    #[serde(default = "default_true")]
    osm_buildings: bool,
    #[serde(default = "default_true")]
    osm_trees: bool,
    #[serde(default = "default_true")]
    osm_pylons: bool,
    #[serde(default = "default_true")]
    osm_details: bool,
    #[serde(default = "default_true")]
    osm_objects: bool,
    #[serde(default = "default_true")]
    osm_detailed: bool,
    #[serde(default = "default_warm_pct")]
    night_warm_pct: i32,
    #[serde(default = "default_sodium_pct")]
    night_sodium_pct: i32,
    #[serde(default = "default_led_pct")]
    night_led_pct: i32,
    #[serde(default = "default_br")]
    night_warm_br: i32,
    #[serde(default = "default_br")]
    night_sodium_br: i32,
    #[serde(default = "default_br")]
    night_led_br: i32,
    /// UFO free viewpoint (`--ufo`, C222): usable together with a selected
    /// aircraft to fly around it.
    #[serde(default)]
    ufo: bool,
}
fn default_true() -> bool {
    true
}
fn default_warm_pct() -> i32 {
    30
}
fn default_sodium_pct() -> i32 {
    20
}
fn default_led_pct() -> i32 {
    50
}
fn default_br() -> i32 {
    100
}

fn read_memory(path: &Path) -> Option<Memory> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Memory>(&text) {
        Ok(memory) => Some(memory),
        Err(e) => {
            // A hand-edited file with a typo must not stop the launcher.
            eprintln!("fg-launcher: launcher-memory.json illeggibile ({e}): uso i default");
            None
        }
    }
}

fn write_memory(path: &Path, memory: &Memory) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creo {}", dir.display()))?;
    }
    // The viewer writes `screenshot_dir` in the same file while the launcher
    // runs: merge with what is on disk and keep that folder when the launcher
    // does not own it (its in-memory copy may be older).
    let disk = read_memory(path);
    let disk_shot = disk.as_ref().and_then(|m| m.screenshot_dir.clone());
    let mut merged = disk.unwrap_or_default();
    merged.merge(memory.clone());
    if let Some(dir) = disk_shot {
        merged.screenshot_dir = Some(dir);
    }
    let text = serde_json::to_string_pretty(&merged).context("serializzo la memoria")?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, format!("{text}\n"))
        .with_context(|| format!("scrivo {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("sostituisco {}", path.display()))
}

/// `2026-11-11T16:30:00Z`, UTC.
fn iso8601_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    aircraft::iso8601_from_secs(secs)
}

struct Shared {
    root: PathBuf,
    renderer: PathBuf,
    fgviewer: PathBuf,
    decode: PathBuf,
    fgdata: PathBuf,
    /// Scenery roots handed to `fgviewer --scenery` (terrain + orthophotos).
    scenery_roots: Vec<PathBuf>,
    /// First root that actually contains `Terrain/` (or `Scenery/Terrain`, …).
    /// `None`: the viewer falls back to one pre-decoded OBJ tile.
    terrain_root: Option<PathBuf>,
    aircraft: Mutex<AircraftCatalog>,
    log: Arc<Mutex<String>>,
    job: Mutex<Option<Child>>,
    job_name: Mutex<String>,
    fg: Mutex<Option<Child>>,
    last_out: Mutex<Option<PathBuf>>,
    /// Ispettore delle proprietà (tab "Property"): cache per aereo.
    props: Mutex<Option<PropsCache>>,
    /// Exit status of the last job (`None` = running, or no job yet).
    job_ok: Mutex<Option<bool>>,
    /// Name of the job that ended last (the page names it in the message).
    last_job_name: Mutex<String>,
    /// Where the log of the last job was written (`assets/cache/last-job.log`).
    last_job_log: Mutex<Option<PathBuf>>,
    /// A stop was asked from the page: the job ending with a signal is then the
    /// expected outcome, not a failure to report.
    stop_requested: std::sync::atomic::AtomicBool,
    /// The operator's state, persisted in `launcher-memory.json`.
    memory: Mutex<Memory>,
    memory_path: PathBuf,
    /// The navigation database (FG's `Airports/apt.dat.gz`), loaded once and
    /// shared by every Nasal runtime this process builds.
    navdata: Mutex<Option<std::sync::Arc<fg_assets::navdata::Store>>>,
}

/// Istantanea dell'albero delle proprietà per la tab "Property".
///
/// Si tengono **stringhe** (percorso → tipo, valore) e non il `Tree`: l'albero
/// usa `Rc` (non `Send`) e vive solo dentro il caricamento; qui serve qualcosa
/// che possa stare dietro al `Mutex` condiviso fra thread HTTP.
struct PropsCache {
    aircraft: String,
    /// percorso → (tipo di FG, valore testuale)
    entries: std::collections::BTreeMap<String, (String, String)>,
    /// `percorso → valore testuale` impostato a mano (passato come `--prop`)
    overrides: std::collections::BTreeMap<String, String>,
    /// valori originali, per annullare un singolo override
    original: std::collections::HashMap<String, Option<String>>,
    ms: f64,
    scripts: usize,
    errors: usize,
}

impl Shared {
    fn log_line(&self, line: &str) {
        append_log(&self.log, line);
    }

    /// The aircraft list of the current folder (a clone: a few dozen `PathBuf`s,
    /// taken once per request — never held across a lock of the catalog).
    fn aircraft(&self) -> Vec<Aircraft> {
        self.aircraft.lock().map(|c| c.flat()).unwrap_or_default()
    }

    /// The navigation database, started on first use (it loads in the
    /// background; a dialog that asks for an airport before it is ready gets
    /// FG's `nil`).
    fn navdata(&self) -> std::sync::Arc<fg_assets::navdata::Store> {
        let mut slot = self.navdata.lock().expect("navdata");
        if let Some(store) = slot.as_ref() {
            return store.clone();
        }
        let store = fg_assets::navdata::Store::start(&self.fgdata);
        *slot = Some(store.clone());
        let hint = match fg_assets::navdata::apt_dat_path(&self.fgdata) {
            Some(path) => format!("carico in background da {}", path.display()),
            None => format!(
                "nessun apt.dat in {} (airportinfo risponderà nil)",
                self.fgdata.display()
            ),
        };
        drop(slot);
        self.log_line(&format!("navdata: {hint}"));
        store
    }

    /// Look an aircraft up by `<folder>/<set>` key, or by bare set name (the
    /// launcher always sends the key; a hand-written request may not).
    fn aircraft_named(&self, name: &str) -> Option<Aircraft> {
        let list = self.aircraft();
        if name.contains('/') {
            return list.into_iter().find(|a| a.key == name);
        }
        list.into_iter().find(|a| a.name == name)
    }

    fn aircraft_root(&self) -> PathBuf {
        self.aircraft
            .lock()
            .map(|c| c.root.clone())
            .unwrap_or_default()
    }

    /// Scan `root` and make it the current aircraft folder. Without aircraft the
    /// catalog is left empty **and** the root is kept, so the page shows which
    /// folder was scanned instead of silently going back to a default.
    fn scan_aircraft(&self, root: PathBuf) -> Result<usize> {
        if !root.is_dir() {
            bail!("aircraft folder not found: {}", root.display());
        }
        let mut catalog = aircraft::scan(&root);
        let (thumbs, failed) = aircraft::ensure_thumbs(&mut catalog, &self.thumbs_dir());
        let count = catalog.aircraft.len();
        let variants: usize = catalog.aircraft.iter().map(|m| m.variants.len()).sum();
        if let Err(e) = aircraft::save(&catalog, &self.airplanes_json()) {
            self.log_line(&format!("airplanes.json: {e:#}"));
        }
        if let Ok(mut guard) = self.aircraft.lock() {
            guard.root = root.clone();
            guard.catalog = catalog;
        }
        self.log_line(&format!(
            "aerei: {count} in {root}, {variants} set, {thumbs} anteprime nuove{failed}",
            root = root.display(),
            failed = if failed > 0 {
                format!(", {failed} non leggibili")
            } else {
                String::new()
            },
        ));
        Ok(count)
    }

    fn memory(&self) -> Memory {
        self.memory.lock().map(|m| m.clone()).unwrap_or_default()
    }

    /// Merge what was sent (or what just ran) into the memory and write it.
    fn remember(&self, newer: Memory) {
        let merged = {
            let Ok(mut guard) = self.memory.lock() else {
                return;
            };
            guard.merge(newer);
            guard.clone()
        };
        if let Err(e) = write_memory(&self.memory_path, &merged) {
            self.log_line(&format!("launcher-memory.json: {e:#}"));
        }
    }

    /// `assets/cache`: thumbnails and `airplanes.json` (gitignored, regenerable).
    fn cache_dir(&self) -> PathBuf {
        self.renderer.join("assets/cache")
    }

    fn thumbs_dir(&self) -> PathBuf {
        self.cache_dir().join("thumbs")
    }

    fn airplanes_json(&self) -> PathBuf {
        self.cache_dir().join("airplanes.json")
    }

    fn tile(&self) -> PathBuf {
        self.terrain_root
            .clone()
            .unwrap_or_else(|| home().join(".fgfs/TerraSync"))
            .join("Terrain/e010n40/e011n47/LOWI.btg.gz")
    }

    fn obj() -> PathBuf {
        PathBuf::from("/tmp/fgviewer-test-lowi.obj")
    }

    /// Did the last job succeed? `None` while it runs or when there was none.
    fn job_ok(&self) -> Option<bool> {
        self.job_ok.lock().ok().and_then(|ok| *ok)
    }

    fn job_running(&self) -> bool {
        let finished = {
            let Ok(mut guard) = self.job.lock() else {
                return false;
            };
            let Some(child) = guard.as_mut() else {
                return false;
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    *guard = None;
                    Some(Ok(status))
                }
                Ok(None) => return true,
                Err(e) => {
                    *guard = None;
                    Some(Err(e))
                }
            }
        };
        if let Some(status) = finished {
            self.job_finished(status);
        }
        false
    }

    /// A job just ended: record whether it went well, say so in the log, and keep
    /// the **whole log in a file** — a failed render that only exists in the
    /// page's `<pre>` is lost as soon as the tab is reloaded (C139).
    fn job_finished(&self, status: std::io::Result<std::process::ExitStatus>) {
        let name = self.job_name();
        let stopped = self
            .stop_requested
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        // "Fermato da noi" is not a failure: the page must not shout about it.
        let ok = stopped || status.as_ref().map(|s| s.success()).unwrap_or(false);
        let how = match &status {
            _ if stopped => "fermato dalla pagina".to_string(),
            Ok(status) => match status.code() {
                Some(0) => "ok".to_string(),
                Some(code) => format!("codice {code}"),
                None => "terminato da un segnale".to_string(),
            },
            Err(e) => format!("stato non leggibile: {e}"),
        };
        if let Ok(mut slot) = self.job_ok.lock() {
            *slot = Some(ok);
        }
        let path = self.cache_dir().join("last-job.log");
        let log = self.log.lock().map(|l| l.clone()).unwrap_or_default();
        let summary = format!(
            "lavoro «{name}»: {how}
log completo: {}
{}",
            path.display(),
            "-".repeat(60)
        );
        self.log_line(&summary);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!(
            "# {name}: {how}
# {}
{}
",
            aircraft::iso8601_from_secs(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            ),
            log
        );
        if let Err(e) = std::fs::write(&path, &text) {
            self.log_line(&format!("log non salvato in {}: {e}", path.display()));
        }
        // A failure is worth keeping even after the next good run overwrites
        // `last-job.log`: the same text, in `last-failure.log`.
        if !ok {
            let failed = self.cache_dir().join("last-failure.log");
            let _ = std::fs::write(&failed, &text);
        }
        if let Ok(mut slot) = self.last_job_log.lock() {
            *slot = Some(path);
        }
        // The name of a finished job would keep lying in `/api/state` (the page
        // disables "Avvia" while a build runs, and a stale name made that look
        // like a frozen button).
        if let Ok(mut slot) = self.job_name.lock() {
            slot.clear();
        }
        // Keep the name of the job that just ended, for the message.
        if let Ok(mut slot) = self.last_job_name.lock() {
            *slot = name;
        }
    }

    fn job_name(&self) -> String {
        self.job_name.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn fg_running(&self) -> bool {
        running(&self.fg)
    }

    fn spawn_job(&self, mut cmd: Command, name: &str) -> Result<()> {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().context("avvio del processo")?;
        if let Some(out) = child.stdout.take() {
            pump(out, self.log.clone());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, self.log.clone());
        }
        if let Ok(mut slot) = self.job.lock() {
            *slot = Some(child);
        }
        if let Ok(mut slot) = self.job_name.lock() {
            *slot = name.to_string();
        }
        if let Ok(mut slot) = self.job_ok.lock() {
            *slot = None;
        }
        Ok(())
    }

    fn spawn_fg(&self, mut cmd: Command) -> Result<()> {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().context("avvio di FlightGear")?;
        if let Some(out) = child.stdout.take() {
            pump(out, self.log.clone());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, self.log.clone());
        }
        if let Ok(mut slot) = self.fg.lock() {
            *slot = Some(child);
        }
        Ok(())
    }

    /// Decodifica il BTG in OBJ se manca o se tile/decoder sono più recenti.
    fn prepare(&self, tile: &Path, obj: &Path) -> Result<()> {
        let stale = !obj.is_file() || mtime(tile) > mtime(obj) || mtime(&self.decode) > mtime(obj);
        if !stale {
            return Ok(());
        }
        if !self.decode.is_file() {
            bail!(
                "decode_binobj non trovato: {} (compila SimGear o passa --decode)",
                self.decode.display()
            );
        }
        self.log_line(&format!("decodifico {} ...", tile.display()));
        let out = Command::new(&self.decode)
            .arg(tile)
            .output()
            .with_context(|| format!("esecuzione {}", self.decode.display()))?;
        if !out.status.success() {
            bail!(
                "decode_binobj fallito: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        std::fs::write(obj, &out.stdout).with_context(|| format!("scrittura {}", obj.display()))?;
        self.log_line(&format!(
            "OBJ pronto: {} ({} byte)",
            obj.display(),
            out.stdout.len()
        ));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Scoperta aerei e modello XML
// ---------------------------------------------------------------------------

/// Where the aircraft may live, in the order they are tried.
///
/// `$FG_AIRCRAFT_ROOT` first (explicit), then the paths this project uses on the
/// maintainer's machines: `~/fgfs-airplane`, the `fgfs-airplane` folder or
/// symlink next to the renderer (`new/fgfs-airplane`), and finally what a
/// FlightGear install ships (`$FG_ROOT/Aircraft`, `install/flightgear/fgdata`).
fn aircraft_candidates(project_root: &Path, home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !out.contains(&dir) {
            out.push(dir);
        }
    };
    if let Some(dir) = std::env::var_os("FG_AIRCRAFT_ROOT") {
        push(PathBuf::from(dir));
    }
    // The folder chosen in the page last time (`launcher-memory.json`, or the
    // older `aircraft-root` file), so a restart keeps it.
    if let Some(dir) = memory_aircraft_root() {
        push(dir);
    }
    push(home.join("fgfs-airplane"));
    push(home.join("fgfs-aircraft"));
    push(project_root.join("fgfs-airplane"));
    if let Some(dir) = std::env::var_os("FG_ROOT") {
        push(PathBuf::from(dir).join("Aircraft"));
    }
    push(project_root.join("install/flightgear/fgdata/Aircraft"));
    out
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("fgfs-renderer")
}

/// Old location of the aircraft folder, before `launcher-memory.json` existed:
/// still read as a fallback so an existing setup keeps working.
fn aircraft_root_file() -> PathBuf {
    config_dir().join("aircraft-root")
}

fn memory_path() -> PathBuf {
    config_dir().join("launcher-memory.json")
}

/// Aircraft folder from the memory, falling back on the pre-C136 file.
fn memory_aircraft_root() -> Option<PathBuf> {
    if let Some(dir) = read_memory(&memory_path()).and_then(|m| m.aircraft_root) {
        return Some(dir);
    }
    let text = std::fs::read_to_string(aircraft_root_file()).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| expand_tilde(text))
}

/// Remember the folder chosen in the page; a failure to write is not worth
/// stopping a scan for (the list on screen is already the answer). It goes into
/// the memory file, which is now the single place for the operator's state.
fn save_aircraft_root(root: &Path) {
    let path = memory_path();
    let mut memory = read_memory(&path).unwrap_or_default();
    memory.aircraft_root = Some(root.to_path_buf());
    memory.saved = iso8601_now();
    let _ = write_memory(&path, &memory);
}

/// The catalog to start with: `explicit` (the `--aircraft-root` argument) if
/// given, else the first candidate that actually contains aircraft. When none
/// does, the first candidate is kept so the page can show what was tried.
fn initial_catalog(explicit: Option<PathBuf>, candidates: Vec<PathBuf>) -> AircraftCatalog {
    let root = explicit
        .clone()
        .or_else(|| candidates.iter().find(|dir| has_aircraft(dir)).cloned())
        .or_else(|| candidates.first().cloned())
        .unwrap_or_default();
    AircraftCatalog {
        catalog: aircraft::scan(&root),
        root,
        candidates,
    }
}

/// Cheap check used to pick the folder to start from: does any sub-folder hold a
/// `*-set.xml` (FG's rule for "this is an aircraft")?
fn has_aircraft(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let dir = entry.path();
        dir.is_dir()
            && std::fs::read_dir(&dir).is_ok_and(|files| {
                files.flatten().any(|file| {
                    file.path()
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with("-set.xml"))
                })
            })
    })
}

// ---------------------------------------------------------------------------
// Stato JSON e opzioni
// ---------------------------------------------------------------------------

/// The frame numbers the viewer prints: `finestra: 59.2 fps, frame 16.9 ms, gpu …`
/// while a window runs, `PERF … avg=2.9 …` for an offscreen render. The launcher
/// shows them next to the status (red), so "is it 60 fps?" is not a question you
/// answer by scrolling the log (C125).
fn render_perf(log: &str) -> Option<(f64, f64)> {
    for line in log.lines().rev() {
        if let Some(rest) = line.split("finestra: ").nth(1) {
            let fps = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok())?;
            let ms = rest
                .split("frame ")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| (fps > 0.0).then(|| 1000.0 / fps))?;
            return Some((fps, ms));
        }
        if line.contains("PERF ") && line.contains("avg=") {
            let ms = line
                .split("avg=")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse::<f64>().ok())?;
            return (ms > 0.0).then(|| (1000.0 / ms, ms));
        }
    }
    None
}

fn state_json(sh: &Shared) -> Value {
    let catalog = sh
        .aircraft
        .lock()
        .map(|c| c.clone())
        .unwrap_or(AircraftCatalog {
            root: PathBuf::new(),
            candidates: Vec::new(),
            catalog: aircraft::Catalog::default(),
        });
    // Flat list: what the renderer paths (and the old `<select>`) consume.
    let mut aircraft: Vec<Value> = catalog
        .flat()
        .iter()
        .map(|a| {
            json!({
                "name": a.name,
                "key": a.key,
                "dir": a.dir.display().to_string(),
                "xml": a.xml.display().to_string(),
            })
        })
        .collect();
    // The built-in UFO pointer (C222): not a flight simulator aircraft and not
    // on disk; listed first so it is selectable like any other entry.
    aircraft.insert(
        0,
        json!({
            "name": "UFO",
            "key": "UFO",
            "dir": "",
            "xml": "",
        }),
    );
    // Rich list for the page: aircraft folder → sets → their own splash images.
    let mut models: Vec<Value> = catalog
        .catalog
        .aircraft
        .iter()
        .map(|model| {
            json!({
                "dir": model.dir,
                "folder": model.folder.display().to_string(),
                "title": model.title,
                "thumb": model.thumb.as_ref().map(|p| p.display().to_string()),
                "variants": model.variants.iter().map(|v| json!({
                    "set": v.set,
                    "key": format!("{}/{}", model.dir, v.set),
                    "set_file": v.set_file.display().to_string(),
                    "model": v.model.as_ref().map(|p| p.display().to_string()),
                    "title": v.title,
                    "previews": v.previews.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                    "thumb": v.thumb.as_ref().map(|p| p.display().to_string()),
                    "primary": v.primary,
                    "variant_of": v.variant_of,
                    "excluded": v.excluded,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    models.insert(
        0,
        json!({
            "dir": "UFO",
            "folder": "",
            "title": "UFO · puntatore 3D (integrato)",
            "thumb": null,
            "variants": [{
                "set": "UFO",
                "key": "UFO",
                "set_file": "(integrato)",
                "model": null,
                "title": "UFO — puntatore 3D libero (non scende sotto il terreno)",
                "previews": [],
                "thumb": null,
                "primary": true,
                "variant_of": null,
                "excluded": false,
            }],
        }),
    );
    let aircraft_candidates: Vec<String> = catalog
        .candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let presets: Vec<Value> = PRESETS
        .iter()
        .map(|p| {
            json!({"id": p.id, "name": p.name, "lat": p.lat, "lon": p.lon, "alt": p.alt, "hdg": p.hdg})
        })
        .collect();
    let last_out = sh
        .last_out
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string());
    json!({
        "root": sh.root.display().to_string(),
        "renderer": sh.renderer.display().to_string(),
        "fgviewer": sh.fgviewer.display().to_string(),
        "decode": sh.decode.display().to_string(),
        "fgdata": sh.fgdata.display().to_string(),
        "scenery_roots": sh.scenery_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "weather": sh.memory().weather,
        "weather_default_visibility_km": 55.0,
        "world": sh.terrain_root.is_some(),
        "photoscenery": sh.scenery_roots.iter().any(|r| r.join("Orthophotos").is_dir()
            || r.join("photoscenery/Orthophotos").is_dir()),
        "aircraft_root": catalog.root.display().to_string(),
        "aircraft_candidates": aircraft_candidates,
        "aircraft": aircraft,
        "aircraft_models": models,
        "aircraft_skipped": catalog.catalog.skipped,
        "airplanes_json": sh.airplanes_json().display().to_string(),
        "memory": sh.memory(),
        "memory_path": sh.memory_path.display().to_string(),
        "presets": presets,
        "defaults": {
            "tile": sh.tile().display().to_string(),
            "width": 1663,
            "height": 1274,
            "distance": 22.0,
            "yaw": 330.0,
            "pitch": 12.0,
            "frames": 1,
        },
        "running": sh.job_running(),
        "job_name": sh.job_name(),
        "job_ok": sh.job_ok(),
        "last_job": sh.last_job_name.lock().map(|n| n.clone()).unwrap_or_default(),
        "last_job_log": sh
            .last_job_log
            .lock()
            .ok()
            .and_then(|p| p.clone())
            .map(|p| p.display().to_string()),
        "stale": stale_source(&sh.renderer, &sh.fgviewer)
            .map(|p| p.display().to_string()),
        // The page compiles on its own at load when this is set (and the build
        // it starts is a normal job, with its log).
        "needs_build": build_reason(&sh.renderer, &sh.fgviewer),
        // fps e intervallo medio di frame dell'ultimo render (C125).
        "render": sh.log.lock().ok().and_then(|log| {
            render_perf(&log).map(|(fps, ms)| json!({"fps": fps, "ms": ms}))
        }),
        // Istanze vive del renderer (anche non avviate da qui): l'Avvia chiederà
        // di chiuderle, e la pagina lo dice prima (C123).
        "instances": viewer_instances(&sh.fgviewer)
            .iter()
            .map(|i| json!({"pid": i.pid, "what": i.what}))
            .collect::<Vec<_>>(),
        "fg_running": sh.fg_running(),
        // I file HUD dell'fgdata (`$FG_ROOT/Huds/*.xml`): `/sim/hud/path` è
        // relativo a FG_ROOT, come in FG.
        "hud_files": hud_files(&sh.fgdata),
        "last_out": last_out,
    })
}

/// The HUD files of `$FG_ROOT/Huds` (relative paths, as `/sim/hud/path` wants).
fn hud_files(fgdata: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(fgdata.join("Huds"))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("xml"))
                .filter_map(|p| p.strip_prefix(fgdata).ok().map(|r| r.display().to_string()))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

#[derive(Debug)]
struct RunOpts {
    aircraft: String,
    lat: f64,
    lon: f64,
    alt: f64,
    hdg: f64,
    tile: String,
    width: u32,
    height: u32,
    distance: f64,
    yaw: f64,
    pitch: f64,
    frames: u32,
    full: bool,
    window: bool,
    live: bool,
    fg_host: String,
    /// Store code (`450`, `900`, `pan`, `mk81`, `mk82`), empty for none.
    stores: String,
    /// Vista dell'aereo (`/sim/view[n]`, C80); `None` = camera orbitale.
    view: Option<i32>,
    /// Fisica JSBSim in un processo a parte (`--jsbsim`), **on di default**:
    /// senza una sorgente di proprietà le animazioni sono ferme (C90, C130).
    physics: bool,
    /// UFO free viewpoint (`--ufo`): works alongside the selected aircraft too.
    ufo: bool,
    /// `true` = l'utente ha confermato di chiudere le istanze già attive (C123).
    restart: bool,
    /// `true` = il chiamante ha appena compilato: `/api/run` non richiede un
    /// altro build anche se i sorgenti sembrano più nuovi del binario (C137).
    built: bool,
    /// Piano di volo da caricare all'avvio (`--flight-plan`, A18/R5b): FG's own
    /// option, read by the route manager.
    flight_plan: String,
    /// Con `flight_plan`: attivare la rotta alla prima lega (il pulsante
    /// *Activate* del dialogo FG).
    activate_route: bool,
    /// HUD di FG acceso (`--enable-hud`, `/sim/hud/visibility[1]`).
    hud: bool,
    /// `/sim/hud/path`: quale file di `$FG_ROOT/Huds` (vuoto = default di FG).
    hud_path: String,
    /// `/sim/time/gmt`: ora del volo in UTC (`2026-11-22T22:00:00`). Vuota = ora
    /// reale del sistema. È la proprietà di FG: il viewer ne ricava il sole
    /// (`fgviewer/src/ephemeris.rs`), quindi la notte si vede senza FG.
    time_gmt: String,
    /// Meteo (visibilità/foschia): locale o METAR reale, come FG.
    weather: Option<WeatherMemory>,
    /// Visual sensitivity in EV stops (`/sim/rendering/exposure-ev`, C208).
    exposure_ev: f64,
    /// UV gauge phosphorescent scale (`sim/G91/gauges/phosphorescent-scale`, C212).
    gauge_uv_scale: Option<f64>,
    /// [OSM] tab (C220): roads, railways, buildings, detailed meshes.
    osm_roads: bool,
    osm_railways: bool,
    osm_buildings: bool,
    osm_trees: bool,
    osm_pylons: bool,
    osm_details: bool,
    osm_objects: bool,
    osm_detailed: bool,
    night_warm_pct: i32,
    night_sodium_pct: i32,
    night_led_pct: i32,
    night_warm_br: i32,
    night_sodium_br: i32,
    night_led_br: i32,
}

impl RunOpts {
    fn from_json(v: &Value) -> Result<Self> {
        let num = |key: &str, default: f64| v.get(key).and_then(Value::as_f64).unwrap_or(default);
        let boolean = |key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
        let text = |key: &str| {
            v.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let width = num("width", 1663.0);
        let height = num("height", 1274.0);
        if !(320.0..=7680.0).contains(&width) || !(200.0..=4320.0).contains(&height) {
            bail!("risoluzione fuori intervallo: {width}x{height}");
        }
        let distance = num("distance", 22.0);
        if !(1.0..=5000.0).contains(&distance) {
            bail!("distanza camera fuori intervallo: {distance}");
        }
        let frames = num("frames", 1.0);
        if !(1.0..=100_000.0).contains(&frames) {
            bail!("frames fuori intervallo: {frames}");
        }
        let lat = num("lat", 47.258_827_8);
        let lon = num("lon", 11.330_914);
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            bail!("coordinate non valide: {lat},{lon}");
        }
        Ok(Self {
            aircraft: text("aircraft"),
            lat,
            lon,
            alt: num("alt", 584.5),
            hdg: num("hdg", 80.0),
            tile: text("tile"),
            width: width as u32,
            height: height as u32,
            distance,
            yaw: num("yaw", 330.0),
            pitch: num("pitch", 12.0),
            frames: frames as u32,
            full: boolean("full"),
            window: boolean("window"),
            live: boolean("live"),
            fg_host: text("fg_host"),
            stores: text("stores"),
            view: v.get("view").and_then(Value::as_i64).map(|n| n as i32),
            // JSBSim is on unless the request says otherwise: a renderer started
            // without an FDM has every animated control frozen, which reads as a
            // bug rather than as an option (C130).
            physics: v.get("physics").and_then(Value::as_bool).unwrap_or(true),
            ufo: boolean("ufo"),
            restart: boolean("restart"),
            built: boolean("built"),
            flight_plan: text("flight_plan"),
            activate_route: boolean("activate_route"),
            hud: boolean("hud"),
            hud_path: text("hud_path"),
            time_gmt: text("time_gmt"),
            weather: v
                .get("weather")
                .and_then(|w| serde_json::from_value::<WeatherMemory>(w.clone()).ok()),
            exposure_ev: num("exposure_ev", 0.0).clamp(-8.0, 8.0),
            gauge_uv_scale: v
                .get("gauge_uv_scale")
                .and_then(Value::as_f64)
                .map(|x| x.clamp(0.0, 1.0)),
            osm_roads: v.get("osm_roads").and_then(Value::as_bool).unwrap_or(true),
            osm_railways: v
                .get("osm_railways")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            osm_buildings: v
                .get("osm_buildings")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            osm_trees: v.get("osm_trees").and_then(Value::as_bool).unwrap_or(true),
            osm_pylons: v.get("osm_pylons").and_then(Value::as_bool).unwrap_or(true),
            osm_details: v
                .get("osm_details")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            osm_objects: v
                .get("osm_objects")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            osm_detailed: v
                .get("osm_detailed")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            night_warm_pct: num("night_warm_pct", 30.0) as i32,
            night_sodium_pct: num("night_sodium_pct", 20.0) as i32,
            night_led_pct: num("night_led_pct", 50.0) as i32,
            night_warm_br: num("night_warm_br", 100.0) as i32,
            night_sodium_br: num("night_sodium_br", 100.0) as i32,
            night_led_br: num("night_led_br", 100.0) as i32,
        })
    }
}

// ---------------------------------------------------------------------------
// Azioni
// ---------------------------------------------------------------------------

/// The port the viewer's control socket listens on (`--api-port`). Fixed so the
/// launcher and the viewer agree without extra plumbing.
const VIEWER_API_PORT: u16 = 8095;

/// One request to the **live** viewer: `set`/`run`/`get` on its control socket.
///
/// `None` when the viewer is not running: the caller keeps its own copy and says
/// so, instead of pretending the click did something.
fn viewer_api(line: &str) -> Option<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], VIEWER_API_PORT)),
        Duration::from_millis(300),
    )
    .ok()?;
    stream.set_nodelay(true).ok();
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .ok();
    writeln!(stream, "{line}").ok()?;
    let mut reader = BufReader::new(stream);
    let mut answer = String::new();
    reader.read_line(&mut answer).ok()?;
    Some(answer.trim().to_string())
}

/// Same, for answers made of several lines (terminated by a single `.`).
pub(crate) fn viewer_api_lines(line: &str) -> Option<Vec<String>> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], VIEWER_API_PORT)),
        Duration::from_millis(300),
    )
    .ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(800)))
        .ok();
    writeln!(stream, "{line}").ok()?;
    let reader = BufReader::new(stream);
    let mut out = Vec::new();
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim() == "." {
            break;
        }
        out.push(line);
    }
    Some(out)
}

/// Current values of some properties, from the **live** viewer (C118).
///
/// The route, as the **live** viewer publishes it (`/autopilot/route-manager/*`).
///
/// `GET /api/route` → `{live, active, num, current, total_nm, remaining_nm, ete_s,
/// legs: [{id, along_nm, altitude_ft}]}`. Without a viewer the answer says
/// `live: false` instead of inventing a route: the launcher keeps no copy of a
/// flight plan (it belongs to the viewer, which owns the tree and the nav data).
fn api_route(_sh: &Arc<Shared>) -> Result<Value> {
    let head = [
        "/autopilot/route-manager/route/num",
        "/autopilot/route-manager/active",
        "/autopilot/route-manager/current-wp",
        "/autopilot/route-manager/total-distance",
        "/autopilot/route-manager/distance-remaining-nm",
        "/autopilot/route-manager/ete",
    ];
    let mut line = String::from("getm");
    for path in head {
        line.push(' ');
        line.push_str(path);
    }
    let Some(lines) = viewer_api_lines(&line) else {
        return Ok(json!({"live": false}));
    };
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    for l in lines {
        if let Some((path, value)) = l.split_once('=') {
            values.insert(path.to_string(), value.trim().to_string());
        }
    }
    let num: usize = values
        .get(head[0])
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as usize;
    let num_of = |path: &str| -> f64 {
        values
            .get(path)
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // The legs, in one round trip (the mirror is written by the viewer).
    let mut legs: Vec<Value> = Vec::new();
    if num > 0 && num <= 500 {
        let mut leg_line = String::from("getm");
        for i in 0..num {
            for field in ["id", "distance-along-route-nm", "altitude-ft"] {
                leg_line.push_str(&format!(" /autopilot/route-manager/route/wp[{i}]/{field}"));
            }
        }
        if let Some(lines) = viewer_api_lines(&leg_line) {
            let mut props: std::collections::BTreeMap<String, String> = Default::default();
            for l in lines {
                if let Some((path, value)) = l.split_once('=') {
                    props.insert(path.to_string(), value.trim().to_string());
                }
            }
            for i in 0..num {
                let get = |field: &str| {
                    props
                        .get(&format!("/autopilot/route-manager/route/wp[{i}]/{field}"))
                        .cloned()
                        .unwrap_or_default()
                };
                let altitude: f64 = get("altitude-ft").parse().unwrap_or(-9999.9);
                legs.push(json!({
                    "id": get("id"),
                    "along_nm": get("distance-along-route-nm").parse::<f64>().unwrap_or(0.0),
                    // FG's `-9999.9` sentinel for "no restriction"
                    "altitude_ft": if altitude < -1000.0 { Value::Null } else { json!(altitude) },
                }));
            }
        }
    }
    Ok(json!({
        "live": true,
        // The control socket prints a bool as its number (`prop_text`).
        "active": values
            .get(head[1])
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false),
        "num": num,
        "current": num_of(head[2]),
        "total_nm": num_of(head[3]),
        "remaining_nm": num_of(head[4]),
        "ete_s": num_of(head[5]),
        "legs": legs,
    }))
}

/// Edit the route: `POST /api/route {"route": "LOWI/08 KTI@FL150 ABESO"}` appends
/// waypoints in FG's own token language; `{"action": "activate"}`, `"clear"`,
/// `"next"`, `"delete"` + `index` are the route-manager commands of FG's dialog.
///
/// The tokens travel to the viewer as **one** hex-encoded batch (`route <hex>` on
/// its control socket): the viewer expands them one at a time, because a property
/// keeps only the last value and its route manager reacts to a change.
fn api_route_post(_sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let request: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
    let text = if let Some(route) = request.get("route").and_then(|v| v.as_str()) {
        route.to_string()
    } else {
        let index = request.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
        match request.get("action").and_then(|v| v.as_str()).unwrap_or("") {
            "activate" => "@ACTIVATE".to_string(),
            "clear" => "@CLEAR".to_string(),
            "next" => "@NEXT".to_string(),
            "previous" => "@PREVIOUS".to_string(),
            "delete" => format!("@DELETE{index}"),
            other => bail!("azione rotta sconosciuta: {other:?}"),
        }
    };
    let hex = hex_encode(&text);
    let Some(answer) = viewer_api(&format!("route {hex}")) else {
        bail!("il viewer non è in esecuzione (nessuna rotta da modificare)");
    };
    if let Some(rest) = answer.strip_prefix("error:") {
        bail!("{rest}");
    }
    Ok(json!({"ok": true, "answer": answer}))
}

/// Hex, because the viewer's control socket splits on whitespace.
fn hex_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.as_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// `GET /api/live?aircraft=G91-R1B&paths=/fdm/…&paths=/sim/…`
fn api_live(sh: &Arc<Shared>, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    let paths: Vec<String> = query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("paths="))
        .map(urldecode)
        .collect();
    // Fall back to the launcher's own copy when no viewer is listening, so the
    // panels still show something (and say that it is not live).
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let mut values: std::collections::BTreeMap<String, String> = Default::default();
    let mut live = false;
    if !paths.is_empty() {
        let mut line = String::from("getm");
        for path in &paths {
            line.push(' ');
            line.push_str(path);
        }
        if let Some(lines) = viewer_api_lines(&line) {
            live = true;
            for l in lines {
                if let Some((path, value)) = l.split_once('=') {
                    values.insert(path.to_string(), value.trim().to_string());
                }
            }
        }
    }
    if !live {
        for path in &paths {
            if let Some((_, value)) = cache.entries.get(path) {
                values.insert(path.clone(), value.clone());
            } else if let Some(value) = cache.overrides.get(path) {
                values.insert(path.clone(), value.clone());
            }
        }
    }
    Ok(json!({ "live": live, "values": values }))
}

fn urldecode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = &text[i + 1..i + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte as char);
                    i += 3;
                    continue;
                }
                out.push('%');
                i += 1;
            }
            b'+' => {
                out.push(' ');
                i += 1;
            }
            b => {
                out.push(b as char);
                i += 1;
            }
        }
    }
    out
}

fn api_run(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let value: Value = serde_json::from_slice(body).context("JSON della richiesta")?;
    let mut o = RunOpts::from_json(&value)?;
    // Una pagina vecchia (aperta prima di un aggiornamento del launcher) non
    // conosce i campi nuovi: quello che manca nella richiesta si prende dalla
    // memoria, che è l'ultima cosa che l'utente ha impostato. Senza questo,
    // aggiungere un'opzione richiedeva un ricaricamento della pagina e, se non
    // lo si faceva, l'opzione semplicemente non arrivava al renderer.
    if o.time_gmt.trim().is_empty() {
        o.time_gmt = sh.memory().options.map(|m| m.time_gmt).unwrap_or_default();
    }
    if o.weather.is_none() {
        o.weather = sh.memory().weather;
    }
    if value.get("exposure_ev").and_then(Value::as_f64).is_none() {
        o.exposure_ev = sh.memory().options.map(|m| m.exposure_ev).unwrap_or(0.0);
    }
    if value
        .get("gauge_uv_scale")
        .and_then(Value::as_f64)
        .is_none()
    {
        o.gauge_uv_scale = sh.memory().options.and_then(|m| m.gauge_uv_scale);
    }
    if value.get("ufo").and_then(Value::as_bool).is_none() {
        o.ufo = sh.memory().options.map(|m| m.ufo).unwrap_or(false);
    }
    if let Some(mem) = sh.memory().options {
        if value.get("osm_roads").and_then(Value::as_bool).is_none() {
            o.osm_roads = mem.osm_roads;
        }
        if value.get("osm_railways").and_then(Value::as_bool).is_none() {
            o.osm_railways = mem.osm_railways;
        }
        if value
            .get("osm_buildings")
            .and_then(Value::as_bool)
            .is_none()
        {
            o.osm_buildings = mem.osm_buildings;
        }
        if value.get("osm_trees").and_then(Value::as_bool).is_none() {
            o.osm_trees = mem.osm_trees;
        }
        if value.get("osm_pylons").and_then(Value::as_bool).is_none() {
            o.osm_pylons = mem.osm_pylons;
        }
        if value.get("osm_details").and_then(Value::as_bool).is_none() {
            o.osm_details = mem.osm_details;
        }
        if value.get("osm_objects").and_then(Value::as_bool).is_none() {
            o.osm_objects = mem.osm_objects;
        }
        if value.get("osm_detailed").and_then(Value::as_bool).is_none() {
            o.osm_detailed = mem.osm_detailed;
        }
    }
    // Code newer than the binary, or no binary at all: the page builds first,
    // then calls again with `built: true` (one click for the user, C137).
    if !o.built
        && let Some(reason) = build_reason(&sh.renderer, &sh.fgviewer)
    {
        return Ok(json!({
            "ok": false,
            "needs_build": true,
            "source": reason,
        }));
    }
    // Una finestra già aperta tiene il socket di controllo (`--api-port`): il
    // renderer nuovo morirebbe con "Address already in use" e la pagina
    // mostrerebbe solo un errore. Prima si **chiede**, poi si chiude tutto e si
    // riparte (C123).
    let instances = viewer_instances(&sh.fgviewer);
    let job = sh.job_running();
    if (job || !instances.is_empty()) && !o.restart {
        return Ok(json!({
            "ok": false,
            "needs_restart": true,
            "job": job.then(|| sh.job_name()),
            "instances": instances
                .iter()
                .map(|i| json!({"pid": i.pid, "what": i.what}))
                .collect::<Vec<_>>(),
        }));
    }
    if job || !instances.is_empty() {
        let stopped = stop_instances(sh, &instances);
        sh.log_line(&format!(
            "richiesta di riavvio: {stopped} istanze fermate, avvio della nuova"
        ));
    }
    // C222: the built-in UFO pointer is not an aircraft on disk; the `ufo`
    // checkbox also adds the same free viewpoint around any selected aircraft.
    let builtin_ufo = o.aircraft == "UFO";
    let ufo = o.ufo || builtin_ufo;
    let aircraft = if builtin_ufo {
        Aircraft {
            name: "UFO".to_string(),
            key: "UFO".to_string(),
            dir: PathBuf::new(),
            xml: PathBuf::new(),
            set_file: PathBuf::new(),
        }
    } else {
        sh.aircraft_named(&o.aircraft).with_context(|| {
            format!(
                "aereo sconosciuto: {} (cartella: {})",
                o.aircraft,
                sh.aircraft_root().display()
            )
        })?
    };
    // Weather: resolve (fetching a METAR when needed) before remembering the
    // state, so the fetched text/values survive the session too.
    let mut wx = o.weather.clone().unwrap_or_default();
    let weather_props = wx.resolve(&mut |line| sh.log_line(line));
    o.weather = Some(wx);
    // What is about to fly is the operator's state from now on, even when the
    // request did not come from the page.
    sh.remember(Memory {
        aircraft: Some(aircraft.key.clone()),
        aircraft_root: Some(sh.aircraft_root()),
        scene: Some(SceneMemory {
            preset: String::new(),
            lat: o.lat,
            lon: o.lon,
            alt: o.alt,
            hdg: o.hdg,
            tile: o.tile.clone(),
        }),
        camera: Some(CameraMemory {
            width: o.width,
            height: o.height,
            distance: o.distance,
            yaw: o.yaw,
            pitch: o.pitch,
            frames: o.frames,
            view: o.view,
        }),
        options: Some(OptionsMemory {
            full: o.full,
            stores: o.stores.clone(),
            window: o.window,
            live: o.live,
            physics: o.physics,
            fg_host: o.fg_host.clone(),
            time_gmt: o.time_gmt.clone(),
            exposure_ev: o.exposure_ev,
            gauge_uv_scale: o.gauge_uv_scale,
            osm_roads: o.osm_roads,
            osm_railways: o.osm_railways,
            osm_buildings: o.osm_buildings,
            osm_trees: o.osm_trees,
            osm_pylons: o.osm_pylons,
            osm_details: o.osm_details,
            osm_objects: o.osm_objects,
            osm_detailed: o.osm_detailed,
            night_warm_pct: o.night_warm_pct,
            night_sodium_pct: o.night_sodium_pct,
            night_led_pct: o.night_led_pct,
            night_warm_br: o.night_warm_br,
            night_sodium_br: o.night_sodium_br,
            night_led_br: o.night_led_br,
            ufo: o.ufo,
        }),
        weather: o.weather.clone(),
        ..Memory::default()
    });
    let tile = PathBuf::from(&o.tile);
    let out = PathBuf::from("/tmp/fg-launcher.png");
    let mut args: Vec<String> = Vec::new();
    // FG's own scenery (TerraSync) around the aircraft: the viewer loads the
    // STG/BTG tiles natively and follows the flight (C178). Only when the
    // scenery tree is absent does it fall back to one pre-decoded OBJ tile.
    if sh.terrain_root.is_some() {
        for root in &sh.scenery_roots {
            args.extend(["--scenery".into(), root.display().to_string()]);
        }
    } else {
        if !tile.is_file() {
            bail!("tile non trovato: {}", tile.display());
        }
        let obj = Shared::obj();
        sh.prepare(&tile, &obj)?;
        args.extend(["--obj".into(), obj.display().to_string()]);
    }
    if builtin_ufo {
        args.push("--ufo".into());
        args.extend(["--fgdata".into(), sh.fgdata.display().to_string()]);
    } else {
        args.extend([
            "--aircraft".into(),
            aircraft.xml.display().to_string(),
            "--aircraft-root".into(),
            aircraft.dir.display().to_string(),
            "--fgdata".into(),
            sh.fgdata.display().to_string(),
        ]);
        if ufo {
            args.push("--ufo".into());
        }
    }
    // Override scelti nella tab "Property": valgono per questo render.
    let overrides: Vec<(String, String)> = sh
        .props
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref().filter(|c| c.aircraft == o.aircraft).map(|c| {
                c.overrides
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
        })
        .unwrap_or_default();
    for (path, value) in &overrides {
        args.push("--prop".into());
        args.push(format!("{path}={value}"));
    }
    if !overrides.is_empty() {
        sh.log_line(&format!("override proprietà: {}", overrides.len()));
    }
    if let Some(csv) = views::enabled_csv(&o.aircraft) {
        args.push("--views-enabled".into());
        args.push(csv);
    }
    // Nessuno skip: con le animazioni valutate e le viste, anche cabina,
    // stive e carrello fanno parte dell'aereo (prima si saltavano per non
    // disegnare parti nella posa sbagliata). `o.full` resta accettato per
    // compatibilità ma non toglie più pezzi (C82).
    let _ = o.full;
    // Stores are gated by `<model><condition>` on the FDM station types (like
    // FG), so they only appear when the property says what is loaded there.
    for (property, value) in store_props(&o.stores) {
        args.push("--prop".into());
        args.push(format!(
            "/fdm/jsbsim/systems/store/stations/{property}/type={value}"
        ));
    }
    for (path, value) in &weather_props {
        args.push("--prop".into());
        args.push(format!("{path}={value}"));
    }
    args.extend([
        "--at".into(),
        format!("{},{},{},{}", o.lat, o.lon, o.alt, o.hdg),
        "--focus".into(),
        format!("{},{},{}", o.lat, o.lon, o.alt),
        "--distance-m".into(),
        o.distance.to_string(),
        "--yaw".into(),
        o.yaw.to_string(),
        "--pitch".into(),
        o.pitch.to_string(),
        "--zoom".into(),
        "1".into(),
        "--out".into(),
        out.display().to_string(),
        "--width".into(),
        o.width.to_string(),
        "--height".into(),
        o.height.to_string(),
        "--frames".into(),
        o.frames.to_string(),
    ]);
    if o.window {
        args.push("--window".into());
    }
    // Control socket: menus and PUI panels of the launcher write the live tree.
    args.extend(["--api-port".into(), VIEWER_API_PORT.to_string()]);
    // Il piano di volo (`<flightplan>` XML v2): FG's `--flight-plan`, letto dal
    // route manager del viewer e pubblicato in `/autopilot/route-manager/*`.
    if !o.flight_plan.trim().is_empty() {
        args.extend(["--flight-plan".into(), o.flight_plan.trim().to_string()]);
        if o.activate_route {
            args.push("--activate-route".into());
        }
    }
    // vista dell'aereo (`G91-views.xml`), come CTRL-V di FG (C80)
    if let Some(view) = o.view {
        args.extend(["--view".into(), view.to_string()]);
    }
    // HUD di FG (`$FG_ROOT/Huds/*.xml`): `--enable-hud` alza
    // `/sim/hud/visibility[1]`, e `/sim/hud/path` sceglie il file.
    if !o.time_gmt.trim().is_empty() {
        args.extend([
            "--prop".into(),
            format!("/sim/time/gmt={}", o.time_gmt.trim()),
        ]);
    }
    args.extend([
        "--prop".into(),
        format!("/sim/rendering/exposure-ev={}", o.exposure_ev),
    ]);
    // C212: gauge phosphorescent reduction under UV (aircraft property).
    if let Some(scale) = o.gauge_uv_scale {
        args.extend([
            "--prop".into(),
            format!("/sim/G91/gauges/phosphorescent-scale={scale}"),
        ]);
    }
    // C220: [OSM] tab — OpenStreetMap layers (roads/railways/buildings).
    for (key, on) in [
        ("roads", o.osm_roads),
        ("railways", o.osm_railways),
        ("buildings", o.osm_buildings),
        ("trees", o.osm_trees),
        ("pylons", o.osm_pylons),
        ("details", o.osm_details),
        ("objects", o.osm_objects),
        ("detailed", o.osm_detailed),
    ] {
        args.extend([
            "--prop".into(),
            format!("/sim/rendering/osm/{key}={}", u8::from(on)),
        ]);
    }
    // C230: night street-light sliders -> /sim/rendering/osm/night/*.
    for (key, value) in [
        ("warm-pct", o.night_warm_pct),
        ("sodium-pct", o.night_sodium_pct),
        ("led-pct", o.night_led_pct),
        ("warm-br", o.night_warm_br),
        ("sodium-br", o.night_sodium_br),
        ("led-br", o.night_led_br),
    ] {
        args.extend([
            "--prop".into(),
            format!("/sim/rendering/osm/night/{key}={value}"),
        ]);
    }
    // C236: [Airport] tab settings (airport-lights.json) -> live properties.
    for (path, value) in airport::load().props() {
        args.extend(["--prop".into(), format!("{path}={value}")]);
    }
    if o.hud {
        args.push("--enable-hud".into());
        if !o.hud_path.trim().is_empty() {
            args.extend([
                "--prop".into(),
                format!("/sim/hud/path={}", o.hud_path.trim()),
            ]);
        }
    }
    // JSBSim, on by default: without an FDM every animated control is frozen (C90).
    // The FDM file is the one the aircraft itself names (`<sim><aero>`, FG's rule),
    // so the variants of a model each get their own; an aircraft that has none is
    // rendered anyway, with a line in the log instead of a silent freeze (C130).
    if o.physics && !builtin_ufo {
        match fg_sim::jsbsim::model_xml_for(&aircraft.xml, &aircraft.dir) {
            Some(fdm) => args.extend([
                "--jsbsim".into(),
                "--jsbsim-xml".into(),
                fdm.display().to_string(),
            ]),
            None => {
                sh.log_line(&format!(
                    "JSBSim: nessun modello FDM per {} ({}) — animazioni ferme",
                    o.aircraft,
                    aircraft.dir.display()
                ));
            }
        }
    }
    if o.live && !builtin_ufo {
        let host = if o.fg_host.is_empty() {
            "127.0.0.1:8080".to_string()
        } else {
            o.fg_host.clone()
        };
        args.extend([
            "--fg".into(),
            host,
            "--follow".into(),
            "--follow-height-m".into(),
            "6".into(),
        ]);
    }
    log_command(sh, &sh.fgviewer, &args);
    let mut cmd = Command::new(&sh.fgviewer);
    cmd.args(&args).current_dir(&sh.renderer);
    sh.spawn_job(cmd, "renderer")?;
    if let Ok(mut slot) = sh.last_out.lock() {
        *slot = (!o.window).then_some(out);
    }
    Ok(json!({"ok": true, "window": o.window}))
}

fn api_ab(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    if sh.job_running() {
        bail!("un lavoro è già in corso: {}", sh.job_name());
    }
    let value: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let host = value
        .get("fg_host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:8080")
        .to_string();
    let tile = value
        .get("tile")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| sh.tile());
    if !value.get("built").and_then(Value::as_bool).unwrap_or(false)
        && let Some(reason) = build_reason(&sh.renderer, &sh.fgviewer)
    {
        return Ok(json!({
            "ok": false,
            "needs_build": true,
            "source": reason,
        }));
    }
    let script = sh.root.join("test/abshot.sh");
    if !script.is_file() {
        bail!("test/abshot.sh non trovato: {}", script.display());
    }
    let obj = Shared::obj();
    sh.prepare(&tile, &obj)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let out = PathBuf::from(format!("/tmp/ab-launcher-{stamp}"));
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .current_dir(&sh.root)
        .env("OBJ", &obj)
        .env("OUT", &out)
        .env("FG", &host);
    sh.log_line(&format!(
        "$ bash {} (FG={host}, OUT={})",
        script.display(),
        out.display()
    ));
    sh.spawn_job(cmd, "A/B")?;
    if let Ok(mut slot) = sh.last_out.lock() {
        *slot = Some(out.join("overlay.png"));
    }
    Ok(json!({"ok": true, "out": out.display().to_string()}))
}

fn api_fg(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let value: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let host = value
        .get("fg_host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:8080")
        .to_string();
    // "Already there" is not an error: the renderer only needs an httpd to talk
    // to. Two cases, both handled by using it — our own child (the launcher is
    // tracking it) and somebody else's FlightGear on that port, which is what a
    // launcher restart leaves behind.
    if sh.fg_running() {
        sh.log_line("FlightGear è già avviato da questo launcher: lo uso");
        return Ok(json!({
            "ok": true,
            "already": true,
            "note": "FlightGear è già avviato: lo uso (Stop per chiuderlo)",
        }));
    }
    if port_open(&host) {
        sh.log_line(&format!("FlightGear è già in ascolto su {host}: lo uso"));
        return Ok(json!({
            "ok": true,
            "already": true,
            "external": true,
            "note": format!("FlightGear è già in ascolto su {host}: uso quello"),
        }));
    }
    let script = sh.root.join("run_fgfs.sh");
    if !script.is_file() {
        bail!("run_fgfs.sh non trovato: {}", script.display());
    }
    let port = host.rsplit(':').next().unwrap_or("8080");
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .arg("--airport=LOWI")
        .arg("--runway=08")
        .arg(format!("--httpd={port}"))
        .arg("--timeofday=noon")
        .arg("--compositor=Compositor/HDR/hdr")
        .arg("--geometry=1400x900")
        .arg("--disable-splash-screen")
        .current_dir(&sh.root);
    if let Some(name) = value.get("aircraft").and_then(Value::as_str) {
        if let Some(aircraft) = sh.aircraft_named(name) {
            // FlightGear resolves the aircraft's own `Aircraft/<folder>/…` paths
            // (models, splash, `<load>`) against **fgdata**: an aircraft kept
            // outside `$FG_ROOT/Aircraft` must be reachable there under the
            // folder name its data uses — for the G91 that is `G91-R1B_HD` even
            // when the folder on disk is `G91-R1B_HD-backup`. Without the link
            // FG reads the set file, the first `<load>` into `Aircraft/…` fails
            // (`Cannot open file Aircraft/G91-R1B_HD/Nasal/fgcamera/…`) and it
            // shuts down a couple of seconds later, which looked like "avvia FG
            // non funziona".
            let folder = fg_aircraft_folder(&aircraft);
            if let Some(note) = link_into_fgdata(sh, &folder, &aircraft.dir) {
                sh.log_line(&note);
            }
            cmd.env("FG_AIRCRAFT", &aircraft.name);
            // No `FG_AIRCRAFT_DIR`: with it FG loads the set file but keeps
            // resolving `Aircraft/…` inside it against fgdata, i.e. into a
            // folder that does not exist.
        }
    }
    sh.log_line(&format!(
        "$ bash {} --airport=LOWI --runway=08 --httpd={port} ...",
        script.display()
    ));
    sh.spawn_fg(cmd)?;
    Ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// Ispettore delle proprietà (tab "Property")
// ---------------------------------------------------------------------------

/// Carica l'albero delle proprietà dell'aereo: default del `-set.xml` + script
/// Nasal (la stessa "regia" che usa `fgviewer` senza FG).
fn load_props(sh: &Shared, aircraft: &str) -> Result<PropsCache> {
    // The built-in UFO pointer has no aircraft files (C222): expose the few
    // properties its controls read, so the Property tab can override them.
    if aircraft == "UFO" {
        let mut entries = std::collections::BTreeMap::new();
        for (path, value) in [
            ("/engines/engine/speed-max-mps", "2000"),
            ("/controls/damping/throttle", "0.1"),
            ("/controls/damping/aileron", "0.65"),
            ("/controls/damping/elevator", "0.65"),
            ("/controls/damping/rudder", "0.05"),
            ("/controls/flight/aileron", "0"),
            ("/controls/flight/elevator", "0"),
            ("/controls/flight/rudder", "0"),
            ("/controls/engines/engine/throttle", "0"),
        ] {
            entries.insert(path.to_string(), ("FLOAT".to_string(), value.to_string()));
        }
        return Ok(PropsCache {
            aircraft: aircraft.to_string(),
            entries,
            overrides: Default::default(),
            original: Default::default(),
            ms: 0.0,
            scripts: 0,
            errors: 0,
        });
    }
    let ac = sh
        .aircraft_named(aircraft)
        .with_context(|| format!("aereo sconosciuto: {aircraft}"))?;
    let t0 = std::time::Instant::now();
    let mut tree = fg_props::Tree::new();
    let mut scripts = 0;
    let mut errors = 0;
    if let Some(set_file) = fg_assets::nasal_host::find_set_file(&ac.dir) {
        let search = vec![ac.dir.clone()];
        if let Some(mut rt) = fg_assets::nasal_host::NasalRuntime::with_set_file(&set_file, search)
        {
            rt.attach_navdata(sh.navdata());
            let (ran, errs) = rt.run_aircraft_scripts(&set_file);
            scripts = ran;
            errors = errs;
            tree = rt.tree_clone();
        }
    }
    let mut entries = std::collections::BTreeMap::new();
    for (path, v) in tree.flatten() {
        entries.insert(path, (v.type_name().to_string(), v.as_string().to_string()));
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    sh.log_line(&format!(
        "proprietà {aircraft}: {} nodi, {scripts} script, {errors} errori ({ms:.0} ms)",
        entries.len()
    ));
    Ok(PropsCache {
        aircraft: aircraft.to_string(),
        entries,
        overrides: Default::default(),
        original: Default::default(),
        ms,
        scripts,
        errors,
    })
}

/// Valore testuale → tipo del nodo (o dedotto) come `props.Node.setValue`.
fn coerce(text: &str, node_type: Option<&str>) -> fg_props::PropValue {
    use fg_props::PropValue;
    let t = text.trim();
    let v = if t.eq_ignore_ascii_case("true") {
        PropValue::Bool(true)
    } else if t.eq_ignore_ascii_case("false") {
        PropValue::Bool(false)
    } else if let Ok(f) = t.parse::<f64>() {
        if t.contains('.') || t.contains('e') || t.contains('E') {
            PropValue::Float(f)
        } else {
            PropValue::Int(f as i64)
        }
    } else {
        PropValue::String(std::rc::Rc::from(t))
    };
    match node_type {
        Some(ty) => v.coerce(ty),
        None => v,
    }
}

fn props_json(cache: &PropsCache) -> Value {
    let rows: Vec<Value> = cache
        .entries
        .iter()
        .map(|(path, (ty, value))| {
            json!({
                "path": path,
                "type": ty,
                "value": value,
                "override": cache.overrides.contains_key(path),
            })
        })
        .collect();
    json!({
        "ok": true,
        "aircraft": cache.aircraft,
        "count": rows.len(),
        "ms": cache.ms.round(),
        "scripts": cache.scripts,
        "errors": cache.errors,
        "overrides": cache.overrides,
        "props": rows,
    })
}

/// Valore di un parametro `chiave=valore` nella query string.
fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn api_props(sh: &Arc<Shared>, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    let need_load = guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true);
    if need_load {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    Ok(props_json(guard.as_ref().expect("cache")))
}

/// Il menù completo: quello di sistema (`gui/menubar.xml` + traduzioni) più
/// quello dell'aereo (`/sim/menubar`), come li unisce FG (C74).
/// The aircraft's own dialogs (`Dialogs/*.xml`), as data.
///
/// The order is the **menu description's order**, not alphabetical: the aircraft
/// declares its panels in a Nasal table (`dialogsMenu["Engine"] = [id, path, …]`)
/// and its menu dialog names them in `<button>`s that `setprop` a menu key. That
/// is the sequence FlightGear shows, so it is the sequence we list.
fn api_dialogs(sh: &Arc<Shared>, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    let ac = sh
        .aircraft_named(&aircraft)
        .with_context(|| format!("aereo sconosciuto: {aircraft}"))?;
    let folder = ac
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&ac.name)
        .to_string();
    let dir = ac.dir.join("Dialogs");
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        files = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")))
            .collect();
        files.sort();
    }
    let rel = |file: &std::path::Path| -> String {
        format!(
            "Aircraft/{folder}/Dialogs/{}",
            file.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
        )
    };

    // 1. key -> dialog path, from the aircraft's Nasal tables.
    let mut by_key: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Ok(entries) = std::fs::read_dir(ac.dir.join("Nasal")) {
        for file in entries.flatten().map(|e| e.path()) {
            if !file.is_file() {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&file) {
                collect_menu_table(&text, &mut by_key);
            }
        }
    }

    // 2. The dialog that names the others is the menu ("F1" dialog): it has the
    //    most `setprop(…,"key")` pairs. Its button order is the menu order.
    let mut best: Option<(Vec<(String, String)>, usize)> = None;
    let mut per_file: std::collections::HashMap<String, Vec<(String, String)>> =
        std::collections::HashMap::new();
    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let pairs = button_menu_keys(&text);
        let distinct = pairs
            .iter()
            .map(|(_, k)| k)
            .collect::<std::collections::HashSet<_>>()
            .len();
        per_file.insert(rel(file), pairs.clone());
        if best.as_ref().is_none_or(|(_, n)| distinct > *n) {
            best = Some((pairs, distinct));
        }
    }
    let mut out: Vec<Value> = Vec::new();
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some((pairs, distinct)) = best {
        if distinct > 1 {
            for (label, key) in pairs {
                let Some(path) = by_key.get(&key) else {
                    continue;
                };
                // The table may point at a dialog we listed by a different name.
                let path = if files.iter().any(|f| rel(f) == *path) {
                    path.clone()
                } else {
                    continue;
                };
                if !used.insert(path.clone()) {
                    continue;
                }
                out.push(json!({ "label": label, "path": path }));
            }
        }
    }
    // 3. Everything the menu does not name, in file order.
    for file in &files {
        let r = rel(file);
        if used.contains(&r) {
            continue;
        }
        // The dialog that names the others *is* the menu: label it as such
        // instead of reusing its first entry.
        let is_menu = per_file
            .get(&r)
            .map(|pairs| {
                pairs
                    .iter()
                    .map(|(_, k)| k)
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    > 1
            })
            .unwrap_or(false);
        let label = if is_menu {
            None
        } else {
            per_file
                .get(&r)
                .and_then(|pairs| pairs.first().map(|(l, _)| l.clone()))
                .filter(|l| !l.is_empty())
        }
        .or_else(|| {
            file.file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.trim_start_matches("G91-").to_string())
        })
        .unwrap_or_default();
        out.push(json!({ "label": label, "path": r }));
    }
    Ok(json!({ "aircraft": aircraft, "dialogs": out }))
}

fn folder_name(aircraft_dir: &std::path::Path) -> String {
    aircraft_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("aircraft")
        .to_string()
}

/// `dialogsMenu["Engine"] = ["sim/…/dialog", "Aircraft/…/G91-Engine.xml", nil];`
fn collect_menu_table(text: &str, out: &mut std::collections::HashMap<String, String>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while let Some(open) = text[i..].find('[') {
        let start = i + open;
        // `["key"]` right after the bracket, then `=` and `[ … "path.xml" … ]`
        let rest = &text[start..];
        if let Some(quote) = rest.find('"') {
            let key_start = start + quote + 1;
            if let Some(key_end) = text[key_start..].find('"') {
                let key = &text[key_start..key_start + key_end];
                let after = &text[key_start + key_end..];
                if let Some(eq) = after.find("[").filter(|_| after.contains('=')) {
                    let body = &after[eq..];
                    if let Some(end) = body.find(']') {
                        let body = &body[..end];
                        if let Some(p) = body.find(".xml") {
                            let quote_start = body[..p].rfind('"').map(|q| q + 1).unwrap_or(0);
                            let path = body[quote_start..p + 4].trim().to_string();
                            if !key.is_empty() && path.to_ascii_lowercase().contains("/dialogs/") {
                                out.insert(key.to_string(), path);
                            }
                        }
                    }
                }
            }
        }
        i = start + 1;
        if i >= bytes.len() {
            break;
        }
    }
}

/// `(label, menu key)` of every `<button>` that does `setprop(<prop>,"key")`.
fn button_menu_keys(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for block in text.split("<button>").skip(1) {
        let block = block.split("</button>").next().unwrap_or(block);
        // PUI menus label buttons with `<legend>`; dialogs sometimes `<label>`.
        let label = ["legend", "label"]
            .iter()
            .find_map(|tag| {
                let open = format!("<{tag}>");
                let close = format!("</{tag}>");
                let i = block.find(&open)?;
                let rest = &block[i + open.len()..];
                rest.find(&close).map(|j| rest[..j].trim().to_string())
            })
            .unwrap_or_default();
        // The menu key: the **second** argument of a `setprop("prop","key")`.
        let key = block.find("setprop(").and_then(|i| {
            let rest = &block[i + 8..];
            let second = rest.split(',').nth(1)?;
            let start = second.find('"')? + 1;
            let end = second[start..].find('"')?;
            Some(second[start..start + end].to_string())
        });
        if let Some(key) = key {
            if !key.is_empty() && key != "nil" {
                out.push((label, key));
            }
        }
    }
    out
}

fn api_menu(sh: &Arc<Shared>, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let (bar, system_menus) = build_menu(sh, cache);
    let tree = aircraft_tree(cache);
    // Which panel each entry opens (from the aircraft's own data).
    let dir = sh
        .aircraft_named(&aircraft)
        .map(|a| a.dir)
        .unwrap_or_default();
    let panels = PanelIndex::build(&dir);
    Ok(menu_json(&bar, &tree, system_menus, &panels))
}

/// The whole bar plus how many of its menus came from the system file (the rest
/// are the aircraft's own, which the page puts on top).
fn build_menu(sh: &Shared, cache: &PropsCache) -> (fg_assets::menu::MenuBar, usize) {
    let mut bar = fg_assets::menu::MenuBar::default();
    let menubar = sh.fgdata.join("gui/menubar.xml");
    if let Ok(xml) = std::fs::read_to_string(&menubar) {
        let translations = ["it", "en_US", "default"].iter().find_map(|lang| {
            std::fs::read_to_string(sh.fgdata.join(format!("Translations/{lang}/menu.xml"))).ok()
        });
        bar = fg_assets::menu::MenuBar::from_system_xml(&xml, translations.as_deref());
    }
    let system_menus = bar.menus.len();
    bar.extend(fg_assets::menu::MenuBar::from_aircraft_tree(
        &aircraft_tree(cache),
    ));
    (bar, system_menus)
}

/// Albero dell'aereo ricostruito dal runtime (o dai valori in cache).
fn aircraft_tree(cache: &PropsCache) -> fg_props::Tree {
    let mut tree = fg_props::Tree::new();
    // Same convention as the viewer: JSBSim's properties are at the root and
    // also reachable as `/fdm/jsbsim/…` (see `fgviewer`).
    tree.set_alias("/fdm/jsbsim", "/");
    for (path, (_, value)) in &cache.entries {
        // menù dell'aereo e viste (`/sim/view[n]`): le due parti che la UI usa
        if path.starts_with("/sim/menubar") || path.starts_with("/sim/view") {
            tree.set(path, coerce(value, None));
        }
    }
    tree
}

/// Which panel a menu entry opens, when the aircraft says so.
///
/// The entry's binding either writes a menu key (`property-assign` +
/// `<value>Engine</value>`) or runs `setprop("…/menuActive","Engine")` in Nasal;
/// the Nasal table `dialogsMenu["Engine"] = [id, path, …]` then gives the XML.
/// An entry that writes the *command* property (`…/menu/command`) opens the
/// **menu dialog** itself - the one that names all the others.
struct PanelIndex {
    by_key: std::collections::HashMap<String, String>,
    menu_dialog: Option<String>,
    /// Property whose value is a menu key (`…/menu/menuActive`).
    key_property: Option<String>,
    /// Property whose value is the menu command (`…/menu/command`).
    command_property: Option<String>,
}

impl PanelIndex {
    fn build(aircraft_dir: &std::path::Path) -> Self {
        let mut by_key = std::collections::HashMap::new();
        if let Ok(entries) = std::fs::read_dir(aircraft_dir.join("Nasal")) {
            for file in entries.flatten().map(|e| e.path()) {
                if let Ok(text) = std::fs::read_to_string(&file) {
                    collect_menu_table(&text, &mut by_key);
                }
            }
        }
        // The **menu dialog** is the one that names the others: the file with the
        // most distinct menu keys (the G91's `G91-F1Menu.xml`).
        let mut menu_dialog: Option<String> = None;
        let mut best = 1usize;
        let mut key_property: Option<String> = None;
        let mut command_property: Option<String> = None;
        if let Ok(entries) = std::fs::read_dir(aircraft_dir.join("Dialogs")) {
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            files.sort();
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let pairs = button_menu_keys(&text);
                let distinct = pairs
                    .iter()
                    .map(|(_, k)| k)
                    .collect::<std::collections::HashSet<_>>()
                    .len();
                if distinct > best {
                    best = distinct;
                    // `Aircraft/<folder>/Dialogs/<file>`
                    menu_dialog = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| format!("Aircraft/{}/Dialogs/{n}", folder_name(aircraft_dir)));
                }
                for block in text.split("setprop(").skip(1) {
                    let Some(first) = block.split(',').next() else {
                        continue;
                    };
                    if let Some(start) = first.find('"') {
                        let rest = &first[start + 1..];
                        if let Some(end) = rest.find('"') {
                            let prop = rest[..end].to_string();
                            if prop.contains("command") {
                                command_property = Some(prop);
                            } else if prop.contains("menu") {
                                key_property = Some(prop);
                            }
                        }
                    }
                }
            }
        }
        Self {
            by_key,
            menu_dialog,
            key_property,
            command_property,
        }
    }

    /// The panel an entry opens, if the data says so.
    fn panel_for(&self, item: &fg_assets::menu::MenuItem) -> Option<String> {
        for binding in &item.bindings {
            // property-assign: `<property>…/menuActive</property><value>Engine</value>`
            if let Some(value) = binding.arg("value") {
                if let Some(path) = self.by_key.get(value.trim()) {
                    return Some(path.clone());
                }
            }
            // nasal: setprop("…/menuActive","Engine")
            if let Some(script) = binding.arg("script") {
                for chunk in script.split("setprop(").skip(1) {
                    if let Some(end) = chunk.find(')') {
                        let call = &chunk[..end];
                        let args: Vec<&str> = call.split(',').collect();
                        if args.len() >= 2 {
                            let key = args[1]
                                .trim()
                                .trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
                            if let Some(path) = self.by_key.get(key) {
                                return Some(path.clone());
                            }
                            // Writing the *command* property opens the menu dialog.
                            if args[0].contains("command") && key == "1" {
                                if let Some(prop) = &self.key_property {
                                    let _ = prop;
                                }
                                return self.menu_dialog.clone();
                            }
                        }
                    }
                }
            }
            // A property "menu/command" write of 1 opens the menu dialog.
            if let Some(property) = binding.arg("property") {
                if property.contains("command")
                    && binding
                        .arg("value")
                        .map(|v| v.trim() == "1")
                        .unwrap_or(false)
                {
                    return self.menu_dialog.clone();
                }
            }
        }
        let _ = (&self.command_property, &self.key_property);
        None
    }
}

fn menu_json(
    bar: &fg_assets::menu::MenuBar,
    tree: &fg_props::Tree,
    system_menus: usize,
    panels: &PanelIndex,
) -> Value {
    // FG menus are data with **predicates**: `<enabled>`, `<checked>` and
    // `<visible>` may hold a `<property>`/`<equals>`/… block, evaluated while the
    // menu is shown (the same language as the animation conditions). They are
    // re-evaluated on every request, so the menu moves with the aircraft state.
    let rule = |cond: &Option<fg_assets::anim::Cond>, literal: bool| -> bool {
        cond.as_ref()
            .map(|c| fg_assets::anim::eval(c, tree))
            .unwrap_or(literal)
    };
    fn items_json(
        items: &[fg_assets::menu::MenuItem],
        rule: &dyn Fn(&Option<fg_assets::anim::Cond>, bool) -> bool,
        panels: &PanelIndex,
    ) -> Value {
        Value::Array(
            items
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "label": item.label,
                        "key": item.key,
                        "enabled": rule(&item.enabled_cond, item.enabled),
                        "checked": item.checked_cond.as_ref().map(|c| rule(&Some(c.clone()), false)),
                        // The panel this entry opens (None = it opens nothing).
                        "panel": panels.panel_for(item),
                        "visible": item
                            .visible_cond
                            .as_ref()
                            .is_none_or(|c| rule(&Some(c.clone()), true)),
                        "bindings": item.bindings.iter().map(|b| json!({
                            "command": b.command,
                            "args": b.args,
                        })).collect::<Vec<_>>(),
                        "menu": item.submenu.as_ref().map(|m| json!({
                            "label": m.label,
                            "items": items_json(&m.items, rule, panels),
                        })),
                    })
                })
                .collect(),
        )
    }
    json!({
        "menus": bar.menus.iter().enumerate().map(|(index, m)| json!({
            "name": m.name,
            "label": m.label,
            "enabled": m.enabled,
            // Appended after the system bar = the aircraft's own menu(s).
            "aircraft": index >= system_menus,
            "items": items_json(&m.items, &rule, panels),
        })).collect::<Vec<_>>(),
    })
}

/// Esegue le binding di una voce di menù **sul runtime dell'aereo**: le voci
/// dell'G91 scrivono `sim/G91/menu/command`, che è quello che i suoi script
/// ascoltano (nessuna scorciatoia, C74).
fn api_menu_invoke(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).context("JSON della richiesta")?;
    let aircraft = v
        .get("aircraft")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .context("id mancante")?
        .to_string();
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let (bar, _) = build_menu(sh, cache);
    let Some(item) = bar.item(&id) else {
        return Err(anyhow::anyhow!("voce di menù sconosciuta: {id}"));
    };
    let label = item.label.clone();
    let bindings = item.bindings.clone();
    let mut outcomes = Vec::new();
    // Il runtime Nasal non è `Send`: si costruisce qui, nel thread della
    // richiesta, e si riparte dagli override già accumulati (C74).
    let mut tree = aircraft_tree(cache);
    let mut runtime = sh.aircraft_named(&aircraft).and_then(|ac| {
        let set_file = fg_assets::nasal_host::find_set_file(&ac.dir)?;
        let search = vec![ac.dir.clone()];
        let mut rt = fg_assets::nasal_host::NasalRuntime::with_set_file(&set_file, search)?;
        rt.attach_navdata(sh.navdata());
        rt.run_aircraft_scripts(&set_file);
        Some(rt)
    });
    for (path, value) in &cache.overrides {
        tree.set(path, coerce(value, None));
    }
    // Il runtime lavora su un albero suo: gli si passa lo stato accumulato
    // (i `PropValue` sono due tipi diversi, la conversione è quella del ponte).
    if let Some(rt) = runtime.as_mut() {
        for (path, value) in tree.flatten() {
            rt.prop_map()
                .insert(path, fg_assets::prop_bridge::to_map_value(&value));
        }
    }
    for binding in &bindings {
        // Con un runtime il comando va eseguito **dentro Nasal**: un
        // `property-assign` scritto sull'albero locale non sveglia i
        // `setlistener` dell'aereo, e il G91 apre i suoi menù proprio da lì
        // (`sim/G91/menu/command` → listener → timer → `gui.Dialog.new`).
        let outcome = match runtime.as_mut() {
            Some(rt) => fg_assets::commands::execute_with_runtime(binding, rt),
            None => fg_assets::commands::execute(binding, &mut tree, None),
        };
        outcomes.push(format!("{:?}", outcome));
    }
    // Le proprietà toccate dai comandi restano nel runtime: si riportano in cache
    // così la pagina (e il renderer, via --props-file) le vedono.
    for (path, value) in tree.flatten() {
        cache.entries.insert(
            path.clone(),
            (value.type_name().to_string(), value.as_string().to_string()),
        );
    }
    // La regia dell'aereo passa dai suoi timer (il G91 apre i dialoghi 0,5 s
    // dopo la voce di menù): qui si fa avanzare il tempo virtuale come farebbe
    // il loop di FG, altrimenti il dialogo non arriverebbe mai (C74).
    if let Some(rt) = runtime.as_mut() {
        // 1,5 s di tempo virtuale: la regia usa timer a 0,5 s in cascata
        // (listener → timer → apertura dialogo), in FG li scandisce il loop.
        for _ in 0..15 {
            rt.pump(0.1);
        }
    }
    let dialogs = runtime
        .as_mut()
        .map(|rt| rt.take_pending_dialogs())
        .unwrap_or_default();
    if let Some(rt) = runtime.as_mut() {
        tree = rt.tree_clone();
    }
    for (p, value) in tree.flatten() {
        cache.entries.insert(
            p.clone(),
            (value.type_name().to_string(), value.as_string().to_string()),
        );
        if cache.overrides.contains_key(&p) {
            cache.overrides.insert(p, value.as_string().to_string());
        }
    }
    sh.log_line(&format!("menù: {label} → {}", outcomes.join(", ")));
    Ok(json!({
        "ok": true,
        "label": label,
        "outcomes": outcomes,
        // Dialoghi che l'aereo ha chiesto di aprire: la UI li rende con
        // /api/dialog?path=… (C74).
        "dialogs": dialogs,
        // Diagnostica della regia dell'aereo (catena menù → timer → dialogo)
        "state": {
            "menuActive": cache.entries.get("/sim/G91/menu/menuActive").map(|(_, v)| v),
            "command": cache.entries.get("/sim/G91/menu/command").map(|(_, v)| v),
        },
        // Errori Nasal della regia: senza questo si vede solo "non è successo nulla"
        "errors": runtime
            .as_ref()
            .map(|rt| rt.errors.iter().rev().take(3).cloned().collect::<Vec<_>>())
            .unwrap_or_default(),
        "overrides": cache.overrides.len(),
    }))
}

/// Risolve un percorso FG (`Aircraft/<nome>/Dialogs/x.xml`) nella cartella
/// dell'aereo, e ritorna anche il percorso reale.
fn resolve_aircraft_file(dir: &std::path::Path, fg_path: &str) -> Option<std::path::PathBuf> {
    let normalized = fg_path.replace('\\', "/");
    let tail = normalized
        .strip_prefix("Aircraft/")
        .and_then(|rest| rest.split_once('/').map(|(_, tail)| tail.to_string()))
        .unwrap_or_else(|| normalized.trim_start_matches('/').to_string());
    let candidate = dir.join(tail);
    candidate.is_file().then_some(candidate)
}

/// Un dialogo dell'aereo (o di sistema) in JSON, con i valori correnti delle
/// proprietà `<live>`.
fn api_dialog(sh: &Arc<Shared>, query: &str) -> Result<Value> {
    let aircraft = query_param(query, "aircraft").unwrap_or_default();
    let path = query_param(query, "path").context("path mancante")?;
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let ac = sh
        .aircraft_named(&aircraft)
        .with_context(|| format!("aereo sconosciuto: {aircraft}"))?;
    let file = resolve_aircraft_file(&ac.dir, &path)
        .or_else(|| {
            let p = std::path::Path::new(&path);
            p.is_file().then(|| p.to_path_buf())
        })
        .with_context(|| format!("dialogo non trovato: {path}"))?;
    let xml = std::fs::read_to_string(&file)?;
    let tree = aircraft_tree(cache);
    let dialog = fg_assets::dialog::Dialog::parse(&xml, Some(&tree));
    Ok(json!({
        "path": file.display().to_string(),
        "name": dialog.name,
        "title": dialog.title,
        "layout": dialog.layout,
        "width": dialog.width,
        "modal": dialog.modal,
        "widgets": widgets_json(&dialog.children),
    }))
}

fn widgets_json(widgets: &[fg_assets::dialog::Widget]) -> Value {
    Value::Array(
        widgets
            .iter()
            .map(|w| {
                json!({
                    "id": w.id,
                    "kind": w.kind,
                    "label": w.label,
                    "property": w.property,
                    "value": w.value,
                    "live": w.live,
                    "format": w.format,
                    "min": w.min,
                    "max": w.max,
                    "step": w.step,
                    "key": w.key,
                    "row": w.row,
                    "col": w.col,
                    "layout": w.layout,
                    "pref_width": w.pref_width,
                    "halign": w.halign,
                    "options": w.options,
                    "bindings": w.bindings.iter().map(|b| json!({
                        "command": b.command,
                        "args": b.args,
                    })).collect::<Vec<_>>(),
                    "widgets": widgets_json(&w.children),
                })
            })
            .collect(),
    )
}

/// Esegue le binding di un widget di dialogo (un bottone, una checkbox) sul
/// runtime dell'aereo: è così che parte il motore dal dialogo del G91 (C74).
fn api_dialog_invoke(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).context("JSON della richiesta")?;
    let aircraft = v
        .get("aircraft")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .context("path mancante")?
        .to_string();
    let widget_id = v
        .get("widget")
        .and_then(Value::as_str)
        .context("widget mancante")?
        .to_string();
    // Riusa la stessa strada del menù: parse + runtime + comandi.
    let invoke = json!({"aircraft": aircraft, "id": widget_id.clone(), "path": path});
    let _ = invoke;
    api_dialog_action(sh, &aircraft, &path, &widget_id)
}

fn api_dialog_action(
    sh: &Arc<Shared>,
    aircraft: &str,
    path: &str,
    widget_id: &str,
) -> Result<Value> {
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let ac = sh
        .aircraft_named(aircraft)
        .with_context(|| format!("aereo sconosciuto: {aircraft}"))?;
    let file = resolve_aircraft_file(&ac.dir, path).with_context(|| format!("dialogo: {path}"))?;
    let xml = std::fs::read_to_string(&file)?;
    let mut tree = aircraft_tree(cache);
    for (p, value) in &cache.overrides {
        tree.set(p, coerce(value, None));
    }
    let dialog = fg_assets::dialog::Dialog::parse(&xml, Some(&tree));
    let Some(widget) = dialog.widget(widget_id) else {
        return Err(anyhow::anyhow!("widget sconosciuto: {widget_id}"));
    };
    let bindings = widget.bindings.clone();
    let label = widget.label.clone();

    let set_file = fg_assets::nasal_host::find_set_file(&ac.dir);
    let mut runtime = set_file.as_ref().and_then(|set_file| {
        let mut rt =
            fg_assets::nasal_host::NasalRuntime::with_set_file(set_file, vec![ac.dir.clone()])?;
        rt.attach_navdata(sh.navdata());
        rt.run_aircraft_scripts(set_file);
        Some(rt)
    });
    if let Some(rt) = runtime.as_mut() {
        for (p, value) in tree.flatten() {
            rt.prop_map()
                .insert(p, fg_assets::prop_bridge::to_map_value(&value));
        }
    }
    let mut outcomes = Vec::new();
    for binding in &bindings {
        let outcome = match runtime.as_mut() {
            Some(rt) => fg_assets::commands::execute_with_runtime(binding, rt),
            None => fg_assets::commands::execute(binding, &mut tree, None),
        };
        outcomes.push(format!("{outcome:?}"));
    }
    if let Some(rt) = runtime.as_mut() {
        tree = rt.tree_clone();
    }
    for (p, value) in tree.flatten() {
        cache.entries.insert(
            p.clone(),
            (value.type_name().to_string(), value.as_string().to_string()),
        );
        if cache.overrides.contains_key(&p) {
            cache.overrides.insert(p, value.as_string().to_string());
        }
    }
    if let Some(rt) = runtime.as_mut() {
        // 1,5 s di tempo virtuale: la regia dell'aereo apre i pannelli con un
        // timer da 0,5 s in cascata (`menu.nas`: menuActive → command → delayTimer
        // → `gui.Dialog.new`), e in FG li scandisce il loop.
        for _ in 0..15 {
            rt.pump(0.1);
        }
    }
    let dialogs = runtime
        .as_mut()
        .map(|rt| rt.take_pending_dialogs())
        .unwrap_or_default();
    // Replay the same bindings on the live viewer (its tree is the one the
    // aircraft is flying). A `nasal` binding is a whole script, so it goes
    // hex-encoded (`eval <hex>`, C164); the line protocol would cut it at the
    // first space.
    let hex_encode = |text: &str| -> String { text.bytes().map(|b| format!("{b:02x}")).collect() };
    let mut live = Vec::new();
    for binding in &bindings {
        // A `nasal` binding is a whole script: the line protocol would cut it at
        // the first space, so it travels hex-encoded (`eval <hex>`, C164).
        let line = match (binding.command.as_str(), binding.arg("script")) {
            ("nasal", Some(script)) => format!("eval {}", hex_encode(script)),
            _ => {
                let mut line = format!("run {}", binding.command);
                for (k, v) in &binding.args {
                    line.push_str(&format!(" {k}={v}"));
                }
                line
            }
        };
        if let Some(answer) = viewer_api(&line) {
            live.push(answer);
        }
    }
    sh.log_line(&format!("dialogo: {label} → {}", outcomes.join(", ")));
    Ok(json!({
        "ok": true,
        "label": label,
        "outcomes": outcomes,
        "dialogs": dialogs,
        "live": live,
        "overrides": cache.overrides.len(),
    }))
}

fn api_prop_set(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).context("JSON della richiesta")?;
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .context("path mancante")?
        .trim()
        .to_string();
    let text = match v.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let aircraft = v
        .get("aircraft")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    let ty = cache.entries.get(&path).map(|(t, _)| t.clone());
    let value = coerce(&text, ty.as_deref());
    let text_value = value.as_string().to_string();
    // valore originale (solo la prima volta: serve per annullare)
    let original = cache.entries.get(&path).map(|(_, v)| v.clone());
    cache.original.entry(path.clone()).or_insert(original);
    cache.entries.insert(
        path.clone(),
        (value.type_name().to_string(), text_value.clone()),
    );
    cache.overrides.insert(path.clone(), text_value.clone());
    // The **live** viewer, when it is running: the panels must change the
    // simulation, not a copy (C117).
    let live = viewer_api(&format!("set {path} {}", text_value.trim()));
    let live_ok = live.as_deref() == Some("ok");
    Ok(json!({
        "ok": true,
        "path": path,
        "type": value.type_name(),
        "value": text_value,
        "live": live_ok,
        "liveAnswer": live,
        "overrides": cache.overrides.len(),
    }))
}

fn api_prop_clear(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let v: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let aircraft = v
        .get("aircraft")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let path = v.get("path").and_then(Value::as_str).map(str::to_string);
    let all = v.get("all").and_then(Value::as_bool).unwrap_or(false);
    let mut guard = sh.props.lock().map_err(|_| anyhow::anyhow!("lock"))?;
    if guard
        .as_ref()
        .map(|c| c.aircraft != aircraft)
        .unwrap_or(true)
    {
        *guard = Some(load_props(sh, &aircraft)?);
    }
    let cache = guard.as_mut().expect("cache");
    if all || path.is_none() {
        // ricarica pulita: gli script Nasal rigenerano i valori
        let fresh = load_props(sh, &aircraft)?;
        *cache = fresh;
    } else if let Some(path) = path {
        cache.overrides.remove(&path);
        match cache.original.remove(&path) {
            Some(Some(v)) => {
                let ty = cache
                    .entries
                    .get(&path)
                    .map(|(t, _)| t.clone())
                    .unwrap_or_else(|| "STRING".into());
                cache.entries.insert(path, (ty, v));
            }
            Some(None) | None => {
                cache.entries.remove(&path);
            }
        }
    }
    Ok(props_json(cache))
}

fn api_build(sh: &Arc<Shared>) -> Result<Value> {
    if sh.job_running() {
        bail!("un lavoro è già in corso: {}", sh.job_name());
    }
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release"]).current_dir(&sh.renderer);
    let path = format!(
        "{}/.cargo/bin:{}",
        home().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    cmd.env("PATH", path);
    sh.log_line(&format!(
        "$ cargo build --release ({})",
        sh.renderer.display()
    ));
    sh.spawn_job(cmd, "build")?;
    Ok(json!({"ok": true}))
}

/// `POST /api/aircraft` — scan a folder (`{"root": "/path"}`) or rescan the
/// current one (`{}`) and answer with the new state.
///
/// The page is the place where the folder is chosen: which machine this runs on,
/// and where the aircraft sit, is not something the arguments can know (on a
/// fresh checkout the repo symlink may point at a `$HOME` that does not exist).
fn api_aircraft(sh: &Arc<Shared>, body: &[u8]) -> Result<Value> {
    let value: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let chosen = value
        .get("root")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(expand_tilde);
    let root = chosen.clone().unwrap_or_else(|| sh.aircraft_root());
    sh.scan_aircraft(root.clone())?;
    if chosen.is_some() {
        save_aircraft_root(&root);
    }
    Ok(state_json(sh))
}

fn api_stop(sh: &Arc<Shared>, query: &str) -> Value {
    let what = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("what="))
        .unwrap_or("all");
    let mut stopped = 0usize;
    if matches!(what, "job" | "all") {
        // The tracked child is taken out of its slot first, so the accounting of
        // its end (log on file, exit status) still happens below.
        let tracked = sh.job.lock().ok().and_then(|mut slot| slot.take());
        let tracked_pid = tracked.as_ref().map(std::process::Child::id);
        // Also the instances the launcher did not start itself (a window opened
        // by hand, a leftover of a previous session); `stop_instances` kills their
        // **children** too, which is how the JSBSim of that render goes away.
        let instances = viewer_instances(&sh.fgviewer);
        if !instances.is_empty() {
            stopped += stop_instances(sh, &instances);
        }
        if let Some(mut child) = tracked {
            // Ending on purpose is not a failure (see `job_finished`); the flag
            // is raised only here, so a Stop with nothing running cannot make the
            // *next* job look stopped.
            sh.stop_requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let status = child.wait();
            if !instances.iter().any(|i| Some(i.pid) == tracked_pid) {
                stopped += 1;
            }
            sh.log_line("lavoro fermato");
            sh.job_finished(status);
        }
    }
    if matches!(what, "fg" | "all") {
        if let Ok(mut slot) = sh.fg.lock() {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
                sh.log_line("FlightGear fermato");
            }
        }
    }
    json!({"ok": true, "stopped": stopped})
}

// ---------------------------------------------------------------------------
// HTTP minimale (una richiesta per connessione)
// ---------------------------------------------------------------------------

struct Req {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
}

fn handle(mut stream: TcpStream, sh: Arc<Shared>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let response = match read_request(&mut stream) {
        Ok(Some(req)) if req.method == "GET" && req.path == "/api/events" => {
            events::stream(stream, &sh);
            return;
        }
        Ok(Some(req)) => route(&sh, &req),
        Ok(None) => (400, "text/plain", b"richiesta vuota".to_vec()),
        Err(e) => (400, "text/plain", format!("{e:#}").into_bytes()),
    };
    let _ = respond(&mut stream, response.0, response.1, &response.2);
}

fn read_request(stream: &mut TcpStream) -> Result<Option<Req>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while find_headers_end(&buf).is_none() {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 64 * 1024 {
            bail!("header troppo grandi");
        }
    }
    let Some(end) = find_headers_end(&buf) else {
        return Ok(None);
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let target = request_line.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut content_length = 0usize;
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Ok(Some(Req {
        method,
        path,
        query,
        body,
    }))
}

fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn route(sh: &Arc<Shared>, req: &Req) -> (u16, &'static str, Vec<u8>) {
    let json = |value: Value| (200u16, "application/json", value.to_string().into_bytes());
    let error = |e: String| {
        (
            400u16,
            "application/json",
            json!({"error": e}).to_string().into_bytes(),
        )
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            (200, "text/html; charset=utf-8", INDEX.as_bytes().to_vec())
        }
        ("GET", "/favicon.ico") => (204, "image/x-icon", Vec::new()),
        ("GET", "/api/state") => json(state_json(sh)),
        ("GET", "/api/log") => (
            200,
            "text/plain; charset=utf-8",
            sh.log
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default()
                .into_bytes(),
        ),
        ("GET", "/api/image") => image(sh, &req.query),
        ("GET", "/api/lights") => json(lights::api_lights()),
        ("GET", "/api/airport") => json(airport::api_get()),
        ("POST", "/api/airport") => match airport::api_set(&req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/airport/model") => match airport::api_model_upload(&req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/gauge-uv") => json(api_misc::api_gauge_uv(sh)),
        ("GET", "/api/devices") => json(control::api_devices()),
        ("POST", "/api/control") => match control::api_control(&req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/run") => match api_run(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/ab") => match api_ab(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/fg") => match api_fg(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/build") => match api_build(sh) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/prepare") => match api_prepare(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/metar") => match weather::api_metar(&req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/memory") => match api_memory(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/aircraft") => match api_aircraft(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => error(format!("{e:#}")),
        },
        ("POST", "/api/stop") => json(api_stop(sh, &req.query)),
        ("GET", "/api/props") => match api_props(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/views") => match views::api_views(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/views") => match views::api_views_set(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/menu") => match api_menu(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/menu/invoke") => match api_menu_invoke(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/route") => match api_route(sh) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/route") => match api_route_post(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/live") => match api_live(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/dialogs") => match api_dialogs(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("GET", "/api/dialog") => match api_dialog(sh, &req.query) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/dialog/invoke") => match api_dialog_invoke(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/prop") => match api_prop_set(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        ("POST", "/api/prop/clear") => match api_prop_clear(sh, &req.body) {
            Ok(v) => json(v),
            Err(e) => json(json!({"error": format!("{e:#}")})),
        },
        _ => (404, "text/plain", b"non trovato".to_vec()),
    }
}

fn image(sh: &Shared, query: &str) -> (u16, &'static str, Vec<u8>) {
    let Some(raw) = query.split('&').find_map(|kv| kv.strip_prefix("path=")) else {
        return (400, "text/plain", b"path mancante".to_vec());
    };
    let Ok(canon) = PathBuf::from(url_decode(raw)).canonicalize() else {
        return (404, "text/plain", b"file non trovato".to_vec());
    };
    let mut allowed = vec![
        PathBuf::from("/tmp"),
        sh.renderer.join("assets"),
        sh.root.join("test/out"),
    ];
    // Splash images live inside the aircraft folders: those are data we were
    // told to read, so the page may show them.
    if let Ok(catalog) = sh.aircraft.lock() {
        allowed.extend(catalog.catalog.aircraft.iter().map(|m| m.folder.clone()));
    }
    let permitted = allowed.iter().any(|dir| {
        dir.canonicalize()
            .map(|d| canon.starts_with(d))
            .unwrap_or(false)
    });
    if !permitted {
        return (403, "text/plain", b"percorso non consentito".to_vec());
    }
    let ctype = match canon.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => "application/octet-stream",
    };
    match std::fs::read(&canon) {
        Ok(bytes) => (200, ctype, bytes),
        Err(_) => (404, "text/plain", b"file non leggibile".to_vec()),
    }
}

fn respond(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

// ---------------------------------------------------------------------------
// Utilità
// ---------------------------------------------------------------------------

fn append_log(log: &Arc<Mutex<String>>, line: &str) {
    let Ok(mut text) = log.lock() else {
        return;
    };
    text.push_str(line);
    text.push('\n');
    while text.len() > MAX_LOG {
        match text.find('\n') {
            Some(pos) => {
                text.drain(..=pos);
            }
            None => {
                text.clear();
                break;
            }
        }
    }
}

fn pump<R: Read + Send + 'static>(reader: R, log: Arc<Mutex<String>>) {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            match line {
                Ok(line) => append_log(&log, &line),
                Err(_) => break,
            }
        }
    });
}

/// A live `fgviewer` of this install: its pid and a one-line description.
struct Instance {
    pid: u32,
    what: String,
}

/// The viewer processes running now, found by **executable**: a window started
/// from a shell (or a leftover of a previous launcher session) holds the control
/// socket too, so tracking only our own child is not enough (C123).
fn viewer_instances(binary: &Path) -> Vec<Instance> {
    let want = std::fs::canonicalize(binary).unwrap_or_else(|_| binary.to_path_buf());
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        if exe_path(pid).as_deref() != Some(want.as_path()) {
            continue;
        }
        out.push(Instance {
            pid,
            what: describe_pid(pid),
        });
    }
    out.sort_by_key(|i| i.pid);
    out
}

/// The executable of `pid`. A **rebuilt** binary leaves ` (deleted)` on the
/// `/proc/<pid>/exe` target: without stripping it, an instance started before a
/// `cargo build` looks like "someone else's process" (C124).
fn exe_path(pid: u32) -> Option<PathBuf> {
    let link = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let text = link.to_string_lossy();
    let cleaned = text.strip_suffix(" (deleted)").unwrap_or(&text);
    Some(PathBuf::from(cleaned))
}

/// `G91-R1B (finestra)` / `G91-R1B (PNG)`: what the confirmation dialog shows.
fn describe_pid(pid: u32) -> String {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return String::new();
    };
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    let (mut model, mut window) = (String::new(), false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--aircraft" => model = it.next().cloned().unwrap_or_default(),
            "--ufo" => model = "UFO".to_string(),
            "--window" => window = true,
            _ => {}
        }
    }
    let name = Path::new(&model)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .trim_end_matches("-JSBSim")
        .to_string();
    format!("{name} ({})", if window { "finestra" } else { "PNG" })
}

/// Direct children of `pid`: the viewer starts JSBSim itself, and killing the
/// viewer alone leaves a physics process spinning at 256 Hz.
fn children_of(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in dir.flatten() {
        let Some(child) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{child}/stat")) else {
            continue;
        };
        // `pid (comm) state ppid …`: the command name can contain spaces and
        // parentheses, so take the fields *after* the last ')'.
        let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r) else {
            continue;
        };
        if rest.split_whitespace().nth(1).and_then(|s| s.parse().ok()) == Some(pid) {
            out.push(child);
        }
    }
    out
}

/// Still there? A **zombie** is dead but keeps its `/proc` entry until the
/// parent reaps it: without this a clean `TERM` looked like "it did not answer".
fn alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    !matches!(rest.split_whitespace().next(), Some("Z"))
}

fn signal(pid: u32, sig: &str) {
    let _ = Command::new("kill")
        .arg(format!("-{sig}"))
        .arg(pid.to_string())
        .status();
}

/// Stops every instance: children first (JSBSim), then the viewer, `TERM` then
/// `KILL` if it does not go away. Returns how many viewers were stopped.
fn stop_instances(sh: &Arc<Shared>, instances: &[Instance]) -> usize {
    for inst in instances {
        for child in children_of(inst.pid) {
            signal(child, "TERM");
        }
        signal(inst.pid, "TERM");
    }
    for _ in 0..40 {
        if instances.iter().all(|i| !alive(i.pid)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for inst in instances {
        if alive(inst.pid) {
            sh.log_line(&format!("istanza {} non risponde a TERM: KILL", inst.pid));
            signal(inst.pid, "KILL");
        }
        sh.log_line(&format!("istanza {} fermata ({})", inst.pid, inst.what));
    }
    // The launcher may be the one tracking a stopped instance: forget it.
    if let Ok(mut slot) = sh.job.lock()
        && let Some(child) = slot.as_mut()
        && instances.iter().any(|i| i.pid == child.id())
    {
        let _ = child.wait();
        *slot = None;
    }
    instances.len()
}

/// `1.2.3.4` for the log.
fn pids(instances: &[Instance]) -> String {
    instances
        .iter()
        .map(|i| i.pid.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Is the child in `slot` still running? The exit status is handed to `result`
/// when it ends, so the page can tell a failed build from a good one.
fn running_with(slot: &Mutex<Option<Child>>, result: Option<&Mutex<Option<bool>>>) -> bool {
    let Ok(mut guard) = slot.lock() else {
        return false;
    };
    let Some(child) = guard.as_mut() else {
        return false;
    };
    match child.try_wait() {
        Ok(Some(status)) => {
            *guard = None;
            if let Some(result) = result
                && let Ok(mut slot) = result.lock()
            {
                *slot = Some(status.success());
            }
            false
        }
        Ok(None) => true,
        Err(_) => {
            *guard = None;
            false
        }
    }
}

fn running(slot: &Mutex<Option<Child>>) -> bool {
    running_with(slot, None)
}

fn log_command(sh: &Shared, prog: &Path, args: &[String]) {
    let mut line = prog.display().to_string();
    for arg in args {
        line.push(' ');
        if arg.contains(' ') {
            line.push('\'');
            line.push_str(arg);
            line.push('\'');
        } else {
            line.push_str(arg);
        }
    }
    sh.log_line(&format!("$ {line}"));
}

/// What the `fgviewer` binary is built from. `crates/fg-launcher` is **not** in
/// the list on purpose: an edit there does not touch a line of the renderer (and
/// the page comes from the running launcher process), so asking for a rebuild on
/// it would rebuild nothing and report "stale" for ever.
///
/// `assets/nasal` and `assets/overlay` are here because they are **embedded**
/// (`include_str!` in `fg-assets`): editing a vendored `.nas` or a skip rule
/// changes the binary exactly like a `.rs` does.
const RENDERER_SOURCES: &[&str] = &[
    "crates/fgviewer",
    "crates/fg-render",
    "crates/fg-scene",
    "crates/fg-assets",
    "crates/fg-sim",
    "crates/fg-props",
    "crates/fg-nasal",
    "shaders",
    "assets/nasal",
    "assets/overlay",
];

/// The newest source of the renderer, when it is newer than the `fgviewer`
/// binary — i.e. when pressing *Avvia* would run yesterday's code.
///
/// A stat per file (~100 files, a few ms): asked by `/api/run`, `/api/ab` and by
/// `/api/state` (which the page reads once a second), so it stays cheap.
/// The folder name FlightGear expects for this aircraft's data: the first
/// `Aircraft/<name>/` its set file mentions, else the folder on disk.
fn fg_aircraft_folder(aircraft: &Aircraft) -> String {
    let folder_on_disk = aircraft
        .dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(text) = std::fs::read_to_string(&aircraft.set_file) else {
        return folder_on_disk;
    };
    let mut rest = text.as_str();
    while let Some(at) = rest.find("Aircraft/") {
        let tail = &rest[at + "Aircraft/".len()..];
        let name: String = tail
            .chars()
            .take_while(|c| *c != '/' && !c.is_whitespace() && *c != '<')
            .collect();
        if !name.is_empty() {
            return name;
        }
        rest = tail;
    }
    folder_on_disk
}

/// Make `$FG_ROOT/Aircraft/<folder>` point at `dir` (a link, nothing is copied):
/// the way an aircraft outside fgdata becomes loadable by FlightGear.
fn link_into_fgdata(sh: &Shared, folder: &str, dir: &Path) -> Option<String> {
    if folder.is_empty() {
        return None;
    }
    let link = sh.fgdata.join("Aircraft").join(folder);
    if let Ok(target) = std::fs::canonicalize(&link)
        && target == std::fs::canonicalize(dir).unwrap_or_default()
    {
        return None; // already the right link
    }
    if std::fs::symlink_metadata(&link).is_ok() {
        if !link.is_symlink() {
            return Some(format!(
                "FlightGear: {} esiste e non è un link, non lo tocco",
                link.display()
            ));
        }
        let _ = std::fs::remove_file(&link);
    }
    if let Some(parent) = link.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::os::unix::fs::symlink(dir, &link) {
        Ok(()) => Some(format!(
            "FlightGear: {} -> {} (l'aereo vive fuori da fgdata)",
            link.display(),
            dir.display()
        )),
        Err(e) => Some(format!(
            "FlightGear: link {} non creato: {e}",
            link.display()
        )),
    }
}

/// Is something already serving on `host:port` (FlightGear's httpd)?
fn port_open(host: &str) -> bool {
    use std::net::ToSocketAddrs;
    let timeout = std::time::Duration::from_millis(400);
    host.to_socket_addrs()
        .ok()
        .and_then(|mut addrs| addrs.next())
        .is_some_and(|addr| std::net::TcpStream::connect_timeout(&addr, timeout).is_ok())
}

/// Why the renderer binary must be (re)built, if it must.
///
/// Two cases, one answer: there is no binary yet (fresh checkout, `target/`
/// cleaned) or a source is newer than it. The page builds on its own and retries
/// the action (`withBuild`), so nothing here needs a button — "premi Compila"
/// pointed at a control that does not exist.
fn build_reason(renderer: &Path, binary: &Path) -> Option<String> {
    if !binary.is_file() {
        return Some(format!("{} non compilato", binary.display()));
    }
    stale_source(renderer, binary)
        .map(|source| format!("sorgenti più recenti del binario: {}", source.display()))
}

fn stale_source(renderer: &Path, binary: &Path) -> Option<PathBuf> {
    let built = mtime(binary);
    if built == UNIX_EPOCH {
        return None; // no binary at all: "compila" is a different problem
    }
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    let consider = |path: &Path, newest: &mut Option<(SystemTime, PathBuf)>| {
        if is_test_only(path) {
            return;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let source = name.ends_with(".rs")
            || name.ends_with(".wgsl")
            || name.ends_with(".html")
            // Data embedded with `include_str!`: the vendored Nasal library and
            // the aircraft overlay rules (`assets/nasal`, `assets/overlay`).
            || name.ends_with(".nas")
            || name.ends_with(".txt")
            || name == "Cargo.toml"
            || name == "Cargo.lock"
            || name == "rust-toolchain.toml";
        if !source {
            return;
        }
        let when = mtime(path);
        if newest.as_ref().is_none_or(|(best, _)| when > *best) {
            *newest = Some((when, path.to_path_buf()));
        }
    };
    for entry in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        consider(&renderer.join(entry), &mut newest);
    }
    let mut stack: Vec<PathBuf> = RENDERER_SOURCES.iter().map(|d| renderer.join(d)).collect();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // `target` is the build output; `tests`/`benches`/`examples` are
                // other cargo targets — they are not compiled into the binary.
                if name != "target" && !is_test_dir(&name) {
                    stack.push(path);
                }
                continue;
            }
            consider(&path, &mut newest);
        }
    }
    newest
        .filter(|(when, _)| *when > built)
        .map(|(_, path)| path)
}

/// Files that no build of the **binary** looks at: unit-test modules
/// (`*_tests.rs`, the convention of this crate) and integration-test folders.
///
/// Measured 2026-11-20: adding `nasal_modules_tests.rs` made *Avvia* refuse to
/// run for ever — `cargo build` had nothing to relink, so the binary stayed older
/// than a file the binary does not contain, and the page kept asking to build.
fn is_test_only(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with("_tests.rs") || n.ends_with("_test.rs"))
}

fn is_test_dir(name: &str) -> bool {
    matches!(name, "tests" | "benches" | "examples")
}

fn mtime(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// Every folder that was tried for the aircraft, for the start-up message.
fn candidates_csv(sh: &Shared) -> String {
    sh.aircraft
        .lock()
        .map(|c| {
            c.candidates
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/abassign"))
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    i += 3;
                }
                _ => {
                    out.push(bytes[i]);
                    i += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    // Both roots are external to each other and to the binary's build path:
    // the repository (this workspace) and the FlightGear tree (`new/`) are
    // resolved at run time, never from `CARGO_MANIFEST_DIR`.
    let renderer = fg_sim::paths::repo_root()
        .context("cartella del repository non trovata (Cargo.toml + crates/)")?;
    let root = fg_sim::paths::fg_tree().context(
        "albero FlightGear non trovato: imposta FG_TREE (o FG_PREFIX) sulla cartella new/",
    )?;

    let memory_path = memory_path();
    let memory = read_memory(&memory_path).unwrap_or_default();
    let candidates = aircraft_candidates(&root, &home());
    let catalog = initial_catalog(args.aircraft_root.clone(), candidates);
    let cache_dir = renderer.join("assets/cache");
    let mut catalog = catalog;
    let (thumbs, failed) = aircraft::ensure_thumbs(&mut catalog.catalog, &cache_dir.join("thumbs"));
    let _ = aircraft::save(&catalog.catalog, &cache_dir.join("airplanes.json"));
    let (models, variants) = (catalog.catalog.aircraft.len(), catalog.variants());
    // Scenery: explicit launcher roots, else `FG_SCENERY`, else the folders
    // this project uses (`~/fgfs-scenery/photoscenery`, `~/.fgfs/TerraSync`).
    let scenery_roots = if args.scenery.is_empty() {
        fg_sim::paths::scenery_roots()
    } else {
        args.scenery.clone()
    };
    let terrain_root = terrain_root_of(&scenery_roots);
    let shared = Arc::new(Shared {
        fgviewer: renderer.join("target/release/fgviewer"),
        decode: fg_sim::paths::decode_binobj()
            .unwrap_or_else(|| root.join("build/simgear/simgear/io/decode_binobj")),
        fgdata: fg_sim::paths::fgdata().unwrap_or_else(|| root.join("install/flightgear/fgdata")),
        scenery_roots,
        terrain_root,
        aircraft: Mutex::new(catalog),
        root,
        renderer,
        log: Arc::new(Mutex::new(String::new())),
        job: Mutex::new(None),
        job_name: Mutex::new(String::new()),
        fg: Mutex::new(None),
        last_out: Mutex::new(None),
        props: Mutex::new(None),
        job_ok: Mutex::new(None),
        last_job_name: Mutex::new(String::new()),
        last_job_log: Mutex::new(None),
        stop_requested: std::sync::atomic::AtomicBool::new(false),
        memory: Mutex::new(memory),
        memory_path,
        navdata: Mutex::new(None),
    });

    let url = format!("http://127.0.0.1:{}/", args.port);
    // Un launcher già attivo su questa porta non è un errore: la pagina è la
    // stessa, quindi si riusa quello (o lo si riavvia con `--restart`). Prima
    // questo finiva in `Address already in use`, che non dice cosa fare (C124).
    if launcher_answers(args.port) {
        let me = std::env::current_exe().unwrap_or_default();
        let others = viewer_instances(&me);
        if args.restart {
            let mut stopped = stop_instances(&shared, &others);
            // A launcher started from another checkout (or a copy) has a
            // different executable path: `viewer_instances` does not see it, but
            // it is the one holding the port. Stop the port owner too.
            if launcher_answers(args.port)
                && let Some(pid) = port_pid::pid_listening_on(args.port)
            {
                let inst = vec![Instance {
                    pid,
                    what: describe_pid(pid),
                }];
                stopped += stop_instances(&shared, &inst);
            }
            println!("fg-launcher: {stopped} launcher fermati, riavvio su {url}");
            let deadline = Instant::now() + Duration::from_secs(5);
            while launcher_answers(args.port) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(100));
            }
        } else {
            println!(
                "fg-launcher: già attivo su {url} (pid {}) — uso quello",
                pids(&others)
            );
            println!("fg-launcher: per riavviarlo: ./launcher.sh --restart");
            if args.open {
                let _ = Command::new("xdg-open").arg(&url).spawn();
            }
            return Ok(());
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", args.port)).with_context(|| {
        format!(
            "porta {} già in uso (non è un launcher: nessuna risposta su /api/state)",
            args.port
        )
    })?;
    println!("fg-launcher: {url}");
    println!(
        "fg-launcher: {models} aerei, {variants} set in {} ({thumbs} anteprime nuove{failed}), {} preset",
        shared.aircraft_root().display(),
        PRESETS.len(),
        failed = if failed > 0 {
            format!(", {failed} non leggibili")
        } else {
            String::new()
        },
    );
    if shared.aircraft().is_empty() {
        println!(
            "fg-launcher: nessun aereo ({}) — indicala nella pagina o con --aircraft-root",
            candidates_csv(&shared)
        );
    }
    if args.open {
        let _ = Command::new("xdg-open").arg(&url).spawn();
    }
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let shared = shared.clone();
                thread::spawn(move || handle(stream, shared));
            }
            Err(e) => eprintln!("fg-launcher: connessione: {e}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coerce_follows_the_existing_type() {
        use fg_props::PropValue;
        // tipo del nodo: INT → 7 resta intero, "true" diventa 1
        assert_eq!(coerce("7", Some("INT")), PropValue::Int(7));
        assert_eq!(coerce("true", Some("INT")), PropValue::Int(1));
        assert_eq!(coerce("2.5", Some("DOUBLE")), PropValue::Float(2.5));
        assert_eq!(coerce("1", Some("BOOL")), PropValue::Bool(true));
        assert_eq!(coerce("0", Some("BOOL")), PropValue::Bool(false));
        assert_eq!(
            coerce("testo", Some("STRING")),
            PropValue::String(std::rc::Rc::from("testo"))
        );
        // senza tipo: dedotto dal testo
        assert_eq!(coerce("42", None), PropValue::Int(42));
        assert_eq!(coerce("4.5", None), PropValue::Float(4.5));
        assert_eq!(coerce("false", None), PropValue::Bool(false));
    }

    #[test]
    fn aircraft_candidates_try_home_then_project() {
        let out = aircraft_candidates(Path::new("/new"), Path::new("/home/u"));
        let home_dir = PathBuf::from("/home/u/fgfs-airplane");
        let project_dir = PathBuf::from("/new/fgfs-airplane");
        let fgdata = PathBuf::from("/new/install/flightgear/fgdata/Aircraft");
        assert!(out.contains(&home_dir));
        assert!(out.contains(&project_dir));
        assert!(out.contains(&fgdata));
        let at = |p: &PathBuf| out.iter().position(|c| c == p).expect("candidate");
        assert!(at(&home_dir) < at(&project_dir));
        assert!(at(&project_dir) < at(&fgdata));
        // No duplicates: the first folder that has aircraft wins.
        let mut sorted = out.clone();
        sorted.dedup();
        assert_eq!(sorted.len(), out.len());
    }

    #[test]
    fn a_test_file_does_not_make_the_renderer_stale() {
        // Measured 2026-11-20: a new `nasal_modules_tests.rs` (a test-only
        // module) made *Avvia* refuse to start for ever — building had nothing
        // to relink, so the binary stayed older than a file it does not contain.
        // A folder of its own: the test below uses `fg-launcher-stale-{pid}`,
        // and two tests of the same process share the pid.
        let dir = std::env::temp_dir().join(format!(
            "fg-launcher-stale-test-only-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("crates/fg-assets/src");
        std::fs::create_dir_all(&lib).expect("mkdir");
        let binary = dir.join("fgviewer");
        std::fs::write(&binary, b"bin").expect("write");

        let test_module = lib.join("nasal_modules_tests.rs");
        std::fs::write(&test_module, b"// test").expect("write");
        assert_eq!(
            stale_source(&dir, &binary),
            None,
            "un modulo di test non entra nel binario (trovato: {:?})",
            stale_source(&dir, &binary)
        );

        // A real source (and embedded data) does count.
        let real = lib.join("nasal_host.rs");
        std::fs::write(&real, b"// src").expect("write");
        std::thread::sleep(std::time::Duration::from_millis(10));
        assert_eq!(stale_source(&dir, &binary), Some(real.clone()));

        std::fs::remove_file(&real).expect("rm");
        let data = dir.join("assets/nasal/std.nas");
        std::fs::create_dir_all(data.parent().expect("parent")).expect("mkdir");
        std::fs::write(&data, b"// nas").expect("write");
        assert_eq!(
            stale_source(&dir, &binary),
            Some(data),
            "i dati incorporati con include_str! sono sorgenti"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_aircraft_root_wins_and_is_kept_when_empty() {
        let candidates = aircraft_candidates(Path::new("/new"), Path::new("/home/u"));
        let catalog = initial_catalog(Some(PathBuf::from("/nope/aerei")), candidates.clone());
        assert_eq!(catalog.root, PathBuf::from("/nope/aerei"));
        assert!(catalog.flat().is_empty());
        assert_eq!(catalog.candidates.len(), candidates.len());
        // Without the argument and without folders holding aircraft the first
        // candidate is kept, so the page can show what was tried.
        let catalog = initial_catalog(None, vec![PathBuf::from("/nope/aerei")]);
        assert_eq!(catalog.root, PathBuf::from("/nope/aerei"));
        assert!(catalog.flat().is_empty());
    }

    #[test]
    fn tilde_expands_to_home() {
        assert_eq!(
            expand_tilde("~/fgfs-airplane"),
            home().join("fgfs-airplane")
        );
        assert_eq!(expand_tilde("/abs/aerei"), PathBuf::from("/abs/aerei"));
    }

    #[test]
    fn the_memory_file_round_trips_and_merges_groups() {
        let memory = Memory {
            aircraft: Some("G91-R1B_HD/G91-R1B".into()),
            aircraft_root: Some(PathBuf::from("/aerei")),
            scene: Some(SceneMemory {
                preset: "lowi08".into(),
                lat: 47.25,
                lon: 11.33,
                alt: 584.5,
                hdg: 80.0,
                tile: "/tmp/LOWI.btg.gz".into(),
            }),
            camera: Some(CameraMemory {
                width: 1280,
                height: 800,
                distance: 22.0,
                yaw: 330.0,
                pitch: 12.0,
                frames: 1,
                view: Some(2),
            }),
            options: Some(OptionsMemory {
                full: true,
                stores: "mk82".into(),
                window: true,
                live: false,
                physics: true,
                fg_host: "127.0.0.1:8080".into(),
                time_gmt: "2026-11-22T22:00:00".into(),
                exposure_ev: 1.25,
                gauge_uv_scale: Some(0.05),
                osm_roads: true,
                osm_railways: false,
                osm_buildings: true,
                osm_trees: true,
                osm_pylons: true,
                osm_details: true,
                osm_objects: true,
                osm_detailed: true,
                night_warm_pct: 40,
                night_sodium_pct: 10,
                night_led_pct: 50,
                night_warm_br: 120,
                night_sodium_br: 80,
                night_led_br: 100,
                ufo: true,
            }),
            ..Memory::default()
        };
        let text = serde_json::to_string_pretty(&memory).expect("serializza");
        let back: Memory = serde_json::from_str(&text).expect("rileggi");
        assert_eq!(back.aircraft.as_deref(), Some("G91-R1B_HD/G91-R1B"));
        assert_eq!(back.scene.as_ref().expect("scene").preset, "lowi08");
        let camera = back.camera.as_ref().expect("camera");
        assert_eq!(
            (camera.width, camera.frames, camera.view),
            (1280, 1, Some(2))
        );
        let back_opts = back.options.as_ref().expect("options");
        assert!(back_opts.physics);
        assert_eq!(back_opts.exposure_ev, 1.25);
        assert_eq!(back_opts.gauge_uv_scale, Some(0.05));
        assert!(back_opts.osm_roads && !back_opts.osm_railways && back_opts.osm_buildings);
        assert!(back_opts.osm_detailed);
        assert!(back_opts.osm_trees && back_opts.osm_pylons && back_opts.osm_details);
        assert!(back_opts.osm_objects);
        assert!(back_opts.ufo);
        assert_eq!(back_opts.night_warm_pct, 40);
        assert_eq!(back_opts.night_sodium_br, 80);
        // Un gruppo solo: gli altri restano come sono.
        let mut memory = back;
        memory.merge(Memory {
            aircraft: Some("MD-11/MD-11-GE".into()),
            ..Memory::default()
        });
        assert_eq!(memory.aircraft.as_deref(), Some("MD-11/MD-11-GE"));
        assert_eq!(
            memory.scene.expect("scene intatta").tile,
            "/tmp/LOWI.btg.gz"
        );
        assert!(!memory.saved.is_empty(), "ogni scrittura data la memoria");
    }

    #[test]
    fn a_launcher_write_keeps_the_viewer_screenshot_folder() {
        let path = std::env::temp_dir().join(format!("fg-memory-shot-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"aircraft":"A/B","screenshot_dir":"/tmp/shots"}"#).unwrap();
        write_memory(
            &path,
            &Memory {
                aircraft: Some("C/D".into()),
                ..Memory::default()
            },
        )
        .unwrap();
        let back = read_memory(&path).expect("memory");
        assert_eq!(back.aircraft.as_deref(), Some("C/D"));
        assert_eq!(
            back.screenshot_dir.as_deref(),
            Some(Path::new("/tmp/shots"))
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_memory_without_physics_still_means_jsbsim() {
        // Un file scritto a mano con solo l'aereo: `physics` deve restare attivo
        // (il default di C130), non diventare `false` per assenza del campo.
        let memory: Memory = serde_json::from_str(r#"{"aircraft":"A/B","options":{"full":true}}"#)
            .expect("file parziale");
        assert!(memory.options.expect("options").physics, "default true");
        assert_eq!(memory.version, memory_version());
    }

    /// "FlightGear may already be there": the launcher must use it, not fail.
    #[test]
    fn an_open_port_means_flightgear_is_there() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("porta libera");
        let addr = listener.local_addr().expect("indirizzo");
        assert!(
            port_open(&addr.to_string()),
            "il listener accetta connessioni"
        );
        drop(listener);
        assert!(!port_open(&addr.to_string()), "chiusa: nessuno in ascolto");
        assert!(!port_open("127.0.0.1:1"), "porta senza servizi");
    }

    #[test]
    fn a_source_newer_than_the_binary_asks_for_a_build() {
        let base = std::env::temp_dir().join(format!("fg-launcher-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("crates/fgviewer/src");
        std::fs::create_dir_all(&src).expect("mkdir");
        let binary = base.join("target/release/fgviewer");
        std::fs::create_dir_all(binary.parent().expect("parent")).expect("mkdir");
        // Old sources, new binary: nothing to do.
        std::fs::write(src.join("main.rs"), "fn main() {}").expect("write");
        std::fs::write(&binary, "bin").expect("write");
        let old = SystemTime::now() - Duration::from_secs(3600);
        set_mtime(&src.join("main.rs"), old);
        set_mtime(&binary, SystemTime::now());
        assert_eq!(stale_source(&base, &binary), None);
        // Touching a source makes it stale; `target/` and `assets/` do not count.
        let newer = std::fs::File::create(src.join("main.rs")).expect("touch");
        drop(newer);
        assert_eq!(
            stale_source(&base, &binary).as_deref(),
            Some(src.join("main.rs").as_path())
        );
        let asset = base.join("assets/reference");
        std::fs::create_dir_all(&asset).expect("mkdir");
        std::fs::write(asset.join("shot.html"), "x").expect("write");
        assert!(
            stale_source(&base, &binary).is_some(),
            "un sorgente nuovo resta vecchio qualunque altra cosa si tocchi"
        );
        // No binary at all: still a build (before it was a dead end that told
        // the page to press a "Compila" button which does not exist).
        assert!(
            build_reason(&base, &binary).is_some(),
            "a touched source asks for a build"
        );
        std::fs::remove_file(&binary).expect("rm");
        assert_eq!(stale_source(&base, &binary), None);
        let reason = build_reason(&base, &binary).expect("no binary, needs a build");
        assert!(reason.contains("non compilato"), "{reason}");
        let _ = std::fs::remove_dir_all(&base);
    }

    fn set_mtime(path: &std::path::Path, when: SystemTime) {
        let file = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open");
        file.set_modified(when).expect("set mtime");
    }

    #[test]
    fn the_page_only_touches_elements_and_entry_points_it_has() {
        // Every `$('x')` must have an `id="x"` in the markup: a renamed element
        // would otherwise fail only when that code path runs (in the browser).
        let mut ids: Vec<&str> = Vec::new();
        let mut i = 0;
        while let Some(offset) = INDEX[i..].find("$('") {
            let start = i + offset + 3;
            let Some(len) = INDEX[start..].find('\'') else {
                break;
            };
            let id = &INDEX[start..start + len];
            if !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                ids.push(id);
            }
            i = start + len;
        }
        ids.sort_unstable();
        ids.dedup();
        assert!(
            ids.len() > 40,
            "the ids of the page are found: {}",
            ids.len()
        );
        for id in ids {
            assert!(
                INDEX.contains(&format!("id=\"{id}\"")),
                "the page reads $('{id}') but no element has id=\"{id}\""
            );
        }
        // Entry points called from handlers and timers. A helper deleted by an
        // edit compiles in JavaScript and fails only on the click (C132: "Avvia
        // renderer" did nothing because `options()` had been lost).
        for name in [
            "options",
            "refresh",
            "fillAircraft",
            "renderAircraftList",
            "paintSelection",
            "selectAircraft",
            "showPreview",
            "scanAircraft",
            "loadViews",
            "runRenderer",
            "applyPreset",
            "post",
            "notice",
            "fill",
        ] {
            assert!(
                INDEX.contains(&format!("function {name}(")),
                "the page calls `{name}(…)` but defines no `function {name}(`"
            );
        }
    }

    #[test]
    fn the_hud_switch_and_its_file_travel_to_the_renderer() {
        // The page's checkbox and file field reach `RunOpts`, which the run turns
        // into `--enable-hud` + `--prop /sim/hud/path=…`; the default is off.
        let o = RunOpts::from_json(&serde_json::json!({
            "aircraft": "G91-R1B_HD/G91-R1B",
            "hud": true,
            "hud_path": "Huds/developer.xml",
        }))
        .expect("options");
        assert!(o.hud);
        assert_eq!(o.hud_path, "Huds/developer.xml");
        let off = RunOpts::from_json(&serde_json::json!({"aircraft": "x"})).expect("options");
        assert!(!off.hud);
        assert!(off.hud_path.is_empty());
    }

    #[test]
    fn the_time_of_day_travels_to_the_renderer() {
        // `/sim/time/gmt` is FG's property: the viewer derives the sun from it
        // (`fgviewer/src/ephemeris.rs`), so a night bench needs no FlightGear.
        let v: Value = serde_json::from_str(r#"{"time_gmt": "2026-11-22T22:00:00"}"#).unwrap();
        let o = RunOpts::from_json(&v).expect("options");
        assert_eq!(o.time_gmt, "2026-11-22T22:00:00");
        let empty: Value = serde_json::from_str("{}").unwrap();
        let off = RunOpts::from_json(&empty).expect("options");
        assert!(off.time_gmt.is_empty(), "empty = system clock");
    }

    #[test]
    fn a_flight_plan_travels_to_the_renderer() {
        // `--flight-plan` is FG's own option and the route manager reads it at
        // start-up: the page's field must reach `RunOpts` (which the run uses to
        // build the command line) and an empty field must mean "no route".
        let o = RunOpts::from_json(&serde_json::json!({
            "aircraft": "G91-R1B_HD/G91-R1B",
            "flight_plan": "/tmp/loww.fplan",
            "activate_route": true,
        }))
        .expect("options");
        assert_eq!(o.flight_plan, "/tmp/loww.fplan");
        assert!(o.activate_route);
        let empty = RunOpts::from_json(&serde_json::json!({"aircraft": "x"})).expect("options");
        assert!(empty.flight_plan.is_empty());
        assert!(!empty.activate_route);
    }

    #[test]
    fn query_params_are_decoded() {
        let q = "aircraft=G91-R1B&path=%2Fsim%2Fx&y=a+b";
        assert_eq!(query_param(q, "aircraft").as_deref(), Some("G91-R1B"));
        assert_eq!(query_param(q, "path").as_deref(), Some("/sim/x"));
        assert_eq!(query_param(q, "y").as_deref(), Some("a b"));
        assert_eq!(query_param(q, "nope"), None);
    }
}
