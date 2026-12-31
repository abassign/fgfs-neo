//! Material animations replace the AC3D material colour (FG semantics).
//!
//! The G91's SVG-imported gauge faces carry `rgb 0 0 0` in the AC3D and get
//! their colour from the XML (`PHI-Indicator.xml`, `frontal_plate_A`: diffuse
//! 0.5, ambient 0.80 0.73 0.53). Multiplying left the PHI characters black by
//! day (`0 * 0.5 = 0`) and visible only when the UV lamp drove the emission.

use std::path::PathBuf;

use fg_assets::live::load_live_model;
use fg_props::Tree;

fn ac3d(name: &str) -> String {
    format!(
        "AC3Db\n\
         MATERIAL \"m\" rgb 0 0 0  amb 0.2 0.2 0.2  emis 0 0 0  spec 0.5 0.5 0.5  shi 64 trans 0\n\
         OBJECT world\n\
         kids 1\n\
         OBJECT poly\n\
         name \"{name}\"\n\
         numvert 3\n\
         0 0 0\n1 0 0\n0 1 0\n\
         numsurf 1\n\
         SURF 0x30\n\
         mat 0\n\
         refs 3\n\
         0 0 0\n1 0 0\n2 0 0\n\
         kids 0\n"
    )
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fg-assets-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn material_diffuse_replaces_the_ac3d_colour() {
    let dir = temp_dir("material-replace");
    std::fs::write(dir.join("black.ac"), ac3d("plate")).unwrap();
    let path = dir.join("model.xml");
    std::fs::write(
        &path,
        r#"<PropertyList>
             <model><path>black.ac</path></model>
             <animation>
               <type>material</type>
               <object-name>plate</object-name>
               <diffuse><red>0.5</red><green>0.5</green><blue>0.5</blue></diffuse>
               <ambient><red>0.3</red><green>0.3</green><blue>0.3</blue></ambient>
               <specular><red>0.4</red><green>0.4</green><blue>0.4</blue></specular>
             </animation>
           </PropertyList>"#,
    )
    .unwrap();
    let mut live = load_live_model(&path, dir.as_path(), &Default::default()).unwrap();
    let mut models = Vec::new();
    let mut visible = Vec::new();
    live.evaluate(&Tree::new(), 0.0, &mut models, &mut visible);
    assert_eq!(models[0].diffuse, [0.5, 0.5, 0.5]);
    assert!(models[0].diffuse_replace);
    assert_eq!(models[0].ambient, [0.3, 0.3, 0.3]);
    assert!(models[0].ambient_replace);
    assert_eq!(models[0].specular, [0.4, 0.4, 0.4]);
    assert!(models[0].specular_replace);
    let baked = live.bake(&Tree::new());
    let mat = &baked.meshes[0].material;
    assert_eq!(mat.diffuse, [0.5, 0.5, 0.5]);
    assert_eq!(mat.ambient, [0.3, 0.3, 0.3]);
    assert_eq!(mat.specular, [0.4, 0.4, 0.4]);
    std::fs::remove_dir_all(&dir).ok();
}
