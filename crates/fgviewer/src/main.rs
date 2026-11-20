//! fgviewer — first spike of the 2026 FG renderer.
//!
//! F0: load an AC3D/OBJ scene, render it offscreen with wgpu, write a PNG.
//! F1 start: terrain tile + aircraft XML placed at a geodetic position.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, bail};
use clap::Parser;
use fg_render::{Camera, Renderer};
use fg_scene::MeshPose;
use fg_scene::Scene;
use fg_scene::props::{PropMap, PropValue, get_number, get_text};
use glam::{Mat4, Vec3};

mod ab_camera;
mod api;
mod instruments;
mod interact;
mod pick;
mod scene_light;
mod window;

#[derive(Parser, Debug)]
#[command(name = "fgviewer", about = "FG renderer 2026 — F0/F1 spike")]
struct Args {
    /// AC3D model to load (single file, e.g. the G91 tail).
    #[arg(long, value_name = "FILE")]
    ac: Option<PathBuf>,

    /// FlightGear aircraft model XML (loads its <model><path> tree).
    #[arg(long, value_name = "XML")]
    aircraft: Option<PathBuf>,

    /// Aircraft directory used to resolve "Aircraft/<name>/..." paths.
    #[arg(long, value_name = "DIR")]
    aircraft_root: Option<PathBuf>,

    /// OBJ produced by `decode_binobj` (FG scenery tile).
    ///
    /// Repeat the flag to compose **several** adjacent tiles into one scene
    /// (a valley does not fit in one 1/8-degree tile). Each OBJ carries its own
    /// `# gbs` ECEF origin; the first one is the reference frame and the others
    /// are placed relative to it.
    #[arg(long, value_name = "FILE", action = clap::ArgAction::Append)]
    obj: Vec<PathBuf>,

    /// FG data root, to resolve terrain materials/textures (default: `FG_ROOT`,
    /// then the FlightGear install next to the checkout).
    #[arg(long, value_name = "DIR")]
    fgdata: Option<PathBuf>,

    /// Read position/attitude from a running FG httpd (host:port).
    #[arg(long, value_name = "HOST:PORT")]
    fg: Option<String>,

    /// Transport for the live state with `--fg`: the websocket property
    /// mirror (default) or `http` for the `/json/` polling fallback.
    #[arg(long, value_name = "ws|http", default_value = "ws")]
    live: String,

    /// Subtree mirrored by the websocket (`/` = whole property tree).
    #[arg(long, value_name = "PATH", default_value = "/")]
    ws_path: String,

    /// Fly with a stand-alone **JSBSim** process instead of FlightGear
    /// (`--jsbsim` alone uses the FlightGear install's `bin/JSBSim`).
    #[arg(long, value_name = "BIN", num_args = 0..=1, default_missing_value = "")]
    jsbsim: Option<String>,

    /// JSBSim model name / folder (default: from the aircraft XML name).
    #[arg(long, value_name = "NAME")]
    jsbsim_aircraft: Option<String>,

    /// JSBSim model XML (default: `<sim><aero>` of the aircraft, then
    /// `<nome>.xml` / `<nome>-JSBSim.xml` next to the model).
    #[arg(long, value_name = "FILE")]
    jsbsim_xml: Option<PathBuf>,

    /// With `--jsbsim`: fail when the FDM cannot start. Without it the FDM is a
    /// best effort — the launcher turns it on by default, and an aircraft whose
    /// systems need FlightGear's own property tree must still render (C130).
    #[arg(long)]
    jsbsim_required: bool,

    /// Vista dell'aereo da usare (`/sim/view[n]`), come CTRL-V in FG.
    #[arg(long, value_name = "N")]
    view: Option<i32>,

    /// Headless FDM check: run the physics for SECONDS, log the state, exit.
    #[arg(long, value_name = "SECONDS")]
    fdm_seconds: Option<f64>,

    /// UDP port of the `FGNetFDM` stream.
    #[arg(long, default_value_t = fg_sim::jsbsim::Config::FDM_PORT)]
    fdm_port: u16,

    /// Height of the CG above the wheels, metres, used to place the parked
    /// aircraft in JSBSim (`--jsbsim`). Default: measured from the model
    /// geometry (the lowest point of the loaded model). Starting at the terrain
    /// buries the gear and the springs launch the aircraft (C99).
    #[arg(long, default_value_t = 0.0)]
    gear_height_m: f64,

    /// TCP port of JSBSim's control socket.
    #[arg(long, default_value_t = fg_sim::jsbsim::Config::CTRL_PORT)]
    ctrl_port: u16,

    /// UDP port of the CSV property stream (every animated property at the
    /// physics rate; no polling). When the rate-class split is known, the three
    /// streams use `port`, `port+1`, `port+2`.
    #[arg(long, default_value_t = fg_sim::jsbsim::Config::STREAM_PORT)]
    stream_port: u16,

    /// Control socket for the launcher's menus/panels: `set`, `run`, `get`,
    /// `tree` over a line protocol on 127.0.0.1 (0 = off). This is what makes a
    /// PUI panel actually change the simulation (C117).
    #[arg(long, default_value_t = 0)]
    api_port: u16,

    /// Ignore the cached rate-class split and measure it again in this run
    /// (the new split is used from the next start).
    #[arg(long)]
    reclassify: bool,

    /// Physics refresh rate in Hz: `FGNetFDM` packets and `/fdm/jsbsim/**`
    /// property updates.
    #[arg(long, default_value_t = 256)]
    fdm_rate: u32,

    /// JSBSim integration rate in Hz (`--simulation-rate`). Default: the same as
    /// `--fdm-rate` (an answer to a property read costs one tick, so slower
    /// throttles the refresh).
    #[arg(long, default_value_t = 0)]
    fdm_integration_hz: u32,

    /// Camera behind the aircraft (uses FG state or --at heading).
    #[arg(long)]
    follow: bool,

    /// Property overrides for animations: path=value (repeatable).
    #[arg(long, value_name = "PATH=VALUE")]
    prop: Vec<String>,

    /// Aircraft `-set.xml` (default: cercato nella radice dell'aereo).
    #[arg(long, value_name = "FILE")]
    set: Option<PathBuf>,

    /// Do not run the aircraft Nasal scripts (bisect: solo property defaults).
    #[arg(long)]
    no_nasal: bool,

    /// Print the properties whose path contains this string (debug Nasal).
    #[arg(long, value_name = "FILTER")]
    dump_props: Option<String>,

    /// Load a property tree dump (XML) before the animations: replay of a
    /// real FG run, including the JSBSim values, without FG running.
    #[arg(long, value_name = "FILE")]
    props_file: Option<PathBuf>,

    /// Save the merged property tree as XML (e.g. from `--fg`, to replay it
    /// later with `--props-file`).
    #[arg(long, value_name = "FILE")]
    save_props: Option<PathBuf>,

    /// Do not spawn `<submodels>` (bullets, chutes, smoke).
    #[arg(long)]
    no_submodels: bool,

    /// Simulated seconds before the offscreen frame (submodels: bullets,
    /// chutes). 0 = solo il primo istante.
    #[arg(long, value_name = "SECS", default_value_t = 0.0)]
    submodel_time: f32,

    /// Experimental: run fgdata's core Nasal (props/globals/std/io/modules…).
    /// Richiede i binding di basso livello `_globals`, `_setValue`, … (TODO).
    #[arg(long)]
    nasal_core: bool,
    /// Apply the aircraft animations once at load (F1 path), for A/B checks.
    #[arg(long)]
    bake_anim: bool,

    /// Print per-mesh animation matrices (F2 debugging) and exit.
    /// Optional mesh-name filter (`--dump-anim door`).
    #[arg(long, value_name = "FILTER", num_args = 0..=1, default_missing_value = "")]
    dump_anim: Option<String>,

    /// Height of the follow camera above the aircraft, metres.
    #[arg(long, default_value_t = 4.0)]
    follow_height_m: f32,

    /// Place the aircraft at LAT,LON,ALT_M,HEADING_DEG (needs --obj with # gbs).
    #[arg(long, value_name = "LAT,LON,ALT,HDG")]
    at: Option<String>,

    /// Camera target LAT,LON,ALT_M (needs --obj with # gbs).
    #[arg(long, value_name = "LAT,LON,ALT")]
    focus: Option<String>,

    /// External camera eye LAT,LON,ALT_M (needs --obj with # gbs).
    #[arg(long, value_name = "LAT,LON,ALT")]
    eye: Option<String>,

    /// External camera target LAT,LON,ALT_M (with --eye).
    #[arg(long, value_name = "LAT,LON,ALT")]
    look_at: Option<String>,

    /// Vertical field of view, degrees (FG reports its own for A/B shots).
    #[arg(long, default_value_t = 45.0)]
    fov: f32,

    /// Draw only the aircraft (no terrain): the A/B bench uses it as a mask.
    #[arg(long)]
    no_terrain: bool,

    /// Skip the sky pass (mask renders: magenta background).
    #[arg(long)]
    no_sky: bool,

    /// Disable shadow casting (A/B of the shadow pass).
    #[arg(long)]
    no_shadows: bool,

    /// Use FG's current view (eye + orientation + fov) as the camera; the
    /// A/B bench selects an external view in FG and asks for the same shot.
    #[arg(long)]
    fg_view: bool,

    /// Skip aircraft sub-models whose path contains this string (repeatable).
    #[arg(long, value_name = "SUBSTR")]
    skip: Vec<String>,

    /// Print the largest meshes (name, triangles, bounds) and exit after load.
    #[arg(long)]
    dump_meshes: bool,

    /// Object-ID probe: render every mesh with a unique colour and print the
    /// pieces covering the given pixels (`--probe-at x,y`, repeatable). This
    /// answers "which object is that pixel?".
    #[arg(long)]
    probe_objects: bool,

    /// Perform a `<pick>` at pixel `x,y` (offscreen): find the object under the
    /// cursor and run its binding, then report what changed. With `--jsbsim` the
    /// property is also sent to the FDM, so the whole click path is verifiable.
    #[arg(long, value_name = "X,Y")]
    pick_at: Option<String>,

    /// List the clickable objects (`<pick>`) of the loaded aircraft: object,
    /// mouse button, repeat and the bindings (command + property + value).
    #[arg(long)]
    dump_picks: bool,

    /// Fire one mouse event at pixel `x,y` once, right after the first frame
    /// (window mode): the same code path as the mouse, without a mouse.
    /// `X,Y` is a click, `X,Y,DX,DY` a drag, `X,Y,DX,DY,BUTTON` any button
    /// (3/4 = wheel up/down). `--pick-at` is the offscreen equivalent.
    #[arg(long, value_name = "X,Y[,DX,DY[,BUTTON]]")]
    click_at: Option<String>,

    /// Restrict the grounding check to meshes whose name contains this string
    /// (e.g. `tire`, `gear-front-jack-015`): tells exactly which contact is
    /// above/below the terrain.
    #[arg(long, value_name = "SUBSTR")]
    grounding_filter: Option<String>,

    /// With `--probe-objects`: find pixels covered by meshes whose name contains
    /// this string (turns "I want to click X" into coordinates).
    #[arg(long, value_name = "SUBSTR")]
    probe_find: Option<String>,

    /// Pixels to query with `--probe-objects` (repeatable, `x,y`).
    #[arg(long, value_name = "X,Y")]
    probe_at: Vec<String>,

    /// Skip AC3D objects whose name starts with this prefix (repeatable).
    #[arg(long, value_name = "PREFIX")]
    skip_object: Vec<String>,

    /// Load **only** the sub-models whose path contains this string
    /// (repeatable). Per-part debugging: `--only Radio/PTR175`.
    #[arg(long, value_name = "SUBSTR")]
    only: Vec<String>,

    /// Load **only** the AC3D objects whose name contains this string
    /// (repeatable). `--only-object PTR175` isolates a piece inside the `.ac`.
    #[arg(long, value_name = "SUBSTR")]
    only_object: Vec<String>,

    /// Camera distance in metres when --focus is used (default 40).
    #[arg(long, default_value_t = 0.0)]
    distance_m: f32,

    /// Vertical mouse-look of the aircraft view (degrees, positive = up): used
    /// for shots "from the pilot seat towards the canopy".
    #[arg(long, default_value_t = 0.0)]
    look_pitch: f32,

    /// Horizontal mouse-look of the aircraft view (degrees).
    #[arg(long, default_value_t = 0.0)]
    look_yaw: f32,

    /// Orbit around an explicit centre (`x,y,z` in scene space). For the
    /// per-part bench: same framing while changing the selection (`--only`).
    #[arg(long, value_name = "X,Y,Z")]
    center: Option<String>,

    /// Orbit radius with `--center` (metres). Defaults to the radius of the
    /// framed bounds.
    #[arg(long, default_value_t = 0.0)]
    radius: f32,

    /// Write a PNG instead of opening a window (offscreen render).
    #[arg(long, value_name = "PNG")]
    out: Option<PathBuf>,

    /// Open an interactive window (winit + wgpu surface).
    #[arg(long)]
    window: bool,

    #[arg(long, default_value_t = 1663)]
    width: u32,

    #[arg(long, default_value_t = 1274)]
    height: u32,

    /// Orbit yaw (non-geo) or azimuth from north (with --focus), degrees.
    #[arg(long, default_value_t = 35.0)]
    yaw: f32,

    /// Orbit pitch (non-geo) or elevation (with --focus), degrees.
    #[arg(long, default_value_t = 18.0)]
    pitch: f32,

    /// Camera distance multiplier for the fitted orbit (non-geo).
    #[arg(long, default_value_t = 2.2)]
    zoom: f32,

    /// Number of frames to submit; >1 measures CPU+GPU throughput.
    #[arg(long, default_value_t = 1)]
    frames: u32,

    /// Target refresh rate of the httpd polling (used only with `--live http`).
    #[arg(long, default_value_t = 10)]
    poll_hz: u32,

    /// Depth of the single property-tree request (`/json/?d=N`), used at load
    /// and by `--live http`. 4 is ~1.7 MB and covers state, controls, gear, fcs.
    #[arg(long, default_value_t = 4)]
    props_depth: u32,
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let t0 = Instant::now();

    // 1. terrain first: it carries the ECEF origin used for placement.
    // The data tree is not part of this repository: resolved at run time
    // (`FG_ROOT`, then the install prefixes next to the checkout).
    let fgdata = args.fgdata.clone().or_else(fg_sim::paths::fgdata);
    // The tile origin decides which FG material region applies; peek at it
    // before loading the material library.
    let tile_origin = args
        .obj
        .first()
        .and_then(|p| fg_assets::obj::origin_of_file(p));
    let materials = match &fgdata {
        Some(dir) => {
            // Same region FG would pick for this position (materials differ
            // by continent: grass, rock, ...).
            let load = if let Some([x, y, z]) = tile_origin {
                let (lat, lon, _) = fg_scene::geo::ecef_to_geod(x, y, z);
                log::info!("materiali: regione a lat={lat:.3} lon={lon:.3}");
                fg_assets::materials::MaterialLibrary::load_at(dir, lat, lon)
            } else {
                fg_assets::materials::MaterialLibrary::load(dir)
            };
            match load {
                Ok(lib) => Some(lib),
                Err(e) => {
                    log::warn!("materiali non caricati ({}): {e}", dir.display());
                    None
                }
            }
        }
        None => {
            log::warn!("FG data non trovata: il terreno resta a colori piatti (usa --fgdata)");
            None
        }
    };
    let mut terrain_scene = Scene::new();
    let mut origin = None;
    if !args.obj.is_empty() {
        // One tile for a runway shot, a 3x3 block for a valley: they are placed
        // in the first tile's frame by their own `# gbs` origins (`load_tiles`).
        terrain_scene = fg_assets::load_tiles(&args.obj, materials.as_ref())
            .with_context(|| format!("caricamento di {} tile", args.obj.len()))?;
        origin = terrain_scene.origin_ecef;
        if args.obj.len() > 1 {
            log::info!(
                "terreno: {} tile composti, {} mesh, {} triangoli (riferimento: {})",
                args.obj.len(),
                terrain_scene.meshes.len(),
                terrain_scene.triangle_count(),
                args.obj[0].display()
            );
        }
    }

    // F2: one property-tree snapshot from FG (state + animations).
    let mut props = PropMap::new();
    let mut sim_state = None;
    let mut fg_client: Option<fg_sim::FgClient> = None;
    let mut fg_view_state = None;
    if let Some(addr) = &args.fg {
        let client = fg_sim::FgClient::new(addr)?;
        // Depth 5 also carries `/sim/G91/liveries/active/livery_00N` (needed
        // once, at load); polling uses the cheaper `--props-depth`.
        let snapshot = client.snapshot_tree(args.props_depth.max(5))?;
        let st = snapshot.state;
        props = snapshot.props;
        log::info!(
            "FG: lat={:.7} lon={:.7} alt={:.1} m hdg={:.1}° pitch={:.1}° roll={:.1}° gear={:.2} flap={:.2}",
            st.lat_deg,
            st.lon_deg,
            st.alt_m,
            st.heading_deg,
            st.pitch_deg,
            st.roll_deg,
            st.gear_norm,
            st.flap_norm
        );
        sim_state = Some(st);
        log::info!(
            "FG: {} proprieta' per le animazioni (profondita' {})",
            props.len(),
            args.props_depth
        );
        if args.fg_view {
            let v = client.view()?;
            log::info!(
                "FG view: lat={:.7} lon={:.7} alt={:.1} m fov={:.1}° quat={:?}",
                v.lat_deg,
                v.lon_deg,
                v.alt_m,
                v.fov_deg,
                v.quat
            );
            fg_view_state = Some(v);
        }
        fg_client = Some(client);
    }
    for p in &args.prop {
        let (path, value) = p
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--prop {p:?}: atteso path=value"))?;
        props.insert(
            fg_scene::props::normalize_path(path.trim()),
            parse_prop_value(value.trim()),
        );
    }

    // F2/F3: la "regia" dell'aereo. Senza FG collegato le proprietà iniziali
    // arrivano dal `-set.xml` e dagli script Nasal dell'aereo (come FG al
    // caricamento): livree, parti mostrate/nascoste, strumenti, carichi.
    let mut nasal: Option<fg_assets::nasal_host::NasalRuntime> = None;
    if let Some(xml) = &args.aircraft {
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml));
        let set_file = args
            .set
            .clone()
            .or_else(|| fg_assets::nasal_host::find_set_file(&root));
        match set_file {
            Some(set_file) => {
                let search = vec![root.clone()];
                let mut rt =
                    match fg_assets::nasal_host::NasalRuntime::with_set_file(&set_file, search) {
                        Some(rt) => rt,
                        None => {
                            log::warn!("set-file illeggibile: {}", set_file.display());
                            fg_assets::nasal_host::NasalRuntime::new(vec![root.clone()])
                        }
                    };
                if !args.no_nasal {
                    // 0. moduli Nasal core di fgdata (props, globals, std, io,
                    //    modules, …): sono script veri, li esegue questo
                    //    interprete come farebbe FG.
                    if let (true, Some(fgdata)) = (args.nasal_core, &fgdata) {
                        let (cran, cerrs, first) = rt.load_core(fgdata);
                        for e in &first {
                            log::debug!("Nasal core errore: {}", e.replace('\n', " | "));
                        }
                        log::debug!("Nasal core: {cran} script, {cerrs} errori");
                    }
                    let (ran, errs) = rt.run_aircraft_scripts(&set_file);
                    for e in rt.errors.iter().take(6) {
                        log::debug!("Nasal errore: {}", e.replace('\n', " | "));
                    }
                    log::info!(
                        "Nasal: {} listener, {} timer armati",
                        rt.listener_count(),
                        rt.timer_count()
                    );
                    log::info!(
                        "Nasal: {} script eseguiti, {} errori ({} proprietà)",
                        ran,
                        errs,
                        rt.property_count()
                    );
                } else {
                    log::info!("Nasal: script disattivati (--no-nasal)");
                }
                if args.fg.is_none() {
                    // solo i default dell'aereo: lo snapshot di FG, se c'è,
                    // resta la fonte autorevole
                    for (k, v) in rt.prop_map() {
                        props.entry(k).or_insert(v);
                    }
                }
                if let Some(filter) = &args.dump_props {
                    for (path, v) in rt.prop_map() {
                        if path.contains(filter.as_str()) {
                            log::info!("PROP {path} = {:?}", v);
                        }
                    }
                }
                nasal = Some(rt);
            }
            None => log::debug!("nessun -set.xml trovato per {}", root.display()),
        }
    }

    // L'albero è l'unica sorgente per le animazioni: parte dai default/script
    // Nasal dell'aereo, poi lo snapshot di FG (o un dump su file) e i `--prop`
    // hanno l'ultima parola (sono override espliciti).
    let mut props_tree = fg_props::Tree::new();
    // FG has one tree: JSBSim's properties sit at its root (`/systems/…`,
    // `/fcs/…`) **and** are reachable as `/fdm/jsbsim/…`, which is what the
    // animations read. An alias of the subtree gives both spellings; aircraft
    // Nasal uses the bare one (`getprop("systems/electrical/serviceable")`).
    props_tree.set_alias("/fdm/jsbsim", "/");
    if let Some(rt) = nasal.as_mut() {
        props_tree = rt.tree_clone();
    }
    if let Some(file) = &args.props_file {
        match std::fs::read_to_string(file) {
            Ok(text) => match props_tree.load_xml(&text, "/") {
                Ok(n) => log::info!(
                    "properties da {}: {n} nodi (replay di una sessione FG)",
                    file.display()
                ),
                Err(e) => log::warn!("{}: {e}", file.display()),
            },
            Err(e) => log::warn!("{}: {e}", file.display()),
        }
    }
    // The aircraft's JSBSim model declares its own state (commands, integrators,
    // instrument outputs): in FG those nodes exist as soon as the FDM is loaded
    // and the animations read them. Created here, before the FG snapshot and the
    // `--prop` overrides, because those are authoritative (C121).
    // Path -> declared value: the tree gets them, and the FDM seed skips them
    // (JSBSim creates its own subtree: sending those paths back as
    // `--property` made it abort, and they ate the 900-entry seed budget).
    let mut declared: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    // How many engines the JSBSim model has: FG publishes one
    // `/engines/engine[i]/…` group per engine (`FGJSBsim::Run()`), and the
    // model's own tables read some of those paths **absolutely** (C155).
    let mut engine_count = 0usize;
    if let Some(xml) = &args.aircraft {
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml));
        if let Some(model) = fg_sim::jsbsim::model_xml_for(xml, &root) {
            let mut systems = vec![root.join("Systems")];
            if let Some(fg) = &fgdata {
                systems.push(fg.join("Aircraft/Generic/JSBSim/Systems"));
            }
            declared = fg_sim::jsbsim::declared_properties(&model, &systems)
                .into_iter()
                .collect();
            engine_count = fg_sim::jsbsim::engine_count(&model, &systems);
            if engine_count > 1 {
                log::info!(
                    "FDM: {engine_count} motori nel modello: /engines/engine[0..{}] come in FG",
                    engine_count - 1
                );
            }
            let before = props_tree.flatten().len();
            for (path, value) in &declared {
                props_tree.set(path, fg_props::PropValue::Float(*value));
            }
            log::info!(
                "FDM: {} proprietà dichiarate da {} (albero {before} -> {}, +{})",
                declared.len(),
                model
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                props_tree.flatten().len(),
                props_tree.flatten().len() - before
            );
        }
    }
    fg_assets::prop_bridge::overlay(&mut props_tree, &props);
    // Senza FG e senza FDM non c'è nessuno che dica "sei a terra, carrello
    // giù": si semina lo stato parcheggiato (solo i valori mancanti).
    if args.fg.is_none() && args.jsbsim.is_none() {
        seed_parked_state(&mut props_tree);
    }
    // Gli override `--prop` sono l'ultima parola: si controlla che siano
    // davvero nell'albero che leggono le animazioni (un path sbagliato qui
    // sembra "l'animazione non funziona").
    for p in &args.prop {
        if let Some((path, value)) = p.split_once('=') {
            let path = fg_scene::props::normalize_path(path.trim());
            log::info!(
                "override {path} = {} (nell'albero: {:?})",
                value.trim(),
                props_tree.get(&path)
            );
        }
    }
    // Standalone (senza FG) la livrea scelta in `/sim/<aereo>/liveries/active/id`
    // non arriva mai in `active/*`: lo fa il listener di `set_livery.nas`, che
    // scatta solo quando l'id *cambia*, cosa che in FG succede scegliendo la
    // livrea dal menù. Qui si copia il catalogo al posto suo (C72).
    if args.fg.is_none() {
        for base in livery_catalogs(&props_tree) {
            let active = format!("{base}/active/livery_001");
            if props_tree.get(&active).is_none() {
                if let Some(id) = fg_assets::livery::activate_livery_catalog(&mut props_tree, &base)
                {
                    log::info!("livery: senza FG, attivata la livrea {id} del catalogo {base}");
                }
            }
        }
    }
    log::debug!(
        "proprietà per le animazioni: {}",
        props_tree.flatten().len()
    );

    // `<submodels>`: oggetti generati dall'aereo (proiettili, paracadute…).
    let mut submodels = match &args.aircraft {
        Some(xml) if !args.no_submodels => {
            let root = args
                .aircraft_root
                .clone()
                .unwrap_or_else(|| default_aircraft_root(xml));
            args.set
                .clone()
                .or_else(|| fg_assets::nasal_host::find_set_file(&root))
                .map(|set_file| {
                    fg_assets::submodels::Submodels::parse_from_file(
                        &set_file,
                        &root,
                        std::slice::from_ref(&root),
                    )
                })
                .unwrap_or_default()
        }
        _ => fg_assets::submodels::Submodels::default(),
    };
    if !submodels.is_empty() {
        log::info!("submodels: {} definizioni", submodels.defs.len());
    }

    if let Some(file) = &args.save_props {
        let text = fg_assets::nasal_host::write_properties(&props_tree, props_tree.root());
        match std::fs::write(file, text) {
            Ok(()) => log::info!(
                "properties salvate in {} ({} valori)",
                file.display(),
                props_tree.flatten().len()
            ),
            Err(e) => log::warn!("{}: {e}", file.display()),
        }
    }

    // 2. models: aircraft XML with a live animation plan, and/or a single AC3D.
    // Filtro di caricamento (skip/only): un solo posto in cui si decide quali
    // parti dell'aereo esistono. `--only*` è lo strumento di debug per oggetto
    // (C95): si guarda un pezzo solo, senza toccare gli XML dell'aereo.
    let filter = fg_assets::ModelFilter {
        skip: args.skip.clone(),
        only: args.only.clone(),
        skip_object: args.skip_object.clone(),
        only_object: args.only_object.clone(),
    };
    if filter.is_only() {
        log::info!(
            "only: paths {:?}, objects {:?} (skip: paths {:?}, objects {:?})",
            args.only,
            args.only_object,
            args.skip,
            args.skip_object
        );
    }
    let mut live: Option<fg_assets::live::LiveModel> = None;
    let mut ac_scene: Option<Scene> = None;
    let mut have_model = false;
    if let Some(xml) = &args.aircraft {
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml));
        if args.bake_anim {
            ac_scene = Some(
                fg_assets::load_aircraft_model(xml, &root, &filter, &props_tree)
                    .with_context(|| format!("aereo {}", xml.display()))?,
            );
        } else {
            live = Some(
                fg_assets::load_aircraft_live(xml, &root, &filter)
                    .with_context(|| format!("aereo {}", xml.display()))?,
            );
        }
        have_model = true;
    }
    if args.dump_picks {
        if let Some(l) = live.as_ref() {
            let picks = l.picks();
            let mut hit = 0usize;
            for scope in picks {
                let p = &scope.pick;
                for a in &p.actions {
                    hit += 1;
                    let what: Vec<String> = a
                        .press
                        .iter()
                        .map(|b| {
                            format!(
                                "{}({}{})",
                                b.command,
                                b.arg("property").unwrap_or("-"),
                                b.arg("value")
                                    .map(|v| format!(" = {v}"))
                                    .unwrap_or_default()
                            )
                        })
                        .collect();
                    log::info!(
                        "PICK button={} repeatable={} interval={:.2}s meshes={}..{} objects={:?} -> {}",
                        a.button,
                        a.repeatable,
                        a.interval_sec,
                        scope.first,
                        scope.end,
                        p.objects,
                        what.join(", ")
                    );
                    if hit >= 400 {
                        break;
                    }
                }
            }
            log::info!(
                "PICK {} <pick> animations, {hit} actions, {} with a condition, {} marked invisible",
                picks.len(),
                picks.iter().filter(|s| s.pick.condition.is_some()).count(),
                picks.iter().filter(|s| !s.pick.visible).count()
            );
            // Knobs and sliders (C103): same idea, drag instead of click.
            let knobs = l.knobs();
            for (i, scope) in knobs.iter().enumerate() {
                let k = &scope.knob;
                let list = |name: &str, b: &[fg_assets::menu::Binding]| {
                    if b.is_empty() {
                        return String::new();
                    }
                    format!(
                        " {name}=[{}]",
                        b.iter()
                            .map(|x| format!(
                                "{}({}{})",
                                x.command,
                                x.arg("property").unwrap_or("-"),
                                x.arg("value")
                                    .map(|v| format!(" = {v}"))
                                    .unwrap_or_default()
                            ))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                log::info!(
                    "KNOB #{i} meshes={}..{} objects={:?} drag={}{}{}{}{}{}{}",
                    scope.first,
                    scope.end,
                    k.objects,
                    if k.drag_vertical.unwrap_or(false) {
                        "vertical"
                    } else {
                        "horizontal"
                    },
                    list("action", &k.action),
                    list("increase", &k.increase),
                    list("decrease", &k.decrease),
                    list("release", &k.release),
                    list("hover", &k.hover),
                    list("shift", &k.shift_action)
                );
            }
            log::info!(
                "KNOB {} <knob>/<slider> animations, {} with a condition, {} marked invisible",
                knobs.len(),
                knobs.iter().filter(|s| s.knob.condition.is_some()).count(),
                knobs.iter().filter(|s| !s.knob.visible).count()
            );
            return Ok(());
        }
        bail!("--dump-picks richiede --aircraft");
    }

    if let Some(ac) = &args.ac {
        ac_scene = Some(
            fg_assets::load_ac3d(ac).with_context(|| format!("caricamento {}", ac.display()))?,
        );
        have_model = true;
    }

    if let Some(l) = live.as_ref() {
        let lights = l.lights(&props_tree);
        let on = lights.iter().filter(|(_, i)| *i > 0.01).count();
        log::info!(
            "luci procedurali: {} dichiarate, {} accese ({} spot, {} point){}",
            l.light_count(),
            on,
            lights
                .iter()
                .filter(|(l, i)| *i > 0.01 && l.kind == fg_assets::lights::LightKind::Spot)
                .count(),
            lights
                .iter()
                .filter(|(l, i)| *i > 0.01 && l.kind == fg_assets::lights::LightKind::Point)
                .count(),
            lights
                .iter()
                .filter(|(_, i)| *i > 0.01)
                .take(4)
                .map(|(l, i)| format!("{}={i:.2}", l.name))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }

    // Viste FG (`/sim/view[n]` dall'XML dell'aereo, C80): la vista scelta viene
    // scritta in `/sim/current-view/*` **prima** di valutare le animazioni, così
    // i gate su `internal` (parti esterne, luci di cabina) si comportano come FG.
    let views = fg_assets::views::parse(&props_tree);
    if !views.is_empty() {
        if let Some(number) = args.view {
            props_tree.set(
                "/sim/current-view/view-number",
                fg_props::PropValue::Int(i64::from(number)),
            );
        }
        if let Some(view) = fg_assets::views::current(&views, &props_tree) {
            fg_assets::views::apply(&view, &mut props_tree);
            log::info!(
                "vista {} «{}»: internal={} offset={:?} fov={:.0}° ({} viste dichiarate: {})",
                view.number,
                view.name,
                view.internal,
                view.offset,
                view.fov_deg,
                views.len(),
                views
                    .iter()
                    .map(|v| format!("{}:{}", v.number, if v.internal { "int" } else { "ext" }))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    } else {
        log::warn!("nessuna vista /sim/view[n] nel modello: camera orbitale");
    }

    // Diagnostica dei gate: una `<condition>` su una proprietà che non esiste
    // vale "falso" e nasconde il suo pezzo — è la causa più comune dei
    // "pannelli che non compaiono" (C76).
    if let Some(l) = live.as_ref() {
        let missing: Vec<String> = l
            .condition_paths()
            .into_iter()
            .filter(|path| props_tree.get(path).is_none())
            .collect();
        if !missing.is_empty() {
            log::warn!(
                "animazioni: {} proprietà di condizione assenti (i pezzi gated restano nascosti): {}",
                missing.len(),
                missing
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    // Superfici Canvas (collimatori, display): il loro contenuto lo dipinge
    // Nasal, che non abbiamo; le si disegna come **vetro** con lo sfondo della
    // Canvas invece di lasciarle bianche (C89).
    if let Some(xml) = &args.aircraft {
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml));
        let placements = fg_assets::canvas::scan_aircraft(&root);
        if !placements.is_empty() {
            let mut applied = 0usize;
            let cache = cache_dir().join("canvas");
            if let Some(l) = live.as_mut() {
                for mesh in &mut l.scene.meshes {
                    let Some(p) = placements.iter().find(|p| p.object == mesh.name) else {
                        continue;
                    };
                    // Contenuto della Canvas (immagini dichiarate dallo script):
                    // se c'è, diventa la texture dell'oggetto (C96).
                    if !p.layers.is_empty() {
                        match fg_assets::canvas::compose(&root, &cache, p) {
                            Ok(png) => {
                                mesh.texture = Some(png);
                                // l'alpha sta **nella texture** (sfondo + croce):
                                // moltiplicarla per l'opacità dello sfondo la
                                // renderebbe invisibile (0,2 × 0,2)
                                mesh.material.opacity = 1.0;
                            }
                            Err(e) => log::warn!("canvas {}: {e:#}", p.object),
                        }
                    } else {
                        mesh.material.opacity = p.background[3].clamp(0.02, 1.0);
                    }
                    mesh.blend = fg_scene::Blend::Alpha;
                    applied += 1;
                }
            }
            log::info!(
                "canvas: {} superfici dichiarate dagli script dell'aereo, {applied} rese vetro ({}…)",
                placements.len(),
                placements
                    .iter()
                    .take(3)
                    .map(|p| p.object.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }

    // F2: livery before upload; the animation plan is evaluated afterwards.
    if let Some(xml) = &args.aircraft {
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml));
        // 1. il meccanismo di FG: `<animation><type>material</type>` con
        //    `<texture-prop>` (C71). Vale per ogni aereo che dichiara la livrea
        //    nel modello (c172p e compagnia).
        let model_dir = xml.parent().unwrap_or(&root).to_path_buf();
        if let Some(l) = live.as_mut() {
            let n = l.apply_textures(&props_tree, &model_dir, &root);
            if n > 0 {
                log::info!("livery XML: {n} texture impostate da <texture-prop>");
            }
        }
        // 2. il sistema Canvas del G91 (set_livery.nas): livery_001/002 +
        //    dirty + simboli composti in un PNG, in cache (C71).
        let l1 = get_text(&props, "/sim/G91/liveries/active/livery_001");
        let l2 = get_text(&props, "/sim/G91/liveries/active/livery_002");
        let layers_001 = canvas_layers(&props_tree, "001");
        let layers_002 = canvas_layers(&props_tree, "002");
        let cache = cache_dir();
        let n = match (live.as_mut(), ac_scene.as_mut()) {
            (Some(l), _) => fg_assets::livery::apply_canvas_livery(
                &mut l.scene,
                &root,
                &cache,
                &layers_001,
                &layers_002,
            )
            .unwrap_or_else(|e| {
                log::warn!("livery Canvas non applicata ({e:#})");
                0
            }),
            (None, Some(s)) => {
                fg_assets::livery::apply_canvas_livery(s, &root, &cache, &layers_001, &layers_002)
                    .unwrap_or_else(|e| {
                        log::warn!("livery Canvas non applicata ({e:#})");
                        0
                    })
            }
            _ => 0,
        };
        if n == 0 {
            // Nessun dato Canvas (niente Nasal, istantanea vecchia): resta la
            // rimappatura dei placeholder del G91.
            let n = match (live.as_mut(), ac_scene.as_mut()) {
                (Some(l), _) => fg_assets::livery::apply_livery(&mut l.scene, &root, l1, l2),
                (None, Some(s)) => fg_assets::livery::apply_livery(s, &root, l1, l2),
                _ => 0,
            };
            log::info!("livery: rimappatura dei placeholder, {n} texture (001={l1:?} 002={l2:?})");
        }
    }

    let empty_scene = Scene::new();
    let models: &Scene = match (&live, &ac_scene) {
        (Some(l), _) => &l.scene,
        (None, Some(s)) => s,
        _ => &empty_scene,
    };
    // baricentro e raggio del modello (spazio modello): servono alle viste
    // chase per mettere l'occhio fuori dalla fusoliera (C82/C87)
    let model_center = models.bounds.center();
    let model_radius = models.bounds.radius();
    // Sonda ID-oggetto: metadati delle mesh raccolti ora, perché dopo il render
    // `live` è già stato prestato mutabile e `models` non è più accessibile.
    let mesh_info: Vec<(String, fg_scene::Blend, f32, String, Option<String>)> =
        if args.probe_objects {
            models
                .meshes
                .iter()
                .map(|m| {
                    (
                        m.name.clone(),
                        m.blend,
                        m.material.opacity,
                        m.material.name.clone(),
                        m.texture
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .map(str::to_string),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };

    if args.dump_meshes {
        let mut list: Vec<_> = models.meshes.iter().collect();
        list.sort_by_key(|m| std::cmp::Reverse(m.indices.len()));
        for m in list.iter().take(5000) {
            log::info!(
                "MESH {:8} tris {:5} {:?} mat={:?} diffuse=({:.2},{:.2},{:.2}) emiss=({:.2},{:.2},{:.2}) op={:.2} shadow={} 2sided={} bounds {:?}..{:?} {}",
                m.indices.len() / 3,
                m.name,
                m.blend,
                m.material.name,
                m.material.diffuse[0],
                m.material.diffuse[1],
                m.material.diffuse[2],
                m.material.emissive[0],
                m.material.emissive[1],
                m.material.emissive[2],
                m.material.opacity,
                m.casts_shadow,
                m.double_sided,
                m.bounds().min,
                m.bounds().max,
                m.texture
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("no-tex")
            );
        }
        return Ok(());
    }

    if have_model {
        let alpha = models
            .meshes
            .iter()
            .filter(|m| m.blend == fg_scene::Blend::Alpha)
            .count();
        let additive = models
            .meshes
            .iter()
            .filter(|m| m.blend == fg_scene::Blend::Additive)
            .count();
        log::info!(
            "model: {} meshes, {} triangles, transparent {alpha} alpha + {additive} additive, bounds min={:?} max={:?}",
            models.meshes.len(),
            models.triangle_count(),
            models.bounds.min,
            models.bounds.max
        );
    }

    // F2: the aircraft stays in model space; a per-frame root matrix places it.
    // Vista dell'aereo scelta (`--view N` o `/sim/current-view/view-number`):
    // vale sia per il render offscreen sia per la finestra (C82). La posa
    // dell'aereo si conosce più sotto, quindi il filtro su `placed` è dopo.
    let mut placed: Option<(f64, f64, f64, f64)> = None;
    let mut aircraft_model = Mat4::IDENTITY;
    // Floating origin (C97): the scene is shifted in f64 **close to the camera**
    // before becoming f32. At 1,300 m the f32 step is 0.12 mm, i.e. the
    // thickness of the engraved panel layers: without this, moving the camera
    // reshuffles their depth comparison (the "noise").
    let mut shift: [f64; 3] = [0.0; 3];
    if sim_state.is_some() || args.at.is_some() {
        if !have_model {
            bail!("--at/--fg richiede --aircraft o --ac");
        }
        let (lat, lon, alt, hdg, pitch, roll) = if let Some(st) = &sim_state {
            (
                st.lat_deg,
                st.lon_deg,
                st.alt_m,
                st.heading_deg,
                st.pitch_deg,
                st.roll_deg,
            )
        } else {
            parse_at6(args.at.as_deref().unwrap_or_default())?
        };
        let origin = origin.ok_or_else(|| {
            anyhow::anyhow!("--at/--fg richiede un --obj con riga '# gbs' (origine ECEF)")
        })?;
        placed = Some((lat, lon, alt, hdg));
        shift = fg_scene::geo::geod_to_scene64(origin, lat, lon, alt);
        aircraft_model =
            fg_scene::geo::placement_matrix(origin, lat, lon, alt, hdg, pitch, roll, shift);
        log::info!(
            "floating origin: scene shifted by ({:.3}, {:.3}, {:.3}) m (tile origin -> aircraft)",
            shift[0],
            shift[1],
            shift[2]
        );
        let at = aircraft_model.transform_point3(models.bounds.center());
        log::info!(
            "aircraft placed at lat={lat:.7} lon={lon:.7} alt={alt:.1} m hdg={hdg:.1} deg pitch={pitch:.1} deg roll={roll:.1} deg (root matrix, scene centre={at:?})"
        );
    }

    // Vista scelta, usata dal render offscreen **e** dalla finestra (C82).
    // La vista si usa **solo se richiesta** (`--view N`): senza, la camera resta
    // quella di sempre (orbita/chase), come prima di C80 (C94).
    let aircraft_view = if args.view.is_some() && !models.is_empty() {
        fg_assets::views::current(&views, &props_tree)
    } else {
        None
    };
    // Senza vista della camera (orbita/`--focus`) i tre offset del punto di vista
    // devono stare a zero: `views::apply` ci ha messo quelli della vista *current*
    // del modello (view 0) e la camera orbitale li applicava come pan, spostandosi
    // di ~2,7 m all'avvio (C122 bis). Poi gli override `--prop` restano l'ultima
    // parola, altrimenti `--prop /sim/current-view/x-offset-m=0.2` verrebbe
    // ignorato senza dirlo.
    if aircraft_view.is_none() {
        fg_assets::views::reset_offset(&mut props_tree, None);
    }
    for p in &args.prop {
        let Some((path, value)) = p.split_once('=') else {
            continue;
        };
        let path = fg_scene::props::normalize_path(path.trim());
        if path.starts_with("/sim/current-view/") {
            let value = match parse_prop_value(value.trim()) {
                fg_scene::props::PropValue::Bool(b) => fg_props::PropValue::Bool(b),
                fg_scene::props::PropValue::Number(n) => fg_props::PropValue::Float(n),
                fg_scene::props::PropValue::Text(s) => fg_props::PropValue::String(s.into()),
            };
            props_tree.set(&path, value);
        }
    }

    // Properties to publish in `/fdm/jsbsim/**` from the FDM (C93/C106).
    //
    // **Every** property the animations read, not just the `<condition>` ones:
    // a `<translate>`/`<rotate>` driven by a JSBSim value that we never publish
    // stays at its default, so the part either does not move or moves only when
    // something else happens to touch it - the "jerky moving objects" report.
    // The FDM is authoritative for these paths, so they are fetched even when the
    // tree already has a (stale) value.
    // (computed here: both the probe and the live bridge use the list)
    // Cartella dell'aereo (per leggere cosa i suoi script chiedono all'FDM).
    let aircraft_dir = args.aircraft.as_ref().map(|xml| {
        args.aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(xml))
    });
    let fdm_paths: Vec<String> = {
        let mut paths: Vec<String> = live
            .as_ref()
            .map(|l| {
                let mut all = l.condition_paths();
                all.extend(l.animation_paths());
                all
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.starts_with("/fdm/jsbsim/"))
            .map(|p| p.trim_start_matches("/fdm/jsbsim/").to_string())
            .collect();
        // **Ciò che leggono gli script dell'aereo.** Le animazioni dichiarano le
        // proprietà JSBSim che disegnano; il Nasal dell'aereo ne legge altre che
        // nessuna animazione tocca (`propulsion/engine/n1|n2` per la macchina a
        // fasi dell'avviamento, le tensioni dei bus, …). Se non le pubblichiamo,
        // `getprop` torna `nil` e la regia si ferma: si raccolgono dai sorgenti.
        for path in aircraft_dir
            .as_deref()
            .map(nasal_fdm_reads)
            .unwrap_or_default()
        {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        // Le tensioni dei bus: non le legge nessuna animazione, ma le legge
        // l'impianto elettrico dell'aereo (e da lì gli strumenti: senza tensione
        // i giroscopi restano in bandiera). Si pubblicano solo se il modello le
        // calcola davvero.
        for i in 0..3 {
            let path = format!("systems/electric/bus[{i}]/V");
            if declared.contains_key(&format!("/fdm/jsbsim/{path}")) && !paths.contains(&path) {
                paths.push(path);
            }
        }
        // The engine mirror (C155): the values FG copies onto
        // `/engines/engine[i]/…` come from these JSBSim properties, so they have
        // to travel in the stream (and therefore be classified).
        for path in fg_sim::jsbsim::engine_source_paths(engine_count) {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        // `/gui/…` is the **scripts'** presentation state (the engine-start
        // message is a string): publishing it from the FDM overwrites that string
        // with the model's numeric 0 on every frame. C152 removed the seed, this
        // is the same rule for the stream.
        paths.retain(|path| !path.contains("/gui/"));
        paths.sort();
        paths.dedup();
        paths
    };
    if !fdm_paths.is_empty() {
        log::info!(
            "FDM: {} proprietà /fdm/jsbsim da pubblicare: {}…",
            fdm_paths.len(),
            fdm_paths
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // C73: fisica da **JSBSim in un processo a parte**, senza FlightGear.
    let mut fdm: Option<fg_sim::jsbsim::Jsbsim> = None;
    // Where the learned rate classes are cached (C107), for the window bridge.
    let mut classes_path: Option<PathBuf> = None;
    // True when this run has to measure the split (no cache yet, or
    // `--reclassify`): the stream then carries everything and the bridge learns.
    let mut learning = false;
    // Per-frame smoothing of the displayed values, from the rate classes (C109).
    let mut visual: Option<interact::VisualFilter> = None;
    if let Some(binary) = &args.jsbsim {
        let xml = args
            .aircraft
            .clone()
            .ok_or_else(|| anyhow::anyhow!("--jsbsim richiede --aircraft (modello XML)"))?;
        let root = args
            .aircraft_root
            .clone()
            .unwrap_or_else(|| default_aircraft_root(&xml));
        // Same pose as the model: the first packet must not teleport the
        // aircraft. JSBSim places the **CG**, so a parked aircraft starts at
        // `terrain + gear_height` (C99).
        let (lat, lon, alt, hdg) = placed.unwrap_or((47.25883477, 11.33097876, 584.5, 80.0));
        let rest = if args.gear_height_m > 0.0 {
            args.gear_height_m
        } else {
            // Model geometry: the lowest point of the loaded pose. Rotating the
            // aircraft cannot change a model-space Z, so this survives heading.
            (-models.bounds.min.z) as f64
        };
        // The ground JSBSim must use is the elevation of the **runway we draw**,
        // read from the terrain mesh under the aircraft: a nominal altitude makes
        // the whole aircraft float above (or sink under) the visible surface
        // (C99).
        let ground_alt = match origin {
            Some(o) if !terrain_scene.is_empty() => {
                let anchor = fg_scene::geo::geod_to_scene64(o, lat, lon, alt);
                // The terrain scene is *not* shifted: frame origin = unshifted
                // anchor, query point (0, 0).
                let frame = fg_scene::ground::LocalFrame::from_geod(
                    Vec3::new(anchor[0] as f32, anchor[1] as f32, anchor[2] as f32),
                    lat,
                    lon,
                );
                fg_scene::ground::ground_height_near(&terrain_scene, &frame, 0.0, 0.0, 4.0)
                    .map(|h| alt + f64::from(h))
            }
            _ => None,
        };
        let mut initial = fg_sim::jsbsim::Initial::parked(lat, lon, alt, hdg);
        match ground_alt {
            Some(g) => {
                log::info!(
                    "FDM: ground from the drawn runway: {g:.2} m (reference {alt:.2} m, {:.2} m above the ground, gear height {rest:.2} m)",
                    alt - g
                );
                initial = initial.with_terrain(g);
            }
            None => {
                log::info!(
                    "FDM: no terrain under the aircraft, using the nominal {alt:.2} m + gear {rest:.2} m"
                );
                initial = initial.with_rest_height(rest);
            }
        }
        // Rate classes (C107): split the animated properties into three streams
        // by their measured rate of change. JSBSim's `<output>` list is fixed at
        // start, so the cached split is applied here and learned on the first run.
        let aircraft_name = xml
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("aircraft")
            .to_string();
        let aircraft_classes = fg_sim::jsbsim::classes_path_for(&aircraft_name, args.stream_port);
        classes_path = Some(aircraft_classes.clone());
        let classes_path = aircraft_classes;
        let cached = if args.reclassify {
            let _ = std::fs::remove_file(&classes_path);
            None
        } else {
            std::fs::read_to_string(&classes_path)
                .ok()
                .and_then(|text| fg_sim::rates::Classes::from_json(&text))
        };
        // A cached split is usable only when it carries **every** path this run
        // asks for: a path added later (a new animation, a property the
        // aircraft's own Nasal reads) would otherwise never be streamed —
        // `getprop` returns `nil` and whatever it drives stops silently (C155).
        let cached = cached.filter(|classes| {
            let covered = classes.covers(&fdm_paths);
            if !covered {
                log::info!(
                    "FDM: cached rate split misses {} of {} paths, learning again",
                    fdm_paths
                        .iter()
                        .filter(|p| classes.level_of(p).is_none())
                        .count(),
                    fdm_paths.len()
                );
            }
            covered
        });
        learning = args.reclassify || cached.is_none();
        visual = cached.as_ref().map(|c| {
            let filter = interact::VisualFilter::from_classes(c, args.fdm_rate.max(1));
            log::info!(
                "visual: first-order smoothing on {} values (tau 2..120 ms, commands passed through)",
                filter.len()
            );
            filter
        });
        let streams = cached.as_ref().map(|c| {
            let specs = c.streams(args.stream_port, args.fdm_rate.max(1));
            let detail: Vec<String> = specs
                .iter()
                .map(|s| format!("{}@{}({})", s.paths.len(), s.rate_hz, s.port))
                .collect();
            log::info!(
                "FDM: {} rate levels from {}: {}",
                specs.len(),
                classes_path.display(),
                detail.join(" ")
            );
            specs
        });
        let cfg = jsbsim_config(
            &args,
            binary,
            &xml,
            &root,
            &props_tree,
            &declared,
            initial,
            &fdm_paths,
            streams,
        )?;
        log::info!(
            "FDM: avvio JSBSim {} — modello {}, {} proprieta' di default, UDP {} / comandi TCP {}",
            cfg.binary.display(),
            cfg.aircraft_name,
            cfg.seed.len(),
            cfg.fdm_port,
            cfg.ctrl_port
        );
        match fg_sim::jsbsim::Jsbsim::start(&cfg, std::time::Duration::from_secs(20)) {
            Ok(mut started) => {
                log::info!(
                    "FDM: root {} (log {})",
                    started.root().display(),
                    started.log_path().display()
                );
                if let Some(seconds) = args.fdm_seconds {
                    run_fdm_probe(&mut started, seconds, &fdm_paths)?;
                    return Ok(());
                }
                fdm = Some(started);
            }
            // The FDM feeds the animations, it is not the render: a model whose
            // systems read properties only FlightGear itself creates (the MD-11
            // reads `/gear/gear[n]/wow`, `sim-time-sec`, …) would otherwise
            // cost the whole picture. Say why, loudly, and draw it anyway.
            Err(e) if !args.jsbsim_required => {
                log::warn!(
                    "FDM: JSBSim non avviato per {} — animazioni ferme",
                    cfg.aircraft_name
                );
                log::warn!("FDM: {e:#}");
                log::warn!(
                    "FDM: modello {} (passa --jsbsim-required perche' sia un errore)",
                    cfg.model_xml.display()
                );
            }
            Err(e) => return Err(e).with_context(|| "avvio di JSBSim"),
        }
    }

    let mut bounds = terrain_scene.bounds;
    bounds.union(&models.bounds);
    // Inquadratura: con una selezione attiva è il **pezzo**, non la scena (il
    // caso d'uso del debug sono oggetti di pochi centimetri). Copia: `models`
    // resta in prestito mentre più avanti serve `live` mutabile.
    let frame_bounds = if filter.is_only() && !models.is_empty() {
        models.bounds
    } else {
        bounds
    };

    if terrain_scene.is_empty() && models.is_empty() {
        bail!("nessuna scena: specifica --aircraft, --ac o --obj");
    }

    let mesh_count = terrain_scene.meshes.len() + models.meshes.len();
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    log::info!(
        "scene: {} mesh, {} vertici, {} triangoli, {} materiali; bounds min={:?} max={:?} origin_ecef={:?} ({:.1} ms)",
        mesh_count,
        terrain_scene.vertex_count() + models.vertex_count(),
        terrain_scene.triangle_count() + models.triangle_count(),
        terrain_scene
            .meshes
            .iter()
            .chain(models.meshes.iter())
            .map(|m| &m.material.name)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        bounds.min,
        bounds.max,
        origin.or(terrain_scene.origin_ecef),
        load_ms
    );

    let t1 = Instant::now();
    let mut renderer = Renderer::new_offscreen(args.width, args.height)?;
    renderer.probe_ids = args.probe_objects;
    log::info!(
        "renderer pronto in {:.1} ms",
        t1.elapsed().as_secs_f64() * 1000.0
    );

    let t2 = Instant::now();
    let terrain_gpu = if terrain_scene.is_empty() || args.no_terrain {
        None
    } else {
        Some(renderer.upload(&terrain_scene)?)
    };
    let aircraft_gpu = if models.is_empty() {
        None
    } else {
        Some(renderer.upload(models)?)
    };
    log::info!(
        "upload: {} mesh, {} triangoli ({:.1} ms)",
        terrain_gpu.as_ref().map_or(0, |s| s.meshes.len())
            + aircraft_gpu.as_ref().map_or(0, |s| s.meshes.len()),
        terrain_gpu.as_ref().map_or(0, |s| s.triangle_count())
            + aircraft_gpu.as_ref().map_or(0, |s| s.triangle_count()),
        t2.elapsed().as_secs_f64() * 1000.0
    );

    // F2: first animation evaluation for the loaded property snapshot.
    let mut anim_models: Vec<MeshPose> = Vec::new();
    let mut anim_visible: Vec<bool> = Vec::new();
    if let Some(anim) = live.as_mut() {
        let stats = anim.evaluate(&props_tree, 0.0, &mut anim_models, &mut anim_visible);
        log::info!(
            "anim: {} ops, {} mesh posate, {} oggetti nascosti",
            anim.animation_count(),
            stats.transformed,
            stats.hidden
        );
        // Quali pezzi restano nascosti: "manca mezzo aereo" si diagnostica solo
        // con i nomi in chiaro (una `<condition>` falsa nasconde il pezzo).
        log::debug!(
            "oggetti nascosti: {}",
            anim.scene
                .meshes
                .iter()
                .enumerate()
                .filter(|(i, _)| !anim_visible.get(*i).copied().unwrap_or(true))
                .map(|(_, m)| m.name.as_str())
                .take(60)
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(gpu) = aircraft_gpu.as_ref() {
            renderer.update_mesh_state(gpu, &anim_models)?;
        }
        // Controllo di appoggio (R1): il punto più basso del modello deve stare
        // sulla quota del terreno sotto l'aereo. È la misura che dice, senza
        // guardare uno screenshot, se l'aereo affonda o galleggia.
        if let Some((lat, lon, _, _)) = placed
            && !terrain_scene.is_empty()
        {
            log_grounding(
                &terrain_scene,
                &anim.scene,
                &anim_models,
                &anim_visible,
                aircraft_model,
                GroundCheck {
                    at_geod: (lat, lon),
                    // The model is drawn in shifted coordinates (C97), the terrain
                    // is not: without the shift the check measures 1.3 km away.
                    shift,
                    // `--only` loads a single piece: no wheels, nothing to
                    // check (the lowest mesh is whatever the piece is).
                    reduced: !args.skip.is_empty()
                        || !args.skip_object.is_empty()
                        || filter.is_only(),
                    only: args.grounding_filter.as_deref(),
                },
            );
        }
        if let Some(filter) = &args.dump_anim {
            for (i, (m, mesh)) in anim_models.iter().zip(anim.scene.meshes.iter()).enumerate() {
                if mesh.name.contains(filter.as_str()) {
                    log::info!(
                        "MATRIX {} ops={} name={} m={:?}",
                        i,
                        anim.parts[i].ops.len(),
                        mesh.name,
                        m.model.to_cols_array()
                    );
                }
            }
            let mut rows: Vec<_> = anim_models
                .iter()
                .zip(anim.scene.meshes.iter())
                .map(|(m, mesh)| {
                    let t = m.model.to_cols_array();
                    (
                        Vec3::new(t[12], t[13], t[14]).length(),
                        mesh.indices.len() / 3,
                        t[12],
                        t[13],
                        t[14],
                        mesh.name.clone(),
                    )
                })
                .collect();
            rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            for (dist, tris, x, y, z, name) in rows.iter().take(40) {
                log::info!("ANIM tris={tris:6} t=({x:7.2},{y:7.2},{z:7.2}) |t|={dist:7.2} {name}");
            }
            for (dist, tris, x, y, z, name) in rows.iter().skip(40) {
                log::debug!("ANIM tris={tris:6} t=({x:7.2},{y:7.2},{z:7.2}) |t|={dist:7.2} {name}");
            }
            return Ok(());
        }
    }

    // Window mode: winit + wgpu surface, orbit camera around the aircraft.
    if args.window || args.out.is_none() {
        let (center, radius, enu, yaw) = if let Some(st) = &sim_state {
            let origin = origin.ok_or_else(|| {
                anyhow::anyhow!("--window con --fg richiede --obj con origine ECEF")
            })?;
            let center = fg_scene::geo::geod_to_scene_shifted(
                origin,
                shift,
                st.lat_deg,
                st.lon_deg,
                st.alt_m + 2.0,
            );
            let (e, n, u) = fg_scene::geo::enu_basis(st.lat_deg, st.lon_deg);
            let enu = (
                Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32),
                Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32),
                Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32),
            );
            let yaw = if args.follow {
                (st.heading_deg as f32) + 180.0
            } else {
                args.yaw
            };
            (
                Some(center),
                if args.distance_m > 0.0 {
                    args.distance_m
                } else {
                    30.0
                },
                Some(enu),
                yaw,
            )
        } else if let Some((lat, lon, alt, hdg)) = placed {
            let origin = origin.ok_or_else(|| {
                anyhow::anyhow!("--window con --at richiede --obj con origine ECEF")
            })?;
            let center = fg_scene::geo::geod_to_scene_shifted(origin, shift, lat, lon, alt + 2.0);
            let (e, n, u) = fg_scene::geo::enu_basis(lat, lon);
            let enu = (
                Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32),
                Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32),
                Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32),
            );
            let yaw = if args.follow {
                hdg as f32 + 180.0
            } else {
                args.yaw
            };
            (
                Some(center),
                if args.distance_m > 0.0 {
                    args.distance_m
                } else {
                    30.0
                },
                Some(enu),
                yaw,
            )
        } else if let Some(focus) = &args.focus {
            let (lat, lon, alt) = parse_geod(focus)?;
            let origin = origin.ok_or_else(|| {
                anyhow::anyhow!("--window con --focus richiede --obj con origine ECEF")
            })?;
            let center = fg_scene::geo::geod_to_scene_shifted(origin, shift, lat, lon, alt);
            let (e, n, u) = fg_scene::geo::enu_basis(lat, lon);
            let enu = (
                Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32),
                Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32),
                Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32),
            );
            (
                Some(center),
                if args.distance_m > 0.0 {
                    args.distance_m
                } else {
                    40.0
                },
                Some(enu),
                args.yaw,
            )
        } else {
            (None, 0.0, None, args.yaw)
        };
        let view = window::View {
            bounds,
            center,
            radius,
            enu,
            yaw,
            pitch: args.pitch,
            zoom: args.zoom,
        };
        let light = sim_state
            .as_ref()
            .and_then(|st| sun_light_dir(&props, st.lat_deg, st.lon_deg));
        // The window keeps its own handle to FG's httpd: a click is *replayed*
        // there (the mirror websocket is read-only), while the reader thread
        // owns the client it polls.
        let fg_write = fg_client.clone();
        let bridge = if let Some(jsb) = fdm.take() {
            let origin_ecef = origin
                .ok_or_else(|| anyhow::anyhow!("--jsbsim richiede un --obj con riga '# gbs'"))?;
            Some(window::LiveBridge::spawn(window::LiveConfig {
                fdm: Some(jsb),
                client: None,
                origin_ecef,
                follow: args.follow,
                props_depth: args.props_depth,
                poll_hz: args.poll_hz,
                ws: None,
                ws_path: args.ws_path.clone(),
                fdm_paths: fdm_paths.clone(),
                fdm_rate_hz: args.fdm_rate.max(1),
                // Only ask for the split when it has to be learned: with a cached
                // split JSBSim already sends the three classes.
                classes_path: learning.then(|| classes_path.clone()).flatten(),
            }))
        } else {
            match (fg_client.take(), origin) {
                (Some(client), Some(origin_ecef)) => {
                    // The websocket mirror is the default: FG pushes the deltas
                    // instead of us re-reading the whole tree (C70). `--live http`
                    // keeps the old polling path for A/B of the two transports.
                    let ws = match args.live.as_str() {
                        "http" => None,
                        "ws" => Some(args.fg.clone().unwrap_or_default()),
                        other => {
                            bail!("--live {other:?}: atteso \"ws\" o \"http\"");
                        }
                    };
                    Some(window::LiveBridge::spawn(window::LiveConfig {
                        fdm: None,
                        client: Some(client),
                        origin_ecef,
                        follow: args.follow,
                        props_depth: args.props_depth,
                        poll_hz: args.poll_hz,
                        ws,
                        ws_path: args.ws_path.clone(),
                        fdm_paths: Vec::new(),
                        fdm_rate_hz: args.fdm_rate.max(1),
                        classes_path: None,
                    }))
                }
                _ => None,
            }
        };
        // Control socket: the launcher's panels write the **live** tree through it.
        let api = api::spawn(args.api_port)?;
        // Everything the mouse can touch, resolved once (a click does not scan
        // 2,700 meshes again).
        let picker = live
            .as_ref()
            .map(|l| pick::Picker::build(&l.scene, l.picks(), l.knobs()));
        let driven = live.as_ref().map(interact::Driven::from_model);
        // Terreno su cui la camera non deve scendere (C120): resta la scena CPU
        // **non** traslata (C97) e la verticale locale dell'aereo. Serve un
        // punto geodetico di riferimento per la verticale: la posa dell'aereo,
        // altrimenti quella del `--focus`.
        let ground_geod = placed
            .map(|(lat, lon, _, _)| (lat, lon))
            .or_else(|| sim_state.as_ref().map(|st| (st.lat_deg, st.lon_deg)))
            .or_else(|| {
                args.focus
                    .as_deref()
                    .and_then(|f| parse_geod(f).ok())
                    .map(|(lat, lon, _)| (lat, lon))
            });
        let ground = match (ground_geod, terrain_scene.is_empty()) {
            (Some((lat, lon)), false) => Some(window::Ground {
                frame: fg_scene::ground::LocalFrame::from_geod(Vec3::ZERO, lat, lon),
                scene: terrain_scene,
            }),
            _ => None,
        };
        return window::run(
            renderer,
            window::WindowScene {
                static_scene: terrain_gpu,
                replay: fg_write.map(interact::FgReplay::spawn),
                visual,
                picker,
                driven,
                aircraft: aircraft_gpu,
                aircraft_model,
                anim: live.take(),
                live: bridge,
                nasal,
                fdm_outputs: fdm_paths.clone(),
                props: props_tree,
                view: aircraft_view.clone(),
                views: views.clone(),
                model_center,
                model_radius,
                light,
                // Il floating origin vale anche in finestra, e **prima** della
                // prima posa live: con `--at` non c'è nessuno snapshot che lo
                // fissi, e terreno e aereo restavano a 1,3 km l'uno dall'altro.
                shift: Some(shift),
                ground,
            },
            view,
            window::StartView {
                width: args.width,
                height: args.height,
                click_at: args.click_at.as_deref().and_then(|spec| {
                    let v: Vec<f32> = spec
                        .split(',')
                        .filter_map(|p| p.trim().parse::<f32>().ok())
                        .collect();
                    match v.len() {
                        2 => Some((v[0], v[1], 0.0, 0.0, 0)),
                        4 => Some((v[0], v[1], v[2], v[3], 0)),
                        5 => Some((v[0], v[1], v[2], v[3], v[4] as u32)),
                        _ => None,
                    }
                }),
                look_yaw: args.look_yaw,
                look_pitch: args.look_pitch,
                api,
            },
        );
    }

    let Some(out) = args.out else {
        bail!("nessuna uscita: usa --out file.png oppure --window");
    };

    let aspect = args.width as f32 / args.height as f32;
    // Vista dell'aereo (C80): se la vista scelta è `internal`/`from-model`, la
    // camera sta **nel modello**, con gli offset di `G91-views.xml`.
    let mut camera = if let Some(v) = &aircraft_view {
        // Stessa camera della finestra (cabina **o** chase): una sola
        // implementazione, così le viste si comportano uguale nei due percorsi.
        // Senza `--at` il modello è all'origine: la verticale locale è la Z di
        // scena (serve all'A/B sulla precisione vicino/lontano dall'origine).
        let (lat, lon) = placed.map(|(la, lo, _, _)| (la, lo)).unwrap_or((0.0, 0.0));
        let enu = fg_scene::geo::enu_basis(lat, lon);
        let up = Vec3::new(enu.2[0] as f32, enu.2[1] as f32, enu.2[2] as f32);
        window::aircraft_camera(
            v,
            aircraft_model,
            model_center,
            model_radius,
            up,
            aspect,
            args.look_yaw,
            args.look_pitch,
            1.0,
        )
    } else if let Some(view) = &fg_view_state {
        let origin = origin
            .ok_or_else(|| anyhow::anyhow!("--fg-view richiede un --obj con riga '# gbs'"))?;
        let eye = fg_scene::geo::geod_to_scene_shifted(
            origin,
            shift,
            view.lat_deg,
            view.lon_deg,
            view.alt_m,
        );
        // FG exposes `debug/orientation` = mViewOrientation * conj(fsb2sta());
        // bringing back fsb2sta (-0.5, -0.5, 0.5, 0.5) gives the ECEF->camera
        // rotation. glam takes (x, y, z, w).
        let dbg = glam::Quat::from_xyzw(view.quat[1], view.quat[2], view.quat[3], view.quat[0]);
        let fsb2sta = glam::Quat::from_xyzw(-0.5, -0.5, 0.5, 0.5);
        let q = dbg * fsb2sta;
        let forward = q * Vec3::NEG_Z;
        // In FG's stored basis the camera up comes out mirrored; validated
        // against the tower view (forward matches the tower->aircraft heading).
        let up = q * Vec3::Y;
        Camera::look_dir(eye, forward, up, view.fov_deg, aspect, 0.5, 60_000.0)
    } else if let (Some(eye), Some(target)) = (&args.eye, &args.look_at) {
        let origin = origin.ok_or_else(|| {
            anyhow::anyhow!("--eye/--look-at richiedono un --obj con riga '# gbs'")
        })?;
        let (elat, elon, ealt) = parse_geod(eye)?;
        let (tlat, tlon, talt) = parse_geod(target)?;
        let eye = fg_scene::geo::geod_to_scene_shifted(origin, shift, elat, elon, ealt);
        let target = fg_scene::geo::geod_to_scene_shifted(origin, shift, tlat, tlon, talt);
        let (_e, _n, u) = fg_scene::geo::enu_basis(elat, elon);
        let up = Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32);
        // The A/B bench compares against FG: keep the same clip range.
        let dist = (target - eye).length().max(0.1);
        Camera::look_at_fov(
            eye,
            target,
            up,
            args.fov,
            aspect,
            (dist * 0.001).max(0.05),
            (dist * 100.0).max(1.0),
        )
    } else if let Some(st) = &sim_state {
        let origin = origin.ok_or_else(|| {
            anyhow::anyhow!("--fg richiede un --obj con riga '# gbs' (origine ECEF)")
        })?;
        let center = fg_scene::geo::geod_to_scene_shifted(
            origin,
            shift,
            st.lat_deg,
            st.lon_deg,
            st.alt_m + 2.0,
        );
        let (east, north, up) = fg_scene::geo::enu_basis(st.lat_deg, st.lon_deg);
        let east = Vec3::new(east[0] as f32, east[1] as f32, east[2] as f32);
        let north = Vec3::new(north[0] as f32, north[1] as f32, north[2] as f32);
        let up = Vec3::new(up[0] as f32, up[1] as f32, up[2] as f32);
        let h = (st.heading_deg as f32).to_radians();
        let forward = north * h.cos() + east * h.sin();
        let radius = if args.distance_m > 0.0 {
            args.distance_m
        } else {
            35.0
        };
        let eye = if args.follow {
            center - forward * radius + up * args.follow_height_m
        } else {
            let az = args.yaw.to_radians();
            let el = args.pitch.to_radians();
            center
                + (east * (az.cos() * el.cos()) + north * (az.sin() * el.cos()) + up * el.sin())
                    * radius
        };
        Camera::look_at(
            eye,
            center,
            up,
            aspect,
            (radius * 0.01).max(0.05),
            (radius * 100.0).max(1.0),
        )
    } else if let Some(focus) = &args.focus {
        let (lat, lon, alt) = parse_geod(focus)?;
        let origin = origin.ok_or_else(|| {
            anyhow::anyhow!("--focus richiede un --obj con riga '# gbs' (origine ECEF)")
        })?;
        let center = fg_scene::geo::geod_to_scene_shifted(origin, shift, lat, lon, alt);
        let (east, north, up) = fg_scene::geo::enu_basis(lat, lon);
        let east = Vec3::new(east[0] as f32, east[1] as f32, east[2] as f32);
        let north = Vec3::new(north[0] as f32, north[1] as f32, north[2] as f32);
        let up = Vec3::new(up[0] as f32, up[1] as f32, up[2] as f32);
        let az = args.yaw.to_radians();
        let el = args.pitch.to_radians();
        let radius = if args.distance_m > 0.0 {
            args.distance_m
        } else {
            40.0
        };
        let dir = east * (az.cos() * el.cos()) + north * (az.sin() * el.cos()) + up * el.sin();
        let eye = center + dir * radius;
        Camera::look_at(
            eye,
            center,
            up,
            aspect,
            (radius * 0.01).max(0.05),
            (radius * 100.0).max(1.0),
        )
    } else if let Some(center) = &args.center {
        // Banco per pezzo: centro esplicito, così due selezioni diverse si
        // guardano dallo stesso punto (solo `--center x,y,z --radius r`).
        let v: Vec<f32> = center
            .split(',')
            .filter_map(|p| p.trim().parse::<f32>().ok())
            .collect();
        if v.len() != 3 {
            bail!("--center vuole x,y,z (ricevuto {center:?})");
        }
        let c = Vec3::from_array([v[0], v[1], v[2]]);
        let r = if args.radius > 0.0 { args.radius } else { 1.0 };
        log::info!(
            "framing: centre=({:.4},{:.4},{:.4}) radius={r:.4} m (explicit)",
            c.x,
            c.y,
            c.z
        );
        Camera::orbit_around(c, r, aspect, args.yaw, args.pitch, args.zoom)
    } else {
        let c = frame_bounds.center();
        let r = frame_bounds.radius().max(0.1);
        log::info!(
            "framing: centre=({:.4},{:.4},{:.4}) radius={r:.4} m - same view with another selection: --center {:.4},{:.4},{:.4} --radius {r:.4}",
            c.x,
            c.y,
            c.z,
            c.x,
            c.y,
            c.z
        );
        Camera::orbit(&frame_bounds, aspect, args.yaw, args.pitch, args.zoom)
    };
    // C122: lo stesso spostamento del punto di vista della finestra
    // (`/sim/current-view/{x,y,z}-offset-m`), così il panning si può provare e
    // confrontare con FG anche da PNG: `--prop /sim/current-view/x-offset-m=0.2`.
    camera = window::apply_view_offset(
        &camera,
        fg_assets::views::adjust_offset(&props_tree),
        aircraft_view.as_ref().map(|v| v.offset).unwrap_or([0.0; 3]),
    );
    // Da dove guarda la camera: senza questo numero, "la vista non funziona"
    // e "l'aereo è tagliato" restano indovinelli (una lontananza sbagliata si
    // legge subito).
    log::info!(
        "camera: eye=({:.2}, {:.2}, {:.2}) fov={:.1}° near={:.2} far={:.0} raggio modello={:.1} m [{}]",
        camera.eye.x,
        camera.eye.y,
        camera.eye.z,
        camera.fov_deg,
        camera.near,
        camera.far,
        model_radius,
        match &aircraft_view {
            Some(v) => format!(
                "vista {} «{}» chase {:.1} m",
                v.number, v.name, v.chase_distance_m
            ),
            None if filter.is_only() => "orbita sul pezzo (--only)".to_string(),
            None => "orbita/--focus".to_string(),
        }
    );
    // Offscreen `<pick>` (C102) and knob click (C103): the whole path can be
    // verified without a window - pixel -> ray -> handle -> binding -> property
    // (and FDM, with the physics' own read-back).
    if let Some(spec) = &args.pick_at {
        let v: Vec<u32> = spec
            .split(',')
            .filter_map(|p| p.trim().parse::<u32>().ok())
            .collect();
        if v.len() != 2 || v[0] >= args.width || v[1] >= args.height {
            bail!(
                "--pick-at: attesi x,y dentro {}x{}",
                args.width,
                args.height
            );
        }
        let Some(anim) = live.as_mut() else {
            bail!("--pick-at richiede --aircraft");
        };
        let picker = pick::Picker::build(&anim.scene, anim.picks(), anim.knobs());
        let driven = interact::Driven::from_model(anim);
        let (origin, dir) = pick::ray(&camera, args.width, args.height, v[0] as f32, v[1] as f32);
        let hit = picker.hit(
            &anim.scene,
            &anim_models,
            &anim_visible,
            aircraft_model,
            origin,
            dir,
        );
        let Some(target) = hit else {
            bail!(
                "--pick-at {},{}: nessun oggetto cliccabile sotto il pixel",
                v[0],
                v[1]
            );
        };
        let object = picker.targets[target].name.clone();
        // Animation poses before the event: the difference after it is the proof
        // that the control moved (FG's `<rotate>`/`<translate>` on the property).
        let before: Vec<Mat4> = anim_models.iter().map(|p| p.model).collect();
        // The physics lives in this process: the channel is drained right after
        // the event and a read is served synchronously. FlightGear replays go to
        // a thread (one HTTP POST per binding).
        let (tx, rx) = std::sync::mpsc::channel::<interact::FdmRequest>();
        let replay = fg_client.clone().map(interact::FgReplay::spawn);
        let physics = interact::Physics {
            fg: replay.as_ref().map(|r| r.sender()),
            fdm: Some(&tx),
        };
        let mut runtime = nasal.take();
        let pressed = {
            let mut runner = interact::Runner::new(&mut props_tree, &mut runtime, physics);
            let pressed = interact::press(
                &mut runner,
                &picker,
                anim.picks(),
                anim.knobs(),
                &driven,
                target,
                0,
                interact::Mods::default(),
                (f64::from(v[0]), f64::from(v[1])),
            );
            if let interact::Pressed::Drag(drag) = &pressed {
                // A click on a knob: press and release, like FG.
                interact::release(
                    &mut runner,
                    anim.knobs(),
                    &driven,
                    drag,
                    interact::Mods::default(),
                );
            }
            pressed
        };
        if let Some(rt) = runtime.as_mut() {
            // What Nasal wrote lives in its tree: the animations read ours.
            fg_assets::prop_bridge::overlay(&mut props_tree, &rt.prop_map());
        }
        if fg_client.is_some() {
            log::info!(
                "PICK FG: the binding is replayed in FlightGear (POST /run.cgi) - see the property there"
            );
            // Give the replay thread time to post before the process exits.
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        match &pressed {
            interact::Pressed::None => bail!(
                "--pick-at {},{}: «{object}» non ha un controllo per il tasto sinistro",
                v[0],
                v[1]
            ),
            interact::Pressed::Pick { pick } => {
                log::info!("PICK ({},{}) -> «{object}» pick #{pick}", v[0], v[1]);
            }
            interact::Pressed::Drag(drag) => {
                log::info!("PICK ({},{}) -> «{object}» knob #{}", v[0], v[1], drag.knob);
            }
        }
        // Serve what the event asked the physics for.
        let mut reads: Vec<String> = Vec::new();
        while let Ok(request) = rx.try_recv() {
            match request {
                interact::FdmRequest::Set(path, value) => {
                    if let Some(f) = fdm.as_mut() {
                        f.set(&path, value)?;
                        match f.get(&path) {
                            Ok(Some(echo)) => log::info!(
                                "PICK FDM {path} = {echo} (sent {value}, confirmed by JSBSim)"
                            ),
                            Ok(None) => log::warn!("PICK FDM {path}: JSBSim has no such property"),
                            Err(e) => log::warn!("PICK FDM {path}: read-back failed ({e})"),
                        }
                    }
                }
                interact::FdmRequest::Read(paths) => reads.extend(paths),
            }
        }
        // The control is drawn from these values: read them and put them in the
        // tree, so the image below shows the position the physics ended up with.
        for path in reads {
            if let Some(f) = fdm.as_mut() {
                match f.get(&path) {
                    Ok(Some(value)) => {
                        log::info!("PICK FDM {path} = {value} (drives the clicked object)");
                        props_tree.set(
                            &format!("/fdm/jsbsim/{path}"),
                            fg_props::PropValue::Float(value),
                        );
                    }
                    Ok(None) => log::warn!("PICK FDM {path}: no such property"),
                    Err(e) => log::warn!("PICK FDM {path}: read failed ({e})"),
                }
            }
        }
        let _ = anim.evaluate(&props_tree, 0.0, &mut anim_models, &mut anim_visible);
        let moved = anim_models
            .iter()
            .zip(before.iter())
            .filter(|(now, was)| {
                now.model
                    .to_cols_array()
                    .iter()
                    .zip(was.to_cols_array().iter())
                    .any(|(a, b)| (a - b).abs() > 1e-6)
            })
            .count();
        log::info!("PICK: {moved} mesh moved by the click");
    }

    // Sky reference: local vertical (and a default sun when FG is not there).
    let geo_hint: Option<(f64, f64)> = sim_state
        .as_ref()
        .map(|st| (st.lat_deg, st.lon_deg))
        .or_else(|| placed.map(|(lat, lon, _, _)| (lat, lon)))
        .or_else(|| {
            args.focus
                .as_deref()
                .and_then(|s| parse_geod(s).ok())
                .map(|(lat, lon, _)| (lat, lon))
        })
        .or_else(|| {
            args.eye
                .as_deref()
                .and_then(|s| parse_geod(s).ok())
                .map(|(lat, lon, _)| (lat, lon))
        });
    // `dist-scale` e i vincoli dipendono dalla camera: si rivaluta con l'occhio
    // in spazio modello (l'animazione è ricalcolata da zero, niente accumulo).
    if let Some(anim) = live.as_mut() {
        let eye_local = aircraft_model.inverse().transform_point3(camera.eye);
        let ctx = fg_assets::live::EvalCtx {
            eye_local: Some(eye_local),
        };
        let stats = anim.evaluate_with(&props_tree, 0.0, &ctx, &mut anim_models, &mut anim_visible);
        log::debug!(
            "anim (con occhio): {} posate / {} nascoste",
            stats.transformed,
            stats.hidden
        );
        if let Some(gpu) = aircraft_gpu.as_ref() {
            renderer.update_mesh_state(gpu, &anim_models)?;
        }
    }

    camera.sky_visible = !args.no_sky;
    camera.shadows = !args.no_shadows;
    if let Some((lat, lon)) = geo_hint {
        let (east, north, up) = fg_scene::geo::enu_basis(lat, lon);
        let basis = |b: [f64; 3]| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32);
        camera.sky_up = basis(up);
        let fg_sun = sim_state
            .as_ref()
            .and_then(|st| sun_light_dir(&props, st.lat_deg, st.lon_deg));
        camera.sun_dir = match fg_sun {
            Some(dir) => -dir,
            None => {
                // Default: azimuth 150°, elevation 45°, in the local ENU.
                let az = 150f32.to_radians();
                let el = 45f32.to_radians();
                (basis(north) * (el.cos() * az.cos())
                    + basis(east) * (el.cos() * az.sin())
                    + basis(up) * el.sin())
                .normalize()
            }
        };
        camera.light_dir = -camera.sun_dir;
    }

    // Luci dell'aereo (C79): si scelgono rispetto all'occhio, così da dentro si
    // prendono le `canopy-ambient-*` e da fuori i fari (C80).
    if let Some(l) = live.as_ref() {
        let lights = scene_lights(l, &props_tree, 1.0);
        log::info!(
            "luci di scena: {} dichiarate, 8 al massimo per frame (scelte rispetto all'occhio)",
            lights.len()
        );
        // l'occhio in spazio **modello**: le luci dell'aereo sono lì
        let eye_model = aircraft_model.inverse().transform_point3(camera.eye);
        if log::log_enabled!(log::Level::Debug) {
            for l in lights.iter().take(3) {
                log::debug!(
                    "luce: pos={:?} colore={:?} intensita={:.2} att={:?} spot={}",
                    l.position,
                    l.color,
                    l.intensity,
                    l.attenuation,
                    l.spot
                );
            }
        }
        if std::env::var_os("FG_NO_LIGHTS").is_some() {
            log::info!("luci disattivate (FG_NO_LIGHTS): A/B del contributo");
        } else {
            renderer.set_lights(&lights, Some(eye_model));
        }
    }

    // Submodel attivi: si caricano una volta i loro modelli (baked, senza
    // animazioni) e si disegna una group per istanza.
    let mut sub_gpu: std::collections::HashMap<String, fg_render::GpuScene> =
        std::collections::HashMap::new();
    if !submodels.is_empty() {
        // il primo giro innesca (fronte di salita), poi si simula il tempo
        // richiesto a passi di 1/60 s
        submodels.update(&props_tree, 0.0, aircraft_model, Vec3::ZERO);
        let steps = (args.submodel_time * 60.0).round().max(0.0) as usize;
        for _ in 0..steps {
            submodels.update(&props_tree, 1.0 / 60.0, aircraft_model, Vec3::ZERO);
        }
        let active = submodels.draw_list().len();
        if active > 0 {
            let root = args
                .aircraft
                .as_ref()
                .map(|xml| {
                    args.aircraft_root
                        .clone()
                        .unwrap_or_else(|| default_aircraft_root(xml))
                })
                .unwrap_or_default();
            for path in submodels.model_paths() {
                let Some(file) =
                    fg_assets::nasal_host::resolve_in(std::slice::from_ref(&root), &path)
                else {
                    log::debug!("submodel: modello non trovato: {path}");
                    continue;
                };
                match fg_assets::load_aircraft_model(&file, &root, &filter, &props_tree) {
                    Ok(scene) => match renderer.upload(&scene) {
                        Ok(gpu) => {
                            sub_gpu.insert(path, gpu);
                        }
                        Err(e) => log::warn!("submodel {path}: upload fallito: {e}"),
                    },
                    Err(e) => log::warn!("submodel {path}: {e}"),
                }
            }
            log::info!("submodels: {active} istanze attive");
        }
    }

    let shift_m = Mat4::from_translation(-Vec3::new(
        shift[0] as f32,
        shift[1] as f32,
        shift[2] as f32,
    ));
    let mut groups: Vec<fg_render::DrawGroup<'_>> = Vec::new();
    if let Some(scene) = &terrain_gpu {
        // Il terreno resta cotto nella sua origine: lo si sposta col gruppo.
        groups.push(fg_render::DrawGroup::new(scene, shift_m));
    }
    if let Some(scene) = &aircraft_gpu {
        groups.push(fg_render::DrawGroup::new(scene, aircraft_model));
    }
    let mut sub_drawn = 0;
    for (path, matrix) in submodels.draw_list() {
        if let Some(gpu) = sub_gpu.get(path) {
            groups.push(fg_render::DrawGroup::new(gpu, shift_m * matrix));
            sub_drawn += 1;
        }
    }
    if sub_drawn > 0 {
        log::info!("submodels: {sub_drawn} gruppi disegnati");
    }

    let frames = args.frames.max(1);
    let mut submit_ms = Vec::with_capacity(frames as usize);
    let t_loop = Instant::now();
    for _ in 0..frames {
        let t = Instant::now();
        renderer.render_groups(&groups, &camera)?;
        submit_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    renderer.wait_idle()?;
    let frame_ms = t_loop.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);

    let t_read = Instant::now();
    let rgba = renderer.read_rgba()?;
    let read_ms = t_read.elapsed().as_secs_f64() * 1000.0;
    if args.probe_objects {
        // Gli id passano per TAA + tonemap ACES + sRGB: si inverte con una LUT
        // (la curva è monotona) invece di leggere il byte così com'è.
        let srgb_encode = |v: f32| -> f32 {
            if v <= 0.003_130_8 {
                12.92 * v
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
        };
        let aces = |x: f32| -> f32 {
            let (a, b, c, d, e) = (2.51f32, 0.03f32, 2.43f32, 0.59f32, 0.14f32);
            ((x * (a * x + b)) / (x * (c * x + d) + e)).clamp(0.0, 1.0)
        };
        // byte osservato → id che lo produce (il più vicino)
        let mut lut = [0u8; 256];
        for (byte, slot) in lut.iter_mut().enumerate() {
            let target = byte as f32 / 255.0;
            let mut best = (f32::INFINITY, 0u8);
            for k in 0..=255u16 {
                let v = srgb_encode(aces(k as f32 / 255.0));
                let err = (v - target).abs();
                if err < best.0 {
                    best = (err, k as u8);
                }
            }
            *slot = best.1;
        }
        let id_at = |x: u32, y: u32| -> usize {
            let i = ((y * args.width + x) * 4) as usize;
            lut[rgba[i] as usize] as usize
                | (lut[rgba[i + 1] as usize] as usize) << 8
                | (lut[rgba[i + 2] as usize] as usize) << 16
        };
        let _ = &lut;
        let describe = |id: usize| -> String {
            match mesh_info.get(id) {
                Some((name, blend, op, mat, tex)) => format!(
                    "#{id} «{name}» {blend:?} op={op:.2} mat={mat:?} tex={}",
                    tex.as_deref().unwrap_or("nessuna")
                ),
                None => format!("#{id} (fuori elenco: terreno o altro gruppo)"),
            }
        };
        for spec in &args.probe_at {
            let v: Vec<u32> = spec
                .split(',')
                .filter_map(|p| p.trim().parse::<u32>().ok())
                .collect();
            if v.len() != 2 || v[0] >= args.width || v[1] >= args.height {
                log::warn!(
                    "--probe-at {spec}: fuori immagine ({}x{})",
                    args.width,
                    args.height
                );
                continue;
            }
            log::info!(
                "PROBE ({},{}) → {}",
                v[0],
                v[1],
                describe(id_at(v[0], v[1]))
            );
        }
        if let Some(want) = &args.probe_find {
            let want = want.to_ascii_lowercase();
            let mut found = 0;
            for y in (0..args.height).step_by(2) {
                for x in (0..args.width).step_by(2) {
                    let id = id_at(x, y);
                    if let Some((name, ..)) = mesh_info.get(id) {
                        if name.to_ascii_lowercase().contains(&want) {
                            log::info!("PROBE find ({x},{y}) -> {}", describe(id));
                            found += 1;
                            if found >= 6 {
                                return Ok(());
                            }
                        }
                    }
                }
            }
            if found == 0 {
                log::warn!("PROBE find: no pixel for {want:?}");
            }
            return Ok(());
        }
        // Istogramma: i pezzi che coprono più pixel (l'ordine aiuta a capire
        // se due superfici si contendono la stessa area).
        let mut hist: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
        for y in 0..args.height {
            for x in 0..args.width {
                *hist.entry(id_at(x, y)).or_insert(0) += 1;
            }
        }
        let mut rows: Vec<(u32, usize)> = hist.into_iter().map(|(k, v)| (v, k)).collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.0));
        for (n, id) in rows.iter().take(12) {
            log::info!("PROBE area {n:7} px  {}", describe(*id));
        }
        renderer.save_rgba(&rgba, &out)?;
        log::info!(
            "PROBE immagine id in {} (ogni colore = una mesh)",
            out.display()
        );
        return Ok(());
    }
    renderer.save_rgba(&rgba, &out)?;

    let mut sorted = submit_ms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p = |q: f64| -> f64 {
        if sorted.is_empty() {
            0.0
        } else {
            sorted[((q * (sorted.len() - 1) as f64) + 0.5) as usize]
        }
    };
    let avg = if submit_ms.is_empty() {
        0.0
    } else {
        submit_ms.iter().sum::<f64>() / submit_ms.len() as f64
    };
    log::info!(
        "PERF frames={} size={}x{} frame_ms={:.3} submit_ms min={:.3} p50={:.3} p95={:.3} max={:.3} avg={:.3} readback_ms={:.1} -> {}",
        frames,
        args.width,
        args.height,
        frame_ms,
        p(0.0),
        p(0.50),
        p(0.95),
        p(1.0),
        avg,
        read_ms,
        out.display()
    );

    Ok(())
}

/// Direction *from* the sun, in scene coordinates, from FG's ephemeris.
///
/// `/ephemeris/sun/local` is the unit vector to the sun in FG's local frame
/// (x north, y east, z up); the shader wants the direction the light travels
/// (`-u.light_dir` is "towards the light"), so we return the opposite.
/// Grounding check: distance between the lowest point of the model and the
/// terrain right below it.
///
/// The model altitude (`--at`, `/position/altitude-ft`, `FGNetFDM`) is the
/// **reference point**, not the wheels: ground contact comes from the geometry
/// of the animated pose, as in FG. Here we only measure it: if the lowest point
/// is not on the terrain, the aircraft is sunk or floating. Apron can be metres
/// above the adjacent grass, so the terrain is sampled *under the wheel* within
/// a couple of metres.
/// Where the grounding check measures, and how the number has to be reported.
struct GroundCheck<'a> {
    /// Geodetic position the local vertical is built on.
    at_geod: (f64, f64),
    /// Floating origin of the root matrix (C97): the terrain keeps tile coords.
    shift: [f64; 3],
    /// Loaded with `--skip`: the lowest point may be another piece.
    reduced: bool,
    /// Restrict the check to mesh names containing this text.
    only: Option<&'a str>,
}

fn log_grounding(
    terrain: &fg_scene::Scene,
    models: &fg_scene::Scene,
    poses: &[MeshPose],
    visible: &[bool],
    root: Mat4,
    check: GroundCheck<'_>,
) {
    let GroundCheck {
        at_geod,
        shift,
        reduced,
        only,
    } = check;
    // The scene is ECEF: heights are measured along the local vertical, not Z.
    let frame = fg_scene::ground::LocalFrame::from_geod(Vec3::ZERO, at_geod.0, at_geod.1);
    let shift = Vec3::new(shift[0] as f32, shift[1] as f32, shift[2] as f32);
    // The five lowest meshes: without knowing *which* piece touches the ground,
    // "floating" and "sunk" are opinions without evidence.
    let mut per_mesh: Vec<(f32, Vec3, String)> = Vec::new();
    for (i, mesh) in models.meshes.iter().enumerate() {
        if !visible.get(i).copied().unwrap_or(true) {
            continue;
        }
        if let Some(f) = only {
            if !mesh.name.contains(f) {
                continue;
            }
        }
        let m = root * poses.get(i).map(|p| p.model).unwrap_or(Mat4::IDENTITY);
        let mut zmin = f32::INFINITY;
        let mut pmin = Vec3::ZERO;
        for p in &mesh.positions {
            // Tile coordinates: the model is placed in the shifted frame (C97).
            let w = m.transform_point3(Vec3::from_array(*p)) + shift;
            if w.z < zmin {
                zmin = w.z;
                pmin = frame.to_local(w);
            }
        }
        if zmin.is_finite() {
            per_mesh.push((pmin.z, pmin, mesh.name.clone()));
        }
    }
    per_mesh.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if per_mesh.is_empty() {
        return;
    }
    log::debug!(
        "grounding: lowest meshes {}",
        per_mesh
            .iter()
            .take(5)
            .map(|(z, p, n)| format!("{n} z={z:.2} en=({:.1},{:.1})", p.x, p.y))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let (lowest, at, who) = (per_mesh[0].0, per_mesh[0].1, per_mesh[0].2.as_str());
    let Some(ground) = fg_scene::ground::ground_height_near(terrain, &frame, at.x, at.y, 2.0)
    else {
        log::info!(
            "grounding: no terrain under {who} (x={:.1}, y={:.1})",
            at.x,
            at.y
        );
        return;
    };
    let delta = lowest - ground;
    if reduced {
        // Modello caricato senza alcune parti (`--skip`): il punto più basso
        // può essere un altro (senza carrello anteriore tocca un faro), quindi
        // l'appoggio non è verificabile. Si dice, non si allarma.
        log::info!(
            "grounding: not checkable on a reduced model (--skip): lowest {who} at {delta:+.2} m from the terrain"
        );
        return;
    }
    if delta < -0.08 {
        log::warn!(
            "grounding: {who} is {:.2} m BELOW the terrain (lowest z={lowest:.2} m, ground z={ground:.2} m): aircraft sunk",
            -delta
        );
    } else if delta > 0.35 {
        log::warn!(
            "grounding: {who} is {delta:.2} m above the terrain (lowest z={lowest:.2} m, ground z={ground:.2} m): aircraft floating - check the altitude convention"
        );
    } else {
        log::info!(
            "grounding: lowest {who} at {delta:+.3} m from the terrain (z={lowest:.2} m, ground z={ground:.2} m)"
        );
    }
}

/// Ray through a pixel of the view (`fov_deg` is the vertical field of view).
fn sun_light_dir(props: &PropMap, lat_deg: f64, lon_deg: f64) -> Option<Vec3> {
    let x = get_number(props, "/ephemeris/sun/local/x", f64::NAN);
    let y = get_number(props, "/ephemeris/sun/local/y", f64::NAN);
    let z = get_number(props, "/ephemeris/sun/local/z", f64::NAN);
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    let (e, n, u) = fg_scene::geo::enu_basis(lat_deg, lon_deg);
    let vec = |b: [f64; 3], k: f64| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) * k as f32;
    let to_sun = vec(n, x) + vec(e, y) + vec(u, z);
    let to_sun = to_sun.normalize_or(Vec3::Y);
    Some(-to_sun)
}

/// Livery catalogs in the property tree: `/sim/<aereo>/liveries` with a
/// `livery[n]` list (the G91 layout, `Models/G91_Params.xml`). FG standard
/// aircraft use `<texture-prop>` in the model XML instead (see C71).
fn livery_catalogs(tree: &fg_props::Tree) -> Vec<String> {
    let mut out = Vec::new();
    let Some(sim) = tree.get_node("/sim") else {
        return out;
    };
    for child in tree.children(sim, None) {
        let base = tree.path_of(child);
        let Some(liveries) = tree.get_node(&format!("{base}/liveries")) else {
            continue;
        };
        // `livery[1]`, `livery[2]`, ...: no element at index 0.
        if !tree.children(liveries, Some("livery")).is_empty() {
            out.push(format!("{base}/liveries"));
        }
    }
    out
}

/// The Canvas layers of one side of a G91 livery, as `set_livery.nas` builds
/// them: base image, optional dirt (`dirty_set`) and the symbol records.
fn canvas_layers(tree: &fg_props::Tree, suffix: &str) -> fg_assets::livery::CanvasLayers {
    let get = |path: &str| tree.get_text(path).map(|t| t.to_string());
    let symbols = (1..=5)
        .filter_map(|i| get(&format!("/sim/G91/liveries/active/symbol_{i:02}")))
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>();
    fg_assets::livery::CanvasLayers {
        base: get(&format!("/sim/G91/liveries/active/livery_{suffix}")),
        dirty: get(&format!("/sim/G91/liveries/active/dirty_{suffix}")),
        dirty_set: tree.get_number("/sim/G91/liveries/active/dirty_set", 0.0) != 0.0,
        symbols_dir: get("/sim/G91/liveries/active/symbols_path"),
        symbols,
    }
}

/// Cache of the generated liveries (`assets/cache/livery`, gitignored).
fn cache_dir() -> std::path::PathBuf {
    let base = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let direct = base.join("assets/cache/livery");
    if base.join("crates").is_dir() {
        direct
    } else {
        base.join("renderer/assets/cache/livery")
    }
}

/// Stato "parcheggiato" quando **non c'è nessuna sorgente di FDM** (né FG né
/// JSBSim): senza, le `<rotate>` del carrello leggono `gear/gear/position-norm`
/// = 0 (assente) e l'aereo resta **a carrello retratto** con le porte chiuse,
/// quindi i carrelli non si vedono (C94). I valori mancanti soltanto: se FG o
/// il FDM sono collegati, i loro valori vincono.
fn seed_parked_state(tree: &mut fg_props::Tree) {
    use fg_props::{PropValue, Tree};
    let set_if_missing = |tree: &mut Tree, path: &str, value: f64| {
        if tree.get(path).is_none() {
            tree.set(path, PropValue::Float(value));
        }
    };
    set_if_missing(tree, "/gear/gear/position-norm", 1.0);
    for i in 0..3 {
        set_if_missing(tree, &format!("/gear/gear[{i}]/position-norm"), 1.0);
        set_if_missing(
            tree,
            &format!("/fdm/jsbsim/gear/unit[{i}]/compression-ft"),
            0.15,
        );
        set_if_missing(
            tree,
            &format!("/fdm/jsbsim/gear/unit[{i}]/wheel-speed-fps"),
            0.0,
        );
    }
    for path in [
        "/controls/gear/gear-down",
        "/controls/gear/brake-parking",
        "/fdm/jsbsim/fcs/gear-cmd-norm",
    ] {
        if tree.get(path).is_none() {
            tree.set(path, PropValue::Bool(true));
        }
    }
    log::debug!("stato parcheggiato: carrello giù, ruote ferme (nessun FDM)");
}

/// Converte le luci dell'aereo (`<light>` negli XML, C78) in luci di scena per
/// il renderer (C79). `range` limita l'effetto: oltre 1/(c+l·d+q·d²) è < 1/255.
fn scene_lights(
    live: &fg_assets::live::LiveModel,
    props: &fg_props::Tree,
    sun_intensity: f32,
) -> Vec<fg_scene::Light> {
    live.lights(props)
        .into_iter()
        .filter(|(_, intensity)| *intensity > 0.001)
        .map(|(light, intensity)| {
            let [c, l, q] = light.attenuation;
            // distanza alla quale l'attenuazione scende sotto 1/255
            let range = if q > 1e-6 {
                ((-l + (l * l + 4.0 * q * 255.0).sqrt()) / (2.0 * q)).max(1.0)
            } else if l > 1e-6 {
                ((255.0 - c) / l).max(1.0)
            } else {
                1.0e4
            };
            fg_scene::Light {
                position: light.position,
                // FG somma **ambient + diffuse**: molte luci di cabina hanno
                // diffuse=0 e ambient>0 (canopy-ambient-*), quindi usare solo il
                // diffuse le rendeva invisibili (C80).
                color: [
                    (light.diffuse[0] + light.ambient[0]).min(1.0),
                    (light.diffuse[1] + light.ambient[1]).min(1.0),
                    (light.diffuse[2] + light.ambient[2]).min(1.0),
                ],
                // le luci degli aerei sono "forti": si scalano con l'intensità
                // della luce solare così di giorno non bruciano la scena
                // `FG_LIGHT_GAIN` = sonda/moltiplicatore per tarare i valori
                // dei `<light>` (in FG la scala dipende dall'effetto che li usa).
                intensity: intensity
                    * sun_intensity.max(0.05)
                    * std::env::var("FG_LIGHT_GAIN")
                        .ok()
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(1.0),
                direction: light.direction,
                attenuation: light.attenuation,
                spot: light.kind == fg_assets::lights::LightKind::Spot,
                spot_exponent: light.spot_exponent.max(1.0),
                range,
            }
        })
        .collect()
}

/// FG-side property defaults the aircraft's JSBSim model expects to find.
///
/// FG aircraft models read properties that FlightGear fills from the
/// `-set.xml`/Nasal (`bushkit`, `/controls/engines/active-engine`,
/// `/engines/engine[n]/rpm`, …). A stand-alone JSBSim does not have them, so the
/// renderer seeds them from the tree it already built (C73).
///
/// Kept to scalars and to the subsystems a model actually reads: pushing the
/// whole tree (livieries, rendering, GUI) would be noise in JSBSim.
fn seed_properties(
    tree: &fg_props::Tree,
    declared: &std::collections::BTreeMap<String, f64>,
) -> Vec<(String, f64)> {
    const ROOTS: &[&str] = &[
        "/controls",
        "/engines",
        "/systems",
        "/gear",
        "/hydraulics",
        "/electrical",
        "/fuel",
        "/consumables",
        "/autopilot",
        "/payload",
        "/fdm",
    ];
    const EXTRA: &[&str] = &[
        "/sim/fdm-initialized",
        "/sim/aircraft-is-singleplayer",
        "/sim/current-view/internal",
        "/sim/model/livery/index",
        "/bushkit",
    ];
    // Properties FlightGear always creates at startup: a stand-alone JSBSim
    // would abort on the first one a model reads (C73).
    let mut values: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for (path, value) in [
        ("/sim/fdm-initialized", 1.0),
        ("/sim/aircraft-is-singleplayer", 1.0),
        ("/sim/time/elapsed-sec", 0.0),
        ("/environment/wind-from-north-fps", 0.0),
        ("/environment/wind-from-east-fps", 0.0),
        ("/environment/wind-from-down-fps", 0.0),
        ("/environment/atmosphere/temperature-sea-level-degc", 15.0),
        ("/environment/atmosphere/pressure-sea-level-inhg", 29.92),
    ] {
        values.insert(path.to_string(), value);
    }
    for (path, value) in tree.flatten() {
        let wanted = EXTRA.contains(&path.as_str())
            || ROOTS
                .iter()
                .any(|root| path.starts_with(root) && path.len() > root.len());
        if !wanted {
            continue;
        }
        let number = match value {
            fg_props::PropValue::Bool(b) => f64::from(b),
            fg_props::PropValue::Int(i) => i as f64,
            fg_props::PropValue::Float(f) => f,
            // Strings are not double properties: JSBSim's `--property` takes
            // numbers only, and the systems read numeric flags.
            fg_props::PropValue::String(_) => continue,
        };
        if !number.is_finite() {
            continue;
        }
        // The model declares and initialises its own subtree (`/fdm/jsbsim/…`):
        // handing those back as `--property` created them *before* the model
        // loaded, and JSBSim aborted with "unknown exception" (C121). Only a
        // value that differs from the declaration is an override worth sending
        // (the stores: `--prop /fdm/jsbsim/systems/store/…/type=1`).
        if let Some(default) = declared.get(&path)
            && (default - number).abs() < 1e-12
        {
            continue;
        }
        values.insert(path, number);
    }
    // JSBSim's own root **is** the subtree FG exposes as `/fdm/jsbsim`
    // (`fg_props::Tree` mirrors one tree under both names). A stand-alone JSBSim
    // has no FG side, so the properties the aircraft's Nasal writes there —
    // `/systems/gauges/PHI/…`, the PHI instrument — must be handed back at
    // their JSBSim path: the model's own `<script>` aborts on the first `<set>`
    // of a node that does not exist, and one-round-per-property learning took
    // hundreds of JSBSim launches before giving up (`MAX_SEED_ATTEMPTS`).
    const MIRROR: &str = "/fdm/jsbsim";
    for (path, value) in tree.flatten() {
        let Some(rel) = path.strip_prefix(MIRROR).filter(|rel| !rel.is_empty()) else {
            continue;
        };
        // The model computes these from its initial conditions; a stale value
        // from the renderer's tree would fight it (C121).
        if rel.starts_with("/simulation") {
            continue;
        }
        let number = match value {
            fg_props::PropValue::Bool(b) => f64::from(b),
            fg_props::PropValue::Int(i) => i as f64,
            fg_props::PropValue::Float(f) => f,
            // A text node cannot be created through `--property` (it takes a
            // number): existence is what the model needs, the value is ours.
            fg_props::PropValue::String(_) => 0.0,
        };
        if !number.is_finite() {
            continue;
        }
        if let Some(default) = declared.get(&path)
            && (default - number).abs() < 1e-12
        {
            continue;
        }
        values.insert(rel.to_string(), number);
    }

    // `/sim` is JSBSim-internal for some models (position, propulsion): keep
    // only the flags above from it, never the whole subtree.
    let mut out: Vec<(String, f64)> = values.into_iter().collect();
    out.truncate(900);
    out
}

/// The `/fdm/jsbsim/**` paths the aircraft's **Nasal** reads, as relative JSBSim
/// paths (`propulsion/engine/n2`, `systems/electric/bus[0]/V`, …).
///
/// A scan of the quoted literals in the aircraft's `.nas` files: it is the same
/// "publish what the aircraft reads" rule the animations already follow — the
/// difference is that a script's read is invisible to the animation plan, and a
/// `nil` there stops a whole procedure (C153).
fn nasal_fdm_reads(aircraft_dir: &std::path::Path) -> Vec<String> {
    const MARK: &str = "fdm/jsbsim/";
    let mut files = Vec::new();
    let mut stack = vec![aircraft_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("nas") {
                files.push(path);
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (idx, _) in text.match_indices(MARK) {
            let rest = &text[idx + MARK.len()..];
            let end = rest
                .find(|c: char| {
                    !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '[' | ']' | '/' | '.'))
                })
                .unwrap_or(rest.len());
            let path = rest[..end].trim_end_matches(['.', '/']).to_string();
            if path.is_empty() || path.len() > 120 {
                continue;
            }
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.truncate(256);
    out
}

/// JSBSim binary shipped by FlightGear (`<install prefix>/bin/JSBSim`).
///
/// Resolved at run time ([`fg_sim::paths`]): the checkout moves, and a
/// compile-time path would resolve `..` through a symlinked root.
fn default_jsbsim_binary() -> anyhow::Result<PathBuf> {
    fg_sim::paths::jsbsim_binary().ok_or_else(|| {
        anyhow::anyhow!(
            "JSBSim non trovato: passa --jsbsim=/percorso/JSBSim \
             (o imposta JSBSIM/FG_ROOT; cercato in <prefix>/bin/JSBSim)"
        )
    })
}

/// Build the FDM configuration from the CLI and the aircraft on disk.
#[allow(clippy::too_many_arguments)]
fn jsbsim_config(
    args: &Args,
    binary: &str,
    aircraft_xml: &std::path::Path,
    aircraft_root: &std::path::Path,
    tree: &fg_props::Tree,
    declared: &std::collections::BTreeMap<String, f64>,
    initial: fg_sim::jsbsim::Initial,
    stream_paths: &[String],
    streams: Option<Vec<fg_sim::rates::StreamSpec>>,
) -> anyhow::Result<fg_sim::jsbsim::Config> {
    let binary = if binary.is_empty() {
        default_jsbsim_binary()?
    } else {
        PathBuf::from(binary)
    };
    if !binary.is_file() {
        bail!(
            "JSBSim non trovato in {} (passa --jsbsim=/percorso/JSBSim)",
            binary.display()
        );
    }
    // `<nome>-JSBSim.xml` next to the model, unless given. A model XML that is
    // already a JSBSim config is used as is (same resolution the property
    // declarations use, so the two cannot disagree).
    let model_xml = match &args.jsbsim_xml {
        Some(p) => p.clone(),
        None => fg_sim::jsbsim::model_xml_for(aircraft_xml, aircraft_root).ok_or_else(|| {
            anyhow::anyhow!(
                "modello JSBSim non trovato per {} (usa --jsbsim-xml)",
                aircraft_xml.display()
            )
        })?,
    };
    let aircraft_name = match &args.jsbsim_aircraft {
        Some(n) => n.clone(),
        None => model_xml
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("aircraft")
            .trim_end_matches("-JSBSim")
            .to_string(),
    };
    let fgdata = args
        .fgdata
        .clone()
        .or_else(fg_sim::paths::fgdata)
        .ok_or_else(|| anyhow::anyhow!("fgdata non trovata (usa --fgdata o FG_ROOT)"))?;
    // FG-side state the model's systems read (`/orientation/heading-deg`,
    // `/position/…`): seeded with the same values as the initial conditions,
    // otherwise they keep FlightGear's idea of "nowhere" (C73).
    let mut seed = seed_properties(tree, declared);
    // The FG-side engine group (`/engines/engine[i]/…`): FlightGear creates it
    // before running the model (`fgGetNode("engines/engine", i, true)`), and a
    // JSBSim model's own tables read some of it with an absolute path. Seeded
    // here because the input socket's `set` only writes **existing** leaves, and
    // filled every frame by the bridge (C155).
    let engine_systems = [
        aircraft_root.join("Systems"),
        fgdata.join("Aircraft/Generic/JSBSim/Systems"),
    ];
    for (path, value) in fg_sim::jsbsim::engine_mirror_seeds(fg_sim::jsbsim::engine_count(
        &model_xml,
        &engine_systems,
    )) {
        match seed.iter_mut().find(|(existing, _)| *existing == path) {
            Some(slot) => slot.1 = value,
            None => seed.push((path, value)),
        }
    }
    for (path, value) in [
        ("/position/latitude-deg", initial.lat_deg),
        ("/position/longitude-deg", initial.lon_deg),
        ("/position/altitude-ft", initial.altitude_m / 0.3048),
        ("/orientation/heading-deg", initial.heading_deg),
        ("/orientation/pitch-deg", initial.pitch_deg),
        ("/orientation/roll-deg", initial.roll_deg),
        ("/velocities/vc-kts", initial.speed_kt.unwrap_or(0.0)),
        ("/velocities/airspeed-kt", initial.speed_kt.unwrap_or(0.0)),
    ] {
        match seed.iter_mut().find(|(p, _)| p == path) {
            Some(slot) => slot.1 = value,
            None => seed.push((path.to_string(), value)),
        }
    }
    Ok(fg_sim::jsbsim::Config {
        binary,
        fgdata,
        aircraft_dir: aircraft_root.to_path_buf(),
        aircraft_name,
        model_xml,
        initial,
        seed,
        fdm_port: args.fdm_port,
        ctrl_port: args.ctrl_port,
        rate_hz: args.fdm_rate.max(1),
        stream_port: args.stream_port,
        // Without a learned split one stream carries everything, and the bridge
        // measures the rates to build the split for the next start (C107).
        stream_paths: if streams.is_some() {
            Vec::new()
        } else {
            stream_paths.to_vec()
        },
        streams: streams.unwrap_or_default(),
        // An answer to a property read costs one integrator tick, so the
        // integrator must be **at least** as fast as the refresh: measured, a
        // 96 Hz integrator behind a 128 Hz refresh throttles the refresh to 53 Hz.
        // Faster than the refresh only costs CPU (this model already saturates a
        // core at 120-128 Hz).
        integration_hz: if args.fdm_integration_hz > 0 {
            args.fdm_integration_hz
        } else {
            args.fdm_rate.max(1)
        },
    })
}

/// Headless check of the FDM: run the physics, log the state once per second.
///
/// The schedule is the simplest thing that proves the chain end to end: brakes
/// released, full throttle. A parked aircraft must start rolling and, from the
/// runway, fly — if the numbers do not move, either the model did not load or
/// the control socket is not reaching the FCS.
fn run_fdm_probe(
    fdm: &mut fg_sim::jsbsim::Jsbsim,
    seconds: f64,
    fdm_paths: &[String],
) -> anyhow::Result<()> {
    // Property discovery **before** the packet loop: 48 `get` on the control
    // socket take time, and doing them inside the loop starves the UDP stream
    // (the sim looks frozen: 6 packets in 12 s).
    let mut published = 0usize;
    if !fdm_paths.is_empty() {
        // One synchronous `get` costs a tick: sample the list instead of reading
        // hundreds of properties (the stream carries them all at run time).
        let sample: Vec<&String> = fdm_paths.iter().take(48).collect();
        for path in &sample {
            if let Ok(Some(_)) = fdm.get(path) {
                published += 1;
            }
        }
        log::info!(
            "FDM: {published}/{} sampled properties readable from the process (probe, of {})",
            sample.len(),
            fdm_paths.len()
        );
    }
    let controls = fdm.controls();
    let _ = controls.send(("fcs/left-brake-cmd-norm".into(), 0.0));
    let _ = controls.send(("fcs/right-brake-cmd-norm".into(), 0.0));
    let _ = controls.send(("fcs/throttle-cmd-norm".into(), 1.0));
    let _ = controls.send(("propulsion/engine[0]/set-running".into(), 1.0));

    let start = std::time::Instant::now();
    let mut last = start;
    let mut packets = 0u32;
    let mut first: Option<fg_sim::net_fdm::NetFdm> = None;
    while start.elapsed().as_secs_f64() < seconds {
        match fdm.recv(std::time::Duration::from_millis(100)) {
            Ok(Some(packet)) => {
                packets += 1;
                first.get_or_insert(packet);
                if last.elapsed().as_secs_f64() >= 1.0 {
                    last = std::time::Instant::now();
                    log::info!(
                        "FDM t={:4.1}s lat={:.6} lon={:.6} alt={:7.1} m agl={:5.1} m vcas={:6.1} kt hdg={:6.1} deg pitch={:5.1} deg gear={:.2} elev={:+.2} thr=1.0",
                        start.elapsed().as_secs_f64(),
                        packet.latitude_rad.to_degrees(),
                        packet.longitude_rad.to_degrees(),
                        packet.altitude_m,
                        packet.agl_m,
                        packet.vcas_kt,
                        packet.psi_rad.to_degrees(),
                        packet.theta_rad.to_degrees(),
                        packet.gear_norm(),
                        packet.elevator
                    );
                }
            }
            Ok(None) => {
                if !fdm.is_running() {
                    bail!("JSBSim è terminato: {}", fdm.log_path().display());
                }
            }
            Err(e) => return Err(e),
        }
    }
    let Some(first) = first else {
        bail!(
            "nessun pacchetto FGNetFDM in {seconds}s (log: {})",
            fdm.log_path().display()
        );
    };
    log::info!(
        "FDM: {packets} pacchetti, stato finale alt={:.1} m vcas={:.1} kt",
        fdm_last_alt(fdm).unwrap_or(first.altitude_m),
        fdm_last_vcas(fdm).unwrap_or(first.vcas_kt)
    );
    Ok(())
}

fn fdm_last_alt(fdm: &mut fg_sim::jsbsim::Jsbsim) -> Option<f64> {
    fdm.recv(std::time::Duration::from_millis(200))
        .ok()
        .flatten()
        .map(|p| p.altitude_m)
}

fn fdm_last_vcas(fdm: &mut fg_sim::jsbsim::Jsbsim) -> Option<f32> {
    fdm.recv(std::time::Duration::from_millis(200))
        .ok()
        .flatten()
        .map(|p| p.vcas_kt)
}

fn parse_geod(s: &str) -> anyhow::Result<(f64, f64, f64)> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("coordinate non valide: {s:?} (atteso LAT,LON,ALT)"))?;
    if v.len() != 3 {
        bail!("coordinate non valide: {s:?} (atteso LAT,LON,ALT)");
    }
    Ok((v[0], v[1], v[2]))
}

/// `LAT,LON,ALT,HDG` or `LAT,LON,ALT,HDG,PITCH,ROLL` (degrees).
fn parse_at6(s: &str) -> anyhow::Result<(f64, f64, f64, f64, f64, f64)> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("--at non valido: {s:?}"))?;
    match v.len() {
        4 => Ok((v[0], v[1], v[2], v[3], 0.0, 0.0)),
        6 => Ok((v[0], v[1], v[2], v[3], v[4], v[5])),
        _ => anyhow::bail!("--at: attesi LAT,LON,ALT,HDG[,PITCH[,ROLL]], ricevuto {s:?}"),
    }
}

fn default_aircraft_root(xml: &Path) -> PathBuf {
    let parent = xml.parent().unwrap_or_else(|| Path::new("."));
    if parent.file_name().and_then(|n| n.to_str()) == Some("Models") {
        parent.parent().unwrap_or(parent).to_path_buf()
    } else {
        parent.to_path_buf()
    }
}

fn parse_prop_value(s: &str) -> PropValue {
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
