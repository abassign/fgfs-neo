//! Unit tests for the JSBSim declaration scan (`super`).
//!
//! Kept in their own file so `discovery.rs` stays about the mechanism
//! (ADR 0004 §4).

use super::*;
use crate::jsbsim::test_support::temp_dir;

#[test]
fn the_paths_the_model_reads_on_the_fg_side_are_found() {
    // C162: the model references FG-side properties (`/controls/gear/…`) and
    // those writes have to travel to the FDM child process.
    let dir = temp_dir("roots");
    let systems = dir.join("Systems");
    std::fs::create_dir_all(&systems).unwrap();
    std::fs::write(
        dir.join("AC-JSBSim.xml"),
        r#"<fdm_config name="AC">
             <system file="AC-gear"/>
             <flight_control name="fcs/x">
               <switch name="fcs/y">
                 <default value="/controls/gear/gear-down"/>
                 <test logic="AND" value="1">systems/gear/down == 1</test>
               </switch>
             </flight_control>
           </fdm_config>"#,
    )
    .unwrap();
    std::fs::write(
        systems.join("AC-gear.xml"),
        r#"<system name="gear">
             <channel name="c">
               <lag_filter name="systems/gear/lag">
                 <input>/instrumentation/altimeter/indicated-altitude-ft</input>
               </lag_filter>
               <output>/fdm/whatever</output>
             </channel>
           </system>"#,
    )
    .unwrap();
    let paths = referenced_paths(&dir.join("AC-JSBSim.xml"), &[systems]);
    assert_eq!(
        paths,
        vec![
            "/controls/gear/gear-down".to_string(),
            "/instrumentation/altimeter/indicated-altitude-ft".to_string()
        ],
        "i percorsi interi, non il primo segmento (C166)"
    );
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn engine_count_follows_the_propulsion_include() {
    // Same layout as `G91-R1B_HD`: `<propulsion file="Systems/…">` with one
    // turbine and four JATO rockets.
    let dir = temp_dir("engines");
    std::fs::write(
        dir.join("prova-JSBSim.xml"),
        r#"<fdm_config name="prova">
             <propulsion file="Systems/prova-propulsion"/>
           </fdm_config>"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("Systems")).unwrap();
    std::fs::write(
        dir.join("Systems/prova-propulsion.xml"),
        r#"<propulsion>
             <engine file="A"><thruster file="direct"/></engine>
             <engine file="B"><thruster file="direct"/></engine>
             <engine file="C"><thruster file="direct"/></engine>
           </propulsion>"#,
    )
    .unwrap();
    let model = dir.join("prova-JSBSim.xml");
    assert_eq!(engine_count(&model, &[]), 3);
    // An unreachable include is not a number of engines.
    std::fs::remove_file(dir.join("Systems/prova-propulsion.xml")).unwrap();
    assert_eq!(engine_count(&model, &[]), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn declared_properties_follow_the_system_includes() {
    // A JSBSim model owns its subtree: what it declares has to reach the
    // property tree, includes included (`<system file="...">`).
    let dir = temp_dir("declared");
    let systems = dir.join("Systems");
    std::fs::create_dir_all(&systems).unwrap();
    std::fs::write(
        dir.join("AC-JSBSim.xml"),
        r#"<fdm_config name="AC">
             <property value="0.25">fcs/elevator-cmd-norm</property>
             <property>fcs/aileron-left-rad</property>
             <system file="AC-gear"/>
             <system file="nowhere"/>
           </fdm_config>"#,
    )
    .unwrap();
    std::fs::write(
        systems.join("AC-gear.xml"),
        r#"<system name="Gear">
             <property value="1.0">gear/gear-down</property>
             <property value="true">gear/locked</property>
             <property name="gear/last"><value>3.5</value></property>
           </system>"#,
    )
    .unwrap();
    let declared = declared_properties(&dir.join("AC-JSBSim.xml"), std::slice::from_ref(&systems));
    let get = |path: &str| declared.iter().find(|(p, _)| p == path).map(|(_, v)| *v);
    // The FDM subtree, both declaration forms and the bare name (zero).
    assert_eq!(get("/fdm/jsbsim/fcs/elevator-cmd-norm"), Some(0.25));
    assert_eq!(get("/fdm/jsbsim/fcs/aileron-left-rad"), Some(0.0));
    // The include is read, `<value>` children and booleans as well.
    assert_eq!(get("/fdm/jsbsim/gear/gear-down"), Some(1.0));
    assert_eq!(get("/fdm/jsbsim/gear/locked"), Some(1.0));
    assert_eq!(get("/fdm/jsbsim/gear/last"), Some(3.5));
    assert_eq!(declared.len(), 5);
    // Sorted, so the log and the tests do not depend on file order.
    assert!(declared.windows(2).all(|w| w[0].0 < w[1].0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn properties_inside_output_blocks_are_not_declarations() {
    // `<output>` is a logging list (JS-02 drops it from the model copy): a
    // `<property>` there is not a node the model creates. Treating it as a
    // declaration seeded 0 over the set-file default and hid the node from
    // JSBSim (MiG-15bis `systems/canopy/serviceable`).
    let dir = temp_dir("output-decl");
    std::fs::write(
        dir.join("AC-JSBSim.xml"),
        r#"<fdm_config name="AC">
             <property value="1">fcs/kept</property>
             <output type="TEXT">
               <property>systems/canopy/serviceable</property>
               <property>fcs/logged-only</property>
             </output>
           </fdm_config>"#,
    )
    .unwrap();
    let declared = declared_properties(&dir.join("AC-JSBSim.xml"), &[]);
    let get = |path: &str| declared.iter().find(|(p, _)| p == path).map(|(_, v)| *v);
    assert_eq!(get("/fdm/jsbsim/fcs/kept"), Some(1.0));
    assert_eq!(get("/fdm/jsbsim/systems/canopy/serviceable"), None);
    assert_eq!(get("/fdm/jsbsim/fcs/logged-only"), None);
    // A `<property>` inside a function expression is an operand, not a
    // declaration (`gear/unit[0]/pos-norm-real` must stay seedable).
    std::fs::write(
        dir.join("expr-JSBSim.xml"),
        r#"<fdm_config name="AC">
             <aerodynamics>
               <function name="aero/x">
                 <product>
                   <property>gear/unit[0]/pos-norm-real</property>
                   <value>2</value>
                 </product>
               </function>
             </aerodynamics>
           </fdm_config>"#,
    )
    .unwrap();
    let expr = declared_properties(&dir.join("expr-JSBSim.xml"), &[]);
    assert!(!expr.iter().any(|(p, _)| p.contains("pos-norm-real")));
    assert!(
        expr.iter()
            .all(|(p, _)| p != "/fdm/jsbsim/gear/unit[0]/pos-norm-real")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_jsbsim_model_is_the_aircraft_file_or_its_convention() {
    let dir = temp_dir("modelxml");
    // `<name>.xml` next to `<name>-JSBSim.xml`: the convention wins.
    let aircraft = dir.join("AC.xml");
    std::fs::write(&aircraft, "<PropertyList></PropertyList>").unwrap();
    assert_eq!(model_xml_for(&aircraft, &dir), None);
    let jsb = dir.join("AC-JSBSim.xml");
    std::fs::write(&jsb, "<fdm_config/>").unwrap();
    assert_eq!(model_xml_for(&aircraft, &dir), Some(jsb.clone()));
    // A file that already is a JSBSim config is used as is.
    assert_eq!(model_xml_for(&jsb, &dir), Some(jsb));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_aero_of_the_set_file_names_the_fdm_of_each_variant() {
    let dir = temp_dir("aero");
    // The MD-11 case: four variants in one folder, each with its own FDM.
    let set = |aero: &str| {
        format!(
            "<PropertyList include=\"common.xml\"><sim><aero>{aero}</aero>\n<flight-model>jsb</flight-model></sim></PropertyList>"
        )
    };
    std::fs::write(dir.join("J-1-set.xml"), set("J-1")).unwrap();
    std::fs::write(dir.join("J-2-set.xml"), set("J-2")).unwrap();
    std::fs::create_dir_all(dir.join("Models")).unwrap();
    let model = dir.join("Models/J-1.xml");
    std::fs::write(&model, "<PropertyList></PropertyList>").unwrap();
    let fdm1 = dir.join("J-1.xml");
    let fdm2 = dir.join("J-2.xml");
    std::fs::write(&fdm1, "<fdm_config/>").unwrap();
    std::fs::write(&fdm2, "<fdm_config/>").unwrap();
    assert_eq!(model_xml_for(&model, &dir), Some(fdm1));
    // The same folder, the other variant: `/sim/aero` decides.
    let model2 = dir.join("Models/J-2.xml");
    std::fs::write(&model2, "<PropertyList></PropertyList>").unwrap();
    assert_eq!(model_xml_for(&model2, &dir), Some(fdm2));
    let _ = std::fs::remove_dir_all(&dir);
}
