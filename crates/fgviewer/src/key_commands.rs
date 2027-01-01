//! # Mechanism: FG's keyboard flight commands (`P` pause, `G` gear)
//!
//! FlightGear's default keyboard binds `P` to pause (`/sim/freeze/master`) and
//! `G` to raise/lower the gear (`/controls/gear/gear-down`). These are the
//! window-level commands behind those letters: they touch the same properties a
//! cockpit click or a joystick button does, so the aircraft's own scripts and
//! JSBSim systems see the same command (C249).
//!
//! Contract:
//! - `P`: toggle `/sim/freeze/master` and JSBSim's `simulation/pause` (through
//!   the existing FDM command port); the caller freezes its own clock so Nasal
//!   timers do not count paused wall time;
//! - `G`: toggle `/controls/gear/gear-down` and send the same gear command the
//!   aircraft's own `gear-toggle` / X52 button sends (`gear/gear-cmd-norm` +
//!   `/controls/gear/gear-down`);
//! - no scene → no-op; a FlightGear mirror has no command channel, the property
//!   write is still there.
//!
//! FG reference: `defaults.xml` keyboard bindings (`P` pause, `G` gear);
//! `FGControls` `/controls/gear/gear-down`.
//!
//! Verified by: `keymap::letter_key` tests and the live G91 check (`C249`).

use std::time::Instant;

use crate::interact::{FdmCommand, FdmSender};
use crate::window::WindowScene;

/// State of the pause command across key presses.
#[derive(Default)]
pub struct KeyCommands {
    paused: bool,
    paused_at: Option<Instant>,
}

impl KeyCommands {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// `P`: pause/resume. Returns the new state and a status label.
    pub fn toggle_pause(
        &mut self,
        scene: &mut Option<WindowScene>,
        session_start: &mut Instant,
        last_snapshot: &mut Option<Instant>,
    ) -> (bool, &'static str) {
        self.paused = !self.paused;
        let paused = self.paused;
        if let Some(scene) = scene.as_mut() {
            scene
                .props
                .set("/sim/freeze/master", fg_props::PropValue::Bool(paused));
            if let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref()) {
                let _ = tx.send(FdmCommand::Script(vec![(
                    "simulation/pause".to_string(),
                    if paused { 1.0 } else { 0.0 },
                )]));
            }
        }
        if paused {
            self.paused_at = Some(Instant::now());
        } else if let Some(at) = self.paused_at.take() {
            // Keep the sim clock continuous across the pause.
            *session_start += at.elapsed();
            *last_snapshot = Some(Instant::now());
        }
        log::info!("pausa: {}", if paused { "attiva" } else { "disattivata" });
        (paused, if paused { "pausa" } else { "ripresa" })
    }

    /// `G`: toggle the gear. Returns a status label.
    pub fn toggle_gear(
        &mut self,
        scene: &mut Option<WindowScene>,
        control: &mut crate::control::Runtime,
    ) -> &'static str {
        let Some(scene) = scene.as_mut() else {
            return "";
        };
        let down = !scene.props.get_bool("/controls/gear/gear-down", true);
        scene
            .props
            .set("/controls/gear/gear-down", fg_props::PropValue::Bool(down));
        control.set_gear_down(down);
        if let Some(tx) = scene.live.as_ref().and_then(|l| l.commands.as_ref()) {
            send_gear(tx, down);
        }
        log::info!("carrello: {}", if down { "giù" } else { "su" });
        if down { "carrello giù" } else { "carrello su" }
    }
}

fn send_gear(tx: &FdmSender, down: bool) {
    let value = if down { 1.0 } else { 0.0 };
    let _ = tx.send(FdmCommand::Script(vec![
        ("gear/gear-cmd-norm".to_string(), value),
        ("/controls/gear/gear-down".to_string(), value),
    ]));
}
