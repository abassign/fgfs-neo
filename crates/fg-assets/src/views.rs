//! Le viste di FlightGear (`/sim/view[n]`, di solito in `<aereo>-views.xml`).
//!
//! In FG la vista non è codice: è un nodo dell'albero, incluso dall'aereo, e la
//! vista corrente è `/sim/current-view/*`. Gli aerei usano `internal` come
//! **gate** (`<equals><property>sim/current-view/internal</property><value>false</value>`)
//! per nascondere le parti esterne quando si guarda da dentro, e le luci della
//! cabina si accendono solo lì (C79/C80).
//!
//! Riferimento: `flightgear/src/Viewer/View.cxx` (parse di `/sim/view`),
//! `CameraGroup.cxx` (copia della vista scelta in `/sim/current-view`).

use fg_props::Tree;

/// Asse in cui FG esprime gli offset di una vista: **x destra, y su, z
/// indietro** (il modello è invece X indietro, Y destra, Z su).
#[derive(Clone, Debug, Default)]
pub struct ViewSpec {
    pub number: i32,
    /// Property path of the view node (`/sim/view` for an aircraft's unnamed
    /// first view, `/sim/view[n]` otherwise): the path view edits write to.
    pub node: String,
    pub name: String,
    /// `lookfrom` (occhio nel modello) è il caso delle viste interne.
    pub kind: String,
    pub internal: bool,
    pub from_model: bool,
    /// x destra, y su, z indietro (metri).
    pub offset: [f32; 3],
    /// Verso il bersaglio (metri), per le `lookat`/chase.
    pub target_offset: [f32; 3],
    pub pitch_offset_deg: f32,
    pub heading_offset_deg: f32,
    pub roll_offset_deg: f32,
    pub fov_deg: f32,
    pub near_m: f32,
    pub far_m: f32,
    /// `chase-distance-m` dell'aereo (negativo = dietro), per le viste `lookat`.
    pub chase_distance_m: f32,
}

impl ViewSpec {
    /// Offset dell'occhio nello spazio del **modello** (X indietro, Y destra, Z su).
    pub fn model_offset(&self) -> [f32; 3] {
        [self.offset[2], self.offset[0], self.offset[1]]
    }

    /// Offset del bersaglio nello spazio del modello.
    pub fn model_target_offset(&self) -> [f32; 3] {
        [
            self.target_offset[2],
            self.target_offset[0],
            self.target_offset[1],
        ]
    }
}

/// The built-in views of the UFO pointer (C222): not an aircraft in
/// `$FG_ROOT/Aircraft`, so the list lives here and both the launcher (View tab)
/// and the viewer read it from one place.
///
/// View 0 looks along the pointer (first person, 65°); view 1 orbits it from
/// outside (chase, 55°).
pub fn builtin_ufo_views() -> Vec<ViewSpec> {
    vec![
        ViewSpec {
            number: 0,
            name: "UFO".into(),
            kind: "lookfrom".into(),
            internal: true,
            from_model: true,
            offset: [0.0, 0.35, 0.0],
            fov_deg: 65.0,
            near_m: 0.05,
            far_m: 120_000.0,
            ..Default::default()
        },
        ViewSpec {
            number: 1,
            name: "UFO esterna".into(),
            kind: "lookat".into(),
            internal: false,
            from_model: false,
            // No fixed offset: a chase/orbit view around the model centre
            // (the aircraft when one is selected, radius-driven distance ≥ 20 m;
            // the pointer marker standalone, ≥ 8 m). Dragging orbits it.
            offset: [0.0, 0.0, 0.0],
            fov_deg: 55.0,
            near_m: 0.05,
            far_m: 120_000.0,
            chase_distance_m: -8.0,
            ..Default::default()
        },
    ]
}

/// Combined mode (aircraft + UFO pointer): keep the aircraft's views and append
/// the UFO's two viewpoints as extra views `900`/`901`, so the pilot view 0 and
/// every aircraft view stay reachable (before, `--ufo` replaced the aircraft's
/// list and view 0 became the UFO camera).
pub fn append_ufo_views(views: &mut Vec<ViewSpec>) {
    for mut v in builtin_ufo_views() {
        v.number += 900;
        v.name = format!("UFO · {}", v.name);
        v.node.clear();
        views.push(v);
    }
    views.sort_by_key(|v| v.number);
}

/// Tutte le viste dichiarate dall'aereo, ordinate per `n`.
pub fn parse(tree: &Tree) -> Vec<ViewSpec> {
    let Some(sim) = tree.get_node("/sim") else {
        return Vec::new();
    };
    // `<chase-distance-m>` sta accanto alle viste (incluso dentro `<sim>`).
    let chase = tree.get_number("/sim/chase-distance-m", -15.0) as f32;
    let mut out = Vec::new();
    for view in tree.children(sim, Some("view")) {
        let base = tree.path_of(view);
        let number = index_of(&base).unwrap_or(out.len() as i32);
        let config = format!("{base}/config");
        let num = |name: &str, default: f32| -> f32 {
            tree.get_number(&format!("{config}/{name}"), default as f64) as f32
        };
        let text = |name: &str| {
            tree.get_text(&format!("{base}/{name}"))
                .map(|t| t.to_string())
        };
        out.push(ViewSpec {
            number,
            node: base.clone(),
            name: text("name").unwrap_or_default(),
            kind: text("type").unwrap_or_else(|| "lookat".to_string()),
            internal: tree.get_bool(&format!("{base}/internal"), false),
            from_model: tree.get_bool(&format!("{config}/from-model"), false),
            offset: [
                num("x-offset-m", 0.0),
                num("y-offset-m", 0.0),
                num("z-offset-m", 0.0),
            ],
            target_offset: [
                num("target-x-offset-m", 0.0),
                num("target-y-offset-m", 0.0),
                num("target-z-offset-m", 0.0),
            ],
            pitch_offset_deg: num("pitch-offset-deg", 0.0),
            heading_offset_deg: num("heading-offset-deg", 0.0),
            roll_offset_deg: num("roll-offset-deg", 0.0),
            fov_deg: num("default-field-of-view-deg", 55.0),
            near_m: num("near-plane-m", 0.1),
            far_m: num("far-plane-m", 120_000.0),
            chase_distance_m: chase,
        });
    }
    out.sort_by_key(|v| v.number);
    out
}

/// Vista corrente (`/sim/current-view/view-number`, default 0) fra quelle
/// dichiarate: se il numero non esiste si usa la prima.
pub fn current(views: &[ViewSpec], tree: &Tree) -> Option<ViewSpec> {
    if views.is_empty() {
        return None;
    }
    let wanted = tree.get_number("/sim/current-view/view-number", 0.0) as i32;
    Some(
        views
            .iter()
            .find(|v| v.number == wanted)
            .unwrap_or(&views[0])
            .clone(),
    )
}

/// Scrive la vista scelta in `/sim/current-view/*` come fa FG: è così che i
/// `<condition>` sull'`internal` (parti esterne, luci di cabina) funzionano.
pub fn apply(view: &ViewSpec, tree: &mut Tree) {
    let set_num = |tree: &mut Tree, path: &str, value: f64| {
        tree.set(path, fg_props::PropValue::Float(value));
    };
    tree.set(
        "/sim/current-view/view-number",
        fg_props::PropValue::Int(i64::from(view.number)),
    );
    tree.set(
        "/sim/current-view/internal",
        fg_props::PropValue::Bool(view.internal),
    );
    set_num(
        tree,
        "/sim/current-view/field-of-view",
        f64::from(view.fov_deg),
    );
    set_num(
        tree,
        "/sim/current-view/pitch-offset-deg",
        f64::from(view.pitch_offset_deg),
    );
    set_num(
        tree,
        "/sim/current-view/heading-offset-deg",
        f64::from(view.heading_offset_deg),
    );
    let base = "/sim/current-view/config";
    for (name, value) in [
        ("x-offset-m", view.offset[0]),
        ("y-offset-m", view.offset[1]),
        ("z-offset-m", view.offset[2]),
    ] {
        set_num(tree, &format!("{base}/{name}"), f64::from(value));
        // The same value in the **runtime** node: in FG `/sim/current-view/x-offset-m`
        // is tied to `View::getAdjustXOffset_m`, which starts at the view's own
        // offset (`resetOffsetsAndFOV`) and then moves with the head/pan keys.
        set_num(tree, &format!("/sim/current-view/{name}"), f64::from(value));
    }
}

/// Where the viewpoint stands now: `/sim/current-view/{x,y,z}-offset-m` (FG
/// `View::getAdjust*Offset_m`), x right, y up, z back, metres.
///
/// It **includes** the view's configured offset, exactly as in FG (`View` ties
/// the property to the adjustable offset, not to the config one).
pub fn adjust_offset(tree: &Tree) -> [f32; 3] {
    let get = |name: &str| tree.get_number(&format!("/sim/current-view/{name}"), 0.0) as f32;
    [get("x-offset-m"), get("y-offset-m"), get("z-offset-m")]
}

/// Everything FG's view properties say about the camera: not only the
/// translation (C122) but the **angular** offsets and the field of view.
///
/// `ab-camera` — the aircraft's own camera automation, its Nasal script — moves
/// all of these: keeping only the offsets meant "the camera moves but nothing
/// happens", because the rotations and the zoom were dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewAdjust {
    pub offset: [f32; 3],
    /// `/sim/current-view/heading-offset-deg` — positive turns the view left.
    pub heading_deg: f32,
    /// `/sim/current-view/pitch-offset-deg` — positive looks up.
    pub pitch_deg: f32,
    /// `/sim/current-view/field-of-view`, when the tree has one (> 0).
    pub fov_deg: Option<f32>,
}

impl ViewAdjust {
    /// True when nothing moves: the camera can keep its own pose.
    pub fn is_neutral(&self) -> bool {
        self.offset.iter().all(|v| v.abs() < 1e-6)
            && self.heading_deg.abs() < 1e-6
            && self.pitch_deg.abs() < 1e-6
    }
}

/// Reads [`ViewAdjust`] from the tree (FG's `/sim/current-view/*`).
pub fn view_adjust(tree: &Tree) -> ViewAdjust {
    let get = |name: &str| tree.get_number(&format!("/sim/current-view/{name}"), 0.0) as f32;
    let fov = get("field-of-view");
    ViewAdjust {
        offset: [get("x-offset-m"), get("y-offset-m"), get("z-offset-m")],
        heading_deg: get("heading-offset-deg"),
        pitch_deg: get("pitch-offset-deg"),
        fov_deg: (fov > 1.0).then_some(fov),
    }
}

/// Moves the viewpoint by `delta` metres along one axis (0 = right, 1 = up,
/// 2 = back), inside `/sim/current-view/{x,y,z}-offset-m`.
///
/// The keys are only one way in: FG's own joystick bindings
/// (`Input/Joysticks/Saitek/X52.xml`) and `--prop` write the same three nodes, so
/// the property stays the single source of truth (C122).
pub fn pan(tree: &mut Tree, axis: usize, delta: f32) {
    let name = match axis {
        0 => "x-offset-m",
        1 => "y-offset-m",
        _ => "z-offset-m",
    };
    let current = tree.get_number(&format!("/sim/current-view/{name}"), 0.0);
    tree.set(
        &format!("/sim/current-view/{name}"),
        fg_props::PropValue::Float(current + f64::from(delta)),
    );
}

/// Puts the viewpoint back on the view's configured offset (FG's
/// `view.resetViewPos()`); `None` (orbit camera) puts it at zero.
pub fn reset_offset(tree: &mut Tree, view: Option<&ViewSpec>) {
    let offset = view.map(|v| v.offset).unwrap_or([0.0; 3]);
    for (name, value) in [
        ("x-offset-m", offset[0]),
        ("y-offset-m", offset[1]),
        ("z-offset-m", offset[2]),
    ] {
        tree.set(
            &format!("/sim/current-view/{name}"),
            fg_props::PropValue::Float(f64::from(value)),
        );
    }
}

fn index_of(path: &str) -> Option<i32> {
    let start = path.rfind('[')? + 1;
    let end = path[start..].find(']')? + start;
    path[start..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forma di `G91-views.xml`: vista 0 interna (cabina), 1..6 esterne, 7 lookfrom alta.
    fn g91_views() -> Tree {
        let xml = r#"<PropertyList>
            <chase-distance-m type="double"> -15 </chase-distance-m>
            <view n="7">
                <name>Tail Camera View</name>
                <type>lookfrom</type>
                <internal archive="y">true</internal>
                <config>
                    <from-model type="bool">true</from-model>
                    <x-offset-m archive="y"> 0.000 </x-offset-m>
                    <y-offset-m archive="y"> 5.000 </y-offset-m>
                    <z-offset-m archive="y"> 3.227 </z-offset-m>
                    <pitch-offset-deg> -5 </pitch-offset-deg>
                    <default-field-of-view-deg type="double"> 30 </default-field-of-view-deg>
                </config>
            </view>
            <view n="0">
                <internal archive="y">true</internal>
                <config>
                    <x-offset-m archive="y"> 0.0 </x-offset-m>
                    <y-offset-m archive="y"> 0.815 </y-offset-m>
                    <z-offset-m archive="y"> -2.60 </z-offset-m>
                    <pitch-offset-deg> -12.6 </pitch-offset-deg>
                    <default-field-of-view-deg type="double"> 75.0 </default-field-of-view-deg>
                </config>
            </view>
            <view n="1">
                <config><target-z-offset-m type="double"> 0 </target-z-offset-m></config>
            </view>
        </PropertyList>"#;
        let mut tree = Tree::new();
        // In FG le viste stanno in `/sim/view[n]` (il file è incluso dentro `<sim>`).
        tree.load_xml(xml, "/sim").expect("xml delle viste");
        tree
    }

    #[test]
    fn parses_the_g91_view_list() {
        let tree = g91_views();
        let views = parse(&tree);
        assert_eq!(views.len(), 3);
        let cockpit = &views[0];
        assert_eq!(cockpit.number, 0);
        assert!(cockpit.internal, "la vista 0 è interna (cabina)");
        assert!((cockpit.offset[1] - 0.815).abs() < 1e-6, "y = su");
        assert!((cockpit.pitch_offset_deg + 12.6).abs() < 1e-6);
        assert!((cockpit.fov_deg - 75.0).abs() < 1e-6);
        // lo stesso offset espresso nello spazio del modello (X indietro)
        let m = cockpit.model_offset();
        assert!((m[0] + 2.60).abs() < 1e-6, "z-back → X indietro: {m:?}");
        assert!((m[2] - 0.815).abs() < 1e-6);

        let tail = views.iter().find(|v| v.number == 7).expect("vista 7");
        assert_eq!(tail.kind, "lookfrom");
        assert!(tail.from_model);
        assert!((tail.fov_deg - 30.0).abs() < 1e-6);
        // le viste esterne non sono `internal`
        assert!(!views.iter().find(|v| v.number == 1).unwrap().internal);
    }

    #[test]
    fn applying_a_view_writes_the_current_view_nodes() {
        let mut tree = g91_views();
        let views = parse(&tree);
        let cockpit = views.iter().find(|v| v.number == 0).unwrap().clone();
        apply(&cockpit, &mut tree);
        assert!(tree.get_bool("/sim/current-view/internal", false));
        assert_eq!(
            tree.get("/sim/current-view/view-number"),
            Some(fg_props::PropValue::Int(0))
        );
        assert!((tree.get_number("/sim/current-view/field-of-view", 0.0) - 75.0).abs() < 1e-6);
        // `current()` rilegge quello che abbiamo scritto
        let back = current(&views, &tree).expect("vista");
        assert_eq!(back.number, 0);
        assert!(back.internal);
        // numero inesistente → si ricade sulla prima
        tree.set(
            "/sim/current-view/view-number",
            fg_props::PropValue::Int(99),
        );
        assert_eq!(current(&views, &tree).unwrap().number, 0);
        // Il punto di vista parte dall'offset della vista (FG: `View` lega
        // `/sim/current-view/*-offset-m` all'offset **regolabile**, che parte
        // dal valore della vista).
        assert!((tree.get_number("/sim/current-view/y-offset-m", 0.0) - 0.815).abs() < 1e-6);
        assert!((tree.get_number("/sim/current-view/z-offset-m", 0.0) + 2.60).abs() < 1e-6);
    }

    #[test]
    fn the_viewpoint_pans_and_goes_back_to_the_view_offset() {
        let mut tree = g91_views();
        let views = parse(&tree);
        let cockpit = views.iter().find(|v| v.number == 0).unwrap().clone();
        apply(&cockpit, &mut tree);
        assert_eq!(adjust_offset(&tree), cockpit.offset);
        // CTRL+Right: 5 cm to the right, and only that axis moves.
        pan(&mut tree, 0, 0.05);
        let panned = adjust_offset(&tree);
        assert!(
            (panned[0] - (cockpit.offset[0] + 0.05)).abs() < 1e-6,
            "{panned:?}"
        );
        assert!((panned[1] - cockpit.offset[1]).abs() < 1e-6);
        assert!((panned[2] - cockpit.offset[2]).abs() < 1e-6);
        // CTRL+PageUp: forward, i.e. *less* back (z is "back" in FG).
        pan(&mut tree, 2, -0.05);
        assert!((adjust_offset(&tree)[2] - (cockpit.offset[2] - 0.05)).abs() < 1e-6);
        // Esc: back on the view, and the orbit camera on zero.
        reset_offset(&mut tree, Some(&cockpit));
        assert_eq!(adjust_offset(&tree), cockpit.offset);
        reset_offset(&mut tree, None);
        assert_eq!(adjust_offset(&tree), [0.0; 3]);
        // Without the nodes at all (no view), panning starts from zero.
        let mut bare = Tree::new();
        pan(&mut bare, 1, 0.05);
        assert!((adjust_offset(&bare)[1] - 0.05).abs() < 1e-6);
    }
}
