//! Motion animations with relative property paths (G91 gauge needles).
//!
//! FG references: `simgear/scene/model/animation.cxx` (`readValue` resolves
//! paths against the aircraft/model root; `instrumentation/...` is relative to
//! the property-tree root). The G91's altimeter writes
//! `<property>instrumentation/altimeter/indicated-altitude-ft</property>`.

use fg_assets::anim::Animations;
use fg_props::{PropValue, Tree};

#[test]
fn a_relative_property_path_drives_the_needle_rotation() {
    let xml = r#"<PropertyList><animation>
        <type>rotate</type>
        <object-name>needle100</object-name>
        <property>instrumentation/altimeter/indicated-altitude-ft</property>
        <factor>0.36</factor>
        <axis><x>-1</x><y>0</y><z>0</z></axis>
    </animation></PropertyList>"#;
    let doc = roxmltree::Document::parse(xml).unwrap();
    let anims = Animations::parse(doc.root_element());
    let op = &anims.ops()[0];
    let mut tree = Tree::new();
    let m0 = op.matrix(&tree).expect("rotate at 0");
    tree.set(
        "/instrumentation/altimeter/indicated-altitude-ft",
        PropValue::Float(1000.0),
    );
    let m1 = op.matrix(&tree).expect("rotate at 1000 ft");
    assert_ne!(
        m0.to_cols_array(),
        m1.to_cols_array(),
        "relative instrumentation path must move the needle"
    );
}
