//! FlightGear's menu bar, as **data**: the system menu plus the aircraft's own.
//!
//! FlightGear builds the bar from two sources, and the renderer must read the
//! same two (no per-aircraft code, C74):
//!
//! | sorgente | file | contenuto |
//! |---|---|---|
//! | menu di sistema | `$FG_ROOT/gui/menubar.xml` | `<menu><name>file</name><item>…` con `<binding>` (fgcommand) |
//! | etichette | `$FG_ROOT/Translations/<lang>/menu.xml` | `chiave → testo` (il menubar sistema usa chiavi, non testi) |
//! | menu dell'aereo | `/sim/menubar[n]/default/menu` (dal `-set.xml`) | `<label>` e `<item><label>…<binding>` |
//!
//! Il menubar dell'aereo si **accoda** a quello di sistema, come in FG
//! (`FGNasalMenuBar::configure`). Nel nostro progetto la barra vive nel
//! launcher: stessa struttura, stessi dati, stessi comandi.

use fg_props::Tree;
use roxmltree::Node;

/// One `<binding>`: the command name plus its arguments (`<property>`,
/// `<value>`, `<script>`, `<dialog-name>`, …) in document order.
#[derive(Clone, Debug, Default)]
pub struct Binding {
    pub command: String,
    pub args: Vec<(String, String)>,
    /// Every `<value>` occurrence, in document order: `property-cycle` needs the
    /// whole list, while `args` keeps only the last one.
    pub values_list: Vec<String>,
    /// `<condition>` inside the binding (PUI dialogs): the binding runs only
    /// when the predicate holds (`c172p` oil-level bindings, C244).
    pub condition: Option<crate::anim::Cond>,
}

impl Binding {
    pub fn arg(&self, name: &str) -> Option<&str> {
        self.args
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Every `<value>` of the binding, in document order (for `property-cycle`).
    pub fn values(&self) -> &[String] {
        &self.values_list
    }

    /// Parse `<binding>…</binding>`.
    pub fn parse(node: Node<'_, '_>) -> Option<Self> {
        let command = node
            .children()
            .find(|n| n.is_element() && n.has_tag_name("command"))
            .and_then(|n| n.text())?
            .trim()
            .to_string();
        let mut values_list = Vec::new();
        let condition = node
            .children()
            .find(|n| n.is_element() && n.has_tag_name("condition"))
            .and_then(crate::anim::parse_condition_node);
        let args = node
            .children()
            .filter(|n| {
                n.is_element() && !n.has_tag_name("command") && !n.has_tag_name("condition")
            })
            .filter_map(|n| {
                let name = n.tag_name().name().to_string();
                let value = n.text().unwrap_or_default().trim().to_string();
                if name == "value" && !value.is_empty() {
                    values_list.push(value.clone());
                }
                (!value.is_empty()).then_some((name, value))
            })
            .collect();
        Some(Self {
            command,
            args,
            values_list,
            condition,
        })
    }
}

/// One menu (a top-level entry of the bar, or a submenu).
#[derive(Clone, Debug, Default)]
pub struct Menu {
    /// Key in the translation table (system menu) or the label itself.
    pub name: String,
    pub label: String,
    /// `false` when `<enabled>` is false: FG greys the entry out.
    pub enabled: bool,
    pub items: Vec<MenuItem>,
}

/// One selectable entry.
#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    /// Stable id: the property path of the node (`…/menu[100]/item[0]`), so the
    /// UI can ask the backend to invoke exactly this entry.
    pub id: String,
    pub label: String,
    /// Keyboard shortcut (`<key>`), informational for now.
    pub key: Option<String>,
    /// Literal `<enabled>true|false</enabled>`.
    pub enabled: bool,
    /// Dynamic rules: FG's menus are *data with predicates*, evaluated while the
    /// menu is open (`<enabled>`, `<checked>`, `<visible>` may contain a
    /// `<property>`/`<equals>`/… block, exactly like an animation condition).
    pub enabled_cond: Option<crate::anim::Cond>,
    pub checked_cond: Option<crate::anim::Cond>,
    pub visible_cond: Option<crate::anim::Cond>,
    pub bindings: Vec<Binding>,
    /// A nested `<menu>` (submenu) instead of a binding.
    pub submenu: Option<Menu>,
}

/// The whole bar, in display order.
#[derive(Clone, Debug, Default)]
pub struct MenuBar {
    pub menus: Vec<Menu>,
}

impl MenuBar {
    pub fn is_empty(&self) -> bool {
        self.menus.is_empty()
    }

    pub fn item(&self, id: &str) -> Option<&MenuItem> {
        fn walk<'a>(items: &'a [MenuItem], id: &str) -> Option<&'a MenuItem> {
            for item in items {
                if item.id == id {
                    return Some(item);
                }
                if let Some(sub) = &item.submenu {
                    if let Some(found) = walk(&sub.items, id) {
                        return Some(found);
                    }
                }
            }
            None
        }
        self.menus.iter().find_map(|menu| walk(&menu.items, id))
    }

    /// Append another bar (the aircraft's own menu goes after the system one).
    pub fn extend(&mut self, other: MenuBar) {
        for menu in other.menus {
            // A menu with the same name is extended, not duplicated (FG does the
            // same when the aircraft reuses a system menu name).
            match self.menus.iter_mut().find(|m| m.name == menu.name) {
                Some(existing) => {
                    existing.items.extend(menu.items);
                }
                None => self.menus.push(menu),
            }
        }
    }

    /// The system bar: `$FG_ROOT/gui/menubar.xml` plus its translation file.
    pub fn from_system_xml(xml: &str, translations: Option<&str>) -> MenuBar {
        let translations = translations.map(Translations::parse).unwrap_or_default();
        let Ok(doc) = roxmltree::Document::parse(xml) else {
            return MenuBar::default();
        };
        let mut menus = Vec::new();
        for menu in doc
            .root_element()
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("menu"))
        {
            let Some(name) = direct_text(menu, "name") else {
                continue;
            };
            let label = direct_text(menu, "label").unwrap_or_else(|| translations.get(&name));
            let mut out = Menu {
                name: name.clone(),
                label,
                enabled: !starts_disabled(menu),
                items: Vec::new(),
            };
            for (index, item) in menu
                .children()
                .filter(|n| n.is_element() && n.has_tag_name("item"))
                .enumerate()
            {
                let item_name = direct_text(item, "name").unwrap_or_else(|| index.to_string());
                out.items.push(parse_item(
                    item,
                    &format!("gui/menubar/{name}/item[{index}]"),
                    Some(&item_name),
                    Some(&translations),
                ));
            }
            menus.push(out);
        }
        MenuBar { menus }
    }

    /// The aircraft bar: `/sim/menubar[n]/default/menu[…]` of its property tree.
    pub fn from_aircraft_tree(tree: &Tree) -> MenuBar {
        let mut menus = Vec::new();
        // `/sim/menubar[0]`: indexed children, no element at index 0, so a
        // lookup of `/sim/menubar` would miss it (same trap as the liveries).
        let Some(sim) = tree.get_node("/sim") else {
            return MenuBar::default();
        };
        for menubar in tree.children(sim, Some("menubar")) {
            let Some(default) = tree.get_node(&format!("{}/default", tree.path_of(menubar))) else {
                continue;
            };
            for menu in tree.children(default, Some("menu")) {
                let path = tree.path_of(menu);
                let mut out = Menu {
                    name: tree
                        .get_text(&format!("{path}/name"))
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| path.clone()),
                    label: tree
                        .get_text(&format!("{path}/label"))
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "Aircraft".to_string()),
                    enabled: tree.get_bool(&format!("{path}/enabled"), true),
                    items: Vec::new(),
                };
                for item in tree.children(menu, Some("item")) {
                    let item_path = tree.path_of(item);
                    let mut bindings = Vec::new();
                    for binding in tree.children(item, Some("binding")) {
                        bindings.push(property_binding(tree, &tree.path_of(binding)));
                    }
                    bindings.retain(|b| b.is_some());
                    let submenu = tree
                        .get_node(&format!("{item_path}/menu"))
                        .map(|sub| property_menu(tree, sub));
                    out.items.push(MenuItem {
                        label: tree
                            .get_text(&format!("{item_path}/label"))
                            .or_else(|| tree.get_text(&format!("{item_path}/name")))
                            .map(|t| t.to_string())
                            .unwrap_or_default(),
                        key: tree
                            .get_text(&format!("{item_path}/key"))
                            .map(|t| t.to_string()),
                        enabled: tree.get_bool(&format!("{item_path}/enabled"), true),
                        // The aircraft menubar arrives already flattened from the
                        // property tree, where a predicate is not a value: only
                        // the literal form survives here.
                        enabled_cond: None,
                        checked_cond: None,
                        visible_cond: None,
                        id: item_path,
                        bindings: bindings.into_iter().flatten().collect(),
                        submenu: submenu.map(|(name, label, enabled, items)| {
                            let _ = label;
                            Menu {
                                name,
                                label: String::new(),
                                enabled,
                                items,
                            }
                        }),
                    });
                }
                menus.push(out);
            }
        }
        MenuBar { menus }
    }
}

/// A `<binding>` living in the property tree (`<command>`, `<property>`, …).
fn property_binding(tree: &Tree, path: &str) -> Option<Binding> {
    let command = tree
        .get_text(&format!("{path}/command"))?
        .trim()
        .to_string();
    let mut args = Vec::new();
    for child in tree.children(tree.get_node(path)?, None) {
        let name = tree.path_of(child);
        let name = name.rsplit('/').next().unwrap_or_default().to_string();
        if name == "command" {
            continue;
        }
        if let Some(text) = tree.get_text(&tree.path_of(child)) {
            let text = text.trim();
            if !text.is_empty() {
                args.push((name, text.to_string()));
            }
        }
    }
    Some(Binding {
        command,
        args,
        values_list: Vec::new(),
        condition: None,
    })
}

/// A `<menu>` inside the property tree, as `(name, label, enabled, items)`.
#[allow(clippy::type_complexity)]
fn property_menu(tree: &Tree, menu: fg_props::NodeId) -> (String, String, bool, Vec<MenuItem>) {
    let path = tree.path_of(menu);
    let name = tree
        .get_text(&format!("{path}/name"))
        .map(|t| t.to_string())
        .unwrap_or_else(|| path.clone());
    let label = tree
        .get_text(&format!("{path}/label"))
        .map(|t| t.to_string())
        .unwrap_or_else(|| name.clone());
    let enabled = tree.get_bool(&format!("{path}/enabled"), true);
    let items = Vec::new();
    (name, label, enabled, items)
}

fn parse_item(
    node: Node<'_, '_>,
    id: &str,
    fallback_name: Option<&str>,
    translations: Option<&Translations>,
) -> MenuItem {
    let name = direct_text(node, "name").or_else(|| fallback_name.map(str::to_string));
    let label = direct_text(node, "label").unwrap_or_else(|| match (&name, translations) {
        (Some(name), Some(translations)) => translations.get(name),
        (Some(name), None) => name.clone(),
        (None, _) => String::new(),
    });
    let bindings = node
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("binding"))
        .filter_map(Binding::parse)
        .collect();
    let submenu = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("menu"))
        .map(|menu| {
            let mut out = Menu {
                name: format!("{id}/menu"),
                label: label.clone(),
                enabled: true,
                items: Vec::new(),
            };
            for (index, item) in menu
                .children()
                .filter(|n| n.is_element() && n.has_tag_name("item"))
                .enumerate()
            {
                out.items.push(parse_item(
                    item,
                    &format!("{id}/menu/item[{index}]"),
                    None,
                    translations,
                ));
            }
            out
        });
    // `<enabled>`, `<checked>`, `<visible>`: either a literal or a predicate.
    let rule = |tag: &str| -> Option<Option<crate::anim::Cond>> {
        let child = node
            .children()
            .find(|n| n.is_element() && n.has_tag_name(tag))?;
        // A predicate has element children (`<property>`, `<equals>`, …);
        // a literal is plain text.
        if child.children().any(|n| n.is_element()) {
            Some(crate::anim::parse_condition_node(child))
        } else {
            Some(None)
        }
    };
    let literal = |tag: &str| -> Option<bool> {
        node.children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
            .filter(|n| !n.children().any(|c| c.is_element()))
            .and_then(|n| n.text())
            .map(|t| t.trim().eq_ignore_ascii_case("true"))
    };
    MenuItem {
        id: id.to_string(),
        label,
        key: direct_text(node, "key"),
        enabled: literal("enabled").unwrap_or(true),
        enabled_cond: rule("enabled").flatten(),
        checked_cond: rule("checked").flatten(),
        visible_cond: rule("visible").flatten(),
        bindings,
        submenu,
    }
}

fn direct_text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
}

fn starts_disabled(node: Node<'_, '_>) -> bool {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name("enabled"))
        .and_then(|n| n.text())
        .map(|t| t.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

/// `Translations/<lang>/menu.xml`: flat `key → text` table.
#[derive(Clone, Debug, Default)]
pub struct Translations {
    entries: std::collections::HashMap<String, String>,
}

impl Translations {
    pub fn parse(xml: &str) -> Self {
        let mut entries = std::collections::HashMap::new();
        if let Ok(doc) = roxmltree::Document::parse(xml) {
            for node in doc.root_element().children().filter(Node::is_element) {
                if let Some(text) = node.text().map(str::trim).filter(|t| !t.is_empty()) {
                    entries.insert(node.tag_name().name().to_string(), text.to_string());
                }
            }
        }
        Self { entries }
    }

    /// Translated text, or the key itself when there is no translation (FG
    /// shows the key in that case too).
    pub fn get(&self, key: &str) -> String {
        self.entries
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_checked_and_visible_are_predicates() {
        // FG menus are data with predicates: the same language as the animation
        // conditions. The UI shows the result (greyed / ticked / hidden) and must
        // re-evaluate it while the menu is open.
        let xml = r#"<PropertyList>
          <menu><name>test</name><label>Test</label>
            <item><name>a</name><label>Always</label>
              <binding><command>reset</command></binding></item>
            <item><name>b</name><label>Only when armed</label>
              <enabled><property>/sim/armed</property></enabled>
              <checked><equals><property>/sim/armed</property><value type="bool">true</value></equals></checked>
              <binding><command>reset</command></binding></item>
            <item><name>c</name><label>Hidden</label>
              <visible><property>/sim/advanced</property></visible>
              <binding><command>reset</command></binding></item>
          </menu>
        </PropertyList>"#;
        let bar = MenuBar::from_system_xml(xml, None);
        let items = &bar.menus[0].items;
        assert_eq!(items.len(), 3);
        assert!(items[1].enabled_cond.is_some(), "enabled is a predicate");
        assert!(items[1].checked_cond.is_some(), "checked is a predicate");
        assert!(items[2].visible_cond.is_some(), "visible is a predicate");
        assert!(items[0].enabled_cond.is_none());
        // Evaluation is the animations' evaluator.
        let mut tree = Tree::new();
        tree.set("/sim/armed", fg_props::PropValue::Bool(true));
        let armed = items[1].enabled_cond.as_ref().expect("cond");
        assert!(crate::anim::eval(armed, &tree));
        let checked = items[1].checked_cond.as_ref().expect("cond");
        assert!(crate::anim::eval(checked, &tree));
        let hidden = items[2].visible_cond.as_ref().expect("cond");
        assert!(!crate::anim::eval(hidden, &tree));
        tree.set("/sim/armed", fg_props::PropValue::Bool(false));
        assert!(!crate::anim::eval(armed, &tree));
    }

    #[test]
    fn parses_the_system_bar_with_translations() {
        let menubar = r#"<PropertyList>
            <menu>
                <name>file</name>
                <item><name>reset</name><key>Shift-Esc</key>
                    <binding><command>reset</command></binding></item>
                <item><name>snap-shot</name>
                    <binding><command>nasal</command><script>fgcommand("screen-capture");</script></binding></item>
            </menu>
            <menu><name>view</name><item><name>view-clone</name>
                <binding><command>view-clone</command></binding></item></menu>
        </PropertyList>"#;
        let translations = r#"<PropertyList><file>File</file><reset>Reset</reset>
            <snap-shot>Screenshot</snap-shot><view>View</view>
            <view-clone>Add Clone View</view-clone></PropertyList>"#;
        let bar = MenuBar::from_system_xml(menubar, Some(translations));
        assert_eq!(bar.menus.len(), 2);
        assert_eq!(bar.menus[0].label, "File");
        assert_eq!(bar.menus[0].items[0].label, "Reset");
        assert_eq!(bar.menus[0].items[0].key.as_deref(), Some("Shift-Esc"));
        assert_eq!(bar.menus[0].items[0].bindings[0].command, "reset");
        assert_eq!(bar.menus[0].items[1].label, "Screenshot");
        assert_eq!(
            bar.menus[0].items[1].bindings[0].arg("script"),
            Some(r#"fgcommand("screen-capture");"#)
        );
        // Un nome non tradotto resta la chiave, come in FG.
        let bar = MenuBar::from_system_xml(menubar, None);
        assert_eq!(bar.menus[0].items[1].label, "snap-shot");
    }

    /// The G91 layout: `<menubar n="0"><default n="0"><menu n="100">…`, with
    /// `<label>` and bindings that set a property the aircraft's Nasal watches.
    fn g91_style_tree() -> Tree {
        let xml = r#"<?xml version="1.0"?>
        <PropertyList><sim><menubar n="0"><default n="0">
            <menu n="100">
                <label>Fiat G91</label>
                <enabled type="bool">true</enabled>
                <item>
                    <label>[F1] activate menu</label>
                    <binding>
                        <command>property-assign</command>
                        <property>sim/G91/menu/command</property>
                        <value>1</value>
                    </binding>
                </item>
                <item>
                    <label>Help</label>
                    <binding>
                        <command>nasal</command>
                        <script>setprop("sim/G91/menu/menuActive","Help");</script>
                    </binding>
                </item>
            </menu>
        </default></menubar></sim></PropertyList>"#;
        let mut tree = Tree::new();
        tree.load_xml(xml, "/").expect("xml");
        tree
    }

    #[test]
    fn parses_the_aircraft_bar_from_the_property_tree() {
        let tree = g91_style_tree();
        let bar = MenuBar::from_aircraft_tree(&tree);
        assert_eq!(bar.menus.len(), 1);
        let menu = &bar.menus[0];
        assert_eq!(menu.label, "Fiat G91");
        assert!(menu.enabled);
        assert_eq!(menu.items.len(), 2);
        assert_eq!(menu.items[0].label, "[F1] activate menu");
        assert_eq!(menu.items[0].bindings[0].command, "property-assign");
        assert_eq!(
            menu.items[0].bindings[0].arg("property"),
            Some("sim/G91/menu/command")
        );
        // The id is the property path: the UI invokes exactly this node
        // (primo `<item>` senza indice, come in FG).
        assert_eq!(
            menu.items[0].id,
            "/sim/menubar[0]/default[0]/menu[100]/item"
        );
        assert!(
            menu.items[1].id.ends_with("/item[1]"),
            "id: {}",
            menu.items[1].id
        );
        assert!(bar.item(&menu.items[1].id).is_some());
        assert!(bar.item("nope").is_none());
    }

    #[test]
    fn aircraft_menu_appends_after_the_system_one() {
        let system = r#"<PropertyList><menu><name>file</name>
            <item><name>reset</name><binding><command>reset</command></binding></item>
        </menu></PropertyList>"#;
        let mut bar = MenuBar::from_system_xml(system, None);
        let tree = g91_style_tree();
        bar.extend(MenuBar::from_aircraft_tree(&tree));
        let labels: Vec<&str> = bar.menus.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, vec!["file", "Fiat G91"]);
    }
}
