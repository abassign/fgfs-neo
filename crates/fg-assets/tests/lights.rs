//! Aircraft `<light>` contract tests (shape of the G91's XML files).

use fg_assets::lights::*;
use fg_props::Tree;
use glam::{Mat4, Vec3};

const LIGHT_XML: &str = r#"<PropertyList>
    <light>
        <name>canopy-uv-sx</name>
        <type>point</type>
        <position><x-m>-2.0</x-m><y-m>0.0</y-m><z-m>0.9</z-m></position>
        <direction><x>-1.0</x><y>0.0</y><z>0.0</z></direction>
        <ambient><r>0.0</r><g>0.0</g><b>0.0</b><a>1</a></ambient>
        <diffuse><r>0.9</r><g>0.9</g><b>0.9</b><a>1</a></diffuse>
        <specular><r>1.0</r><g>1.0</g><b>1.0</b><a>1</a></specular>
        <attenuation><c>1.0</c><l>0.09</l><q>0.032</q></attenuation>
        <spot-exponent>5</spot-exponent>
        <spot-cutoff>50</spot-cutoff>
        <range-m>1.5</range-m>
        <dim-factor>
            <expression><product>
                <property>sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer</property>
                <value>1.0</value>
            </product></expression>
        </dim-factor>
    </light>
</PropertyList>"#;

#[test]
fn parses_a_canopy_light_like_the_g91s() {
    let lights = parse_lights(LIGHT_XML);
    assert_eq!(lights.len(), 1);
    let l = &lights[0];
    assert_eq!(l.name, "canopy-uv-sx");
    assert_eq!(l.kind, LightKind::Point);
    assert_eq!(l.position, [-2.0, 0.0, 0.9]);
    assert!((l.diffuse[0] - 0.9).abs() < 1e-6);
    assert_eq!(l.attenuation, [1.0, 0.09, 0.032]);
    assert_eq!(l.spot_cutoff, 50.0);
    assert_eq!(l.spot_exponent, 5.0);
    assert!((l.spot_cutoff_cos() - 50f32.to_radians().cos()).abs() < 1e-6);
    let mut tree = Tree::new();
    tree.set(
        "/sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer",
        fg_props::PropValue::Float(0.15),
    );
    assert!((l.intensity(&tree) - 0.15).abs() < 1e-6);
    assert_eq!(l.intensity(&Tree::new()), 0.0);
}

#[test]
fn the_legacy_animation_form_is_read_with_legacy_names() {
    let xml = r#"<PropertyList><animation>
        <type>light</type>
        <light-type>spot</light-type>
        <object-name>light-volume</object-name>
        <position><x-m>0.0</x-m><y-m>0.0</y-m><z-m>0.0</z-m></position>
        <direction><x>0</x><y>-1</y><z>-0.4</z></direction>
        <diffuse><r>1</r><g>0</g><b>0</b><a>1</a></diffuse>
        <attenuation><c>0.8</c><l>0.2</l><q>2.0</q></attenuation>
        <exponent>1.0</exponent>
        <cutoff>50.0</cutoff>
        <far-m>8.0</far-m>
    </animation></PropertyList>"#;
    let lights = parse_lights(xml);
    assert_eq!(lights.len(), 1);
    let l = &lights[0];
    assert_eq!(l.kind, LightKind::Spot);
    assert_eq!(l.spot_cutoff, 50.0);
    assert_eq!(l.range_m, 8.0);
    let expect = Vec3::new(0.0, -1.0, -0.4).normalize();
    assert!((Vec3::from_array(l.direction) - expect).length() < 1e-5);
}

#[test]
fn heading_pitch_roll_and_lookat_set_the_spot_direction() {
    // Landing light (G91 `external-landig-light-sx`): pitch 90° about Y
    // maps -Z to -X = forward (nose).
    let xml = r#"<PropertyList><light><name>land</name><type>spot</type>
        <position><x-m>-3.1</x-m><y-m>-0.25</y-m><z-m>-0.44</z-m></position>
        <direction><pitch-deg>90</pitch-deg><roll-deg>0</roll-deg><heading-deg>0</heading-deg></direction>
        <diffuse><r>30</r><g>30</g><b>28</b><a>1</a></diffuse>
    </light></PropertyList>"#;
    let l = &parse_lights(xml)[0];
    let d = Vec3::from_array(l.direction);
    assert!((d - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-5, "{d:?}");
    // lookat: direction = lookat - position.
    let xml = r#"<PropertyList><light><name>red</name><type>spot</type>
        <position><x-m>-2.9</x-m><y-m>-0.30</y-m><z-m>0.9</z-m></position>
        <direction><lookat-x-m>-2.9</lookat-x-m><lookat-y-m>-0.35</lookat-y-m><lookat-z-m>0.7</lookat-z-m></direction>
    </light></PropertyList>"#;
    let l = &parse_lights(xml)[0];
    let d = Vec3::from_array(l.direction);
    let expect = Vec3::new(0.0, -0.05, -0.2).normalize();
    assert!((d - expect).length() < 1e-5, "{d:?} vs {expect:?}");
}

#[test]
fn dim_factor_handles_simgear_expressions_including_cos() {
    // Canopy.xml's moon light: product(phase, cos(irradiance), dimmer).
    let xml = r#"<PropertyList><light><name>moon</name><type>point</type>
        <dim-factor><expression><product>
          <property>ephemeris/moon/phase</property>
          <cos><property>sim/G91/ambient-data/irradiance_light_green</property></cos>
          <property>sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer</property>
        </product></expression></dim-factor>
    </light></PropertyList>"#;
    let l = &parse_lights(xml)[0];
    let mut tree = Tree::new();
    tree.set("/ephemeris/moon/phase", fg_props::PropValue::Float(1.0));
    tree.set(
        "/sim/G91/ambient-data/irradiance_light_green",
        fg_props::PropValue::Float(0.5),
    );
    tree.set(
        "/sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer",
        fg_props::PropValue::Float(0.5),
    );
    // 1.0 * cos(0.5) * 0.5
    let expect = 1.0 * 0.5f64.cos() * 0.5;
    assert!((l.dim_factor.eval(&tree) - expect).abs() < 1e-6);
    let mut paths = l.property_paths();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            "/ephemeris/moon/phase".to_string(),
            "/sim/G91/ambient-data/irradiance_light_green".to_string(),
            "/sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer".to_string(),
        ]
    );
}

#[test]
fn scale_offset_min_max_and_abs_follow_simgears_value() {
    let xml = r#"<PropertyList><light><name>l</name><type>point</type>
        <dim-factor>
          <property>knob</property>
          <scale>2.0</scale>
          <offset>0.5</offset>
          <min>0.0</min>
          <max>1.5</max>
        </dim-factor>
    </light></PropertyList>"#;
    let l = &parse_lights(xml)[0];
    let mut tree = Tree::new();
    tree.set("/knob", fg_props::PropValue::Float(1.0));
    assert!((l.dim_factor.eval(&tree) - 1.5).abs() < 1e-9);
    tree.set("/knob", fg_props::PropValue::Float(-1.0));
    assert_eq!(l.dim_factor.eval(&tree), 0.0);
}

#[test]
fn a_light_is_transformed_with_its_model() {
    let mut l = parse_lights(LIGHT_XML).remove(0);
    let m = Mat4::from_translation(Vec3::new(0.0, 0.0, -0.45));
    l.transform(m);
    assert_eq!(l.position, [-2.0, 0.0, 0.45]);
    assert_eq!(l.direction, [-1.0, 0.0, 0.0]);
}

#[test]
fn doc_without_lights_gives_nothing() {
    assert!(parse_lights("<PropertyList><model/></PropertyList>").is_empty());
    assert!(parse_lights("not xml").is_empty());
}
