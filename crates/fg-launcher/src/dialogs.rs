//! # Mechanism: FlightGear's XML dialogs — catalogue, menu wiring, widget JSON
//!
//! FlightGear builds the dialog catalog from two directories
//! (`src/GUI/new_gui.cxx::NewGUI::init`): `$FG_ROOT/gui/dialogs` (core) and
//! `<aircraft-dir>/gui/dialogs` (the aircraft's own; it overrides core by
//! dialog name). Each XML file registers its `<name>` — which is **not**
//! necessarily the file name (`c172p/gui/dialogs/immat.xml` → `registration-dialog`,
//! `c172p-ground-equipment.xml` → `ground-operations`). A menu entry opens a
//! dialog via `dialog-show`/`dialog-toggle`/`dialog-close` + `<dialog-name>`;
//! most aircraft do this (MiG-15bis, c172p) while the G91 writes a menu key and
//! opens its PUI dialogs from Nasal (`gui.Dialog.new`), which the launcher's
//! `PanelIndex` resolves through the aircraft's Nasal `dialogsMenu` table.
//!
//! Contract:
//! - every directory is read in FG's order (core first, aircraft second) and a
//!   file without `<name>` is not a dialog (the c172p `c172p-menu.xml` is a
//!   menubar include that happens to live in `gui/dialogs`);
//! - `dialog-show` / `dialog-toggle` / `dialog-close` become resolved actions
//!   for the page; nothing is opened silently;
//! - widget rules (`<enable>`, `<visible>`) are evaluated against the same
//!   property tree the page shows.
//!
//! Verified by: `the_catalog_maps_names_to_aircraft_files`,
//! `menu_dialog_show_resolves_to_a_panel`, `dialog_actions_carry_paths`.
//!
//! Unsupported: `<nasal><load>` canvas hooks inside dialog XML (declared by the
//! page as unknown widgets), addon dialog directories.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// One dialog XML registered under its `<name>`.
#[derive(Clone, Debug)]
pub struct DialogFile {
    pub title: String,
    pub path: PathBuf,
}

/// The dialogs FG's `NewGUI` knows about, keyed by `<name>`.
#[derive(Clone, Debug, Default)]
pub struct DialogCatalog {
    by_name: BTreeMap<String, DialogFile>,
    /// All registered files in scan order (core then aircraft).
    pub files: Vec<DialogFile>,
}

impl DialogCatalog {
    /// Scan `$FG_ROOT/gui/dialogs` and `<aircraft-dir>/gui/dialogs`, as
    /// `NewGUI::init` does. Aircraft entries replace core entries of the same
    /// name; files without `<name>` are skipped.
    pub fn scan(fgdata: &Path, aircraft_dir: &Path) -> Self {
        let mut catalog = Self::default();
        for dir in [fgdata.join("gui/dialogs"), aircraft_dir.join("gui/dialogs")] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")))
                .collect();
            files.sort();
            for path in files {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Some(name) = tag_text(&text, "name") else {
                    continue;
                };
                let title = tag_text(&text, "title").unwrap_or_else(|| name.clone());
                let file = DialogFile { title, path };
                catalog.by_name.insert(name, file.clone());
                catalog.files.push(file);
            }
        }
        catalog
    }

    pub fn lookup(&self, name: &str) -> Option<&DialogFile> {
        self.by_name.get(name)
    }

    /// Resolve a menu's `<dialog-name>` (or a path the page already has) into
    /// an absolute file.
    pub fn resolve(&self, fgdata: &Path, aircraft_dir: &Path, key: &str) -> Option<PathBuf> {
        if let Some(file) = self.by_name.get(key) {
            return Some(file.path.clone());
        }
        resolve_dialog_path(fgdata, aircraft_dir, key)
    }

    /// The aircraft's own `gui/dialogs` entries, for the panel strip.
    pub fn aircraft_dialogs(&self, aircraft_dir: &Path) -> Vec<(String, String)> {
        let own = aircraft_dir.join("gui/dialogs");
        let mut out = Vec::new();
        for file in &self.files {
            if file.path.starts_with(&own) {
                out.push((file.title.clone(), file.path.display().to_string()));
            }
        }
        out
    }
}

/// First `<tag>…</tag>` text of an XML document, comments stripped (the
/// launcher has no XML crate of its own; dialog headers are simple).
fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let mut clean = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(i) = rest.find("<!--") {
        clean.push_str(&rest[..i]);
        match rest[i..].find("-->") {
            Some(j) => rest = &rest[i + j + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    clean.push_str(rest);
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let i = clean.find(&open)? + open.len();
    let j = clean[i..].find(&close)?;
    let text = clean[i..i + j].trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Resolve a dialog path or name without a catalogue (a missing `<name>` in a
/// legacy file is still addressable by path: `Aircraft/<folder>/Dialogs/x.xml`,
/// `gui/dialogs/x.xml`, or an absolute path).
pub fn resolve_dialog_path(fgdata: &Path, aircraft_dir: &Path, key: &str) -> Option<PathBuf> {
    let p = Path::new(key);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let normalized = key.replace('\\', "/");
    if let Some(tail) = normalized
        .strip_prefix("Aircraft/")
        .and_then(|rest| rest.split_once('/').map(|(_, tail)| tail))
    {
        let c = aircraft_dir.join(tail);
        if c.is_file() {
            return Some(c);
        }
    }
    for base in [aircraft_dir, fgdata] {
        let c = base.join(normalized.trim_start_matches('/'));
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Which panel a menu entry opens
// ---------------------------------------------------------------------------

/// Which panel a menu entry opens, when the aircraft says so.
///
/// Two FG idioms, both data-driven:
/// - `dialog-show` / `dialog-toggle` + `<dialog-name>`: the `NewGUI` catalog
///   (`gui/dialogs`, most aircraft: MiG-15bis, c172p);
/// - the G91's PUI menu: `property-assign`/Nasal writes a menu key, the Nasal
///   `dialogsMenu["Engine"] = [id, path, …]` table gives the XML.
pub struct PanelIndex {
    by_key: HashMap<String, String>,
    menu_dialog: Option<String>,
    key_property: Option<String>,
    command_property: Option<String>,
}

impl PanelIndex {
    pub fn build(aircraft_dir: &Path) -> Self {
        let mut by_key = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(aircraft_dir.join("Nasal")) {
            for file in entries.flatten().map(|e| e.path()) {
                if let Ok(text) = std::fs::read_to_string(&file) {
                    collect_menu_table(&text, &mut by_key);
                }
            }
        }
        // The **menu dialog** is the one that names the others: the file with the
        // most distinct menu keys (the G91's `G91-F1Menu.xml`).
        let mut menu_dialog: Option<String> = None;
        let mut best = 1usize;
        let mut key_property: Option<String> = None;
        let mut command_property: Option<String> = None;
        if let Ok(entries) = std::fs::read_dir(aircraft_dir.join("Dialogs")) {
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            files.sort();
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let pairs = button_menu_keys(&text);
                let distinct = pairs.iter().map(|(_, k)| k).collect::<HashSet<_>>().len();
                if distinct > best {
                    best = distinct;
                    menu_dialog = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| format!("Aircraft/{}/Dialogs/{n}", folder_name(aircraft_dir)));
                }
                for block in text.split("setprop(").skip(1) {
                    let Some(first) = block.split(',').next() else {
                        continue;
                    };
                    if let Some(start) = first.find('"') {
                        let rest = &first[start + 1..];
                        if let Some(end) = rest.find('"') {
                            let prop = rest[..end].to_string();
                            if prop.contains("command") {
                                command_property = Some(prop);
                            } else if prop.contains("menu") {
                                key_property = Some(prop);
                            }
                        }
                    }
                }
            }
        }
        Self {
            by_key,
            menu_dialog,
            key_property,
            command_property,
        }
    }

    /// The panel an entry opens, if the data says so.
    pub fn panel_for(&self, item: &fg_assets::menu::MenuItem) -> Option<String> {
        for binding in &item.bindings {
            // `dialog-show` / `dialog-toggle`: NewGUI catalog by dialog name.
            if matches!(binding.command.as_str(), "dialog-show" | "dialog-toggle") {
                if let Some(name) = binding.arg("dialog-name") {
                    let name = name.trim();
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
            // property-assign: `<property>…/menuActive</property><value>Engine</value>`
            if let Some(value) = binding.arg("value") {
                if let Some(path) = self.by_key.get(value.trim()) {
                    return Some(path.clone());
                }
            }
            // nasal: setprop("…/menuActive","Engine")
            if let Some(script) = binding.arg("script") {
                for chunk in script.split("setprop(").skip(1) {
                    if let Some(end) = chunk.find(')') {
                        let call = &chunk[..end];
                        let args: Vec<&str> = call.split(',').collect();
                        if args.len() >= 2 {
                            let key = args[1]
                                .trim()
                                .trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace());
                            if let Some(path) = self.by_key.get(key) {
                                return Some(path.clone());
                            }
                            // Writing the *command* property opens the menu dialog.
                            if args[0].contains("command") && key == "1" {
                                if let Some(prop) = &self.key_property {
                                    let _ = prop;
                                }
                                return self.menu_dialog.clone();
                            }
                        }
                    }
                }
            }
            // A property "menu/command" write of 1 opens the menu dialog.
            if let Some(property) = binding.arg("property") {
                if property.contains("command")
                    && binding
                        .arg("value")
                        .map(|v| v.trim() == "1")
                        .unwrap_or(false)
                {
                    return self.menu_dialog.clone();
                }
            }
        }
        let _ = (&self.command_property, &self.key_property);
        None
    }
}

fn folder_name(aircraft_dir: &Path) -> String {
    aircraft_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("aircraft")
        .to_string()
}

/// `dialogsMenu["Engine"] = ["sim/…/dialog", "Aircraft/…/G91-Engine.xml", nil];`
pub fn collect_menu_table(text: &str, out: &mut HashMap<String, String>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while let Some(open) = text[i..].find('[') {
        let start = i + open;
        let rest = &text[start..];
        if let Some(quote) = rest.find('"') {
            let key_start = start + quote + 1;
            if let Some(key_end) = text[key_start..].find('"') {
                let key = &text[key_start..key_start + key_end];
                let after = &text[key_start + key_end..];
                if let Some(eq) = after.find("[").filter(|_| after.contains('=')) {
                    let body = &after[eq..];
                    if let Some(end) = body.find(']') {
                        let body = &body[..end];
                        if let Some(p) = body.find(".xml") {
                            let quote_start = body[..p].rfind('"').map(|q| q + 1).unwrap_or(0);
                            let path = body[quote_start..p + 4].trim().to_string();
                            if !key.is_empty() && path.to_ascii_lowercase().contains("/dialogs/") {
                                out.insert(key.to_string(), path);
                            }
                        }
                    }
                }
            }
        }
        i = start + 1;
        if i >= bytes.len() {
            break;
        }
    }
}

/// `(label, menu key)` of every `<button>` that does `setprop(<prop>,"key")`.
pub fn button_menu_keys(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for block in text.split("<button>").skip(1) {
        let block = block.split("</button>").next().unwrap_or(block);
        let label = ["legend", "label"]
            .iter()
            .find_map(|tag| {
                let open = format!("<{tag}>");
                let close = format!("</{tag}>");
                let i = block.find(&open)?;
                let rest = &block[i + open.len()..];
                rest.find(&close).map(|j| rest[..j].trim().to_string())
            })
            .unwrap_or_default();
        let key = block.find("setprop(").and_then(|i| {
            let rest = &block[i + 8..];
            let second = rest.split(',').nth(1)?;
            let start = second.find('"')? + 1;
            let end = second[start..].find('"')?;
            Some(second[start..start + end].to_string())
        });
        if let Some(key) = key {
            if !key.is_empty() && key != "nil" {
                out.push((label, key));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Menu JSON and dialog actions
// ---------------------------------------------------------------------------

/// The whole bar as JSON, with dynamic predicates evaluated on `tree`.
pub fn menu_json(
    bar: &fg_assets::menu::MenuBar,
    tree: &fg_props::Tree,
    system_menus: usize,
    panels: &PanelIndex,
) -> Value {
    let rule = |cond: &Option<fg_assets::anim::Cond>, literal: bool| -> bool {
        cond.as_ref()
            .map(|c| fg_assets::anim::eval(c, tree))
            .unwrap_or(literal)
    };
    fn items_json(
        items: &[fg_assets::menu::MenuItem],
        rule: &dyn Fn(&Option<fg_assets::anim::Cond>, bool) -> bool,
        panels: &PanelIndex,
    ) -> Value {
        Value::Array(
            items
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "label": item.label,
                        "key": item.key,
                        "enabled": rule(&item.enabled_cond, item.enabled),
                        "checked": item.checked_cond.as_ref().map(|c| rule(&Some(c.clone()), false)),
                        "panel": panels.panel_for(item),
                        "visible": item
                            .visible_cond
                            .as_ref()
                            .is_none_or(|c| rule(&Some(c.clone()), true)),
                        "bindings": item.bindings.iter().map(|b| json!({
                            "command": b.command,
                            "args": b.args,
                        })).collect::<Vec<_>>(),
                        "menu": item.submenu.as_ref().map(|m| json!({
                            "label": m.label,
                            "items": items_json(&m.items, rule, panels),
                        })),
                    })
                })
                .collect(),
        )
    }
    json!({
        "menus": bar.menus.iter().enumerate().map(|(index, m)| json!({
            "name": m.name,
            "label": m.label,
            "enabled": m.enabled,
            "aircraft": index >= system_menus,
            "items": items_json(&m.items, &rule, panels),
        })).collect::<Vec<_>>(),
    })
}

/// Dialog open/toggle/close requested by a binding list.
#[derive(Clone, Debug, Default)]
pub struct DialogActions {
    /// `(id, path_or_name)` to open.
    pub show: Vec<(String, String)>,
    /// `(id, path_or_name)` to toggle.
    pub toggle: Vec<(String, String)>,
    /// Paths/names to close (empty = close the active dialog).
    pub close: Vec<String>,
}

/// Turn `commands::Outcome`s into what the page has to do with dialogs.
/// `current` is the dialog whose widget ran the binding (`dialog-close`
/// without `<dialog-name>` closes it).
pub fn actions_from_outcomes(
    outcomes: &[fg_assets::commands::Outcome],
    catalog: &DialogCatalog,
    current: Option<&str>,
) -> DialogActions {
    let mut out = DialogActions::default();
    for outcome in outcomes {
        match outcome {
            fg_assets::commands::Outcome::Dialog(name) => {
                let path = catalog
                    .lookup(name)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or_else(|| name.clone());
                out.show.push((name.clone(), path));
            }
            fg_assets::commands::Outcome::DialogToggle(name) => {
                let path = catalog
                    .lookup(name)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or_else(|| name.clone());
                out.toggle.push((name.clone(), path));
            }
            fg_assets::commands::Outcome::DialogClose(name) => {
                let target = name
                    .clone()
                    .or_else(|| current.map(str::to_string))
                    .unwrap_or_default();
                // Close by the same absolute path the page opened it with.
                let key = catalog
                    .lookup(&target)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or(target);
                out.close.push(key);
            }
            _ => {}
        }
    }
    out
}

/// Widgets of a dialog as JSON, with `<enable>` / `<visible>` evaluated on the
/// current tree.
pub fn widgets_json(widgets: &[fg_assets::dialog::Widget], tree: &fg_props::Tree) -> Value {
    Value::Array(
        widgets
            .iter()
            .map(|w| {
                let eval = |c: &Option<fg_assets::anim::Cond>| {
                    c.as_ref()
                        .map(|c| fg_assets::anim::eval(c, tree))
                        .unwrap_or(true)
                };
                json!({
                    "id": w.id,
                    "kind": w.kind,
                    "label": w.label,
                    "property": w.property,
                    "value": w.value,
                    "live": w.live,
                    "format": w.format,
                    "min": w.min,
                    "max": w.max,
                    "step": w.step,
                    "key": w.key,
                    "row": w.row,
                    "col": w.col,
                    "layout": w.layout,
                    "pref_width": w.pref_width,
                    "halign": w.halign,
                    "options": w.options,
                    "enabled": eval(&w.enable_cond),
                    "visible": eval(&w.visible_cond),
                    "bindings": w.bindings.iter().map(|b| json!({
                        "command": b.command,
                        "args": b.args,
                    })).collect::<Vec<_>>(),
                    "widgets": widgets_json(&w.children, tree),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fg-dialogs-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_catalog_maps_names_to_aircraft_files() {
        let dir = temp_dir("catalog");
        let core = dir.join("fgdata/gui/dialogs");
        let own = dir.join("ac/gui/dialogs");
        std::fs::create_dir_all(&core).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            core.join("aircraft.xml"),
            "<PropertyList><name>aircraft</name><title>Core</title></PropertyList>",
        )
        .unwrap();
        std::fs::write(
            own.join("immat.xml"),
            "<PropertyList><name>registration-dialog</name></PropertyList>",
        )
        .unwrap();
        // A menubar include in the same directory has no <name>: not a dialog.
        std::fs::write(own.join("c172p-menu.xml"), "<PropertyList/>").unwrap();
        let cat = DialogCatalog::scan(&dir.join("fgdata"), &dir.join("ac"));
        assert!(cat.lookup("registration-dialog").is_some());
        assert!(cat.lookup("aircraft").is_some());
        assert!(cat.lookup("c172p-menu").is_none());
        let resolved = cat
            .resolve(&dir.join("fgdata"), &dir.join("ac"), "registration-dialog")
            .unwrap();
        assert!(resolved.ends_with("immat.xml"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dialog_actions_carry_paths() {
        let dir = temp_dir("actions");
        let own = dir.join("ac/gui/dialogs");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            own.join("opts.xml"),
            "<PropertyList><name>opts</name></PropertyList>",
        )
        .unwrap();
        let cat = DialogCatalog::scan(&dir.join("fgdata"), &dir.join("ac"));
        let outcomes = vec![
            fg_assets::commands::Outcome::Dialog("opts".into()),
            fg_assets::commands::Outcome::DialogClose(None),
        ];
        let actions = actions_from_outcomes(&outcomes, &cat, Some("opts"));
        assert_eq!(actions.show.len(), 1);
        assert!(actions.show[0].1.ends_with("opts.xml"));
        assert_eq!(actions.close.len(), 1);
        assert!(actions.close[0].ends_with("opts.xml"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
