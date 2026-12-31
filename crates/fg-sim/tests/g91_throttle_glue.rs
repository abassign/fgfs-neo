//! Diagnostic: does the G91's own autopilot reach the throttle the engine reads?
//!
//! FlightGear's `copyFromControls` (`src/FDM/JSBSim/JSBSim.cxx`) copies the
//! aircraft's control positions into JSBSim's FCS inputs on every step. In FG
//! both live in **one** tree, so `Systems/G91-autopilot.xml`'s
//! `<switch><output>/controls/engines/engine/throttle</output>` writes the node
//! FG's glue reads. With a child process that node has to be created by us
//! (JS-09) and the copy is [`fg_sim::jsbsim::glue`].
//!
//! This test is the measurement behind C169, kept because the chain crosses
//! three processes-worth of machinery and a unit test on the table alone cannot
//! see it: it runs the **real** JSBSim binary with the aircraft's real model,
//! sets `systems/autopilot/speed-throttle-imposed` the way
//! `pilot_assistant.nas` does, and looks at what arrives in the stream.
//!
//! It is `#[ignore]`d because it starts a real process (14 s) and is not needed
//! for the unit gate; run it with
//! `cargo test -p fg-sim --test g91_throttle_glue -- --ignored --nocapture`.
//! It returns early when the FG install or the aircraft is not on this machine
//! (a clean checkout), like the other FDM gates.

use std::time::{Duration, Instant};

use fg_sim::jsbsim::{Config, Initial};

fn fgdata() -> Option<std::path::PathBuf> {
    fg_sim::paths::fgdata()
}

#[test]
#[ignore = "runs the real JSBSim: cargo test -p fg-sim --test g91_throttle_glue -- --ignored"]
fn the_g91_autopilot_reaches_the_throttle_node() {
    let Some(fgdata) = fgdata() else {
        return;
    };
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let aircraft = std::path::PathBuf::from(home).join("fgfs-airplane/G91-R1B_HD");
    let model = aircraft.join("G91-R1B-JSBSim.xml");
    let binary = fg_sim::paths::jsbsim_binary();
    let (Some(binary), true) = (binary, model.is_file()) else {
        return;
    };
    let watch: Vec<String> = std::env::var("GLUE_WATCH")
        .map(|v| v.split(',').map(str::to_string).collect::<Vec<String>>())
        .unwrap_or_else(|_| {
            [
                "systems/autopilot/speed-throttle-imposed",
                "systems/autopilot/speed-pid-output-throttle",
                "systems/autopilot/speed-pid-output-throttle-lag",
                "/controls/engines/engine/throttle",
                "fcs/throttle-cmd-norm",
            ]
            .iter()
            .map(|p| p.to_string())
            .collect()
        })
        .iter()
        .map(|p| p.to_string())
        .collect();
    let mut seed: Vec<(String, f64)> = Vec::new();
    // The seed the viewer uses in a real run, from the cache it writes
    // (`G91-R1B-5510.seed`): FGNetFDM's output block in JSBSim reads ~100
    // properties, and without them it throws while setting the outputs up
    // (`FGPropertyValue::GetValue() The property … does not exist`, which JSBSim
    // reports as "unknown exception"). A diagnostic has to start from the same
    // inputs as the run it is diagnosing.
    let seed_file = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".cache/fg-renderer/jsbsim/G91-R1B-5510.seed");
    if let Ok(text) = std::fs::read_to_string(&seed_file) {
        for line in text.lines() {
            let Some((path, value)) = line.split_once('=') else {
                continue;
            };
            match seed.iter_mut().find(|(p, _)| p == path) {
                Some(slot) => slot.1 = value.parse().unwrap_or(slot.1),
                None => seed.push((path.to_string(), value.parse().unwrap_or(0.0))),
            }
        }
        eprintln!("seed: {} voci ({})", seed.len(), seed_file.display());
    }
    // The FG-side state the model's systems read on their first step
    // (`G91-context.xml`: `/sim/fdm-initialized`), which in a real run comes from
    // `fgviewer::declarations::fg_state`. Measured: without it JSBSim aborts with
    // "The property /sim/fdm-initialized does not exist".
    for (path, value) in [
        ("/sim/fdm-initialized", 1.0),
        ("/sim/aircraft-is-singleplayer", 1.0),
        ("/sim/presets/onground", 1.0),
        ("/controls/gear/gear-down", 1.0),
        ("/controls/gear/brake-parking", 1.0),
        ("/position/latitude-deg", 47.258_834_77),
        ("/position/longitude-deg", 11.330_978_76),
        ("/position/altitude-ft", 584.5 / 0.3048),
        ("/orientation/heading-deg", 80.0),
    ] {
        match seed.iter_mut().find(|(p, _)| p == path) {
            Some(slot) => slot.1 = value,
            None => seed.push((path.to_string(), value)),
        }
    }
    let cfg = Config {
        binary,
        fgdata,
        aircraft_dir: aircraft.clone(),
        aircraft_name: "G91-R1B".into(),
        model_xml: model,
        initial: Initial::parked(47.258_834_77, 11.330_978_76, 584.5, 80.0),
        seed,
        glue_inputs: fg_sim::jsbsim::glue::sources(1),
        glue_aliases: Vec::new(),
        fdm_port: 5610,
        ctrl_port: 5611,
        rate_hz: 256,
        stream_port: 5613,
        stream_paths: Vec::new(),
        streams: vec![fg_sim::rates::StreamSpec {
            rate_hz: 256,
            port: 5613,
            paths: watch.clone(),
        }],
        integration_hz: 256,
    };
    let fdm = fg_sim::jsbsim::Jsbsim::start(&cfg, Duration::from_secs(20))
        .expect("JSBSim deve partire (binario e modello presenti)");
    let link = fg_sim::live::JsbsimLink::new(fdm);
    let (tx, rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    fg_sim::live::spawn(
        Box::new(link),
        fg_sim::live::Options {
            rate_hz: 256,
            watch,
            classes_path: None,
        },
        tx,
        cmd_rx,
    );
    // The autopilot's own switch condition: `speed-throttle-imposed >= 0.05`.
    let _ = cmd_tx.send(fg_sim::live::Command::Set(
        "systems/autopilot/speed-throttle-imposed".into(),
        0.97,
    ));
    let start = Instant::now();
    let mut last = std::collections::HashMap::new();
    while start.elapsed() < Duration::from_secs(12) {
        let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        for (path, value) in &snapshot.props {
            if path.contains("throttle") {
                last.insert(path.clone(), value.as_number().unwrap_or_default());
            }
        }
    }
    // The **control socket** says what the node really holds (the stream above
    // is a CSV column: if the two disagree, the column is mislabelled).
    let _ = cmd_tx.send(fg_sim::live::Command::Read(vec![
        "/controls/engines/engine/throttle".into(),
        "fcs/throttle-cmd-norm".into(),
    ]));
    let asked = Instant::now();
    while asked.elapsed() < Duration::from_secs(2) {
        let Ok(snapshot) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        for (path, value) in &snapshot.props {
            if path.contains("throttle") {
                last.insert(path.clone(), value.as_number().unwrap_or_default());
            }
        }
    }
    eprintln!("valori dal FDM: {last:?}");
    let node = last
        .get("/controls/engines/engine/throttle")
        .copied()
        .unwrap_or(-1.0);
    let lag = last
        .get("/fdm/jsbsim/systems/autopilot/speed-pid-output-throttle-lag")
        .copied()
        .unwrap_or(-1.0);
    assert!(lag > 0.2, "lo switch dell'aereo calcola un valore: {lag}");
    assert!(
        node > 0.2,
        "il valore deve atterrare in controls/engines/engine/throttle: {node}"
    );
    let cmd = last
        .get("/fdm/jsbsim/fcs/throttle-cmd-norm")
        .copied()
        .unwrap_or(-1.0);
    assert!(cmd > 0.2, "e da lì nel FCS (il glue): {cmd}");
}
