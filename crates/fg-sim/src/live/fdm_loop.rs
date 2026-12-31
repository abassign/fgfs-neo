//! # Mechanism: what to do with a link, once per pass
//!
//! The policy that used to live in the viewer's window loop (C100-C155), now
//! written against [`SimLink`] so every transport gets the same treat:
//!
//! * **batching** — a `get` costs one JSBSim tick, so the properties are asked
//!   for in one write and read back as they come (C100: 48 properties used to
//!   cost 0.4 s per cycle);
//! * **priority** — what a click touched is asked for first, so a control is
//!   drawn at its own output within a frame or two;
//! * **sample and hold** (C108) — a property we wrote is held until the stream
//!   confirms it, otherwise the pre-set value puts the knob back and the drag
//!   flickers;
//! * **rate measurement** (C107) — the split of the properties into rate classes
//!   is learned from the derivative of the stream and cached per aircraft;
//! * **the newest state only** — a backlog of `FGNetFDM` packets is drained and
//!   the last one wins, because replaying it would move the aircraft backwards.
//!
//! FG reference: none of this is FG (it is the price of a separate FDM); the
//! numbers behind each rule are in `docs/interaction.md` §"Reaction time".
//!
//! Verified by: `tests` below (fake link) and the run logs
//! (`FDM: N values (M stream samples/s, …)`).

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use fg_scene::props::{PropMap, PropValue};

use super::port::{Caps, Command, Payload, SimLink};
use crate::{Snapshot, rates};

/// What the loop needs to know, independent of the transport.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Physics refresh rate in Hz: the batch period and the loop's own pace.
    pub rate_hz: u32,
    /// The properties to keep fresh in the background (no stream case).
    pub watch: Vec<String>,
    /// Where to cache the measured rate classes (C107), when there is a stream
    /// to measure.
    pub classes_path: Option<PathBuf>,
}

/// One step's outcome.
pub enum Step {
    /// Hand this snapshot to the viewer.
    Send(Snapshot),
    /// Nothing to publish this pass.
    Idle,
    /// The link ended (or the viewer did): stop the thread.
    Stop,
}

/// The loop's state between passes.
pub struct Loop {
    period: Duration,
    watch: Vec<String>,
    classes_path: Option<PathBuf>,
    streaming: bool,
    pipelined: bool,
    next_batch: Instant,
    /// Values for `/fdm/jsbsim/**`, accumulated when the link sends deltas.
    props: PropMap,
    /// Reads asked for by a cockpit click: they go first in the next batch.
    priority: Vec<String>,
    clicked: std::collections::HashSet<String>,
    /// Sample and hold (C108): our value and when we wrote it.
    hold: std::collections::HashMap<String, (f64, Instant)>,
    outstanding: usize,
    batches: u32,
    samples: u32,
    held_skips: u32,
    packets: u32,
    batches_at: Instant,
    packets_at: Instant,
    warned: bool,
    measuring: bool,
    rates: rates::RateTable,
    measured_at: Instant,
    rate_dt: Instant,
    /// FG's controls→FCS copy (`JSBSim::copyFromControls`): the aircraft's
    /// systems write `controls/…`, the engine reads `fcs/…-cmd-norm`.
    glue: crate::jsbsim::glue::Glue,
}

impl Loop {
    pub fn new(options: &Options, caps: Caps) -> Self {
        let rate_hz = options.rate_hz.max(1);
        let streaming = caps.streaming;
        Self {
            period: Duration::from_secs_f64(1.0 / f64::from(rate_hz)),
            watch: options.watch.clone(),
            classes_path: options.classes_path.clone(),
            streaming,
            pipelined: caps.pipelined,
            next_batch: Instant::now(),
            props: PropMap::new(),
            priority: Vec::new(),
            clicked: std::collections::HashSet::new(),
            hold: std::collections::HashMap::new(),
            outstanding: 0,
            batches: 0,
            samples: 0,
            held_skips: 0,
            packets: 0,
            batches_at: Instant::now(),
            packets_at: Instant::now(),
            warned: false,
            // Rate measurement (C107): with a single stream every animated
            // property is sampled at the full rate, so this is where the split
            // is learned. Once a split is cached the FDM sends the classes
            // itself.
            measuring: streaming && options.classes_path.is_some(),
            rates: rates::RateTable::new(1.0 / 128.0),
            measured_at: Instant::now(),
            rate_dt: Instant::now(),
            glue: crate::jsbsim::glue::Glue::default(),
        }
    }

    /// One pass: commands, reads, values. `None`-ish returns are [`Step`].
    pub fn step(&mut self, link: &mut dyn SimLink, commands: &Receiver<Command>) -> Step {
        // Cockpit clicks: what a `<pick>` wrote goes to the physics here; the
        // read-backs ask for the value the control is drawn at.
        while let Ok(request) = commands.try_recv() {
            match request {
                Command::Set(path, value) => {
                    match link.apply(Command::Set(path.clone(), value)) {
                        Ok(()) => log::info!("FDM set {path} = {value} (cockpit click)"),
                        Err(e) => log::warn!("FDM set {path}: {e}"),
                    }
                    if !self.priority.contains(&path) {
                        self.priority.push(path.clone());
                    }
                    // Optimistic value in the snapshot: the overlay must not put
                    // the pre-drag value back while the loop settles.
                    self.props
                        .insert(native_path(&path), PropValue::Number(value));
                    self.hold.insert(path, (value, Instant::now()));
                }
                Command::Read(paths) => {
                    for path in paths {
                        self.clicked.insert(path.clone());
                        if !self.priority.contains(&path) {
                            self.priority.push(path);
                        }
                    }
                }
                // The aircraft's own procedures (`setprop("/fdm/jsbsim/…")` in
                // its Nasal): straight to the physics, no click bookkeeping.
                // One pass of a start-up sequence can be dozens of values, so the
                // log is an aggregate at debug and the diagnostic line is the
                // app's `Nasal → FDM: N commands`.
                Command::Script(values) => {
                    let mut sent = 0usize;
                    for (path, value) in values {
                        match link.apply(Command::Set(path.clone(), value)) {
                            Ok(()) => sent += 1,
                            Err(e) => log::warn!("FDM: script command {path}: {e}"),
                        }
                    }
                    if sent > 0 {
                        log::debug!("FDM: {sent} script command(s) forwarded");
                    }
                }
            }
        }

        // The batch goes out before the pump, so its answers can arrive in the
        // same pass. Read-backs always ride the control socket; the background
        // set only exists without a stream (otherwise it would be wasted
        // traffic).
        let now = Instant::now();
        if self.pipelined
            && now >= self.next_batch
            && self.outstanding < 4 * self.watch.len().max(1)
        {
            self.next_batch = (self.next_batch + self.period).max(now + self.period / 2);
            let mut paths: Vec<String> = Vec::with_capacity(self.priority.len() + self.watch.len());
            for path in self.priority.drain(..) {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            if !self.streaming {
                for path in &self.watch {
                    if !paths.contains(path) {
                        paths.push(path.clone());
                    }
                }
            }
            if !paths.is_empty() && link.watch(&paths).is_ok() {
                self.outstanding = paths.len();
                self.batches += 1;
            }
        }

        let pump = match link.pump(link.idle_budget()) {
            Ok(pump) => pump,
            Err(_) => {
                // The adapter has already said why in its own words.
                return Step::Stop;
            }
        };
        self.samples += pump.datagrams as u32;

        // Replies to the read-backs. Only a `get` answer is one of ours: a
        // `set` acknowledgement must not release the batch throttle.
        for (path, value) in &pump.answers {
            self.outstanding = self.outstanding.saturating_sub(1);
            if self.clicked.remove(path) {
                log::info!("FDM: {path} = {value} (click read-back)");
            }
            // Answers are already in the tree's namespace: the adapter composes
            // them (JSBSim root or its `/fdm/jsbsim` subtree).
            self.props.insert(path.clone(), PropValue::Number(*value));
        }

        // Streamed values: measured, held, then published.
        let dt = self.rate_dt.elapsed().as_secs_f64();
        self.rate_dt = Instant::now();
        let payload = pump.payload;
        let mut accepted: Vec<(String, PropValue)> = Vec::with_capacity(pump.updates.len());
        for (path, value) in pump.updates {
            let number = value.as_number().unwrap_or(0.0);
            if self.measuring {
                self.rates.update(relative(&path), number, dt);
            }
            if let Some((expected, since)) = self.hold.get(relative(&path)) {
                let close = (number - expected).abs() <= 1e-6 * expected.abs().max(1.0);
                if !close && since.elapsed() < Duration::from_millis(200) {
                    // Feedback has not caught up: keep what we wrote.
                    self.held_skips += 1;
                    log::trace!(
                        "FDM: hold {path} = {number} (ours {expected}, {:.0} ms)",
                        since.elapsed().as_secs_f64() * 1000.0
                    );
                    continue;
                }
                log::debug!(
                    "FDM: {path} confirmed = {number} after {:.0} ms",
                    since.elapsed().as_secs_f64() * 1000.0
                );
                self.hold.remove(relative(&path));
            }
            accepted.push((path, value));
        }
        match payload {
            Payload::Delta => {
                for (path, value) in accepted {
                    self.props.insert(path, value);
                }
            }
            // A complete set: a property that disappeared must disappear here
            // too, or a removed FG node would linger in the tree for ever.
            Payload::Complete => self.props = accepted.into_iter().collect(),
        }
        // FG's glue: what the aircraft's own systems wrote into `controls/…`
        // becomes the FCS input JSBSim reads (one tree in FG, two here). Sent
        // only when it changes, and before the state packet is published so a
        // control moved by a script reaches the physics within the same pass.
        for (target, value) in self.glue.apply(&self.props) {
            match link.apply(Command::Set(target.clone(), value)) {
                Ok(()) => log::debug!("FDM: glue {target} = {value:.3}"),
                Err(e) => log::warn!("FDM: glue {target}: {e}"),
            }
        }
        if let Some(state) = pump.state {
            // FG publishes its own state into the tree after every step
            // (`FGInterface`); with a stand-alone FDM only the state packet
            // carries it, so the group is written here — `/orientation/*` is what
            // the aircraft's scripts read (C161).
            for (path, value) in state.fg_props() {
                self.props.insert(path, PropValue::Number(value));
            }
            self.packets += pump.states.max(1) as u32;
            if self.packets_at.elapsed() >= Duration::from_secs(1) {
                log::debug!("FDM: {} packets/s", self.packets);
                self.packets = 0;
                self.packets_at = Instant::now();
            }
            self.warned = false;
            self.report();
            return Step::Send(Snapshot {
                state,
                props: self.props.clone(),
            });
        }
        if !link.is_alive() && !self.warned {
            if let Some(note) = link.death_note() {
                log::warn!("{note}");
            }
            return Step::Stop;
        }
        // Nothing state-like arrived in this pass: yield instead of spinning.
        std::thread::sleep(Duration::from_millis(1));
        Step::Idle
    }

    /// Learn and cache the rate-class split after a few seconds of samples.
    fn report(&mut self) {
        if self.measuring && self.measured_at.elapsed() >= Duration::from_secs(6) {
            self.measured_at = Instant::now();
            let classes = self.rates.classes_with(&self.watch);
            let Some(path) = self.classes_path.clone() else {
                return;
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
                        .map(|(i, paths)| format!("{}@{}({})", paths.len(), rates::LEVELS_HZ[i], i))
                        .collect();
                    log::info!(
                        "FDM: measured rate levels ({} properties): {} -> {} (used from the next start)",
                        self.rates.len(),
                        non_empty.join(" "),
                        path.display()
                    );
                }
                Err(e) => log::warn!("FDM: cannot cache the rate classes ({e})"),
            }
            for (path, relative, changed) in self.rates.top(8) {
                log::info!(
                    "FDM: rate {path}: {relative:.2}/s of its magnitude, changed {:.1}% of samples",
                    changed * 100.0
                );
            }
        }
        if self.batches_at.elapsed() >= Duration::from_secs(5) {
            let seconds = self.batches_at.elapsed().as_secs_f64();
            log::debug!(
                "FDM: {} values ({} stream samples/s, {:.0} batches/s, {} held)",
                self.props.len(),
                (f64::from(self.samples) / seconds).round(),
                f64::from(self.batches) / seconds,
                self.held_skips
            );
            self.batches = 0;
            self.samples = 0;
            self.held_skips = 0;
            self.batches_at = Instant::now();
        }
    }

    /// Startup log: what the link says about itself plus the stream detail.
    pub fn announce(&self, link: &dyn SimLink) {
        log::info!("live: {}", link.note());
        if self.streaming {
            let streams = link.stream_detail();
            let detail: Vec<String> = streams
                .iter()
                .map(|(port, n)| format!("{n} props on {port}"))
                .collect();
            log::info!(
                "FDM: {} CSV stream(s), fastest {} Hz: {}",
                streams.len(),
                self.rate_hz(),
                detail.join(", ")
            );
        }
    }

    fn rate_hz(&self) -> u32 {
        (1.0 / self.period.as_secs_f64()).round() as u32
    }
}

/// The FDM's own subtree, as the property tree spells it.
pub const FDM_PREFIX: &str = "/fdm/jsbsim/";

/// A JSBSim-native path -> the property tree path.
pub fn native_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{FDM_PREFIX}{path}")
    }
}

/// The reverse, for the tables that are kept in JSBSim's own spelling.
pub fn relative(path: &str) -> &str {
    path.strip_prefix(FDM_PREFIX).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::fake::FakeLink;
    use crate::live::port::Pump;

    fn channel_commands() -> (std::sync::mpsc::Sender<Command>, Receiver<Command>) {
        std::sync::mpsc::channel()
    }

    #[test]
    fn native_paths_are_composed_once() {
        assert_eq!(
            native_path("fcs/flap-pos-deg"),
            "/fdm/jsbsim/fcs/flap-pos-deg"
        );
        assert_eq!(
            native_path("/engines/engine[0]/n1"),
            "/engines/engine[0]/n1"
        );
        assert_eq!(relative("/fdm/jsbsim/fcs/flap-pos-deg"), "fcs/flap-pos-deg");
        assert_eq!(relative("/engines/engine[0]/n1"), "/engines/engine[0]/n1");
    }

    #[test]
    fn a_delta_link_accumulates_and_a_complete_link_replaces() {
        let (_tx, rx) = channel_commands();
        let mut link = FakeLink::new(Caps::NONE);
        link.push(Pump {
            state: Some(crate::SimState {
                lat_deg: 0.0,
                lon_deg: 0.0,
                alt_m: 0.0,
                agl_m: 0.0,
                heading_deg: 0.0,
                pitch_deg: 0.0,
                roll_deg: 0.0,
                gear_norm: 0.0,
                flap_norm: 0.0,
                vcas_kt: 0.0,
                climb_rate_fps: 0.0,
            }),
            updates: vec![("/a".into(), PropValue::Number(1.0))],
            answers: Vec::new(),
            payload: Payload::Delta,
            ..Pump::idle()
        });
        link.push(Pump {
            state: Some(crate::SimState {
                lat_deg: 0.0,
                lon_deg: 0.0,
                alt_m: 0.0,
                agl_m: 0.0,
                heading_deg: 0.0,
                pitch_deg: 0.0,
                roll_deg: 0.0,
                gear_norm: 0.0,
                flap_norm: 0.0,
                vcas_kt: 0.0,
                climb_rate_fps: 0.0,
            }),
            updates: vec![("/b".into(), PropValue::Number(2.0))],
            answers: Vec::new(),
            payload: Payload::Delta,
            ..Pump::idle()
        });
        let mut state = Loop::new(&Options::default(), Caps::NONE);
        let Step::Send(first) = state.step(&mut link, &rx) else {
            panic!("primo passo senza snapshot");
        };
        // Dallo stato il loop pubblica anche il gruppo di FG (`/orientation/*`,
        // `/position/*`, `/velocities/*`, C161): qui conta il delta.
        assert_eq!(first.props.get("/a"), Some(&PropValue::Number(1.0)));
        assert_eq!(
            first.props.get("/orientation/heading-deg"),
            Some(&PropValue::Number(0.0)),
            "lo stato è pubblicato con i nomi di FG"
        );
        let Step::Send(second) = state.step(&mut link, &rx) else {
            panic!("secondo passo senza snapshot");
        };
        assert_eq!(second.props.get("/a"), Some(&PropValue::Number(1.0)));
        assert_eq!(
            second.props.get("/b"),
            Some(&PropValue::Number(2.0)),
            "il delta si accumula"
        );

        // A complete payload replaces the accumulator: a removed property must
        // not linger.
        let mut full = FakeLink::new(Caps::NONE);
        let make = |props: Vec<(String, PropValue)>| Pump {
            state: Some(crate::SimState {
                lat_deg: 0.0,
                lon_deg: 0.0,
                alt_m: 0.0,
                agl_m: 0.0,
                heading_deg: 0.0,
                pitch_deg: 0.0,
                roll_deg: 0.0,
                gear_norm: 0.0,
                flap_norm: 0.0,
                vcas_kt: 0.0,
                climb_rate_fps: 0.0,
            }),
            updates: props,
            answers: Vec::new(),
            payload: Payload::Complete,
            ..Pump::idle()
        };
        full.push(make(vec![
            ("/a".into(), PropValue::Number(1.0)),
            ("/b".into(), PropValue::Number(2.0)),
        ]));
        full.push(make(vec![("/a".into(), PropValue::Number(1.0))]));
        let mut state = Loop::new(&Options::default(), Caps::NONE);
        let Step::Send(_) = state.step(&mut full, &rx) else {
            panic!("primo passo completo");
        };
        let Step::Send(second) = state.step(&mut full, &rx) else {
            panic!("secondo passo completo");
        };
        assert!(
            !second.props.contains_key("/b"),
            "/b e' sparita con il completo"
        );
        assert_eq!(second.props.get("/a"), Some(&PropValue::Number(1.0)));
    }

    #[test]
    fn script_commands_reach_the_link_without_click_bookkeeping() {
        // A start-up sequence writes many properties per frame; none of them is
        // drawn at the path we write, so nothing is held and no optimistic value
        // is published (the FDM sends the outcome back).
        let (tx, rx) = channel_commands();
        tx.send(Command::Script(vec![
            ("propulsion/engine[0]/set-running".into(), 1.0),
            ("systems/electric/battery-switch".into(), 1.0),
        ]))
        .unwrap();
        let mut link = FakeLink::new(Caps {
            streaming: true,
            pipelined: true,
        });
        let mut state = Loop::new(
            &Options::default(),
            Caps {
                streaming: true,
                pipelined: true,
            },
        );
        let Step::Idle = state.step(&mut link, &rx) else {
            panic!("nessuno stato: deve restare in attesa");
        };
        assert_eq!(
            link.written(),
            &[
                ("propulsion/engine[0]/set-running".to_string(), 1.0),
                ("systems/electric/battery-switch".to_string(), 1.0),
            ]
        );
        assert!(
            state.props.is_empty(),
            "i comandi degli script non pubblicano valori nel nostro albero"
        );
    }

    #[test]
    fn a_written_value_is_held_until_the_stream_confirms_it() {
        // The click writes 1.0, the stream still carries 0.0: the drawn value
        // must stay ours, without publishing the old one (C108).
        let (tx, rx) = channel_commands();
        tx.send(Command::Set("fcs/flap-pos-norm".into(), 1.0))
            .unwrap();
        let mut link = FakeLink::new(Caps {
            streaming: true,
            pipelined: true,
        });
        let state = || crate::SimState {
            lat_deg: 0.0,
            lon_deg: 0.0,
            alt_m: 0.0,
            agl_m: 0.0,
            heading_deg: 0.0,
            pitch_deg: 0.0,
            roll_deg: 0.0,
            gear_norm: 0.0,
            flap_norm: 0.0,
            vcas_kt: 0.0,
            climb_rate_fps: 0.0,
        };
        link.push(Pump {
            state: Some(state()),
            updates: vec![(
                "/fdm/jsbsim/fcs/flap-pos-norm".into(),
                PropValue::Number(0.0),
            )],
            answers: Vec::new(),
            payload: Payload::Delta,
            datagrams: 1,
            ..Pump::idle()
        });
        let mut loop_state = Loop::new(
            &Options::default(),
            Caps {
                streaming: true,
                pipelined: true,
            },
        );
        let Step::Send(snapshot) = loop_state.step(&mut link, &rx) else {
            panic!("nessuno snapshot");
        };
        match snapshot.props.get("/fdm/jsbsim/fcs/flap-pos-norm") {
            Some(PropValue::Number(v)) => assert_eq!(*v, 1.0, "il valore scritto vince"),
            other => panic!("valore inatteso: {other:?}"),
        }
        assert_eq!(link.written(), vec![("fcs/flap-pos-norm".to_string(), 1.0)]);
    }
}
