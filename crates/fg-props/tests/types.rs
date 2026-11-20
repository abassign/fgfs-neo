//! A write takes the type the node already has — `SGPropertyNode::setStringValue`
//! (`"true"` on a BOOL is `true`, a number on a STRING becomes text, an untyped
//! node takes the type of the write). Aircraft write `"true"`/`"false"` all over
//! the place and the physics reads those nodes as numbers (C163).

use fg_props::{PropValue, Tree};

#[test]
fn a_write_takes_the_type_the_node_already_has() {
    let mut t = Tree::new();
    t.set("/flag", PropValue::Bool(false));
    t.set("/number", PropValue::Float(0.0));
    t.set("/text", PropValue::String("x".into()));
    t.set("/fresh", PropValue::Float(0.0));
    assert_eq!(t.node(t.root()).children.len(), 4);

    t.set("/flag", PropValue::String("true".into()));
    t.set("/number", PropValue::String("2.5".into()));
    t.set("/text", PropValue::Float(7.0));
    assert_eq!(t.get("/flag"), Some(PropValue::Bool(true)));
    assert_eq!(t.get("/number"), Some(PropValue::Float(2.5)));
    assert_eq!(t.get("/text"), Some(PropValue::String("7".into())));
    // A node that had no value keeps the type of the first write.
    t.set("/brand-new", PropValue::Bool(true));
    assert_eq!(t.get("/brand-new"), Some(PropValue::Bool(true)));
    // What the FDM reads is a number again: `getDoubleValue` of the gear flag.
    assert_eq!(t.get_number("/flag", 1.0), 1.0);
}
