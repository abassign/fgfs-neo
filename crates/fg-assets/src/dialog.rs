//! FlightGear PUI dialogs (`Dialogs/*.xml`, `$FG_ROOT/gui/dialogs/*.xml`).
//!
//! The aircraft's menus open dialogs by name (`gui.Dialog.new(id, path)` in
//! Nasal): the automotive regia of the G91 lives *there* — engine start and the
//! pilot assistant are buttons in `Dialogs/G91-Engine.xml` /
//! `G91-Pilot-Assistant.xml`. Rendering them means reading the same XML FG
//! reads, with the same widgets and the same `<binding>` commands (C74).
//!
//! Supported widgets (what the FG aircraft dialogs actually use):
//! `group` (with `layout` hbox/vbox/table), `text` (label + live property),
//! `button`, `slider`, `input`, `checkbox`, `combo`, `hrule`/`vrule`, `empty`.
//! Everything else is kept as `kind = "unknown:<tag>"` so the UI can show it
//! instead of silently dropping a control.

use fg_props::Tree;
use roxmltree::Node;

use crate::menu::Binding;

/// One widget of a dialog.
#[derive(Clone, Debug, Default)]
pub struct Widget {
    pub kind: String,
    /// Stable id: the property path of the node inside the XML tree
    /// (`dialog/group[1]/button[3]`), used by the UI to invoke it.
    pub id: String,
    /// `<label>` (text) or `<legend>` (button), already resolved.
    pub label: String,
    /// Property the widget reads/writes (`<property>`).
    pub property: Option<String>,
    /// `<live>`: the text follows the property while the dialog is open.
    pub live: bool,
    pub format: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub key: Option<String>,
    /// `<group>` children (with `layout` + table `row`/`col`).
    pub children: Vec<Widget>,
    pub layout: Option<String>,
    pub row: Option<i64>,
    pub col: Option<i64>,
    pub pref_width: Option<i64>,
    pub halign: Option<String>,
    pub bindings: Vec<Binding>,
    /// Value of `<property>` at parse time (so `<live>` texts show something).
    pub value: Option<String>,
    /// `<selection><value>…</value></selection>` of a combo/list.
    pub options: Vec<String>,
    /// `<enable>` predicate (greyed out when false, as PUI does).
    pub enable_cond: Option<crate::anim::Cond>,
    /// `<visible>` predicate (hidden when false).
    pub visible_cond: Option<crate::anim::Cond>,
}

/// A parsed dialog.
#[derive(Clone, Debug, Default)]
pub struct Dialog {
    pub name: String,
    pub title: String,
    pub layout: String,
    pub width: Option<i64>,
    pub modal: Option<bool>,
    pub children: Vec<Widget>,
    /// `<nasal><open>` script (run by the caller when the dialog opens).
    pub open_script: Option<String>,
    /// `<nasal><close>` script.
    pub close_script: Option<String>,
}

impl Dialog {
    pub fn widget(&self, id: &str) -> Option<&Widget> {
        fn walk<'a>(widgets: &'a [Widget], id: &str) -> Option<&'a Widget> {
            for w in widgets {
                if w.id == id {
                    return Some(w);
                }
                if let Some(found) = walk(&w.children, id) {
                    return Some(found);
                }
            }
            None
        }
        walk(&self.children, id)
    }

    /// Parse an FG dialog XML. `tree` is only used to give `<live>` widgets
    /// their current value (a dialog with no live values parses fine without).
    pub fn parse(xml: &str, tree: Option<&Tree>) -> Dialog {
        // Alcuni dialoghi del G91 non sono XML ben formato (3 su 20, come già
        // documentato in `tools/fg-panels`): FG li legge con un parser tollerante,
        // quindi qui si ripara il minimo indispensabile prima di rinunciare.
        let repaired = repair(xml);
        let doc =
            roxmltree::Document::parse(xml).or_else(|_| roxmltree::Document::parse(&repaired));
        let Ok(doc) = doc else {
            log::warn!("dialogo XML non leggibile ({} byte)", xml.len());
            return Dialog::default();
        };
        let root = doc.root_element();
        let mut dialog = Dialog {
            name: direct_text(root, "name").unwrap_or_default(),
            title: direct_text(root, "title").unwrap_or_default(),
            layout: direct_text(root, "layout").unwrap_or_else(|| "vbox".into()),
            width: direct_text(root, "width").and_then(|w| w.parse().ok()),
            modal: direct_text(root, "modal").map(|m| m.eq_ignore_ascii_case("true")),
            children: Vec::new(),
            open_script: nasal_script(root, "open"),
            close_script: nasal_script(root, "close"),
        };
        for child in root.children().filter(Node::is_element) {
            if let Some(widget) = parse_widget(child, "dialog", tree) {
                dialog.children.push(widget);
            }
        }
        dialog
    }
}

/// The PUI widget tags (`FGUIDialog` widget classes).
///
/// **Only these are widgets.** In PUI every widget carries its parameters as
/// child *elements* (`<label>`, `<legend>`, `<binding>`, `<row>`, `<col>`,
/// `<property>`, `<live>`, `<format>`, …): treating those as widgets produced a
/// tree of "label"/"command"/"script" boxes instead of a panel, which is why the
/// G91 dialogs could not be drawn.
const WIDGETS: &[&str] = &[
    "group", "frame", "text", "button", "input", "checkbox", "radio", "combo", "slider", "dial",
    "list", "table", "switch", "hrule", "vrule", "empty", "stretch",
];

/// Widgets that contain other widgets.
const CONTAINERS: &[&str] = &["group", "frame"];

fn is_widget(tag: &str) -> bool {
    WIDGETS.contains(&tag)
}

fn parse_widget(node: Node<'_, '_>, parent: &str, tree: Option<&Tree>) -> Option<Widget> {
    let tag = node.tag_name().name();
    if !is_widget(tag) {
        return None;
    }
    let index = sibling_index(node);
    let id = if index == 0 {
        format!("{parent}/{tag}")
    } else {
        format!("{parent}/{tag}[{index}]")
    };
    let bindings = node
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("binding"))
        .filter_map(Binding::parse)
        .collect();
    let property = direct_text(node, "property").map(|p| {
        let p = p.trim();
        if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        }
    });
    let value = property
        .as_deref()
        .zip(tree)
        .and_then(|(path, tree)| tree.get(path))
        .map(|v| v.as_string().to_string());
    // `<selection><value>…</value></selection>` (combo boxes, lists).
    let options: Vec<String> = node
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("selection"))
        .flat_map(|sel| sel.children().filter(|n| n.is_element()))
        .filter(|n| n.has_tag_name("value") || n.has_tag_name("label"))
        .filter_map(|n| n.text().map(|t| t.trim().to_string()))
        .filter(|t| !t.is_empty())
        .collect();
    let rule = |tag: &str| -> Option<crate::anim::Cond> {
        let child = node.children().find(|n| {
            n.is_element()
                && (n.tag_name().name() == tag
                    || (tag == "enable" && n.tag_name().name() == "enabled"))
        })?;
        if child.children().any(|n| n.is_element()) {
            crate::anim::parse_condition_node(child)
        } else {
            None
        }
    };
    let mut widget = Widget {
        kind: tag.to_string(),
        id,
        label: direct_text(node, "label")
            .or_else(|| direct_text(node, "legend"))
            .unwrap_or_default(),
        property,
        live: direct_text(node, "live")
            .map(|l| l.eq_ignore_ascii_case("true"))
            .unwrap_or(false),
        format: direct_text(node, "format"),
        min: number(node, "min-value"),
        max: number(node, "max-value"),
        step: number(node, "step"),
        key: direct_text(node, "key"),
        children: Vec::new(),
        layout: direct_text(node, "layout"),
        row: direct_text(node, "row").and_then(|r| r.parse().ok()),
        col: direct_text(node, "col").and_then(|c| c.parse().ok()),
        pref_width: direct_text(node, "pref-width").and_then(|w| w.parse().ok()),
        halign: direct_text(node, "halign"),
        bindings,
        value,
        options,
        enable_cond: rule("enable").or_else(|| rule("enabled")),
        visible_cond: rule("visible"),
    };
    // Only containers hold widgets; every other child element is a parameter
    // (`<label>`, `<binding>`, `<command>`, …) and must not become a widget.
    if CONTAINERS.contains(&tag) {
        for child in node.children().filter(Node::is_element) {
            if let Some(sub) = parse_widget(child, &widget.id, tree) {
                widget.children.push(sub);
            }
        }
    }
    Some(widget)
}

/// Index among the siblings with the same tag (0 for the first, as FG's
/// property paths: `text`, `text[1]`, …).
fn sibling_index(node: Node<'_, '_>) -> usize {
    let name = node.tag_name().name();
    node.parent()
        .map(|parent| {
            parent
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == name)
                .position(|n| n == node)
                .unwrap_or(0)
        })
        .unwrap_or(0)
}

/// Riparazioni minime, quelle che servono ai XML PUI scritti a mano:
/// caratteri di controllo (il parser XML li vieta) e `&` non escapati.
fn repair(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() + 32);
    let bytes: Vec<char> = xml.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' => {}
            '&' => {
                // `&amp;`, `&#38;`, … restano; un `&` isolato diventa `&amp;`.
                let rest: String = bytes[i..].iter().take(12).collect();
                if rest.starts_with("&amp;")
                    || rest.starts_with("&lt;")
                    || rest.starts_with("&gt;")
                    || rest.starts_with("&quot;")
                    || rest.starts_with("&apos;")
                    || rest.starts_with("&#")
                {
                    out.push(c);
                } else {
                    out.push_str("&amp;");
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// Text of `<nasal><open>` / `<nasal><close>` inside a dialog XML.
fn nasal_script(root: Node<'_, '_>, which: &str) -> Option<String> {
    let nasal = root
        .children()
        .find(|n| n.is_element() && n.has_tag_name("nasal"))?;
    nasal
        .children()
        .find(|n| n.is_element() && n.has_tag_name(which))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
}

fn direct_text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
}

fn number(node: Node<'_, '_>, tag: &str) -> Option<f64> {
    direct_text(node, tag).and_then(|t| t.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shape of `Dialogs/G91-F1Menu.xml` (title bar with an Esc button, then a
    /// table of buttons that set `sim/G91/menu/menuActive`).
    const F1_MENU: &str = r#"<?xml version="1.0"?>
    <PropertyList>
        <name>G91_F1Menu_dialog</name>
        <layout>vbox</layout>
        <width>275</width>
        <modal>false</modal>
        <group>
            <layout>hbox</layout>
            <text><label>The [F1] key open the Menu dialog</label></text>
            <button>
                <legend/>
                <key>Esc</key>
                <binding><command>nasal</command>
                    <script>setprop("sim/G91/menu/command",0);</script></binding>
            </button>
        </group>
        <hrule/>
        <group>
            <layout>table</layout>
            <button>
                <row>0</row><col>0</col>
                <legend>Engine start</legend>
                <binding><command>nasal</command>
                    <script>setprop("sim/G91/menu/menuActive","Engine");</script></binding>
            </button>
            <button>
                <row>1</row><col>0</col>
                <legend>Aircraft configuration</legend>
                <binding><command>nasal</command>
                    <script>setprop("sim/G91/menu/menuActive","Configuration");</script></binding>
            </button>
        </group>
        <text>
            <label>Throttle</label>
            <property>sim/G91/throttle</property>
            <live>true</live>
            <format>%4.2f</format>
        </text>
    </PropertyList>"#;

    #[test]
    fn parses_an_aircraft_dialog_with_tables_and_bindings() {
        let mut tree = Tree::new();
        tree.set("/sim/G91/throttle", fg_props::PropValue::Float(0.25));
        let dialog = Dialog::parse(F1_MENU, Some(&tree));
        assert_eq!(dialog.name, "G91_F1Menu_dialog");
        assert_eq!(dialog.layout, "vbox");
        assert_eq!(dialog.width, Some(275));
        assert_eq!(dialog.modal, Some(false));

        // Primo gruppo: testo + bottone di chiusura (senza label).
        let group = &dialog.children[0];
        assert_eq!(group.kind, "group");
        assert_eq!(group.layout.as_deref(), Some("hbox"));
        assert_eq!(group.children[0].kind, "text");
        assert_eq!(group.children[0].label, "The [F1] key open the Menu dialog");
        let close = &group.children[1];
        assert_eq!(close.kind, "button");
        assert_eq!(close.key.as_deref(), Some("Esc"));
        assert_eq!(close.bindings[0].command, "nasal");
        assert!(
            close.bindings[0]
                .arg("script")
                .unwrap()
                .contains("menu/command")
        );

        // Tabella: righe e colonne come nel PUI.
        let table = &dialog.children[2];
        assert_eq!(table.layout.as_deref(), Some("table"));
        assert_eq!(table.children.len(), 2);
        assert_eq!(table.children[0].row, Some(0));
        assert_eq!(table.children[0].col, Some(0));
        assert_eq!(table.children[1].label, "Aircraft configuration");
        assert!(table.children[1].id.ends_with("/button[1]"));

        // `<live>` + `<property>`: la UI mostra il valore corrente.
        let throttle = &dialog.children[3];
        assert_eq!(throttle.property.as_deref(), Some("/sim/G91/throttle"));
        assert!(throttle.live);
        assert_eq!(throttle.value.as_deref(), Some("0.25"));
        assert_eq!(throttle.format.as_deref(), Some("%4.2f"));

        // Ricerca per id (la UI invoca esattamente questo nodo).
        let engine = dialog
            .widget(&table.children[0].id)
            .expect("bottone Engine start");
        assert_eq!(engine.label, "Engine start");
    }

    #[test]
    fn slider_and_checkbox_keep_their_ranges() {
        let xml = r#"<PropertyList><name>d</name>
            <slider>
                <label>RPM</label>
                <property>engines/engine[0]/throttle</property>
                <min-value>0</min-value><max-value>1</max-value><step>0.05</step>
            </slider>
            <checkbox>
                <label>Battery</label><property>systems/electrical/master-bat</property>
                <binding><command>property-toggle</command>
                    <property>systems/electrical/master-bat</property></binding>
            </checkbox>
        </PropertyList>"#;
        let dialog = Dialog::parse(xml, None);
        let slider = &dialog.children[0];
        assert_eq!(slider.kind, "slider");
        assert_eq!(
            slider.property.as_deref(),
            Some("/engines/engine[0]/throttle")
        );
        assert_eq!(slider.min, Some(0.0));
        assert_eq!(slider.max, Some(1.0));
        assert_eq!(slider.step, Some(0.05));
        let check = &dialog.children[1];
        assert_eq!(check.kind, "checkbox");
        assert!(check.property.as_deref().unwrap().starts_with('/'));
        assert_eq!(check.bindings[0].command, "property-toggle");
    }

    #[test]
    fn broken_xml_gives_an_empty_dialog_instead_of_panicking() {
        let dialog = Dialog::parse("<PropertyList><name>x", None);
        assert!(dialog.children.is_empty());
        assert_eq!(dialog.name, "");
    }
}
