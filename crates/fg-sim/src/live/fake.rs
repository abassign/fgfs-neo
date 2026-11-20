//! # Adapter: a scripted link, for tests and for examples
//!
//! [`FakeLink`] hands out [`Pump`]s in the order they were pushed and records
//! what the loop asked it to write. It exists so the loop's policy (batching,
//! sample-and-hold, delta vs complete, rate learning) is tested against a
//! deterministic source instead of a live simulator — ADR 0004 §2/§7.
//!
//! Verified by: `live::fdm_loop::tests`.

use std::collections::VecDeque;
use std::time::Duration;

use anyhow::Result;

use super::port::{Caps, Command, LinkKind, Pump, SimLink};

/// A link with no physics: it says what it is told to say.
pub struct FakeLink {
    caps: Caps,
    pending: VecDeque<Pump>,
    written: Vec<(String, f64)>,
    watched: Vec<String>,
    alive: bool,
    note: String,
}

impl FakeLink {
    pub fn new(caps: Caps) -> Self {
        Self {
            caps,
            pending: VecDeque::new(),
            written: Vec::new(),
            watched: Vec::new(),
            alive: true,
            note: "fake link".into(),
        }
    }

    /// Queue one pass.
    pub fn push(&mut self, pump: Pump) {
        self.pending.push_back(pump);
    }

    /// Everything the loop wrote, in order.
    pub fn written(&self) -> &[(String, f64)] {
        &self.written
    }

    /// Everything the loop asked to be kept fresh, in order.
    pub fn watched(&self) -> &[String] {
        &self.watched
    }

    /// Simulate the end of the transport.
    pub fn die(&mut self) {
        self.alive = false;
    }
}

impl SimLink for FakeLink {
    fn kind(&self) -> LinkKind {
        LinkKind::Fake
    }

    fn capabilities(&self) -> Caps {
        self.caps
    }

    fn note(&self) -> String {
        self.note.clone()
    }

    fn watch(&mut self, paths: &[String]) -> Result<()> {
        self.watched.extend(paths.iter().cloned());
        Ok(())
    }

    fn apply(&mut self, cmd: Command) -> Result<()> {
        if let Command::Set(path, value) = cmd {
            self.written.push((path, value));
        }
        Ok(())
    }

    fn pump(&mut self, budget: Duration) -> Result<Pump> {
        match self.pending.pop_front() {
            Some(pump) => Ok(pump),
            None => {
                std::thread::sleep(budget);
                Ok(Pump::idle())
            }
        }
    }

    fn is_alive(&mut self) -> bool {
        self.alive
    }

    fn death_note(&self) -> Option<String> {
        (!self.alive).then(|| "fake link ended".to_string())
    }
}
