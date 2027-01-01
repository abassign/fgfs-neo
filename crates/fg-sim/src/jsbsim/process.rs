//! # Mechanism: spawning and owning the JSBSim process
//!
//! Handshake order matters, and each step is there for a measured reason: bind
//! the state socket **before** spawning (JSBSim sends immediately), take the
//! first free control port (a killed run leaves TIME-WAIT and JSBSim sets no
//! `SO_REUSEADDR`), reap stale children of this aircraft, refuse to start on
//! ports that are still taken, then wait for the control socket.
//!
//! Contract: [`Jsbsim`] owns the child and kills it in `Drop`; a failed start
//! returns an error whose message carries `log: <path>` — the seed discovery
//! reads that path (see [`super::compat::learn`]).
//!
//! Quarantine: JS-01 (the learning loop is *called* here, implemented there) and
//! JS-06 ([`super::os`]).

use std::io::BufReader;
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};

use super::config::Config;
use super::os::{
    cache_root, die_with_parent, kill_stale_jsbsim, library_path, port_in_use, read_line_within,
    sanitize,
};
use super::root::prepare_root;
use super::stream::StreamSocket;

/// A running JSBSim: the process, its UDP stream and the control socket.
pub struct Jsbsim {
    pub(super) child: Child,
    pub(super) udp: UdpSocket,
    /// Writer half of the control socket.
    pub(super) ctrl: TcpStream,
    /// Reader half, **persistent**: creating a `BufReader` per call threw away
    /// whatever the 8 KiB buffer had already read (lost replies -> permanent
    /// desynchronisation). Non-blocking: replies are polled, not waited for.
    pub(super) ctrl_in: BufReader<TcpStream>,
    pub(super) ctrl_rx: Receiver<(String, f64)>,
    pub(super) ctrl_tx: Sender<(String, f64)>,
    /// UDP sockets of the CSV property streams, one per rate class.
    pub(super) streams: Vec<StreamSocket>,
    pub(super) root: PathBuf,
}

impl Jsbsim {
    /// Start the FDM. The FG-side properties the model needs are learned by
    /// [`super::compat::learn`] (JS-01): this is the thin, non-quarantined face.
    pub fn start(cfg: &Config, timeout: Duration) -> anyhow::Result<Self> {
        super::compat::learn::start_with_learning(cfg, timeout)
    }

    /// Prepare the JSBSim root, start the FDM and wait until it produces state.
    pub(super) fn try_start(cfg: &Config, timeout: Duration) -> anyhow::Result<Self> {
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
            // Suspend after RunIC(): the aircraft's systems have placed the
            // gear, and `ground_start` can set the CG on its wheels before the
            // first integrated step runs (C248).
            .arg("--suspend")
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
        // JS-10: keep the CPU's IEEE traps masked, as in FlightGear's embedded
        // JSBSim (the stand-alone binary enables FE_DIVBYZERO|FE_INVALID).
        if let Some(shim) = super::compat::nofpe::preload(&cache_root()) {
            let mut preload = shim.display().to_string();
            if let Some(existing) = std::env::var_os("LD_PRELOAD")
                && !existing.is_empty()
            {
                preload.push(':');
                preload.push_str(&existing.to_string_lossy());
            }
            command.env("LD_PRELOAD", preload);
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
        let mut fdm = Self {
            child,
            udp,
            ctrl,
            ctrl_in,
            ctrl_rx,
            ctrl_tx,
            streams,
            root,
        };
        // The FDM starts suspended (see `--suspend`): park a ground start on
        // its wheels, then release the pause for every start (also airborne).
        if cfg.initial.speed_kt.is_none() {
            fdm.park_on_wheels()?;
        }
        fdm.set("simulation/pause", 0.0)?;
        Ok(fdm)
    }

    /// Park a ground start on the wheels: at this point `RunIC()` has run the
    /// aircraft's own systems once, so `gear/unit[i]/z-position` holds the real
    /// (possibly animated) gear geometry. The visual model's bounds are not the
    /// FDM gear geometry (G91: 5.41 ft vs 4.85 ft below the CG): starting at the
    /// visual height drops the aircraft onto its nose gear and, with the CG near
    /// the mains, can tip it onto the tail skid. Place the CG at the lowest
    /// wheel's uncompressed height instead; the CG and the aircraft data are
    /// untouched (the C99 model edit was undone).
    fn park_on_wheels(&mut self) -> anyhow::Result<()> {
        let Some(cg_z) = self.get("inertia/cg-z-in")? else {
            return Ok(());
        };
        let mut lowest = f64::INFINITY;
        for i in 0..=16u32 {
            let property = format!("gear/unit[{i}]/z-position");
            let Some(z) = self.get(&property)? else {
                break;
            };
            let below_ft = (cg_z - z) / 12.0;
            if below_ft.is_finite() && below_ft > 0.1 {
                lowest = lowest.min(below_ft);
            }
        }
        if lowest.is_finite() {
            let rest_ft = lowest - 0.05;
            self.set("position/h-agl-ft", rest_ft)?;
            log::info!(
                "FDM: partenza a terra su ruote: CG a {rest_ft:.2} ft AGL (ruota più bassa a {lowest:.2} ft dal CG)"
            );
        }
        Ok(())
    }

    /// Handle used to queue control inputs (safe to send from any thread).
    pub fn controls(&self) -> Sender<(String, f64)> {
        self.ctrl_tx.clone()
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
