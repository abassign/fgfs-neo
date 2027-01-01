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
use fg_render::hud::Target as HudTarget;
use fg_render::{Camera, DrawGroup, GpuScene, Renderer};
use fg_scene::{
    Aabb, MeshPose, Scene,
    ground::{LocalFrame, TerrainHeights},
};
use glam::{Mat4, Vec3};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::interact;
use crate::keymap::{VIEW_PAN_STEP, letter_key, pan_axis};
pub use crate::view_offset::apply_view_offset;
use crate::view_offset::keep_passes;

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

/// Whether a wheel turn zooms the camera (C214).
///
/// - `ctrl`: CTRL+wheel zooms in every view (C203/C204).
/// - Without CTRL the wheel first goes to the control under the cursor (FG's
///   buttons 3/4, C186); in **external** views (no view, or an external one)
///   a turn nobody consumed falls back to zoom, like FG. That also covers the
///   case where the window does not have keyboard focus: Wayland delivers the
///   pointer events but the modifier state only to the focused surface, so
///   `self.ctrl` stays false and CTRL+wheel looked dead in the external views.
fn wheel_zooms(ctrl: bool, external: bool, control_took_it: bool) -> bool {
    ctrl || (!control_took_it && external)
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
    /// Triangles bucketed in the local frame (one query touches one cell).
    pub heights: TerrainHeights,
    pub frame: LocalFrame,
}

impl Ground {
    /// Index `scene` for the camera clamp (the grid is built once per terrain).
    pub fn new(scene: &Scene, frame: LocalFrame) -> Self {
        Self {
            heights: TerrainHeights::build(scene, &frame),
            frame,
        }
    }

    /// Raises `camera` until its eye is above the terrain, keeping it aimed at
    /// `pivot` (the aircraft) when it was looking at a point. Returns the lift in
    /// metres, `0.0` when the eye was already above the ground.
    ///
    /// `shift` is the f64 floating origin of the camera coordinates (C97): the
    /// terrain is not shifted, the camera is.
    pub fn lift(&self, camera: &mut Camera, shift: [f64; 3], pivot: Option<Vec3>) -> f32 {
        let eye_tile = camera.eye + Vec3::new(shift[0] as f32, shift[1] as f32, shift[2] as f32);
        let local = self.frame.to_local(eye_tile);
        let Some(height) = self.heights.height(local.x, local.y) else {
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
        self.heights.height(local.x, local.y).map(|h| local.z - h)
    }

    /// Terrain elevation (metres, same datum as `alt` in `placement_matrix`)
    /// at a geodetic position, from the unshifted terrain scene.
    pub fn geod_height(&self, origin_ecef: [f64; 3], lat: f64, lon: f64) -> Option<f64> {
        let p = fg_scene::geo::geod_to_scene64(origin_ecef, lat, lon, 0.0);
        let local = self
            .frame
            .to_local(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32));
        let h = self
            .heights
            .height(local.x, local.y)
            .or_else(|| self.heights.height_near(local.x, local.y, 2.0))?;
        Some(f64::from(h - local.z))
    }
}

/// GPU scenes plus the transform of the aircraft group and its animations.
pub struct WindowScene {
    pub static_scene: Option<GpuScene>,
    /// OpenStreetMap layer (roads/railways/buildings, C220), drawn in the same
    /// shifted frame as the terrain; `None` when the [OSM] tab has it off.
    pub osm_scene: Option<GpuScene>,
    /// Airport lights as 3D objects (C232), own GPU scene plus metadata for
    /// the per-frame poses (day/night, PAPI sectors, REIL flash).
    pub airport_lights: Option<GpuScene>,
    pub airport_lights_meta: Option<fg_assets::airport_lights::AirportLights>,
    /// Centre the current airport light set was built around, and the navdata
    /// store used to rebuild it when the aircraft flies elsewhere (C233).
    pub airport_lights_ref: Option<(f64, f64)>,
    pub airport_models_sig: Option<String>,
    pub nav_store: Option<Arc<fg_assets::navdata::Store>>,
    /// Terrain pager on FlightGear's scenery (`--scenery`): re-centres when the
    /// aircraft enters another bucket.
    pub world: Option<crate::world::World>,
    pub aircraft: Option<GpuScene>,
    pub aircraft_model: Mat4,
    /// Built-in UFO pointer (C222): state and terrain clamp run in the frame
    /// loop; `None` for normal aircraft.
    pub ufo: Option<crate::ufo::Ufo>,
    /// Model matrix of the UFO viewpoint (used by view 0); independent from
    /// `aircraft_model` when a real aircraft is loaded too.
    pub ufo_model: Mat4,
    /// True when a real aircraft scene was loaded (`--aircraft`/`--ac`), so the
    /// UFO is an extra viewpoint around it instead of the only model.
    pub has_aircraft: bool,
    /// ECEF origin of the scenery frame, for placing the UFO pointer as it moves.
    pub origin_ecef: Option<[f64; 3]>,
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
    /// `/fdm/jsbsim/`): rispedire alla fisica il valore che ha appena mandato
    /// sarebbe un rimbalzo (vedi [`fdm_commands`](Self::fdm_commands)).
    pub fdm_outputs: Vec<String>,
    /// I root FG che il modello **legge** (`/controls`, `/gear`, …): una
    /// scrittura lì viaggia al processo FDM (C162).
    pub fdm_roots: Vec<String>,
    /// Le proprietà che gli script dell'aereo **scrivono**
    /// (`setprop("/fdm/jsbsim/…")`): sono comandi, e viaggiano anche quando
    /// l'FDM le pubblica (C159).
    pub fdm_commands: Vec<String>,
    /// Absolute FG-side paths the FDM's own systems write (C249).
    pub fdm_written: Vec<String>,
    /// Regia Nasal dell'aereo (timer + listener), se non c'è FG.
    pub nasal: Option<fg_assets::nasal_host::NasalRuntime>,
    /// Live Canvas surfaces (C215): aircraft data root and the placements whose
    /// textures were composed at load.
    pub canvas_root: Option<std::path::PathBuf>,
    pub canvas_initial: Vec<fg_assets::canvas::CanvasPlacement>,
    /// Live livery switch (C216): aircraft data root and the (mesh, slot) pairs
    /// that carry a livery texture.
    pub livery_root: Option<std::path::PathBuf>,
    pub livery_slots: Vec<(usize, u8)>,
    /// Il navigatore di rotta (`FGRouteMgr`, A18/R5): specchia il piano in
    /// `/autopilot/route-manager/*`, legge il nodo `input` (i comandi `@CLEAR` /
    /// `@ACTIVATE` / `@INSERTn:` di FG) e pubblica ogni frame la guida —
    /// distanza e rilevamento dal waypoint attivo, `wp[1]`, `wp-last`, `ete`.
    pub route: Option<fg_route::RouteManager>,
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
    /// Moon: (direction towards it, illuminated fraction 0..1, phase 0..1).
    pub moon: Option<(Vec3, f32, f32)>,
    /// Floating origin (C97): spostamento in f64 della scena, fissato alla
    /// posizione iniziale dell'aereo. Senza, a ~1.3 km dall'origine il passo
    /// f32 (0,155 mm) confonde gli strati dei pannelli incisi e muovendo la
    /// camera il loro ordine di profondità si rimescola.
    pub shift: Option<[f64; 3]>,
    /// Terreno su cui la camera non deve scendere (C120).
    pub ground: Option<Ground>,
    /// Geodetic position for the sun when there is no live FDM (`--at`/`--focus`).
    pub geod: Option<(f64, f64)>,
    /// FlightGear's 2D HUD (`/sim/hud/*`): drawn after tone mapping, in its own
    /// pass, from the labels of `$FG_ROOT/Huds/<path>`.
    pub hud: crate::hud::Runtime,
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

/// Live link to a running simulator: a reader thread sends coherent snapshots
/// through a channel (the event loop only drains it).
///
/// The transport is a [`fg_sim::live::SimLink`]: JSBSim child process, FG's
/// websocket mirror or its httpd. This struct is the *only* thing the window
/// knows about it, so a new transport never touches this file.
pub struct LiveBridge {
    pub rx: Receiver<fg_sim::Snapshot>,
    /// Commands for the link: what a cockpit `<pick>` writes has to reach the
    /// physics, not just our tree (C102). `None` when the link cannot be
    /// written (FlightGear's mirror is read-only: the app replays bindings).
    pub commands: Option<interact::FdmSender>,
    pub origin_ecef: [f64; 3],
    pub follow: bool,
}

impl LiveBridge {
    /// Start the reader thread on `link`.
    pub fn spawn(
        link: Box<dyn fg_sim::live::SimLink>,
        options: fg_sim::live::Options,
        origin_ecef: [f64; 3],
        follow: bool,
    ) -> Self {
        let (tx, rx) = channel();
        let (cmd_tx, cmd_rx) = channel::<fg_sim::live::Command>();
        // Only a link that answers reads is worth a command channel.
        let commands = link.capabilities().pipelined.then_some(cmd_tx);
        fg_sim::live::spawn(link, options, tx, cmd_rx);
        Self {
            rx,
            commands,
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

pub use crate::view_camera::aircraft_camera;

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
    /// FG data root, for the joystick input profiles (`Input/Joysticks`).
    pub fgdata: Option<std::path::PathBuf>,
    /// Views the `V` key may cycle (from the View tab); `None` = all.
    pub views_enabled: Option<Vec<i32>>,
}

#[allow(clippy::too_many_arguments)]
/// Keys that drive the built-in UFO viewpoint (C222): W/S forward/back,
/// R/F (or Home/End) rise/fall, A/D strafe, arrows roll/pitch, Z/X rudder,
/// PageUp/PageDown throttle, B reverse.
/// Keys that drive the built-in UFO viewpoint (C228): arrows = movement
/// directions relative to the view, PageUp/PageDown = rise/fall, End = stop.
fn ufo_key(key: &winit::keyboard::Key) -> Option<&'static str> {
    use winit::keyboard::{Key, NamedKey};
    match key {
        Key::Named(NamedKey::ArrowUp) => Some("ArrowUp"),
        Key::Named(NamedKey::ArrowDown) => Some("ArrowDown"),
        Key::Named(NamedKey::ArrowLeft) => Some("ArrowLeft"),
        Key::Named(NamedKey::ArrowRight) => Some("ArrowRight"),
        Key::Named(NamedKey::PageUp) => Some("PageUp"),
        Key::Named(NamedKey::PageDown) => Some("PageDown"),
        Key::Named(NamedKey::End) => Some("End"),
        _ => None,
    }
}

pub fn run(
    renderer: Renderer,
    scene: WindowScene,
    view: View,
    start: StartView,
) -> anyhow::Result<()> {
    let event_loop = EventLoop::new().context("EventLoop::new")?;
    event_loop.set_control_flow(ControlFlow::Poll);
    if scene.ufo.is_some() {
        log::info!(
            "UFO: frecce = direzioni di spostamento · PgUp/PgDn = sali/scendi · Fine = velocità zero · tasto destro = guarda · V vista"
        );
    }
    let clock_base = crate::clock::base_from_tree(&scene.props);
    let enabled_views = start
        .views_enabled
        .unwrap_or_else(|| scene.views.iter().map(|v| v.number).collect());
    let canvas_live =
        crate::canvas_live::CanvasLive::new(scene.canvas_root.clone(), &scene.canvas_initial);
    let livery_live = crate::livery_live::LiveryLive::new(
        scene.livery_root.clone(),
        scene.livery_slots.clone(),
        &scene.props,
    );
    let mut app = App {
        renderer: Some(renderer),
        scene: Some(scene),
        view,
        width: start.width,
        height: start.height,
        state: None,
        dragging: false,
        right_held: false,
        hover_logged: None,
        status: String::new(),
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
        clock_base,
        clock_published: u64::MAX,
        clock_gmt_written: String::new(),
        latitude: None,
        longitude: 0.0,
        pilot_g_damped: 1.0,
        instruments: crate::instruments::Instruments::default(),
        last_snapshot: None,
        contact_probe: Some(Instant::now()),
        contact_offset: 0.0,
        ground_logged: false,
        pending_click: start.click_at,
        ground_follow: crate::ground_follow::GroundFollow::new(),
        route_input: None,
        route_mirror: None,
        gps: fg_route::Gps::default(),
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
        control: crate::control::Runtime::new(start.fgdata),
        enabled_views,
        screenshot_dir: crate::screenshot::saved_dir(),
        pending_screenshot: false,
        canvas_live,
        livery_live,
        instrument_feed: crate::instrument_feed::InstrumentFeed::new(),
        key_commands: crate::key_commands::KeyCommands::new(),
        ufo_keys: Vec::new(),
        ufo_last: Instant::now(),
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
    /// Tasto destro premuto: oltre a ruotare lo sguardo, è il modificatore che
    /// manda la rotellina al comando sotto il cursore (abitudine comune: tasto
    /// destro + rotella, come lo scroll di una finestra).
    right_held: bool,
    /// Ultimo bersaglio loggato dall'hover (per non stampare a ogni pixel).
    hover_logged: Option<usize>,
    /// Riga di stato nella barra del titolo: dice cosa vede il mouse e cosa ha
    /// consumato un tasto o la rotellina. Un log da leggere mentre si punta è
    /// inutile; il titolo si guarda.
    status: String,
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
    /// Inizio della sessione: alimenta `/sim/time/*` (FG le aggiorna ogni frame,
    /// e gli script degli aerei le leggono: `ab-camera`, cronometri, timer).
    session_start: Instant,
    /// UTC instant the session started from: `/sim/time/gmt` when the caller set
    /// it (a `--prop` from the launcher), the system clock otherwise. The clock
    /// published into the tree and the aircraft's own gauge advance from here.
    clock_base: i64,
    /// Last whole second published into `/sim/time/*`.
    clock_published: u64,
    /// Last `/sim/time/gmt` text written by the clock (to spot an external set).
    clock_gmt_written: String,
    /// Position of the pose, for the local time zone (`clock::zone_offset_secs`).
    latitude: Option<f64>,
    longitude: f64,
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
    /// Keys held for the built-in UFO pointer (C222).
    ufo_keys: Vec<String>,
    /// Last wall-clock tick used to integrate the UFO pointer.
    ufo_last: Instant,
    frame_ms_sum: f64,
    frame_ms_count: u32,
    /// Cursor currently set (to avoid a window call per motion event).
    cursor: Option<winit::window::CursorIcon>,
    /// Control socket (launcher/panels -> live tree): requests are applied at the
    /// start of every frame, in this thread, where the tree lives (C117).
    api: Option<std::sync::mpsc::Receiver<crate::api::Request>>,
    /// Control devices (FG controls): physical joysticks + virtual Control tab.
    control: crate::control::Runtime,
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
    /// The stand-alone FDM's ground follows the drawn runway (JS-11).
    ground_follow: crate::ground_follow::GroundFollow,
    /// Last `/autopilot/route-manager/input` value seen (FG reacts to a change).
    route_input: Option<String>,
    /// Signature of the plan the mirror was published from (legs, current leg,
    /// total distance): the tree is written only when it changes.
    route_mirror: Option<(usize, i32, f64)>,
    /// Il GPS in modo LEG (LNAV): corso della lega attiva, waypoint, sequenza.
    gps: fg_route::Gps,
    /// Numeri delle viste abilitate allo scorrimento `V` (tab View).
    enabled_views: Vec<i32>,
    /// Folder of the F3 screenshots (persisted in launcher-memory.json).
    screenshot_dir: Option<std::path::PathBuf>,
    /// Set by F3 until the next frame has been drawn and captured.
    pending_screenshot: bool,
    /// Live Canvas surfaces (C215): recomposes a texture when a script moves
    /// an element.
    canvas_live: crate::canvas_live::CanvasLive,
    /// Live livery switch (C216).
    livery_live: crate::livery_live::LiveryLive,
    /// FG-side instrument outputs forwarded to the FDM's own systems (C249).
    instrument_feed: crate::instrument_feed::InstrumentFeed,
    /// `P`/`G` keyboard flight commands (C249).
    key_commands: crate::key_commands::KeyCommands,
}

impl App {
    /// Senza FG la regia è Nasal: si fanno avanzare timer e listener e si
    /// rivalutano le animazioni sull'albero aggiornato (come il loop di FG).
    /// La rotta, una volta per frame: comandi, mirror delle leghe, guida
    /// (`FGRouteMgr::update`). Senza questo nulla pubblica
    /// `/autopilot/route-manager/*` e il GPS/autopilota dell'aereo non ha una
    /// rotta da seguire (A18/R5).
    fn pump_route(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(route) = scene.route.as_mut() else {
            return;
        };
        // FG's `/autopilot/route-manager/input`: a command is acted on when its
        // value *changes* (the listener in `FGRouteMgr::InputListener`), not every
        // frame — a repeated `@CLEAR` would otherwise wipe a route being edited.
        let input = scene
            .props
            .get_text(&fg_route::names::input())
            .map(|t| t.to_string())
            .filter(|t| !t.is_empty());
        // FG resolves a typed identifier near the aircraft when the plan has no
        // departure yet (`FlightPlan::waypointFromString`).
        let aircraft = fg_route::Guidance::from_tree(&scene.props);
        if input.is_some() && input != self.route_input {
            if let Some(text) = &input {
                if let Err(e) = route.apply_input(
                    text,
                    false,
                    Some(fg_route::waypoint::Geo::new(aircraft.lat, aircraft.lon)),
                ) {
                    log::warn!("route-manager: {e}");
                }
            }
        }
        self.route_input = input;

        // The legs as properties: only when the plan changed (the mirror is N
        // nodes, and rewriting them every frame would wake every listener).
        let signature = route
            .plan()
            .map(|p| (p.num_legs(), p.current_index(), p.total_distance_nm()))
            .unwrap_or((0, -1, 0.0));
        if self.route_mirror != Some(signature) {
            route.publish_route(&mut scene.props);
            self.route_mirror = Some(signature);
            log::debug!(
                "route-manager: {} leghe, {:.1} nm",
                signature.0,
                signature.2
            );
        }

        let guidance = fg_route::Guidance::from_tree(&scene.props);
        route.update(&mut scene.props, &guidance);
        // What FG's default GPS delegate does on a new active waypoint with an
        // `AT` restriction (`Nasal/route_manager.nas`).
        route.publish_target_altitude(&mut scene.props);

        // The built-in GPS in LEG mode (`Instrumentation/gps.cxx`): it publishes
        // the leg course and the active waypoint for the aircraft's autopilot,
        // and sequences the plan when the waypoint is passed. `routeActivated` is
        // FG's trigger for entering LEG mode.
        if route.is_active() && self.gps.mode == fg_route::GpsMode::Off {
            self.gps.follow_plan();
            log::info!("GPS: modo LEG (rotta attiva)");
        }
        let here = fg_route::waypoint::Geo::new(guidance.lat, guidance.lon);
        let fix = self
            .gps
            .update(route, here, guidance.magnetic_variation_deg);
        self.gps.publish(&mut scene.props, route, &fix);
    }

    /// Integrate the built-in UFO pointer (C222) and keep the model matrix, the
    /// floating origin and the local frame in step with it.
    fn pump_ufo(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        if scene.ufo.is_none() {
            return;
        }
        let now = Instant::now();
        let dt = now
            .duration_since(self.ufo_last)
            .as_secs_f64()
            .clamp(0.0, 0.25);
        self.ufo_last = now;
        if dt <= 0.0 {
            return;
        }
        let has = |name: &str| self.ufo_keys.iter().any(|k| k == name);
        let stopped = has("End");
        let inputs = if stopped {
            (0.0, 0.0, 0.0)
        } else {
            (
                (has("ArrowUp") as i32 - has("ArrowDown") as i32) as f64,
                (has("ArrowRight") as i32 - has("ArrowLeft") as i32) as f64,
                (has("PageUp") as i32 - has("PageDown") as i32) as f64,
            )
        };
        let origin_ecef = scene.origin_ecef;
        let ground_ref = scene.ground.as_ref();
        let ground = |lat: f64, lon: f64| -> Option<f64> {
            origin_ecef.and_then(|o| ground_ref.and_then(|g| g.geod_height(o, lat, lon)))
        };
        let standalone = !scene.has_aircraft;
        // C227: movement follows the current camera view direction
        // (model orientation + right-drag look offsets).
        let ufo_model = scene.ufo_model;
        let (cur_lat, cur_lon) = match scene.ufo.as_ref() {
            Some(u) => (u.lat, u.lon),
            None => return,
        };
        let (be, bn, bu) = fg_scene::geo::enu_basis(cur_lat, cur_lon);
        let east_v = Vec3::new(be[0] as f32, be[1] as f32, be[2] as f32);
        let north_v = Vec3::new(bn[0] as f32, bn[1] as f32, bn[2] as f32);
        let up_v = Vec3::new(bu[0] as f32, bu[1] as f32, bu[2] as f32);
        let mut forward = ufo_model.transform_vector3(Vec3::new(-1.0, 0.0, 0.0));
        if forward.length_squared() > 1e-8 {
            forward = forward.normalize();
        } else {
            forward = north_v;
        }
        if self.look_yaw.abs() > 1e-3 || self.look_pitch.abs() > 1e-3 {
            let rot_y = Mat4::from_axis_angle(up_v, self.look_yaw.to_radians());
            let right = forward.cross(up_v).normalize_or_zero();
            let rot_p = Mat4::from_axis_angle(right, self.look_pitch.to_radians());
            forward = (rot_p * rot_y)
                .transform_vector3(forward)
                .normalize_or_zero();
        }
        let fwd_enu = [
            f64::from(forward.dot(east_v)),
            f64::from(forward.dot(north_v)),
            f64::from(forward.dot(up_v)),
        ];
        let fh = (fwd_enu[0] * fwd_enu[0] + fwd_enu[1] * fwd_enu[1]).sqrt();
        let right_enu = if fh > 1e-6 {
            [fwd_enu[1] / fh, -fwd_enu[0] / fh, 0.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let Some(ufo) = scene.ufo.as_mut() else {
            return;
        };
        ufo.set_view_basis(fwd_enu, right_enu);
        if stopped {
            ufo.stop();
        } else {
            ufo.set_move_input(inputs.0, inputs.1, inputs.2);
        }
        ufo.advance(dt, &mut scene.props, ground);
        let (lat, lon, alt) = (ufo.lat, ufo.lon, ufo.alt);
        if !standalone {
            // Real aircraft loaded: `/position/*`, floating origin, terrain
            // paging and the aircraft model belong to the aircraft. Just keep
            // the viewpoint's own matrix relative to the current shift; it is
            // refreshed again after `poll_fg` in case the shift moved.
            if let Some(origin) = origin_ecef {
                let shift = scene.shift.unwrap_or([0.0; 3]);
                scene.ufo_model = ufo.placement(origin, shift);
            }
            return;
        }
        if let Some(origin) = origin_ecef {
            let shift = crate::origin::follow(origin, lat, lon, alt);
            scene.shift = Some(shift);
            scene.ufo_model = ufo.placement(origin, shift);
            // Standalone pointer: the marker *is* the aircraft group.
            scene.aircraft_model = scene.ufo_model;
            self.view.center = Some(fg_scene::geo::geod_to_scene_shifted(
                origin,
                shift,
                lat,
                lon,
                alt + 2.0,
            ));
        }
        // Terrain and OSM paging follow the pointer too (C178/C220): the ground
        // clamp must always have the terrain under the pointer, and at up to
        // 2000 m/s the pointer leaves the initial buckets in seconds.
        if let Some(world) = scene.world.as_mut()
            && let Some(renderer) = self.renderer.as_ref()
            && let Some(merged) = world.follow(lat, lon)
        {
            match renderer.upload(&merged) {
                Ok(gpu) => {
                    scene.static_scene = Some(gpu);
                    let frame = LocalFrame::from_geod(Vec3::ZERO, lat, lon);
                    scene.ground = Some(Ground::new(&merged, frame));
                    log::info!(
                        "mondo: terreno ricaricato ({} mesh, {} triangoli)",
                        merged.meshes.len(),
                        merged.triangle_count()
                    );
                }
                Err(e) => log::warn!("mondo: upload del nuovo terreno fallito: {e:#}"),
            }
            scene.osm_scene = match world.merge_osm() {
                Some(osm) => match renderer.upload(&osm) {
                    Ok(gpu) => Some(gpu),
                    Err(e) => {
                        log::warn!("osm: upload fallito: {e:#}");
                        None
                    }
                },
                None => None,
            };
        }
        let (e, n, u) = fg_scene::geo::enu_basis(lat, lon);
        self.view.enu = Some((
            Vec3::new(e[0] as f32, e[1] as f32, e[2] as f32),
            Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32),
            Vec3::new(u[0] as f32, u[1] as f32, u[2] as f32),
        ));
        self.latitude = Some(lat);
        self.longitude = lon;
    }

    /// Keep the UFO view matrix in step with the current floating origin after
    /// `poll_fg` moved it for the aircraft (combined aircraft + UFO mode).
    fn sync_ufo_model(&mut self) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        if !scene.has_aircraft {
            return;
        }
        let (Some(ufo), Some(origin)) = (scene.ufo.as_ref(), scene.origin_ecef) else {
            return;
        };
        let shift = scene.shift.unwrap_or([0.0; 3]);
        scene.ufo_model = ufo.placement(origin, shift);
    }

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
        // FlightGear's clock, the part the aircraft scripts read every frame
        // (`sim/time/steady-clock-sec`, `delta-sec`, `elapsed-sec`), and the UTC
        // date/time published once per second — the same fields the sun and the
        // aircraft's clock read. Runs without the Nasal runtime too.
        let now = self.session_start.elapsed().as_secs_f64();
        // External `/sim/time/gmt` (launcher *Scena* tab / control socket):
        // re-base the clock at once so the sun, sky and gauges follow.
        let gmt = scene.props.get_text("/sim/time/gmt").map(|t| t.to_string());
        if let Some(text) = gmt.as_deref()
            && text != self.clock_gmt_written
            && let Some(secs) = crate::clock::parse_iso(text)
        {
            let elapsed = now.floor() as i64;
            if secs - elapsed != self.clock_base {
                log::info!("orologio: /sim/time/gmt = {text}");
            }
            self.clock_base = secs - elapsed;
            self.clock_gmt_written = text.to_string();
            self.clock_published = u64::MAX; // publish immediately
        }
        for (path, value) in [
            ("/sim/time/steady-clock-sec", now),
            ("/sim/time/delta-sec", dt as f64),
            ("/sim/time/elapsed-sec", now),
        ] {
            scene.props.set(path, fg_props::PropValue::Float(value));
        }
        if now as u64 != self.clock_published {
            self.clock_published = now as u64;
            let lon = self.latitude.map_or(0.0, |_| self.longitude);
            crate::clock::publish(&mut scene.props, self.clock_base, now, lon);
            self.clock_gmt_written = crate::clock::iso(self.clock_base + now as i64);
        }
        let Some(mut nasal) = scene.nasal.take() else {
            return;
        };
        // `ab-camera` (the aircraft's own camera automation) is **the aircraft's
        // script**, like in FG: it is driven by `setlistener` on
        // `…/to/set-position` and a listener on `sim/time/steady-clock-sec`,
        // which `pump` advances. A Rust port of it lived here until C160; it was
        // a per-aircraft shortcut and it kept the script from ever seeing its own
        // request.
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
        let lon = self.longitude;
        let clock_sec = crate::clock::local_seconds_of_day(
            self.clock_base,
            self.session_start.elapsed().as_secs_f64(),
            lon,
        );
        let instrument_values = self.instruments.update(&scene.props, clock_sec, dt as f64);
        for &(path, value) in &instrument_values {
            scene.props.set(path, fg_props::PropValue::Float(value));
        }
        // The aircraft's own JSBSim systems read these FG-side instrument nodes
        // (`AVU-8-B` CAS/Mach, `AAU-37A` altitude): in FG they share one tree,
        // here they have to be copied into the FDM process (C249).
        self.instrument_feed.feed(
            &instrument_values,
            &scene.fdm_roots,
            &scene.fdm_written,
            scene.live.as_ref().and_then(|l| l.commands.as_ref()),
        );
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
        // The sun must be in the **local** frame (z = up): the ephemeris
        // properties are; `scene.light` is in ECEF axes, and `View::camera`
        // only has a placeholder. Using either directly kept `ambient` at
        // daytime values all night: the G91's `pl_emission` clamped to 0.01
        // and its landing/taxi light gates never opened.
        let sx = scene.props.get_number("/ephemeris/sun/local/x", f64::NAN);
        let sy = scene.props.get_number("/ephemeris/sun/local/y", f64::NAN);
        let sz = scene.props.get_number("/ephemeris/sun/local/z", f64::NAN);
        let sun = if sx.is_finite() && sy.is_finite() && sz.is_finite() {
            glam::Vec3::new(sx as f32, sy as f32, sz as f32)
        } else {
            self.view.camera(1.0).sun_dir
        };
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
        // in cabina (`FdmCommand::Set`).
        let written = nasal.take_written();
        if !written.is_empty()
            && let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref())
        {
            // Si inoltrano solo i **comandi**: niente uscite dell'FDM (quelle
            // le pubblica lui: rispedirgliele sarebbe un rimbalzo), niente
            // stringhe (lo stato di presentazione non è una grandezza fisica) —
            // ma un percorso che l'aereo **scrive** è un comando anche se l'FDM
            // lo pubblica (`crate::fdm_paths::forwarded_writes`, C159).
            let batch = crate::fdm_paths::forwarded_writes(
                &written,
                &scene.fdm_outputs,
                &scene.fdm_commands,
                &scene.fdm_roots,
            );
            let first = batch
                .first()
                .map(|(path, value)| format!("{path}={value:.3}"));
            if !batch.is_empty() {
                // **La** prova che i comandi dell'aereo arrivano alla fisica,
                // poche righe per procedura: resta a livello info.
                log::info!(
                    "Nasal → FDM: {} comandi ({}…)",
                    batch.len(),
                    first.unwrap_or_default()
                );
                // One message per frame: a start-up sequence writes a dozen
                // values at once, and each `Set` would become a log line.
                let _ = tx.send(interact::FdmCommand::Script(batch));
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

    /// `V` / `Shift+V`: next/previous **enabled** view of the aircraft (the
    /// View tab selects the subset); writes `/sim/current-view/*`.
    fn cycle_view(&mut self, direction: i32) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let current = scene.view.as_ref().map(|v| v.number);
        let Some((index, total, spec)) =
            crate::view_camera::next_enabled(&scene.views, &self.enabled_views, current, direction)
        else {
            log::info!("nessuna vista abilitata nella tab View");
            return;
        };
        fg_assets::views::apply(&spec, &mut scene.props);
        self.view_zoom = 1.0;
        self.look_yaw = 0.0;
        self.look_pitch = 0.0;
        log::info!(
            "vista {} «{}» ({} di {total} abilitate): internal={} fov={:.0}°",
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
            roots: &scene.fdm_roots,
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
            interact::Pressed::Drag(drag) if button >= 3 => {
                // Rotellina: uno scatto subito, niente attesa di movimento.
                let mods = self.mods;
                let stepped = {
                    let Some(scene) = self.scene.as_mut() else {
                        return false;
                    };
                    let Some(anim) = scene.anim.as_ref() else {
                        return false;
                    };
                    let Some(driven) = scene.driven.as_ref() else {
                        return false;
                    };
                    let physics = interact::Physics {
                        fg: scene.replay.as_ref().map(|r| r.sender()),
                        fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
                        roots: &scene.fdm_roots,
                    };
                    let mut runner =
                        interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
                    interact::wheel_step(
                        &mut runner,
                        anim.knobs(),
                        driven,
                        drag.knob,
                        drag.direction,
                        mods,
                    )
                };
                log::info!("wheel: «{name}» button {button} -> {stepped} scatto");
                self.set_status(format!(
                    "wheel «{name}» button {button} -> {stepped} scatto"
                ));
                return stepped > 0;
            }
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
        self.set_status(format!("press «{name}» button {button} -> {held:?}"));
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
            roots: &scene.fdm_roots,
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
            roots: &scene.fdm_roots,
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
            roots: &scene.fdm_roots,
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
        // Le pose vanno rinfrescate **anche** per l'hover: `press_at` lo faceva
        // già, l'hover no, e con una visibilità vecchia il bersaglio non
        // esisteva (nessun cambio di cursore, e la rotellina/il click su un
        // comando "invisibile" al picker). C178.
        self.ensure_poses(camera.eye);
        let Some(target) = self.target_at(camera, width, height, pos) else {
            self.set_cursor(None);
            self.hover_logged = None;
            self.set_status("nessun comando sotto il cursore");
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
            roots: &scene.fdm_roots,
        };
        let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
        let cursor = interact::hover(&mut runner, picker, anim.picks(), anim.knobs(), target, pos);
        // Cambio di bersaglio sotto il cursore: è la riga che dice se il pick
        // vede il comando (una manopola senza "hover:" è una manopola che non
        // esiste per il mouse).
        if self.hover_logged != Some(target) {
            self.hover_logged = Some(target);
            let name = picker
                .targets
                .get(target)
                .map(|t| t.name.clone())
                .unwrap_or_default();
            log::info!("hover: «{name}» cursore {cursor:?}");
            self.set_status(format!(
                "hover «{name}» cursore {}",
                cursor.clone().unwrap_or_else(|| "default".into())
            ));
        }
        self.set_cursor(cursor);
    }

    /// Scrive la riga di stato nel titolo della finestra (solo se cambia).
    fn set_status(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text == self.status {
            return;
        }
        self.status = text.clone();
        if let Some(state) = self.state.as_ref() {
            state.window.set_title(&format!("fgviewer — {text}"));
        }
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
        // No animation plan (built-in UFO pointer): there are no per-mesh poses
        // to push, and calling update_mesh_state with an empty vector would warn
        // on every frame.
        if scene.anim.is_some()
            && let (Some(renderer), Some(gpu)) = (self.renderer.as_ref(), scene.aircraft.as_ref())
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
        // Floating origin (C97): lo shift **insegue** la posa a ogni frame. Con
        // una soglia (512 m) il salto era invisibile in rullaggio e uno scatto
        // ogni 1.5-2 s in volo; congelato alla prima posa, a 10 km l'f32
        // quantizzava il modello al millimetro e "vibrava" (origin.rs).
        // Posizione per l'ora locale (`clock::zone_offset_secs`).
        self.latitude = Some(st.lat_deg);
        self.longitude = st.lon_deg;
        let shift = crate::origin::follow(live.origin_ecef, st.lat_deg, st.lon_deg, st.alt_m);
        scene.shift = Some(shift);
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
        // World paging (`--scenery`): crossing a scenery bucket reloads the
        // tiles around the aircraft and re-uploads the terrain (C178).
        if let Some(world) = scene.world.as_mut()
            && let Some(renderer) = self.renderer.as_ref()
            && let Some(merged) = world.follow(st.lat_deg, st.lon_deg)
        {
            match renderer.upload(&merged) {
                Ok(gpu) => {
                    scene.static_scene = Some(gpu);
                    let frame = LocalFrame::from_geod(Vec3::ZERO, st.lat_deg, st.lon_deg);
                    scene.ground = Some(Ground::new(&merged, frame));
                    log::info!(
                        "mondo: terreno ricaricato ({} mesh, {} triangoli)",
                        merged.meshes.len(),
                        merged.triangle_count()
                    );
                }
                Err(e) => log::warn!("mondo: upload del nuovo terreno fallito: {e:#}"),
            }
            // OSM layer follows the terrain paging too.
            scene.osm_scene = match world.merge_osm() {
                Some(osm) => match renderer.upload(&osm) {
                    Ok(gpu) => Some(gpu),
                    Err(e) => {
                        log::warn!("osm: upload fallito: {e:#}");
                        None
                    }
                },
                None => None,
            };
        }
        // The stand-alone FDM's ground follows the drawn runway (JS-11).
        if scene.replay.is_none() {
            self.ground_follow.update(
                scene.ground.as_ref(),
                live.origin_ecef,
                st.lat_deg,
                st.lon_deg,
                live.commands.as_ref(),
            );
        }
        // lo snapshot è autorevole: si riversa nell'albero che le animazioni
        // leggono (una sola sorgente). Va fatto **prima** della luce: il sole
        // dipende da `/sim/time/gmt`, che sta nell'albero del viewer (un
        // `--prop` del launcher) e non necessariamente nello snapshot del FDM.
        fg_assets::prop_bridge::overlay(&mut scene.props, &snapshot.props);
        scene.light = crate::sun::light_from_tree(&scene.props, st.lat_deg, st.lon_deg);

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
                        let n = mesh.name.to_ascii_lowercase();
                        let wheel = n.contains("wheel") && !n.contains("well");
                        if !n.contains("tire") && !n.contains("tyre") && !wheel {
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
                    // No tyre mesh matched (or a bogus zero point): never move
                    // the model — `delta` from a missing point sank the MiG-15
                    // (its wheels are named `…Tyre`, British spelling) forever.
                    if lowest.is_finite() && st.agl_m > 0.1 && st.agl_m < 5.0 && delta.abs() < 2.0 {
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
    /// Poll physical control devices and write their axes to the tree/FDM.
    fn pump_controls(&mut self) {
        if let Some(scene) = self.scene.as_ref() {
            let down = scene.props.get_bool("/controls/gear/gear-down", false);
            self.control.set_gear_down(down);
        }
        let writes = self.control.poll();
        if writes.is_empty() {
            return;
        }
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        crate::control::apply_writes(
            &mut scene.props,
            scene.live.as_ref().and_then(|l| l.commands.as_ref()),
            &scene.fdm_roots,
            writes,
        );
        self.repose();
    }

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
            "views" | "view" => crate::view_camera::api_command(
                verb,
                &mut parts,
                &mut self.scene,
                &mut self.enabled_views,
                &mut self.view_zoom,
                &mut self.look_yaw,
                &mut self.look_pitch,
            ),
            "devices" => match self.scene.as_ref() {
                Some(scene) => self.control.report(&scene.props),
                None => "error: no model".into(),
            },
            "control" => {
                let rest = parts.collect::<Vec<_>>().join(" ");
                let writes = match self.control.command(&rest) {
                    Ok(w) => w,
                    Err(e) => return format!("error: {e}"),
                };
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                crate::control::apply_writes(
                    &mut scene.props,
                    scene.live.as_ref().and_then(|l| l.commands.as_ref()),
                    &scene.fdm_roots,
                    writes,
                );
                self.repose();
                "ok".into()
            }
            "set" => {
                let Some(path) = parts.next() else {
                    return "error: use set <path> <value>".into();
                };
                // Value = rest of the line (a METAR has spaces), outer quotes stripped.
                let rest: Vec<&str> = parts.collect();
                if rest.is_empty() {
                    return "error: use set <path> <value>".into();
                }
                let path = fg_scene::props::normalize_path(path);
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let ty = scene.props.get(&path).map(|v| v.type_name());
                let value = rest.join(" ");
                let value = value.trim_matches('"');
                let parsed = coerce_value(value, ty);
                scene.props.set(&path, parsed.clone());
                // Same rule as a click: the FDM's properties — its own subtree and
                // the FG-side roots its model reads (C162/C164) — go to the physics.
                let tail = match path.strip_prefix("/fdm/jsbsim/") {
                    Some(tail) => Some(tail.to_string()),
                    None if crate::fdm_paths::references(&path, &scene.fdm_roots) => {
                        Some(path.clone())
                    }
                    None => None,
                };
                if let Some(tail) = tail
                    && let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref())
                {
                    let _ = tx.send(interact::FdmCommand::Set(tail, parsed.as_f64()));
                }
                log::info!("api: set {path} = {}", parsed.as_string());
                "ok".into()
            }
            "lights" => {
                // Debug tab: active aircraft lights with names and drivers.
                let Some(scene) = self.scene.as_ref() else {
                    return "error: no model".into();
                };
                let Some(live) = scene.anim.as_ref() else {
                    return "error: no aircraft model".into();
                };
                format!("{}\n.", crate::debug_lights::json(live, &scene.props))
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
                    condition: None,
                };
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let physics = interact::Physics {
                    fg: scene.replay.as_ref().map(|r| r.sender()),
                    fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
                    roots: &scene.fdm_roots,
                };
                let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
                runner.fire(&[binding], None, &[]);
                log::info!("api: run {command}");
                "ok".into()
            }
            "route" => {
                // `route <hex>`: a whole route string in **FG's own token
                // language** (`ABESO@900`, `@CLEAR`, `@ACTIVATE`, …), applied one
                // token at a time. The line protocol cannot carry one change of
                // `/autopilot/route-manager/input` per token (the tree keeps only
                // the last value), and the route manager reacts to a *change*, so
                // the batch is expanded here — same parser, same order, one frame.
                let Some(payload) = parts.next() else {
                    return "error: use route <hex>".into();
                };
                let Some(text) = crate::fdm_paths::from_hex(payload) else {
                    return "error: route: payload non esadecimale".into();
                };
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let Some(route) = scene.route.as_mut() else {
                    return "error: no route manager".into();
                };
                let aircraft = fg_route::Guidance::from_tree(&scene.props);
                let vicinity = fg_route::waypoint::Geo::new(aircraft.lat, aircraft.lon);
                let mut applied = 0;
                for token in text.split_whitespace() {
                    if let Err(e) = route.apply_input(token, false, Some(vicinity)) {
                        return format!("error: {e}");
                    }
                    applied += 1;
                }
                log::info!("api: route, {applied} waypoints");
                format!("ok {applied}")
            }
            "eval" => {
                // `eval <hex>`: a whole Nasal script, spaces and newlines
                // included. A dialog button is a `nasal` binding and the line
                // protocol cannot carry it (C164) — the launcher sends it here.
                let Some(payload) = parts.next() else {
                    return "error: use eval <hex>".into();
                };
                let Some(script) = crate::fdm_paths::from_hex(payload) else {
                    return "error: eval: payload non esadecimale".into();
                };
                let binding = fg_assets::menu::Binding {
                    command: "nasal".to_string(),
                    args: vec![("script".to_string(), script)],
                    values_list: Vec::new(),
                    condition: None,
                };
                let Some(scene) = self.scene.as_mut() else {
                    return "error: no model".into();
                };
                let physics = interact::Physics {
                    fg: scene.replay.as_ref().map(|r| r.sender()),
                    fdm: scene.live.as_ref().and_then(|l| l.commands.as_ref()),
                    roots: &scene.fdm_roots,
                };
                let mut runner = interact::Runner::new(&mut scene.props, &mut scene.nasal, physics);
                runner.fire(&[binding], None, &[]);
                "ok".into()
            }
            _ => "error: use set/run/get/tree/eval".into(),
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let title = if self.scene.as_ref().is_some_and(|s| s.ufo.is_some()) {
            "FG renderer 2026 — UFO (frecce muovi, PgUp/PgDn su-giù, Fine ferma)"
        } else {
            "FG renderer 2026 — G91 @ LOWI"
        };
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
            // Built-in UFO viewpoint (C228): arrows/PageUp/PageDown/End are
            // tracked here and applied in pump_ufo().
            WindowEvent::KeyboardInput { event, .. }
                if self.scene.as_ref().is_some_and(|s| s.ufo.is_some())
                    && ufo_key(&event.logical_key).is_some()
                    && !self.ctrl
                    && !self.mods.shift =>
            {
                let key = ufo_key(&event.logical_key).unwrap_or_default();
                match event.state {
                    ElementState::Pressed => {
                        if !self.ufo_keys.iter().any(|k| k == key) {
                            self.ufo_keys.push(key.to_string());
                        }
                    }
                    ElementState::Released => {
                        self.ufo_keys.retain(|k| k != key);
                    }
                }
            }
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
                let renderer = self.renderer.as_mut().expect("renderer");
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
                let camera_model = if scene.ufo.is_some()
                    && (!scene.has_aircraft || scene.view.as_ref().is_some_and(|v| v.number >= 900))
                {
                    scene.ufo_model
                } else {
                    scene.aircraft_model
                };
                let mut camera = match (&scene.view, self.view.enu) {
                    (Some(spec), Some((_, _, up))) => aircraft_camera(
                        spec,
                        camera_model,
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
                    // `light_dir` is the direction the light *travels*; the sky
                    // pass wants the direction *to* the sun, and derives both the
                    // gradient and the `zenith.w` sun factor from it. Without this
                    // the sky and the ambient stayed at the value the window
                    // opened with, so a night time never showed (C171d).
                    camera.light_dir = dir;
                    camera.sun_dir = -dir;
                }
                if let Some((dir, illum, phase)) = scene.moon {
                    camera.moon_dir = dir;
                    camera.moon_illumination = illum;
                    camera.moon_phase = phase;
                }
                camera.fog_density = crate::weather::density_from_tree(&scene.props);
                camera.night_light = crate::scene_light::night_light(&scene.props);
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
                if let Some(fov) = view_adjust.fov_deg {
                    // `/sim/current-view/field-of-view` is the view's base FOV;
                    // the mouse/keyboard zoom is `view_zoom` (camera already
                    // built with base / zoom). Re-applying the raw property here
                    // cancelled every zoom (C204).
                    let target = (fov / self.view_zoom.max(0.01)).clamp(3.0, 120.0);
                    if (target - camera.fov_deg).abs() > 1e-3 {
                        let mut zoomed = fg_render::Camera::look_dir(
                            camera.eye,
                            camera.forward,
                            camera.up,
                            target,
                            camera.aspect,
                            camera.near,
                            camera.far,
                        );
                        keep_passes(&camera, &mut zoomed);
                        camera = zoomed;
                    }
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
                // Aircraft lights: the same list the offscreen path uses, read
                // from the live tree every frame (drivers: FDM/Nasal/launcher).
                if let Some(live_model) = scene.anim.as_ref() {
                    let lights = crate::scene_light::aircraft_lights(live_model, &scene.props, 1.0);
                    let eye_model = scene.aircraft_model.inverse().transform_point3(camera.eye);
                    renderer.set_lights(&lights, Some(eye_model), scene.aircraft_model);
                }
                let shift_m = scene.shift_matrix();
                let mut groups: Vec<DrawGroup<'_>> = Vec::new();
                if let Some(s) = &scene.static_scene {
                    groups.push(DrawGroup::new(s, shift_m));
                }
                if let Some(s) = &scene.osm_scene {
                    groups.push(DrawGroup::new(s, shift_m));
                }
                // C232: airport lights (3D fixtures): day/night gate, PAPI
                // red/white from the viewer, REIL flash.
                if let (Some(gpu), Some(meta)) = (&scene.airport_lights, &scene.airport_lights_meta)
                {
                    let gate = crate::airport_lights::light_gate(&camera, &scene.props);
                    let viewer = if let Some(u) = scene.ufo.as_ref() {
                        Some((u.lat, u.lon, u.alt))
                    } else {
                        scene.geod.map(|(lat, lon)| {
                            (
                                lat,
                                lon,
                                scene.props.get_number("/position/altitude-ft", 0.0) * 0.3048,
                            )
                        })
                    };
                    let shift = scene.shift.unwrap_or([0.0; 3]);
                    let eye_scene = [
                        camera.eye.x + shift[0] as f32,
                        camera.eye.y + shift[1] as f32,
                        camera.eye.z + shift[2] as f32,
                    ];
                    let min_angle =
                        crate::airport_lights::min_light_angle(state.config.height, camera.fov_deg);
                    let distance_reduction =
                        crate::airport_lights::distance_reduction_from_tree(&scene.props);
                    let angles = crate::airport_lights::angles_from_tree(&scene.props);
                    let poses = meta.poses_with_settings(
                        gate,
                        viewer,
                        self.session_start.elapsed().as_secs_f32(),
                        Some(eye_scene),
                        min_angle,
                        distance_reduction,
                        &angles,
                    );
                    let _ = renderer.update_mesh_state(gpu, &poses);
                    groups.push(DrawGroup::new(gpu, shift_m));
                }
                if let Some(s) = &scene.aircraft {
                    groups.push(DrawGroup::new(s, scene.aircraft_model));
                }
                // Click rays are cast with the camera that produced this frame.
                state.last_camera = Some(camera);
                renderer.set_exposure(crate::scene_light::exposure_ev(&scene.props));
                crate::visible::dump_if_due(&groups, &camera);
                let cb = renderer.render_to_view(&view, &state.tonemap, &groups, &camera);
                renderer.queue.submit(Some(cb));
                // FG's HUD: a pass over the frame (`/sim/hud/visibility[1]`).
                let target = HudTarget {
                    view: &view,
                    format: state.config.format,
                    size: (state.config.width, state.config.height),
                };
                crate::hud::draw(renderer, target, &scene.hud, &scene.props);
                renderer.queue.present(frame);

                if self.pending_screenshot {
                    self.pending_screenshot = false;
                    let shot = self.screenshot_dir.clone().map(|dir| {
                        let hud = scene.hud.frame(&scene.props);
                        let empty = fg_render::hud::Hud::default();
                        crate::screenshot::capture(
                            renderer,
                            &groups,
                            &camera,
                            hud.as_deref().unwrap_or(&empty),
                            &dir,
                        )
                    });
                    match shot {
                        Some(Ok(path)) => {
                            log::info!("screenshot: {}", path.display());
                            self.status = format!("screenshot: {}", path.display());
                            state
                                .window
                                .set_title(&format!("fgviewer — {}", self.status));
                        }
                        Some(Err(e)) => {
                            log::warn!("screenshot: {e:#}");
                            self.status = format!("screenshot failed: {e}");
                            state
                                .window
                                .set_title(&format!("fgviewer — {}", self.status));
                        }
                        None => {}
                    }
                }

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
                    if matches!(button, MouseButton::Right) {
                        self.right_held = self.dragging;
                    }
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
                if d.abs() > 0.0 {
                    let (has_view, external) = match self.scene.as_ref() {
                        Some(s) => (
                            s.view.is_some(),
                            s.view.as_ref().is_none_or(|v| !v.internal),
                        ),
                        None => (false, true),
                    };
                    // The wheel first asks the **control under the cursor** (FG
                    // sends wheel-up/down as buttons 3/4: a knob steps once);
                    // an unconsumed turn zooms in the external views and with
                    // CTRL in every view (C214).
                    let mut control_took_it = false;
                    if !self.ctrl
                        && self.held.is_empty()
                        && !self.dragging
                        && !self.right_held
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
                            control_took_it = true;
                        }
                    }
                    if wheel_zooms(self.ctrl, external, control_took_it) {
                        if has_view {
                            self.view_zoom = (self.view_zoom * (1.0 + d * 0.15)).clamp(0.2, 12.0);
                        } else {
                            self.view.zoom = (self.view.zoom * (1.0 - d * 0.1)).clamp(0.1, 20.0);
                        }
                        log::debug!(
                            "zoom: rotellina{} → {:.2}",
                            if self.ctrl { " (CTRL)" } else { " (esterna)" },
                            if has_view {
                                self.view_zoom
                            } else {
                                self.view.zoom
                            }
                        );
                    }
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
            // Zoom da tastiera: `+`/`=` avvicina, `-` allontana. Esiste perché
            // la rotellina può essere presa dal window manager o dal comando
            // sotto il cursore, e lo zoom deve restare raggiungibile sempre.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && matches!(letter_key(&event.logical_key), Some('+' | '=' | '-')) =>
            {
                let zoom_in = letter_key(&event.logical_key) != Some('-');
                let k = if zoom_in { 1.0 / 0.85 } else { 0.85 };
                let has_view = self
                    .scene
                    .as_ref()
                    .map(|s| s.view.is_some())
                    .unwrap_or(false);
                if has_view {
                    self.view_zoom = (self.view_zoom * k).clamp(0.2, 12.0);
                } else {
                    self.view.zoom = (self.view.zoom * (2.0 - k)).clamp(0.1, 20.0);
                }
                log::debug!("zoom: tastiera → {:.2}", self.view_zoom);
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
            // `P` = pausa/riprendi (FG's default keyboard `P`), `G` = carrello
            // giù/su (FG's default keyboard `G`).
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && !self.ctrl
                    && letter_key(&event.logical_key) == Some('p') =>
            {
                let (_, status) = self.key_commands.toggle_pause(
                    &mut self.scene,
                    &mut self.session_start,
                    &mut self.last_snapshot,
                );
                self.status = status.to_string();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && !self.ctrl
                    && letter_key(&event.logical_key) == Some('g') =>
            {
                let status = self
                    .key_commands
                    .toggle_gear(&mut self.scene, &mut self.control);
                self.status = status.to_string();
            }
            // `Q` chiude il visualizzatore.            // `Q` chiude il visualizzatore.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && letter_key(&event.logical_key) == Some('q') =>
            {
                event_loop.exit();
            }
            // `V` = prossima vista abilitata (Shift+V = precedente);
            // `CTRL+V` = torna alla vista iniziale (pilota), come richiesto.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && letter_key(&event.logical_key) == Some('v') =>
            {
                let ctrl_v = self.ctrl
                    || matches!(
                        &event.logical_key,
                        winit::keyboard::Key::Character(t) if t.as_ref() == "\u{16}"
                    );
                if ctrl_v {
                    self.reset_view();
                } else {
                    self.cycle_view(if self.mods.shift { -1 } else { 1 });
                }
            }
            // `F3` saves a screenshot of the frame; `Shift+F3` asks for a new
            // folder (stored in launcher-memory.json).
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.logical_key
                        == winit::keyboard::Key::Named(winit::keyboard::NamedKey::F3) =>
            {
                let ask = self.mods.shift;
                if crate::screenshot::ensure_dir(&mut self.screenshot_dir, ask).is_some() {
                    self.pending_screenshot = true;
                    state.window.request_redraw();
                }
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
        self.pump_controls();
        self.pump_ufo();
        let dt = self
            .last_snapshot
            .map_or(0.0, |t| t.elapsed().as_secs_f32());
        if self.key_commands.paused() {
            if let Some(s) = &self.state {
                s.window.request_redraw();
            }
            return;
        }
        self.poll_fg();
        self.sync_ufo_model();
        self.pump_route();
        self.pump_nasal(dt);
        crate::osm_live::sync(&mut self.scene, self.renderer.as_ref());
        // C233: follow the aircraft to another airport's lighting.
        let light_at = self.scene.as_ref().and_then(|s| {
            if let Some(u) = s.ufo.as_ref() {
                Some((u.lat, u.lon))
            } else {
                self.latitude.map(|lat| (lat, self.longitude))
            }
        });
        if let (Some(renderer), Some(scene)) = (self.renderer.as_ref(), self.scene.as_mut()) {
            crate::airport_lights::refresh_around(scene, renderer, light_at);
        }
        self.canvas_live
            .update(&mut self.scene, self.renderer.as_ref());
        self.livery_live
            .update(&mut self.scene, self.renderer.as_ref());
        // Sun from `/sim/time/gmt` (or `/ephemeris/sun/local`): changing the
        // time live must move the light; when no live FDM fixes the position,
        // the window keeps the geodetic position it was opened with.
        if let Some(scene) = self.scene.as_mut()
            && scene.replay.is_none()
        {
            let geo = self
                .latitude
                .map(|lat| (lat, self.longitude))
                .or(scene.geod);
            if let Some((lat, lon)) = geo {
                crate::sun::publish_ephemeris(&mut scene.props, lat, lon);
                scene.light = crate::sun::light_from_tree(&scene.props, lat, lon).or(scene.light);
                scene.moon = crate::sun::moon_from_tree(&scene.props, lat, lon);
            }
        }
        // Repeats of a held control (knob and `<repeatable>` picks).
        self.update_held(f64::from(dt));
        if let Some(s) = &self.state {
            s.window.request_redraw();
        }
    }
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
            night_color: Vec::new(),
        });
        Ground::new(&scene, LocalFrame::identity(Vec3::ZERO))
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

    /// Vista esterna (chase): fuori dal cockpit.
    fn chase_view() -> fg_assets::views::ViewSpec {
        fg_assets::views::ViewSpec {
            number: 2,
            name: "Chase".into(),
            kind: "lookat".into(),
            internal: false,
            from_model: false,
            fov_deg: 55.0,
            ..Default::default()
        }
    }

    /// C176: in una vista **esterna** il trascinamento deve orbitare attorno
    /// all'aereo. Prima il `look_*` finiva in `forward`, che per una vista
    /// esterna non si usa (la camera è `look_at(eye, target)`), quindi trascinare
    /// non faceva niente.
    #[test]
    fn dragging_in_an_external_view_orbits_the_aircraft() {
        let spec = chase_view();
        let base = aircraft_camera(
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
        let turned = aircraft_camera(
            &spec,
            Mat4::IDENTITY,
            Vec3::ZERO,
            3.0,
            Vec3::Z,
            1.6,
            60.0,
            0.0,
            1.0,
        );
        let target = |c: &Camera| c.eye + c.forward * (c.eye - base_target(&base)).length();
        let d_base = base.eye.length();
        let d_turned = turned.eye.length();
        assert!(
            (d_base - d_turned).abs() < 1e-2,
            "stessa distanza: {d_base} vs {d_turned}"
        );
        assert!(
            (turned.eye - base.eye).length() > 1.0,
            "l'occhio si è mosso: {:?}",
            turned.eye
        );
        let _ = target;
        // e la mira resta sull'aereo
        assert!((turned.forward.dot(-turned.eye.normalize()) - 1.0).abs() < 1e-3);
        // C179: la vista esterna deve vedere il mondo, non fermarsi a ~2 km.
        assert!(base.far >= 100_000.0, "far esterno {}", base.far);
    }

    fn base_target(camera: &Camera) -> Vec3 {
        camera.eye + camera.forward * 20.0
    }

    /// C176: la rotellina è lo zoom, cioè il **campo visivo** della vista.
    #[test]
    fn the_wheel_zooms_the_field_of_view_of_a_view() {
        let spec = chase_view();
        let plain = aircraft_camera(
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
        let zoomed = aircraft_camera(
            &spec,
            Mat4::IDENTITY,
            Vec3::ZERO,
            3.0,
            Vec3::Z,
            1.6,
            0.0,
            0.0,
            2.0,
        );
        assert!(
            (plain.fov_deg - 55.0).abs() < 1e-3,
            "fov {:?}",
            plain.fov_deg
        );
        assert!(
            (zoomed.fov_deg - 27.5).abs() < 1e-2,
            "rotellina a 2x → metà campo: {:?}",
            zoomed.fov_deg
        );
    }

    #[test]
    fn the_wheel_zooms_in_external_views_even_without_ctrl() {
        // C214: CTRL+wheel zooms everywhere; without CTRL a control under the
        // cursor keeps the turn, but in external views an unconsumed turn
        // zooms like FG (and works when the window has no keyboard focus).
        assert!(wheel_zooms(true, true, false));
        assert!(wheel_zooms(true, false, false));
        assert!(wheel_zooms(true, false, true), "CTRL beats the control");
        assert!(
            !wheel_zooms(false, false, false),
            "cockpit: plain wheel does not zoom"
        );
        assert!(
            !wheel_zooms(false, true, true),
            "the control took the wheel"
        );
        assert!(
            wheel_zooms(false, true, false),
            "external: unconsumed turn zooms"
        );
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
