//! The `fgcommand` verbs used by FlightGear's menus, executed against our tree.
//!
//! The menus are data (`crate::menu`) and the verbs are FG's own names, so an
//! aircraft menu written for FlightGear works here unchanged (C74). What we
//! implement is the *subset* the menus actually use; everything else is
//! reported as unsupported instead of being silently ignored.
//!
//! Reference: `flightgear/src/Aircraft/commands.cxx` (property-assign,
//! property-toggle, property-adjust, …) and `NasalSys.cxx` for the `nasal` verb.

use fg_props::{PropValue, Tree};

use crate::menu::Binding;

/// What executing a binding did (or needs from the caller).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Executed against the property tree / Nasal runtime.
    Done,
    /// `dialog-show`: the caller has to open the PUI dialog of that name.
    Dialog(String),
    /// `dialog-toggle`: open it if closed, close it if open.
    DialogToggle(String),
    /// `dialog-close`: close the named dialog, or the active one (`None`).
    DialogClose(Option<String>),
    /// `reset`/`reinit`: the caller decides what restarting means.
    Restart(String),
    /// A verb we do not implement (reported, never silent).
    Unsupported(String),
}

/// Run one `<binding>`.
///
/// `nasal` is optional: the launcher keeps a `NasalRuntime` alive for the menus
/// (the aircraft's scripts are what the menu entries talk to).
pub fn execute(
    binding: &Binding,
    tree: &mut Tree,
    nasal: Option<&mut crate::nasal_host::NasalRuntime>,
) -> Outcome {
    execute_with(binding, tree, nasal, None)
}

/// Same, with a **transient `<offset>`**.
///
/// Knob and slider drags do not call the binding as written: SimGear fires the
/// `<action>` list with an offset (`fireBindingListWithOffset(act, ±1, 1)` in
/// `SGPickAnimation.cxx`), i.e. the binding's `offset` argument becomes ±1 and
/// `property-adjust` moves by `factor * offset` (0.01 per step on the G91
/// gauges). Nothing else uses it, so `None` keeps the binding as authored.
pub fn execute_with(
    binding: &Binding,
    tree: &mut Tree,
    nasal: Option<&mut crate::nasal_host::NasalRuntime>,
    offset: Option<f64>,
) -> Outcome {
    if let Some(cond) = &binding.condition
        && !crate::anim::eval(cond, tree)
    {
        return Outcome::Done;
    }
    match binding.command.as_str() {
        "property-assign" => {
            let Some(path) = binding.arg("property") else {
                return Outcome::Unsupported("property-assign senza <property>".into());
            };
            let Some(raw) = binding.arg("value") else {
                return Outcome::Unsupported("property-assign senza <value>".into());
            };
            let path = normalize(path);
            let value = coerce(raw, tree.get(&path).map(|v| v.type_name()));
            tree.set(&path, value);
            Outcome::Done
        }
        "property-toggle" => {
            let Some(path) = binding.arg("property") else {
                return Outcome::Unsupported("property-toggle senza <property>".into());
            };
            let path = normalize(path);
            let current = tree.get_bool(&path, false);
            tree.set(&path, PropValue::Bool(!current));
            Outcome::Done
        }
        "property-adjust" => {
            // `fg_commands.cxx::do_property_adjust`: amount = `<step>`, or
            // `factor * offset` (the knob's transient `offset`, see
            // `execute_with`); `<mask>` then chooses which part of the value
            // moves, and `limit_value` clamps or wraps it.
            let Some(path) = binding.arg("property") else {
                return Outcome::Unsupported("property-adjust senza <property>".into());
            };
            let path = normalize(path);
            let arg = |name: &str| binding.arg(name).and_then(|v| v.trim().parse::<f64>().ok());
            let amount = match arg("step") {
                Some(step) => step,
                None => {
                    let factor = arg("factor").unwrap_or(1.0);
                    factor * offset.or_else(|| arg("offset")).unwrap_or(0.0)
                }
            };
            let current = tree.get_number(&path, 0.0);
            let (unmodifiable, modifiable) = split_value(current, binding.arg("mask"));
            let limiter = Limiter {
                min: indirect(tree, binding, "min"),
                max: indirect(tree, binding, "max"),
                wrap: binding
                    .arg("wrap")
                    .map(|v| v.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false),
                resolution: arg("resolution").unwrap_or(0.0),
            };
            let moved = limiter.apply(modifiable + amount);
            tree.set(&path, PropValue::Float(unmodifiable + moved));
            Outcome::Done
        }
        "property-cycle" => {
            // FG: `fg_commands.cxx::do_property_cycle` - cycle the property
            // through the `<value>`s (repeated elements, our Binding keeps only
            // the last one) with `offset` (default 1) and `wrap` (default true).
            let Some(path) = binding.arg("property") else {
                return Outcome::Unsupported("property-cycle senza <property>".into());
            };
            let path = normalize(path);
            let values: Vec<String> = binding
                .values()
                .iter()
                .map(|v| v.trim().to_string())
                .collect();
            if values.is_empty() {
                return Outcome::Unsupported("property-cycle senza <value>".into());
            }
            let offset = binding
                .arg("offset")
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(1);
            let wrap = binding
                .arg("wrap")
                .map(|v| !v.eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            let current = tree.get(&path).map(|v| v.as_string()).unwrap_or_default();
            let n = values.len() as i64;
            let selection = match values.iter().position(|v| v.as_str() == &*current) {
                // Not in the list: restart from the first entry.
                None => 0,
                Some(i) => {
                    let mut sel = i as i64 + offset;
                    sel = if wrap {
                        sel.rem_euclid(n)
                    } else {
                        sel.clamp(0, n - 1)
                    };
                    sel as usize
                }
            };
            let value = coerce(&values[selection], tree.get(&path).map(|v| v.type_name()));
            tree.set(&path, value);
            Outcome::Done
        }
        "nasal" => {
            let Some(script) = binding.arg("script") else {
                return Outcome::Unsupported("nasal senza <script>".into());
            };
            match nasal {
                Some(runtime) => {
                    runtime.run_source(script, "menu-binding");
                    Outcome::Done
                }
                None => Outcome::Unsupported("nasal senza runtime Nasal".into()),
            }
        }
        "dialog-show" => match binding.arg("dialog-name") {
            Some(name) => Outcome::Dialog(name.to_string()),
            None => Outcome::Unsupported("dialog-show senza <dialog-name>".into()),
        },
        "dialog-toggle" => match binding.arg("dialog-name") {
            Some(name) => Outcome::DialogToggle(name.to_string()),
            None => Outcome::Unsupported("dialog-toggle senza <dialog-name>".into()),
        },
        "dialog-close" => Outcome::DialogClose(binding.arg("dialog-name").map(str::to_string)),
        // Our widgets write the property as they change (`/api/prop`), so the
        // PUI apply/update verbs have nothing left to do.
        "dialog-apply" | "dialog-update" => Outcome::Done,
        "reset" | "reinit" => Outcome::Restart(binding.command.clone()),
        other => Outcome::Unsupported(other.to_string()),
    }
}

/// Come [`execute`], ma **sul runtime Nasal dell'aereo**: le proprietà sono
/// scritte nell'albero che i suoi listener osservano, e i callback vengono
/// eseguiti subito dopo (è il percorso che fa partire motore e dialoghi, C74).
pub fn execute_with_runtime(
    binding: &Binding,
    runtime: &mut crate::nasal_host::NasalRuntime,
) -> Outcome {
    execute_with_runtime_offset(binding, runtime, None)
}

/// Same, with the knob's transient `<offset>` (see [`execute_with`]).
pub fn execute_with_runtime_offset(
    binding: &Binding,
    runtime: &mut crate::nasal_host::NasalRuntime,
    offset: Option<f64>,
) -> Outcome {
    if let Some(cond) = &binding.condition {
        let ok = runtime.tree_mut(|tree| crate::anim::eval(cond, tree));
        if !ok {
            return Outcome::Done;
        }
    }
    match binding.command.as_str() {
        "property-assign" | "property-toggle" | "property-adjust" | "property-cycle" => {
            let outcome = runtime.tree_mut(|tree| execute_with(binding, tree, None, offset));
            // il cambio è nell'albero del runtime: i listener devono vederlo
            // subito (in FG il loop li esegue nello stesso frame)
            runtime.pump_listeners();
            outcome
        }
        "nasal" => {
            let outcome = execute(binding, &mut Tree::new(), Some(runtime));
            // i listener scattano come nel loop di FG
            runtime.pump_listeners();
            outcome
        }
        _ => execute(binding, &mut Tree::new(), Some(runtime)),
    }
}

/// `split_value` of `fg_commands.cxx`: which part of the value may move.
fn split_value(full: f64, mask: Option<&str>) -> (f64, f64) {
    match mask.map(|m| m.trim().to_ascii_lowercase()) {
        Some(m) if m == "integer" => {
            let modifiable = if full < 0.0 {
                full.ceil()
            } else {
                full.floor()
            };
            (full - modifiable, modifiable)
        }
        Some(m) if m == "decimal" => {
            let unmodifiable = if full < 0.0 {
                full.ceil()
            } else {
                full.floor()
            };
            (unmodifiable, full - unmodifiable)
        }
        _ => (0.0, full),
    }
}

/// `limit_value` of `fg_commands.cxx`: clamp, or wrap when `wrap` and both
/// bounds are given (`resolution` snaps the wrapped value, if set).
struct Limiter {
    min: Option<f64>,
    max: Option<f64>,
    wrap: bool,
    resolution: f64,
}

impl Limiter {
    fn apply(&self, value: f64) -> f64 {
        let (Some(min), Some(max)) = (self.min, self.max) else {
            // Only one bound: clamp on that side (FG does the same).
            let mut v = value;
            if let Some(min) = self.min {
                v = v.max(min);
            }
            if let Some(max) = self.max {
                v = v.min(max);
            }
            return v;
        };
        if !self.wrap {
            return value.clamp(min, max);
        }
        if self.resolution > 0.0 {
            let steps = ((max - min) / self.resolution).floor() as i64;
            if steps <= 0 {
                return min;
            }
            let mut n = ((value - min) / self.resolution).floor() as i64 + 1;
            n = n.rem_euclid(steps + 1);
            return min + self.resolution * n as f64;
        }
        // Plain circular wrap: min <= x < max.
        let span = max - min;
        if span <= 0.0 {
            return min;
        }
        min + (value - min).rem_euclid(span)
    }
}

/// `<min>`/`<max>` directly or through `<min-prop>`/`<max-prop>`.
fn indirect(tree: &Tree, binding: &Binding, name: &str) -> Option<f64> {
    binding
        .arg(name)
        .and_then(|v| v.trim().parse::<f64>().ok())
        .or_else(|| {
            let path = binding.arg(&format!("{name}-prop"))?;
            Some(tree.get_number(&normalize(path), f64::NAN)).filter(|v| v.is_finite())
        })
}

fn normalize(path: &str) -> String {
    fg_scene::props::normalize_path(path.trim())
}

/// Text → value with the node's own type when it has one (FG sets numbers,
/// booleans and strings through the same `<value>` element).
fn coerce(text: &str, node_type: Option<&str>) -> PropValue {
    let t = text.trim();
    match node_type {
        Some("BOOL") => PropValue::Bool(t.eq_ignore_ascii_case("true") || t == "1"),
        Some("INT") | Some("LONG") => PropValue::Int(t.parse().unwrap_or(0)),
        Some("FLOAT") | Some("DOUBLE") => PropValue::Float(t.parse().unwrap_or(0.0)),
        Some("STRING") => PropValue::String(t.into()),
        _ => {
            if t.eq_ignore_ascii_case("true") {
                PropValue::Bool(true)
            } else if t.eq_ignore_ascii_case("false") {
                PropValue::Bool(false)
            } else if let Ok(i) = t.parse::<i64>() {
                PropValue::Int(i)
            } else if let Ok(f) = t.parse::<f64>() {
                PropValue::Float(f)
            } else {
                PropValue::String(t.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(command: &str, args: &[(&str, &str)]) -> Binding {
        Binding {
            command: command.into(),
            args: args
                .iter()
                .map(|(n, v)| ((*n).to_string(), (*v).to_string()))
                .collect(),
            values_list: Vec::new(),
            condition: None,
        }
    }

    #[test]
    fn property_assign_keeps_the_node_type() {
        let mut tree = Tree::new();
        tree.set("/sim/G91/menu/command", PropValue::Int(0));
        let b = binding(
            "property-assign",
            &[("property", "sim/G91/menu/command"), ("value", "1")],
        );
        assert_eq!(execute(&b, &mut tree, None), Outcome::Done);
        // Il G91 si aspetta un INT (il suo listener confronta con 1).
        assert_eq!(tree.get("/sim/G91/menu/command"), Some(PropValue::Int(1)));

        // Una proprietà nuova prende il tipo che si vede dal testo.
        let b = binding(
            "property-assign",
            &[("property", "/foo/bar"), ("value", "0.5")],
        );
        assert_eq!(execute(&b, &mut tree, None), Outcome::Done);
        assert_eq!(tree.get("/foo/bar"), Some(PropValue::Float(0.5)));
    }

    #[test]
    fn toggle_and_adjust() {
        let mut tree = Tree::new();
        tree.set("/controls/x", PropValue::Bool(true));
        tree.set("/instrumentation/gauge", PropValue::Float(10.0));
        let toggle = binding("property-toggle", &[("property", "/controls/x")]);
        assert_eq!(execute(&toggle, &mut tree, None), Outcome::Done);
        assert!(!tree.get_bool("/controls/x", true), "toggle: era true");
        let adjust = binding(
            "property-adjust",
            &[("property", "/instrumentation/gauge"), ("step", "2.5")],
        );
        assert_eq!(execute(&adjust, &mut tree, None), Outcome::Done);
        assert!((tree.get_number("/instrumentation/gauge", 0.0) - 12.5).abs() < 1e-9);
    }

    #[test]
    fn a_knob_step_is_factor_times_the_transient_offset() {
        // The G91 gauge knob: factor 0.01, min 27.9, max 31.4 (AAU-37A). A drag
        // step passes offset = +1/-1, so the value moves by 0.01.
        let mut tree = Tree::new();
        tree.set("/aau/pin", PropValue::Float(29.92));
        let b = binding(
            "property-adjust",
            &[
                ("property", "/aau/pin"),
                ("factor", "0.01"),
                ("min", "27.9"),
                ("max", "31.4"),
                ("wrap", "false"),
            ],
        );
        assert_eq!(execute_with(&b, &mut tree, None, Some(1.0)), Outcome::Done);
        assert!((tree.get_number("/aau/pin", 0.0) - 29.93).abs() < 1e-9);
        assert_eq!(execute_with(&b, &mut tree, None, Some(-1.0)), Outcome::Done);
        assert!((tree.get_number("/aau/pin", 0.0) - 29.92).abs() < 1e-9);
        // `<step>` wins over factor/offset, as in FG.
        let stepped = binding(
            "property-adjust",
            &[
                ("property", "/aau/pin"),
                ("step", "2.5"),
                ("factor", "0.01"),
            ],
        );
        assert_eq!(
            execute_with(&stepped, &mut tree, None, Some(1.0)),
            Outcome::Done
        );
        assert!((tree.get_number("/aau/pin", 0.0) - 32.42).abs() < 1e-9);
        // ... and the limiter clamps it to `<max>`.
        let clamped = binding(
            "property-adjust",
            &[("property", "/aau/pin"), ("step", "2.5"), ("max", "31.4")],
        );
        assert_eq!(execute(&clamped, &mut tree, None), Outcome::Done);
        assert!((tree.get_number("/aau/pin", 0.0) - 31.4).abs() < 1e-9);
    }

    #[test]
    fn property_adjust_wraps_and_masks_like_flightgear() {
        let mut tree = Tree::new();
        tree.set("/hdg", PropValue::Float(359.0));
        let wrap = binding(
            "property-adjust",
            &[
                ("property", "/hdg"),
                ("step", "2"),
                ("min", "0"),
                ("max", "360"),
                ("wrap", "true"),
            ],
        );
        assert_eq!(execute(&wrap, &mut tree, None), Outcome::Done);
        assert!((tree.get_number("/hdg", 0.0) - 1.0).abs() < 1e-9);
        // `<mask>integer</mask> moves only the integral part.
        tree.set("/freq", PropValue::Float(123.45));
        let int_mask = binding(
            "property-adjust",
            &[("property", "/freq"), ("step", "1"), ("mask", "integer")],
        );
        assert_eq!(execute(&int_mask, &mut tree, None), Outcome::Done);
        assert!((tree.get_number("/freq", 0.0) - 124.45).abs() < 1e-9);
    }

    #[test]
    fn shake_runs_on_the_aircraft_runtime_and_fires_its_listeners() {
        // Catena reale del G91: la voce di menù scrive `menu/command`, il suo
        // script (listener) reagisce e chiede un dialogo.
        let mut rt = crate::nasal_host::NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"setlistener("sim/G91/menu/command", func {
                 if (getprop("sim/G91/menu/command") == 1) {
                     gui.Dialog.new("id", "Aircraft/G91-R1B_HD/Dialogs/G91-F1Menu.xml").open();
                 }
               }, 0, 0);"#,
            "menu.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let b = binding(
            "property-assign",
            &[("property", "sim/G91/menu/command"), ("value", "1")],
        );
        assert_eq!(execute_with_runtime(&b, &mut rt), Outcome::Done);
        let asked = rt.take_pending_dialogs();
        assert_eq!(asked.len(), 1, "il listener deve aver chiesto il dialogo");
        assert!(asked[0].1.ends_with("G91-F1Menu.xml"));
    }

    #[test]
    fn dialog_show_and_unsupported_verbs_are_reported() {
        let mut tree = Tree::new();
        let dialog = binding("dialog-show", &[("dialog-name", "flight-recorder-control")]);
        assert_eq!(
            execute(&dialog, &mut tree, None),
            Outcome::Dialog("flight-recorder-control".into())
        );
        let reset = binding("reset", &[]);
        assert_eq!(
            execute(&reset, &mut tree, None),
            Outcome::Restart("reset".into())
        );
        let odd = binding("view-clone", &[]);
        assert_eq!(
            execute(&odd, &mut tree, None),
            Outcome::Unsupported("view-clone".into())
        );
        // `nasal` senza runtime non deve passare in silenzio.
        let nasal = binding("nasal", &[("script", "setprop('/a',1)")]);
        assert!(matches!(
            execute(&nasal, &mut tree, None),
            Outcome::Unsupported(_)
        ));
    }
}
