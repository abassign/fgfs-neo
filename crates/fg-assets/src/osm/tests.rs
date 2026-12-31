use super::*;

fn ac(tri: bool) -> String {
    // Raw AC3D: Y-up, coordinates are FG local X=south, Y=east, Z=up after
    // parse. One triangle from (south 0, east 0, up 0) to +10 south, +10 east.
    let v = if tri {
        "0 0 0\n10 0 0\n10 0 10\n0 0 10\n"
    } else {
        "0 0 0\n10 0 0\n10 0 1\n0 0 1\n"
    };
    format!(
        "AC3Db\nMATERIAL \"lit\" rgb 1 1 1 amb 1 1 1 emis 0 0 0 spec 0 0 0 shi 0 trans 0\n\
             OBJECT world\nname \"world\"\nkids 1\nOBJECT poly\nname \"p\"\nnumvert 4\n{v}\
             numsurf 1\nSURF 0x20\nmat 0\nrefs 4\n0 0 0\n1 0 0\n2 0 0\n3 0 0\nkids 0\n"
    )
}

fn fixture(root: &Path, bucket: Bucket) -> PathBuf {
    let b = bucket.base_path();
    let roads = root.join("Roads").join(&b);
    let buildings = root.join("Buildings").join(&b);
    std::fs::create_dir_all(&roads).unwrap();
    std::fs::create_dir_all(&buildings).unwrap();
    let idx = bucket.index();
    std::fs::write(
        roads.join(format!("{idx}.stg")),
        format!(
            "OBJECT_ROAD_DETAILED road_r00.ac {lon} {lat} 100 0\n\
             OBJECT_ROAD_ROUGH road_rr00.ac {lon} {lat} 100 0\n\
             OBJECT_RAILWAY_DETAILED rail_d.ac {lon} {lat} 100 0\n",
            lon = bucket.center_lon(),
            lat = bucket.center_lat()
        ),
    )
    .unwrap();
    std::fs::write(roads.join("road_r00.ac"), ac(true)).unwrap();
    std::fs::write(roads.join("road_rr00.ac"), ac(false)).unwrap();
    std::fs::write(roads.join("rail_d.ac"), ac(false)).unwrap();
    std::fs::write(
        buildings.join(format!("{idx}.stg")),
        format!(
            "OBJECT_BUILDING_MESH_DETAILED bld_d.ac {lon} {lat} 100 0\n\
             BUILDING_LIST shader.txt OSMBuildings {lon} {lat} 0\n",
            lon = bucket.center_lon(),
            lat = bucket.center_lat()
        ),
    )
    .unwrap();
    std::fs::write(buildings.join("bld_d.ac"), ac(true)).unwrap();
    std::fs::write(
        buildings.join("shader.txt"),
        // One flat 10x10x6 m building at the anchor (needs the full 14 fields).
        "0 0 0 0 0 10 10 6 0 0 0 2 0 0\n",
    )
    .unwrap();
    root.to_path_buf()
}

#[test]
fn options_select_layers_and_detail_levels() {
    let dir = std::env::temp_dir().join(format!("fgosm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bucket = Bucket::from_geod(47.06, 11.12);
    let root = fixture(&dir, bucket);
    let origin = fg_scene::geo::geod_to_ecef(bucket.center_lat(), bucket.center_lon(), 0.0);
    let roads = OsmOptions {
        buildings: false,
        ..OsmOptions::default()
    };
    let loaded = scene(
        std::slice::from_ref(&root),
        bucket,
        origin,
        None,
        None,
        &roads,
    )
    .expect("strade");
    assert!(
        loaded.meshes.iter().any(|m| m.name == "osm_road_surface"),
        "superficie stradale C227"
    );
    assert!(
        loaded
            .meshes
            .iter()
            .any(|m| m.name.starts_with("e0") || !m.name.starts_with("osm_")),
        "ferrovia detailed"
    );
    let all = OsmOptions {
        roads: false,
        railways: false,
        buildings: true,
        ..OsmOptions::default()
    };
    let loaded = scene(
        std::slice::from_ref(&root),
        bucket,
        origin,
        None,
        None,
        &all,
    )
    .expect("edifici");
    assert_eq!(
        loaded.meshes.len(),
        2,
        "mesh osm2city + edificio procedurale"
    );
    assert!(
        loaded
            .meshes
            .iter()
            .any(|m| m.name.starts_with("osm_buildings_"))
    );
    let rough = OsmOptions {
        buildings: false,
        detailed: false,
        ..OsmOptions::default()
    };
    let loaded = scene(
        std::slice::from_ref(&root),
        bucket,
        origin,
        None,
        None,
        &rough,
    )
    .expect("rough");
    assert_eq!(loaded.meshes.len(), 2, "superficie + scarpata strada rough");
    let off = OsmOptions::off();
    assert!(scene_is_none(&root, bucket, origin, &off));
    let _ = std::fs::remove_dir_all(&dir);
}

fn scene_is_none(root: &Path, bucket: Bucket, origin: [f64; 3], opts: &OsmOptions) -> bool {
    scene(&[root.to_path_buf()], bucket, origin, None, None, opts).is_none()
}

#[test]
fn the_ac3d_frame_is_placed_at_the_anchor_in_fg_axes() {
    let dir = std::env::temp_dir().join(format!("fgosm-place-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bucket = Bucket::from_geod(47.06, 11.12);
    let root = fixture(&dir, bucket);
    let lat = bucket.center_lat();
    let lon = bucket.center_lon();
    let origin = fg_scene::geo::geod_to_ecef(lat, lon, 0.0);
    let opts = OsmOptions {
        roads: false,
        railways: false,
        buildings: true,
        ..OsmOptions::default()
    };
    let loaded = scene(
        std::slice::from_ref(&root),
        bucket,
        origin,
        None,
        None,
        &opts,
    )
    .expect("edifici");
    // Terrain frame origin is 0 m; the anchor elevation is 100 m, and the
    // raw AC vertex (0,0,0) lands on the anchor: its distance from the
    // ECEF origin is 100 m along up.
    let up = fg_scene::geo::enu_basis(lat, lon).2;
    let anchor = fg_scene::geo::geod_to_ecef(lat, lon, 100.0);
    let anchor_rel = [
        (anchor[0] - origin[0]) as f32,
        (anchor[1] - origin[1]) as f32,
        (anchor[2] - origin[2]) as f32,
    ];
    let mesh = loaded
        .meshes
        .iter()
        .find(|m| m.name == "p")
        .expect("mesh AC3D");
    let mut found_anchor = false;
    let mut east = 0.0f32;
    let mut south = 0.0f32;
    for p in &mesh.positions {
        let d = [
            p[0] - anchor_rel[0],
            p[1] - anchor_rel[1],
            p[2] - anchor_rel[2],
        ];
        let e = fg_scene::geo::enu_basis(lat, lon).0;
        let n = fg_scene::geo::enu_basis(lat, lon).1;
        let de = f64::from(d[0]) * e[0] + f64::from(d[1]) * e[1] + f64::from(d[2]) * e[2];
        let dn = f64::from(d[0]) * n[0] + f64::from(d[1]) * n[1] + f64::from(d[2]) * n[2];
        let du = f64::from(d[0]) * up[0] + f64::from(d[1]) * up[1] + f64::from(d[2]) * up[2];
        if de.abs() < 1e-3 && dn.abs() < 1e-3 && du.abs() < 1e-3 {
            found_anchor = true;
        }
        east = east.min(de as f32);
        south = south.max((-dn) as f32);
    }
    assert!(
        found_anchor,
        "un vertice deve stare sull'ancora a quota 100 m"
    );
    // Raw AC X=10 becomes local X=+10 (south); raw Z=10 becomes local Y=-10
    // (west: FG's makeZUpFrame has Y east, and the AC3D import rotates Z).
    assert!(east < -9.0 && east > -11.0, "est {east}");
    assert!(south > 9.0 && south < 11.0, "sud {south}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn night_sliders_do_not_count_as_a_layer_change() {
    let a = OsmOptions::default();
    let b = OsmOptions {
        night_warm_pct: 100,
        night_led_br: 0,
        ..OsmOptions::default()
    };
    assert!(a.same_layers(&b), "solo i cursori notturni");
    let c = OsmOptions {
        buildings: false,
        ..OsmOptions::default()
    };
    assert!(!a.same_layers(&c), "un livello cambiato ricarica");
}
