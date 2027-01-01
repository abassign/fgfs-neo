//! Unit tests for the property tree (`super`).
//!
//! Kept in their own file so `lib.rs` stays about the mechanism (ADR 0004 §4).

use super::*;

#[test]
fn set_get_and_paths() {
    let mut t = Tree::new();
    t.set("/sim/aircraft", PropValue::from("g91"));
    t.set("/sim/gear/down", PropValue::Bool(true));
    assert_eq!(t.get("/sim/aircraft"), Some(PropValue::from("g91")));
    assert_eq!(t.get("/sim/gear/down"), Some(PropValue::Bool(true)));
    assert_eq!(t.get("/sim/nope"), None);
    let id = t.get_node("/sim/gear/down").unwrap();
    assert_eq!(t.path_of(id), "/sim/gear/down");
}

#[test]
fn indices_are_distinct_nodes() {
    let mut t = Tree::new();
    t.set("/gear/unit[0]/x", PropValue::Float(1.0));
    t.set("/gear/unit[1]/x", PropValue::Float(2.0));
    assert_eq!(t.get("/gear/unit[0]/x"), Some(PropValue::Float(1.0)));
    assert_eq!(t.get("/gear/unit[1]/x"), Some(PropValue::Float(2.0)));
    // senza indice prende il primo che ha quel nome
    assert_eq!(t.get("/gear/unit/x"), Some(PropValue::Float(1.0)));
}

#[test]
fn aliases_forward_get_and_set() {
    let mut t = Tree::new();
    t.set("/real/level", PropValue::Float(0.5));
    t.set_alias("/alias/level", "/real/level");
    assert_eq!(t.get("/alias/level"), Some(PropValue::Float(0.5)));
    t.set("/alias/level", PropValue::Float(0.75));
    assert_eq!(t.get("/real/level"), Some(PropValue::Float(0.75)));
    // The alias node's own XML text is not a value: flatten exposes only the
    // target, or overlaying the map rewrites the target with stale text.
    let flat = t.flatten();
    assert_eq!(flat.get("/real/level"), Some(&PropValue::Float(0.75)));
    assert!(!flat.contains_key("/alias/level"));
}

#[test]
fn changes_queue_and_listener_paths() {
    let mut t = Tree::new();
    let lid = t.add_listener("/sim/test");
    assert!(lid > 0);
    t.set("/sim/test/value", PropValue::Int(1));
    t.set("/sim/test/value", PropValue::Int(1)); // nessun cambio
    let ch = t.drain_changes();
    assert_eq!(ch.len(), 1);
    assert_eq!(ch[0].path, "/sim/test/value");
    assert_eq!(ch[0].value, PropValue::Int(1));
    assert!(t.drain_changes().is_empty());
    assert!(t.remove_listener(lid));
    assert!(!t.remove_listener(lid));
}

#[test]
fn loads_property_list_xml() {
    let mut t = Tree::new();
    let xml = r#"<PropertyList>
        <sim>
          <aircraft>g91</aircraft>
          <gear-down type="bool">true</gear-down>
          <foo type="double">0.5</foo>
          <list n="0"><v type="int">7</v></list>
          <list n="1"><v type="int">8</v></list>
        </sim>
      </PropertyList>"#;
    let n = t.load_xml(xml, "/").unwrap();
    assert!(n > 5);
    assert_eq!(t.get("/sim/aircraft"), Some(PropValue::from("g91")));
    assert_eq!(t.get("/sim/gear-down"), Some(PropValue::Bool(true)));
    assert_eq!(t.get("/sim/foo"), Some(PropValue::Float(0.5)));
    assert_eq!(t.get("/sim/list[1]/v"), Some(PropValue::Int(8)));
    assert!(t.flatten().len() >= 5);
}

#[test]
fn an_alias_carries_its_descendants() {
    // FlightGear has one tree and JSBSim's properties are reachable both as
    // `/systems/x` (its own root) and as `/fdm/jsbsim/systems/x` (what the
    // animations read). An alias of the subtree gives both spellings.
    let mut tree = Tree::new();
    tree.set("/systems/electrical/serviceable", PropValue::Bool(true));
    tree.set("/fcs/elevator-pos-norm", PropValue::Float(0.5));
    tree.set_alias("/fdm/jsbsim", "/");
    assert!(tree.get_bool("/fdm/jsbsim/systems/electrical/serviceable", false));
    assert_eq!(
        tree.get_number("/fdm/jsbsim/fcs/elevator-pos-norm", 0.0),
        0.5
    );
    assert!(tree.get_bool("/systems/electrical/serviceable", false));
}

#[test]
fn includes_of_separate_files_merge_into_the_same_nodes() {
    // Il caso del G91: `G91-R1B-set.xml` include `G91-R1B-common.xml` e
    // **entrambi** hanno un `<sim>`. FG legge i due file con contatori
    // separati (`readProperties` per file) e riusa i nodi per indice, quindi
    // i due `<sim>` finiscono in `/sim`. Con un contatore solo il secondo
    // diventava `/sim[1]` e metà degli entry spariva dall'albero giusto.
    struct Inc;
    impl IncludeResolver for Inc {
        fn include(&mut self, path: &str) -> Option<String> {
            (path == "common.xml").then(|| {
                "<PropertyList><sim><menubar n=\"0\"><default/></menubar></sim></PropertyList>"
                    .to_string()
            })
        }
    }
    let main = r#"<PropertyList include="common.xml">
        <sim><description>G91</description></sim>
    </PropertyList>"#;
    let mut tree = Tree::new();
    tree.load_xml_with(main, "/", &mut Inc).unwrap();
    assert!(tree.get_node("/sim[1]").is_none(), "niente /sim[1]");
    assert_eq!(
        tree.get_text("/sim/description").map(|t| t.to_string()),
        Some("G91".to_string())
    );
    assert!(
        tree.get_node("/sim/menubar").is_some(),
        "menubar fuso in /sim"
    );
}

#[test]
fn repeated_siblings_without_index_get_their_own_node() {
    let xml = r#"<PropertyList><a><item>x</item><item>y</item></a></PropertyList>"#;
    let mut tree = Tree::new();
    tree.load_xml(xml, "/").unwrap();
    assert_eq!(
        tree.get_text("/a/item").map(|t| t.to_string()),
        Some("x".into())
    );
    assert_eq!(
        tree.get_text("/a/item[1]").map(|t| t.to_string()),
        Some("y".into())
    );
}

#[test]
fn value_coercion_matches_fg() {
    let s = PropValue::from("42");
    assert_eq!(s.coerce("INT"), PropValue::Int(42));
    assert_eq!(s.coerce("DOUBLE"), PropValue::Float(42.0));
    assert_eq!(
        PropValue::from("true").coerce("BOOL"),
        PropValue::Bool(true)
    );
    assert_eq!(PropValue::Bool(true).as_f64(), 1.0);
    assert_eq!(PropValue::Float(1.5).as_string().as_ref(), "1.5");
    assert_eq!(PropValue::Float(2.0).as_string().as_ref(), "2");
}
