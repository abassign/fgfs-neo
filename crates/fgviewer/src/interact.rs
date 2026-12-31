//! What the mouse does to the cockpit (C102 picks, C103 knobs and sliders).
//!
//! Everything a control does is a plain `<binding>` - the same verbs the menus
//! use - plus one rule: a property under `/fdm/jsbsim/**` belongs to JSBSim, so
//! its value has to reach the physics as well, not just our tree.
//!
//! Reference: `simgear/scene/model/SGPickAnimation.cxx` (`PickCallback` and
//! `KnobSliderPickCallback`) and `flightgear/src/Input/FGMouseInput.cxx`:
//!
//! * a press asks the objects under the cursor, in node-path order, and the
//!   **first** handle that accepts the button wins; the others are ignored;
//! * a `<pick>` fires its `<action>` bindings on press, repeats while held if
//!   `<repeatable>`, fires `<mod-up>` on release and `<hovered>` on hover;
//! * a `<knob>`/`<slider>` fires on release for a **click**, one step every
//!   `drag-scale-px` pixels for a **drag**, and repeats while held;
//! * `<action>` lists of a knob are fired with a **transient offset** (±1), so
//!   `property-adjust` moves by `factor` per step.
//!
//! No per-aircraft code: names, buttons and bindings all come from the XML.

use fg_assets::anim::Knob;
use fg_assets::commands::{self, Outcome};
use fg_assets::live::{KnobScope, PickScope};
use fg_assets::menu::Binding;
use fg_assets::nasal_host::NasalRuntime;
use fg_props::Tree;

use crate::pick::{Handle, Picker};

/// What the window asks the live link to do: the port's command, not a shape of
/// its own (ADR 0004 §2 — the app does not know the transport).
pub use fg_sim::live::Command as FdmCommand;

pub type FdmSender = std::sync::mpsc::Sender<FdmCommand>;

/// A binding to replay in FlightGear: the command and its arguments.
pub type FgCommand = (String, Vec<(String, String)>);
pub type FgSender = std::sync::mpsc::Sender<FgCommand>;

/// Replays bindings in a running FlightGear **on its own thread**.
///
/// The write path is `POST /run.cgi` (the mirror websocket is read-only). Doing
/// that on the frame thread would stall the renderer for a network round trip on
/// every click or knob step, so the request goes to this queue and the answer is
/// only logged.
pub struct FgReplay {
    tx: FgSender,
}

impl FgReplay {
    pub fn spawn(client: fg_sim::FgClient) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<FgCommand>();
        if let Err(e) = std::thread::Builder::new()
            .name("fg-replay".into())
            .spawn(move || {
                while let Ok((command, args)) = rx.recv() {
                    match client.run_command(&command, &args) {
                        Ok(answer) => log::debug!("FG ran {command} -> {answer}"),
                        Err(e) => log::warn!("FG did not accept {command} ({e})"),
                    }
                }
            })
        {
            log::warn!("FG replay thread not started ({e}); clicks stay local");
        }
        Self { tx }
    }

    pub fn sender(&self) -> &FgSender {
        &self.tx
    }
}

/// Where the effects of a binding have to go besides our tree.
#[derive(Clone, Copy, Default)]
pub struct Physics<'a> {
    /// FlightGear replay queue (see [`FgReplay`]).
    pub fg: Option<&'a FgSender>,
    /// Channel to the stand-alone JSBSim thread.
    pub fdm: Option<&'a FdmSender>,
    /// The FG-side roots the model **reads** (`/controls`, `/gear`, …): a click
    /// on a control that writes one of them must reach the physics, not just the
    /// tree (C162).
    pub roots: &'a [String],
}

/// Keyboard modifiers that change what a control does.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
}

/// Executes bindings and routes their effects (tree, Nasal, FDM, FlightGear).
pub struct Runner<'a> {
    props: &'a mut Tree,
    nasal: &'a mut Option<NasalRuntime>,
    physics: Physics<'a>,
    /// `/fdm/jsbsim/**` values produced by the last event, already forwarded.
    fdm: Vec<(String, f64)>,
    /// Bindings executed by the last event, for the log and for FlightGear.
    fired: Vec<(Binding, Outcome)>,
    /// One warning per session is enough when nothing is behind the cockpit.
    warned_no_physics: bool,
}

impl<'a> Runner<'a> {
    pub fn new(
        props: &'a mut Tree,
        nasal: &'a mut Option<NasalRuntime>,
        physics: Physics<'a>,
    ) -> Self {
        Self {
            props,
            nasal,
            physics,
            fdm: Vec::new(),
            warned_no_physics: false,
            fired: Vec::new(),
        }
    }

    /// Take the bindings fired by the last event (used by the log/benches).
    pub fn take_fired(&mut self) -> Vec<(Binding, Outcome)> {
        std::mem::take(&mut self.fired)
    }

    /// Current value of a property (read through the runner, so a test does not
    /// have to end the borrow).
    #[cfg(test)]
    pub fn number(&mut self, path: &str) -> f64 {
        self.props.get_number(path, 0.0)
    }

    /// Run a list of bindings. `offset` is the knob's transient `<offset>`.
    pub fn fire(&mut self, bindings: &[Binding], offset: Option<f64>, args: &[(String, String)]) {
        for binding in bindings {
            let outcome = match self.nasal.as_mut() {
                Some(runtime) => commands::execute_with_runtime_offset(binding, runtime, offset),
                None => commands::execute_with(binding, self.props, None, offset),
            };
            log::debug!("fire: {} -> {outcome:?}", describe_binding(binding));
            self.collect_fdm(binding, offset);
            // FlightGear runs the same binding (with the same transient offset),
            // off this thread.
            if let Some(fg) = self.physics.fg {
                let mut forwarded: Vec<(String, String)> = binding
                    .args
                    .iter()
                    .filter(|(name, _)| name != "offset")
                    .cloned()
                    .collect();
                if let Some(offset) = offset {
                    forwarded.push(("offset".into(), offset.to_string()));
                }
                forwarded.extend_from_slice(args);
                if fg.send((binding.command.clone(), forwarded)).is_err() {
                    log::warn!("FG replay thread gone: {} not sent", binding.command);
                }
            }
            self.fired.push((binding.clone(), outcome));
        }
        if let Some(runtime) = self.nasal.as_mut() {
            // What Nasal wrote lives in its tree: the animations read ours.
            fg_assets::prop_bridge::overlay(self.props, &runtime.prop_map());
        }
        self.send_fdm();
    }

    /// Forward the `/fdm/jsbsim/**` values and remember the ones the animation of
    /// the touched XML subtree reads, so the control can be re-posed from the
    /// physics (the value that draws it is usually a JSBSim output).
    pub fn after_event(&mut self, read_back: Vec<String>) {
        self.send_fdm();
        let reads: Vec<String> = read_back
            .into_iter()
            .filter_map(|p| p.strip_prefix("/fdm/jsbsim/").map(str::to_string))
            .collect();
        if reads.is_empty() {
            return;
        }
        match self.physics.fdm {
            Some(tx) => {
                log::debug!("ask for {} FDM read-backs: {reads:?}", reads.len());
                let _ = tx.send(FdmCommand::Read(reads));
            }
            None if self.physics.fg.is_none() => log::warn!(
                "the control is drawn from {}, which only a physics engine computes: run with --jsbsim or with FlightGear, or it cannot move",
                reads.join(", ")
            ),
            None => {}
        }
    }

    fn collect_fdm(&mut self, binding: &Binding, offset: Option<f64>) {
        let Some(path) = binding.arg("property") else {
            return;
        };
        let path = fg_scene::props::normalize_path(path);
        // `/fdm/jsbsim/…` under the FDM's own name, a root the model reads
        // (`/controls/gear/…`) as the absolute path it wrote (C162).
        let tail = match path.strip_prefix("/fdm/jsbsim/") {
            Some(tail) => tail,
            None if crate::fdm_paths::references(&path, self.physics.roots) => path.as_str(),
            None => return,
        };
        let value = self
            .nasal
            .as_mut()
            .and_then(|rt| rt.prop_map().get(&path).cloned())
            .and_then(|v| v.as_number())
            .or_else(|| self.props.get(&path).map(|v| v.as_f64()));
        if let Some(value) = value {
            log::debug!(
                "fdm {tail} = {value}{}",
                if offset.is_some() { " (knob step)" } else { "" }
            );
            self.fdm.push((tail.to_string(), value));
        }
    }

    fn send_fdm(&mut self) {
        let values = std::mem::take(&mut self.fdm);
        for (path, value) in values {
            match self.physics.fdm {
                Some(tx) => {
                    if tx.send(FdmCommand::Set(path.clone(), value)).is_err() {
                        log::warn!("FDM channel closed, {path} not sent");
                    }
                }
                // The switch moved in the tree, but nothing will compute its
                // position or its effect: JSBSim's systems own both. Say it once,
                // with the way out — a dead cockpit with no explanation reads as
                // a broken renderer (the G91's PHI systems are the current case,
                // docs/backlog.md §3/§4).
                None if self.physics.fg.is_none() && !self.warned_no_physics => {
                    self.warned_no_physics = true;
                    log::warn!(
                        "cockpit: {path} = {value} has no physics behind it — no FDM running and \
                         no FlightGear: the switch will not move, because JSBSim's systems \
                         compute its position and its effect (start FlightGear and use --fg, or \
                         see docs/backlog.md §4)"
                    );
                }
                None => {} // FlightGear already ran the binding
            }
        }
    }
}

/// First-order (linear) smoothing of the values we **display** (C109).
///
/// The stream sends a needle's value 8-48 times a second while the window draws
/// 60+ frames: without smoothing the needle advances in steps. A PT1 with a time
/// constant of about half the stream period turns those steps into a ramp, at no
/// cost to the physics (it filters the *presentation*, never the value the
/// aircraft uses).
///
/// Two guards keep commands honest:
///
/// * a **big jump** (a switch, or our own knob write, more than 5% of the value)
///   is applied immediately - smoothing a command would make it feel laggy;
/// * when the stream period is below the frame period the filter is the identity.
#[derive(Clone, Debug, Default)]
pub struct VisualFilter {
    /// Time constant per property, seconds.
    tau: std::collections::HashMap<String, f64>,
    /// Value currently displayed.
    shown: std::collections::HashMap<String, f64>,
}

impl VisualFilter {
    /// Build from the rate classes: `tau = 0.5 / rate`, capped at 120 ms.
    pub fn from_classes(classes: &fg_sim::rates::Classes, fastest_hz: u32) -> Self {
        let mut tau = std::collections::HashMap::new();
        for spec in classes.streams(0, fastest_hz) {
            let t = (0.5 / f64::from(spec.rate_hz.max(1))).min(0.12);
            for path in spec.paths {
                tau.insert(format!("/fdm/jsbsim/{path}"), t);
            }
        }
        Self {
            tau,
            shown: std::collections::HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.tau.len()
    }

    /// Filter the values about to be published to the animations.
    pub fn apply(&mut self, props: &mut fg_scene::props::PropMap, dt: f64) {
        if !(dt.is_finite() && dt > 0.0) {
            return;
        }
        for (path, tau) in &self.tau {
            let Some(fg_scene::props::PropValue::Number(target)) = props.get(path).cloned() else {
                continue;
            };
            let shown = *self.shown.entry(path.clone()).or_insert(target);
            // A command (or a jump of the aircraft) must not be smoothed.
            let jump = (target - shown).abs();
            let big = jump > 0.05 * target.abs().max(1.0);
            let y = if big || *tau <= dt * 1.5 {
                target
            } else {
                shown + (target - shown) * (1.0 - (-dt / tau).exp())
            };
            self.shown.insert(path.clone(), y);
            props.insert(path.clone(), fg_scene::props::PropValue::Number(y));
        }
    }
}

/// `<command> property = value`: the same shape the menus use, for the log.
pub fn describe_binding(binding: &Binding) -> String {
    format!(
        "{}({}{})",
        binding.command,
        binding.arg("property").unwrap_or("-"),
        binding
            .arg("value")
            .map(|v| format!(" = {v}"))
            .unwrap_or_default()
    )
}

/// A knob/slider held down (FG keeps one `KnobSliderPickCallback` state per
/// active press).
#[derive(Clone, Debug)]
pub struct Drag {
    pub knob: usize,
    /// +1 increase, -1 decrease (letto anche dal giro di rotellina).
    pub direction: i8,
    has_dragged: bool,
    last_fire: (f64, f64),
    repeat_time: f64,
}

impl Drag {
    pub fn new(knob: usize, direction: i8, pos: (f64, f64), interval: f64) -> Self {
        Self {
            knob,
            direction,
            has_dragged: false,
            last_fire: pos,
            // FG starts the repeat clock one interval in the past: the first
            // repeat comes after ~2 intervals, which is what makes a click
            // usable ("anti-bobble").
            repeat_time: -interval,
        }
    }
}

/// What a press did.
#[derive(Clone, Debug)]
pub enum Pressed {
    /// A `<pick>` accepted the button and already fired its bindings.
    Pick { pick: usize },
    /// A knob/slider is now being dragged.
    Drag(Drag),
    /// Nothing under the cursor wanted this button.
    None,
}

/// Press: ask the handles on `target`, deepest first, and act on the first that
/// accepts the button. `wheel` is the FG convention: 0 left, 1 middle, 2 right,
/// 3 wheel up, 4 wheel down.
#[allow(clippy::too_many_arguments)]
pub fn press(
    runner: &mut Runner,
    picker: &Picker,
    picks: &[PickScope],
    knobs: &[KnobScope],
    driven: &Driven,
    target: usize,
    button: u32,
    mods: Mods,
    pos: (f64, f64),
) -> Pressed {
    for handle in picker.handles_on(target) {
        match handle {
            Handle::Knob(index) => {
                let Some(scope) = knobs.get(index) else {
                    continue;
                };
                let knob = &scope.knob;
                if !knob.visible || !condition_holds(knob.condition.as_ref(), runner.props) {
                    continue;
                }
                let Some(direction) = knob_direction(button, mods) else {
                    continue;
                };
                if knob.action.is_empty() && knob.increase.is_empty() && knob.decrease.is_empty() {
                    continue;
                }
                log::info!(
                    "knob: «{}» (knob #{index}) {}",
                    picker.targets[target].name,
                    if direction > 0 {
                        "increase"
                    } else {
                        "decrease"
                    }
                );
                return Pressed::Drag(Drag::new(index, direction, pos, knob.interval_sec));
            }
            Handle::Pick(index) => {
                let Some(scope) = picks.get(index) else {
                    continue;
                };
                let pick = &scope.pick;
                if !pick.visible || !condition_holds(pick.condition.as_ref(), runner.props) {
                    continue;
                }
                let actions: Vec<_> = pick.actions.iter().filter(|a| a.button == button).collect();
                if actions.is_empty() {
                    continue;
                }
                for action in actions {
                    runner.fire(&action.press, None, &[]);
                }
                let read_back = picks
                    .get(index)
                    .map(|s| driven.in_range(s.first, s.end))
                    .unwrap_or_default();
                runner.after_event(read_back);
                log::info!(
                    "click: «{}» pick #{index} button {button}",
                    picker.targets[target].name
                );
                return Pressed::Pick { pick: index };
            }
        }
    }
    Pressed::None
}

/// Button → direction (FG: 0/3 increase, 1/4 decrease, Alt+left = middle).
fn knob_direction(button: u32, mods: Mods) -> Option<i8> {
    let button = if button == 0 && mods.alt { 1 } else { button };
    match button {
        0 | 3 => Some(1),
        1 | 4 => Some(-1),
        _ => None,
    }
}

/// Mouse motion while a button is held (knob drag).
#[allow(clippy::too_many_arguments)]
pub fn drag_moved(
    runner: &mut Runner,
    knobs: &[KnobScope],
    driven: &Driven,
    drag: &mut Drag,
    mods: Mods,
    pos: (f64, f64),
    sensitivity: f64,
) -> usize {
    let Some(scope) = knobs.get(drag.knob) else {
        return 0;
    };
    let knob = &scope.knob;
    if !condition_holds(knob.condition.as_ref(), runner.props) {
        return 0;
    }
    let delta_x = pos.0 - drag.last_fire.0;
    let delta_y = pos.1 - drag.last_fire.1;
    if !drag.has_dragged {
        // FG: 5 (squared) pixels of dead zone, so a click does not become a drag.
        if delta_x * delta_x + delta_y * delta_y < 5.0 {
            return 0;
        }
        drag.has_dragged = true;
    }
    let vertical = knob.drag_vertical.unwrap_or(delta_y.abs() > delta_x.abs());
    let delta = if vertical { delta_y } else { delta_x } * sensitivity / knob.drag_scale_px;
    if delta.abs() < 1.0 {
        return 0;
    }
    let direction = if delta > 0.0 { 1 } else { -1 };
    fire_knob(runner, knob, direction, mods);
    let read_back = driven.in_range(scope.first, scope.end);
    runner.after_event(read_back);
    // FG resets the anchor, so the remainder of the step is dropped.
    drag.last_fire = pos;
    1
}

/// Un giro di rotellina su un knob: **uno** scatto, senza il libro mastro del
/// trascinamento (C177). Prima il wheel costruiva un `Pressed::Drag` e lo
/// metteva in attesa di movimento del mouse: senza movimento non scattava mai,
/// quindi CTRL+rotellina su una manopola non faceva niente.
pub fn wheel_step(
    runner: &mut Runner,
    knobs: &[KnobScope],
    driven: &Driven,
    index: usize,
    direction: i8,
    mods: Mods,
) -> usize {
    let Some(scope) = knobs.get(index) else {
        return 0;
    };
    let knob = &scope.knob;
    if !condition_holds(knob.condition.as_ref(), runner.props) {
        return 0;
    }
    fire_knob(runner, knob, direction, mods);
    let read_back = driven.in_range(scope.first, scope.end);
    runner.after_event(read_back);
    1
}

/// Repeats while the button is held and the user has not dragged.
pub fn tick(
    runner: &mut Runner,
    knobs: &[KnobScope],
    driven: &Driven,
    drag: &mut Drag,
    mods: Mods,
    dt: f64,
) -> usize {
    let Some(scope) = knobs.get(drag.knob) else {
        return 0;
    };
    let knob = &scope.knob;
    if drag.has_dragged || !condition_holds(knob.condition.as_ref(), runner.props) {
        return 0;
    }
    let mut fired = 0;
    if knob.interval_sec <= 0.0 {
        fire_knob(runner, knob, drag.direction, mods);
        fired += 1;
    } else {
        drag.repeat_time += dt;
        while drag.repeat_time > knob.interval_sec {
            drag.repeat_time -= knob.interval_sec;
            fire_knob(runner, knob, drag.direction, mods);
            fired += 1;
        }
    }
    if fired > 0 {
        let read_back = knobs
            .get(drag.knob)
            .map(|s| driven.in_range(s.first, s.end))
            .unwrap_or_default();
        runner.after_event(read_back);
    }
    fired
}

/// Release: a knob click fires once (the drag already fired its steps) and the
/// `<release>` list always runs.
pub fn release(
    runner: &mut Runner,
    knobs: &[KnobScope],
    driven: &Driven,
    drag: &Drag,
    mods: Mods,
) -> Vec<(Binding, Outcome)> {
    let Some(scope) = knobs.get(drag.knob) else {
        return Vec::new();
    };
    let knob = &scope.knob;
    if !condition_holds(knob.condition.as_ref(), runner.props) {
        return Vec::new();
    }
    if !drag.has_dragged {
        fire_knob(runner, knob, drag.direction, mods);
    }
    runner.fire(&knob.release, None, &[]);
    let read_back = driven.in_range(scope.first, scope.end);
    runner.after_event(read_back);
    log::info!(
        "knob: released ({}), {} bindings fired",
        if drag.has_dragged {
            "dragged"
        } else {
            "clicked"
        },
        runner.fired.len()
    );
    runner.take_fired()
}

/// Repeats a `<pick>` that is `<repeatable>` while the button is held.
///
/// FG's `PickCallback::update`: the first repeat comes after ~2 intervals
/// (`_repeatTime` starts one interval in the past), then one per interval.
#[allow(clippy::too_many_arguments)]
pub fn tick_pick(
    runner: &mut Runner,
    picks: &[PickScope],
    driven: &Driven,
    index: usize,
    button: u32,
    repeat_time: &mut f64,
    interval: f64,
    dt: f64,
) -> usize {
    let Some(scope) = picks.get(index) else {
        return 0;
    };
    let pick = &scope.pick;
    if !condition_holds(pick.condition.as_ref(), runner.props) {
        return 0;
    }
    *repeat_time += dt;
    let mut fired = 0;
    if interval <= 0.0 {
        for action in pick.actions.iter().filter(|a| a.button == button) {
            runner.fire(&action.press, None, &[]);
        }
        fired += 1;
    } else {
        while *repeat_time > interval {
            *repeat_time -= interval;
            for action in pick.actions.iter().filter(|a| a.button == button) {
                runner.fire(&action.press, None, &[]);
            }
            fired += 1;
        }
    }
    if fired > 0 {
        runner.after_event(driven.in_range(scope.first, scope.end));
    }
    fired
}

/// A `<pick>` release (`<mod-up>`).
pub fn release_pick(
    runner: &mut Runner,
    picks: &[PickScope],
    index: usize,
) -> Vec<(Binding, Outcome)> {
    let Some(scope) = picks.get(index) else {
        return Vec::new();
    };
    if !condition_holds(scope.pick.condition.as_ref(), runner.props) {
        return Vec::new();
    }
    runner.fire(&scope.pick.release, None, &[]);
    runner.take_fired()
}

/// Hover: fire the `<hovered>` bindings of the handle under the cursor and give
/// back the cursor name FG would use.
pub fn hover(
    runner: &mut Runner,
    picker: &Picker,
    picks: &[PickScope],
    knobs: &[KnobScope],
    target: usize,
    pos: (f64, f64),
) -> Option<String> {
    let args = vec![
        ("x".to_string(), pos.0.to_string()),
        ("y".to_string(), pos.1.to_string()),
    ];
    for handle in picker.handles_on(target) {
        match handle {
            Handle::Knob(index) => {
                let knob = &knobs.get(index)?.knob;
                if !knob.visible || !condition_holds(knob.condition.as_ref(), runner.props) {
                    continue;
                }
                if !knob.hover.is_empty() {
                    runner.fire(&knob.hover, None, &args);
                }
                return Some(knob_cursor(knob));
            }
            Handle::Pick(index) => {
                let pick = &picks.get(index)?.pick;
                if !pick.visible || !condition_holds(pick.condition.as_ref(), runner.props) {
                    continue;
                }
                if !pick.hover.is_empty() {
                    runner.fire(&pick.hover, None, &args);
                }
                return Some(pick.cursor.clone().unwrap_or_else(|| "hand".into()));
            }
        }
    }
    None
}

fn knob_cursor(knob: &Knob) -> String {
    knob.cursor.clone().unwrap_or_else(|| {
        match knob.drag_vertical {
            Some(true) => "drag-vertical".into(),
            Some(false) => "drag-horizontal".into(),
            // FG's default, set from `/sim/mouse/drag-alternate-axis`.
            None => "drag-horizontal".into(),
        }
    })
}

fn fire_knob(runner: &mut Runner, knob: &Knob, direction: i8, mods: Mods) {
    let (action, increase, decrease) = if mods.shift {
        (
            &knob.shift_action,
            &knob.shift_increase,
            &knob.shift_decrease,
        )
    } else {
        (&knob.action, &knob.increase, &knob.decrease)
    };
    // `<action>` runs with the transient offset (±1): `property-adjust` moves by
    // `factor` per step.
    runner.fire(action, Some(f64::from(direction)), &[]);
    if direction > 0 {
        runner.fire(increase, None, &[]);
    } else if direction < 0 {
        runner.fire(decrease, None, &[]);
    }
}

fn condition_holds(condition: Option<&fg_assets::anim::Cond>, props: &Tree) -> bool {
    condition.is_none_or(|c| fg_assets::anim::eval(c, props))
}

/// `/fdm/jsbsim/**` properties the animations of each XML subtree **read**.
///
/// A control is usually drawn at a value the physics computes (`...-pos` is a
/// JSBSim lag filter fed by the clicked input), so after an event those values
/// have to be asked back from the FDM. Computed once per model (it is a scan over
/// the ops of a handful of meshes).
#[derive(Clone, Debug, Default)]
pub struct Driven {
    ranges: Vec<(usize, usize, Vec<String>)>,
}

impl Driven {
    pub fn from_model(model: &fg_assets::live::LiveModel) -> Self {
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for scope in model.picks() {
            ranges.push((scope.first, scope.end));
        }
        for scope in model.knobs() {
            ranges.push((scope.first, scope.end));
        }
        ranges.sort_unstable();
        ranges.dedup();
        ranges.retain(|(first, end)| end > first);
        Self {
            ranges: ranges
                .into_iter()
                .map(|(first, end)| {
                    let paths = model.animated_paths_in_range(first, end);
                    (first, end, paths)
                })
                .collect(),
        }
    }

    /// Paths driven by the scope with this mesh range.
    pub fn in_range(&self, first: usize, end: usize) -> Vec<String> {
        self.ranges
            .iter()
            .find(|(f, e, _)| *f == first && *e == end)
            .map(|(_, _, paths)| paths.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_linear_filter_smooths_small_steps_and_passes_commands() {
        let mut classes = fg_sim::rates::Classes {
            levels: vec![Vec::new(); fg_sim::rates::LEVELS_HZ.len()],
            requested: Vec::new(),
        };
        // A needle at 8 Hz (slowest level) and a switch at 256 Hz.
        classes.levels[9] = vec!["gauges/needle".into()];
        classes.levels[0] = vec!["switches/sw".into()];
        let mut filter = VisualFilter::from_classes(&classes, 256);
        assert_eq!(filter.len(), 2);
        let needle = "/fdm/jsbsim/gauges/needle";
        let switch = "/fdm/jsbsim/switches/sw";
        let mut props = fg_scene::props::PropMap::new();
        // The needle sits at ~100 of its range: the command guard is relative to
        // the value, so a step of 1 unit (1%) must ramp and not be passed through.
        props.insert(
            needle.to_string(),
            fg_scene::props::PropValue::Number(100.0),
        );
        props.insert(switch.to_string(), fg_scene::props::PropValue::Number(0.0));
        filter.apply(&mut props, 1.0 / 60.0);
        // A small advance of the needle (1 unit out of ~100) is spread over frames.
        props.insert(
            needle.to_string(),
            fg_scene::props::PropValue::Number(101.0),
        );
        filter.apply(&mut props, 1.0 / 60.0);
        let shown = match props.get(needle) {
            Some(fg_scene::props::PropValue::Number(v)) => *v,
            other => panic!("{other:?}"),
        };
        assert!(
            shown > 100.0 && shown < 101.0,
            "needle should ramp, got {shown}"
        );
        // ... and keeps converging: the caller re-publishes the measured target
        // every frame, so the same value goes back into the map before applying.
        let mut last = shown;
        for _ in 0..20 {
            props.insert(
                needle.to_string(),
                fg_scene::props::PropValue::Number(101.0),
            );
            filter.apply(&mut props, 1.0 / 60.0);
            last = match props.get(needle) {
                Some(fg_scene::props::PropValue::Number(v)) => *v,
                other => panic!("{other:?}"),
            };
        }
        assert!(
            last > shown,
            "needle should keep moving ({last} vs {shown})"
        );
        // A switch step is a command: applied at once, no ramp.
        props.insert(switch.to_string(), fg_scene::props::PropValue::Number(1.0));
        filter.apply(&mut props, 1.0 / 60.0);
        assert_eq!(
            props.get(switch),
            Some(&fg_scene::props::PropValue::Number(1.0))
        );
    }
    use crate::pick::Picker;
    use fg_assets::anim::{Knob, Pick, PickAction};
    use fg_assets::live::{KnobScope, PickScope};
    use fg_scene::{Blend, Material, Mesh, Scene};

    fn panel() -> Scene {
        let mut scene = Scene::new();
        scene.push(Mesh {
            name: "sw".into(),
            positions: vec![
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [1.0, 1.0, 0.0],
                [-1.0, 1.0, 0.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Material::default(),
            texture: None,
            blend: Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
            night_color: Vec::new(),
        });
        scene
    }

    fn binding(xml: &str) -> Binding {
        let doc = roxmltree::Document::parse(xml).expect("xml");
        Binding::parse(doc.root_element()).expect("binding")
    }

    fn adjust(property: &str) -> Vec<Binding> {
        vec![binding(&format!(
            "<binding><command>property-adjust</command><property>{property}</property><factor>0.01</factor></binding>"
        ))]
    }

    fn pick_scope(path: &str) -> PickScope {
        PickScope {
            first: 0,
            end: usize::MAX,
            pick: Pick {
                objects: vec!["sw".into()],
                visible: true,
                condition: None,
                actions: vec![PickAction {
                    button: 0,
                    repeatable: false,
                    interval_sec: 0.1,
                    press: vec![binding(&format!(
                        "<binding><command>property-assign</command><property>{path}</property><value>1</value></binding>"
                    ))],
                }],
                release: Vec::new(),
                hover: Vec::new(),
                cursor: None,
            },
        }
    }

    fn knob_scope(knob: Knob) -> KnobScope {
        KnobScope {
            first: 0,
            end: usize::MAX,
            knob: Knob {
                objects: vec!["sw".into()],
                visible: true,
                ..knob
            },
        }
    }

    fn hit(picker: &Picker, scene: &Scene) -> usize {
        picker
            .hit(
                scene,
                &[],
                &[true],
                glam::Mat4::IDENTITY,
                glam::Vec3::new(0.0, 0.0, 5.0),
                glam::Vec3::new(0.0, 0.0, -1.0),
            )
            .expect("hit")
    }

    #[test]
    fn the_first_handle_that_accepts_the_button_wins() {
        let scene = panel();
        let picks = vec![
            pick_scope("/controls/first"),
            pick_scope("/controls/second"),
        ];
        let knobs: Vec<KnobScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let pressed = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods::default(),
            (0.0, 0.0),
        );
        // Load order is walked backwards: the later "file" is the deepest.
        assert!(matches!(pressed, Pressed::Pick { pick: 1 }));
        assert_eq!(runner.number("/controls/second"), 1.0);
        assert_eq!(runner.number("/controls/first"), 0.0);
    }

    #[test]
    fn a_knob_click_steps_once_on_release() {
        let scene = panel();
        let knob = Knob {
            action: adjust("/aau/pin"),
            ..Knob::default()
        };
        let knobs = vec![knob_scope(knob)];
        let picks: Vec<PickScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        props.set("/aau/pin", fg_props::PropValue::Float(30.0));
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let Pressed::Drag(drag) = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods::default(),
            (100.0, 100.0),
        ) else {
            panic!("expected a knob");
        };
        // No motion: a click. It fires on release, once, with offset +1.
        release(&mut runner, &knobs, &driven, &drag, Mods::default());
        assert!((runner.number("/aau/pin") - 30.01).abs() < 1e-9);
    }

    #[test]
    fn a_knob_drag_steps_every_drag_scale_pixels() {
        let scene = panel();
        let knob = Knob {
            action: adjust("/aau/pin"),
            drag_scale_px: 10.0,
            ..Knob::default()
        };
        let knobs = vec![knob_scope(knob)];
        let picks: Vec<PickScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        props.set("/aau/pin", fg_props::PropValue::Float(30.0));
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let Pressed::Drag(mut drag) = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods::default(),
            (100.0, 100.0),
        ) else {
            panic!("expected a knob");
        };
        // 2 px: inside the dead zone, nothing happens.
        assert_eq!(
            drag_moved(
                &mut runner,
                &knobs,
                &driven,
                &mut drag,
                Mods::default(),
                (102.0, 100.0),
                1.0
            ),
            0
        );
        // 14 px total: past the threshold, one step (10 px per step).
        assert_eq!(
            drag_moved(
                &mut runner,
                &knobs,
                &driven,
                &mut drag,
                Mods::default(),
                (114.0, 100.0),
                1.0
            ),
            1
        );
        assert!((runner.number("/aau/pin") - 30.01).abs() < 1e-9);
        // Dragging left decreases.
        assert_eq!(
            drag_moved(
                &mut runner,
                &knobs,
                &driven,
                &mut drag,
                Mods::default(),
                (94.0, 100.0),
                1.0
            ),
            1
        );
        assert!((runner.number("/aau/pin") - 30.0).abs() < 1e-9);
        // A drag does not also fire on release.
        release(&mut runner, &knobs, &driven, &drag, Mods::default());
        assert!((runner.number("/aau/pin") - 30.0).abs() < 1e-9);
    }

    #[test]
    fn a_held_knob_repeats_like_flightgear() {
        // FG starts the repeat clock one interval in the past and fires when it
        // passes one interval: with `interval-sec = 0.1` the first step comes
        // after ~2 ticks, then one per tick.
        let scene = panel();
        let knob = Knob {
            action: adjust("/knob"),
            interval_sec: 0.1,
            ..Knob::default()
        };
        let knobs = vec![knob_scope(knob)];
        let picks: Vec<PickScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let Pressed::Drag(mut drag) = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods::default(),
            (0.0, 0.0),
        ) else {
            panic!("expected a knob");
        };
        let mut fired = 0;
        // 0.5 s of frames at 60 Hz.
        for _ in 0..30 {
            fired += tick(
                &mut runner,
                &knobs,
                &driven,
                &mut drag,
                Mods::default(),
                1.0 / 60.0,
            );
        }
        // 0.5 s at 60 Hz with the delayed first step: three steps.
        assert_eq!(fired, 3, "steps fired while held");
        assert!((runner.number("/knob") - 0.03).abs() < 1e-9);
    }

    #[test]
    fn a_repeatable_pick_fires_while_held() {
        let scene = panel();
        let mut scope = pick_scope("/controls/repeat");
        let action = &mut scope.pick.actions[0];
        action.repeatable = true;
        action.interval_sec = 0.1;
        action.press = vec![binding(
            "<binding><command>property-adjust</command><property>/counter</property><step>1</step></binding>",
        )];
        let picks = vec![scope];
        let knobs: Vec<KnobScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let Pressed::Pick { pick } = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods::default(),
            (0.0, 0.0),
        ) else {
            panic!("expected a pick");
        };
        // The press itself fires once.
        assert_eq!(runner.number("/counter"), 1.0);
        let mut repeat_time = -0.1;
        let mut fired = 0;
        for _ in 0..30 {
            fired += tick_pick(
                &mut runner,
                &picks,
                &driven,
                pick,
                0,
                &mut repeat_time,
                0.1,
                1.0 / 60.0,
            );
        }
        // Same delayed first step as the knob (FG's anti-bobble).
        assert_eq!(fired, 3, "repeats while held");
        assert_eq!(runner.number("/counter"), 4.0);
    }

    #[test]
    fn shift_uses_the_second_binding_list() {
        let scene = panel();
        let knob = Knob {
            action: adjust("/fine"),
            shift_action: {
                let mut list = adjust("/coarse");
                list.extend(adjust("/coarse"));
                list
            },
            ..Knob::default()
        };
        let knobs = vec![knob_scope(knob)];
        let picks: Vec<PickScope> = Vec::new();
        let picker = Picker::build(&scene, &picks, &knobs);
        let target = hit(&picker, &scene);
        let mut props = Tree::new();
        let mut nasal = None;
        let driven = Driven::default();
        let mut runner = Runner::new(&mut props, &mut nasal, Physics::default());
        let Pressed::Drag(drag) = press(
            &mut runner,
            &picker,
            &picks,
            &knobs,
            &driven,
            target,
            0,
            Mods {
                shift: true,
                alt: false,
            },
            (0.0, 0.0),
        ) else {
            panic!("expected a knob");
        };
        release(
            &mut runner,
            &knobs,
            &driven,
            &drag,
            Mods {
                shift: true,
                alt: false,
            },
        );
        // The shifted list has the binding twice (the "repeat" default).
        assert!((runner.number("/coarse") - 0.02).abs() < 1e-9);
        assert_eq!(runner.number("/fine"), 0.0);
    }
}
