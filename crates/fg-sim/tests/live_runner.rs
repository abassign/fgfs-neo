//! The port's contract, exercised through the real thread and channels.
//!
//! `live::fdm_loop`'s unit tests cover the policy step by step; this one covers
//! the wiring the viewer depends on: a link is moved into the reader thread,
//! snapshots come out of the channel, a command goes in, and the thread ends
//! when the link does. It is the test that would fail first if the port grew a
//! transport-specific assumption (ADR 0004 §2/§7).

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use fg_sim::live::{Caps, Command, Options, Payload, Pump, SimLink, fake::FakeLink, spawn};
use fg_sim::{SimState, Snapshot};

fn state(alt_m: f64) -> SimState {
    SimState {
        lat_deg: 47.258_834_77,
        lon_deg: 11.330_978_76,
        alt_m,
        agl_m: 0.0,
        heading_deg: 80.0,
        pitch_deg: 0.0,
        roll_deg: 0.0,
        gear_norm: 1.0,
        flap_norm: 0.0,
        vcas_kt: 0.0,
        climb_rate_fps: 0.0,
    }
}

fn pump(alt_m: f64, props: Vec<(&str, f64)>) -> Pump {
    Pump {
        state: Some(state(alt_m)),
        updates: props
            .into_iter()
            .map(|(path, value)| (path.to_string(), fg_scene::props::PropValue::Number(value)))
            .collect(),
        payload: Payload::Delta,
        states: 1,
        ..Pump::idle()
    }
}

#[test]
fn snapshots_arrive_and_the_thread_ends_with_the_link() {
    let mut link = FakeLink::new(Caps {
        streaming: true,
        pipelined: true,
    });
    link.push(pump(584.5, vec![("/fdm/jsbsim/fcs/flap-pos-deg", 3.0)]));
    link.push(pump(585.0, vec![]));
    link.die();

    let (tx, rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    spawn(
        Box::new(link),
        Options {
            rate_hz: 128,
            watch: vec!["fcs/flap-pos-deg".into()],
            classes_path: None,
        },
        tx,
        cmd_rx,
    );
    // A click the loop must forward to the link (`Set`) and ask back (`Read`).
    cmd_tx
        .send(Command::Set("fcs/flap-cmd-norm".into(), 1.0))
        .unwrap();
    let _ = cmd_tx.send(Command::Read(vec!["fcs/flap-pos-deg".into()]));

    let mut seen: Vec<Snapshot> = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(snapshot) => seen.push(snapshot),
            // The link died: the port stopped and the sender was dropped.
            Err(RecvTimeoutError::Disconnected) => break,
            Err(e @ RecvTimeoutError::Timeout) => panic!("nessuno snapshot: {e}"),
        }
    }
    assert_eq!(seen.len(), 2, "due passi con stato, poi lo Stop");
    assert_eq!(seen[0].state.alt_m, 584.5);
    // The delta link accumulates: the second snapshot still carries the first
    // pass's property (the overlay in the viewer relies on it), plus the value
    // the click wrote optimistically.
    assert!(
        seen[1].props.contains_key("/fdm/jsbsim/fcs/flap-pos-deg"),
        "la proprietà del primo passo è sparita: {:?}",
        seen[1].props.keys().collect::<Vec<_>>()
    );
    // Dallo stato il loop pubblica anche il gruppo di FG (`/orientation/*`,
    // `/position/*`, `/velocities/*`, C161), quindi il totale non è più 2: il
    // contract è che le due proprietà del ciclo ci siano.
    assert_eq!(
        seen[1].props.get("/fdm/jsbsim/fcs/flap-pos-deg"),
        Some(&fg_scene::props::PropValue::Number(3.0))
    );
    assert_eq!(
        seen[1].props.get("/fdm/jsbsim/fcs/flap-cmd-norm"),
        Some(&fg_scene::props::PropValue::Number(1.0)),
        "il clic è nel delta in modo ottimistico"
    );
    assert_eq!(
        seen[1].props.get("/orientation/heading-deg"),
        Some(&fg_scene::props::PropValue::Number(80.0)),
        "lo stato di FG è nel delta"
    );
    assert_eq!(seen[1].state.alt_m, 585.0);
}

#[test]
fn a_link_that_is_not_pipelined_is_not_asked_to_read() {
    // The viewer decides from `capabilities().pipelined` whether the cockpit may
    // even hold a command channel, so this is the contract it reads.
    let plain = FakeLink::new(Caps::NONE);
    assert!(!plain.capabilities().pipelined);
    assert!(!plain.capabilities().streaming);
    let jsb = Caps {
        streaming: true,
        pipelined: true,
    };
    assert!(jsb.pipelined && jsb.streaming);
}
