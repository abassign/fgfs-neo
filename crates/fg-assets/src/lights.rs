//! Luci procedurali degli aerei (`<light>` negli XML di modello).
//!
//! In FG una luce non è codice: è un elemento `<light>` in un XML caricato dal
//! modello (`Models/Parts/Composer/*.xml` per il G91, o un
//! `<animation><type>light</type>` legacy), raccolto da `SGLight` in
//! `/scenery/lights/light[n]`. Servono a illuminare la **cabina**
//! (`canopy-ambient-*`), i fari, i beacon. Senza di loro gli interni restano
//! neri anche se la geometria c'è (C78).
//!
//! Riferimento: `simgear/scene/model/SGLight.cxx` (configure, direzione, Value
//! ed espressioni), `simgear/misc/inputvalue.cxx` (`Value`: property/expression,
//! scale/offset/min/max/abs), `simgear/structure/SGExpression.cxx` (nodi
//! `<product>`, `<sum>`, `<difference>`, `<min>`, `<max>`, `<cos>`, …),
//! `simgear/misc/inputcolor.cxx` (colori).
//!
//! Contratto:
//! - direzione: `<pitch-deg>/<roll-deg>/<heading-deg>` = rotazione OSG
//!   `q = Rz(heading)·Rx(roll)·Ry(pitch)` applicata a `(0,0,-1)`;
//!   `<lookat-x-m/y/z-m>` = `normalize(lookat − position)`; `<pointing_x/y/z>`
//!   (ALS) = `normalize(−pointing)`; `<x>/<y>/<z>` = `normalize(d)`; assente =
//!   `(0,0,−1)`;
//! - `<spot-cutoff>` (gradi, default 180) e `<spot-exponent>` sono letti e
//!   passati al renderer: il cono è zero fuori dal cutoff, `cos^exponent`
//!   dentro (FG `clustered.glsl`);
//! - `<dim-factor>` è un `Value` di SimGear: `<property>` (assente = 0, la
//!   regola LGT-01), `<expression>` con i nodi di `SGExpression`, e i
//!   modificatori `scale`/`offset`/`min`/`max`/`abs`;
//! - posizione/direzione sono trasformate dalla matrice del modello che le
//!   contiene (`LiveModel` applica gli `<offsets>` gerarchici);
//! - `<animation><type>light</type>` legacy: nomi `light-type`, `exponent`,
//!   `cutoff`, `far-m`.
//!
//! Non supportato: colori dinamici (r/g/b/a con `<property>`/`<expression>`),
//! `<condition>` dentro `<dim-factor>`, `<intensity>`/`<color>` PBR (il G91 usa
//! lo schema legacy ambient/diffuse/specular), `<table>` nelle espressioni.

use fg_props::Tree;
use glam::{Mat4, Quat, Vec3};
use roxmltree::Node;

/// `<type>` di una luce. `point`/`spot` coprono gli aerei; il resto è tenuto
/// per non perdere informazione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Point,
    Spot,
    Directional,
    Other,
}

/// Espressione di SimGear (`SGExpression`) ridotta ai nodi usati dai modelli.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Const(f64),
    Prop(String),
    Sum(Vec<Expr>),
    Product(Vec<Expr>),
    Difference(Vec<Expr>),
    Min(Vec<Expr>),
    Max(Vec<Expr>),
    Abs(Box<Expr>),
    Sqr(Box<Expr>),
    Sqrt(Box<Expr>),
    Cos(Box<Expr>),
    Sin(Box<Expr>),
    Tan(Box<Expr>),
    Asin(Box<Expr>),
    Acos(Box<Expr>),
    Atan(Box<Expr>),
    Div(Box<Expr>, Box<Expr>),
    Mod(Box<Expr>, Box<Expr>),
    Pow(Box<Expr>, Box<Expr>),
    Clip {
        input: Box<Expr>,
        min: f64,
        max: f64,
    },
}

impl Expr {
    pub fn eval(&self, props: &Tree) -> f64 {
        match self {
            Expr::Const(v) => *v,
            // A driver that is missing means "off", not "full": FG's tree has
            // the node, ours only when the FDM/script publishes it (LGT-01).
            Expr::Prop(path) => props.get_number(path, 0.0),
            Expr::Sum(v) => v.iter().map(|e| e.eval(props)).sum(),
            Expr::Product(v) => v.iter().map(|e| e.eval(props)).product(),
            Expr::Difference(v) => {
                let mut it = v.iter();
                let first = it.next().map_or(0.0, |e| e.eval(props));
                it.fold(first, |a, e| a - e.eval(props))
            }
            Expr::Min(v) => v
                .iter()
                .map(|e| e.eval(props))
                .fold(f64::INFINITY, f64::min),
            Expr::Max(v) => v
                .iter()
                .map(|e| e.eval(props))
                .fold(f64::NEG_INFINITY, f64::max),
            Expr::Abs(e) => e.eval(props).abs(),
            Expr::Sqr(e) => e.eval(props).powi(2),
            Expr::Sqrt(e) => e.eval(props).max(0.0).sqrt(),
            Expr::Cos(e) => e.eval(props).cos(),
            Expr::Sin(e) => e.eval(props).sin(),
            Expr::Tan(e) => e.eval(props).tan(),
            Expr::Asin(e) => e.eval(props).clamp(-1.0, 1.0).asin(),
            Expr::Acos(e) => e.eval(props).clamp(-1.0, 1.0).acos(),
            Expr::Atan(e) => e.eval(props).atan(),
            Expr::Div(a, b) => {
                let d = b.eval(props);
                if d.abs() < 1e-12 {
                    0.0
                } else {
                    a.eval(props) / d
                }
            }
            Expr::Mod(a, b) => {
                let d = b.eval(props);
                if d.abs() < 1e-12 {
                    0.0
                } else {
                    a.eval(props).rem_euclid(d)
                }
            }
            Expr::Pow(a, b) => a.eval(props).powf(b.eval(props)),
            Expr::Clip { input, min, max } => input.eval(props).clamp(*min, *max),
        }
    }

    pub fn paths(&self, out: &mut Vec<String>) {
        match self {
            Expr::Prop(p) => out.push(p.clone()),
            Expr::Const(_) => {}
            Expr::Sum(v) | Expr::Product(v) | Expr::Difference(v) | Expr::Min(v) | Expr::Max(v) => {
                for e in v {
                    e.paths(out);
                }
            }
            Expr::Abs(e)
            | Expr::Sqr(e)
            | Expr::Sqrt(e)
            | Expr::Cos(e)
            | Expr::Sin(e)
            | Expr::Tan(e)
            | Expr::Asin(e)
            | Expr::Acos(e)
            | Expr::Atan(e) => e.paths(out),
            Expr::Div(a, b) | Expr::Mod(a, b) | Expr::Pow(a, b) => {
                a.paths(out);
                b.paths(out);
            }
            Expr::Clip { input, .. } => input.paths(out),
        }
    }

    /// Human-readable form for the launcher's Debug tab: where a light's
    /// intensity comes from, without needing to read the model XML.
    pub fn describe(&self) -> String {
        let join = |v: &[Expr]| v.iter().map(Expr::describe).collect::<Vec<_>>().join(" ");
        match self {
            Expr::Const(v) => format!("{v}"),
            Expr::Prop(p) => p.clone(),
            Expr::Sum(v) => format!(
                "({})",
                v.iter().map(Expr::describe).collect::<Vec<_>>().join(" + ")
            ),
            Expr::Product(v) => format!(
                "({})",
                v.iter().map(Expr::describe).collect::<Vec<_>>().join(" * ")
            ),
            Expr::Difference(v) => format!(
                "({})",
                v.iter().map(Expr::describe).collect::<Vec<_>>().join(" - ")
            ),
            Expr::Min(v) => format!("min({})", join(v)),
            Expr::Max(v) => format!("max({})", join(v)),
            Expr::Abs(e) => format!("abs({})", e.describe()),
            Expr::Sqr(e) => format!("sqr({})", e.describe()),
            Expr::Sqrt(e) => format!("sqrt({})", e.describe()),
            Expr::Cos(e) => format!("cos({})", e.describe()),
            Expr::Sin(e) => format!("sin({})", e.describe()),
            Expr::Tan(e) => format!("tan({})", e.describe()),
            Expr::Asin(e) => format!("asin({})", e.describe()),
            Expr::Acos(e) => format!("acos({})", e.describe()),
            Expr::Atan(e) => format!("atan({})", e.describe()),
            Expr::Div(a, b) => format!("({} / {})", a.describe(), b.describe()),
            Expr::Mod(a, b) => format!("({} mod {})", a.describe(), b.describe()),
            Expr::Pow(a, b) => format!("({} ^ {})", a.describe(), b.describe()),
            Expr::Clip { input, min, max } => {
                format!("clip({}, {min}, {max})", input.describe())
            }
        }
    }
}

/// Un `simgear::Value`: un'espressione più scale/offset/min/max/abs.
#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    expr: Expr,
}

impl Value {
    pub fn constant(v: f64) -> Self {
        Self {
            expr: Expr::Const(v),
        }
    }

    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// `simgear::Value::parse`: property-path / expression / constants, then
    /// the modifiers. `default` is used when the node is absent.
    pub fn parse(node: Option<Node<'_, '_>>, default: f64) -> Self {
        let Some(node) = node else {
            return Self::constant(default);
        };
        let mut expr = parse_value_node(node, default);
        let child = |tag: &str| {
            node.children()
                .find(|n| n.is_element() && n.has_tag_name(tag))
        };
        if let Some(s) = child("scale").or_else(|| child("factor")) {
            expr = Expr::Product(vec![expr, parse_value_node(s, 1.0)]);
        }
        if let Some(o) = child("offset") {
            expr = Expr::Sum(vec![expr, parse_value_node(o, 0.0)]);
        }
        if let Some(m) = child("min") {
            expr = Expr::Max(vec![expr, parse_value_node(m, f64::NEG_INFINITY)]);
        }
        if let Some(m) = child("max") {
            expr = Expr::Min(vec![expr, parse_value_node(m, f64::INFINITY)]);
        }
        let abs = child("abs")
            .and_then(|n| n.text())
            .map(|t| t.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if abs {
            expr = Expr::Abs(Box::new(expr));
        }
        Self { expr }
    }

    pub fn eval(&self, props: &Tree) -> f64 {
        self.expr.eval(props)
    }

    pub fn paths(&self, out: &mut Vec<String>) {
        self.expr.paths(out);
    }

    pub fn describe(&self) -> String {
        self.expr.describe()
    }
}

fn parse_value_node(node: Node<'_, '_>, default: f64) -> Expr {
    if let Some(expr_node) = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("expression"))
    {
        if let Some(first) = expr_node.children().find(Node::is_element) {
            return parse_expr(first);
        }
        return Expr::Const(0.0);
    }
    let property_path = |text: &str| -> String {
        let t = text.trim();
        if t.starts_with('/') {
            t.to_string()
        } else {
            format!("/{t}")
        }
    };
    if let Some(p) = node
        .children()
        .find(|n| n.is_element() && (n.has_tag_name("property") || n.has_tag_name("property-path")))
    {
        if let Some(text) = p.text().map(str::trim).filter(|t| !t.is_empty()) {
            return Expr::Prop(property_path(text));
        }
        return Expr::Const(default);
    }
    if let Some(child) = node.children().find(Node::is_element) {
        if is_expr_tag(child.tag_name().name()) {
            return parse_expr(child);
        }
    }
    match node.text().map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => match text.parse::<f64>() {
            Ok(v) => Expr::Const(v),
            Err(_) if text.contains('/') && !text.contains(' ') => Expr::Prop(property_path(text)),
            Err(_) => Expr::Const(default),
        },
        None => Expr::Const(default),
    }
}

fn is_expr_tag(tag: &str) -> bool {
    matches!(
        tag,
        "value"
            | "property"
            | "sum"
            | "product"
            | "prod"
            | "difference"
            | "dif"
            | "min"
            | "max"
            | "abs"
            | "fabs"
            | "sqr"
            | "sqrt"
            | "cos"
            | "sin"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "div"
            | "mod"
            | "pow"
            | "power"
            | "clip"
    )
}

fn parse_expr(node: Node<'_, '_>) -> Expr {
    let tag = node.tag_name().name();
    let children = || node.children().filter(Node::is_element).collect::<Vec<_>>();
    let nested =
        |nodes: &[Node<'_, '_>]| -> Vec<Expr> { nodes.iter().map(|n| parse_expr(*n)).collect() };
    match tag {
        "value" => node
            .text()
            .and_then(|t| t.trim().parse::<f64>().ok())
            .map_or(Expr::Const(0.0), Expr::Const),
        "property" => node
            .text()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| {
                Expr::Prop(if t.starts_with('/') {
                    t.to_string()
                } else {
                    format!("/{t}")
                })
            })
            .unwrap_or(Expr::Const(0.0)),
        "sum" => Expr::Sum(nested(&children())),
        "product" | "prod" => Expr::Product(nested(&children())),
        "difference" | "dif" => Expr::Difference(nested(&children())),
        "min" => Expr::Min(nested(&children())),
        "max" => Expr::Max(nested(&children())),
        "abs" | "fabs" => Expr::Abs(Box::new(first_expr(node))),
        "sqr" => Expr::Sqr(Box::new(first_expr(node))),
        "sqrt" => Expr::Sqrt(Box::new(first_expr(node))),
        "cos" => Expr::Cos(Box::new(first_expr(node))),
        "sin" => Expr::Sin(Box::new(first_expr(node))),
        "tan" => Expr::Tan(Box::new(first_expr(node))),
        "asin" => Expr::Asin(Box::new(first_expr(node))),
        "acos" => Expr::Acos(Box::new(first_expr(node))),
        "atan" => Expr::Atan(Box::new(first_expr(node))),
        "div" => pair(node).map_or(Expr::Const(0.0), |(a, b)| {
            Expr::Div(Box::new(a), Box::new(b))
        }),
        "mod" => pair(node).map_or(Expr::Const(0.0), |(a, b)| {
            Expr::Mod(Box::new(a), Box::new(b))
        }),
        "pow" | "power" => pair(node).map_or(Expr::Const(0.0), |(a, b)| {
            Expr::Pow(Box::new(a), Box::new(b))
        }),
        "clip" => {
            let input = Box::new(first_expr(node));
            let min = direct_number(node, "clipMin");
            let max = if node
                .children()
                .any(|n| n.is_element() && n.has_tag_name("clipMax"))
            {
                direct_number(node, "clipMax")
            } else {
                f64::INFINITY
            };
            Expr::Clip { input, min, max }
        }
        _ => Expr::Const(0.0),
    }
}

fn first_expr(node: Node<'_, '_>) -> Expr {
    node.children()
        .find(Node::is_element)
        .map(parse_expr)
        .unwrap_or(Expr::Const(0.0))
}

fn pair(node: Node<'_, '_>) -> Option<(Expr, Expr)> {
    let mut it = node.children().filter(Node::is_element);
    Some((parse_expr(it.next()?), parse_expr(it.next()?)))
}

#[derive(Clone, Debug)]
pub struct Light {
    pub name: String,
    pub kind: LightKind,
    /// Posizione nello spazio del modello (FG: X indietro, Y destra, Z su), metri.
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    /// `attenuation`: costante, lineare, quadratica.
    pub attenuation: [f32; 3],
    pub spot_exponent: f32,
    /// `<spot-cutoff>` in gradi (default 180): fuori dal cono la luce è zero.
    pub spot_cutoff: f32,
    /// `<range-m>`: il raggio oltre il quale FG non illumina più. 0 = dichiarato
    /// assente, e il renderer lo ricava dai coefficienti di attenuazione.
    pub range_m: f32,
    /// `<dim-factor>` (SimGear `Value`): l'intensità della luce, 0 = spenta.
    pub dim_factor: Value,
}

impl Light {
    /// Intensità corrente (0 = spenta): il `dim-factor` valutato sull'albero.
    pub fn intensity(&self, props: &Tree) -> f32 {
        self.dim_factor.eval(props).clamp(0.0, 4.0) as f32
    }

    /// Tutte le proprietà lette dal `dim-factor` (driver da chiedere all'FDM).
    pub fn property_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.dim_factor.paths(&mut out);
        out.sort();
        out.dedup();
        out
    }

    /// [`Self::transform`] in chain, for the loader's effect-light branch.
    pub fn transformed(mut self, m: Mat4) -> Self {
        self.transform(m);
        self
    }

    /// Trasforma posizione e direzione nella matrice del modello che la contiene.
    pub fn transform(&mut self, m: Mat4) {
        let p = m.transform_point3(Vec3::from_array(self.position));
        self.position = p.to_array();
        let d = m.transform_vector3(Vec3::from_array(self.direction));
        let d = d.normalize_or(Vec3::NEG_Z);
        self.direction = d.to_array();
    }

    /// Coseno del cutoff (il renderer lo vuole già calcolato).
    pub fn spot_cutoff_cos(&self) -> f32 {
        self.spot_cutoff.clamp(0.0, 180.0).to_radians().cos()
    }
}

/// Legge gli `<light>` e i legacy `<animation><type>light</type>` di un file.
pub fn parse_lights(xml: &str) -> Vec<Light> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for n in doc.root_element().descendants().filter(Node::is_element) {
        if n.has_tag_name("light") {
            if let Some(l) = light(n, false) {
                out.push(l);
            }
        } else if n.has_tag_name("animation") && is_light_animation(n) {
            if let Some(l) = light(n, true) {
                out.push(l);
            }
        }
    }
    out
}

fn is_light_animation(node: Node<'_, '_>) -> bool {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name("type"))
        .and_then(|n| n.text())
        .map(|t| t.trim() == "light")
        .unwrap_or(false)
}

fn light(node: Node<'_, '_>, legacy: bool) -> Option<Light> {
    let child = |tg: &str| {
        node.children()
            .find(|n| n.is_element() && n.has_tag_name(tg))
    };
    // Un `<animation>` legacy senza `<light-type>` non è una luce valida.
    let type_name = if legacy {
        direct_text(node, "light-type").or_else(|| direct_text(node, "type"))
    } else {
        direct_text(node, "type")
    };
    let type_name = type_name?;
    let kind = match type_name.as_str() {
        "point" => LightKind::Point,
        "spot" => LightKind::Spot,
        "directional" => LightKind::Directional,
        _ => LightKind::Other,
    };
    let pos = child("position");
    let position = [
        axis(pos, "x", legacy),
        axis(pos, "y", legacy),
        axis(pos, "z", legacy),
    ];
    let direction = direction(child("direction"), position);
    let color = |tag: &str| -> [f32; 4] {
        let Some(c) = child(tag) else {
            return [0.0, 0.0, 0.0, 1.0];
        };
        [
            direct_number(c, "r") as f32,
            direct_number(c, "g") as f32,
            direct_number(c, "b") as f32,
            direct_number(c, "a").max(1.0) as f32,
        ]
    };
    let attenuation = child("attenuation");
    let num = |primary: &str, fallback: &str, default: f64| -> f64 {
        direct_text(node, primary)
            .or_else(|| direct_text(node, fallback))
            .and_then(|t| t.parse::<f64>().ok())
            .unwrap_or(default)
    };
    let (spot_exponent, spot_cutoff) = if legacy {
        (
            num("exponent", "spot-exponent", 0.0),
            num("cutoff", "spot-cutoff", 180.0),
        )
    } else {
        (
            num("spot-exponent", "exponent", 0.0),
            num("spot-cutoff", "cutoff", 180.0),
        )
    };
    let range_m = if legacy {
        num("far-m", "range-m", 0.0)
    } else {
        num("range-m", "far-m", 0.0)
    };
    Some(Light {
        name: direct_text(node, "name").unwrap_or_default(),
        kind,
        position,
        direction,
        ambient: color("ambient"),
        diffuse: color("diffuse"),
        specular: color("specular"),
        attenuation: [
            triplet(attenuation, "c"),
            triplet(attenuation, "l"),
            triplet(attenuation, "q"),
        ],
        spot_exponent: spot_exponent as f32,
        spot_cutoff: spot_cutoff as f32,
        range_m: range_m as f32,
        dim_factor: Value::parse(child("dim-factor"), 1.0),
    })
}

/// Direzione della luce nello spazio modello, come `SGLight::configure`.
fn direction(node: Option<Node<'_, '_>>, position: [f32; 3]) -> [f32; 3] {
    let Some(node) = node else {
        return [0.0, 0.0, -1.0];
    };
    let has = |tag: &str| {
        node.children()
            .any(|n| n.is_element() && n.has_tag_name(tag))
    };
    if has("pitch-deg") {
        let p = direct_number(node, "pitch-deg").to_radians() as f32;
        let r = direct_number(node, "roll-deg").to_radians() as f32;
        let h = direct_number(node, "heading-deg").to_radians() as f32;
        // OSG: Quat(pitch, Y, roll, X, heading, Z) = Rz·Rx·Ry applied to -Z.
        let q = Quat::from_rotation_z(h) * Quat::from_rotation_x(r) * Quat::from_rotation_y(p);
        let d = q * Vec3::NEG_Z;
        return d.normalize_or(Vec3::NEG_Z).to_array();
    }
    if has("lookat-x-m") {
        let look = Vec3::new(
            direct_number(node, "lookat-x-m") as f32,
            direct_number(node, "lookat-y-m") as f32,
            direct_number(node, "lookat-z-m") as f32,
        );
        let d = look - Vec3::from_array(position);
        return d.normalize_or(Vec3::NEG_Z).to_array();
    }
    if has("pointing_x") {
        let d = Vec3::new(
            -direct_number(node, "pointing_x") as f32,
            -direct_number(node, "pointing_y") as f32,
            -direct_number(node, "pointing_z") as f32,
        );
        return d.normalize_or(Vec3::NEG_Z).to_array();
    }
    let d = Vec3::new(
        direct_number(node, "x") as f32,
        direct_number(node, "y") as f32,
        direct_number(node, "z") as f32,
    );
    d.normalize_or(Vec3::NEG_Z).to_array()
}

/// `<x-m>` quando c'è (metri), altrimenti `<x>`; in modalità legacy (i
/// `<animation><type>light</type>`) `<x>` vince quando presente, come in
/// `SGLight::configure`.
fn axis(node: Option<Node<'_, '_>>, axis: &str, legacy: bool) -> f32 {
    let Some(node) = node else {
        return 0.0;
    };
    let has = |tag: &str| {
        node.children()
            .any(|n| n.is_element() && n.has_tag_name(tag))
    };
    let m_tag = format!("{axis}-m");
    if legacy {
        if has(axis) {
            return direct_number(node, axis) as f32;
        }
    } else if has(&m_tag) {
        return direct_number(node, &m_tag) as f32;
    }
    if has(axis) {
        direct_number(node, axis) as f32
    } else {
        direct_number(node, &m_tag) as f32
    }
}

/// `<x-m>` quando c'è (metri), altrimenti `<x>` (vettori di attenuazione).
fn triplet(node: Option<Node<'_, '_>>, tag: &str) -> f32 {
    let Some(node) = node else {
        return 0.0;
    };
    match direct_text(node, tag) {
        Some(text) => text.parse().unwrap_or(0.0),
        None => 0.0,
    }
}

fn direct_number(node: Node<'_, '_>, tag: &str) -> f64 {
    direct_text(node, tag)
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn direct_text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
}
