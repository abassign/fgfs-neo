//! Subset of FlightGear's XML animations evaluated at load time (F2).
//!
//! Supported: `translate`, `rotate`, `select`, with `<condition>` and the
//! property/factor/offset/min/max semantics used by SimGear. Materials,
//! textures, spin (rate integration) and interpolation tables are later.
//!
//! The model is already in FG coordinates (X backward, Y right, Z up), so
//! centers and axes from the XML can be used directly.

use std::collections::HashSet;

use fg_props::Tree;
use fg_scene::Scene;
use fg_scene::props::PropValue;
use fg_scene::props::normalize_path;
use glam::{Mat4, Vec3};
use roxmltree::Node;

#[derive(Clone, Debug)]
pub struct Animations {
    ops: Vec<Op>,
    picks: Vec<Pick>,
    knobs: Vec<Knob>,
}

/// One `<pick>`: an object you can click, and what the click does.
///
/// FlightGear builds a `SGPickAnimation` per node (`SGPickAnimation.cxx`): a set
/// of object names, an optional `<condition>`, and one `<action>` per mouse
/// button with a list of `<binding>`s - the very same `<binding>` elements the
/// menus use (`<command>` + arguments), so clicking a switch runs an FG command
/// and the command writes a property (often `/fdm/jsbsim/...`).
#[derive(Clone, Debug)]
pub struct Pick {
    /// Objects that receive the click (normalized names).
    pub objects: Vec<String>,
    /// `<visible>` (default true): the pick reacts to the mouse.
    pub visible: bool,
    pub condition: Option<Cond>,
    /// One entry per `<action>` (mouse button).
    pub actions: Vec<PickAction>,
    /// `<mod-up>`: fired on button release (FG: `_bindingsUp`).
    pub release: Vec<crate::menu::Binding>,
    /// `<hovered>`: fired while the cursor is on the object, with `x`/`y`.
    pub hover: Vec<crate::menu::Binding>,
    /// `<cursor>`: the mouse cursor FG would show.
    pub cursor: Option<String>,
}

/// One `<knob>`/`<slider>`: a control you **drag** (or turn with the wheel).
///
/// SimGear uses one callback for both (`KnobSliderPickCallback`,
/// `SGPickAnimation.cxx`); the animation type only decides the *visual* part,
/// which our `<rotate>`/`<spin>` evaluation already covers. The semantics that
/// matter here:
///
/// * buttons: 0 (left) or wheel-up (3) increase, 1 (middle) or wheel-down (4)
///   decrease, Alt+left behaves like the middle button;
/// * a **click** (press and release without dragging) fires once on release,
///   a **drag** fires one step every `drag-scale-px` pixels;
/// * the `<action>` list is fired with a transient offset (±1), so
///   `property-adjust` moves by `factor` per step (0.01 on the G91 gauges);
/// * `<shift-*>` lists replace the normal ones, or - when only `<shift-repeat>`
///   is given - the normal list is repeated N times (default 10);
/// * `<interval-sec>` repeats while held and not dragged; `<release>` and
///   `<hovered>` fire on release and on hover (with `x`/`y` window coords).
#[derive(Clone, Debug, Default)]
pub struct Knob {
    pub objects: Vec<String>,
    pub visible: bool,
    pub condition: Option<Cond>,
    pub action: Vec<crate::menu::Binding>,
    pub increase: Vec<crate::menu::Binding>,
    pub decrease: Vec<crate::menu::Binding>,
    pub release: Vec<crate::menu::Binding>,
    pub hover: Vec<crate::menu::Binding>,
    pub shift_action: Vec<crate::menu::Binding>,
    pub shift_increase: Vec<crate::menu::Binding>,
    pub shift_decrease: Vec<crate::menu::Binding>,
    /// `<drag-scale-px>`: pixels per step (FG default 10).
    pub drag_scale_px: f64,
    /// `<drag-direction>`: `vertical` when true, `horizontal` when false, and
    /// `None` means "the user's default" (horizontal, as in FG).
    pub drag_vertical: Option<bool>,
    /// `<cursor>`: name FG would use; see `interact::cursor_for`.
    pub cursor: Option<String>,
    /// `<interval-sec>`: repeat period while the button is held.
    pub interval_sec: f64,
}

/// One `<action>` inside a `<pick>`.
#[derive(Clone, Debug)]
pub struct PickAction {
    /// `<button>`: 0 = left, 1 = middle, 2 = right (osgGA numbering).
    pub button: u32,
    /// `<repeatable>`: keep firing while the button is held.
    pub repeatable: bool,
    /// `<interval-sec>` between repeats (FG default 0.1).
    pub interval_sec: f64,
    /// Bindings fired on press (FG also has release/hover bindings; the
    /// aircraft we fly use press bindings only so far).
    pub press: Vec<crate::menu::Binding>,
}

#[derive(Clone, Debug)]
pub enum Op {
    Translate(Motion),
    Rotate(Motion),
    /// Continuous rotation: the value is an **RPM** (`rate = value / 60`
    /// revolutions per second, SimGear `SpinAnimCallback`), so it must be
    /// integrated over time instead of evaluated like `rotate`.
    Spin(Spin),
    Select(Select),
    /// `<material>`: transparency/emission/diffuse driven by properties.
    Material(Material),
    /// `<scale>`: per-axis scale from a property (chute packs, hatches, ...).
    Scale(Scale),
    /// `<noshadow>`: the objects do not cast shadows (still drawn normally).
    NoShadow(Select),
    /// `<locked-track>`: l'oggetto ruota per puntare a un altro oggetto
    /// (freno aria, hook delle stive): risolto al secondo passaggio.
    LockedTrack(Box<LockedTrack>),
    /// `<dist-scale>`: scala uniforme in funzione della distanza dall'occhio.
    DistScale(Box<DistScale>),
    /// `textranslate`/`texrotate`: UV animate (quadranti, tamburi, aghi).
    Tex(Box<Tex>),
}

/// `SGTextranslateAnimation` / `SGTexRotateAnimation`: trasformano le **UV**
/// dell'oggetto. Unità: `factor` in unità di texture per unità di proprietà
/// (per la rotazione: gradi per unità).
#[derive(Clone, Debug)]
pub struct Tex {
    objects: Vec<String>,
    property: Option<String>,
    /// traslazione: u/v
    factor: [f64; 2],
    offset: [f64; 2],
    /// rotazione: gradi per unità e centro (u, v)
    rotate: bool,
    factor_deg: f64,
    center: [f32; 2],
    condition: Option<Cond>,
}

impl Tex {
    /// Applica la trasformazione alla posa (UV in 0..1).
    pub fn apply(&self, props: &Tree, pose: &mut fg_scene::MeshPose) {
        if let Some(cond) = &self.condition {
            if !eval(cond, props) {
                return;
            }
        }
        let raw = self
            .property
            .as_deref()
            .map_or(0.0, |p| props.get_number(p, 0.0));
        if self.rotate {
            pose.uv_rotate_deg = (raw * self.factor_deg) as f32;
            pose.uv_center = self.center;
        } else {
            pose.uv_offset = [
                (raw * self.factor[0] + self.offset[0]) as f32,
                (raw * self.factor[1] + self.offset[1]) as f32,
            ];
        }
    }
}

#[derive(Clone, Debug)]
pub struct Scale {
    objects: Vec<String>,
    property: Option<String>,
    offset: f64,
    /// Per-axis factor/offset and clamp (`x-factor`, `x-offset`, `x-min`, ...).
    axis_factor: [f64; 3],
    axis_offset: [f64; 3],
    axis_min: [f64; 3],
    axis_max: [f64; 3],
    /// Optional `<interpolation>` table applied to the property value.
    table: Option<Interp>,
    center: Vec3,
    condition: Option<Cond>,
}

/// `<interpolation><entry><ind>x</ind><dep>y</dep></entry>...`
#[derive(Clone, Debug)]
pub struct Interp {
    entries: Vec<(f64, f64)>,
}

impl Interp {
    fn parse(node: Node<'_, '_>) -> Option<Self> {
        let table = child(node, "interpolation")?;
        let entries: Vec<(f64, f64)> = table
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("entry"))
            .filter_map(|e| {
                let ind = number(e, "ind", f64::NAN);
                let dep = number(e, "dep", f64::NAN);
                (!ind.is_nan() && !dep.is_nan()).then_some((ind, dep))
            })
            .collect();
        (entries.len() >= 2).then_some(Self { entries })
    }

    pub fn eval(&self, x: f64) -> f64 {
        let first = self.entries[0];
        if x <= first.0 {
            return first.1;
        }
        for pair in self.entries.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            if x <= x1 {
                let t = if (x1 - x0).abs() < 1e-12 {
                    0.0
                } else {
                    (x - x0) / (x1 - x0)
                };
                return y0 + (y1 - y0) * t;
            }
        }
        self.entries.last().map_or(first.1, |e| e.1)
    }
}

/// Material animation: the values *replace* the ones of the AC3D material.
#[derive(Clone, Debug)]
pub struct Material {
    objects: Vec<String>,
    condition: Option<Cond>,
    transparency: Option<Alpha>,
    emission: Option<Color>,
    diffuse: Option<Color>,
    ambient: Option<Color>,
    specular: Option<Color>,
    /// `<texture>`/`<texture-prop>`: the object's texture is **replaced**.
    /// This is how FG liveries work in the model XML:
    ///
    /// ```xml
    /// <animation>
    ///   <type>material</type>
    ///   <object-name>Fuselage</object-name>
    ///   <property-base>sim/model/livery/</property-base>
    ///   <texture-prop>texture</texture-prop>
    ///   <texture>fuselage.png</texture>
    /// </animation>
    /// ```
    ///
    /// (SimGear `SGMaterialAnimation`: `<property-base>` is relative to the
    /// model root, the value is a path searched from the model's own folder).
    texture: Option<TextureRef>,
}

/// The texture an object must use, from a `<texture>`/`<texture-prop>` pair.
#[derive(Clone, Debug)]
pub struct TextureRef {
    /// Property holding the file name (already joined with `<property-base>`).
    prop: Option<String>,
    /// Literal file name, used when the property is absent or empty.
    file: Option<String>,
}

impl TextureRef {
    /// File name to load: the property wins (FG keeps the value there), the
    /// literal `<texture>` is the fallback.
    pub fn name(&self, props: &Tree) -> Option<String> {
        if let Some(prop) = &self.prop {
            let text = props.get_text(prop);
            if let Some(text) = text {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
        self.file.clone()
    }
}

impl Material {
    /// Texture override of this animation, with its objects and condition.
    pub fn texture_override(&self, props: &Tree) -> Option<(Vec<String>, String)> {
        self.texture_anim()?
            .file(props)
            .map(|f| (self.objects.clone(), f))
    }

    /// The override as a standalone value: the loader pairs it with the folder
    /// of the XML it came from (nested `<model><path>` files resolve
    /// `<texture>` relative to their own directory).
    pub fn texture_anim(&self) -> Option<TextureAnim> {
        Some(TextureAnim {
            objects: self.objects.clone(),
            texture: self.texture.clone()?,
            condition: self.condition.clone(),
        })
    }
}

/// A texture override plus its `<condition>`, independent of the XML file.
#[derive(Clone, Debug)]
pub struct TextureAnim {
    pub objects: Vec<String>,
    pub texture: TextureRef,
    pub condition: Option<Cond>,
}

impl TextureAnim {
    /// File name to load, or `None` when the condition does not hold.
    pub fn file(&self, props: &Tree) -> Option<String> {
        if let Some(cond) = &self.condition {
            if !eval(cond, props) {
                return None;
            }
        }
        self.texture.name(props)
    }
}

#[derive(Clone, Debug)]
struct Color {
    rgb: [f64; 3],
    factor_prop: Option<String>,
    factor: f64,
    /// `<red-prop>`/`<green-prop>`/`<blue-prop>`: FG replaces that channel's
    /// constant with the **value of a property** (times `<factor>`). The G91's
    /// panels are exactly this:
    ///
    /// ```xml
    /// <emission>
    ///   <red-prop>sim/G91/re_emit/gauge_red_light</red-prop>
    ///   <green>0.0</green>
    ///   <blue-prop>sim/G91/re_emit/gauge_UV_light_on_red_light</blue-prop>
    ///   <factor>0.07</factor>
    /// </emission>
    /// ```
    ///
    /// Ignoring them (and defaulting the missing channels to 1.0) made the whole
    /// instrument panel emit a **constant magenta** — the glow that ate the
    /// cockpit at night while the Nasal had every one of those properties at 0.
    channel_props: Box<[Option<String>; 3]>,
}

#[derive(Clone, Debug)]
struct Alpha {
    alpha: f64,
    factor_prop: Option<String>,
    factor: f64,
}

#[derive(Clone, Debug)]
pub struct Spin {
    objects: Vec<String>,
    property: Option<String>,
    factor: f64,
    offset: f64,
    min: f64,
    max: f64,
    /// See [`Motion::table`]: same `read_value()` semantics in `spin`.
    table: Option<Interp>,
    center: Vec3,
    axis: Vec3,
    condition: Option<Cond>,
}

#[derive(Clone, Debug)]
pub struct Motion {
    objects: Vec<String>,
    property: Option<String>,
    factor: f64,
    offset: f64,
    min: f64,
    max: f64,
    /// `<interpolation>` table. When present SimGear uses it **instead of**
    /// factor/offset/min/max (`read_value()` in `animation.cxx`): the property
    /// value is the input and the table gives the output directly.
    table: Option<Interp>,
    center: Vec3,
    axis: Vec3,
    condition: Option<Cond>,
}

impl Motion {
    /// Animation value for the current properties, with SimGear's semantics.
    pub fn value(&self, props: &Tree) -> f64 {
        let raw = match &self.property {
            Some(path) => props.get_number(path, 0.0),
            None => 0.0,
        };
        match &self.table {
            Some(table) => table.eval(raw),
            None => (raw * self.factor + self.offset).clamp(self.min, self.max),
        }
    }
}

/// `<locked-track>`: ruota l'oggetto attorno a `lock_axis` (per `center`) perché
/// `track_axis` punti al `target_center` dell'oggetto `target`.
///
/// Porting semplificato di `SGTrackToAnimation` (`simgear/scene/model/`):
/// manca solo la parte "a forbice" (`root-length`/`slave-name`, 2 DOF), che
/// negli aerei civili non compare; con `slave-name` resta la rotazione del
/// solo oggetto principale.
#[derive(Clone, Debug)]
pub struct LockedTrack {
    objects: Vec<String>,
    target: String,
    center: Vec3,
    target_center: Vec3,
    lock_axis: Vec3,
    track_axis: Vec3,
    /// se presente, il nome dell'oggetto "slave" (2 DOF): non implementato
    slave: Option<String>,
    condition: Option<Cond>,
}

/// `<dist-scale>`: scala uniforme in funzione della distanza dall'occhio
/// (`SGDistScaleAnimation` di animation.cxx): `factor * dist + offset`,
/// limitata a `[min, max]` e applicata attorno a `center`.
#[derive(Clone, Debug)]
pub struct DistScale {
    objects: Vec<String>,
    center: Vec3,
    factor: f64,
    offset: f64,
    min: f64,
    max: f64,
    condition: Option<Cond>,
}

impl LockedTrack {
    /// Posizione del target nello spazio del modello, dato il centro del
    /// target e la matrice del suo oggetto.
    pub fn target_point(&self, target_model: &Mat4) -> Vec3 {
        target_model.transform_point3(self.target_center)
    }

    /// Rotazione che porta `track_axis` verso `target` (spazio modello).
    pub fn matrix_for(&self, target_point: Vec3, props: &Tree) -> Option<Mat4> {
        if let Some(cond) = &self.condition {
            if !eval(cond, props) {
                return None;
            }
        }
        if self.lock_axis.length_squared() < 1e-20 || self.track_axis.length_squared() < 1e-20 {
            return None;
        }
        let lock = self.lock_axis.normalize();
        let track = self.track_axis.normalize();
        let dir = target_point - self.center;
        // componente perpendicolare all'asse di rotazione
        let dir = dir - lock * lock.dot(dir);
        let up = lock.cross(track);
        if up.length_squared() < 1e-20 {
            return None;
        }
        let angle = dir.dot(up).atan2(dir.dot(track));
        let r = Mat4::from_axis_angle(lock, angle);
        Some(Mat4::from_translation(self.center) * r * Mat4::from_translation(-self.center))
    }

    pub fn target_name(&self) -> &str {
        &self.target
    }

    /// Oggetto "slave" della variante a 2 DOF (non implementata: serve solo
    /// per il log, come in FG quando la parte slave non c'è).
    pub fn slave_name(&self) -> Option<&str> {
        self.slave.as_deref()
    }
}

impl DistScale {
    /// Fattore di scala per una distanza occhio→centro (già in spazio modello).
    pub fn scale_for(&self, eye: Vec3, props: &Tree) -> Option<f32> {
        if let Some(cond) = &self.condition {
            if !eval(cond, props) {
                return None;
            }
        }
        let d = (self.center - eye).length() as f64;
        let s = (self.factor * d + self.offset).clamp(self.min, self.max);
        Some(s as f32)
    }

    pub fn matrix_for(&self, eye: Vec3, props: &Tree) -> Option<Mat4> {
        let s = self.scale_for(eye, props)?;
        Some(
            Mat4::from_translation(self.center)
                * Mat4::from_scale(Vec3::splat(s))
                * Mat4::from_translation(-self.center),
        )
    }
}

#[derive(Clone, Debug)]
pub struct Select {
    objects: Vec<String>,
    condition: Option<Cond>,
}

#[derive(Clone, Debug)]
pub enum Cond {
    Eq(String, PropValue),
    Ne(String, PropValue),
    Gt(String, PropValue),
    Ge(String, PropValue),
    Lt(String, PropValue),
    Le(String, PropValue),
    Truthy(String),
    And(Vec<Cond>),
    Or(Vec<Cond>),
    Not(Box<Cond>),
}

impl Cond {
    /// Proprietà lette da questa condizione (per la diagnostica dei gate).
    pub fn paths(&self, out: &mut Vec<String>) {
        match self {
            Cond::Eq(p, _)
            | Cond::Ne(p, _)
            | Cond::Gt(p, _)
            | Cond::Ge(p, _)
            | Cond::Lt(p, _)
            | Cond::Le(p, _)
            | Cond::Truthy(p) => out.push(p.clone()),
            Cond::And(v) | Cond::Or(v) => v.iter().for_each(|c| c.paths(out)),
            Cond::Not(c) => c.paths(out),
        }
    }
}

impl Animations {
    /// Ogni proprietà che compare in una `<condition>` (animazioni e gate).
    pub fn condition_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        for op in &self.ops {
            if let Some(c) = op.condition() {
                c.paths(&mut out);
            }
        }
        out
    }

    pub fn parse(root: Node<'_, '_>) -> Self {
        let mut ops = Vec::new();
        // Count the types we knowingly do not evaluate (one debug line per
        // XML, not per animation): useful when a part stays in its rest pose.
        let mut unsupported: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let anims: Vec<Node<'_, '_>> = root
            .descendants()
            .filter(|n| n.is_element() && n.has_tag_name("animation"))
            .collect();

        // `<animation><name>X</name><object-name>a</object-name>...` defines a
        // named group; later animations address it with `<object-name>X</object-name>`.
        let mut groups: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for anim in &anims {
            if let Some(name) = text(*anim, "name") {
                let members = object_names(*anim);
                if !members.is_empty() {
                    groups.insert(normalize_name(&name), members);
                }
            }
        }

        let mut picks: Vec<Pick> = Vec::new();
        let mut knobs: Vec<Knob> = Vec::new();
        for anim in anims {
            let ty = text(anim, "type").unwrap_or_default();
            match ty.as_str() {
                "translate" => {
                    if let Some(m) = parse_motion(anim, "-m") {
                        ops.push(Op::Translate(m));
                    }
                }
                "rotate" => {
                    if let Some(m) = parse_motion(anim, "-deg") {
                        ops.push(Op::Rotate(m));
                    }
                }
                "select" => {
                    let objects = object_names(anim);
                    if !objects.is_empty() {
                        ops.push(Op::Select(Select {
                            objects,
                            condition: parse_condition(anim),
                        }));
                    }
                }
                "material" => {
                    if let Some(m) = parse_material(anim) {
                        ops.push(Op::Material(m));
                    }
                }
                "spin" => {
                    if let Some(m) = parse_motion(anim, "-deg") {
                        ops.push(Op::Spin(Spin {
                            objects: m.objects,
                            property: m.property,
                            factor: m.factor,
                            offset: m.offset,
                            min: m.min,
                            max: m.max,
                            table: m.table,
                            center: m.center,
                            axis: m.axis,
                            condition: m.condition,
                        }));
                    }
                }
                "scale" => {
                    if let Some(m) = parse_scale(anim) {
                        ops.push(Op::Scale(m));
                    }
                }
                "locked-track" => {
                    if let Some(lt) = parse_locked_track(anim) {
                        ops.push(Op::LockedTrack(Box::new(lt)));
                    }
                }
                "textranslate" | "texrotate" => {
                    if let Some(t) = parse_tex(anim, ty == "texrotate") {
                        ops.push(Op::Tex(Box::new(t)));
                    }
                }
                "dist-scale" => {
                    if let Some(ds) = parse_dist_scale(anim) {
                        ops.push(Op::DistScale(Box::new(ds)));
                    }
                }
                "noshadow" => {
                    let objects = object_names(anim);
                    if !objects.is_empty() {
                        ops.push(Op::NoShadow(Select {
                            objects,
                            condition: None,
                        }));
                    }
                }
                "pick" => {
                    if let Some(p) = parse_pick(anim) {
                        picks.push(p);
                    }
                }
                // Knobs and sliders share SimGear's `KnobSliderPickCallback`.
                "knob" | "slider" => {
                    if let Some(k) = parse_knob(anim) {
                        knobs.push(k);
                    }
                }
                // Known FG animation types that are not implemented yet:
                // - light/billboard: need the effects/bloom pipeline (F3);
                // - texture/tex*: LOD and texture swaps.
                "light" | "billboard" | "texture" | "timed" | "textrapezoid" | "texmultiple" => {
                    *unsupported.entry(ty).or_default() += 1;
                }
                "" => {}
                // Un tipo che non conosciamo si dichiara: un `<type>` scritto
                // male (o non implementato) non deve sparire in silenzio.
                other => *unsupported.entry(other.to_string()).or_default() += 1,
            }
        }
        if !unsupported.is_empty() {
            // Visibile di default: sono le animazioni che *non* muovono niente
            // (prima lone loggavamo a debug e il buco restava invisibile).
            log::info!("animazioni non valutate: {unsupported:?}");
        }
        // Resolve named groups into their member objects (same for picks).
        for p in &mut picks {
            p.objects = expand_names(p.objects.clone(), &groups);
        }
        // Resolve named groups into their member objects.
        for op in &mut ops {
            let names = op.objects_mut().clone();
            *op.objects_mut() = expand_names(names, &groups);
        }
        Self { ops, picks, knobs }
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The parsed operations, in document order.
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// Clickable objects declared by this XML (see [`Pick`]).
    pub fn picks(&self) -> &[Pick] {
        &self.picks
    }

    /// Draggable controls declared by this XML (see [`Knob`]).
    pub fn knobs(&self) -> &[Knob] {
        &self.knobs
    }

    /// This file's animations **plus** the ones inherited from the container
    /// XMLs above it.
    ///
    /// FG attaches an animation to the node group of the file that declares it,
    /// and its `<object-name>`s match geometry anywhere in that subtree. Aircraft
    /// like the G91 therefore put a whole switch's `<pick>` in a file that holds
    /// only `<model>` children and no geometry of its own
    /// (`Switchs_Lights/sw_generator.xml`): applying a file's animations only
    /// when it also loads an `.ac` dropped them (C101).
    pub fn with_inherited(&self, inherited: &[Op]) -> Animations {
        if inherited.is_empty() {
            return self.clone();
        }
        let mut ops = inherited.to_vec();
        ops.extend(self.ops.iter().cloned());
        Animations {
            ops,
            picks: self.picks.clone(),
            knobs: self.knobs.clone(),
        }
    }

    /// Texture overrides declared by material animations (`<texture>` /
    /// `<texture-prop>`), see [`texture_overrides`].
    pub fn texture_overrides(&self, props: &Tree) -> Vec<(Vec<String>, String)> {
        texture_overrides(&self.ops, props)
    }

    /// The same overrides as standalone values (each one keeps its condition),
    /// so the loader can resolve them from the right directory.
    pub fn texture_anims(&self) -> Vec<TextureAnim> {
        self.ops
            .iter()
            .filter_map(|op| match op {
                Op::Material(m) => m.texture_anim(),
                _ => None,
            })
            .collect()
    }

    /// Apply all operations to the scene (object meshes, local coordinates).
    pub fn apply(&self, scene: &mut Scene, props: &Tree) {
        if self.ops.is_empty() {
            return;
        }
        let mut hidden: HashSet<String> = HashSet::new();
        let mut applied = 0usize;
        for op in &self.ops {
            match op {
                Op::Select(sel) => {
                    if let Some(cond) = &sel.condition {
                        if !eval(cond, props) {
                            hidden.extend(sel.objects.iter().cloned());
                        }
                    }
                }
                // risolte al secondo passaggio (o senza effetto in statico)
                Op::LockedTrack(_) | Op::DistScale(_) => {}
                // UV animate: si applicano nella posa (bake: valore iniziale)
                Op::Tex(t) => {
                    // scena statica: la trasformazione UV si **cuoce** nelle UV
                    let mut pose = fg_scene::MeshPose::default();
                    t.apply(props, &mut pose);
                    for mesh in &mut scene.meshes {
                        let name = normalize_name(&mesh.name);
                        if !t.objects.iter().any(|o| normalize_name(o) == name) {
                            continue;
                        }
                        let c = pose.uv_center;
                        let (cos, sin) = (
                            pose.uv_rotate_deg.to_radians().cos(),
                            pose.uv_rotate_deg.to_radians().sin(),
                        );
                        for uv in &mut mesh.uvs {
                            let mut p = [uv[0], uv[1]];
                            if pose.uv_rotate_deg != 0.0 {
                                let d = [p[0] - c[0], p[1] - c[1]];
                                p = [
                                    d[0] * cos - d[1] * sin + c[0],
                                    d[0] * sin + d[1] * cos + c[1],
                                ];
                            }
                            *uv = [p[0] + pose.uv_offset[0], p[1] + pose.uv_offset[1]];
                        }
                    }
                }
                // Spin needs the elapsed time: baked scenes start at angle 0.
                Op::Spin(_) => {}
                Op::NoShadow(sel) => {
                    for mesh in &mut scene.meshes {
                        let name = normalize_name(&mesh.name);
                        if sel.objects.iter().any(|o| normalize_name(o) == name) {
                            mesh.casts_shadow = false;
                        }
                    }
                }
                Op::Scale(scale) => {
                    let Some(matrix) = op.matrix(props) else {
                        continue;
                    };
                    for mesh in &mut scene.meshes {
                        let name = normalize_name(&mesh.name);
                        if scale.objects.iter().any(|o| normalize_name(o) == name) {
                            transform_mesh(mesh, &matrix);
                            applied += 1;
                        }
                    }
                }
                Op::Material(mat) => {
                    let Some(pose) = mat.pose(props) else {
                        continue;
                    };
                    for mesh in &mut scene.meshes {
                        let name = normalize_name(&mesh.name);
                        if !mat.objects.iter().any(|o| normalize_name(o) == name) {
                            continue;
                        }
                        if let Some(a) = pose.alpha {
                            mesh.material.opacity = a;
                            if a < 0.999 {
                                mesh.blend = fg_scene::Blend::Alpha;
                            }
                        }
                        mesh.material.apply_colors(
                            pose.diffuse,
                            pose.ambient,
                            pose.specular,
                            pose.emission,
                        );
                        applied += 1;
                    }
                }
                Op::Translate(m) | Op::Rotate(m) => {
                    if let Some(cond) = &m.condition {
                        if !eval(cond, props) {
                            continue;
                        }
                    }
                    let Some(matrix) = motion_matrix(m, op_is_rotate(op), props) else {
                        continue;
                    };
                    for mesh in &mut scene.meshes {
                        let name = normalize_name(&mesh.name);
                        if m.objects.iter().any(|o| normalize_name(o) == name) {
                            transform_mesh(mesh, &matrix);
                            applied += 1;
                        }
                    }
                }
            }
        }
        if !hidden.is_empty() {
            scene
                .meshes
                .retain(|m| !hidden.contains(&normalize_name(&m.name)));
        }
        log::debug!(
            "anim: {} ops, {} mesh trasformate, {} oggetti nascosti",
            self.ops.len(),
            applied,
            hidden.len()
        );
        scene.recompute_bounds();
    }
}

/// What a `<material>` animation sets for one object right now.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaterialPose {
    pub alpha: Option<f32>,
    pub emission: Option<[f32; 3]>,
    pub diffuse: Option<[f32; 3]>,
    pub ambient: Option<[f32; 3]>,
    pub specular: Option<[f32; 3]>,
}

impl Material {
    /// Values for the current properties; `None` when the condition is false.
    ///
    /// Defaults for a missing `<factor-prop>`: 1 for alpha/diffuse (stay
    /// visible, never black the aircraft by accident) and 0 for emission (a
    /// lamp is off when its driver is missing).
    pub fn pose(&self, props: &Tree) -> Option<MaterialPose> {
        if let Some(cond) = &self.condition {
            if !eval(cond, props) {
                return None;
            }
        }
        let factor = |prop: &Option<String>, default: f64| -> f64 {
            match prop {
                Some(path) => props.get(path).map(|v| v.as_f64()).unwrap_or(default),
                None => 1.0,
            }
        };
        let alpha = self.transparency.as_ref().map(|t| {
            let a = t.alpha * factor(&t.factor_prop, 1.0) * t.factor;
            (a as f32).clamp(0.0, 1.0)
        });
        let color = |c: &Color, default: f64| -> [f32; 3] {
            let f = factor(&c.factor_prop, default) * c.factor;
            let mut out = [0f32; 3];
            for (i, out) in out.iter_mut().enumerate() {
                // A channel with its own property takes the property's value;
                // the others keep the constant (FG's `parseColor`).
                let value = match &c.channel_props[i] {
                    Some(path) => props.get(path).map(|v| v.as_f64()).unwrap_or(default),
                    None => c.rgb[i],
                };
                *out = (value * f) as f32;
            }
            out
        };
        Some(MaterialPose {
            alpha,
            emission: self.emission.as_ref().map(|c| color(c, 0.0)),
            diffuse: self.diffuse.as_ref().map(|c| color(c, 1.0)),
            ambient: self.ambient.as_ref().map(|c| color(c, 1.0)),
            specular: self.specular.as_ref().map(|c| color(c, 1.0)),
        })
    }
}

impl Op {
    /// Object names this operation applies to (normalized).
    /// The `<condition>` of this operation, if it has one.
    pub fn condition(&self) -> Option<&Cond> {
        match self {
            Op::Translate(m) | Op::Rotate(m) => m.condition.as_ref(),
            Op::Spin(s) => s.condition.as_ref(),
            Op::Select(s) => s.condition.as_ref(),
            Op::Material(m) => m.condition.as_ref(),
            Op::Scale(s) => s.condition.as_ref(),
            Op::LockedTrack(lt) => lt.condition.as_ref(),
            Op::DistScale(ds) => ds.condition.as_ref(),
            Op::Tex(t) => t.condition.as_ref(),
            Op::NoShadow(_) => None,
        }
    }

    /// Properties this operation **reads** (its driver).
    ///
    /// Needed by the FDM bridge: a switch position is computed by JSBSim
    /// (`sw-bus0-bus1-battery-pos` is a lag filter fed by the clicked
    /// `sw-bus0-bus1-battery`), so the value the animation needs is a `/fdm/jsbsim`
    /// property that has to be published like a `<condition>` path (C102).
    pub fn property_paths(&self, out: &mut Vec<String>) {
        // Paths reach us in both forms (`fdm/...` and `/fdm/...`): normalize so
        // a caller can rely on the leading slash (C102).
        let mut add = |p: &Option<String>| {
            if let Some(p) = p {
                out.push(normalize_path(p));
            }
        };
        match self {
            Op::Translate(m) | Op::Rotate(m) => add(&m.property),
            Op::Spin(s) => add(&s.property),
            Op::Scale(s) => add(&s.property),
            Op::Tex(t) => add(&t.property),
            Op::Material(m) => {
                if let Some(a) = &m.transparency {
                    add(&a.factor_prop);
                }
                for c in [&m.emission, &m.diffuse, &m.ambient, &m.specular]
                    .into_iter()
                    .flatten()
                {
                    add(&c.factor_prop);
                    for path in c.channel_props.iter().flatten() {
                        add(&Some(path.clone()));
                    }
                }
            }
            Op::Select(_) | Op::NoShadow(_) | Op::LockedTrack(_) | Op::DistScale(_) => {}
        }
    }

    pub fn objects(&self) -> &[String] {
        match self {
            Op::Translate(m) | Op::Rotate(m) => &m.objects,
            Op::Spin(s) => &s.objects,
            Op::Select(s) => &s.objects,
            Op::Material(m) => &m.objects,
            Op::Scale(s) => &s.objects,
            Op::Tex(t) => &t.objects,
            Op::NoShadow(sel) => &sel.objects,
            Op::LockedTrack(lt) => &lt.objects,
            Op::DistScale(ds) => &ds.objects,
        }
    }

    /// True if this operation moves/rotates geometry.
    pub fn is_motion(&self) -> bool {
        matches!(
            self,
            Op::Translate(_) | Op::Rotate(_) | Op::Spin(_) | Op::Scale(_)
        )
    }

    fn objects_mut(&mut self) -> &mut Vec<String> {
        match self {
            Op::Translate(m) | Op::Rotate(m) => &mut m.objects,
            Op::Spin(s) => &mut s.objects,
            Op::Select(s) => &mut s.objects,
            Op::Material(m) => &mut m.objects,
            Op::Scale(s) => &mut s.objects,
            Op::Tex(t) => &mut t.objects,
            Op::NoShadow(sel) => &mut sel.objects,
            Op::LockedTrack(lt) => &mut lt.objects,
            Op::DistScale(ds) => &mut ds.objects,
        }
    }

    /// `<locked-track>` (serve al secondo passaggio di `live::evaluate`).
    pub fn locked_track(&self) -> Option<&LockedTrack> {
        match self {
            Op::LockedTrack(lt) => Some(lt),
            _ => None,
        }
    }

    /// `<dist-scale>`.
    pub fn dist_scale(&self) -> Option<&DistScale> {
        match self {
            Op::DistScale(ds) => Some(ds),
            _ => None,
        }
    }

    /// Material values for the current properties, if this is a `<material>`.
    pub fn material_pose(&self, props: &Tree) -> Option<MaterialPose> {
        match self {
            Op::Material(m) => m.pose(props),
            _ => None,
        }
    }

    /// Spin parameters, if this is a `spin` operation.
    pub fn spin(&self) -> Option<&Spin> {
        match self {
            Op::Spin(s) => Some(s),
            _ => None,
        }
    }

    /// Current spin rate in degrees per second (SimGear: RPM / 60).
    /// `None` when the condition is false: the angle must stay frozen.
    pub fn spin_rate_deg_s(&self, props: &Tree) -> Option<f32> {
        let s = self.spin()?;
        if let Some(cond) = &s.condition {
            if !eval(cond, props) {
                return None;
            }
        }
        let raw = s
            .property
            .as_deref()
            .map_or(0.0, |p| props.get_number(p, 0.0));
        let deg = match &s.table {
            Some(table) => table.eval(raw),
            None => (raw * s.factor + s.offset).clamp(s.min, s.max),
        };
        let rps = deg / 60.0;
        Some((rps * 360.0) as f32)
    }

    /// Rotation about the spin axis/center for an absolute angle in degrees.
    pub fn spin_matrix(&self, angle_deg: f32) -> Option<Mat4> {
        let s = self.spin()?;
        if s.axis.length_squared() < 1e-20 {
            return None;
        }
        let axis = s.axis.normalize();
        let r = Mat4::from_axis_angle(axis, angle_deg.to_radians());
        Some(Mat4::from_translation(s.center) * r * Mat4::from_translation(-s.center))
    }

    pub fn matches(&self, object: &str) -> bool {
        let name = normalize_name(object);
        // Empty list = applies to every mesh of the referencing XML.
        self.objects().is_empty() || self.objects().contains(&name)
    }

    /// Transform to apply right now, or `None` when inactive/not a motion.
    /// `spin` is stateful: see [`Op::spin_rate_deg_s`] / [`Op::spin_matrix`].
    pub fn matrix(&self, props: &Tree) -> Option<Mat4> {
        match self {
            Op::Spin(_)
            | Op::Select(_)
            | Op::Material(_)
            | Op::NoShadow(_)
            | Op::LockedTrack(_)
            | Op::DistScale(_)
            | Op::Tex(_) => None,
            Op::Scale(s) => {
                if let Some(cond) = &s.condition {
                    if !eval(cond, props) {
                        return None;
                    }
                }
                let raw = s
                    .property
                    .as_deref()
                    .map_or(0.0, |p| props.get_number(p, 0.0));
                let v = if let Some(table) = &s.table {
                    let k = table.eval(raw);
                    [k; 3]
                } else {
                    // Per-axis factor/offset (defaults: global factor/offset).
                    let mut v = [0.0; 3];
                    for (i, out) in v.iter_mut().enumerate() {
                        *out = (raw * s.axis_factor[i] + s.offset + s.axis_offset[i])
                            .clamp(s.axis_min[i], s.axis_max[i]);
                    }
                    v
                };
                Some(
                    Mat4::from_translation(s.center)
                        * Mat4::from_scale(Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32))
                        * Mat4::from_translation(-s.center),
                )
            }
            Op::Translate(m) | Op::Rotate(m) => {
                if let Some(cond) = &m.condition {
                    if !eval(cond, props) {
                        return None;
                    }
                }
                motion_matrix(m, matches!(self, Op::Rotate(_)), props)
            }
        }
    }

    /// True for `<noshadow>` (the mesh must not cast shadows).
    pub fn is_noshadow(&self) -> bool {
        matches!(self, Op::NoShadow(_))
    }

    /// True if this is a `select` whose condition is currently false.
    pub fn hides(&self, props: &Tree) -> bool {
        match self {
            Op::Select(s) => match &s.condition {
                Some(c) => !eval(c, props),
                None => false,
            },
            _ => false,
        }
    }
}

fn parse_scale(anim: Node<'_, '_>) -> Option<Scale> {
    // No `<object-name>`: SimGear applies the animation to the whole model
    // subtree (`SGAnimation::apply`), e.g. the G91's `big_dragchute`.
    let objects = object_names(anim);
    let global_factor = number(anim, "factor", 1.0);
    let global_offset = number(anim, "offset", 0.0);
    let mut axis_factor = [global_factor; 3];
    let mut axis_offset = [global_offset; 3];
    let mut axis_min = [0.0; 3];
    let mut axis_max = [f64::INFINITY; 3];
    for (i, axis) in ["x", "y", "z"].iter().enumerate() {
        axis_factor[i] = number(anim, &format!("{axis}-factor"), global_factor);
        axis_offset[i] = number(anim, &format!("{axis}-offset"), global_offset);
        axis_min[i] = number(anim, &format!("{axis}-min"), 0.0);
        axis_max[i] = number(anim, &format!("{axis}-max"), f64::INFINITY);
    }
    Some(Scale {
        objects,
        property: text(anim, "property").map(|p| normalize_path(&p)),
        offset: global_offset,
        axis_factor,
        axis_offset,
        axis_min,
        axis_max,
        table: Interp::parse(anim),
        center: read_center(anim).unwrap_or(Vec3::ZERO),
        condition: parse_condition(anim),
    })
}

/// Replace group names with their member objects (recursively, cycle-safe).
fn expand_names(
    names: Vec<String>,
    groups: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    fn push(
        name: String,
        groups: &std::collections::HashMap<String, Vec<String>>,
        seen: &mut HashSet<String>,
        out: &mut Vec<String>,
        depth: u8,
    ) {
        if let Some(members) = groups.get(&name) {
            if depth < 8 && seen.insert(name.clone()) {
                for member in members.clone() {
                    push(member, groups, seen, out, depth + 1);
                }
            }
            return;
        }
        if !out.contains(&name) {
            out.push(name);
        }
    }
    for name in names {
        push(name, groups, &mut seen, &mut out, 0);
    }
    out
}

fn parse_material(anim: Node<'_, '_>) -> Option<Material> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    let transparency = child(anim, "transparency").map(|n| Alpha {
        alpha: number(n, "alpha", 1.0),
        factor_prop: text(n, "factor-prop").map(|p| normalize_path(&p)),
        factor: number(n, "factor", 1.0),
    });
    let emission = parse_color(anim, "emission");
    let diffuse = parse_color(anim, "diffuse");
    let ambient = parse_color(anim, "ambient");
    let specular = parse_color(anim, "specular");
    let texture = parse_texture(anim);
    if transparency.is_none()
        && emission.is_none()
        && diffuse.is_none()
        && ambient.is_none()
        && specular.is_none()
        && texture.is_none()
    {
        return None;
    }
    Some(Material {
        objects,
        condition: parse_condition(anim),
        transparency,
        emission,
        diffuse,
        ambient,
        specular,
        texture,
    })
}

/// `<texture>` (literal) and `<texture-prop>` (a property, relative to
/// `<property-base>`). Both can be there: FG uses the property value first.
fn parse_texture(anim: Node<'_, '_>) -> Option<TextureRef> {
    let file = text(anim, "texture");
    let prop = text(anim, "texture-prop").map(|name| {
        let base = text(anim, "property-base").unwrap_or_default();
        let joined = if base.is_empty() {
            name
        } else {
            format!("{}/{name}", base.trim_end_matches('/'))
        };
        normalize_path(&joined)
    });
    if file.is_none() && prop.is_none() {
        return None;
    }
    Some(TextureRef { prop, file })
}

fn parse_tex(anim: Node<'_, '_>, rotate: bool) -> Option<Tex> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    let center_node = child(anim, "center");
    let center = [
        center_node.map(|c| number(c, "u", 0.5)).unwrap_or(0.5) as f32,
        center_node.map(|c| number(c, "v", 0.5)).unwrap_or(0.5) as f32,
    ];
    Some(Tex {
        objects,
        property: text(anim, "property").map(|p| normalize_path(&p)),
        factor: [number(anim, "factor", 0.0), number(anim, "factor-y", 0.0)],
        offset: [number(anim, "offset", 0.0), number(anim, "offset-y", 0.0)],
        rotate,
        factor_deg: number(anim, "factor", 0.0),
        center,
        condition: parse_condition(anim),
    })
}

fn parse_color(anim: Node<'_, '_>, tag: &str) -> Option<Color> {
    let n = child(anim, tag)?;
    let channel = |name: &str| {
        text(n, &format!("{name}-prop"))
            .map(|p| normalize_path(&p))
            .filter(|p| !p.is_empty())
    };
    Some(Color {
        // A missing channel is 0, like FG's `MaterialChannel` (-1 clipped):
        // defaulting it to 1 was a constant additive emission bias on blocks
        // that name only some channels (C209).
        rgb: [
            number(n, "red", 0.0),
            number(n, "green", 0.0),
            number(n, "blue", 0.0),
        ],
        factor_prop: text(n, "factor-prop").map(|p| normalize_path(&p)),
        factor: number(n, "factor", 1.0),
        channel_props: Box::new([channel("red"), channel("green"), channel("blue")]),
    })
}

fn child<'a>(node: Node<'a, 'a>, tag: &str) -> Option<Node<'a, 'a>> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
}

/// Texture overrides declared by material animations: `(object names, file
/// name)` for the ones whose condition holds. Used by the loaders to apply FG
/// liveries (the value lives in a property, e.g. `/sim/model/livery/texture`).
pub fn texture_overrides(ops: &[Op], props: &Tree) -> Vec<(Vec<String>, String)> {
    ops.iter()
        .filter_map(|op| match op {
            Op::Material(m) => m.texture_override(props),
            _ => None,
        })
        .collect()
}

/// Transparency known without properties (used to classify a mesh at load).
pub fn static_alpha(anims: &Animations, object: &str) -> Option<f32> {
    let name = normalize_name(object);
    let mut alpha = None;
    for op in &anims.ops {
        if let Op::Material(m) = op {
            if !m.objects.contains(&name) {
                continue;
            }
            if let Some(t) = &m.transparency {
                // Base alpha also with `<factor-prop>`: it marks `Blend::Alpha`.
                alpha = Some((t.alpha * t.factor) as f32);
            }
        }
    }
    alpha
}

fn op_is_rotate(op: &Op) -> bool {
    matches!(op, Op::Rotate(_))
}

/// `<pick>`: clickable objects and their actions.
///
/// Reference: `simgear/scene/model/SGPickAnimation.cxx`. `<visible>` defaults to
/// true, `<interval-sec>` to 0.1 s, `<button>` 0 = left / 1 = middle / 2 = right;
/// each `<action>` carries the `<binding>`s fired on press.
/// `<knob>`/`<slider>` (see [`Knob`]).
fn parse_knob(anim: Node<'_, '_>) -> Option<Knob> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    let list = |name: &str| -> Vec<crate::menu::Binding> {
        anim.children()
            .find(|n| n.is_element() && n.has_tag_name(name))
            .map(|n| {
                n.children()
                    .filter(|c| c.is_element() && c.has_tag_name("binding"))
                    .filter_map(crate::menu::Binding::parse)
                    .collect()
            })
            .unwrap_or_default()
    };
    let repeat = |bindings: &[crate::menu::Binding], count: usize| -> Vec<crate::menu::Binding> {
        let mut out = Vec::with_capacity(bindings.len() * count);
        for _ in 0..count {
            out.extend(bindings.iter().cloned());
        }
        out
    };

    let action = list("action");
    let increase = list("increase");
    let decrease = list("decrease");
    let has_shift_list = ["shift-action", "shift-increase", "shift-decrease"]
        .iter()
        .any(|name| {
            anim.children()
                .any(|n| n.is_element() && n.has_tag_name(*name))
        });
    let (shift_action, shift_increase, shift_decrease) = if has_shift_list {
        (
            list("shift-action"),
            list("shift-increase"),
            list("shift-decrease"),
        )
    } else {
        let n = number(anim, "shift-repeat", 10.0).max(0.0) as usize;
        (
            repeat(&action, n),
            repeat(&increase, n),
            repeat(&decrease, n),
        )
    };

    let drag_vertical = match text(anim, "drag-direction") {
        Some(dir) if dir.trim().eq_ignore_ascii_case("vertical") => Some(true),
        Some(dir) if dir.trim().eq_ignore_ascii_case("horizontal") => Some(false),
        _ => None,
    };
    let visible = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name("visible"))
        .and_then(|n| n.text())
        .map(|t| t.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(true);
    Some(Knob {
        objects,
        visible,
        condition: parse_condition(anim),
        action,
        increase,
        decrease,
        release: list("release"),
        hover: list("hovered"),
        shift_action,
        shift_increase,
        shift_decrease,
        drag_scale_px: number(anim, "drag-scale-px", 10.0).max(0.001),
        drag_vertical,
        cursor: text(anim, "cursor"),
        interval_sec: number(anim, "interval-sec", 0.1),
    })
}

fn parse_pick(anim: Node<'_, '_>) -> Option<Pick> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    let mut actions = Vec::new();
    for action in anim
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("action"))
    {
        let button = number(action, "button", 0.0).max(0.0) as u32;
        let repeatable = action
            .children()
            .find(|n| n.is_element() && n.has_tag_name("repeatable"))
            .and_then(|n| n.text())
            .map(|t| t.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let interval_sec = number(action, "interval-sec", 0.1);
        let press: Vec<crate::menu::Binding> = action
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("binding"))
            .filter_map(crate::menu::Binding::parse)
            .collect();
        if !press.is_empty() {
            actions.push(PickAction {
                button,
                repeatable,
                interval_sec,
                press,
            });
        }
    }
    if actions.is_empty() {
        return None;
    }
    let visible = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name("visible"))
        .and_then(|n| n.text())
        .map(|t| t.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(true);
    let list = |name: &str| -> Vec<crate::menu::Binding> {
        anim.children()
            .find(|n| n.is_element() && n.has_tag_name(name))
            .map(|n| {
                n.children()
                    .filter(|c| c.is_element() && c.has_tag_name("binding"))
                    .filter_map(crate::menu::Binding::parse)
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(Pick {
        objects,
        visible,
        condition: parse_condition(anim),
        actions,
        release: list("mod-up"),
        hover: list("hovered"),
        cursor: text(anim, "cursor"),
    })
}

fn parse_motion(anim: Node<'_, '_>, unit: &str) -> Option<Motion> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    // Relative gauge paths (`instrumentation/...`) need the leading slash (C201).
    let property = text(anim, "property").map(|p| normalize_path(&p));
    let factor = number(anim, "factor", 1.0);
    let offset_anim = number(anim, &format!("offset{unit}"), 0.0);
    let min = number(anim, &format!("min{unit}"), f64::NEG_INFINITY);
    let max = number(anim, &format!("max{unit}"), f64::INFINITY);
    let starting = number(anim, &format!("starting-position{unit}"), 0.0);
    let offset = if property.is_some() {
        offset_anim
    } else {
        offset_anim + starting
    };
    // SimGear: an explicit `<center>` wins, otherwise (two-point axis) the
    // centre is the midpoint of the line; with no axis, the model origin.
    let (axis, axis_center) = read_axis(anim);
    let center = read_center(anim).or(axis_center).unwrap_or(Vec3::ZERO);
    let condition = parse_condition(anim);
    Some(Motion {
        objects,
        property,
        factor,
        offset,
        min,
        max,
        table: Interp::parse(anim),
        center,
        axis,
        condition,
    })
}

fn motion_matrix(m: &Motion, rotate: bool, props: &Tree) -> Option<Mat4> {
    let value = m.value(props);
    if rotate {
        if m.axis.length_squared() < 1e-20 {
            return None;
        }
        let axis = m.axis.normalize();
        let r = Mat4::from_axis_angle(axis, (value as f32).to_radians());
        Some(Mat4::from_translation(m.center) * r * Mat4::from_translation(-m.center))
    } else {
        if m.axis.length_squared() < 1e-20 {
            return None;
        }
        Some(Mat4::from_translation(m.axis.normalize() * value as f32))
    }
}

fn object_names(anim: Node<'_, '_>) -> Vec<String> {
    anim.children()
        .filter(|n| n.is_element() && n.has_tag_name("object-name"))
        .filter_map(|n| n.text())
        .map(|s| normalize_name(s.trim()))
        .collect()
}

pub(crate) fn normalize_name(name: &str) -> String {
    name.trim_end_matches(".mesh").to_string()
}

fn text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn number(node: Node<'_, '_>, tag: &str, default: f64) -> f64 {
    text(node, tag)
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// `<center>`/`<target-center>`/… con `x-m` (metri) oppure `x`.
fn read_named_point(anim: Node<'_, '_>, tag: &str) -> Vec3 {
    let Some(c) = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
    else {
        return Vec3::ZERO;
    };
    let pick = |axis: &str, with_m: &str| -> f32 {
        if text(c, with_m).is_some() {
            number(c, with_m, 0.0) as f32
        } else {
            number(c, axis, 0.0) as f32
        }
    };
    Vec3::new(pick("x", "x-m"), pick("y", "y-m"), pick("z", "z-m"))
}

fn read_named_axis(anim: Node<'_, '_>, tag: &str) -> Vec3 {
    let Some(a) = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
    else {
        return Vec3::ZERO;
    };
    Vec3::new(
        number(a, "x", 0.0) as f32,
        number(a, "y", 0.0) as f32,
        number(a, "z", 0.0) as f32,
    )
}

/// `<locked-track>`: `target-name` obbligatorio, assi/centri facoltativi.
fn parse_locked_track(anim: Node<'_, '_>) -> Option<LockedTrack> {
    let objects = object_names(anim);
    let target = text(anim, "target-name")?;
    if objects.is_empty() {
        return None;
    }
    Some(LockedTrack {
        objects,
        target,
        center: read_named_point(anim, "center"),
        target_center: read_named_point(anim, "target-center"),
        lock_axis: read_named_axis(anim, "lock-axis"),
        track_axis: read_named_axis(anim, "track-axis"),
        slave: text(anim, "slave-name"),
        condition: parse_condition(anim),
    })
}

/// `<dist-scale>`: `factor * dist(center, occhio) + offset`, in `[min, max]`.
fn parse_dist_scale(anim: Node<'_, '_>) -> Option<DistScale> {
    let objects = object_names(anim);
    if objects.is_empty() {
        return None;
    }
    Some(DistScale {
        objects,
        center: read_named_point(anim, "center"),
        factor: number(anim, "factor", 1.0),
        offset: number(anim, "offset", 0.0),
        min: number(anim, "min", f64::EPSILON),
        max: number(anim, "max", f64::MAX),
        condition: parse_condition(anim),
    })
}

/// `<center>` if declared: `None` means "not declared", which is **different**
/// from an explicit zero (SimGear falls back to the axis midpoint).
fn read_center(anim: Node<'_, '_>) -> Option<Vec3> {
    let c = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name("center"))?;
    Some(Vec3::new(
        number(c, "x-m", 0.0) as f32,
        number(c, "y-m", 0.0) as f32,
        number(c, "z-m", 0.0) as f32,
    ))
}

/// Axis plus the pivot SimGear derives from it.
///
/// `<axis>` has two forms: a vector (`<x>/<y>/<z>`) or a **line** through two
/// points (`<x1-m>...</x2-m>`). For the line form SimGear sets the rotation
/// centre to the **midpoint of the two points** (animation.cxx,
/// `readRotationCenterAndAxis`), i.e. a point *on* the hinge line. Rotating
/// about any point of the line is geometrically the same; rotating about the
/// model origin (what we did when `<center>` was absent) is not - it swings the
/// part away (the main landing gear ending up "up, rotated 90 degrees", C98).
///
/// Returns `(axis, implicit_center)`; `implicit_center` is `Some(midpoint)` only
/// for the line form, and a declared `<center>` still wins.
fn read_axis(anim: Node<'_, '_>) -> (Vec3, Option<Vec3>) {
    let Some(a) = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name("axis"))
    else {
        return (Vec3::ZERO, None);
    };
    if text(a, "x1-m").is_some() {
        let v1 = Vec3::new(
            number(a, "x1-m", 0.0) as f32,
            number(a, "y1-m", 0.0) as f32,
            number(a, "z1-m", 0.0) as f32,
        );
        let v2 = Vec3::new(
            number(a, "x2-m", 0.0) as f32,
            number(a, "y2-m", 0.0) as f32,
            number(a, "z2-m", 0.0) as f32,
        );
        (v2 - v1, Some((v1 + v2) * 0.5))
    } else {
        (
            Vec3::new(
                number(a, "x", 0.0) as f32,
                number(a, "y", 0.0) as f32,
                number(a, "z", 0.0) as f32,
            ),
            None,
        )
    }
}

pub fn parse_condition(anim: Node<'_, '_>) -> Option<Cond> {
    let c = anim
        .children()
        .find(|n| n.is_element() && n.has_tag_name("condition"))?;
    parse_cond_node(c)
}

/// Parse any predicate element (`<condition>`, `<enabled>`, `<checked>`,
/// `<visible>`): menus use the same language as the animations.
pub fn parse_condition_node(node: Node<'_, '_>) -> Option<Cond> {
    parse_cond_node(node)
}

fn parse_cond_node(node: Node<'_, '_>) -> Option<Cond> {
    // A wrapper (`<condition>`, `<enabled>`, `<checked>`, `<visible>`) contains a
    // single child predicate; anything else **is** the predicate.
    const PREDICATES: [&str; 10] = [
        "equals",
        "not-equals",
        "greater-than",
        "greater-than-equals",
        "less-than",
        "less-than-equals",
        "property",
        "not",
        "and",
        "or",
    ];
    let node = if PREDICATES.contains(&node.tag_name().name()) {
        node
    } else {
        node.children().find(|n| n.is_element())?
    };
    let tag = node.tag_name().name();
    let prop_value = || -> Option<(String, PropValue)> {
        let p = text(node, "property")?;
        let v = text(node, "value")?;
        Some((normalize_path(&p), parse_value(&v)))
    };
    match tag {
        "equals" => prop_value().map(|(p, v)| Cond::Eq(p, v)),
        "not-equals" => prop_value().map(|(p, v)| Cond::Ne(p, v)),
        "greater-than" => prop_value().map(|(p, v)| Cond::Gt(p, v)),
        "greater-than-equals" => prop_value().map(|(p, v)| Cond::Ge(p, v)),
        "less-than" => prop_value().map(|(p, v)| Cond::Lt(p, v)),
        "less-than-equals" => prop_value().map(|(p, v)| Cond::Le(p, v)),
        "property" => text(node, "property")
            .map(|p| Cond::Truthy(normalize_path(&p)))
            .or_else(|| {
                // <property>path</property> as the node itself
                node.text().map(|p| Cond::Truthy(normalize_path(p.trim())))
            }),
        "not" => node
            .children()
            .find(|n| n.is_element())
            .and_then(parse_cond_node)
            .map(|c| Cond::Not(Box::new(c))),
        "and" | "or" => {
            let items: Vec<Cond> = node
                .children()
                .filter(|n| n.is_element())
                .filter_map(parse_cond_node)
                .collect();
            if items.is_empty() {
                None
            } else if tag == "and" {
                Some(Cond::And(items))
            } else {
                Some(Cond::Or(items))
            }
        }
        _ => None,
    }
}

fn parse_value(s: &str) -> PropValue {
    let t = s.trim();
    if t.eq_ignore_ascii_case("true") {
        PropValue::Bool(true)
    } else if t.eq_ignore_ascii_case("false") {
        PropValue::Bool(false)
    } else if let Ok(v) = t.parse::<f64>() {
        PropValue::Number(v)
    } else {
        PropValue::Text(t.to_string())
    }
}

pub fn eval(c: &Cond, props: &Tree) -> bool {
    match c {
        Cond::And(v) => v.iter().all(|c| eval(c, props)),
        Cond::Or(v) => v.iter().any(|c| eval(c, props)),
        Cond::Not(c) => !eval(c, props),
        Cond::Truthy(p) => props.get_bool(p, false),
        Cond::Eq(p, v) => compare(props, p, v) == Some(std::cmp::Ordering::Equal),
        Cond::Ne(p, v) => compare(props, p, v).is_some_and(|o| o != std::cmp::Ordering::Equal),
        Cond::Gt(p, v) => compare(props, p, v) == Some(std::cmp::Ordering::Greater),
        Cond::Ge(p, v) => matches!(
            compare(props, p, v),
            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
        ),
        Cond::Lt(p, v) => compare(props, p, v) == Some(std::cmp::Ordering::Less),
        Cond::Le(p, v) => matches!(
            compare(props, p, v),
            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
        ),
    }
}

/// SimGear's `doComparison` (`condition.cxx:302`): **the type of the property
/// decides** how the two sides are compared — bool against bool, int against int,
/// float against float, string against string — and the `<value>` is converted to
/// it.
///
/// Comparing our typed values with `PartialEq` was wrong: the G91's cockpit gates
/// every instrument group with `<equals><property>…/advanced_gauges</property>
/// <value>0</value></equals>`, the property is an **int** (the model declares it
/// `type="int"`), the value parses as a **float**, and `Int(0) != Float(0.0)` —
/// so both variants of each gauge group were false and the parts were never
/// loaded ("una serie di strumenti non sono caricati", the J8 among them — C165).
fn compare(props: &Tree, path: &str, expected: &PropValue) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    let actual = props.get(path)?;
    let want = tree_value(expected);
    Some(match &actual {
        fg_props::PropValue::Bool(b) => b.cmp(&want.as_bool()),
        fg_props::PropValue::Int(i) => i.cmp(&want.as_i64()),
        fg_props::PropValue::Float(f) => f.partial_cmp(&want.as_f64()).unwrap_or(Ordering::Equal),
        fg_props::PropValue::String(s) => s.as_ref().cmp(want.as_string().as_ref()),
    })
}

/// `fg_scene::props::PropValue` (formato di filo) → valore dell'albero.
fn tree_value(v: &PropValue) -> fg_props::PropValue {
    match v {
        PropValue::Bool(b) => fg_props::PropValue::Bool(*b),
        PropValue::Number(n) => fg_props::PropValue::Float(*n),
        PropValue::Text(s) => fg_props::PropValue::String(std::rc::Rc::from(s.as_str())),
    }
}

fn transform_mesh(mesh: &mut fg_scene::Mesh, m: &Mat4) {
    let nm = m.inverse().transpose();
    for p in &mut mesh.positions {
        *p = m.transform_point3(Vec3::from_array(*p)).to_array();
    }
    for n in &mut mesh.normals {
        let v = nm.transform_vector3(Vec3::from_array(*n));
        *n = if v.length_squared() > 1e-20 {
            v.normalize().to_array()
        } else {
            [0.0, 1.0, 0.0]
        };
    }
}

#[cfg(test)]
mod track_and_scale_tests {
    use super::*;

    fn anims(xml: &str) -> Animations {
        let doc = roxmltree::Document::parse(xml).unwrap();
        Animations::parse(doc.root_element())
    }

    #[test]
    fn parses_locked_track_and_dist_scale() {
        let a = anims(
            r#"<PropertyList><animation>
                 <type>locked-track</type>
                 <object-name>lever</object-name>
                 <center><x-m>-0.6</x-m><y-m>-0.3</y-m><z-m>-0.9</z-m></center>
                 <lock-axis><x>0</x><y>1</y><z>0</z></lock-axis>
                 <track-axis><x>-0.15</x><y>0</y><z>-1</z></track-axis>
                 <target-name>bolt</target-name>
                 <target-center><x-m>-0.6</x-m><y-m>-0.3</y-m><z-m>-1.0</z-m></target-center>
               </animation>
               <animation>
                 <type>dist-scale</type>
                 <object-name>marker</object-name>
                 <factor>0.5</factor><offset>2</offset>
                 <min>0.1</min><max>10</max>
               </animation></PropertyList>"#,
        );
        assert_eq!(a.ops.len(), 2);
        assert!(a.ops[0].locked_track().is_some());
        assert!(a.ops[1].dist_scale().is_some());
        assert_eq!(a.ops[0].objects(), &["lever".to_string()]);
    }

    #[test]
    fn locked_track_rotates_towards_the_target() {
        let a = anims(
            r#"<PropertyList><animation>
                 <type>locked-track</type>
                 <object-name>lever</object-name>
                 <lock-axis><x>0</x><y>1</y><z>0</z></lock-axis>
                 <track-axis><x>1</x><y>0</y><z>0</z></track-axis>
                 <target-name>bolt</target-name>
               </animation></PropertyList>"#,
        );
        let lt = a.ops[0].locked_track().unwrap();
        let props = Tree::new();
        // target sull'asse Z: partendo da +X la rotazione è di -90° attorno a Y
        let m = lt.matrix_for(Vec3::new(0.0, 0.0, 1.0), &props).unwrap();
        let new_dir = m.transform_vector3(Vec3::X);
        assert!((new_dir - Vec3::Z).length() < 1e-4, "dir = {new_dir:?}");
    }

    #[test]
    fn dist_scale_follows_distance_and_clamps() {
        let a = anims(
            r#"<PropertyList><animation>
                 <type>dist-scale</type>
                 <object-name>m</object-name>
                 <factor>2</factor><offset>1</offset>
                 <min>0.5</min><max>10</max>
               </animation></PropertyList>"#,
        );
        let ds = a.ops[0].dist_scale().unwrap();
        let props = Tree::new();
        // distanza 3 → 2*3+1 = 7
        assert!((ds.scale_for(Vec3::new(3.0, 0.0, 0.0), &props).unwrap() - 7.0).abs() < 1e-4);
        // distanza 100 → clamp a 10
        assert!((ds.scale_for(Vec3::new(100.0, 0.0, 0.0), &props).unwrap() - 10.0).abs() < 1e-4);
        // distanza 0 → clamp a 1 (min 0.5)
        assert!((ds.scale_for(Vec3::ZERO, &props).unwrap() - 1.0).abs() < 1e-4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn doc_anims(xml: &str) -> Animations {
        let d = roxmltree::Document::parse(xml).unwrap();
        Animations::parse(d.root_element())
    }

    fn doc(xml: &str) -> roxmltree::Document<'_> {
        roxmltree::Document::parse(xml).unwrap()
    }

    #[test]
    fn parses_and_applies_translate() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>translate</type>
            <object-name>door</object-name>
            <property>gear/door</property>
            <factor>0.5</factor>
            <offset-m>0.25</offset-m>
            <axis><x>1</x></axis>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        assert!(!anims.is_empty());
        let mut scene = Scene::new();
        scene.push(fg_scene::Mesh {
            name: "door".into(),
            positions: vec![[0.0, 0.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]],
            uvs: vec![[0.0, 0.0]],
            indices: vec![],
            material: Default::default(),
            texture: None,
            blend: fg_scene::Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
            night_color: Vec::new(),
        });
        let mut props = Tree::new();
        props.set("/gear/door", fg_props::PropValue::Float(1.0));
        anims.apply(&mut scene, &props);
        assert!((scene.meshes[0].positions[0][0] - 0.75).abs() < 1e-5);
    }

    #[test]
    fn material_texture_prop_is_the_livery_mechanism() {
        // The FG livery pattern (c172p): the model writes the file name into a
        // property, the animation replaces the texture of the listed objects.
        let xml = r#"
        <PropertyList>
          <animation>
            <type>material</type>
            <object-name>Fuselage</object-name>
            <property-base>sim/model/livery/</property-base>
            <texture-prop>texture</texture-prop>
            <texture>fuselage.png</texture>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut props = Tree::new();

        // No property yet: the literal <texture> is the fallback.
        let overrides = anims.texture_overrides(&props);
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].0, vec!["Fuselage".to_string()]);
        assert_eq!(overrides[0].1, "fuselage.png");

        // The livery XML sets the property: it wins and keeps the full path.
        props.set(
            "/sim/model/livery/texture",
            fg_props::PropValue::String("Liveries/D-EEQA/fuselage.png".into()),
        );
        let overrides = anims.texture_overrides(&props);
        assert_eq!(overrides[0].1, "Liveries/D-EEQA/fuselage.png");

        // An empty value falls back to the literal texture (FG does the same).
        props.set(
            "/sim/model/livery/texture",
            fg_props::PropValue::String("   ".into()),
        );
        assert_eq!(anims.texture_overrides(&props)[0].1, "fuselage.png");
    }

    #[test]
    fn a_condition_compares_like_simgear_not_like_rust_equality() {
        // The G91's cockpit gates each instrument group with
        // `<equals><property>…/advanced_gauges</property><value>0</value></equals>`
        // where the property is an **int** and the value parses as a **float**
        // (C165). SimGear compares in the type of the property; strict `PartialEq`
        // on the typed values made every such gate false and the parts were never
        // loaded.
        let xml = r#"<condition><equals>
                        <property>sim/G91/liveries/active/advanced_gauges</property>
                        <value>0</value>
                      </equals></condition>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let cond = parse_cond_node(doc.root_element()).expect("condizione");
        let mut tree = Tree::new();
        for value in [
            fg_props::PropValue::Int(0),
            fg_props::PropValue::Float(0.0),
            fg_props::PropValue::Bool(false),
            fg_props::PropValue::String("0".into()),
        ] {
            tree.set("/sim/G91/liveries/active/advanced_gauges", value.clone());
            assert!(
                eval(&cond, &tree),
                "equals 0 con {value:?} deve essere vera"
            );
        }
        for value in [
            fg_props::PropValue::Int(1),
            fg_props::PropValue::Float(1.0),
            fg_props::PropValue::Bool(true),
        ] {
            tree.set("/sim/G91/liveries/active/advanced_gauges", value.clone());
            assert!(
                !eval(&cond, &tree),
                "equals 0 con {value:?} deve essere falsa"
            );
        }
        // A missing property is false, like SimGear's "incompletely specified".
        let empty = Tree::new();
        assert!(!eval(&cond, &empty));

        // Strings compare as strings, and the ordering follows the same rule.
        let xml = r#"<condition><equals><property>sim/x/name</property><value>abc</value></equals></condition>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let cond = parse_cond_node(doc.root_element()).expect("condizione");
        let mut tree = Tree::new();
        tree.set("/sim/x/name", fg_props::PropValue::String("abc".into()));
        assert!(eval(&cond, &tree));
        tree.set("/sim/x/name", fg_props::PropValue::String("abd".into()));
        assert!(!eval(&cond, &tree));
    }

    #[test]
    fn texture_override_respects_condition() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>material</type>
            <object-name>Prop</object-name>
            <texture>prop.png</texture>
            <condition>
              <property>sim/model/livery/index</property>
              <equals>2</equals>
            </condition>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut props = Tree::new();
        assert!(anims.texture_overrides(&props).is_empty());
        props.set("/sim/model/livery/index", fg_props::PropValue::Int(2));
        assert_eq!(anims.texture_overrides(&props).len(), 1);
    }

    /// The cockpit's panels: constant magenta while every driver is 0 was the
    /// "the cockpit is emissive" report (C173).
    #[test]
    fn a_colour_channel_can_come_from_a_property() {
        let xml = r#"
            <animation>
              <type>material</type>
              <object-name>panel</object-name>
              <emission>
                <red-prop>sim/G91/re_emit/gauge_red_light</red-prop>
                <green>0.0</green>
                <blue-prop>sim/G91/re_emit/gauge_UV_light_on_red_light</blue-prop>
                <factor>0.07</factor>
              </emission>
            </animation>
        "#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut props = Tree::new();
        let set =
            |props: &mut Tree, path: &str, v: f64| props.set(path, fg_props::PropValue::Float(v));
        set(&mut props, "/sim/G91/re_emit/gauge_red_light", 0.0);
        set(
            &mut props,
            "/sim/G91/re_emit/gauge_UV_light_on_red_light",
            0.0,
        );
        let dark = anims.ops()[0].material_pose(&props).expect("pose");
        assert_eq!(dark.emission, Some([0.0, 0.0, 0.0]));

        set(&mut props, "/sim/G91/re_emit/gauge_red_light", 1.0);
        set(
            &mut props,
            "/sim/G91/re_emit/gauge_UV_light_on_red_light",
            1.0,
        );
        let lit = anims.ops()[0].material_pose(&props).expect("pose");
        let e = lit.emission.expect("emission");
        assert!(
            (e[0] - 0.07).abs() < 1e-6 && e[1] == 0.0 && (e[2] - 0.07).abs() < 1e-6,
            "{e:?}"
        );
    }

    #[test]
    fn rotation_uses_the_interpolation_table_instead_of_factor() {
        // The G91's landing-gear doors: only `<interpolation>`, no factor, so
        // the raw property value (0..1) must go through the table.
        let xml = r#"
        <PropertyList>
          <animation>
            <type>rotate</type>
            <object-name>gear_door_dx</object-name>
            <property>gear/gear/position-norm</property>
            <axis><x>1</x></axis>
            <interpolation>
              <entry><ind>0.07</ind><dep>0</dep></entry>
              <entry><ind>0.15</ind><dep>-85</dep></entry>
              <entry><ind>1.0</ind><dep>-85</dep></entry>
            </interpolation>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut props = Tree::new();
        let angle = |props: &Tree| -> f32 {
            // cos(θ) = m[1][1]
            let m = anims.ops()[0].matrix(props).expect("rotazione");
            m.to_cols_array()[5].acos().to_degrees()
        };
        // 0 (carrello su) è sotto il primo ingresso: 0°. Con factor/offset
        // (che qui non ci sono) sarebbe stato 0° per caso, ma a 1.0 sarebbe 1°.
        props.set("/gear/gear/position-norm", fg_props::PropValue::Float(0.0));
        assert!(
            angle(&props).abs() < 1e-3,
            "carrello su: {:.2}°",
            angle(&props)
        );
        // 1.0 (carrello giù): -85° dal grafico, non 1° dal fattore.
        props.set("/gear/gear/position-norm", fg_props::PropValue::Float(1.0));
        assert!(
            (angle(&props) - 85.0).abs() < 1e-3,
            "carrello giu': {:.2}°",
            angle(&props)
        );
        // Fra 0.15 e 1.0 resta -85°; a 0.11 è interpolato a metà (-42.5°).
        props.set("/gear/gear/position-norm", fg_props::PropValue::Float(0.6));
        assert!((angle(&props) - 85.0).abs() < 1e-3);
        props.set("/gear/gear/position-norm", fg_props::PropValue::Float(0.11));
        assert!(
            (angle(&props) - 42.5).abs() < 1e-3,
            "a metà: {:.2}°",
            angle(&props)
        );
    }

    #[test]
    fn interpolation_wins_over_offset_and_clamp() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>translate</type>
            <object-name>door</object-name>
            <property>gear/door</property>
            <factor>10</factor>
            <offset-m>5</offset-m>
            <max-m>7</max-m>
            <axis><x>1</x></axis>
            <interpolation>
              <entry><ind>0</ind><dep>0</dep></entry>
              <entry><ind>1</ind><dep>2</dep></entry>
            </interpolation>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut props = Tree::new();
        props.set("/gear/door", fg_props::PropValue::Float(1.0));
        let m = anims.ops()[0].matrix(&props).expect("traslazione");
        // tabella: 1 -> 2 m (non 10*1+5 sfondato a 7)
        assert!((m.to_cols_array()[12] - 2.0).abs() < 1e-6);
    }

    /// C101: `<pick>` from the aircraft (button -> binding -> property), real
    /// shape taken from the G91 switches.
    #[test]
    fn pick_reads_the_action_and_its_bindings() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>pick</type>
            <visible>true</visible>
            <object-name>sw_south (Meshed)</object-name>
            <action>
              <button>0</button>
              <repeatable>false</repeatable>
              <interval-sec>0.5</interval-sec>
              <binding>
                <command>property-assign</command>
                <property>fdm/jsbsim/systems/manual-switches/cockpit/sw-canopy-trigger</property>
                <value>-1</value>
              </binding>
            </action>
          </animation>
        </PropertyList>"#;
        let anims = doc_anims(xml);
        let picks = anims.picks();
        assert_eq!(picks.len(), 1, "no pick parsed");
        let p = &picks[0];
        assert_eq!(p.objects, vec!["sw_south (Meshed)".to_string()]);
        assert!(p.visible);
        let a = &p.actions[0];
        assert_eq!(a.button, 0);
        assert!(!a.repeatable);
        assert!((a.interval_sec - 0.5).abs() < 1e-9);
        assert_eq!(a.press.len(), 1);
        assert_eq!(a.press[0].command, "property-assign");
        assert_eq!(
            a.press[0].arg("property"),
            Some("fdm/jsbsim/systems/manual-switches/cockpit/sw-canopy-trigger")
        );
        assert_eq!(a.press[0].arg("value"), Some("-1"));
    }

    /// C98: a two-point `<axis>` is a **hinge line**; SimGear's pivot is the
    /// midpoint of the two points. Rotating about the model origin instead
    /// throws the part away (the main landing gear ending up "up, rotated 90
    /// degrees"). A point on the line must stay fixed by the rotation.
    #[test]
    fn two_point_axis_rotates_around_the_hinge_line() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>rotate</type>
            <object-name>gear</object-name>
            <property>gear/gear/position-norm</property>
            <axis>
              <x1-m>1.0</x1-m><y1-m>0.0</y1-m><z1-m>0.0</z1-m>
              <x2-m>3.0</x2-m><y2-m>0.0</y2-m><z2-m>0.0</z2-m>
            </axis>
            <interpolation>
              <entry><ind>0.0</ind><dep>0</dep></entry>
              <entry><ind>1.0</ind><dep>-90</dep></entry>
            </interpolation>
          </animation>
        </PropertyList>"#;
        let anims = doc_anims(xml);
        let mut props = Tree::new();
        props.set("/gear/gear/position-norm", fg_props::PropValue::Float(1.0));
        let mut m = glam::Mat4::IDENTITY;
        for op in anims.ops() {
            if let Op::Rotate(mo) = op {
                if let Some(matrix) = motion_matrix(mo, true, &props) {
                    m = matrix * m;
                }
            }
        }
        // midpoint of the hinge line, and both endpoints: all on the axis
        let mid = glam::Vec3::new(2.0, 0.0, 0.0);
        let p = m.transform_point3(mid);
        assert!(
            (p - mid).length() < 1e-4,
            "hinge midpoint moved: {p:?} vs {mid:?}"
        );
        let e1 = glam::Vec3::new(1.0, 0.0, 0.0);
        assert!(
            (m.transform_point3(e1) - e1).length() < 1e-4,
            "endpoint moved"
        );
        // and the part really rotates: a point off the line moves
        let off = glam::Vec3::new(2.0, 1.0, 0.0);
        assert!(
            (m.transform_point3(off) - off).length() > 0.5,
            "the gear did not rotate at all"
        );
    }

    #[test]
    fn textranslate_and_texrotate_animate_the_uvs() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>textranslate</type>
            <object-name>drum</object-name>
            <property>instrumentation/altimeter/drum</property>
            <factor>0.25</factor>
            <factor-y>0.5</factor-y>
            <offset>0.1</offset>
          </animation>
          <animation>
            <type>texrotate</type>
            <object-name>needle</object-name>
            <property>instrumentation/altimeter/needle-deg</property>
            <factor>1.0</factor>
            <center><u>0.5</u><v>0.5</v></center>
          </animation>
        </PropertyList>"#;
        let anims = super::tests::doc_anims(xml);
        let mut props = Tree::new();
        props.set(
            "/instrumentation/altimeter/drum",
            fg_props::PropValue::Float(2.0),
        );
        props.set(
            "/instrumentation/altimeter/needle-deg",
            fg_props::PropValue::Float(90.0),
        );
        let mut uv = fg_scene::MeshPose::default();
        for op in anims.ops() {
            if let Op::Tex(t) = op {
                t.apply(&props, &mut uv);
            }
        }
        // tamburo: (2*0.25 + 0.1, 2*0.5) ; ago: 90° attorno a (0.5,0.5)
        assert!(
            (uv.uv_offset[0] - 0.6).abs() < 1e-6,
            "u: {:?}",
            uv.uv_offset
        );
        assert!((uv.uv_offset[1] - 1.0).abs() < 1e-6);
        assert!((uv.uv_rotate_deg - 90.0).abs() < 1e-6);
        assert_eq!(uv.uv_center, [0.5, 0.5]);
    }

    #[test]
    fn groups_and_scale() {
        let xml = r#"
        <PropertyList>
          <animation>
            <name>chute</name>
            <object-name>canopy</object-name>
            <object-name>lines</object-name>
          </animation>
          <animation>
            <type>scale</type>
            <object-name>chute</object-name>
            <property>systems/open</property>
            <x-min>0.1</x-min><y-min>1.0</y-min><z-min>0.1</z-min>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let op = &anims.ops()[0];
        // The group name must have been expanded into its members.
        assert_eq!(op.objects(), &["canopy".to_string(), "lines".to_string()]);
        let mut props = Tree::new();
        // Closed: clamped to the minima.
        let m = op.matrix(&props).unwrap();
        let s = m.to_cols_array();
        assert!((s[0] - 0.1).abs() < 1e-5);
        assert!((s[5] - 1.0).abs() < 1e-5);
        assert!((s[10] - 0.1).abs() < 1e-5);
        // Open: scale 1 on every axis.
        props.set("/systems/open", fg_props::PropValue::Float(1.0));
        let s = op.matrix(&props).unwrap().to_cols_array();
        assert!((s[0] - 1.0).abs() < 1e-5);
        assert!((s[10] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn material_transparency_and_emission() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>material</type>
            <object-name>glass</object-name>
            <transparency><alpha>0.9</alpha></transparency>
            <emission>
              <red>0.5</red><green>0.25</green><blue>0</blue>
              <factor-prop>lights/nav</factor-prop>
            </emission>
            <condition><property>lights/master</property></condition>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let op = &anims.ops()[0];
        assert_eq!(anims.ops().len(), 1);
        assert_eq!(static_alpha(&anims, "glass"), Some(0.9));

        let mut props = Tree::new();
        props.set("/lights/master", fg_props::PropValue::Bool(true));
        let pose = op.material_pose(&props).unwrap();
        assert_eq!(pose.alpha, Some(0.9));
        // factor-prop missing -> emission off (lamp behaviour)
        assert_eq!(pose.emission, Some([0.0, 0.0, 0.0]));
        props.set("/lights/nav", fg_props::PropValue::Float(2.0));
        let pose = op.material_pose(&props).unwrap();
        assert_eq!(pose.emission, Some([1.0, 0.5, 0.0]));

        // Condition false: no material values at all.
        props.set("/lights/master", fg_props::PropValue::Bool(false));
        assert!(op.material_pose(&props).is_none());
    }

    #[test]
    fn a_missing_colour_channel_is_zero() {
        // FG's `MaterialChannel` reads an absent channel as -1, clipped to 0;
        // defaulting it to 1 was a constant emission bias (C209).
        let xml = r#"
            <animation>
              <type>material</type>
              <object-name>panel</object-name>
              <emission><red>0.5</red></emission>
            </animation>
        "#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let pose = anims.ops()[0].material_pose(&Tree::new()).expect("pose");
        assert_eq!(pose.emission, Some([0.5, 0.0, 0.0]));
    }

    #[test]
    fn spin_rate_is_rpm() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>spin</type>
            <object-name>fan</object-name>
            <property>engines/engine/n1</property>
            <factor>25</factor>
            <center><x-m>1</x-m></center>
            <axis><x>1</x></axis>
            <condition><property>engines/engine[0]/running</property></condition>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let op = &anims.ops()[0];
        let mut props = Tree::new();
        props.set("/engines/engine/n1", fg_props::PropValue::Float(78.0));
        // SimGear: rps = value / 60 -> 78 * 25 / 60 rev/s = 32.5 rev/s
        props.set(
            "/engines/engine[0]/running",
            fg_props::PropValue::Bool(true),
        );
        let rate = op.spin_rate_deg_s(&props).unwrap();
        assert!((rate - 32.5 * 360.0).abs() < 1e-3, "rate={rate}");
        // Condition false: the angle must freeze (no rate).
        props.set(
            "/engines/engine[0]/running",
            fg_props::PropValue::Bool(false),
        );
        assert!(op.spin_rate_deg_s(&props).is_none());
        // A full turn must be identity.
        let m = op.spin_matrix(360.0).unwrap();
        let p = m.transform_point3(Vec3::new(0.0, 0.0, 1.0));
        assert!((p.z - 1.0).abs() < 1e-5);
    }

    #[test]
    fn select_hides_when_false() {
        let xml = r#"
        <PropertyList>
          <animation>
            <type>select</type>
            <object-name>secret</object-name>
            <condition><equals><property>gear/down</property><value>0</value></equals></condition>
          </animation>
        </PropertyList>"#;
        let d = doc(xml);
        let anims = Animations::parse(d.root_element());
        let mut scene = Scene::new();
        scene.push(fg_scene::Mesh {
            name: "secret".into(),
            positions: vec![[0.0, 0.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]],
            uvs: vec![[0.0, 0.0]],
            indices: vec![],
            material: Default::default(),
            texture: None,
            blend: fg_scene::Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: true,
            night_color: Vec::new(),
        });
        let mut props = Tree::new();
        props.set("/gear/down", fg_props::PropValue::Float(1.0));
        anims.apply(&mut scene, &props);
        assert!(scene.meshes.is_empty());
    }
}
