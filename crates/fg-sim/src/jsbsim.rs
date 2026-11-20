//! Stand-alone JSBSim as the flight dynamics model (F2, C73).
//!
//! The renderer does not link JSBSim: it **runs** the `JSBSim` binary that
//! FlightGear already builds, and talks to it through the two interfaces
//! upstream provides for exactly this:
//!
//! * **state in** — `FGNetFDM` packets over UDP (`<output type="FLIGHTGEAR">`),
//!   the same struct a visual front-end reads ([`crate::net_fdm`]);
//! * **controls out** — the `SOCKET` input: a line protocol
//!   (`set fcs/elevator-cmd-norm 0.2`) over TCP.
//!
//! That keeps the Rust side free of FFI/`unsafe`, keeps JSBSim where it is
//! maintained, and gives the renderer real physics without FlightGear's
//! rendering: the FDM process is headless.
//!
//! Two practical details, both discovered the hard way:
//!
//! * JSBSim looks for `<root>/aircraft/<name>/<name>.xml`, `<root>/engine` and
//!   `<root>/systems`, so [`prepare_root`] builds that layout in a cache dir out
//!   of symlinks (the aircraft's own folder is never touched);
//! * FG aircraft models read **FG-side** properties (`bushkit`,
//!   `/controls/engines/active-engine`, `/engines/engine[n]/n1`). The renderer
//!   already knows those defaults (its `-set.xml` + Nasal run), and passes them
//!   as `--property=` seeds.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};

use crate::net_fdm::{self, NetFdm};

/// Where to start the aircraft.
#[derive(Clone, Copy, Debug)]
pub struct Initial {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub altitude_m: f64,
    pub heading_deg: f64,
    pub pitch_deg: f64,
    pub roll_deg: f64,
    /// Calibrated airspeed in knots (`None` = rest on the ground).
    pub speed_kt: Option<f64>,
    /// Terrain elevation (metres ASL) from the scenery we actually draw, if
    /// known. `Some` means "`altitude_m` is the reference point and the ground
    /// is *here*"; `None` falls back to "`altitude_m` is the terrain and the CG
    /// sits `rest_height_m` above it".
    ///
    /// This matters: handing JSBSim a nominal altitude instead of the elevation
    /// of the rendered runway makes the whole aircraft float (or sink) by the
    /// difference - the "aircraft is high above the ground" report (C99).
    pub terrain_alt_m: Option<f64>,
    /// Height of the **centre of gravity above the wheels**, metres.
    ///
    /// JSBSim's initial conditions position the CG, so a parked aircraft must
    /// start at `terrain + rest_height`; starting *at* the terrain buries the
    /// gear by `rest_height`, the gear springs (20-30 klb/ft on the G91) fire
    /// and the aircraft is launched (`compression 5.27 ft`, pitch +50 deg,
    /// heading flipping 180 deg). The value comes from the model geometry (the
    /// renderer measures the lowest point of the animated pose), never from a
    /// per-aircraft constant.
    pub rest_height_m: f64,
}

impl Initial {
    /// Set the CG height above the wheels (metres).
    pub fn with_rest_height(mut self, metres: f64) -> Self {
        self.rest_height_m = metres.max(0.0);
        self
    }

    /// Give JSBSim the **real** ground elevation (e.g. the runway read from the
    /// scenery), keeping `altitude_m` as the reference point of the aircraft.
    pub fn with_terrain(mut self, terrain_alt_m: f64) -> Self {
        self.terrain_alt_m = Some(terrain_alt_m);
        self
    }

    /// Parked at a runway threshold, heading down the runway.
    /// `altitude_m` is the **terrain** altitude; the CG is placed
    /// `rest_height_m` above it (set it via [`Initial::with_rest_height`]).
    pub fn parked(lat_deg: f64, lon_deg: f64, altitude_m: f64, heading_deg: f64) -> Self {
        Self {
            lat_deg,
            lon_deg,
            altitude_m,
            heading_deg,
            pitch_deg: 0.0,
            roll_deg: 0.0,
            speed_kt: None,
            terrain_alt_m: None,
            rest_height_m: 0.0,
        }
    }
}

/// How to run the FDM process.
#[derive(Clone)]
pub struct Config {
    /// The `JSBSim` binary (FlightGear's build is fine).
    pub binary: PathBuf,
    /// FG data root: `Aircraft/Generic/JSBSim/{Engines,Systems}` + `Engines/`.
    pub fgdata: PathBuf,
    /// Aircraft folder (where the JSBSim XML and its `Systems/` live).
    pub aircraft_dir: PathBuf,
    /// JSBSim model name: the folder is `<aircraft_name>/<aircraft_name>.xml`.
    pub aircraft_name: String,
    /// The JSBSim model XML (`…-JSBSim.xml` in FG trees).
    pub model_xml: PathBuf,
    pub initial: Initial,
    /// FG-side defaults the model expects to find (`--property=path=value`).
    pub seed: Vec<(String, f64)>,
    /// UDP port for the `FGNetFDM` stream.
    pub fdm_port: u16,
    /// TCP port of JSBSim's `set`/`get` input socket.
    pub ctrl_port: u16,
    /// `FGNetFDM` state packets per second.
    pub rate_hz: u32,
    /// UDP port of the **CSV property stream** (one datagram per step with every
    /// property the animations read). This replaces polling `get`s: no round
    /// trip, no per-property cost.
    pub stream_port: u16,
    /// Properties carried by the CSV stream, in JSBSim order (the first field of
    /// every datagram is the simulation time).
    pub stream_paths: Vec<String>,
    /// Split of the same properties into **rate classes** (C107). When empty the
    /// single stream above carries them all at `rate_hz`; otherwise JSBSim writes
    /// one stream per class at its own rate.
    pub streams: Vec<crate::rates::StreamSpec>,
    /// JSBSim's integration rate (`--simulation-rate`), in Hz. It must be above
    /// `rate_hz`: an answer to a `get` costs one integrator tick, so the
    /// integrator has to tick faster than we read or the queue lags behind.
    pub integration_hz: u32,
}

impl Config {
    /// Default ports for the renderer (FlightGear itself uses 5500 for its own
    /// net_fdm input, so we stay clear of it).
    pub const FDM_PORT: u16 = 5510;
    pub const CTRL_PORT: u16 = 5511;
    pub const STREAM_PORT: u16 = 5513;
}

/// Align the labels JSBSim prints with the paths we asked for.
///
/// JSBSim labels each column with the property's **last path element**
/// (`flap-pos-deg`, not `fcs/flap-pos-deg`) and silently drops the properties it
/// cannot resolve. Walking both lists in order recovers the mapping exactly (and
/// tells us which paths were dropped) - the alternative, using the datagram width
/// alone, shifts every value after a missing property.
fn align_labels(requested: &[String], labels: &[&str]) -> (Vec<String>, Vec<String>) {
    let last = |path: &str| -> String { path.rsplit('/').next().unwrap_or(path).to_string() };
    let mut mapped = Vec::with_capacity(labels.len());
    let mut dropped = Vec::new();
    let mut i = 0usize;
    for label in labels {
        let mut j = i;
        while j < requested.len() && last(&requested[j]) != *label {
            j += 1;
        }
        if j < requested.len() {
            dropped.extend(requested[i..j].iter().cloned());
            mapped.push(requested[j].clone());
            i = j + 1;
        } else if i < requested.len() {
            // A label we cannot match (duplicate last component, renamed path):
            // keep the column, assume the next request. The width must stay right
            // or every value after it would be wrong.
            log::debug!(
                "FDM: label {label:?} matches no requested path, assuming {}",
                requested[i]
            );
            mapped.push(requested[i].clone());
            i += 1;
        }
    }
    dropped.extend(requested[i..].iter().cloned());
    (mapped, dropped)
}

/// One CSV property stream.
struct StreamSocket {
    socket: UdpSocket,
    /// What we asked JSBSim to send.
    requested: Vec<String>,
    /// What it **actually** sends: JSBSim's first datagram is
    /// `<LABELS> time,prop,prop,…` and it leaves out the properties it cannot
    /// resolve. Mapping by label is the only way to keep the values aligned
    /// (asking for a missing path used to shift every following value by one).
    labels: Option<Vec<String>>,
}

/// A running JSBSim: the process, its UDP stream and the control socket.
pub struct Jsbsim {
    child: Child,
    udp: UdpSocket,
    /// Writer half of the control socket.
    ctrl: TcpStream,
    /// Reader half, **persistent**: creating a `BufReader` per call threw away
    /// whatever the 8 KiB buffer had already read (lost replies -> permanent
    /// desynchronisation). Non-blocking: replies are polled, not waited for.
    ctrl_in: BufReader<TcpStream>,
    ctrl_rx: Receiver<(String, f64)>,
    ctrl_tx: Sender<(String, f64)>,
    /// UDP sockets of the CSV property streams, one per rate class.
    streams: Vec<StreamSocket>,
    root: PathBuf,
}

impl Jsbsim {
    /// Start the FDM, learning the FG-side properties the model needs.
    ///
    /// FG aircraft models read properties FlightGear creates itself; a
    /// stand-alone JSBSim aborts on the **first** one that is missing
    /// (`RunIC()` → `FGPropertyValue::GetValue()`), so the way to find the whole
    /// set is to run it, read which property it complained about, seed it and
    /// retry. The list is cached per aircraft ([`Config::learned_path`]), so
    /// only the first run pays for it.
    pub fn start(cfg: &Config, timeout: Duration) -> anyhow::Result<Self> {
        let mut cfg = cfg.clone();
        // A model already found un-runnable on its own costs no retries (see
        // `save_unrunnable`).
        if let Some(reason) = read_unrunnable(&cfg) {
            anyhow::bail!("{reason}");
        }
        let learned = read_learned(&cfg);
        merge_seeds(&mut cfg.seed, learned);
        let mut attempts = 0;
        // The property that made the previous attempt abort. JSBSim does not
        // always name the offender (a `<script>` `<set>` only throws), so if the
        // same one comes back the list has stopped growing: the model depends on
        // FlightGear's own tree and no amount of retries will help. Fail fast
        // instead of spending a hundred JSBSim launches (~25 s) pretending.
        let mut previous: Option<String> = None;
        loop {
            attempts += 1;
            match Self::try_start(&cfg, timeout) {
                Ok(fdm) => {
                    save_learned(&cfg, &cfg.seed);
                    forget_unrunnable(&cfg);
                    return Ok(fdm);
                }
                Err(e) => {
                    // The log of **this** attempt: after a control-port failover the
                    // root has another name, so the error carries its own path
                    // (looking at `root_log` missed every property and turned a
                    // learnable model into a dead FDM).
                    let log = error_log_path(&e).unwrap_or_else(|| root_log(&cfg));
                    let missing = missing_properties(&log);
                    let Some(property) = missing.last().cloned() else {
                        return Err(e);
                    };
                    // One round per property was the wrong shape: JSBSim
                    // validates the whole `<output>` list while loading, so a
                    // model with a hundred FlightGear-side properties cost a
                    // hundred JSBSim launches (~0.25 s each) *and* the note it
                    // printed last was the same every time — the renderer asked
                    // that property to be streamed, so it stayed "missing" at
                    // the end of the log and the real offender was never seeded.
                    // Take them all.
                    let learn = missing.len();
                    if previous.as_deref() == Some(property.as_str()) {
                        let reason = format!(
                            "il modello {} chiede proprietà che solo FlightGear crea \
                             ({property}) e non ne nomina altre: l'FDM non è eseguibile in \
                             autonomia (usa --fg, o un aereo senza sistemi FG-only)",
                            cfg.model_xml.display()
                        );
                        save_unrunnable(&cfg, &reason);
                        anyhow::bail!("{reason}");
                    }
                    previous = Some(property.clone());
                    if attempts >= MAX_SEED_ATTEMPTS {
                        // Hundreds of FlightGear-side properties: this model's
                        // systems live in FG's property tree (the MD-11 asks for
                        // 119 of them), which a stand-alone JSBSim does not have.
                        // Remember it so the next render does not pay again.
                        let reason = format!(
                            "il modello {} chiede più di {MAX_SEED_ATTEMPTS} proprietà che solo FlightGear crea \
                             (l'ultima: {property}): l'FDM non è eseguibile in autonomia",
                            cfg.model_xml.display()
                        );
                        save_unrunnable(&cfg, &reason);
                        anyhow::bail!("{reason}");
                    }
                    if attempts > 1 && attempts % 25 == 0 {
                        log::info!(
                            "FDM: {attempts} proprietà imparate finora (ultima: {property}) — \
                             il modello dipende da FlightGear, ogni giro è un avvio di JSBSim"
                        );
                    } else {
                        log::debug!(
                            "FDM: il modello chiede {property} (che FG crea): lo passo come default e riprovo"
                        );
                    }
                    merge_seeds(
                        &mut cfg.seed,
                        missing
                            .into_iter()
                            .map(|path| {
                                let value = default_seed(&path);
                                (path, value)
                            })
                            .collect(),
                    );
                    if learn > 1 {
                        log::debug!("FDM: {learn} proprietà mancanti imparate in questo giro");
                    }
                }
            }
        }
    }

    /// Prepare the JSBSim root, start the FDM and wait until it produces state.
    fn try_start(cfg: &Config, timeout: Duration) -> anyhow::Result<Self> {
        // A killed run leaves a TIME-WAIT entry on the TCP control port and
        // JSBSim cannot bind it again for a minute (it does not set
        // SO_REUSEADDR). Rather than refusing to start, take the next free
        // control port: only the FDM/stream ports must stay predictable, and they
        // are UDP.
        let mut cfg = cfg.clone();
        let requested = cfg.ctrl_port;
        for _ in 0..20 {
            if std::net::TcpListener::bind(("127.0.0.1", cfg.ctrl_port)).is_ok() {
                break;
            }
            cfg.ctrl_port += 1;
        }
        if cfg.ctrl_port != requested {
            log::info!(
                "FDM: control port {requested} busy (TIME-WAIT from a previous run), using {}",
                cfg.ctrl_port
            );
        }
        // Reap stale children of previous runs **before** spawning ours: a
        // renderer killed by a signal cannot run `Drop`, so its JSBSim survives,
        // keeps the ports and feeds the next session a frozen, wrong state (an
        // aircraft "stuck under the ground" that never moves, C99).
        // The root (and the `<input port>` inside it) must use the port we will
        // actually connect to, so this happens **after** the failover.
        let root = prepare_root(&cfg)?;
        log::info!(
            "FDM: istanza {} (il processo figlio muore con il renderer)",
            root.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        // Every port/failover of this aircraft, not just this exact root: a stale
        // FDM with another `--root` still writes to the same UDP stream ports.
        let prefix = cache_root().join(format!("{}-", sanitize(&cfg.aircraft_name)));
        let stale = kill_stale_jsbsim(&prefix);
        if stale > 0 {
            log::warn!(
                "FDM: {stale} stale JSBSim process(es) of this aircraft killed (they would \
                 interleave their values into the stream)"
            );
        }
        for (port, what) in [(cfg.fdm_port, "UDP state"), (cfg.ctrl_port, "TCP commands")] {
            if port_in_use(port) {
                anyhow::bail!(
                    "JSBSim: port {port} ({what}) is already in use - another JSBSim is \
                     still running from a previous run. Kill it (pkill -f 'bin/JSBSim') \
                     and retry"
                );
            }
        }
        let log = std::fs::File::create(root.join("jsbsim.log")).context("log di JSBSim")?;
        let mut command = Command::new(&cfg.binary);
        command
            .arg(format!("--root={}", root.display()))
            .arg(format!("--aircraft={}", cfg.aircraft_name))
            .arg(format!("--initfile={}", root.join("init.xml").display()))
            .arg("--realtime")
            .arg("--nohighlight")
            .arg(format!("--simulation-rate={}", cfg.integration_hz))
            .current_dir(&root)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log));
        // The aircraft's FG-side defaults: without them the model aborts on the
        // first missing property (`RunIC()` reads them).
        for (path, value) in &cfg.seed {
            command.arg(format!("--property={path}={value}"));
        }
        if let Some(libs) = library_path(&cfg.binary) {
            command.env("LD_LIBRARY_PATH", libs);
        }
        // The physics dies with us (ADR 0003).
        die_with_parent(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("avvio di {}", cfg.binary.display()))?;

        // Bind the UDP socket first: JSBSim sends as soon as it initialises, and
        // a packet sent to a closed port is lost.
        let udp = UdpSocket::bind(("127.0.0.1", cfg.fdm_port))
            .with_context(|| format!("UDP {}", cfg.fdm_port))?;
        udp.set_read_timeout(Some(Duration::from_millis(200)))?;
        // The property streams (CSV over UDP) are optional: they need properties
        // to carry and free ports. One socket per rate class.
        let specs: Vec<(u16, &Vec<String>)> = if cfg.streams.is_empty() {
            if cfg.stream_paths.is_empty() {
                Vec::new()
            } else {
                vec![(cfg.stream_port, &cfg.stream_paths)]
            }
        } else {
            cfg.streams
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| (s.port, &s.paths))
                .collect()
        };
        let mut streams = Vec::new();
        for (port, paths) in specs {
            match UdpSocket::bind(("127.0.0.1", port)) {
                Ok(socket) => {
                    // Non-blocking: several streams are polled in one pass and an
                    // empty slow stream must not stall the fast one.
                    socket.set_nonblocking(true)?;
                    streams.push(StreamSocket {
                        socket,
                        requested: paths.clone(),
                        labels: None,
                    });
                }
                Err(e) => log::warn!("FDM: property stream port {port} unavailable ({e})"),
            }
        }

        let deadline = Instant::now() + timeout;
        let log_path = root.join("jsbsim.log");
        let ctrl = loop {
            // The FDM aborts at the first property it cannot read: detect that
            // immediately instead of waiting the whole timeout, otherwise the
            // seed discovery (C73) costs one timeout per missing property.
            if let Ok(Some(status)) = child.try_wait() {
                std::thread::sleep(Duration::from_millis(100)); // flush del log
                return Err(anyhow!(
                    "JSBSim è terminato ({status}); log: {}",
                    log_path.display()
                ));
            }
            match TcpStream::connect(("127.0.0.1", cfg.ctrl_port)) {
                Ok(stream) => break stream,
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => {
                    return Err(anyhow!(
                        "socket dei comandi JSBSim ({}): {e}",
                        cfg.ctrl_port
                    ));
                }
            }
        };
        ctrl.set_nodelay(true).ok();
        // Non-blocking reads: a `get` is answered on JSBSim's *next* FDM tick
        // (~8 ms at 120 Hz), so waiting for it would stall the packet stream.
        // The caller polls instead (see `try_line`).
        ctrl.set_nonblocking(true)?;
        let mut ctrl_in = BufReader::new(ctrl.try_clone()?);
        // The server greets with "Connected to JSBSim server": it is not a reply
        // to any command, so consume it now (otherwise the first `set` reads it).
        {
            // Greeting: "Connected to JSBSim server". Poll briefly so it does
            // not end up as the reply to the first command.
            let _ = read_line_within(&mut ctrl_in, Duration::from_millis(300));
        }

        let (ctrl_tx, ctrl_rx) = channel();
        Ok(Self {
            child,
            udp,
            ctrl,
            ctrl_in,
            ctrl_rx,
            ctrl_tx,
            streams,
            root,
        })
    }

    /// Handle used to queue control inputs (safe to send from any thread).
    pub fn controls(&self) -> Sender<(String, f64)> {
        self.ctrl_tx.clone()
    }

    /// Read the reply to a command, skipping anything that is not it.
    ///
    /// JSBSim's SOCKET input answers with one line per command, but the stream
    /// can carry stale lines (greeting, a slow answer from a previous command,
    /// banner text). Reading *exactly one* line desynchronises the socket for
    /// good: afterwards every `set` fails and the simulation looks frozen
    /// (12 packets in 20 s, 0/48 properties readable - the symptom that made the
    /// aircraft appear stuck under the ground, C99). So: read until the expected
    /// marker shows up, with a bounded number of lines.
    fn reply(&mut self, markers: &[&str]) -> anyhow::Result<Option<String>> {
        for _ in 0..4 {
            let Some(text) = read_line_within(&mut self.ctrl_in, Duration::from_millis(400))?
            else {
                return Ok(None);
            };
            if markers.iter().any(|m| text.contains(m)) {
                return Ok(Some(text));
            }
            if text.to_ascii_lowercase().contains("unknown") {
                // Unknown property is a normal answer during discovery: the
                // path simply does not exist in this JSBSim model.
                return Ok(Some(text));
            }
            // Keep draining: the answer we want may come after a stale line.
            log::debug!("JSBSim: skipping socket line {text:?}");
        }
        Ok(None)
    }

    /// Send a `get` **without waiting** for the answer (pipelined reads).
    ///
    /// JSBSim answers on its next FDM tick, so issuing one command and polling
    /// the reply later keeps the caller (the packet loop) free: 48 properties
    /// used to cost 48 x 8.3 ms = 398 ms of blocking per refresh, which starved
    /// the UDP stream and made the motion jerky (C100).
    pub fn request(&mut self, property: &str) -> anyhow::Result<()> {
        writeln!(self.ctrl, "get {property}").with_context(|| format!("get {property}"))?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Queue **many** `get`s in one write, then read the answers as they come.
    ///
    /// JSBSim drains the whole input buffer in a single FDM tick: measured, 100
    /// properties are answered 10.5 ms after the batch is sent. This is what
    /// makes `/fdm/jsbsim/**` refresh at the packet rate instead of one property
    /// per tick (48 properties used to take ~0.4 s per cycle - the "slow
    /// reaction" of every switch and needle).
    pub fn request_batch(&mut self, properties: &[String]) -> anyhow::Result<()> {
        let mut buf = String::with_capacity(properties.len() * 32);
        for property in properties {
            buf.push_str("get ");
            buf.push_str(property);
            buf.push('\n');
        }
        self.ctrl
            .write_all(buf.as_bytes())
            .context("batch di get")?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Poll one reply line (non-blocking). `None` means "not ready yet".
    pub fn try_line(&mut self) -> anyhow::Result<Option<String>> {
        read_line_within(&mut self.ctrl_in, Duration::ZERO)
    }

    /// Send one `set <property> <value>` command (JSBSim names, e.g.
    /// `fcs/elevator-cmd-norm`).
    pub fn set(&mut self, property: &str, value: f64) -> anyhow::Result<()> {
        writeln!(self.ctrl, "set {property} {value:.6}")
            .with_context(|| format!("comando set {property}"))?;
        self.ctrl.flush().ok();
        match self.reply(&["set successful"])? {
            Some(_) => Ok(()),
            // No ack: not fatal (the sim may be busy), but worth knowing.
            None => {
                log::debug!("JSBSim: no ack for set {property}");
                Ok(())
            }
        }
    }

    /// `set` without waiting for the acknowledgement.
    ///
    /// A cockpit click must not block the frame: the ack arrives on the next
    /// tick, and the effect is confirmed anyway by the batched read-back.
    pub fn set_nowait(&mut self, property: &str, value: f64) -> anyhow::Result<()> {
        writeln!(self.ctrl, "set {property} {value:.6}")
            .with_context(|| format!("comando set {property}"))?;
        self.ctrl.flush().ok();
        Ok(())
    }

    /// Legge una proprietà dal processo (`get <path>`, stessa socket dei
    /// comandi). Serve a pubblicare in `/fdm/jsbsim/**` lo stato che FG tiene
    /// allineato per gli aerei (C93).
    pub fn get(&mut self, property: &str) -> anyhow::Result<Option<f64>> {
        writeln!(self.ctrl, "get {property}").with_context(|| format!("get {property}"))?;
        self.ctrl.flush().ok();
        // Form: "JSBSim> <path> =    1.2345" (or "JSBSim> Unknown property").
        let Some(line) = self.reply(&[&format!("{property} =")])? else {
            return Ok(None);
        };
        let Some((_, value)) = line.rsplit_once('=') else {
            return Ok(None);
        };
        Ok(value.trim().parse::<f64>().ok())
    }

    /// Next state packet, applying queued control inputs first.
    ///
    /// `None` means no packet arrived within `timeout` (the sim is paused or the
    /// process died: see [`Jsbsim::is_running`]).
    pub fn recv(&mut self, timeout: Duration) -> anyhow::Result<Option<NetFdm>> {
        while let Ok((property, value)) = self.ctrl_rx.try_recv() {
            self.set(&property, value)?;
        }
        self.udp.set_read_timeout(Some(timeout))?;
        let mut buf = [0u8; 2048];
        match self.udp.recv_from(&mut buf) {
            Ok((n, _)) => Ok(Some(net_fdm::decode(&buf[..n])?)),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e).context("lettura dei pacchetti FGNetFDM"),
        }
    }

    /// Next property sample from the CSV stream: `(path, value)` for every
    /// property the animations read, at the FDM rate.
    ///
    /// `Ok(None)` means nothing arrived within `timeout` (the stream is optional
    /// and may be restarted with the process).
    /// Next property samples from the CSV streams: `(path, value)` for everything
    /// that arrived, plus how many datagrams came in.
    ///
    /// Each stream is polled once per call, so the caller's loop has to run at
    /// least at the fastest stream rate.
    /// Drain every property sample that is ready, from every stream.
    ///
    /// The sockets are non-blocking and polled until empty: with three classes
    /// (256/48/8 Hz) reading one datagram per stream per pass would let the fast
    /// one queue up behind the empty ones.
    pub fn recv_streams(
        &mut self,
        timeout: Duration,
    ) -> anyhow::Result<(Vec<(String, f64)>, usize)> {
        if self.streams.is_empty() {
            std::thread::sleep(timeout);
            return Ok((Vec::new(), 0));
        }
        let mut values = Vec::new();
        let mut kept = 0;
        let mut buf = [0u8; 32 * 1024];
        for stream in &mut self.streams {
            // **Keep the newest datagram of each stream.** A stream is a state,
            // not a message queue: after a stall (or while JSBSim starts before
            // us) the socket can hold seconds of backlog, and replaying it would
            // feed the cockpit values from the past.
            let mut newest: Option<Vec<(String, f64)>> = None;
            loop {
                match stream.socket.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        let line = text.trim().trim_end_matches(',');
                        // JSBSim announces the column names once per stream.
                        if let Some(labels) = line.strip_prefix("<LABELS>") {
                            let labels: Vec<&str> = labels
                                .split(',')
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .collect();
                            // labels[0] is the time column.
                            let (mapped, dropped) = align_labels(&stream.requested, &labels[1..]);
                            log::debug!(
                                "FDM: stream on {} carries {} of {} properties",
                                stream.socket.local_addr().map_or(0, |a| a.port()),
                                mapped.len(),
                                stream.requested.len()
                            );
                            if !dropped.is_empty() {
                                log::debug!(
                                    "FDM: not sent by the stream (missing in the model): {dropped:?}"
                                );
                            }
                            stream.labels = Some(mapped);
                            continue;
                        }
                        let fields: Vec<&str> = line.split(',').collect();
                        let names: &[String] = match &stream.labels {
                            Some(mapped) => {
                                // Field 0 is the simulation time.
                                if fields.len() != mapped.len() + 1 {
                                    continue;
                                }
                                mapped
                            }
                            None => &stream.requested,
                        };
                        let mut parsed = Vec::with_capacity(names.len());
                        for (path, field) in names.iter().zip(fields.iter().skip(1)) {
                            if let Ok(value) = field.trim().parse::<f64>() {
                                parsed.push((path.clone(), value));
                            }
                        }
                        newest = Some(parsed);
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e).context("lettura dello stream CSV di JSBSim"),
                }
            }
            if let Some(parsed) = newest {
                kept += 1;
                values.extend(parsed);
            }
        }
        if kept == 0 {
            // Nothing at all: yield instead of spinning.
            std::thread::sleep(timeout);
        }
        Ok((values, kept))
    }

    /// True when at least one CSV property stream is carrying data.
    pub fn has_stream(&self) -> bool {
        !self.streams.is_empty()
    }

    /// The open streams as `(local port, property count)`.
    pub fn stream_ports(&self) -> Vec<(u16, usize)> {
        self.streams
            .iter()
            .map(|s| {
                (
                    s.socket.local_addr().map_or(0, |a| a.port()),
                    s.requested.len(),
                )
            })
            .collect()
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn log_path(&self) -> PathBuf {
        self.root.join("jsbsim.log")
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Jsbsim {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How many times the seed discovery may add a property before giving up.
const MAX_SEED_ATTEMPTS: usize = 400;

/// Properties that must be *on* to be useful; everything else is learned as 0.
fn default_seed(property: &str) -> f64 {
    const ON: &[&str] = &[
        "/sim/fdm-initialized",
        "/sim/aircraft-is-singleplayer",
        "/controls/gear/gear-down",
    ];
    if ON.contains(&property) { 1.0 } else { 0.0 }
}

fn merge_seeds(seed: &mut Vec<(String, f64)>, more: Vec<(String, f64)>) {
    for (path, value) in more {
        match seed.iter_mut().find(|(p, _)| *p == path) {
            Some(slot) => slot.1 = value,
            None => seed.push((path, value)),
        }
    }
    seed.sort_by(|a, b| a.0.cmp(&b.0));
}

impl Config {
    /// Where the learned seed list is cached (outside the JSBSim root, which is
    /// rebuilt from scratch at every start).
    /// Where the learned rate-class split lives (C107).
    pub fn classes_path(&self) -> PathBuf {
        classes_path_for(&self.aircraft_name, self.stream_port)
    }

    pub fn learned_path(&self) -> PathBuf {
        cache_root().join(format!(
            "{}-{}.seed",
            sanitize(&self.aircraft_name),
            self.fdm_port
        ))
    }
}

/// Cache file of the properties that **exist** in this JSBSim model.
pub fn paths_path_for(aircraft_name: &str, fdm_port: u16) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-paths.json",
        sanitize(aircraft_name),
        fdm_port
    ))
}

/// Cache file of the rate-class split for one aircraft.
pub fn classes_path_for(aircraft_name: &str, stream_port: u16) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-classes.json",
        sanitize(aircraft_name),
        stream_port
    ))
}

fn read_learned(cfg: &Config) -> Vec<(String, f64)> {
    let Ok(text) = std::fs::read_to_string(cfg.learned_path()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (path, value) = line.split_once('=')?;
            Some((path.trim().to_string(), value.trim().parse().ok()?))
        })
        .collect()
}

fn save_learned(cfg: &Config, seed: &[(String, f64)]) {
    let text: String = seed.iter().map(|(p, v)| format!("{p}={v}\n")).collect();
    if let Some(dir) = cfg.learned_path().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(cfg.learned_path(), text);
}

/// Scratch root of this run: `<cache>/<aircraft>-p<renderer pid>-<fdm>-<ctrl>`.
///
/// The owner's pid is **part of the label** so `ps` says who started that JSBSim
/// (two viewers of the same aircraft would otherwise be indistinguishable), and
/// the aircraft prefix is what [`kill_stale_jsbsim`] matches (C127).
pub fn root_dir(cfg: &Config) -> PathBuf {
    cache_root().join(format!(
        "{}-p{}-{}-{}",
        sanitize(&cfg.aircraft_name),
        std::process::id(),
        cfg.fdm_port,
        cfg.ctrl_port
    ))
}

/// Remove scratch roots of this aircraft whose owner is gone: a renderer killed
/// with a signal cannot clean up, and its directory would stay for ever.
fn prune_dead_roots(aircraft: &str) {
    let prefix = format!("{}-p", sanitize(aircraft));
    let Ok(dir) = std::fs::read_dir(cache_root()) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(pid) = rest.split('-').next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
            log::debug!("FDM: root orfano {name} rimosso");
        }
    }
}

fn root_log(cfg: &Config) -> PathBuf {
    root_dir(cfg).join("jsbsim.log")
}

/// Cache note for a model that cannot run on its own, keyed on the model file's
/// size and mtime (a new or edited model is tried again) **and on its path**:
/// two copies of the same XML (`G91-R1B_HD` and `G91-R1B_HD-backup`) have the
/// same size, mtime and FDM name, and the verdict of one must not silence the
/// other.
fn unrunnable_path(cfg: &Config) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-{}-unrunnable.txt",
        sanitize(&cfg.aircraft_name),
        cfg.fdm_port,
        path_tag(&cfg.model_xml)
    ))
}

/// Short, stable fingerprint of a path (FNV-1a, 32 bit, hex) — it only has to
/// keep cache files apart, so `DefaultHasher`'s version-to-version instability
/// is not worth it.
fn path_tag(path: &Path) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

fn model_stamp(cfg: &Config) -> String {
    std::fs::metadata(&cfg.model_xml)
        .map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{}-{mtime}", m.len())
        })
        .unwrap_or_default()
}

fn read_unrunnable(cfg: &Config) -> Option<String> {
    let text = std::fs::read_to_string(unrunnable_path(cfg)).ok()?;
    let (stamp, reason) = text.split_once('\n')?;
    (stamp.trim() == model_stamp(cfg)).then(|| reason.trim().to_string())
}

fn save_unrunnable(cfg: &Config, reason: &str) {
    let path = unrunnable_path(cfg);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, format!("{}\n{reason}\n", model_stamp(cfg)));
}

fn forget_unrunnable(cfg: &Config) {
    let _ = std::fs::remove_file(unrunnable_path(cfg));
}

/// `… ; log: /path/to/jsbsim.log` from a start error.
fn error_log_path(error: &anyhow::Error) -> Option<PathBuf> {
    let text = format!("{error:#}");
    let path = text.rsplit("log: ").next()?.trim();
    path.ends_with("jsbsim.log").then(|| PathBuf::from(path))
}

/// Property named in JSBSim's fatal message, if any.
///
/// Two shapes, both from `FGPropertyManager`:
/// `No node found for /controls/gear/brake-left` and
/// `The property /controls/gear/brake-left does not exist.`
///
/// The name is not always a path: the deprecated `<sim-time-sec>` (an alias FG
/// keeps alive for models that still use it) is a **root** property, and skipping
/// it stopped the learning loop at the seventh property of the MD-11.
/// Every property this attempt reported missing, in log order (deduplicated).
///
/// Two shapes matter: the model's own systems (`No node found for …`), on which
/// the FDM aborts, and the properties the renderer itself asked to stream — an
/// `<output>` element lists them and JSBSim checks each one while loading the
/// model ("No property by the name … has been defined"). Seeding them all at
/// once is what makes the learning loop finish in a couple of rounds.
fn missing_properties(log: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    let start = text.len().saturating_sub(256 * 1024);
    let start = (start..text.len())
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or(0);
    let tail = &text[start..];
    let mut out: Vec<String> = Vec::new();
    for line in tail.lines() {
        for (marker, suffix) in [
            ("No node found for ", ""),
            ("The property ", " does not exist"),
            ("No property by the name ", " has been defined"),
        ] {
            let Some(rest) = line.split(marker).nth(1) else {
                continue;
            };
            let Some(path) = normalize_property(rest, suffix) else {
                continue;
            };
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out.truncate(2000);
    out
}

/// JSBSim prints the name the model used. An aircraft's `Systems/*.xml` writes
/// `systems/gauges/…` (relative to the FDM root), while `--property=` and the
/// tree want `/systems/…`: seeding the relative name created a *different*
/// node. A name with no slash at all (`sim-time-sec`, an FG alias) is a JSBSim
/// root property and stays as it is.
fn normalize_property(rest: &str, suffix: &str) -> Option<String> {
    let rest = rest.trim().trim_end_matches('.');
    let rest = rest.strip_suffix(suffix).unwrap_or(rest).trim();
    let plausible = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '[' | ']'))
        && !rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    if !plausible {
        return None;
    }
    Some(if rest.contains('/') && !rest.starts_with('/') {
        format!("/{rest}")
    } else {
        rest.to_string()
    })
}

/// Ask the kernel to kill the child when **we** die, whatever kills us.
///
/// Without it a renderer terminated by a signal (or `Ctrl+C`) leaves a JSBSim
/// that keeps the ports and keeps writing its CSV stream: the next session then
/// receives two simulations interleaved (C126), and only `kill_stale_jsbsim` on
/// the next start cleans it up. `PR_SET_PDEATHSIG` removes the cause instead.
///
/// Linux only; invariants in `docs/adr/0003-jsbsim-dies-with-the-viewer.md`.
#[cfg(target_os = "linux")]
fn die_with_parent(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child between `fork` and `exec`,
    // where Rust allows only async-signal-safe calls: `prctl` and `getppid` are
    // syscalls, `_exit` runs no destructor, and `io::Error::last_os_error`
    // allocates nothing. No state of ours is touched.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent may already be gone between `fork` and `prctl`: the
            // signal would never arrive, so leave now.
            if libc::getppid() == 1 {
                libc::_exit(0);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn die_with_parent(_command: &mut Command) {}

/// Build the directory layout JSBSim expects, out of symlinks.
///
/// `<root>/aircraft/<name>/<name>.xml` is a copy of the model XML with the
/// renderer's `<input>`/`<output>` elements appended; everything else is
/// symlinked (the aircraft folder and FG's shared `Engines`/`Systems` stay the
/// single source of truth).
pub fn prepare_root(cfg: &Config) -> anyhow::Result<PathBuf> {
    let root = root_dir(cfg);
    prune_dead_roots(&cfg.aircraft_name);
    // The root is derived data: rebuild it every time. Leftovers from a
    // previous run (dangling symlinks to a deleted temp dir, a model of another
    // aircraft) would otherwise make `symlink()` fail with EEXIST.
    let _ = std::fs::remove_dir_all(&root);
    let aircraft = root.join("aircraft").join(&cfg.aircraft_name);
    std::fs::create_dir_all(&aircraft).with_context(|| format!("mkdir {}", aircraft.display()))?;
    std::fs::create_dir_all(root.join("engine"))?;
    std::fs::create_dir_all(root.join("systems"))?;

    // Aircraft folder: symlink every entry, then the model XML under the name
    // JSBSim loads. Directories (Systems/, Engine/, …) are symlinked whole.
    if let Ok(entries) = std::fs::read_dir(&cfg.aircraft_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let target = aircraft.join(&name);
            if !target.exists() {
                symlink(&entry.path(), &target)?;
            }
        }
    }
    let model_copy = aircraft.join(format!("{}.xml", cfg.aircraft_name));
    let xml = std::fs::read_to_string(&cfg.model_xml)
        .with_context(|| format!("lettura {}", cfg.model_xml.display()))?;
    std::fs::write(&model_copy, with_inputs_and_outputs(&xml, cfg))
        .with_context(|| format!("scrittura {}", model_copy.display()))?;

    // Shared engines/systems from FG data, plus the aircraft's own systems.
    let generic = cfg.fgdata.join("Aircraft/Generic/JSBSim");
    link_dir_xml(&generic.join("Engines"), &root.join("engine"))?;
    link_dir_xml(&cfg.fgdata.join("Engines"), &root.join("engine"))?;
    link_dir_xml(&generic.join("Systems"), &root.join("systems"))?;
    link_dir_xml(&cfg.aircraft_dir.join("Systems"), &root.join("systems"))?;

    std::fs::write(root.join("init.xml"), init_xml(&cfg.initial))?;
    Ok(root)
}

/// The model XML with the renderer's I/O elements: JSBSim reads `<input>` and
/// `<output>` from the aircraft config (`FGFDMExec::LoadModel`).
fn with_inputs_and_outputs(xml: &str, cfg: &Config) -> String {
    let (xml, dropped) = without_outputs(xml);
    if dropped > 0 {
        log::info!(
            "FDM: {dropped} blocchi <output> dell'aereo tolti dalla copia: sono liste di \
             log per JSBSim in piedi, con proprietà che crea FlightGear (il G91 elenca gli \
             strumenti PHI), e JSBSim si ferma al caricamento del modello"
        );
    }
    let xml = xml.as_str();
    // CSV property stream: one datagram per step with every animated property,
    // so nothing has to be polled (C106). JSBSim writes the sim time first, then
    // the `<property>` children in document order.
    // One `<output>` per rate class (or a single one carrying everything).
    let specs: Vec<(u16, u32, &Vec<String>)> = if cfg.streams.is_empty() {
        if cfg.stream_paths.is_empty() {
            Vec::new()
        } else {
            vec![(cfg.stream_port, cfg.rate_hz, &cfg.stream_paths)]
        }
    } else {
        cfg.streams
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| (s.port, s.rate_hz, &s.paths))
            .collect()
    };
    let mut stream = String::new();
    for (port, rate, paths) in specs {
        let mut props = String::new();
        for path in paths {
            props.push_str(&format!("        <property>{path}</property>\n"));
        }
        stream.push_str(&format!(
            "    <output name=\"127.0.0.1\" type=\"SOCKET\" port=\"{port}\" protocol=\"UDP\" rate=\"{rate}\">\n{props}    </output>\n"
        ));
    }
    let elements = format!(
        "\n    <!-- renderer 2026 (C73/C106): state via FGNetFDM, commands via SOCKET, \
         animated properties via a CSV stream -->\n    \
         <input type=\"SOCKET\" port=\"{}\"/>\n    \
         <output name=\"127.0.0.1\" type=\"FLIGHTGEAR\" port=\"{}\" protocol=\"udp\" rate=\"{}\"/>\n{stream}",
        cfg.ctrl_port, cfg.fdm_port, cfg.rate_hz
    );
    match xml.rfind("</fdm_config>") {
        Some(at) => format!("{}{}{}", &xml[..at], elements, &xml[at..]),
        None => xml.to_string(),
    }
}

/// The model's own `<output>` blocks, removed.
///
/// They are **logging** directives: an aircraft lists the properties it wants in
/// JSBSim's own CSV/log, and on the G91 that list contains the PHI instrument
/// properties (`systems/gauges/PHI/…`) which only FlightGear's Nasal creates,
/// plus a malformed path (`route[`). A stand-alone JSBSim resolves them while
/// *loading* the model and aborts — before any `--property` seed can help. The
/// renderer writes its own outputs ([`with_inputs_and_outputs`]), so the copies
/// are dropped from the cache model; the aircraft file is never touched.
///
/// Returns the XML and how many elements were removed.
fn without_outputs(xml: &str) -> (String, usize) {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    let mut dropped = 0;
    let mut in_comment = false;
    while !rest.is_empty() {
        let next = rest.find(['<', '-']).unwrap_or(rest.len());
        if next == rest.len() {
            out.push_str(rest);
            break;
        }
        let tail = &rest[next..];
        let skip = if tail.starts_with("<!--") {
            in_comment = true;
            4
        } else if tail.starts_with("-->") {
            in_comment = false;
            3
        } else if !in_comment && (tail.starts_with("<output>") || tail.starts_with("<output ")) {
            // `<output .../>` ends at its first `>`; `<output …>…</output>` at
            // the closing tag (or the end of the document, which JSBSim would
            // reject anyway).
            let close = tail.find('>').unwrap_or(tail.len() - 1);
            let self_closing = close > 0 && tail[..close].ends_with('/');
            let end = if self_closing {
                close + 1
            } else {
                tail[close..]
                    .find("</output>")
                    .map(|at| close + at + "</output>".len())
                    .unwrap_or(tail.len())
            };
            out.push_str(&rest[..next]);
            rest = &rest[next + end..];
            dropped += 1;
            continue;
        } else {
            next + tail.chars().next().map_or(1, char::len_utf8)
        };
        out.push_str(&rest[..skip]);
        rest = &rest[skip..];
    }
    (out, dropped)
}

/// Initial conditions in JSBSim's `<initialize version="2.0">` format.
fn init_xml(initial: &Initial) -> String {
    let velocity = match initial.speed_kt {
        Some(speed) => format!(
            "  <velocity frame=\"LOCAL\" unit=\"KTS\"><x>{speed:.3}</x><y>0</y><z>0</z></velocity>\n"
        ),
        None => String::new(),
    };
    // The CG sits above the wheels: JSBSim's IC places the reference point, so
    // "parked" means `terrain + rest_height` (C99). When the caller knows the
    // real ground elevation, `altitude_m` already *is* the reference point and
    // the ground comes from the scenery.
    let (cg_alt_m, terrain_alt_m) = match initial.terrain_alt_m {
        Some(ground) => (initial.altitude_m, ground),
        None => (
            initial.altitude_m + initial.rest_height_m,
            initial.altitude_m,
        ),
    };
    // ECEF **cartesian** coordinates, not <latitude>/<longitude>: JSBSim's
    // `Load_v2` takes the geodetic values of that branch as geocentric, which
    // places the aircraft ~0.19° (21 km at our latitudes) off. The ECEF triple
    // is unambiguous.
    let [x, y, z] = fg_scene::geo::geod_to_ecef(initial.lat_deg, initial.lon_deg, cg_alt_m);
    format!(
        "<?xml version=\"1.0\"?>\n<initialize version=\"2.0\">\n  \
         <elevation unit=\"FT\">{:.2}</elevation>\n  \
         <position frame=\"ECEF\">\n    \
         <x unit=\"FT\">{:.4}</x>\n    \
         <y unit=\"FT\">{:.4}</y>\n    \
         <z unit=\"FT\">{:.4}</z>\n  </position>\n  \
         <orientation frame=\"LOCAL\" unit=\"DEG\">\n    \
         <x>{:.3}</x>\n    \
         <y>{:.3}</y>\n    \
         <z>{:.3}</z>\n  </orientation>\n{velocity}</initialize>\n",
        // `<elevation>` is the *terrain*; without it JSBSim puts the ground at
        // 0 m and the aircraft falls (wheels never touch). It comes from the
        // scenery when known, otherwise from the nominal altitude (C99).
        terrain_alt_m / 0.3048,
        x / 0.3048,
        y / 0.3048,
        z / 0.3048,
        initial.roll_deg,
        initial.pitch_deg,
        initial.heading_deg
    )
}

/// Kill JSBSim processes of **this user** started by this renderer for this
/// aircraft, whatever ports they were given.
///
/// A renderer terminated by a signal cannot run `Drop`, so its child stays
/// alive. Two damages, not one: the ports stay taken (the next session then fails
/// with "port already in use"), **and** a stale FDM keeps sending its CSV stream
/// to the same UDP ports — the new session receives datagrams interleaved from two
/// simulations, so animated values jump between two states (reported as "the
/// starter cover opens instantly instead of slowly", C126). Matching on our own
/// cache prefix (`<cache>/fg-renderer/jsbsim/<aircraft>-…`) keeps this safe: no
/// other JSBSim is touched.
fn kill_stale_jsbsim(prefix: &Path) -> usize {
    let prefix = prefix.to_string_lossy().to_string();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut killed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if text.contains("JSBSim") && text.contains(&prefix) {
            // SIGTERM: JSBSim exits on its own, no need to escalate.
            let _ = std::process::Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .status();
            killed += 1;
        }
    }
    if killed > 0 {
        std::thread::sleep(Duration::from_millis(400));
    }
    killed
}

/// Read one line, polling until `max` elapsed (`ZERO` = non-blocking).
///
/// The stream is non-blocking, so a `read_line` returning `WouldBlock` just
/// means "no reply yet": sleep 200 µs and retry until the deadline.
fn read_line_within(
    reader: &mut BufReader<TcpStream>,
    max: Duration,
) -> anyhow::Result<Option<String>> {
    let start = Instant::now();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => anyhow::bail!("JSBSim closed the control socket"),
            Ok(_) => return Ok(Some(line.trim().to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if start.elapsed() >= max {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(e) => return Err(e).context("lettura dal socket dei comandi JSBSim"),
        }
    }
}

/// Is a local port already bound by someone else?
fn port_in_use(port: u16) -> bool {
    // TCP: **connect**, do not bind. A killed process leaves a TIME-WAIT entry on
    // its listening port and `TcpListener::bind` (std does not set SO_REUSEADDR)
    // then reports "in use" for a minute, refusing to start the next run for no
    // reason. A connect succeeds only if something is really listening.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let tcp = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok();
    // UDP has no connections: binding is the check.
    let udp = std::net::UdpSocket::bind(addr).is_err();
    tcp || udp
}

fn link_dir_xml(from: &Path, to: &Path) -> anyhow::Result<()> {
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok(()); // an aircraft may have no Systems/ of its own
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let target = to.join(entry.file_name());
        if !target.exists() {
            symlink(&path, &target)?;
        }
    }
    Ok(())
}

fn symlink(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(from, to)
        .with_context(|| format!("symlink {} -> {}", to.display(), from.display()))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn cache_root() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("fg-renderer/jsbsim")
}

/// `LD_LIBRARY_PATH` for FlightGear's JSBSim binary: it links SimGear/OSG from
/// the same install tree (`<prefix>/openscenegraph/lib`, `<prefix>/simgear/lib`).
fn library_path(binary: &Path) -> Option<String> {
    let install = binary.parent()?.parent()?; // <prefix>/bin/JSBSim
    let mut dirs = Vec::new();
    for sub in ["simgear/lib", "openscenegraph/lib"] {
        let dir = install.join(sub);
        if dir.is_dir() {
            dirs.push(dir.display().to_string());
        }
    }
    if dirs.is_empty() {
        return None;
    }
    if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
        dirs.push(existing.to_string_lossy().into_owned());
    }
    Some(dirs.join(":"))
}

/// How many `<system file="…">` levels the declaration scan follows.
const MAX_SYSTEM_DEPTH: usize = 4;

/// The JSBSim model XML of an aircraft.
///
/// FlightGear names it in the aircraft's own `-set.xml`: `FDM/JSBSim/JSBSim.cxx`
/// calls `LoadModel(…, fgGetString("/sim/aero"), …)`, so `<aero>MD-11F-PW</aero>`
/// means `<aereo>/MD-11F-PW.xml`. That is the rule here too, because it is the
/// only one that tells the **variants of a model** apart (the MD-11 has four, each
/// with its own FDM). Then the two naming conventions used by older aircraft:
/// `<name>.xml` and `<name>-JSBSim.xml` next to the model
/// (`G91-R1B.xml` -> `G91-R1B-JSBSim.xml`).
///
/// A file that already is a JSBSim config (`<fdm_config>`) is used as is.
pub fn model_xml_for(aircraft_xml: &Path, aircraft_root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(aircraft_xml).unwrap_or_default();
    if text.contains("<fdm_config") {
        return Some(aircraft_xml.to_path_buf());
    }
    let stem = aircraft_xml
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .trim_end_matches("-set")
        .trim_end_matches("-common")
        .to_string();
    // 1. `<aero>` of the aircraft (FG's rule).
    if let Some(aero) = aero_name(aircraft_root, &stem)
        && let Some(fdm) = fdm_file(aircraft_root, &aero)
    {
        return Some(fdm);
    }
    // 2./3. naming conventions next to the model.
    for name in [format!("{stem}.xml"), format!("{stem}-JSBSim.xml")] {
        let candidate = aircraft_root.join(name);
        if candidate != aircraft_xml && is_fdm_config(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// A file is a JSBSim model when it holds `<fdm_config>` (an aircraft's *visual*
/// XML, which may carry the same name, is a `<PropertyList>`).
fn is_fdm_config(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 8192];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    String::from_utf8_lossy(&head[..read]).contains("<fdm_config")
}

/// `/sim/aero` of the set file belonging to `stem` (`MD-11F-PW-set.xml`), read
/// without following `include=` (every aircraft we know declares it in place;
/// the fallbacks above cover the rest).
fn aero_name(aircraft_root: &Path, stem: &str) -> Option<String> {
    let set_file = aircraft_root.join(format!("{stem}-set.xml"));
    let text = std::fs::read_to_string(&set_file).ok()?;
    let doc = roxmltree::Document::parse(&text).ok()?;
    doc.descendants()
        .filter(|n| n.has_tag_name("sim"))
        .find_map(|sim| {
            sim.children()
                .find(|n| n.has_tag_name("aero"))
                .and_then(|aero| aero.text())
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
        })
}

/// `<root>/<aero>.xml` (or `<aero>` as written, when it carries the extension).
fn fdm_file(aircraft_root: &Path, aero: &str) -> Option<PathBuf> {
    let path = aircraft_root.join(aero);
    let candidates = if path.extension().is_some() {
        vec![path]
    } else {
        vec![path.with_extension("xml"), path]
    };
    candidates.into_iter().find(|c| is_fdm_config(c))
}

/// Properties the aircraft's JSBSim model **declares**, as `/fdm/jsbsim/…`
/// paths with their initial value.
///
/// A JSBSim model owns a subtree of the property tree: `<property
/// value="0.0">systems/airbrake/automatic-cmd</property>` in the model XML and
/// in every `<system file="…">` it includes. In FlightGear those nodes exist as
/// soon as the FDM is loaded (they are the model's commands, integrators and
/// instrument outputs), and the aircraft's animations and `<condition>`s read
/// them: a path we never create looks like "the property is missing" and the
/// piece stays hidden.
///
/// The declaration carries no value for the state a model only names
/// (`<property>fcs/aileron-left-rad</property>`): JSBSim creates those at zero,
/// which is what [`declared_property`] returns.
///
/// `systems_dirs` are the `Systems/` folders JSBSim searches for `<system
/// file>` (the aircraft's own one and FG's shared
/// `Aircraft/Generic/JSBSim/Systems`).
pub fn declared_properties(model_xml: &Path, systems_dirs: &[PathBuf]) -> Vec<(String, f64)> {
    use std::collections::BTreeMap;
    let mut values: BTreeMap<String, f64> = BTreeMap::new();
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    while let Some((file, depth)) = pending.pop() {
        if seen.contains(&file) {
            continue;
        }
        seen.push(file.clone());
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                log::debug!(
                    "JSBSim: dichiarazioni di {} non lette ({e})",
                    file.display()
                );
                continue;
            }
        };
        let doc = match roxmltree::Document::parse(&text) {
            Ok(doc) => doc,
            Err(e) => {
                log::warn!("JSBSim: {} non è XML valido ({e})", file.display());
                continue;
            }
        };
        for node in doc.descendants().filter(|n| n.is_element()) {
            // A component (`<switch name="fcs/x">`, `<lag_filter name=…>`) owns
            // an output node just like a `<property>` does: JSBSim ties it when
            // the model loads. Only inside `<flight_control>`/`<system>`: a
            // `name` elsewhere is an object name (`<pointmass name="Airbrake">`,
            // `<axis name="ROLL">`), not a property.
            if !NOT_A_NODE.contains(&node.tag_name().name())
                && is_in_control_section(&node)
                && let Some(name) = node.attribute("name")
                // `…/gui/…` is the aircraft's **own** presentation state (the
                // engine-start message, the panel read-outs): scripts own it and
                // write strings into it. Seeding it as a number made every write
                // coerce to 0, so the message never appeared (C152).
                && !name.contains("/gui/")
                && let Some(path) = full_path(name)
            {
                values.entry(path).or_insert(0.0);
            }
            match node.tag_name().name() {
                "property" => {
                    if let Some((path, value)) = declared_property(&node) {
                        values.insert(path, value);
                    }
                }
                "system" => {
                    let Some(name) = node.attribute("file") else {
                        continue; // definition in place, no file to follow
                    };
                    if depth >= MAX_SYSTEM_DEPTH {
                        continue;
                    }
                    match find_system(name, &file, systems_dirs) {
                        Some(path) => pending.push((path, depth + 1)),
                        None => log::debug!("JSBSim: sistema {name:?} non trovato"),
                    }
                }
                _ => {}
            }
        }
    }
    values.into_iter().collect()
}

/// Elements that carry a `name` which is **not** a property node: the model's
/// own structure, the function/table definitions and the components' arguments.
const NOT_A_NODE: &[&str] = &[
    "fdm_config",
    "fileheader",
    "system",
    "channel",
    "function",
    "table",
    "tableData",
    "independentVar",
    "dependentVar",
    "property",
    "input",
    "output",
    "test",
    "default",
    "condition",
    "value",
    "min",
    "max",
    "range",
    "clipto",
];

/// Is this element inside a `<flight_control>` or a `<system>`? There the `name`
/// attribute *is* the property path; in `<aerodynamics>`/`<mass_balance>` it is
/// an object name.
fn is_in_control_section(node: &roxmltree::Node) -> bool {
    node.ancestors()
        .any(|a| a.is_element() && matches!(a.tag_name().name(), "flight_control" | "system"))
}

/// A declared name -> property path: absolute when it starts with `/` (JSBSim
/// writes those in the FG tree, e.g. `<switch name="/sim/sound/atc/enabled">`),
/// otherwise relative to the FDM's own subtree.
fn full_path(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/fdm/jsbsim/{name}")
    })
}

/// One `<property>` declaration: its path (the element text, or `name=`) and the
/// value (`value=`, a `<value>` child, or 0.0 when the model only names it).
fn declared_property(node: &roxmltree::Node) -> Option<(String, f64)> {
    let declared = node
        .attribute("name")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| node.text().map(str::trim).map(str::to_string))?;
    // `…/gui/…` is the aircraft's own presentation state, written by its scripts
    // (the engine-start message is a **string**): seeding it as a number made
    // every write coerce to 0 (C152).
    if declared.contains("/gui/") {
        return None;
    }
    let path = full_path(&declared)?;
    let raw = node.attribute("value").map(str::to_string).or_else(|| {
        node.children()
            .find(|c| c.is_element() && c.tag_name().name() == "value")
            .and_then(|c| c.text().map(|t| t.trim().to_string()))
    });
    let value = match raw.as_deref() {
        Some("true") => 1.0,
        Some("false") | None => 0.0,
        Some(text) => match text.parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                log::debug!("JSBSim: {path} = {text:?} non numerico, uso 0");
                0.0
            }
        },
    };
    Some((path, value))
}

/// How many engines the aircraft's JSBSim model has.
///
/// FlightGear publishes one `/engines/engine[i]/…` group per engine
/// (`FGJSBsim::Run()` loops over `Propulsion->GetNumEngines()`), so the renderer
/// has to know the same number: it has to create those nodes (JSBSim's input
/// socket only writes **existing** leaves) and fill them while it runs. The
/// count comes from the model's own `<propulsion>` block, following `file=`
/// includes, exactly like the property declarations.
///
/// Note that JSBSim *names* the indexed properties `propulsion/engine[i]/…`
/// while its catalog printer (and `getPath()`) elides `[0]`: the aircraft
/// `G91-R1B_HD` looked as if it had an engine without an index, and that
/// misreading produced a wrong overlay patch (C155).
pub fn engine_count(model_xml: &Path, systems_dirs: &[PathBuf]) -> usize {
    let mut pending: Vec<(PathBuf, usize)> = vec![(model_xml.to_path_buf(), 0)];
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut engines = 0usize;
    while let Some((file, depth)) = pending.pop() {
        if seen.contains(&file) || depth > MAX_SYSTEM_DEPTH {
            continue;
        }
        seen.push(file.clone());
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(doc) = roxmltree::Document::parse(&text) else {
            continue;
        };
        for node in doc.descendants().filter(|n| n.is_element()) {
            if node.tag_name().name() != "propulsion" {
                continue;
            }
            match node.attribute("file") {
                // `<propulsion file="Systems/…">`: the engines are there.
                Some(name) => {
                    if let Some(path) = find_system(name, &file, systems_dirs) {
                        pending.push((path, depth + 1));
                    }
                }
                // Defined in place: count this block's engines.
                None => {
                    engines += node
                        .children()
                        .filter(|c| c.is_element() && c.tag_name().name() == "engine")
                        .count();
                }
            }
        }
    }
    engines
}

/// The FG-side engine values FlightGear's FDM glue copies from JSBSim
/// (`FGJSBsim::Run()`): `(FG name, JSBSim name, scale)`.
///
/// This is what the *aircraft* reads back. A model also reads some of them
/// **inside its own tables** with an absolute path (`ORPHEUS_MK_803.xml` drives
/// its spool-up lookup from `/engines/engine[0]/n1|n2`), so without this mirror
/// those tables see a constant 0 and the engine can never leave idle (C154).
///
/// Only the fields a **stand-alone** JSBSim exposes as properties are listed:
/// FG also writes `running`, `starter`, `cutoff`, `egt-degf`, `nozzle-pos-norm`, …
/// from C++ getters that have no property in the model.
pub const ENGINE_MIRROR: &[(&str, &str, f64)] = &[
    ("n1", "n1", 1.0),
    ("n2", "n2", 1.0),
    // FG spells thrust `thrust_lb`, JSBSim `thrust-lbs`.
    ("thrust_lb", "thrust-lbs", 1.0),
    ("fuel-flow-gph", "fuel-flow-rate-gph", 1.0),
    // `fuel-flow_pph` in FG, pounds **per second** in JSBSim.
    ("fuel-flow_pph", "fuel-flow-rate-pps", 3600.0),
];

/// The JSBSim paths (relative to `/fdm/jsbsim`) the mirror reads: they have to be
/// in the CSV stream, otherwise the bridge never sees the values.
pub fn engine_source_paths(count: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(count * ENGINE_MIRROR.len());
    for index in 0..count {
        for (_, source, _) in ENGINE_MIRROR {
            out.push(format!("propulsion/engine[{index}]/{source}"));
        }
    }
    out
}

/// The FG-side nodes (`/engines/engine[i]/…`, **absolute** for JSBSim) to seed
/// with 0 so the mirror's `set` finds a leaf to write.
pub fn engine_mirror_seeds(count: usize) -> Vec<(String, f64)> {
    let mut out = Vec::with_capacity(count * ENGINE_MIRROR.len());
    for index in 0..count {
        for (target, _, _) in ENGINE_MIRROR {
            out.push((format!("/engines/engine[{index}]/{target}"), 0.0));
        }
    }
    out
}

/// Where a streamed FDM value goes on the FG side of the engine, if anywhere:
/// `propulsion/engine[0]/n2` -> `("/engines/engine[0]/n2", 1.0)`.
pub fn engine_mirror_target(path: &str) -> Option<(String, f64)> {
    let rest = path.strip_prefix("propulsion/engine[")?;
    let (index, field) = rest.split_once("]/")?;
    // A non-numeric index is a different naming, not this mirror's business.
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (target, _, scale) = ENGINE_MIRROR
        .iter()
        .find(|(_, source, _)| *source == field)?;
    Some((format!("/engines/engine[{index}]/{target}"), *scale))
}

/// `<system file="X">` -> the file JSBSim loads: next to the including model,
/// then in its `Systems/`, then in the shared ones.
fn find_system(name: &str, from: &Path, systems_dirs: &[PathBuf]) -> Option<PathBuf> {
    let file = if name.ends_with(".xml") {
        name.to_string()
    } else {
        format!("{name}.xml")
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = from.parent() {
        candidates.push(parent.join(&file));
        candidates.push(parent.join("Systems").join(&file));
    }
    candidates.extend(systems_dirs.iter().map(|d| d.join(&file)));
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_mirror_names_match_flightgears() {
        // The aircraft's own tables read `/engines/engine[0]/n1|n2`: the source
        // is the indexed JSBSim property, the target keeps FG's spelling.
        assert_eq!(
            engine_mirror_target("propulsion/engine[0]/n2"),
            Some(("/engines/engine[0]/n2".to_string(), 1.0))
        );
        assert_eq!(
            engine_mirror_target("propulsion/engine[2]/thrust-lbs"),
            Some(("/engines/engine[2]/thrust_lb".to_string(), 1.0))
        );
        // FG's `fuel-flow_pph`, JSBSim's pounds per second.
        assert_eq!(
            engine_mirror_target("propulsion/engine[0]/fuel-flow-rate-pps"),
            Some(("/engines/engine[0]/fuel-flow_pph".to_string(), 3600.0))
        );
        // Unindexed paths (the catalog's spelling) and foreign paths stay out.
        assert_eq!(engine_mirror_target("propulsion/engine/n1"), None);
        assert_eq!(engine_mirror_target("systems/canopy/position"), None);
        assert_eq!(engine_mirror_target("propulsion/engine[0]/nope"), None);
    }

    #[test]
    fn the_engine_mirror_has_a_source_and_a_seeded_target_per_engine() {
        let sources = engine_source_paths(2);
        assert_eq!(sources.len(), 2 * ENGINE_MIRROR.len());
        assert!(sources.contains(&"propulsion/engine[1]/n1".to_string()));
        let seeds = engine_mirror_seeds(2);
        assert!(seeds.contains(&("/engines/engine[1]/n2".to_string(), 0.0)));
        // Every seeded target is what a source maps to: one mechanism, no drift.
        for source in &sources {
            let (target, _) = engine_mirror_target(source).expect("source maps to a target");
            assert!(seeds.iter().any(|(path, _)| *path == target));
        }
    }

    #[test]
    fn engine_count_follows_the_propulsion_include() {
        // Same layout as `G91-R1B_HD`: `<propulsion file="Systems/…">` with one
        // turbine and four JATO rockets.
        let dir = temp_dir("engines");
        std::fs::write(
            dir.join("prova-JSBSim.xml"),
            r#"<fdm_config name="prova">
                 <propulsion file="Systems/prova-propulsion"/>
               </fdm_config>"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("Systems")).unwrap();
        std::fs::write(
            dir.join("Systems/prova-propulsion.xml"),
            r#"<propulsion>
                 <engine file="A"><thruster file="direct"/></engine>
                 <engine file="B"><thruster file="direct"/></engine>
                 <engine file="C"><thruster file="direct"/></engine>
               </propulsion>"#,
        )
        .unwrap();
        let model = dir.join("prova-JSBSim.xml");
        assert_eq!(engine_count(&model, &[]), 3);
        // An unreachable include is not a number of engines.
        std::fs::remove_file(dir.join("Systems/prova-propulsion.xml")).unwrap();
        assert_eq!(engine_count(&model, &[]), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aligns_labels_with_the_requested_paths() {
        // JSBSim labels columns with the last path element and drops the
        // properties it cannot resolve: the mapping must skip exactly those.
        let requested: Vec<String> = [
            "fcs/flap-pos-deg",
            "fcs/flap-pos-norm",
            "systems/gauges/PHI/indicator/var-deg",
            "systems/gauges/PHI/indicator/brg-lag",
            "systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // `flap-pos-norm` is missing, `var-deg` is there, `brg-lag` is not.
        let labels = ["flap-pos-deg", "var-deg", "sw-bus0-bus1-battery-pos"];
        let (mapped, dropped) = align_labels(&requested, &labels);
        assert_eq!(
            mapped,
            vec![
                "fcs/flap-pos-deg".to_string(),
                "systems/gauges/PHI/indicator/var-deg".to_string(),
                "systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos".to_string(),
            ]
        );
        assert_eq!(
            dropped,
            vec![
                "fcs/flap-pos-norm".to_string(),
                "systems/gauges/PHI/indicator/brg-lag".to_string(),
            ]
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fgfdm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn declared_properties_follow_the_system_includes() {
        // A JSBSim model owns its subtree: what it declares has to reach the
        // property tree, includes included (`<system file="...">`).
        let dir = temp_dir("declared");
        let systems = dir.join("Systems");
        std::fs::create_dir_all(&systems).unwrap();
        std::fs::write(
            dir.join("AC-JSBSim.xml"),
            r#"<fdm_config name="AC">
                 <property value="0.25">fcs/elevator-cmd-norm</property>
                 <property>fcs/aileron-left-rad</property>
                 <system file="AC-gear"/>
                 <system file="nowhere"/>
               </fdm_config>"#,
        )
        .unwrap();
        std::fs::write(
            systems.join("AC-gear.xml"),
            r#"<system name="Gear">
                 <property value="1.0">gear/gear-down</property>
                 <property value="true">gear/locked</property>
                 <property name="gear/last"><value>3.5</value></property>
               </system>"#,
        )
        .unwrap();
        let declared =
            declared_properties(&dir.join("AC-JSBSim.xml"), std::slice::from_ref(&systems));
        let get = |path: &str| declared.iter().find(|(p, _)| p == path).map(|(_, v)| *v);
        // The FDM subtree, both declaration forms and the bare name (zero).
        assert_eq!(get("/fdm/jsbsim/fcs/elevator-cmd-norm"), Some(0.25));
        assert_eq!(get("/fdm/jsbsim/fcs/aileron-left-rad"), Some(0.0));
        // The include is read, `<value>` children and booleans as well.
        assert_eq!(get("/fdm/jsbsim/gear/gear-down"), Some(1.0));
        assert_eq!(get("/fdm/jsbsim/gear/locked"), Some(1.0));
        assert_eq!(get("/fdm/jsbsim/gear/last"), Some(3.5));
        assert_eq!(declared.len(), 5);
        // Sorted, so the log and the tests do not depend on file order.
        assert!(declared.windows(2).all(|w| w[0].0 < w[1].0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_jsbsim_model_is_the_aircraft_file_or_its_convention() {
        let dir = temp_dir("modelxml");
        // `<name>.xml` next to `<name>-JSBSim.xml`: the convention wins.
        let aircraft = dir.join("AC.xml");
        std::fs::write(&aircraft, "<PropertyList></PropertyList>").unwrap();
        assert_eq!(model_xml_for(&aircraft, &dir), None);
        let jsb = dir.join("AC-JSBSim.xml");
        std::fs::write(&jsb, "<fdm_config/>").unwrap();
        assert_eq!(model_xml_for(&aircraft, &dir), Some(jsb.clone()));
        // A file that already is a JSBSim config is used as is.
        assert_eq!(model_xml_for(&jsb, &dir), Some(jsb));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_aero_of_the_set_file_names_the_fdm_of_each_variant() {
        let dir = temp_dir("aero");
        // The MD-11 case: four variants in one folder, each with its own FDM.
        let set = |aero: &str| {
            format!(
                "<PropertyList include=\"common.xml\"><sim><aero>{aero}</aero>\n<flight-model>jsb</flight-model></sim></PropertyList>"
            )
        };
        std::fs::write(dir.join("J-1-set.xml"), set("J-1")).unwrap();
        std::fs::write(dir.join("J-2-set.xml"), set("J-2")).unwrap();
        std::fs::create_dir_all(dir.join("Models")).unwrap();
        let model = dir.join("Models/J-1.xml");
        std::fs::write(&model, "<PropertyList></PropertyList>").unwrap();
        let fdm1 = dir.join("J-1.xml");
        let fdm2 = dir.join("J-2.xml");
        std::fs::write(&fdm1, "<fdm_config/>").unwrap();
        std::fs::write(&fdm2, "<fdm_config/>").unwrap();
        assert_eq!(model_xml_for(&model, &dir), Some(fdm1));
        // The same folder, the other variant: `/sim/aero` decides.
        let model2 = dir.join("Models/J-2.xml");
        std::fs::write(&model2, "<PropertyList></PropertyList>").unwrap();
        assert_eq!(model_xml_for(&model2, &dir), Some(fdm2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_file_has_position_orientation_and_velocity() {
        let parked = init_xml(&Initial::parked(47.2588, 11.3310, 584.5, 80.0));
        assert!(parked.contains("<position frame=\"ECEF\">"));
        // ECEF cartesiano: niente <latitude>, che JSBSim interpreta come
        // geocentrica (0.19° di scarto, vedi C73).
        assert!(!parked.contains("<latitude"), "niente lat/lon nell'IC");
        let [x, _, _] = fg_scene::geo::geod_to_ecef(47.2588, 11.3310, 584.5);
        assert!(
            parked.contains(&format!("<x unit=\"FT\">{:.4}</x>", x / 0.3048)),
            "x ECEF in piedi: {parked}"
        );
        assert!(!parked.contains("<velocity"), "da fermo: nessuna velocità");

        let airborne = Initial {
            speed_kt: Some(120.0),
            ..Initial::parked(47.0, 11.0, 1500.0, 260.0)
        };
        assert!(init_xml(&airborne).contains("<x>120.000</x>"));
    }

    #[test]
    fn io_elements_go_inside_the_fdm_config() {
        let cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: PathBuf::from("/fgdata"),
            aircraft_dir: PathBuf::from("/ac"),
            aircraft_name: "G91-R1B".into(),
            model_xml: PathBuf::from("/ac/G91-R1B-JSBSim.xml"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            fdm_port: 5510,
            ctrl_port: 5511,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: vec!["fcs/flap-pos-deg".to_string()],
            streams: Vec::new(),
        };
        let xml = with_inputs_and_outputs("<fdm_config>\n</fdm_config>\n", &cfg);
        assert!(xml.contains(r#"<input type="SOCKET" port="5511"/>"#));
        assert!(xml.contains(r#"type="FLIGHTGEAR" port="5510" protocol="udp" rate="128""#));
        // CSV property stream: one datagram per step with every animated property.
        assert!(xml.contains(r#"type="SOCKET" port="5513" protocol="UDP" rate="128""#));
        assert!(xml.contains("<property>fcs/flap-pos-deg</property>"));
        assert!(xml.trim_end().ends_with("</fdm_config>"));
    }

    #[test]
    fn reads_the_missing_property_from_the_log() {
        let dir = temp_dir("missing");
        let log = dir.join("jsbsim.log");
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for /controls/gear/brake-left\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/controls/gear/brake-left")
        );
        std::fs::write(
            &log,
            "The message was: FGPropertyValue::GetValue() The property /sim/fdm-initialized does not exist.\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/sim/fdm-initialized")
        );
        // A root property (no slash): FG's `<sim-time-sec>` alias, which the
        // MD-11 still reads.
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for sim-time-sec\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("sim-time-sec")
        );
        // A relative name from an aircraft's `Systems/*.xml`: the model means
        // `/systems/…`, and seeding it without the leading slash was ignored.
        std::fs::write(
            &log,
            "FGPropertyManager::GetNode() No node found for systems/gauges/PHI/program/route-from-text\n",
        )
        .unwrap();
        assert_eq!(
            missing_properties(&log).pop().as_deref(),
            Some("/systems/gauges/PHI/program/route-from-text")
        );
        std::fs::write(&log, "everything fine\n").unwrap();
        assert!(missing_properties(&log).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_layout_uses_symlinks_and_keeps_the_model_copy() {
        let dir = temp_dir("root");
        let aircraft = dir.join("aircraft-src");
        let fgdata = dir.join("fgdata");
        std::fs::create_dir_all(aircraft.join("Systems")).unwrap();
        std::fs::create_dir_all(fgdata.join("Aircraft/Generic/JSBSim/Engines")).unwrap();
        std::fs::create_dir_all(fgdata.join("Aircraft/Generic/JSBSim/Systems")).unwrap();
        std::fs::create_dir_all(fgdata.join("Engines")).unwrap();
        std::fs::write(
            aircraft.join("G91-R1B-JSBSim.xml"),
            "<fdm_config></fdm_config>",
        )
        .unwrap();
        std::fs::write(aircraft.join("Systems/my-system.xml"), "<x/>").unwrap();
        std::fs::write(
            fgdata.join("Aircraft/Generic/JSBSim/Engines/shared-engine.xml"),
            "<x/>",
        )
        .unwrap();

        let cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: fgdata.clone(),
            aircraft_dir: aircraft.clone(),
            aircraft_name: "TESTJSB".into(),
            model_xml: aircraft.join("G91-R1B-JSBSim.xml"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            fdm_port: 6610,
            ctrl_port: 6611,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: vec!["fcs/flap-pos-deg".to_string()],
            streams: Vec::new(),
        };
        let root = prepare_root(&cfg).expect("root JSBSim");
        let model = root.join("aircraft/TESTJSB/TESTJSB.xml");
        let text = std::fs::read_to_string(&model).unwrap();
        assert!(text.contains("<input type=\"SOCKET\""));
        assert!(root.join("aircraft/TESTJSB/Systems/my-system.xml").exists());
        assert!(root.join("engine/shared-engine.xml").exists());
        assert!(root.join("systems/my-system.xml").exists());
        assert!(root.join("init.xml").is_file());
        // The source folder is untouched (the model XML is a copy).
        assert_eq!(
            std::fs::read_to_string(aircraft.join("G91-R1B-JSBSim.xml")).unwrap(),
            "<fdm_config></fdm_config>"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two copies of the same FDM XML (same name, size and mtime) must not
    /// share the "cannot run on its own" note: the `-backup` copy was the one
    /// that was tried, the current one has never been.
    #[test]
    fn the_unrunnable_note_is_per_model_path() {
        let dir = temp_dir("unrunnable");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let write_copy = |sub: &str| {
            let path = dir.join(sub).join("G91-R1B-JSBSim.xml");
            std::fs::write(&path, "<fdm_config></fdm_config>").unwrap();
            path
        };
        let mut cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: dir.clone(),
            aircraft_dir: dir.join("a"),
            aircraft_name: "G91-R1B".into(),
            model_xml: write_copy("a"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            fdm_port: 6610,
            ctrl_port: 6611,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: Vec::new(),
            streams: Vec::new(),
        };
        save_unrunnable(&cfg, "properties only FlightGear creates");
        assert!(read_unrunnable(&cfg).is_some());
        // Same bytes and the same stamp, different folder: never tried.
        cfg.model_xml = write_copy("b");
        assert_eq!(read_unrunnable(&cfg), None);
        let _ = std::fs::remove_file(unrunnable_path(&cfg));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The aircraft's `<output>` blocks are logging lists with FG-only
    /// properties (the G91's PHI instruments) and JSBSim aborts on them while
    /// loading the model: they must go, while `<input>`/`<property>` and the
    /// text inside comments stay.
    #[test]
    fn the_aircraft_output_blocks_are_dropped_from_the_copy() {
        let xml = r#"<fdm_config>
  <!-- <output type="TEXT">inside a comment</output> -->
  <input type="SOCKET" port="5511"/>
  <output type="TEXT">
        <property>systems/gauges/PHI/program/route-from-text</property>
  </output>
  <output type="CSV" file="x.csv"/>
</fdm_config>
"#;
        let (out, dropped) = without_outputs(xml);
        assert_eq!(dropped, 2, "{out}");
        // Only the one inside the comment survives.
        assert_eq!(out.matches("<output").count(), 1, "{out}");
        assert!(!out.contains("route-from-text"));
        assert!(!out.contains("x.csv"));
        assert!(out.contains("<input type=\"SOCKET\" port=\"5511\"/>"));
        assert!(out.contains("inside a comment"));
        assert!(out.trim_end().ends_with("</fdm_config>"));
    }
}
