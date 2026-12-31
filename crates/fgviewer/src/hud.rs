//! # Mechanism: FlightGear's XML HUD (`$FG_ROOT/Huds/*.xml`), the data half
//!
//! In FlightGear the HUD is *data*: `/sim/hud/path` names a file (default
//! `Huds/default.xml`), `/sim/hud/visibility[n]` turns it on, and the file
//! describes the items — `<label>`, `<tape>`, `<gauge>`, `<dial>`, `<ladder>` —
//! plus `<import>`s of further files with pixel offsets. Positions live in a
//! 640x480 plane whose origin is the **centre** and whose `y` grows **up**
//! (`$FG_ROOT/Docs/README.hud`, "About Instrument Placement").
//!
//! This module reads that data and turns it into a [`Hud`] draw list each frame.
//! Drawing is `fg-render`'s job (`fg_render::hud`): the two halves share only the
//! draw list, so nothing here knows about wgpu and nothing there knows about
//! properties.
//!
//! Contract:
//! * [`HudDef::load`] reads `$FG_ROOT/Huds/<path>` (absolute paths too) and
//!   follows `<import>` up to [`MAX_IMPORT_DEPTH`], adding `<x-offset>` /
//!   `<y-offset>` to the imported items — FG's own placement rule;
//! * [`HudDef::build`] writes one `Hud::text` per visible `<label>`, reading the
//!   `<input><property>` of the frame **from the property tree the renderer
//!   owns**, with `<factor>` applied like FG's input channel;
//! * a `<condition>` is evaluated with SimGear's `condition.cxx` semantics for
//!   the subset the HUD data uses (`property`, `equals`, `greater-than`,
//!   `greater-than-equals`, `less-than`, `and`, `or`, `not`); a false condition
//!   hides the item, and a **missing** property is false (never an error);
//! * `<format>` is printed with the `sprintf` subset the data uses (`%[0-][width]
//!   [.prec][dfegsu]`), because the labels are FG's own format strings;
//! * what is not implemented is **counted and logged**, never silent: `<tape>`,
//!   `<gauge>`, `<dial>`, `<ladder>`, `<enable3d>`, `<blinking>`, `<box>` and the
//!   inputs' `<damp>`.
//!
//! FG reference: `src/HUD/hud.cxx` (`/sim/hud/*`), `$FG_ROOT/Huds/*.xml`,
//! `$FG_ROOT/Docs/README.hud`.
//! Verified by: `an_import_places_its_labels_with_the_offsets`,
//! `a_condition_hides_the_item_and_a_missing_property_is_false`,
//! `the_format_is_printed_like_printf`, `the_developer_hud_shows_speed_and_altitude`.

mod cond;
mod format;
mod input;
mod label;
mod ladder;
mod scale;

pub use cond::Cond;
pub use label::Label;
pub use ladder::Ladder;
pub use scale::Scale;

use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use fg_props::{PropValue, Tree};
use fg_render::hud::Hud;

/// How deep `<import>` chains are followed (FG's HUD data nests two levels).
pub const MAX_IMPORT_DEPTH: usize = 8;

/// FG's default HUD file (`/sim/hud/path`).
pub const DEFAULT_PATH: &str = "Huds/default.xml";

/// FG's options for `/sim/hud/*`, applied after the `--prop` overrides so that an
/// explicit property still wins: `--enable-hud` is `--prop:/sim/hud/visibility[1]=true`
/// in FG's own option table (`src/Main/options.cxx`).
pub fn defaults(tree: &mut Tree, enable_hud: bool) {
    if enable_hud || tree.get("/sim/hud/visibility[1]").is_none() {
        tree.set("/sim/hud/visibility[1]", PropValue::Bool(enable_hud));
    }
    if tree.get("/sim/hud/path").is_none() {
        tree.set("/sim/hud/path", PropValue::String(DEFAULT_PATH.into()));
    }
}

/// One item of a HUD file.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Label(Label),
    Scale(Scale),
    Ladder(Ladder),
}

impl Item {
    fn condition(&self) -> Option<&Cond> {
        match self {
            Item::Label(l) => l.condition.as_ref(),
            Item::Scale(s) => s.condition.as_ref(),
            Item::Ladder(l) => l.condition.as_ref(),
        }
    }

    /// How many filter slots this item needs: a ladder has two channels
    /// (`pitch-input` and `roll-input`), everything else one.
    fn channels(&self) -> usize {
        match self {
            Item::Ladder(_) => 2,
            _ => 1,
        }
    }

    fn name(&self) -> &str {
        match self {
            Item::Label(l) => &l.name,
            Item::Scale(s) => &s.name,
            Item::Ladder(l) => &l.name,
        }
    }
}

/// A HUD definition, ready to be drawn.
#[derive(Clone, Debug, Default)]
pub struct HudDef {
    /// `<name>` of the HUD file, for the log.
    pub name: String,
    /// The file it was read from (resolved).
    pub file: PathBuf,
    pub items: Vec<Item>,
    /// First filter slot of each item (see [`Item::channels`]).
    slot_base: Vec<usize>,
    /// Item types we read but do not draw yet, and how many: declared, not lost.
    pub unsupported: BTreeMap<String, usize>,
}

impl HudDef {
    /// Read `/sim/hud/path` (relative to `fgdata`) and its imports.
    pub fn load(fgdata: &Path, path: &str) -> anyhow::Result<Self> {
        let path = if path.trim().is_empty() {
            DEFAULT_PATH
        } else {
            path
        };
        let file = resolve(fgdata, path);
        let mut def = Self {
            file: file.clone(),
            ..Default::default()
        };
        def.read(fgdata, &file, [0.0, 0.0], 0)?;
        let mut slot = 0;
        def.slot_base = def
            .items
            .iter()
            .map(|item| {
                let base = slot;
                slot += item.channels();
                base
            })
            .collect();
        if !def.unsupported.is_empty() {
            let list = def
                .unsupported
                .iter()
                .map(|(k, n)| format!("{k} x{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            log::info!(
                "HUD: {} — {} items; not drawn (declared): {list}",
                def.file.display(),
                def.items.len()
            );
        } else {
            log::info!("HUD: {} — {} items", def.file.display(), def.items.len());
        }
        log::debug!("HUD: items: {}", def.item_names().join(", "));
        Ok(def)
    }

    fn read(
        &mut self,
        fgdata: &Path,
        file: &Path,
        offset: [f32; 2],
        depth: usize,
    ) -> anyhow::Result<()> {
        if depth > MAX_IMPORT_DEPTH {
            anyhow::bail!(
                "HUD: imports nested deeper than {MAX_IMPORT_DEPTH}: {}",
                file.display()
            );
        }
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("HUD: reading {}", file.display()))?;
        let doc = roxmltree::Document::parse(&text)
            .with_context(|| format!("HUD: XML non valido in {}", file.display()))?;
        let root = doc.root_element();
        if depth == 0
            && let Some(name) = child(&root, "name")
        {
            self.name = text_of(&name);
        }
        // FG's own global setting; we always draw the 2D HUD and say so once.
        if depth == 0 && child(&root, "enable3d").is_some() {
            *self.unsupported.entry("enable3d".into()).or_default() += 1;
        }
        for node in root.children().filter(|c| c.is_element()) {
            match node.tag_name().name() {
                "import" => {
                    let Some(path) = child(&node, "path") else {
                        continue;
                    };
                    let mut delta = [0.0, 0.0];
                    if let Some(v) = child(&node, "x-offset") {
                        delta[0] = text_of(&v).parse().unwrap_or(0.0);
                    }
                    if let Some(v) = child(&node, "y-offset") {
                        delta[1] = text_of(&v).parse().unwrap_or(0.0);
                    }
                    let next = resolve(fgdata, &text_of(&path));
                    self.read(
                        fgdata,
                        &next,
                        [offset[0] + delta[0], offset[1] + delta[1]],
                        depth + 1,
                    )?;
                }
                "label" => self.items.push(Item::Label(Label::parse(&node, offset))),
                // `<tape>` and `<gauge>` are FG's "instrument scale": one
                // mechanism, a box whose numbers scroll (`hud/scale.rs`).
                "tape" | "gauge" => self.items.push(Item::Scale(Scale::parse(&node, offset))),
                "ladder" => {
                    let ladder = Ladder::parse(&node, offset);
                    for option in &ladder.undrawn {
                        *self.unsupported.entry((*option).to_string()).or_default() += 1;
                    }
                    self.items.push(Item::Ladder(ladder));
                }
                // `<name>` is the file's title, not an item: imported files have
                // one too and it must not appear in the "not drawn" list.
                "name" => {}
                other => {
                    *self.unsupported.entry(other.to_string()).or_default() += 1;
                }
            }
        }
        Ok(())
    }

    /// Draw the items that are visible now into `out`.
    ///
    /// `filters` is the per-item low-pass memory (index-aligned with
    /// [`HudDef::items`]): an item hidden by its condition keeps its history, as
    /// FG's input channel does.
    pub fn build(&self, tree: &Tree, color: [f32; 4], filters: &mut Vec<f64>, out: &mut Hud) {
        let slots = self.slot_base.len() + self.items.last().map_or(0, |i| i.channels());
        if filters.len() < slots {
            filters.resize(slots, 0.0);
        }
        for (i, item) in self.items.iter().enumerate() {
            if let Some(cond) = item.condition()
                && !cond.eval(tree)
            {
                continue;
            }
            let base = self.slot_base[i];
            let state = &mut filters[base];
            match item {
                Item::Label(label) => {
                    let value = label.input.value(tree, state);
                    label.draw(value.as_ref(), color, out);
                }
                Item::Scale(scale) => {
                    let Some(value) = scale::channel_value(&scale.input, tree, state) else {
                        continue;
                    };
                    scale.draw(value, color, out);
                }
                Item::Ladder(ladder) => {
                    // Pitch and roll have their own channels and their own filters.
                    let pitch = ladder.pitch.value(tree, state).map(|v| v.as_f64());
                    let roll = ladder
                        .roll
                        .value(tree, &mut filters[base + 1])
                        .map(|v| v.as_f64());
                    if let (Some(pitch), Some(roll)) = (pitch, roll) {
                        ladder.draw(pitch as f32, roll as f32, color, out);
                    }
                }
            }
        }
    }

    /// Names of the items this HUD defines (the log and the tests use them).
    pub fn item_names(&self) -> Vec<&str> {
        self.items.iter().map(|i| i.name()).collect()
    }
}

/// The first child element called `name` (FG's XML over and over).
pub(super) fn child<'a, 'i>(
    node: &roxmltree::Node<'a, 'i>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'i>> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
}

/// The trimmed text of an element (`<x> -281 </x>` → `-281`).
pub(super) fn text_of(node: &roxmltree::Node<'_, '_>) -> String {
    node.text().unwrap_or("").trim().to_string()
}

/// FG resolves `/sim/hud/path` under `$FG_ROOT` unless it is absolute.
fn resolve(fgdata: &Path, path: &str) -> PathBuf {
    let given = Path::new(path);
    if given.is_absolute() {
        given.to_path_buf()
    } else {
        fgdata.join(given)
    }
}

/// The live HUD of one run: the file named by `/sim/hud/path`, reloaded when
/// that property changes, drawn while `/sim/hud/visibility[1]` is true.
///
/// Interior mutability because the frame loop holds `&self` (the renderer and
/// the scene are borrowed from the same struct).
pub struct Runtime {
    fgdata: Option<PathBuf>,
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    path: String,
    def: Option<HudDef>,
    hud: Hud,
    /// FG's `EWMA_lowpass` memory, one per item (see `hud/input.rs`).
    filters: Vec<f64>,
}

impl Runtime {
    pub fn new(fgdata: Option<PathBuf>) -> Self {
        Self {
            fgdata,
            state: RefCell::new(State::default()),
        }
    }

    /// The draw list of this frame, or `None` when the HUD is off or empty.
    ///
    /// `/sim/hud/path` is followed like FG follows it: changing it loads another
    /// HUD file, and a file that cannot be read is logged **once** (a HUD that
    /// silently disappears is worse than no HUD).
    pub fn frame(&self, tree: &Tree) -> Option<Ref<'_, Hud>> {
        if !(tree.get_bool("/sim/hud/visibility[1]", false)
            || tree.get_bool("/sim/hud/visibility", false))
        {
            return None;
        }
        let path = tree
            .get("/sim/hud/path")
            .map(|v| match v {
                PropValue::String(s) => s.trim().to_string(),
                other => other.as_f64().to_string(),
            })
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| DEFAULT_PATH.to_string());
        let mut state = self.state.borrow_mut();
        if state.def.is_none() || state.path != path {
            state.path = path.clone();
            state.def = match self.fgdata.as_deref() {
                Some(fgdata) => match HudDef::load(fgdata, &path) {
                    Ok(def) => Some(def),
                    Err(e) => {
                        log::warn!("HUD: {e:#}");
                        None
                    }
                },
                None => None,
            };
            if self.fgdata.is_none() {
                log::warn!("HUD: no fgdata (--fgdata/FG_ROOT): HUD off");
            }
            // A new file starts with empty filters, as in FG.
            state.filters.clear();
        }
        {
            let State {
                def, hud, filters, ..
            } = &mut *state;
            let def = def.as_ref()?;
            hud.clear();
            def.build(tree, color(tree), filters, hud);
        }
        if state.hud.is_empty() {
            return None;
        }
        drop(state);
        // The caller draws from this list; it is rebuilt at the next frame.
        Some(Ref::map(self.state.borrow(), |s| &s.hud))
    }
}

/// Draw this frame's overlay into `target`, if the HUD is on.
///
/// The window's frame loop calls this with the surface it just tone-mapped; the
/// HUD is its own pass over that frame, as FG draws it in `DISPLAY` after the
/// scene.
pub fn draw(
    renderer: &fg_render::Renderer,
    target: fg_render::hud::Target<'_>,
    runtime: &Runtime,
    tree: &Tree,
) {
    if let Some(list) = runtime.frame(tree) {
        let cb = renderer.hud_to_view(target, &list);
        renderer.queue.submit(Some(cb));
    }
}

/// HUD ink colour: `/sim/hud/color/{r,g,b,a}`, FG's green by default.
pub fn color(tree: &Tree) -> [f32; 4] {
    [
        tree.get_number("/sim/hud/color/r", 0.0) as f32,
        tree.get_number("/sim/hud/color/g", 1.0) as f32,
        tree.get_number("/sim/hud/color/b", 0.0) as f32,
        tree.get_number("/sim/hud/color/a", 1.0) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fghud-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Huds/Instruments")).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn an_import_places_its_labels_with_the_offsets() {
        let dir = temp_dir("import");
        write(
            &dir,
            "Huds/main.xml",
            r#"<PropertyList><name>Test Hud</name>
                 <import><path>Huds/Instruments/inner.xml</path>
                   <x-offset>100</x-offset><y-offset>-50</y-offset></import>
                 <label><name>top</name><x>10</x><y>20</y>
                   <format>TOP</format></label>
               </PropertyList>"#,
        );
        write(
            &dir,
            "Huds/Instruments/inner.xml",
            r#"<PropertyList>
                 <label><name>inner</name><x>1</x><y>2</y><halign>left</halign>
                   <format>IN</format>
                   <input><property>/position/altitude-ft</property></input></label>
               </PropertyList>"#,
        );
        let def = HudDef::load(&dir, "Huds/main.xml").unwrap();
        assert_eq!(def.name, "Test Hud");
        assert_eq!(def.item_names(), vec!["inner", "top"]);
        let Item::Label(inner) = &def.items[0] else {
            panic!("a label");
        };
        assert_eq!((inner.x, inner.y), (101.0, -48.0), "the import offsets");
        assert_eq!(inner.align, fg_render::hud::Align::Left);
        let Item::Label(top) = &def.items[1] else {
            panic!("a label");
        };
        assert_eq!((top.x, top.y), (10.0, 20.0));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_condition_hides_the_item_and_a_missing_property_is_false() {
        let dir = temp_dir("cond");
        write(
            &dir,
            "Huds/cond.xml",
            r#"<PropertyList>
                 <label><name>obs</name><x>0</x><y>0</y><format>OBS</format>
                   <condition><equals><property>/instrumentation/gps/mode</property>
                     <value>obs</value></equals></condition></label>
                 <label><name>always</name><x>0</x><y>10</y><format>OK</format></label>
               </PropertyList>"#,
        );
        let def = HudDef::load(&dir, "Huds/cond.xml").unwrap();
        let mut tree = Tree::new();
        let mut hud = Hud::default();
        let mut filters = Vec::new();
        def.build(&tree, [0.0; 4], &mut filters, &mut hud);
        // Only "always": the missing property makes the condition false.
        assert_eq!(hud.quads().len(), 2, "one line only (2 characters)");
        tree.set("/instrumentation/gps/mode", PropValue::String("obs".into()));
        let mut hud = Hud::default();
        def.build(&tree, [0.0; 4], &mut filters, &mut hud);
        assert_eq!(hud.quads().len(), 5, "OBS + OK");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_developer_hud_shows_speed_and_altitude() {
        // The real fgdata when it is installed here (the data is an external
        // input, so this test skips rather than fails without it).
        let Ok(fgdata) = std::env::var("FG_ROOT") else {
            return;
        };
        let file = Path::new(&fgdata).join("Huds/developer.xml");
        if !file.is_file() {
            return;
        }
        let def = HudDef::load(Path::new(&fgdata), "Huds/developer.xml").unwrap();
        let names = def.item_names();
        assert!(names.contains(&"airspeed"), "{names:?}");
        assert!(names.contains(&"altitude"), "{names:?}");
        let mut tree = Tree::new();
        tree.set("/velocities/airspeed-kt", PropValue::Float(112.0));
        tree.set("/position/altitude-ft", PropValue::Float(3300.0));
        let mut hud = Hud::default();
        let mut filters = Vec::new();
        def.build(&tree, [0.0, 1.0, 0.0, 1.0], &mut filters, &mut hud);
        // "Airspeed   %5.0f Kts" -> 21 characters, one glyph each.
        let air = def
            .items
            .iter()
            .find_map(|i| match i {
                Item::Label(l) if l.name == "airspeed" => Some(l),
                _ => None,
            })
            .unwrap();
        let text = format::format_value(&air.format, Some(&PropValue::Float(112.0)));
        assert_eq!(text, "Airspeed     112 Kts", "{text}");
        assert!(hud.quads().len() > 20);
    }
}
