use super::*;

fn ac_from_quads(verts: &[[f64; 3]], quads: &[[u32; 4]]) -> String {
    let mut s = String::from(
        "AC3Db\nMATERIAL \"lit\" rgb 1 1 1 amb 1 1 1 emis 0 0 0 spec 0 0 0 shi 0 trans 0\n\
             OBJECT world\nname \"world\"\nkids 1\nOBJECT poly\nname \"r\"\nnumvert ",
    );
    s.push_str(&format!("{}\n", verts.len()));
    for v in verts {
        s.push_str(&format!("{} {} {}\n", v[0], v[1], v[2]));
    }
    s.push_str(&format!("numsurf {}\n", quads.len()));
    for q in quads {
        s.push_str("SURF 0\nmat 0\nrefs 4\n");
        for &i in q {
            s.push_str(&format!("{i} 0 0\n"));
        }
    }
    s
}

/// Straight ribbon in ENU space converted to raw AC coordinates
/// (raw x = south, y = up, z = -east).
fn ribbon(p0: (f64, f64), dir: (f64, f64), len: f64, width: f64, stations: usize) -> Vec<[f64; 3]> {
    let l = (dir.0 * dir.0 + dir.1 * dir.1).sqrt();
    let d = (dir.0 / l, dir.1 / l);
    let r = (-d.1, d.0);
    let mut v = Vec::new();
    for i in 0..=stations {
        let t = len * i as f64 / stations as f64;
        for side in [-0.5, 0.5] {
            let e = p0.0 + d.0 * t + r.0 * width * side;
            let n = p0.1 + d.1 * t + r.1 * width * side;
            v.push([-n, 0.0, -e]);
        }
    }
    v
}

fn quad_strip(stations: usize) -> Vec<[u32; 4]> {
    (0..stations)
        .map(|i| {
            let a = (i * 2) as u32;
            let b = a + 1;
            let c = a + 3;
            let d = a + 2;
            [a, b, c, d]
        })
        .collect()
}

fn write_case(name: &str, ac: &str) -> (String, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("fgosm-roads-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("r.ac"), ac).unwrap();
    let stg = "OBJECT_ROAD_DETAILED r.ac 11.375 47.3125 580 0\n";
    (stg.to_string(), dir)
}

#[test]
fn isolated_road_is_untouched() {
    let verts = ribbon((0.0, 0.0), (1.0, 0.0), 60.0, 8.0, 6);
    let ac = ac_from_quads(&verts, &quad_strip(6));
    let (stg, dir) = write_case("isolated", &ac);
    let origin = fg_scene::geo::geod_to_ecef(47.3125, 11.375, 0.0);
    let (meshes, stats) = process(&stg, &dir, origin, true, None);
    assert_eq!(stats.components, 1);
    assert_eq!(stats.caps, 2);
    assert_eq!(stats.junctions, 0);
    assert_eq!(stats.marking_quads, 0);
    assert!(
        meshes
            .iter()
            .all(|m| m.name != "osm_roads_cleanup" && m.name != "osm_road_markings"),
        "nessuna toppa/segnaletica per una strada isolata"
    );
    assert!(
        meshes.iter().any(|m| m.name == "osm_road_surface"),
        "la strada di base viene comunque emessa"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn collinear_seam_is_bridged_without_crosswalk() {
    let mut v1 = ribbon((0.0, 0.0), (1.0, 0.0), 20.0, 8.0, 3);
    let n1 = v1.len() as u32;
    let v2 = ribbon((24.0, 0.0), (1.0, 0.0), 20.0, 8.0, 3);
    let mut quads = quad_strip(3);
    for i in 0..3 {
        let a = (i * 2) as u32 + n1;
        quads.push([a, a + 1, a + 3, a + 2]);
    }
    v1.extend(v2);
    let ac = ac_from_quads(&v1, &quads);
    let (stg, dir) = write_case("seam", &ac);
    let origin = fg_scene::geo::geod_to_ecef(47.3125, 11.375, 0.0);
    let (meshes, stats) = process(&stg, &dir, origin, true, None);
    assert_eq!(stats.seams, 1, "{stats:?}");
    assert_eq!(stats.marking_quads, 0);
    assert!(meshes.iter().any(|m| m.name == "osm_roads_cleanup"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_roads_meeting_in_a_t_junction_get_a_patch_and_markings() {
    // Main road along east (4 stations, 60 m); a stub approaching from
    // the north ends 6 m before (waiting over the road), leaving a gap.
    let mut v = ribbon((0.0, 0.0), (1.0, 0.0), 60.0, 8.0, 6);
    let mut quads = quad_strip(6);
    let stub = ribbon((30.0, -26.0), (0.0, 1.0), 20.0, 7.0, 3);
    let n0 = v.len() as u32;
    v.extend(stub);
    for i in 0..3 {
        let a = (i * 2) as u32 + n0;
        quads.push([a, a + 1, a + 3, a + 2]);
    }
    let ac = ac_from_quads(&v, &quads);
    let (stg, dir) = write_case("tjunction", &ac);
    let origin = fg_scene::geo::geod_to_ecef(47.3125, 11.375, 0.0);
    let (meshes, stats) = process(&stg, &dir, origin, true, None);
    assert_eq!(stats.components, 2, "{stats:?}");
    assert!(stats.junctions >= 1, "{stats:?}");
    assert!(stats.patch_tris > 0, "{stats:?}");
    assert!(stats.marking_quads > 0, "{stats:?}");
    assert!(meshes.iter().any(|m| m.name == "osm_road_markings"));
    let _ = std::fs::remove_dir_all(&dir);
}
