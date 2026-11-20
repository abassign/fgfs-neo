//! # Mechanism: the reader thread
//!
//! One thread owns the link, one channel carries snapshots to the viewer (the
//! event loop only drains it), one carries commands back. Nothing here blocks
//! the frame: the loop lives here, not in the window.
//!
//! FG reference: none — this is our process layout (ADR 0002: the physics is a
//! child process, not a call in the frame).

use std::sync::mpsc::{Receiver, Sender};

use super::fdm_loop::{Loop, Options, Step};
use super::port::Caps;
use super::port::{Command, SimLink, Snapshot};

/// Start the reader thread. It ends when the viewer closes (the snapshot
/// channel is dropped) or when the link does.
pub fn spawn(
    mut link: Box<dyn SimLink>,
    options: Options,
    snapshots: Sender<Snapshot>,
    commands: Receiver<Command>,
) {
    let caps: Caps = link.capabilities();
    let mut state = Loop::new(&options, caps);
    state.announce(link.as_ref());
    let _ = std::thread::Builder::new()
        .name("fg-live".into())
        .spawn(move || {
            loop {
                match state.step(link.as_mut(), &commands) {
                    Step::Send(snapshot) => {
                        if snapshots.send(snapshot).is_err() {
                            return; // viewer closed
                        }
                    }
                    Step::Idle => {}
                    Step::Stop => return,
                }
            }
        });
}
