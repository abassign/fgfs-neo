//! Minimal winit + wgpu surface viewer (F2 window mode).
//!
//! The aircraft is drawn with a per-frame root matrix and per-mesh animation
//! matrices; state and animated properties come from a reader thread, so the
//! event loop never blocks on FG. Terrain is static.
//!
//! Two transports, same channel: FG's websocket property mirror (default, FG
//! pushes only the changed values) and the httpd `/json/` snapshot (fallback
//! when the websocket is not available, and the path used by `--fg-view`).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::Context;
use fg_assets::live::LiveModel;
use fg_render::{Camera, DrawGroup, GpuScene, Renderer};
use fg_scene::{Aabb, MeshPose, Scene, ground::LocalFrame};
use fg_sim::FgClient;
use glam::{Mat4, Vec3};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::interact;

pub struct View {
    pub bounds: Aabb,
    pub center: Option<Vec3>,
    pub radius: f32,
    /// East/North/Up at the focus (for scenery/aircraft in ECEF coords).
    pub enu: Option<(Vec3, Vec3, Vec3)>,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
}

impl View {
    fn camera(&self, aspect: f32) -> Camera {
        if let (Some(center), Some((east, north, up))) = (self.center, self.enu) {
            let az = self.yaw.to_radians();
            let el = self.pitch.to_radians();
            let radius = self.radius.max(0.5) * self.zoom.max(0.05);
            let dir = east * (az.cos() * el.cos()) + north * (az.sin() * el.cos()) + up * el.sin();
            let mut camera = Camera::look_at(
                center + dir * radius,
                center,
                up,
                aspect,
                (radius * 0.01).max(0.05),
                (radius * 100.0).max(1.0),
            );
            // Sky gradient is referenced to the local vertical.
            camera.sky_up = up;
            camera
        } else {
            Camera::orbit(&self.bounds, aspect, self.yaw, self.pitch, self.zoom)
        }
    }
}

/// The pass parameters of a camera (`light_dir`, sky, fog, shadows) are decided
/// once: moving the eye must not reset them.
fn keep_passes(from: &Camera, to: &mut Camera) {
    to.light_dir = from.light_dir;
    to.sun_dir = from.sun_dir;
    to.sky_up = from.sky_up;
    to.fog_density = from.fog_density;
    to.sky_visible = from.sky_visible;
    to.shadows = from.shadows;
}

/// The letter of a key press, **including** the control codes CTRL produces:
/// `CTRL+V` arrives as `Character("\u{16}")`, not as `"v"`, so a plain
/// `eq_ignore_ascii_case("v")` never matches and FG's CTRL+V did nothing (C122).
fn letter_key(key: &winit::keyboard::Key) -> Option<char> {
    let winit::keyboard::Key::Character(text) = key else {
        return None;
    };
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' | 'A'..='Z' => Some(c.to_ascii_lowercase()),
        // 0x01..=0x1a is CTRL+A..CTRL+Z.
        '\u{1}'..='\u{1a}' => char::from_u32(u32::from(c) + 0x60),
        _ => None,
    }
}

/// Step of one CTRL+SHIFT+arrow press, metres (Alt multiplies it).
const VIEW_PAN_STEP: f32 = 0.1;

/// Which axis a CTRL+SHIFT key moves, in FG's viewpoint frame: `0` = x (right),
/// `1` = y (up), `2` = z (**back**), with the sign of the step.
///
/// The arrows are the two axes a person walks: left/right and forward/back —
/// `Up` brings the viewpoint **towards** the aircraft, `Down` away from it. The
/// vertical axis is on the page keys (`PageUp` up, `PageDown` down).
fn pan_axis(key: &winit::keyboard::Key) -> Option<(usize, f32)> {
    use winit::keyboard::{Key, NamedKey};
    let Key::Named(named) = key else {
        return None;
    };
    Some(match named {
        NamedKey::ArrowRight => (0, 1.0),
        NamedKey::ArrowLeft => (0, -1.0),
        // x right / y up / z back: towards the aircraft means *less* z.
        NamedKey::ArrowUp => (2, -1.0),
        NamedKey::ArrowDown => (2, 1.0),
        NamedKey::PageUp => (1, 1.0),
        NamedKey::PageDown => (1, -1.0),
        _ => return None,
    })
}

/// Runtime viewpoint offsets, FG style (C122): `/sim/current-view/{x,y,z}-offset-m`
/// moves the **eye** in camera space (x right, y up, z back) and the direction
/// stays, so the subject slides in the frame — the mouse turns, these move.
///
/// `adjust` is the property, `base` the offset the view already declares: FG
/// keeps the declared offset *inside* the property (`View` ties it to
/// `getAdjust*Offset_m`, which starts at the view's own value), so only the
/// difference is a pan and a view swap does not double the offset.
pub fn apply_view_offset(camera: &Camera, adjust: [f32; 3], base: [f32; 3]) -> Camera {
    let pan = Vec3::new(
        adjust[0] - base[0],
        adjust[1] - base[1],
        adjust[2] - base[2],
    );
    if pan.length_squared() <= 0.0 {
        return *camera;
    }
    let offset = camera.right * pan.x + camera.up * pan.y - camera.forward * pan.z;
    panned(camera, offset)
}

/// Same camera with the eye translated: the direction is kept, so the subject
/// slides in the frame instead of the view rotating (that is what the mouse
/// look does).
fn panned(camera: &Camera, offset: Vec3) -> Camera {
    if offset.length_squared() <= 0.0 {
        return *camera;
    }
    let mut moved = Camera::look_dir(
        camera.eye + offset,
        camera.forward,
        camera.up,
        camera.fov_deg,
        camera.aspect,
        camera.near,
        camera.far,
    );
    keep_passes(camera, &mut moved);
    moved
}

/// How far above the terrain the eye stops, metres. Enough that the near plane
/// and the ground triangles do not clip through, small enough to still read as
/// "at the ground".
const GROUND_MARGIN: f32 = 0.6;

/// The terrain the camera must not go under (C120).
///
/// The scene is the CPU copy in **tile** coordinates (unshifted, see C97) and
/// the frame is the local vertical at the aircraft: heights are measured along
/// it, not along Z, because the scenery is ECEF (`fg_scene::ground`).
pub struct Ground {
    pub scene: Scene,
    pub frame: LocalFrame,
}

impl Ground {
    /// Raises `camera` until its eye is above the terrain, keeping it aimed at
    /// `pivot` (the aircraft) when it was looking at a point. Returns the lift in
    /// metres, `0.0` when the eye was already above the ground.
    ///
    /// `shift` is the f64 floating origin of the camera coordinates (C97): the
    /// terrain is not shifted, the camera is.
    pub fn lift(&self, camera: &mut Camera, shift: [f64; 3], pivot: Option<Vec3>) -> f32 {
        let eye_tile = camera.eye + Vec3::new(shift[0] as f32, shift[1] as f32, shift[2] as f32);
        let local = self.frame.to_local(eye_tile);
        let Some(height) =
            fg_scene::ground::ground_height(&self.scene, &self.frame, local.x, local.y)
        else {
            return 0.0; // outside the tile: nothing to hit
        };
        let lift = height + GROUND_MARGIN - local.z;
        if !lift.is_finite() || lift <= 0.0 {
            return 0.0;
        }
        let eye = camera.eye + self.frame.up * lift;
        let mut moved = match pivot {
            Some(p) if (p - eye).length_squared() > 1e-4 => Camera::look_at_fov(
                eye,
                p,
                self.frame.up,
                camera.fov_deg,
                camera.aspect,
                camera.near,
                camera.far,
            ),
            _ => Camera::look_dir(
                eye,
                camera.forward,
                camera.up,
                camera.fov_deg,
                camera.aspect,
                camera.near,
                camera.far,
            ),
        };
        keep_passes(camera, &mut moved);
        *camera = moved;
        lift
    }

    /// Height of the terrain under the eye, for the startup log (`None` when the
    /// eye is not over the tile).
    pub fn height_under(&self, eye: Vec3, shift: [f64; 3]) -> Option<f32> {
        let eye_tile = eye + Vec3::new(shift[0] as f32, shift[1] as f32, shift[2] as f32);
        let local = self.frame.to_local(eye_tile);
        fg_scene::ground::ground_height(&self.scene, &self.frame, local.x, local.y)
            .map(|h| local.z - h)
    }
}

/// GPU scenes plus the transform of the aircraft group and its animations.
pub struct WindowScene {
    pub static_scene: Option<GpuScene>,
    pub aircraft: Option<GpuScene>,
    pub aircraft_model: Mat4,
    /// Model with the per-object animation plan (aircraft XML only).
    pub anim: Option<LiveModel>,
    /// Live link to FG (state + animated properties), if `--fg`.
    pub live: Option<LiveBridge>,
    /// Queue that replays bindings in FlightGear off the frame thread: the
    /// mirror websocket is read-only, so a click is posted to `/run.cgi`.
    pub replay: Option<interact::FgReplay>,
    /// Per-frame smoothing of the displayed values (C109), when the rate classes
    /// are known.
    pub visual: Option<interact::VisualFilter>,
    /// Objects and controls that react to the mouse, resolved once at load.
    pub picker: Option<crate::pick::Picker>,
    /// `/fdm/jsbsim/**` properties each XML subtree draws its controls from.
    pub driven: Option<interact::Driven>,
    /// Proprietà che l'FDM **pubblica** (`fdm_paths`, senza il prefisso
    /// `/fdm/jsbsim/`): un comando degli script su uno di questi percorsi non si
    /// rimanda alla fisica, è un'uscita che rimbalzerebbe.
    pub fdm_outputs: Vec<String>,
    /// Regia Nasal dell'aereo (timer + listener), se non c'è FG.
    pub nasal: Option<fg_assets::nasal_host::NasalRuntime>,
    /// Albero su cui le animazioni leggono i valori (riusato ogni frame).
    pub props: fg_props::Tree,
    /// Vista dell'aereo scelta (`/sim/view[n]`, C80/C82): se c'è, la camera
    /// sta dove dice la vista (cabina o esterna), altrimenti è orbitale.
    pub view: Option<fg_assets::views::ViewSpec>,
    /// Tutte le viste dell'aereo: il tasto `V` le cicla come CTRL-V di FG.
    pub views: Vec<fg_assets::views::ViewSpec>,
    /// Centro del modello in spazio modello (per le viste chase: il bersaglio
    /// è il baricentro, non l'origine degli assi).
    pub model_center: Vec3,
    /// Raggio del modello: serve a mettere la chase **fuori** dalla fusoliera.
    pub model_radius: f32,
    /// Direction from the sun (scene frame), from FG's ephemeris.
    pub light: Option<Vec3>,
    /// Floating origin (C97): spostamento in f64 della scena, fissato alla
    /// posizione iniziale dell'aereo. Senza, a ~1.3 km dall'origine il passo
    /// f32 (0,155 mm) confonde gli strati dei pannelli incisi e muovendo la
    /// camera il loro ordine di profondità si rimescola.
    pub shift: Option<[f64; 3]>,
    /// Terreno su cui la camera non deve scendere (C120).
    pub ground: Option<Ground>,
}

impl WindowScene {
    /// Matrice-gruppo che porta la scena cotta nel frame del floating origin.
    fn shift_matrix(&self) -> Mat4 {
        match self.shift {
            Some(s) => Mat4::from_translation(-Vec3::new(s[0] as f32, s[1] as f32, s[2] as f32)),
            None => Mat4::IDENTITY,
        }
    }
}

/// Live link to a running FG: a reader thread sends coherent snapshots through
/// a channel (the event loop only drains it).
pub struct LiveBridge {
    pub rx: Receiver<fg_sim::Snapshot>,
    /// Commands for JSBSim's control socket: what a cockpit `<pick>` writes to
    /// `/fdm/jsbsim/**` has to reach the physics, not just our tree (C102).
    /// `None` when there is no FDM.
    pub commands: Option<interact::FdmSender>,
    pub origin_ecef: [f64; 3],
    pub follow: bool,
}

/// How to read the state and the animated properties.
pub struct LiveConfig {
    /// Stand-alone JSBSim process (C73): physics without FlightGear.
    pub fdm: Option<fg_sim::jsbsim::Jsbsim>,
    /// httpd client: fallback transport and `--fg-view` queries.
    pub client: Option<FgClient>,
    pub origin_ecef: [f64; 3],
    pub follow: bool,
    /// Depth of the httpd snapshot (`/json/?d=N`).
    pub props_depth: u32,
    /// Target rate of the httpd polling, used only without the websocket.
    pub poll_hz: u32,
    /// `host:port` of FG's httpd for `/PropertyTreeMirror`: the websocket is
    /// the default transport, `None` forces httpd polling.
    pub ws: Option<String>,
    /// Subtree mirrored by the websocket (`/` = whole tree).
    pub ws_path: String,
    /// Proprietà JSBSim da leggere e pubblicare in `/fdm/jsbsim/**` (C93):
    /// sono i percorsi che le `<condition>` del modello cercano e che senza FDM
    /// non esistono.
    pub fdm_paths: Vec<String>,
    /// Physics refresh rate in Hz: property batches and state packets.
    pub fdm_rate_hz: u32,
    /// Where to cache the measured rate classes (C107), when the FDM is ours.
    pub classes_path: Option<std::path::PathBuf>,
}

impl LiveBridge {
    /// Start the reader thread: websocket mirror when available, otherwise the
    /// httpd snapshot loop.
    pub fn spawn(mut cfg: LiveConfig) -> Self {
        let origin_ecef = cfg.origin_ecef;
        let follow = cfg.follow;
        let (tx, rx) = channel();
        // Commands from the window (cockpit clicks) to the FDM thread.
        let (cmd_tx, cmd_rx) = channel::<interact::FdmRequest>();
        let has_fdm = cfg.fdm.is_some();
        std::thread::Builder::new()
            .name("fg-live".into())
            .spawn(move || {
                if let Some(fdm) = cfg.fdm.take() {
                    log::info!(
                        "live: JSBSim in un processo a parte (UDP, comandi TCP) — nessun FlightGear"
                    );
                    run_fdm(
                        fdm,
                        cfg.fdm_paths.clone(),
                        cfg.fdm_rate_hz,
                        cfg.classes_path.clone(),
                        tx,
                        cmd_rx,
                    );
                    return;
                }
                let Some(client) = cfg.client.take() else {
                    log::warn!("live: nessuna sorgente di stato (ne' FG ne' JSBSim)");
                    return;
                };
                if let Some(addr) = cfg.ws.clone() {
                    // Without this FG only propagates value changes to parent
                    // listeners under `/sim` (which sets VALUE_CHANGED_DOWN in
                    // main.cxx), so a mirror of `/` would stay silent. It is a
                    // documented SimGear knob (`props.cxx`), set at runtime so
                    // any FG instance works without a special command line.
                    if let Err(e) = client.enable_parent_listeners() {
                        log::warn!("parent_listeners non attivabile ({e})");
                    }
                    match fg_sim::PropertyMirror::connect(
                        &addr,
                        &cfg.ws_path,
                        Duration::from_secs(5),
                    ) {
                        Ok(mirror) => {
                            log::info!(
                                "FG live: websocket /PropertyTreeMirror{} su {addr} ({} proprieta' iniziali)",
                                cfg.ws_path,
                                mirror.tree().len()
                            );
                            run_mirror(mirror, tx);
                            return;
                        }
                        Err(e) => log::warn!(
                            "mirror websocket non disponibile ({e}); ripiego sul polling httpd"
                        ),
                    }
                }
                run_http(client, cfg.props_depth, cfg.poll_hz, tx);
            })
            .expect("thread live FG");
        Self {
            rx,
            commands: has_fdm.then_some(cmd_tx),
            origin_ecef,
            follow,
        }
    }
}

/// Text from the control socket -> a typed property value, keeping the node's own
/// type when it has one (the same rule the menus use).
fn coerce_value(text: &str, node_type: Option<&str>) -> fg_props::PropValue {
    let t = text.trim();
    match node_type {
        Some("BOOL") => fg_props::PropValue::Bool(t.eq_ignore_ascii_case("true") || t == "1"),
        Some("INT") | Some("LONG") => fg_props::PropValue::Int(t.parse().unwrap_or(0)),
        Some("FLOAT") | Some("DOUBLE") => fg_props::PropValue::Float(t.parse().unwrap_or(0.0)),
        Some("STRING") => fg_props::PropValue::String(std::rc::Rc::from(t)),
        _ => {
            if let Ok(v) = t.parse::<f64>() {
                fg_props::PropValue::Float(v)
            } else if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
                fg_props::PropValue::Bool(t.eq_ignore_ascii_case("true"))
            } else {
                fg_props::PropValue::String(std::rc::Rc::from(t))
            }
        }
    }
}

/// `JSBSim> <path> = <value>` → `(path, value)`.
///
/// Lines that are not answers (the banner, `set successful`) return `None`.
fn parse_reply(line: &str) -> Option<(&str, f64)> {
    let (left, right) = line.rsplit_once('=')?;
    let value = right.trim().parse::<f64>().ok()?;
    let path = left
        .trim()
        .rsplit_once("JSBSim>")
        .map_or(left.trim(), |(_, rest)| rest.trim());
    // A `get` answer is `path = value`; anything else (a property whose name
    // contains '=') is junk for us.
    let path = path.trim();
    if path.is_empty() || path.contains(' ') && !path.contains('/') {
        return None;
    }
    Some((path, value))
}

/// Push loop for the websocket mirror: FG sends the deltas, we forward a
/// snapshot whenever something changed.
fn run_mirror(mut mirror: fg_sim::PropertyMirror, tx: std::sync::mpsc::Sender<fg_sim::Snapshot>) {
    let mut last_message = Instant::now();
    let mut log_at = Instant::now();
    let mut sent = 0u64;
    let mut warned_silent = false;
    loop {
        let delta = match mirror.poll(Duration::from_millis(200)) {
            Ok(delta) => delta,
            Err(e) => {
                log::warn!("mirror websocket interrotto ({e}); tengo l'ultimo stato");
                return;
            }
        };
        if mirror.is_closed() {
            log::warn!("FG ha chiuso il mirror websocket; tengo l'ultimo stato");
            return;
        }
        if !delta.is_empty() {
            last_message = Instant::now();
            match mirror.snapshot() {
                Ok(snapshot) => {
                    sent += 1;
                    if log_at.elapsed() >= Duration::from_secs(2) {
                        log_at = Instant::now();
                        log::debug!(
                            "mirror: +{}~{} -{} props in un colpo ({} totali, {} snapshot, {} messaggi)",
                            delta.created,
                            delta.changed,
                            delta.removed,
                            mirror.tree().len(),
                            sent,
                            mirror.tree().messages()
                        );
                    }
                    if tx.send(snapshot).is_err() {
                        return; // viewer closed
                    }
                }
                // the tree can be missing the state for a moment (e.g. after
                // a reset): keep syncing, just do not publish a snapshot
                Err(e) => log::debug!("mirror senza stato: {e}"),
            }
        }
        // A parked aircraft still changes `/sim/time/*`: complete silence for
        // a few seconds means FG is not pushing, not that nothing happens.
        if !warned_silent && sent == 0 && last_message.elapsed() >= Duration::from_secs(3) {
            warned_silent = true;
            log::warn!(
                "mirror senza delta da 3 s: controlla /sim/property-locking/parent_listeners in FG"
            );
        }
        // FG only answers pings; a quiet tree (viewer paused) still needs the
        // connection to stay open.
        if last_message.elapsed() >= Duration::from_secs(20) {
            last_message = Instant::now();
            if let Err(e) = mirror.keepalive() {
                log::warn!("keepalive del mirror fallito ({e})");
                return;
            }
        }
    }
}

/// Publish one FDM value onto the FG side of the engines (`/engines/engine[i]/…`).
///
/// FlightGear's FDM glue copies the engine state from JSBSim onto that group
/// after every step (`FGJSBsim::Run()`), and the **aircraft's own model** reads
/// it back: `ORPHEUS_MK_803.xml` drives its spool-up lookup from
/// `/engines/engine[0]/n1|n2`. A stand-alone JSBSim publishes the same numbers on
/// `propulsion/engine[i]/…`, so the bridge mirrors them. Only what moved is
/// written: a parked aircraft costs no traffic (C155).
fn mirror_engine(
    fdm: &mut fg_sim::jsbsim::Jsbsim,
    last: &mut std::collections::HashMap<String, f64>,
    path: &str,
    value: f64,
) {
    let Some((target, scale)) = fg_sim::jsbsim::engine_mirror_target(path) else {
        return;
    };
    let value = value * scale;
    if last
        .get(&target)
        .is_some_and(|old| (*old - value).abs() <= 1e-9)
    {
        return;
    }
    // The target is an **absolute** path: those nodes live at the JSBSim tree
    // root, outside `/fdm/jsbsim`, which is where the seed created them.
    match fdm.set_nowait(&target, value) {
        Ok(()) => {
            last.insert(target, value);
        }
        Err(e) => log::warn!("FDM: engine mirror {target}: {e}"),
    }
}

/// Physics from a stand-alone JSBSim: one `FGNetFDM` packet per frame.
fn run_fdm(
    mut fdm: fg_sim::jsbsim::Jsbsim,
    fdm_paths: Vec<String>,
    rate_hz: u32,
    classes_path: Option<std::path::PathBuf>,
    tx: std::sync::mpsc::Sender<fg_sim::Snapshot>,
    commands: Receiver<interact::FdmRequest>,
) {
    let period = Duration::from_secs_f64(1.0 / f64::from(rate_hz.max(1)));
    let mut next_batch = Instant::now();
    let mut warned = false;
    // Values for `/fdm/jsbsim/**`: from the CSV stream when JSBSim has one
    // (every animated property, at the physics rate), otherwise from batches of
    // `get`s on the control socket.
    let mut fdm_props = fg_scene::props::PropMap::new();
    let streaming = fdm.has_stream();
    let mut outstanding = 0usize;
    let mut batches = 0u32;
    let mut samples = 0u32;
    let mut batches_at = Instant::now();
    // Reads asked for by a cockpit click go first in the next batch.
    let mut priority: Vec<String> = Vec::new();
    let mut clicked_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    // **Sample and hold** for the properties we write (C108).
    //
    // A knob is drawn at the very property the drag writes, and the same
    // property also arrives in the stream: until JSBSim has applied our `set`,
    // the stream carries the *old* value and the control flickers between the two
    // (a rotating device "goes crazy"). Like a real servo loop: our value is held
    // until the feedback confirms it (or the timeout says the FDM transformed it).
    let mut hold: std::collections::HashMap<String, (f64, Instant)> =
        std::collections::HashMap::new();
    // The FG side of the engines, as last published (`/engines/engine[i]/…`): a
    // value that has not moved is not written again, so a parked aircraft costs
    // no traffic (C155).
    let mut engines_mirrored: std::collections::HashMap<String, f64> =
        std::collections::HashMap::new();
    let mut held_skips = 0u32;
    let mut packets = 0u32;
    let mut packets_at = Instant::now();
    if streaming {
        let streams = fdm.stream_ports();
        let detail: Vec<String> = streams
            .iter()
            .map(|(port, n)| format!("{n} props on {port}"))
            .collect();
        log::info!(
            "FDM: {} CSV stream(s), fastest {rate_hz} Hz: {}",
            streams.len(),
            detail.join(", ")
        );
    }
    // Rate measurement (C107): with a single stream every animated property is
    // sampled at the full rate, so this is where the split is learned. Once a
    // split is cached JSBSim sends the three classes itself.
    let measuring = streaming && classes_path.is_some();
    let mut rates = fg_sim::rates::RateTable::new(1.0 / 128.0);
    let mut measured_at = Instant::now();
    let mut rate_dt = Instant::now();
    loop {
        // Cockpit clicks: what a `<pick>` wrote to `/fdm/jsbsim/**` goes to the
        // physics here; the read-backs ask for the value the control is drawn at.
        while let Ok(request) = commands.try_recv() {
            match request {
                interact::FdmRequest::Set(path, value) => {
                    match fdm.set_nowait(&path, value) {
                        Ok(()) => log::info!("FDM set {path} = {value} (cockpit click)"),
                        Err(e) => log::warn!("FDM set {path}: {e}"),
                    }
                    if !priority.contains(&path) {
                        priority.push(path.clone());
                    }
                    // Optimistic value in the snapshot: the overlay must not put
                    // the pre-drag value back while the loop settles.
                    fdm_props.insert(
                        format!("/fdm/jsbsim/{path}"),
                        fg_scene::props::PropValue::Number(value),
                    );
                    hold.insert(path, (value, Instant::now()));
                }
                interact::FdmRequest::Read(paths) => {
                    for path in paths {
                        clicked_paths.insert(path.clone());
                        if !priority.contains(&path) {
                            priority.push(path);
                        }
                    }
                }
            }
        }

        // Answers to the read-backs (the stream already carries everything the
        // animations read).
        loop {
            match fdm.try_line() {
                Ok(Some(line)) => {
                    // Only a `get` answer is one of ours: the `set` acks the
                    // engine mirror produces must not release the batch throttle.
                    let Some((path, value)) = parse_reply(&line) else {
                        continue;
                    };
                    outstanding = outstanding.saturating_sub(1);
                    mirror_engine(&mut fdm, &mut engines_mirrored, path, value);
                    if clicked_paths.remove(path) {
                        log::info!("FDM: {path} = {value} (click read-back)");
                    }
                    fdm_props.insert(
                        format!("/fdm/jsbsim/{path}"),
                        fg_scene::props::PropValue::Number(value),
                    );
                }
                Ok(None) => break,
                Err(e) => {
                    log::debug!("FDM: control socket read: {e}");
                    break;
                }
            }
        }
        // Read-backs always ride the control socket; the background set only
        // exists when there is no stream (otherwise it would be wasted traffic).
        let now = Instant::now();
        if now >= next_batch && outstanding < 4 * fdm_paths.len().max(1) {
            next_batch = (next_batch + period).max(now + period / 2);
            let mut paths: Vec<String> = Vec::with_capacity(priority.len() + fdm_paths.len());
            for path in priority.drain(..) {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            if !streaming {
                for path in &fdm_paths {
                    if !paths.contains(path) {
                        paths.push(path.clone());
                    }
                }
            }
            if !paths.is_empty() && fdm.request_batch(&paths).is_ok() {
                outstanding = paths.len();
                batches += 1;
            }
        }

        // One sample from each source per pass: the loop wakes at the physics
        // rate, so this is the arrival rate.
        let mut newest: Option<fg_sim::net_fdm::NetFdm> = None;
        match fdm.recv_streams(Duration::from_millis(1)) {
            Ok((values, datagrams)) => {
                samples += datagrams as u32;
                let dt = rate_dt.elapsed().as_secs_f64();
                rate_dt = Instant::now();
                for (path, value) in values {
                    if measuring {
                        rates.update(&path, value, dt);
                    }
                    mirror_engine(&mut fdm, &mut engines_mirrored, &path, value);
                    if let Some((expected, since)) = hold.get(&path) {
                        let close = (value - expected).abs() <= 1e-6 * expected.abs().max(1.0);
                        if !close && since.elapsed() < Duration::from_millis(200) {
                            // Feedback has not caught up: keep what we wrote.
                            held_skips += 1;
                            log::trace!(
                                "FDM: hold {path} = {value} (ours {expected}, {:.0} ms)",
                                since.elapsed().as_secs_f64() * 1000.0
                            );
                            continue;
                        }
                        log::debug!(
                            "FDM: {path} confirmed = {value} after {:.0} ms",
                            since.elapsed().as_secs_f64() * 1000.0
                        );
                        hold.remove(&path);
                    }
                    fdm_props.insert(
                        format!("/fdm/jsbsim/{path}"),
                        fg_scene::props::PropValue::Number(value),
                    );
                }
            }
            Err(e) => {
                log::warn!("FDM: {e}; keeping the last state");
                return;
            }
        }
        match fdm.recv(Duration::from_millis(1)) {
            Ok(Some(packet)) => {
                warned = false;
                newest = Some(packet);
                packets += 1;
                // Take the freshest state, not every sample.
                loop {
                    match fdm.recv(Duration::from_millis(1)) {
                        Ok(Some(packet)) => {
                            newest = Some(packet);
                            packets += 1;
                        }
                        Ok(None) => break,
                        Err(e) => {
                            log::warn!("FDM: {e}; keeping the last state");
                            return;
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                log::warn!("FDM: {e}; keeping the last state");
                return;
            }
        }
        if packets_at.elapsed() >= Duration::from_secs(1) {
            log::debug!("FDM: {packets} packets/s");
            packets = 0;
            packets_at = Instant::now();
        }
        // Learn (and cache) the rate-class split after a few seconds of samples.
        if measuring && measured_at.elapsed() >= Duration::from_secs(6) {
            measured_at = Instant::now();
            let classes = rates.classes_with(&fdm_paths);
            let Some(path) = classes_path.clone() else {
                continue;
            };
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&path, classes.to_json()) {
                Ok(()) => {
                    let non_empty: Vec<String> = classes
                        .levels
                        .iter()
                        .enumerate()
                        .filter(|(_, paths)| !paths.is_empty())
                        .map(|(i, paths)| {
                            format!("{}@{}({})", paths.len(), fg_sim::rates::LEVELS_HZ[i], i)
                        })
                        .collect();
                    log::info!(
                        "FDM: measured rate levels ({} properties): {} -> {} (used from the next start)",
                        rates.len(),
                        non_empty.join(" "),
                        path.display()
                    );
                }
                Err(e) => log::warn!("FDM: cannot cache the rate classes ({e})"),
            }
            for (path, relative, changed) in rates.top(8) {
                log::info!(
                    "FDM: rate {path}: {relative:.2}/s of its magnitude, changed {:.1}% of samples",
                    changed * 100.0
                );
            }
        }
        if batches_at.elapsed() >= Duration::from_secs(5) {
            let seconds = batches_at.elapsed().as_secs_f64();
            log::debug!(
                "FDM: {} values ({} stream samples/s, {:.0} batches/s, {held_skips} held)",
                fdm_props.len(),
                (f64::from(samples) / seconds).round(),
                f64::from(batches) / seconds
            );
            batches = 0;
            samples = 0;
            held_skips = 0;
            batches_at = Instant::now();
        }
        let Some(packet) = newest else {
            if !fdm.is_running() && !warned {
                log::warn!(
                    "JSBSim terminated (log: {}); keeping the last state",
                    fdm.log_path().display()
                );
                return;
            }
            // Nothing arrived in this pass: yield instead of spinning.
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        let mut snapshot = packet.snapshot();
        for (k, v) in &fdm_props {
            snapshot.props.insert(k.clone(), v.clone());
        }
        if tx.send(snapshot).is_err() {
            return; // viewer closed
        }
    }
}

fn run_http(
    client: FgClient,
    props_depth: u32,
    poll_hz: u32,
    tx: std::sync::mpsc::Sender<fg_sim::Snapshot>,
) {
    let interval = Duration::from_millis(1000 / u64::from(poll_hz.max(1)));
    let mut warned = false;
    loop {
        let start = Instant::now();
        match client.snapshot_tree(props_depth) {
            Ok(snapshot) => {
                warned = false;
                log::debug!(
                    "poll httpd: {} props in {:.1} ms",
                    snapshot.props.len(),
                    start.elapsed().as_secs_f64() * 1000.0
                );
                if tx.send(snapshot).is_err() {
                    return; // viewer closed
                }
            }
            Err(e) => {
                if !warned {
                    log::warn!("FG non raggiungibile ({e}); continuo con l'ultimo stato");
                    warned = true;
                }
            }
        }
        let rest = interval.saturating_sub(start.elapsed());
        std::thread::sleep(rest.max(Duration::from_millis(10)));
    }
}

/// Camera della vista dell'aereo (`/sim/view[n]`): gli offset sono espressi in
/// FG come x destra / y su / z indietro e vengono portati nello spazio del
/// modello (X indietro, Y destra, Z su) e poi nel mondo con la matrice radice.
#[allow(clippy::too_many_arguments)]
pub fn aircraft_camera(
    spec: &fg_assets::views::ViewSpec,
    aircraft_model: Mat4,
    model_center: Vec3,
    model_radius: f32,
    up: Vec3,
    aspect: f32,
    look_yaw_deg: f32,
    look_pitch_deg: f32,
    zoom: f32,
) -> Camera {
    // Vista esterna senza offset propri (le 1..6 di FG): è una **chase**
    // rispetto al baricentro del modello (+X = dietro), non all'origine.
    // Vista esterna senza offset propri (le `lookat` del G91): chase rispetto al
    // baricentro, a una distanza che sta **fuori** dal modello (+X = dietro).
    let chase = !spec.internal && spec.offset.iter().all(|v| v.abs() < 1e-6);
    let offset = if chase {
        let d = spec.chase_distance_m.abs().max(model_radius * 1.7).max(6.0);
        model_center + Vec3::new(d, 0.0, model_radius * 0.25 + 1.5)
    } else {
        Vec3::from_array(spec.model_offset())
    };
    let eye = aircraft_model.transform_point3(offset);
    let pitch = spec.pitch_offset_deg.to_radians();
    let heading = spec.heading_offset_deg.to_radians();
    // Forward in **model** axes (X aft, Y right, Z up), from FG's own rotation:
    // `View::recalcLookFrom` builds `fromYawPitchRollDeg(-heading, pitch, roll)`
    // in the simulation frame (x forward, y right, z **down**) and applies it to
    // +x. So a negative `pitch-offset-deg` looks **down** (the G91's cockpit view
    // has -12.6) and a positive `heading-offset-deg` turns **left** — both signs
    // were the wrong way round here, and the cockpit view looked at the sky
    // instead of the panel (C155).
    let mut forward = aircraft_model
        .transform_vector3(Vec3::new(
            -pitch.cos() * heading.cos(),
            -pitch.cos() * heading.sin(),
            pitch.sin(),
        ))
        .normalize();
    if !forward.is_finite() || forward.length_squared() < 1e-6 {
        forward = (aircraft_model.transform_point3(Vec3::new(-100.0, 0.0, 0.0)) - eye).normalize();
    }
    // Mouse-look (tasto destro) sopra la vista: imbardata attorno all'asse
    // verticale locale, poi beccheggio attorno all'asse destro.
    if look_yaw_deg.abs() > 1e-3 || look_pitch_deg.abs() > 1e-3 {
        let rot_y = Mat4::from_axis_angle(up, look_yaw_deg.to_radians());
        let right = forward.cross(up).normalize();
        let rot_p = Mat4::from_axis_angle(right, look_pitch_deg.to_radians());
        forward = (rot_p * rot_y).transform_vector3(forward).normalize();
    }
    let (target, near, far) = if spec.internal {
        (
            eye + forward * 100.0,
            spec.near_m.max(0.01),
            spec.far_m.max(1000.0),
        )
    } else {
        // vista esterna: si guarda l'aereo (baricentro + target offset)
        let mut center = model_center;
        let t = spec.model_target_offset();
        center += Vec3::from_array(t);
        let target = aircraft_model.transform_point3(center);
        let dist = (target - eye).length().max(0.5);
        (
            (target),
            (dist * 0.01).max(0.05),
            (dist * 100.0).max(1000.0),
        )
    };
    // zoom = fov della vista diviso il fattore della rotellina (clamp 3°..120°)
    if std::env::var_os("FG_LOG_CAMERA").is_some() {
        log::info!(
            "camera vista {}: chase={chase} eye={:?} target={:?} aereo={:?} dist={:.1} fov={:.0}°",
            spec.number,
            eye,
            target,
            aircraft_model.transform_point3(Vec3::ZERO),
            (target - eye).length(),
            spec.fov_deg
        );
    }
    let fov = (spec.fov_deg / zoom.max(0.01)).clamp(3.0, 120.0);
    let mut camera = Camera::look_dir(eye, forward, up, fov, aspect, near, far);
    camera.sky_up = up;
    if !spec.internal {
        // per le esterne il bersaglio è l'aereo, non l'infinito davanti
        camera = Camera::look_at_fov(eye, target, up, fov, aspect, near, far);
        camera.sky_up = up;
    }
    camera
}

pub struct StartView {
    pub width: u32,
    pub height: u32,
    /// `--click-at`: one synthetic click after the first frame (bench only):
    /// `(x, y, dx, dy, button)`.
    pub click_at: Option<(f32, f32, f32, f32, u32)>,
    /// `--look-yaw`/`--look-pitch`: the view the window opens with (a cockpit
    /// panel is below the horizon).
    pub look_yaw: f32,
    pub look_pitch: f32,
    /// Control socket receiver (`--api-port`), applied in the frame loop.
    pub api: Option<std::sync::mpsc::Receiver<crate::api::Request>>,
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    renderer: Renderer,
    scene: WindowScene,
    view: View,
    start: StartView,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::new().context("EventLoop::new")?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App {
        renderer: Some(renderer),
        scene: Some(scene),
        view,
        width: start.width,
        height: start.height,
        state: None,
        dragging: false,
        last_cursor: None,
        // `--look-yaw`/`--look-pitch` start the window looking where the bench
        // asks (a cockpit panel is below the horizon: without it the switches
        // are not on screen).
        look_yaw: start.look_yaw,
        look_pitch: start.look_pitch,
        view_zoom: 1.0,
        anim_models: Vec::new(),
        anim_visible: Vec::new(),
        frames: 0,
        fps_t0: Instant::now(),
        session_start: Instant::now(),
        pilot_g_damped: 1.0,
        instruments: crate::instruments::Instruments::default(),
        ab_camera: crate::ab_camera::AbCamera::default(),
        last_snapshot: None,
        contact_probe: Some(Instant::now()),
        contact_offset: 0.0,
        ground_logged: false,
        pending_click: start.click_at,
        held: Vec::new(),
        mods: interact::Mods::default(),
        ctrl: false,
        last_pan_log: Instant::now(),
        pan_logged: [0.0; 3],
        last_frame_at: None,
        frame_ms_sum: 0.0,
        frame_ms_count: 0,
        cursor: None,
        api: start.api,
    };
    event_loop.run_app(&mut app).context("run_app")?;
    Ok(())
}

/// A control held down (FG keeps one entry per mouse button).
#[derive(Clone, Debug)]
enum Held {
    Knob(interact::Drag),
    Pick {
        pick: usize,
        button: u32,
        repeatable: bool,
        interval: f64,
        repeat_time: f64,
    },
}

struct App {
    renderer: Option<Renderer>,
    scene: Option<WindowScene>,
    view: View,
    width: u32,
    height: u32,
    state: Option<WindowState>,
    dragging: bool,
    last_cursor: Option<(f64, f64)>,
    /// Mouse-look della vista attiva (tasto destro), in gradi.
    look_yaw: f32,
    look_pitch: f32,
    /// Zoom della vista (rotellina): divide il fov della vista (C87).
    view_zoom: f32,
    anim_models: Vec<MeshPose>,
    anim_visible: Vec<bool>,
    frames: u32,
    fps_t0: Instant,
    /// `pilot-g` filtrato (nome FG: `pilot-gdamped`), stato del filtro.
    pilot_g_damped: f64,
    /// Strumenti di volo (i giroscopi hanno memoria fra i frame).
    instruments: crate::instruments::Instruments,
    /// `ab-camera`: l'automazione della camera dell'aereo, in Rust.
    ab_camera: crate::ab_camera::AbCamera,
    /// Inizio della sessione: alimenta `/sim/time/*` (FG le aggiorna ogni frame,
    /// e gli script degli aerei le leggono: `ab-camera`, cronometri, timer).
    session_start: Instant,
    /// When the last snapshot was applied (for `spin` integration).
    last_snapshot: Option<Instant>,
    /// Throttle for the grounding probe (1 Hz): compares the lowest animated
    /// point with the contact altitude declared by the FDM.
    contact_probe: Option<Instant>,
    /// Controls currently held down, with the mouse button that holds them.
    held: Vec<(u8, Held)>,
    /// Keyboard modifiers (Shift selects a knob's second binding list, Alt
    /// makes a left press behave like the middle button).
    mods: interact::Mods,
    /// CTRL held: with SHIFT and the arrow keys it translates the viewpoint
    /// (FG's `/sim/current-view/{x,y,z}-offset-m`).
    ctrl: bool,
    /// Last time the viewpoint move was logged (a held key repeats).
    last_pan_log: Instant,
    /// Last offset seen, to log a change once (property, keys or script).
    pan_logged: [f32; 3],
    /// Start of the previous frame and the running sum, for the average interval
    /// shown next to the fps (`frame N ms`, read by the launcher, C125).
    last_frame_at: Option<Instant>,
    frame_ms_sum: f64,
    frame_ms_count: u32,
    /// Cursor currently set (to avoid a window call per motion event).
    cursor: Option<winit::window::CursorIcon>,
    /// Control socket (launcher/panels -> live tree): requests are applied at the
    /// start of every frame, in this thread, where the tree lives (C117).
    api: Option<std::sync::mpsc::Receiver<crate::api::Request>>,
    /// `--click-at`: one synthetic click after the first frame (bench of the
    /// live path, no mouse needed): `(x, y, dx, dy, button)`. A non-zero `dx`/`dy`
    /// turns it into a drag.
    pending_click: Option<(f32, f32, f32, f32, u32)>,
    /// Vertical correction applied to the model so its lowest point sits on the
    /// FDM's contact altitude. The FDM says where the wheels touch (it is the
    /// physics); the AC3D gear may be a few centimetres shorter/longer, and
    /// without this the aircraft floats above the runway (C99).
    contact_offset: f32,
    /// First frame: the terrain under the camera is logged once (C120).
    ground_logged: bool,
}

impl App {
    /// Senza FG la regia è Nasal: si fanno avanzare timer e listener e si
    /// rivalutano le animazioni sull'albero aggiornato (come il loop di FG).
    fn pump_nasal(&mut self, dt: f32) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        // Only FlightGear replaces the Nasal "regia" (it runs the same scripts
        // itself). With a stand-alone **JSBSim** the scripts are exactly what
        // drives the aircraft: skipping them froze every timer and listener —
        // the G91 engine start never advanced one phase (C141).
        if scene.replay.is_some() {
            return;
        }
        let Some(mut nasal) = scene.nasal.take() else {
            return;
        };
        // FlightGear's clock, the part the aircraft scripts read every frame
        // (`sim/time/steady-clock-sec`, `delta-sec`, `elapsed-sec`). Without them
        // `nil` reached arithmetic in `ab-camera.nas` and the camera sequence —
        // which the engine start walks through — stood still at status 1.
        let now = self.session_start.elapsed().as_secs_f64();
        for (path, value) in [
            ("/sim/time/steady-clock-sec", now),
            ("/sim/time/delta-sec", dt as f64),
            ("/sim/time/elapsed-sec", now),
        ] {
            scene.props.set(path, fg_props::PropValue::Float(value));
        }
        // `ab-camera`: l'automazione della camera dell'aereo (era Nasal, vedi
        // `ab_camera.rs`). Gira **prima** di leggere gli offset, così la camera
        // disegnata in questo frame è già quella che ha chiesto.
        let mouse_held = !self.held.is_empty();
        let before = self.ab_camera.phase();
        self.ab_camera.update(&mut scene.props, dt, mouse_held);
        let after = self.ab_camera.phase();
        if after != before {
            log::info!(
                "ab-camera: fase {before} -> {after} (view {}, fov {:.0}, hdg {:.0}, pitch {:.0})",
                scene.props.get_number("/sim/current-view/view-number", 0.0),
                scene
                    .props
                    .get_number("/sim/current-view/field-of-view", 0.0),
                scene
                    .props
                    .get_number("/sim/current-view/heading-offset-deg", 0.0),
                scene
                    .props
                    .get_number("/sim/current-view/pitch-offset-deg", 0.0),
            );
        }
        // **CTRL-V**: `/sim/current-view/view-number` sceglie la vista, come in FG.
        // Prima il numero nell'albero non muoveva la camera (la vista era fissata
        // da `--view`), quindi la regia dell'aereo poteva chiedere la cabina e
        // restare all'esterno.
        let wanted = scene
            .props
            .get_number("/sim/current-view/view-number", -1.0) as i32;
        if wanted >= 0 {
            let current = scene.view.as_ref().map(|v| v.number).unwrap_or(-1);
            if wanted != current
                && let Some(spec) = scene.views.iter().find(|v| v.number == wanted).cloned()
            {
                log::info!(
                    "vista {} «{}» (richiesta dall'aereo)",
                    spec.number,
                    spec.name
                );
                // FG copies the chosen view's own offsets into
                // `/sim/current-view/*`: they are the baseline a pan is measured
                // from. Without it the new view inherits the *previous* view's
                // offsets and `apply_view_offset` adds the difference to the eye
                // (switching from an external view to the cockpit pushed the
                // viewpoint back and down).
                fg_assets::views::apply(&spec, &mut scene.props);
                scene.view = Some(spec);
            }
        }
        // `/instrumentation/*`: the flight instruments' outputs (altimeter,
        // airspeed, gyros, clock), computed from the FDM state like FG's classes.
        for (path, value) in self.instruments.update(
            &scene.props,
            self.session_start.elapsed().as_secs_f64(),
            dt as f64,
        ) {
            scene.props.set(path, fg_props::PropValue::Float(value));
        }
        if self.frames == 2 && self.instruments.unpowered() {
            log::info!(
                "strumenti: nessuna alimentazione (né /systems/vacuum/suction-inhg né i bus \
                 dell'impianto elettrico) — giroscopi in bandiera"
            );
        }
        // `/accelerations/pilot-gdamped`: the damped cockpit "g" the accelerometer
        // gauge and the redout effect read. It is derived from the FDM's
        // `pilot-g` with a first-order filter (tau 250 ms), the same kind of
        // smoothing FG's redout module applies to what it displays.
        let g = scene.props.get_number("/accelerations/pilot-g", 1.0);
        let tau = 0.25_f64;
        let alpha = if dt > 0.0 {
            (dt as f64 / (tau + dt as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.pilot_g_damped += (g - self.pilot_g_damped) * alpha;
        scene.props.set(
            "/accelerations/pilot-gdamped",
            fg_props::PropValue::Float(self.pilot_g_damped),
        );
        // `/rendering/scene/*`: FG's light, which the aircraft's instruments and
        // interior lights read (ambient, diffuse, specular, chrome, sun angle).
        let sun = self.view.camera(1.0).sun_dir;
        for (path, value) in crate::scene_light::SceneColors::from_sun(sun).props() {
            scene
                .props
                .set(path, fg_props::PropValue::Float(f64::from(value)));
        }
        // Everything the aircraft data reads, live (see `SCRIPT_ROOTS`): in FG
        // the scripts and the renderer share one tree, here the copy has to be
        // refreshed or `getprop` returns nil for the whole FG side.
        let synced = nasal.sync_from_tree(&scene.props, fg_assets::nasal_host::SCRIPT_ROOTS);
        // Lo specchio scena→script non è un comando: i cambi che ha prodotto si
        // scartano, altrimenti si rimanderebbe all'FDM quello che l'FDM ha appena
        // pubblicato.
        nasal.discard_pending_changes();
        let _ = nasal.take_written();
        if self.frames % 600 == 0 {
            log::debug!("Nasal: {synced} proprietà FG viste dagli script");
        }
        let fired = nasal.pump(dt as f64);
        // **Comandi dell'aereo verso la fisica.** Gli script azionano gli
        // interruttori con `setprop("/fdm/jsbsim/…")`: senza questo ponte quei
        // valori restano nel loro albero e JSBSim non vede nulla — la sequenza di
        // avviamento "gira" ma non aziona niente. È lo stesso percorso di un clic
        // in cabina (`FdmRequest::Set`).
        let written = nasal.take_written();
        if !written.is_empty()
            && let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref())
        {
            // Si inoltrano solo i **comandi**: niente uscite dell'FDM (quelle
            // le pubblica lui: rispedirgliele sarebbe un rimbalzo) e niente
            // stringhe (lo stato di presentazione non è una grandezza fisica).
            let outputs = &scene.fdm_outputs;
            let mut forwarded = 0usize;
            let mut first: Option<String> = None;
            for (path, value) in &written {
                if matches!(value, fg_props::PropValue::String(_)) {
                    continue;
                }
                let Some(tail) = path.strip_prefix("/fdm/jsbsim/") else {
                    continue;
                };
                if outputs.iter().any(|o| o == tail) {
                    continue;
                }
                if first.is_none() {
                    first = Some(tail.to_string());
                }
                let _ = tx.send(crate::interact::FdmRequest::Set(
                    tail.to_string(),
                    value.as_f64(),
                ));
                forwarded += 1;
            }
            if forwarded > 0 {
                // Poche righe per procedura e sono **la** prova che i comandi
                // dell'aereo arrivano alla fisica: restano a livello info.
                log::info!(
                    "Nasal → FDM: {forwarded} comandi ({}…)",
                    first.unwrap_or_default()
                );
            }
        }
        if fired > 0 {
            log::trace!("Nasal: {fired} callback eseguite");
        }
        let nasal_map = nasal.prop_map();
        fg_assets::prop_bridge::overlay_except(&mut scene.props, &nasal_map, &["/fdm/jsbsim/"]);
        // …ma i sottoalberi `…/gui/…` sono degli script, non dell'FDM: sono i
        // valori che i pannelli e i menù mostrano (l'avanzamento dell'avviamento
        // motore, per esempio). Senza questo la sequenza di messaggi non arriva.
        fg_assets::prop_bridge::overlay_matching(&mut scene.props, &nasal_map, |path| {
            path.starts_with("/fdm/jsbsim/") && path.contains("/gui/")
        });
        let props = scene.props.clone();
        scene.nasal = Some(nasal);
        if let Some(anim) = scene.anim.as_mut() {
            let eye_local = scene
                .aircraft_model
                .inverse()
                .transform_point3(self.view.camera(1.0).eye);
            let ctx = fg_assets::live::EvalCtx {
                eye_local: Some(eye_local),
            };
            let stats = anim.evaluate_with(
                &props,
                dt,
                &ctx,
                &mut self.anim_models,
                &mut self.anim_visible,
            );
            if stats.transformed > 0 || stats.hidden > 0 {
                log::trace!(
                    "Nasal: {} mesh posate, {} nascoste",
                    stats.transformed,
                    stats.hidden
                );
            }
            if let (Some(renderer), Some(gpu)) = (self.renderer.as_ref(), scene.aircraft.as_ref()) {
                if let Err(e) = renderer.update_mesh_state(gpu, &self.anim_models) {
                    log::warn!("animazioni non applicate: {e}");
                }
            }
        }
    }

    /// Prossima vista dell'aereo (`V`), come CTRL-V in FG: scrive
    /// `/sim/current-view/*` nell'albero e riporta le animazioni di conseguenza.
    fn cycle_view(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        if scene.views.is_empty() {
            log::info!("nessuna vista dell'aereo da ciclare (--view)");
            return;
        }
        let current = scene.view.as_ref().map(|v| v.number);
        let index = current
            .and_then(|n| scene.views.iter().position(|v| v.number == n))
            .map(|i| (i + 1) % scene.views.len())
            .unwrap_or(0);
        let spec = scene.views[index].clone();
        fg_assets::views::apply(&spec, &mut scene.props);
        self.view_zoom = 1.0;
        self.look_yaw = 0.0;
        self.look_pitch = 0.0;
        log::info!(
            "vista {} «{}» ({}): internal={} fov={:.0}°",
            spec.number,
            spec.name,
            index + 1,
            spec.internal,
            spec.fov_deg
        );
        scene.view = Some(spec);
    }

    /// `Esc`: torna alla vista principale (la prima dichiarata, o l'orbita se
    /// il modello non ne ha) e azzera zoom e mouse-look.
    fn reset_view(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        self.view_zoom = 1.0;
        self.look_yaw = 0.0;
        self.look_pitch = 0.0;
        // Il punto di vista torna dove lo mette la vista **di destinazione**
        // (FG `view.resetView()` + `resetViewPos()`); senza viste, a zero.
        let target = scene.views.first().cloned();
        fg_assets::views::reset_offset(&mut scene.props, target.as_ref());
        match target {
            Some(spec) => {
                fg_assets::views::apply(&spec, &mut scene.props);
                log::info!(
                    "vista principale {} «{}» (internal={})",
                    spec.number,
                    spec.name,
                    spec.internal
                );
                scene.view = Some(spec);
            }
            None => {
                scene.view = None;
                log::info!("vista orbitale (il modello non dichiara /sim/view)");
            }
        }
    }

    /// CTRL+arrow / CTRL+PageUp-Down: moves the viewpoint by one step.
    ///
    /// The step is FG's own unit for a pan (`0.01 m` per joystick event in
    /// `Input/Joysticks/Saitek/X52.xml`); a key is 5 cm so that a few presses
    /// are visible on the panel, 25 cm with Shift. The keys write the property,
    /// nothing else: the camera reads it next frame, and so would a script.
    fn pan_view(&mut self, key: &winit::keyboard::Key) {
        let Some((axis, direction)) = pan_axis(key) else {
            return;
        };
        let step = if self.mods.alt {
            VIEW_PAN_STEP * 5.0
        } else {
            VIEW_PAN_STEP
        };
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        fg_assets::views::pan(&mut scene.props, axis, direction * step);
        let now = fg_assets::views::adjust_offset(&scene.props);
        // A held key repeats ~30x/s: the log follows the movement without
        // flooding (and it is the only proof, with no keys to inject).
        if self.last_pan_log.elapsed() >= Duration::from_millis(150) {
            self.last_pan_log = Instant::now();
            log::info!(
                "vista: punto di vista x={:.2} y={:.2} z={:.2} m",
                now[0],
                now[1],
                now[2]
            );
        } else {
            log::debug!(
                "vista: punto di vista x={:.2} y={:.2} z={:.2} m",
                now[0],
                now[1],
                now[2]
            );
        }
    }

    /// Animation poses for the current state, evaluated once if the first frames
    /// have not done it yet (without poses the meshes sit at the aircraft origin:
    /// `MeshAnim::base` is part of the pose and a click would hit nothing).
    fn ensure_poses(&mut self, eye: Vec3) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return;
        };
        if self.anim_models.len() == anim.scene.meshes.len() {
            return;
        }
        let eye_local = scene.aircraft_model.inverse().transform_point3(eye);
        let ctx = fg_assets::live::EvalCtx {
            eye_local: Some(eye_local),
        };
        if let Some(anim) = scene.anim.as_mut() {
            anim.evaluate_with(
                &scene.props,
                0.0,
                &ctx,
                &mut self.anim_models,
                &mut self.anim_visible,
            );
        }
    }

    /// Object under the cursor, through the camera of the last drawn frame.
    fn target_at(&self, camera: Camera, width: u32, height: u32, pos: (f64, f64)) -> Option<usize> {
        let scene = self.scene.as_ref()?;
        let picker = scene.picker.as_ref()?;
        let anim = scene.anim.as_ref()?;
        let (origin, dir) = crate::pick::ray(&camera, width, height, pos.0 as f32, pos.1 as f32);
        picker.hit(
            &anim.scene,
            &self.anim_models,
            &self.anim_visible,
            scene.aircraft_model,
            origin,
            dir,
        )
    }

    /// Press: a `<pick>` runs its bindings, a `<knob>` starts a drag. Returns
    /// `true` when the cockpit took the button (so the camera must not move) -
    /// which is what FG does: the first handle that accepts the button wins.
    fn press_at(
        &mut self,
        camera: Camera,
        width: u32,
        height: u32,
        button: u32,
        pos: (f64, f64),
    ) -> bool {
        self.ensure_poses(camera.eye);
        let Some(target) = self.target_at(camera, width, height, pos) else {
            return false;
        };
        let mods = self.mods;
        let Some(scene) = self.scene.as_mut() else {
            return false;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return false;
        };
        let Some(picker) = scene.picker.as_ref() else {
            return false;
        };
        let Some(driven) = scene.driven.as_ref() else {
            return false;
        };
        let physics = interact::Physics {
            fg: scene.replay.as_ref().map(|r| r.sender()),
            fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        };
        let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
        let pressed = interact::press(
            &mut runner,
            picker,
            anim.picks(),
            anim.knobs(),
            driven,
            target,
            button,
            mods,
            pos,
        );
        let name = picker.targets[target].name.clone();
        let held = match pressed {
            interact::Pressed::None => return false,
            interact::Pressed::Drag(drag) => Held::Knob(drag),
            interact::Pressed::Pick { pick } => {
                let (repeatable, interval) = anim
                    .picks()
                    .get(pick)
                    .and_then(|s| s.pick.actions.iter().find(|a| a.button == button))
                    .map(|a| (a.repeatable, a.interval_sec))
                    .unwrap_or((false, 0.1));
                Held::Pick {
                    pick,
                    button,
                    repeatable,
                    interval,
                    repeat_time: -interval,
                }
            }
        };
        log::info!("press: «{name}» button {button} -> {held:?}");
        self.held.push((button as u8, held));
        true
    }

    /// Motion while a button is held: knob steps.
    fn moved_at(&mut self, pos: (f64, f64)) {
        if self.held.is_empty() {
            return;
        }
        let mods = self.mods;
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return;
        };
        let Some(driven) = scene.driven.as_ref() else {
            return;
        };
        let physics = interact::Physics {
            fg: scene.replay.as_ref().map(|r| r.sender()),
            fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        };
        let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
        let mut fired = 0;
        for (_, held) in self.held.iter_mut() {
            if let Held::Knob(drag) = held {
                fired +=
                    interact::drag_moved(&mut runner, anim.knobs(), driven, drag, mods, pos, 1.0);
            }
        }
        if fired > 0 {
            self.repose();
        }
    }

    /// Release: knob click/release bindings and `<mod-up>` of a pick.
    fn release_at(&mut self, button: u8) {
        let mods = self.mods;
        let mut released = Vec::new();
        self.held.retain(|(b, held)| {
            if *b == button {
                released.push(held.clone());
                false
            } else {
                true
            }
        });
        if released.is_empty() {
            return;
        }
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return;
        };
        let Some(driven) = scene.driven.as_ref() else {
            return;
        };
        let physics = interact::Physics {
            fg: scene.replay.as_ref().map(|r| r.sender()),
            fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        };
        let mut fired = 0;
        {
            let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
            for held in &released {
                match held {
                    Held::Knob(drag) => {
                        fired +=
                            interact::release(&mut runner, anim.knobs(), driven, drag, mods).len();
                    }
                    Held::Pick { pick, .. } => {
                        fired += interact::release_pick(&mut runner, anim.picks(), *pick).len();
                    }
                }
            }
        }
        log::info!("release: button {button}, {fired} bindings fired");
        if fired > 0 {
            self.repose();
        }
    }

    /// Repeats while a button is held (knobs and repeatable picks).
    fn update_held(&mut self, dt: f64) {
        if self.held.is_empty() || dt <= 0.0 {
            return;
        }
        let mods = self.mods;
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return;
        };
        let Some(driven) = scene.driven.as_ref() else {
            return;
        };
        let physics = interact::Physics {
            fg: scene.replay.as_ref().map(|r| r.sender()),
            fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        };
        let mut fired = 0;
        {
            let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
            for (_, held) in self.held.iter_mut() {
                match held {
                    Held::Knob(drag) => {
                        fired += interact::tick(&mut runner, anim.knobs(), driven, drag, mods, dt);
                    }
                    Held::Pick {
                        pick,
                        button,
                        repeatable,
                        interval,
                        repeat_time,
                    } => {
                        if !*repeatable {
                            continue;
                        }
                        fired += interact::tick_pick(
                            &mut runner,
                            anim.picks(),
                            driven,
                            *pick,
                            *button,
                            repeat_time,
                            *interval,
                            dt,
                        );
                    }
                }
            }
        }
        if fired > 0 {
            self.repose();
        }
    }

    /// Hover: `<hovered>` bindings and the cursor FG would show.
    fn hover_at(&mut self, camera: Camera, width: u32, height: u32, pos: (f64, f64)) {
        if !self.held.is_empty() {
            return; // a held control keeps the cursor it set
        }
        let Some(target) = self.target_at(camera, width, height, pos) else {
            self.set_cursor(None);
            return;
        };
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(anim) = scene.anim.as_ref() else {
            return;
        };
        let Some(picker) = scene.picker.as_ref() else {
            return;
        };
        let physics = interact::Physics {
            fg: scene.replay.as_ref().map(|r| r.sender()),
            fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        };
        let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
        let cursor = interact::hover(&mut runner, picker, anim.picks(), anim.knobs(), target, pos);
        self.set_cursor(cursor);
    }

    fn set_cursor(&mut self, name: Option<String>) {
        let icon = match name.as_deref() {
            Some("hand") | Some("pointer") => Some(winit::window::CursorIcon::Pointer),
            Some("drag-vertical") => Some(winit::window::CursorIcon::NsResize),
            Some("drag-horizontal") => Some(winit::window::CursorIcon::EwResize),
            Some("crosshair") => Some(winit::window::CursorIcon::Crosshair),
            Some(_) => Some(winit::window::CursorIcon::Pointer),
            None => None,
        };
        if self.cursor == icon {
            return;
        }
        self.cursor = icon;
        if let Some(state) = self.state.as_ref() {
            state.window.set_cursor(match icon {
                Some(icon) => winit::window::Cursor::Icon(icon),
                None => winit::window::Cursor::default(),
            });
        }
    }

    /// Re-pose the aircraft after an interaction: the value that draws a control
    /// is usually computed by the physics, so the animation has to run again.
    fn repose(&mut self) {
        let eye = self
            .state
            .as_ref()
            .and_then(|s| s.last_camera)
            .map(|c| c.eye)
            .unwrap_or(Vec3::ZERO);
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let eye_local = scene.aircraft_model.inverse().transform_point3(eye);
        let ctx = fg_assets::live::EvalCtx {
            eye_local: Some(eye_local),
        };
        if let Some(anim) = scene.anim.as_mut() {
            anim.evaluate_with(
                &scene.props,
                0.0,
                &ctx,
                &mut self.anim_models,
                &mut self.anim_visible,
            );
        }
        if let (Some(renderer), Some(gpu)) = (self.renderer.as_ref(), scene.aircraft.as_ref())
            && let Err(e) = renderer.update_mesh_state(gpu, &self.anim_models)
        {
            log::warn!("interaction: animations not applied: {e}");
        }
    }

    /// Drain the latest FG snapshot: root matrix + per-mesh animations.
    fn poll_fg(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(live) = scene.live.as_ref() else {
            return;
        };
        // Keep only the newest snapshot: the event loop may run faster.
        let mut latest = None;
        while let Ok(snapshot) = live.rx.try_recv() {
            latest = Some(snapshot);
        }
        let Some(mut snapshot) = latest else {
            return;
        };
        // Linear smoothing of the displayed values (C109): a needle sent at 8-48
        // Hz would otherwise step between frames. The filter runs at the frame
        // rate and never touches the physics.
        let frame_dt = self
            .last_snapshot
            .map_or(1.0 / 60.0, |t| t.elapsed().as_secs_f64());
        if let Some(filter) = scene.visual.as_mut() {
            filter.apply(&mut snapshot.props, frame_dt);
        }
        let st = snapshot.state;
        // Floating origin: fissato alla prima posa (l'aereo si muove di pochi
        // km al massimo, e comunque la precisione resta µm entro qualche km).
        let shift = *scene.shift.get_or_insert_with(|| {
            fg_scene::geo::geod_to_scene64(live.origin_ecef, st.lat_deg, st.lon_deg, st.alt_m)
        });
        scene.aircraft_model = fg_scene::geo::placement_matrix(
            live.origin_ecef,
            st.lat_deg,
            st.lon_deg,
            st.alt_m + f64::from(self.contact_offset),
            st.heading_deg,
            st.pitch_deg,
            st.roll_deg,
            shift,
        );
        // Keep the orbit camera centred on the aircraft; only the follow
        // mode overrides the user's yaw.
        self.view.center = Some(fg_scene::geo::geod_to_scene_shifted(
            live.origin_ecef,
            shift,
            st.lat_deg,
            st.lon_deg,
            st.alt_m + 2.0,
        ));
        let (e, n, u) = fg_scene::geo::enu_basis(st.lat_deg, st.lon_deg);
        self.view.enu = Some((
            Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32),
            Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32),
            Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32),
        ));
        if live.follow && !self.dragging {
            self.view.yaw = st.heading_deg as f32 + 180.0;
        }
        scene.light = fgviewer_light(&snapshot.props, st.lat_deg, st.lon_deg);
        // lo snapshot è autorevole: si riversa nell'albero che le animazioni
        // leggono (una sola sorgente)
        fg_assets::prop_bridge::overlay(&mut scene.props, &snapshot.props);

        // Grounding probe (C100): the model origin sits on the FDM reference
        // point (CG); the lowest animated point should be at the FDM's contact
        // altitude (`alt - agl`). A positive delta means the aircraft floats.
        if let Some(at) = self.contact_probe {
            if at.elapsed() >= Duration::from_secs(1) {
                self.contact_probe = Some(Instant::now());
                if let Some(anim) = scene.anim.as_ref() {
                    let mut lowest = f32::INFINITY;
                    let mut lowest_p = Vec3::ZERO;
                    let mut who = "";
                    for (i, mesh) in anim.scene.meshes.iter().enumerate() {
                        let b = mesh.bounds();
                        if b.is_empty() || !self.anim_visible.get(i).copied().unwrap_or(true) {
                            continue;
                        }
                        // The contact is a *tyre*: aligning on the lowest mesh of
                        // the whole aircraft would sit it on the belly.
                        if !mesh.name.to_ascii_lowercase().contains("tire") {
                            continue;
                        }
                        let m = scene.aircraft_model
                            * self
                                .anim_models
                                .get(i)
                                .map(|p| p.model)
                                .unwrap_or(Mat4::IDENTITY);
                        // Exact vertices (AABB corners are conservative: a
                        // rotated thin surface would fake a low point).
                        let _ = b;
                        for v in &mesh.positions {
                            let w = m.transform_point3(Vec3::from_array(*v));
                            if w.z < lowest {
                                lowest = w.z;
                                lowest_p = w;
                                who = &mesh.name;
                            }
                        }
                    }
                    let contact = fg_scene::geo::geod_to_scene_shifted(
                        live.origin_ecef,
                        shift,
                        st.lat_deg,
                        st.lon_deg,
                        st.alt_m - st.agl_m,
                    );
                    let (_, _, u) = fg_scene::geo::enu_basis(st.lat_deg, st.lon_deg);
                    let up = Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32);
                    let centre = fg_scene::geo::geod_to_scene_shifted(
                        live.origin_ecef,
                        shift,
                        st.lat_deg,
                        st.lon_deg,
                        st.alt_m,
                    );
                    // Project the *full* points: `up` is an ECEF direction, its
                    // x/y components are not negligible.
                    let _ = lowest;
                    let delta = (lowest_p - centre).dot(up) - (contact - centre).dot(up);
                    // Align the model to the FDM contact: the physics decides
                    // where the wheels are, the AC3D gear may be shorter. Only
                    // near the ground, and only for sane values.
                    if st.agl_m > 0.1 && st.agl_m < 5.0 && delta.abs() < 2.0 {
                        self.contact_offset -= delta;
                    }
                    log::debug!(
                        "grounding: offset={:+.2} m gear={:?} lowest '{who}' is {delta:+.2} m from the FDM contact (pitch {:.1} deg, agl {:.2} m)",
                        self.contact_offset,
                        scene.props.get_number("/gear/gear/position-norm", -1.0),
                        st.pitch_deg,
                        st.agl_m
                    );
                }
            }
        }

        // F2: live XML animations (translate/rotate/spin/select) per mesh.
        let dt = self
            .last_snapshot
            .map_or(0.0, |t| t.elapsed().as_secs_f32());
        self.last_snapshot = Some(Instant::now());
        if let Some(anim) = scene.anim.as_mut() {
            let eye_local = scene
                .aircraft_model
                .inverse()
                .transform_point3(self.view.camera(1.0).eye);
            let ctx = fg_assets::live::EvalCtx {
                eye_local: Some(eye_local),
            };
            let stats = anim.evaluate_with(
                &scene.props,
                dt,
                &ctx,
                &mut self.anim_models,
                &mut self.anim_visible,
            );
            if let (Some(renderer), Some(gpu)) = (self.renderer.as_ref(), scene.aircraft.as_ref()) {
                if let Err(e) = renderer.update_mesh_state(gpu, &self.anim_models) {
                    log::warn!("animazioni non applicate: {e}");
                }
            }
            // Cheap fingerprint of the pose: changes when any part moves.
            let pose: f32 = self
                .anim_models
                .iter()
                .map(|p| p.model.to_cols_array().iter().sum::<f32>())
                .sum();
            log::debug!(
                "FG live: lat={:.7} lon={:.7} alt={:.1} m hdg={:.1}° pitch={:.1}° roll={:.1}° anim {} posate / {} nascoste / {} props / pose {:.3} / door_dx={:?}",
                st.lat_deg,
                st.lon_deg,
                st.alt_m,
                st.heading_deg,
                st.pitch_deg,
                st.roll_deg,
                stats.transformed,
                stats.hidden,
                snapshot.props.len(),
                pose,
                snapshot.props.get("/controls/switches/door_dx_coda")
            );
        }
    }
}

/// How a property is written on the control socket: **strings as they are**.
///
/// `as_f64()` turned any string into 0, so a panel showing the engine-start
/// message (`…/starter/gui/autostart-message`, a string) displayed "0" and the
/// sequence looked like it never happened (C152).
fn prop_text(value: &fg_props::PropValue) -> String {
    match value {
        fg_props::PropValue::String(s) => s.to_string(),
        other => format!("{}", other.as_f64()),
    }
}

struct WindowState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// Fullscreen tone-mapping pipeline for this surface format.
    tonemap: wgpu::RenderPipeline,
    /// Camera of the last drawn frame: a click ray has to go through the pixel
    /// that was actually on screen (the switches move, the camera follows the
    /// aircraft).
    last_camera: Option<Camera>,
}

impl App {
    /// Apply the control-socket requests (menus/panels of the launcher).
    ///
    /// This is the "link with the property tree" the panels were missing: a `set`
    /// writes the live tree, sends `/fdm/jsbsim/**` to the FDM (exactly like a
    /// click) and re-poses the aircraft; `run` executes an FG `<binding>` through
    /// the same runner the cockpit uses.
    fn pump_api(&mut self) {
        let Some(rx) = self.api.as_ref() else { return };
        let mut requests: Vec<crate::api::Request> = Vec::new();
        while let Ok(request) = rx.try_recv() {
            requests.push(request);
        }
        if requests.is_empty() {
            return;
        }
        for request in requests {
            let answer = self.apply_api(&request.line);
            let _ = request.reply.send(answer);
        }
        self.repose();
    }

    fn apply_api(&mut self, line: &str) -> String {
        let mut parts = line.split_whitespace();
        let verb = parts.next().unwrap_or_default();
        match verb {
            "set" => {
                let (Some(path), Some(value)) = (parts.next(), parts.next()) else {
                    return "error: use set <path> <value>".into();
                };
                let path = fg_scene::props::normalize_path(path);
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let ty = scene.props.get(&path).map(|v| v.type_name());
                // `set p "testo con spazi"`: gli apici sono del comando, non del
                // valore (è così che la pagina e i menù passano le stringhe).
                let value = value.trim_matches('"');
                let parsed = coerce_value(value, ty);
                scene.props.set(&path, parsed.clone());
                // Same rule as a click: JSBSim's properties go to the physics.
                if let Some(tail) = path.strip_prefix("/fdm/jsbsim/")
                    && let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref())
                {
                    if let Some(number) = Some(parsed.as_f64()) {
                        let _ = tx.send(interact::FdmRequest::Set(tail.to_string(), number));
                    }
                }
                log::info!("api: set {path} = {}", parsed.as_string());
                "ok".into()
            }
            "get" => {
                let Some(path) = parts.next() else {
                    return "error: use get <path>".into();
                };
                let path = fg_scene::props::normalize_path(path);
                match self.scene.as_ref().and_then(|s| s.props.get(&path)) {
                    Some(value) => prop_text(&value),
                    None => "error: no such property".into(),
                }
            }
            "getm" => {
                // Many properties in one round trip: the launcher's panels poll
                // this a few times a second (C118).
                let Some(scene) = self.scene.as_ref() else {
                    return "error: no model".into();
                };
                let mut out = String::new();
                for path in parts {
                    let path = fg_scene::props::normalize_path(path);
                    match scene.props.get(&path) {
                        Some(value) => out.push_str(&format!("{path}={}\n", prop_text(&value))),
                        None => out.push_str(&format!("{path}=\n")),
                    }
                }
                out.push('.');
                out
            }
            "tree" => {
                let prefix = parts.next().unwrap_or("/");
                let Some(scene) = self.scene.as_ref() else {
                    return "error: no model".into();
                };
                let mut out = String::new();
                for (path, value) in scene.props.flatten() {
                    if path.starts_with(prefix) {
                        out.push_str(&format!("{path}={}\n", value.as_f64()));
                    }
                }
                out.push('.');
                out
            }
            "run" => {
                let Some(command) = parts.next() else {
                    return "error: use run <command> <k>=<v> …".into();
                };
                let args: Vec<(String, String)> = parts
                    .filter_map(|a| a.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                let binding = fg_assets::menu::Binding {
                    command: command.to_string(),
                    args,
                    values_list: Vec::new(),
                };
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let physics = interact::Physics {
                    fg: scene.replay.as_ref().map(|r| r.sender()),
                    fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
                };
                let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
                runner.fire(&[binding], None, &[]);
                log::info!("api: run {command}");
                "ok".into()
            }
            _ => "error: use set/run/get/tree".into(),
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let title = "FG renderer 2026 — G91 @ LOWI";
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(self.width, self.height));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                log::error!("finestra: {e}");
                event_loop.exit();
                return;
            }
        };
        let renderer = self.renderer.as_ref().expect("renderer");
        let surface = match renderer.instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                log::error!("surface: {e}");
                event_loop.exit();
                return;
            }
        };
        let caps = surface.get_capabilities(&renderer.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&renderer.device, &config);
        let tonemap = renderer.create_tonemap_pipeline(format);
        log::info!(
            "finestra: {}x{} format={format:?} ({}x{})",
            config.width,
            config.height,
            self.width,
            self.height
        );
        self.state = Some(WindowState {
            window,
            surface,
            config,
            tonemap,
            last_camera: None,
        });
        if let Some(s) = &self.state {
            s.window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    state.config.width = size.width;
                    state.config.height = size.height;
                    // The HDR targets live in the renderer: resize them too.
                    if let Some(renderer) = self.renderer.as_mut() {
                        renderer.resize(size.width, size.height);
                        state.surface.configure(&renderer.device, &state.config);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let renderer = self.renderer.as_ref().expect("renderer");
                let scene = self.scene.as_ref().expect("scene");
                // Intervallo fra frame consecutivi: è il numero che si legge
                // accanto agli fps (`frame N ms`).
                let now = Instant::now();
                if let Some(prev) = self.last_frame_at {
                    self.frame_ms_sum += now.duration_since(prev).as_secs_f64() * 1000.0;
                    self.frame_ms_count += 1;
                }
                self.last_frame_at = Some(now);
                let frame = match state.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f) => f,
                    wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                        state.surface.configure(&renderer.device, &state.config);
                        f
                    }
                    wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                        state.surface.configure(&renderer.device, &state.config);
                        state.window.request_redraw();
                        return;
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded
                    | wgpu::CurrentSurfaceTexture::Validation => return,
                };
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let aspect = state.config.width as f32 / state.config.height as f32;
                let mut camera = match (&scene.view, self.view.enu) {
                    (Some(spec), Some((_, _, up))) => aircraft_camera(
                        spec,
                        scene.aircraft_model,
                        scene.model_center,
                        scene.model_radius,
                        up,
                        aspect,
                        self.look_yaw,
                        self.look_pitch,
                        self.view_zoom,
                    ),
                    _ => self.view.camera(aspect),
                };
                if let Some(dir) = scene.light {
                    camera.light_dir = dir;
                }
                // C122: il punto di vista si sposta con CTRL+frecce, e lo fa
                // muovendo `/sim/current-view/{x,y,z}-offset-m` (le stesse tre
                // proprietà che FG lega a `View::getAdjust*Offset_m`). Qui si
                // applica come traslazione nello spazio della **camera**: la
                // direzione non cambia, quindi il soggetto scorre nel quadro.
                // Nelle viste il valore include l'offset dichiarato dalla vista,
                // quindi conta solo la differenza (a zero la vista è quella
                // dell'aereo).
                let view_adjust = fg_assets::views::view_adjust(&scene.props);
                camera = apply_view_offset(
                    &camera,
                    view_adjust.offset,
                    scene.view.as_ref().map(|v| v.offset).unwrap_or([0.0; 3]),
                );
                // Angoli e zoom: `ab-camera` (e qualunque script) muove anche
                // questi — senza applicarli la camera "si muoveva e non succedeva
                // niente". Yaw attorno alla verticale locale, beccheggio attorno
                // all'asse destro, come `View::getHeadingOffset_deg` in FG.
                if view_adjust.heading_deg.abs() > 1e-4 || view_adjust.pitch_deg.abs() > 1e-4 {
                    let up = camera.up;
                    let yaw = glam::Quat::from_axis_angle(up, view_adjust.heading_deg.to_radians());
                    let right = yaw * camera.forward.cross(up).normalize_or_zero();
                    let pitch =
                        glam::Quat::from_axis_angle(right, view_adjust.pitch_deg.to_radians());
                    let forward = (pitch * yaw * camera.forward).normalize_or_zero();
                    let up = (pitch * yaw * camera.up).normalize_or_zero();
                    let mut moved = fg_render::Camera::look_dir(
                        camera.eye,
                        forward,
                        up,
                        camera.fov_deg,
                        camera.aspect,
                        camera.near,
                        camera.far,
                    );
                    keep_passes(&camera, &mut moved);
                    camera = moved;
                }
                if let Some(fov) = view_adjust.fov_deg
                    && (fov - camera.fov_deg).abs() > 1e-3
                {
                    // Lo zoom è il campo visivo di FG: si ricostruisce la
                    // proiezione con lo stesso occhio e la stessa direzione.
                    let mut zoomed = fg_render::Camera::look_dir(
                        camera.eye,
                        camera.forward,
                        camera.up,
                        fov,
                        camera.aspect,
                        camera.near,
                        camera.far,
                    );
                    keep_passes(&camera, &mut zoomed);
                    camera = zoomed;
                }
                let adjust = view_adjust.offset;
                if adjust != self.pan_logged {
                    self.pan_logged = adjust;
                    log::debug!(
                        "vista: offset {:?} angoli ({:.1}, {:.1}) fov {:.0} -> eye=({:.2}, {:.2}, {:.2})",
                        adjust.map(|v| (v * 100.0).round() / 100.0),
                        view_adjust.heading_deg,
                        view_adjust.pitch_deg,
                        view_adjust.fov_deg.unwrap_or(camera.fov_deg),
                        camera.eye.x,
                        camera.eye.y,
                        camera.eye.z
                    );
                }
                // C120: la camera si ferma sul terreno. Sotto il terreno si
                // guarda la scena dal di sotto (pista vista da sotto, cielo
                // attraverso i buchi), che non è una vista utile: l'occhio
                // viene alzato lungo la verticale locale e la mira resta
                // sull'aereo.
                if let Some(ground) = scene.ground.as_ref() {
                    let shift = scene.shift.unwrap_or([0.0; 3]);
                    // Vista interna: l'occhio è dentro l'aereo, nessuna mira da
                    // correggere. Esterna e orbita guardano il baricentro.
                    let pivot = match (&scene.view, self.view.enu) {
                        (Some(spec), _) if spec.internal => None,
                        (Some(_), _) => {
                            Some(scene.aircraft_model.transform_point3(scene.model_center))
                        }
                        (None, Some(_)) => self.view.center,
                        (None, None) => None,
                    };
                    let lift = ground.lift(&mut camera, shift, pivot);
                    if lift > 0.0 {
                        log::trace!("camera: alzata di {lift:.2} m sul terreno");
                    }
                    if !self.ground_logged {
                        self.ground_logged = true;
                        match ground.height_under(camera.eye, shift) {
                            Some(h) => {
                                log::info!("ground: camera {h:.2} m above the terrain under it")
                            }
                            None => log::info!("ground: no terrain under the camera"),
                        }
                    }
                }
                let shift_m = scene.shift_matrix();
                let mut groups: Vec<DrawGroup<'_>> = Vec::new();
                if let Some(s) = &scene.static_scene {
                    groups.push(DrawGroup::new(s, shift_m));
                }
                if let Some(s) = &scene.aircraft {
                    groups.push(DrawGroup::new(s, scene.aircraft_model));
                }
                // Click rays are cast with the camera that produced this frame.
                state.last_camera = Some(camera);
                let cb = renderer.render_to_view(&view, &state.tonemap, &groups, &camera);
                renderer.queue.submit(Some(cb));
                renderer.queue.present(frame);

                // Window frame rate (GPU throttled by the FIFO present mode).
                self.frames += 1;
                if self.fps_t0.elapsed() >= Duration::from_secs(2) {
                    let fps = f64::from(self.frames) / self.fps_t0.elapsed().as_secs_f64();
                    let avg_ms = if self.frame_ms_count > 0 {
                        self.frame_ms_sum / f64::from(self.frame_ms_count)
                    } else {
                        0.0
                    };
                    let gpu = renderer
                        .gpu_timings()
                        .map(|t| {
                            t.iter()
                                .map(|(label, ms)| format!("{label}={ms:.2}"))
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_else(|| "timestamps non disponibili".into());
                    log::info!("finestra: {fps:.1} fps, frame {avg_ms:.1} ms, gpu {gpu}");
                    self.frames = 0;
                    self.frame_ms_sum = 0.0;
                    self.frame_ms_count = 0;
                    self.fps_t0 = Instant::now();
                }

                // Synthetic click (`--click-at`): the very same path as a mouse
                // click, once, with the camera of the frame just drawn. Placed
                // after the frame-rate log so the renderer borrow has ended.
                if let Some((x, y, dx, dy, button)) = self.pending_click.take() {
                    let camera = self.state.as_ref().and_then(|s| s.last_camera);
                    let (w, h) = self
                        .state
                        .as_ref()
                        .map(|s| (s.config.width, s.config.height))
                        .unwrap_or((0, 0));
                    if let Some(camera) = camera {
                        log::info!(
                            "click: synthetic {} at ({x},{y}) of {w}x{h} (button {button})",
                            if dx == 0.0 && dy == 0.0 {
                                "click"
                            } else {
                                "drag"
                            }
                        );
                        let start = (f64::from(x), f64::from(y));
                        self.last_cursor = Some(start);
                        // A real mouse moves onto the object before pressing.
                        self.hover_at(camera, w, h, start);
                        if self.press_at(camera, w, h, button, start) {
                            // A drag is a series of motion events, like a mouse.
                            if dx != 0.0 || dy != 0.0 {
                                for step in 1..=4 {
                                    let f = f64::from(step) / 4.0;
                                    let pos = (
                                        f64::from(x) + f64::from(dx) * f,
                                        f64::from(y) + f64::from(dy) * f,
                                    );
                                    self.moved_at(pos);
                                    self.last_cursor = Some(pos);
                                }
                            }
                            self.release_at(button as u8);
                        }
                    }
                }
            }
            WindowEvent::MouseInput {
                state: button_state,
                button,
                ..
            } => {
                // Left click first asks the cockpit: if a `<pick>` is under the
                // cursor, the click belongs to the aircraft (FG does the same)
                // and the camera does not start dragging.
                if matches!(button, MouseButton::Left | MouseButton::Middle)
                    && button_state == ElementState::Pressed
                {
                    let camera = state.last_camera;
                    let (w, h) = (state.config.width, state.config.height);
                    let pos = self.last_cursor;
                    let number = if matches!(button, MouseButton::Left) {
                        0
                    } else {
                        1
                    };
                    if let (Some(camera), Some(pos)) = (camera, pos)
                        && self.press_at(camera, w, h, number, pos)
                    {
                        return; // the cockpit took the button: no camera drag
                    }
                }
                if matches!(button, MouseButton::Left | MouseButton::Middle)
                    && button_state == ElementState::Released
                {
                    self.release_at(if matches!(button, MouseButton::Left) {
                        0
                    } else {
                        1
                    });
                }
                // Sinistro: orbita della camera libera. Destro: **ruota la
                // vista** (anche interna), come il mouse-look di FG (C82).
                if matches!(button, MouseButton::Left | MouseButton::Right) {
                    self.dragging = button_state == ElementState::Pressed;
                    if !self.dragging {
                        self.last_cursor = None;
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let pos = (position.x, position.y);
                if !self.held.is_empty() {
                    // A control is held: the motion is a drag, not a camera move.
                    self.moved_at(pos);
                    self.last_cursor = Some(pos);
                    return;
                }
                if self.dragging {
                    if let Some((lx, ly)) = self.last_cursor {
                        let dx = position.x - lx;
                        let dy = position.y - ly;
                        let has_view = self
                            .scene
                            .as_ref()
                            .map(|s| s.view.is_some())
                            .unwrap_or(false);
                        if has_view {
                            // vista dell'aereo: si ruota lo sguardo, non l'orbita
                            self.look_yaw = (self.look_yaw + dx as f32 * 0.3).rem_euclid(360.0);
                            self.look_pitch =
                                (self.look_pitch - dy as f32 * 0.3).clamp(-85.0, 85.0);
                        } else {
                            self.view.yaw += dx as f32 * 0.4;
                            self.view.pitch =
                                (self.view.pitch - dy as f32 * 0.4).clamp(-85.0, 85.0);
                        }
                    }
                    self.last_cursor = Some(pos);
                } else {
                    self.last_cursor = Some(pos);
                    // Hover: `<hovered>` bindings and FG's cursor (hand over a
                    // panel, resize arrows over a knob).
                    if let Some(camera) = self.state.as_ref().and_then(|s| s.last_camera) {
                        let (w, h) = self
                            .state
                            .as_ref()
                            .map(|s| (s.config.width, s.config.height))
                            .unwrap_or((0, 0));
                        self.hover_at(camera, w, h, pos);
                    }
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.mods.shift = mods.state().shift_key();
                self.mods.alt = mods.state().alt_key();
                self.ctrl = mods.state().control_key();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 50.0,
                };
                // FG sends a wheel turn to the picks as button 3 (up) or 4
                // (down), press and release in the same event: a knob steps.
                if d.abs() > 0.0
                    && let (Some(camera), Some(pos)) = (
                        self.state.as_ref().and_then(|s| s.last_camera),
                        self.last_cursor,
                    )
                {
                    let (w, h) = self
                        .state
                        .as_ref()
                        .map(|s| (s.config.width, s.config.height))
                        .unwrap_or((0, 0));
                    let button = if d > 0.0 { 3 } else { 4 };
                    if self.press_at(camera, w, h, button, pos) {
                        self.release_at(button as u8);
                        return; // the knob consumed the wheel: no camera zoom
                    }
                }
                // Con una vista attiva la rotellina fa **zoom sullo sguardo**
                // (fov diviso per lo zoom, come il campo visivo di FG).
                let has_view = self
                    .scene
                    .as_ref()
                    .map(|s| s.view.is_some())
                    .unwrap_or(false);
                if has_view {
                    self.view_zoom = (self.view_zoom * (1.0 + d * 0.15)).clamp(0.2, 12.0);
                } else {
                    self.view.zoom = (self.view.zoom * (1.0 - d * 0.1)).clamp(0.1, 20.0);
                }
            }
            // I modificatori si leggono anche dai tasti stessi: se CTRL o SHIFT
            // erano già premuti quando la finestra ha preso il fuoco, il solo
            // `ModifiersChanged` può non arrivare e il comando sembrerebbe
            // ignorato (C122).
            WindowEvent::KeyboardInput { event, .. }
                if matches!(
                    &event.logical_key,
                    winit::keyboard::Key::Named(
                        winit::keyboard::NamedKey::Control | winit::keyboard::NamedKey::Shift
                    )
                ) =>
            {
                let pressed = event.state == ElementState::Pressed;
                match &event.logical_key {
                    winit::keyboard::Key::Named(winit::keyboard::NamedKey::Control) => {
                        self.ctrl = pressed;
                    }
                    _ => self.mods.shift = pressed,
                }
            }
            // CTRL+SHIFT+frecce: trasla il punto di vista (C122). SHIFT è parte
            // dell'accordo: isolato dai comandi del window manager.
            //
            // Con le viste attive muove `/sim/current-view/{x,y,z}-offset-m`, cioè le stesse
            // proprietà che in FG muovono gli assi del joystick
            // (`Input/Joysticks/Saitek/X52.xml`); senza vista sposta l'orbita.
            // Frecce: sinistra/destra e **avanti/indietro** (Up = verso
            // l'aereo, Down = via), PageUp/PageDown = su/giù.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && self.ctrl
                    && self.mods.shift
                    && pan_axis(&event.logical_key).is_some() =>
            {
                self.pan_view(&event.logical_key);
            }
            // `Esc` = torna alla vista principale (non chiude: per uscire si
            // chiude la finestra o si preme `Q`) (C87).
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key
                        == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape) =>
            {
                self.reset_view();
            }
            // `Q` chiude il visualizzatore.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && letter_key(&event.logical_key) == Some('q') =>
            {
                event_loop.exit();
            }
            // `V` / **`CTRL+V`** = prossima vista dell'aereo (CTRL+V di FG);
            // `Shift+V` = precedente.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && letter_key(&event.logical_key) == Some('v') =>
            {
                self.cycle_view();
            }
            // Ogni altro tasto a livello trace: se un comando "non funziona",
            // questo dice se l'evento arriva e con quali modificatori. Ultimo,
            // così non ruba gli eventi a `Esc`/`Q`/`V`.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && log::log_enabled!(log::Level::Trace) =>
            {
                log::trace!(
                    "tasto {:?} ctrl={} shift={} alt={}",
                    event.logical_key,
                    self.ctrl,
                    self.mods.shift,
                    self.mods.alt
                );
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        self.pump_api();
        let dt = self
            .last_snapshot
            .map_or(0.0, |t| t.elapsed().as_secs_f32());
        self.poll_fg();
        self.pump_nasal(dt);
        // Repeats of a held control (knob and `<repeatable>` picks).
        self.update_held(f64::from(dt));
        if let Some(s) = &self.state {
            s.window.request_redraw();
        }
    }
}

/// Direction from the sun, in scene coordinates (see `fgviewer::sun_light_dir`).
fn fgviewer_light(props: &fg_scene::props::PropMap, lat_deg: f64, lon_deg: f64) -> Option<Vec3> {
    use fg_scene::props::get_number;
    let x = get_number(props, "/ephemeris/sun/local/x", f64::NAN);
    let y = get_number(props, "/ephemeris/sun/local/y", f64::NAN);
    let z = get_number(props, "/ephemeris/sun/local/z", f64::NAN);
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    let (e, n, u) = fg_scene::geo::enu_basis(lat_deg, lon_deg);
    let vec = |b: [f64; 3], k: f64| Vec3::new(b[0] as f32, b[1] as f32, b[2] as f32) * k as f32;
    let to_sun = (vec(n, x) + vec(e, y) + vec(u, z)).normalize_or(Vec3::Y);
    Some(-to_sun)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_scene::{Blend, Material, Mesh};

    /// Flat terrain at `height`: the single thing the clamp needs.
    fn ground_at(height: f32) -> Ground {
        let mut scene = Scene::new();
        scene.push(Mesh {
            name: "terrain".into(),
            positions: vec![
                [-100.0, -100.0, height],
                [100.0, -100.0, height],
                [100.0, 100.0, height],
                [-100.0, 100.0, height],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Material::default(),
            texture: None,
            blend: Blend::Opaque,
            casts_shadow: false,
            wrap: true,
            double_sided: false,
        });
        Ground {
            scene,
            frame: LocalFrame::identity(Vec3::ZERO),
        }
    }

    /// The G91's cockpit view, as the aircraft declares it (`G91-views.xml`,
    /// view 0): 0.815 m up, 2.6 m forward of the origin, looking 12.6 deg down.
    fn cockpit_view() -> fg_assets::views::ViewSpec {
        fg_assets::views::ViewSpec {
            number: 0,
            name: "Pilot".into(),
            kind: "lookfrom".into(),
            internal: true,
            from_model: true,
            offset: [0.0, 0.815, -2.6],
            pitch_offset_deg: -12.6,
            fov_deg: 75.0,
            near_m: 0.1,
            far_m: 120_000.0,
            ..Default::default()
        }
    }

    #[test]
    fn the_cockpit_view_looks_down_and_a_heading_offset_turns_left() {
        // Model axes: X aft, Y right, Z up; world = model with an identity root.
        let spec = cockpit_view();
        let camera = aircraft_camera(
            &spec,
            Mat4::IDENTITY,
            Vec3::ZERO,
            3.0,
            Vec3::Z,
            1.6,
            0.0,
            0.0,
            1.0,
        );
        // The eye sits in the cockpit and the view looks **down** (FG's negative
        // pitch offset): the sign is the one FlightGear's own rotation gives.
        assert!((camera.eye.z - 0.815).abs() < 1e-4, "eye {camera:?}");
        assert!(camera.eye.x < -2.5, "l'occhio e' avanti: {:?}", camera.eye);
        let expected = -12.6_f32.to_radians().sin();
        assert!(
            (camera.forward.z - expected).abs() < 1e-3,
            "forward {:?} (atteso z={expected})",
            camera.forward
        );
        // A positive heading offset turns the view **left**: in the model frame
        // that is -Y (Y is right), matching FG's `-heading-offset-deg`.
        let mut turned = cockpit_view();
        turned.heading_offset_deg = 10.0;
        let camera = aircraft_camera(
            &turned,
            Mat4::IDENTITY,
            Vec3::ZERO,
            3.0,
            Vec3::Z,
            1.6,
            0.0,
            0.0,
            1.0,
        );
        assert!(
            camera.forward.y < -0.1,
            "heading positivo gira a sinistra: {:?}",
            camera.forward
        );
    }

    #[test]
    fn the_eye_stops_at_the_terrain_and_keeps_the_pivot_in_view() {
        let ground = ground_at(583.0);
        let pivot = Vec3::new(0.0, 0.0, 584.0);
        // 20 m under the terrain, aimed at the aircraft: the "from below" view.
        let mut camera = Camera::look_at_fov(
            Vec3::new(0.0, -20.0, 563.0),
            pivot,
            Vec3::Z,
            45.0,
            1.6,
            0.05,
            1000.0,
        );
        let lift = ground.lift(&mut camera, [0.0; 3], Some(pivot));
        assert!(
            (lift - (583.0 + GROUND_MARGIN - 563.0)).abs() < 1e-3,
            "lift {lift}"
        );
        assert!(
            (camera.eye.z - (583.0 + GROUND_MARGIN)).abs() < 1e-3,
            "eye z {}",
            camera.eye.z
        );
        // Still aimed at the pivot: the aircraft does not leave the frame.
        let to_pivot = (pivot - camera.eye).normalize();
        assert!(
            to_pivot.dot(camera.forward) > 0.999,
            "forward {:?}",
            camera.forward
        );
    }

    #[test]
    fn ctrl_v_arrives_as_a_control_code() {
        use winit::keyboard::{Key, NamedKey};
        assert_eq!(letter_key(&Key::Character("v".into())), Some('v'));
        assert_eq!(letter_key(&Key::Character("V".into())), Some('v'));
        // On the wire CTRL+V is 0x16, not "v": this is why CTL+V did nothing.
        assert_eq!(letter_key(&Key::Character("\u{16}".into())), Some('v'));
        assert_eq!(letter_key(&Key::Character("\u{11}".into())), Some('q'));
        assert_eq!(letter_key(&Key::Character("vv".into())), None);
        assert_eq!(letter_key(&Key::Named(NamedKey::Escape)), None);
    }

    #[test]
    fn ctrl_shift_arrows_walk_the_viewpoint() {
        use winit::keyboard::{Key, NamedKey};
        // left/right = x; up/down = forward/back (Up goes **towards** the
        // aircraft, and z is "back"); PageUp/PageDown = up/down.
        assert_eq!(pan_axis(&Key::Named(NamedKey::ArrowRight)), Some((0, 1.0)));
        assert_eq!(pan_axis(&Key::Named(NamedKey::ArrowLeft)), Some((0, -1.0)));
        assert_eq!(pan_axis(&Key::Named(NamedKey::ArrowUp)), Some((2, -1.0)));
        assert_eq!(pan_axis(&Key::Named(NamedKey::ArrowDown)), Some((2, 1.0)));
        assert_eq!(pan_axis(&Key::Named(NamedKey::PageUp)), Some((1, 1.0)));
        assert_eq!(pan_axis(&Key::Named(NamedKey::PageDown)), Some((1, -1.0)));
        // Anything else is not a pan (the chord itself is checked in the handler).
        assert_eq!(pan_axis(&Key::Character("v".into())), None);
        assert_eq!(pan_axis(&Key::Named(NamedKey::Escape)), None);
    }

    #[test]
    fn walking_forward_gets_closer_to_the_aircraft() {
        use winit::keyboard::{Key, NamedKey};
        let eye = Vec3::new(20.0, 0.0, 590.0);
        let pivot = Vec3::new(0.0, 0.0, 585.0);
        let camera = Camera::look_at_fov(eye, pivot, Vec3::Z, 45.0, 1.6, 0.05, 1000.0);
        let before = (pivot - camera.eye).length();
        let (axis, direction) = pan_axis(&Key::Named(NamedKey::ArrowUp)).unwrap();
        let mut adjust = [0.0; 3];
        adjust[axis] = direction * VIEW_PAN_STEP;
        let closer = apply_view_offset(&camera, adjust, [0.0; 3]);
        let after = (pivot - closer.eye).length();
        assert!(after < before, "{after} !< {before}");
        // Down walks away, back to where we started and further.
        let (axis, direction) = pan_axis(&Key::Named(NamedKey::ArrowDown)).unwrap();
        let mut adjust = [0.0; 3];
        adjust[axis] = direction * VIEW_PAN_STEP;
        let away = apply_view_offset(&camera, adjust, [0.0; 3]);
        assert!((pivot - away.eye).length() > before);
    }

    #[test]
    fn the_viewpoint_offset_moves_the_eye_and_not_the_direction() {
        // CTRL+arrows (C122): the eye slides in camera space, the aim stays.
        let eye = Vec3::new(10.0, 0.0, 600.0);
        let target = Vec3::new(0.0, 0.0, 583.0);
        let camera = Camera::look_at_fov(eye, target, Vec3::Z, 45.0, 1.6, 0.05, 1000.0);
        // x right, y up, z back: 2 m right, 1 m up, 0.5 m back.
        let moved = apply_view_offset(&camera, [2.0, 1.0, 0.5], [0.0; 3]);
        let expected = eye + camera.right * 2.0 + camera.up * 1.0 - camera.forward * 0.5;
        assert!(
            (moved.eye - expected).length() < 1e-4,
            "eye {:?} != {expected:?}",
            moved.eye
        );
        // (1e-5: `look_dir` re-normalises `eye + forward`, i.e. f32 rounding.)
        assert!(
            (moved.forward - camera.forward).length() < 1e-5,
            "the direction must not change: {:?} vs {:?}",
            moved.forward,
            camera.forward
        );
        // The property includes the view's own offset: only the difference pans.
        assert_eq!(
            apply_view_offset(&camera, [0.0, 0.815, -2.6], [0.0, 0.815, -2.6]).eye,
            eye
        );
        // No offset, no work.
        assert_eq!(apply_view_offset(&camera, [0.0; 3], [0.0; 3]).eye, eye);
    }

    #[test]
    fn an_eye_above_the_terrain_is_left_alone() {
        let ground = ground_at(583.0);
        let pivot = Vec3::new(0.0, 0.0, 584.0);
        let eye = Vec3::new(0.0, -20.0, 600.0);
        let mut camera = Camera::look_at_fov(eye, pivot, Vec3::Z, 45.0, 1.6, 0.05, 1000.0);
        assert_eq!(ground.lift(&mut camera, [0.0; 3], Some(pivot)), 0.0);
        assert_eq!(camera.eye, eye);
    }

    #[test]
    fn the_lift_is_measured_in_the_floating_origin() {
        // The camera is in the shifted frame (C97), the terrain is not.
        let ground = ground_at(583.0);
        let mut camera = Camera::look_dir(
            Vec3::new(0.0, 0.0, -20.0),
            Vec3::X,
            Vec3::Z,
            45.0,
            1.6,
            0.05,
            1000.0,
        );
        let lift = ground.lift(&mut camera, [0.0, 0.0, 600.0], None);
        assert!(
            (lift - (583.0 + GROUND_MARGIN - 580.0)).abs() < 1e-3,
            "lift {lift}"
        );
        // Outside the tile there is nothing to hit: no lift.
        let mut off_tile = Camera::look_dir(
            Vec3::new(5000.0, 0.0, -20.0),
            Vec3::X,
            Vec3::Z,
            45.0,
            1.6,
            0.05,
            1000.0,
        );
        assert_eq!(ground.lift(&mut off_tile, [0.0; 3], None), 0.0);
    }
}
