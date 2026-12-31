//! # Mechanism: FlightGear's "controls → FCS" glue
//!
//! In FlightGear the aircraft's JSBSim model and the application share **one**
//! property tree: `JSBSim::JSBSim()` gives JSBSim FG's own root
//! (`src/FDM/JSBSim/JSBSim.cxx`: `FGPropertyManager((FGPropertyNode*)globals->get_props())`).
//! So an aircraft `<system>` that writes `controls/engines/engine/throttle`
//! (the G91's autopilot does, `Systems/G91-autopilot.xml`) is writing FG's
//! `/controls/engines/engine/throttle` — the node `FGControls` keeps tied — and
//! FG's `copyFromControls` then hands it to the FCS on the next step:
//!
//! ```text
//! FCS->SetThrottleCmd(i, globals->get_controls()->get_throttle(i));
//! FCS->SetDaCmd(globals->get_controls()->get_aileron());
//! …                                                       (JSBSim.cxx, Run())
//! ```
//!
//! Our FDM is a **child process** with a tree of its own, so that copy does not
//! happen: the aircraft's system writes `controls/engines/engine/throttle` and
//! the engine keeps reading `fcs/throttle-cmd-norm` = 0 — measured on the G91:
//! `speed-throttle-imposed = 0.97`, `fcs/throttle-cmd-norm = 0`, N2 stuck at 45,
//! so the take-off procedure waited forever at phase 10.2 (C169).
//!
//! The copy is **FlightGear application code, not the model**, so it belongs
//! here, in Rust: [`RULES`] is FG's table (same names, same signs), the loop
//! reads the values from the stream ([`sources`]) and sends them as `Set`
//! commands when they change.
//!
//! Contract:
//! - one direction only (aircraft → FCS): the FCS publishes its own
//!   `fcs/*-pos-norm` back through the stream, that is the state to draw;
//! - a value is sent **when it changes**, not every step (a `Set` costs a
//!   command round trip);
//! - FG's signs are kept: FG negates the rudder (`SetDrCmd(-rudder)`);
//! - only the rules in the table are copied. **Not implemented yet**: mixture,
//!   propeller pitch, feather, magnetos, ignition, cut-off, augmentation,
//!   reverser, starter/running (JSBSim keeps those in engine *objects*, not in
//!   the tree, and the G91's start-up writes `propulsion/engine[0]/…`
//!   directly). They are declared here, not silently dropped.
//!
//! **Spelling matters, and it is measured.** JSBSim's property manager resolves a
//! *relative* name under its root prefix `/fdm/jsbsim/`, and a name with a
//! leading `/` under the real root. The aircraft's own systems write
//! `/controls/engines/engine/throttle` — with the slash — because in FG that is
//! *FG's* tree, where `FGControls` lives. So the sources below keep the leading
//! slash: `controls/…` would be a different node (`/fdm/jsbsim/controls/…`) that
//! the aircraft never writes. Measured with a probe system whose unnamed
//! `<switch><output>` wrote both spellings: relative → 0, absolute → the value.
//!
//! FG reference: `src/FDM/JSBSim/JSBSim.cxx` (`copyFromControls`, in `Run()`),
//! `FGPropertyManager` (the root prefix).
//!
//! Verified by: `glue_copies_only_what_changed`, `the_rudder_keeps_fg_sign`,
//! and the G91 run in `docs/backlog.md` (phase 10.2 → 10.3).

use std::collections::HashMap;

use fg_scene::props::PropMap;

/// One copy rule: what the aircraft writes, and the FCS input JSBSim reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlueRule {
    /// Property the aircraft's own systems write, **as they spell it**: with the
    /// leading `/` (FG's own tree; see the module header).
    pub source: &'static str,
    /// FCS input JSBSim reads (`FGControls`' value in FG).
    pub target: &'static str,
    /// FG applies this factor when copying (`-1` for the rudder).
    pub scale: f64,
}

/// FG's `copyFromControls`, limited to the rules whose target lives in JSBSim's
/// **tree** (the engine objects are not properties) and that a script-driven
/// aircraft can write by path.
pub const RULES: &[GlueRule] = &[
    GlueRule {
        source: "/controls/engines/engine/throttle",
        target: "fcs/throttle-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/flight/flaps",
        target: "fcs/flap-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/flight/aileron",
        target: "fcs/aileron-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/flight/elevator",
        target: "fcs/elevator-cmd-norm",
        scale: 1.0,
    },
    // `SetDrCmd(-get_rudder())` — JSBSim's rudder has the opposite sign.
    GlueRule {
        source: "/controls/flight/rudder",
        target: "fcs/rudder-cmd-norm",
        scale: -1.0,
    },
    GlueRule {
        source: "/controls/flight/speedbrake",
        target: "fcs/speedbrake-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/flight/elevator-trim",
        target: "fcs/pitch-trim-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/flight/aileron-trim",
        target: "fcs/roll-trim-cmd-norm",
        scale: 1.0,
    },
    // `SetYawTrimCmd(-globals->get_controls()->get_rudder_trim())`
    GlueRule {
        source: "/controls/flight/rudder-trim",
        target: "fcs/yaw-trim-cmd-norm",
        scale: -1.0,
    },
    GlueRule {
        source: "/controls/flight/spoilers",
        target: "fcs/spoilers-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/gear/gear-down",
        target: "gear/gear-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/gear/brake-left",
        target: "fcs/left-brake-cmd-norm",
        scale: 1.0,
    },
    GlueRule {
        source: "/controls/gear/brake-right",
        target: "fcs/right-brake-cmd-norm",
        scale: 1.0,
    },
];

/// The properties the glue reads: they must travel in the stream, or the loop
/// has nothing to copy. Indexed engine throttles (`engine[1]` …, FG's spelling
/// for engines after the first) are added for the engines the model has.
pub fn sources(engine_count: usize) -> Vec<String> {
    let mut out: Vec<String> = RULES.iter().map(|r| r.source.to_string()).collect();
    for i in 1..engine_count.max(1) {
        out.push(format!("/controls/engines/engine[{i}]/throttle"));
    }
    out
}

/// The copy itself, remembering the last value sent for each rule.
#[derive(Default)]
pub struct Glue {
    last: HashMap<String, f64>,
}

impl Glue {
    /// The `Set` commands to send for the values that changed since last time.
    ///
    /// `props` is the state the FDM published (`/fdm/jsbsim/**`). A rule whose
    /// source is not in the stream is skipped: the aircraft does not use it.
    pub fn apply(&mut self, props: &PropMap) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        for rule in RULES {
            let Some(value) = props.get(rule.source).and_then(|v| v.as_number()) else {
                continue;
            };
            let wanted = value * rule.scale;
            if self
                .last
                .get(rule.target)
                .is_some_and(|last| (*last - wanted).abs() < 1e-9)
            {
                continue;
            }
            self.last.insert(rule.target.to_string(), wanted);
            out.push((rule.target.to_string(), wanted));
        }
        // Engines 1.. (FG spells them `engine[i]/throttle`, `[0]` has no index).
        for i in 1..5 {
            let Some(value) = props
                .get(&format!(
                    "/fdm/jsbsim/controls/engines/engine[{i}]/throttle"
                ))
                .and_then(|v| v.as_number())
            else {
                continue;
            };
            let target = format!("fcs/throttle-cmd-norm[{i}]");
            if self
                .last
                .get(&target)
                .is_some_and(|last| (*last - value).abs() < 1e-9)
            {
                continue;
            }
            self.last.insert(target.clone(), value);
            out.push((target, value));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_scene::props::PropValue;

    fn props(pairs: &[(&str, f64)]) -> PropMap {
        pairs
            .iter()
            .map(|(p, v)| (p.to_string(), PropValue::Number(*v)))
            .collect()
    }

    #[test]
    fn glue_copies_only_what_changed() {
        let mut glue = Glue::default();
        let map = props(&[
            ("/controls/engines/engine/throttle", 0.97),
            ("/controls/flight/flaps", 0.33),
            // Not in RULES: never copied.
            ("/fdm/jsbsim/systems/autopilot/speed-throttle-imposed", 0.97),
        ]);
        let sent = glue.apply(&map);
        assert_eq!(
            sent,
            vec![
                ("fcs/throttle-cmd-norm".to_string(), 0.97),
                ("fcs/flap-cmd-norm".to_string(), 0.33),
            ]
        );
        // Same values again: nothing to send (a `Set` is a round trip).
        assert!(glue.apply(&map).is_empty());
        // A new value goes through.
        let moved = props(&[("/controls/engines/engine/throttle", 0.5)]);
        assert_eq!(
            glue.apply(&moved),
            vec![("fcs/throttle-cmd-norm".to_string(), 0.5)]
        );
    }

    #[test]
    fn the_rudder_keeps_fg_sign() {
        // `FCS->SetDrCmd(-globals->get_controls()->get_rudder())`.
        let mut glue = Glue::default();
        let sent = glue.apply(&props(&[("/controls/flight/rudder", 0.25)]));
        assert_eq!(sent, vec![("fcs/rudder-cmd-norm".to_string(), -0.25)]);
    }

    #[test]
    fn the_stream_asks_for_what_the_glue_reads() {
        let wanted = sources(3);
        // Absolute: that is the node the aircraft's systems write (FG's tree).
        assert!(wanted.contains(&"/controls/engines/engine/throttle".to_string()));
        assert!(wanted.contains(&"/controls/gear/gear-down".to_string()));
        assert!(wanted.contains(&"/controls/engines/engine[1]/throttle".to_string()));
    }
}
