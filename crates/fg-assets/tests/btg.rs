//! BTG reader contract tests (fixtures are synthetic; the differential test
//! against SimGear's `decode_binobj` is ignored and needs DECODE+BTG).

use fg_assets::btg::Btg;

// Format codes from simgear/io/sg_binobj.cxx (kept literal on purpose).
const SG_BOUNDING_SPHERE: u8 = 0;
const SG_VERTEX_LIST: u8 = 1;
const SG_NORMAL_LIST: u8 = 2;
const SG_TEXCOORD_LIST: u8 = 3;
const SG_TRIANGLE_FACES: u8 = 10;
const SG_TRIANGLE_STRIPS: u8 = 11;
const SG_TRIANGLE_FANS: u8 = 12;
const SG_MATERIAL: u8 = 0;
const SG_INDEX_TYPES: u8 = 1;
const SG_VERT_ATTRIBS: u8 = 2;
const IDX_VERTICES: u8 = 0x01;
const IDX_TEXCOORDS_0: u8 = 0x08;

use fg_assets::obj;
use fg_scene::Scene;

/// Little builder for synthetic BTG bytes (the shape `sg_binobj.cxx` reads).
struct Buf(Vec<u8>);
impl Buf {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn header(&mut self, kind: u8, nprops: u16, nelems: u16) {
        self.u8(kind);
        self.u16(nprops);
        self.u16(nelems);
    }
}

/// A v7 tile: origin, 3 nodes, 1 normal, 1 texcoord, one Grass triangle.
fn synthetic_v7() -> Vec<u8> {
    let mut b = Buf(Vec::new());
    b.u32(0x5347_0007); // 'SG' + version 7
    b.u32(1234); // creation time
    b.u16(5); // 5 objects
    // bounding sphere: center 10,20,30 + radius 50
    b.header(SG_BOUNDING_SPHERE, 0, 1);
    b.u32(28);
    b.f64(10.0);
    b.f64(20.0);
    b.f64(30.0);
    b.f32(50.0);
    // vertices
    b.header(SG_VERTEX_LIST, 0, 1);
    let verts = [[0.0f32, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]];
    b.u32(36);
    for v in verts {
        for x in v {
            b.f32(x);
        }
    }
    // normals: three bytes each, (0,0,127) ~ +Z
    b.header(SG_NORMAL_LIST, 0, 1);
    b.u32(9);
    for _ in 0..3 {
        b.bytes(&[0, 0, 127]);
    }
    // texcoords
    b.header(SG_TEXCOORD_LIST, 0, 1);
    b.u32(24);
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]] {
        b.f32(uv[0]);
        b.f32(uv[1]);
    }
    // one triangle face, material Grass, indices: vertices + tc0 (u16)
    b.header(SG_TRIANGLE_FACES, 2, 1);
    b.u8(SG_MATERIAL);
    b.u32(5);
    b.bytes(b"Grass");
    b.u8(SG_INDEX_TYPES);
    b.u32(1);
    b.u8(IDX_VERTICES | IDX_TEXCOORDS_0);
    // element: 3 vertices × (vertex, tc) × u16 = 12 bytes
    b.u32(12);
    for i in 0u16..3 {
        b.u16(i);
        b.u16(i);
    }
    // no normals in index mask: face normal must be used
    b.0
}

#[test]
fn a_version_7_tile_parses_to_the_same_scene_shape() {
    let btg = Btg::parse(&synthetic_v7()).unwrap();
    assert_eq!(btg.version, 7);
    assert_eq!(btg.origin, [10.0, 20.0, 30.0]);
    assert!((btg.radius - 50.0).abs() < 1e-6);
    assert_eq!(btg.nodes.len(), 3);
    assert_eq!(btg.normals.len(), 3);
    assert_eq!(btg.texcoords.len(), 3);
    let scene = btg.scene(None).unwrap();
    assert_eq!(scene.origin_ecef, Some([10.0, 20.0, 30.0]));
    assert_eq!(scene.meshes.len(), 1);
    let m = &scene.meshes[0];
    assert_eq!(m.material.name, "Grass");
    assert_eq!(m.material.diffuse, [0.30, 0.50, 0.18]);
    assert_eq!(m.triangle_count(), 1);
    assert_eq!(m.indices.len(), 3);
    // face normal from the vertex winding (0,0,1)
    assert!((m.normals[0][2] - 1.0).abs() < 1e-6);
    // v flipped for wgpu
    assert_eq!(m.uvs[0], [0.0, 1.0]);
}

#[test]
fn version_10_widens_indices_and_honours_the_va_stride() {
    let mut b = Buf(Vec::new());
    b.u32(0x5347_000a); // version 10: u32 counts and indices
    b.u32(0);
    b.u32(3);
    b.u8(SG_BOUNDING_SPHERE);
    b.u32(0);
    b.u32(1);
    b.u32(28);
    b.f64(1.0);
    b.f64(2.0);
    b.f64(3.0);
    b.f32(10.0);
    b.u8(SG_VERTEX_LIST);
    b.u32(0);
    b.u32(1);
    b.u32(36);
    for v in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for x in v {
            b.f32(x);
        }
    }
    // One triangle: index mask vertices only + one VA integer slot, so the
    // per-vertex stride is (1 + 1) * 4 bytes in version 10.
    b.u8(SG_TRIANGLE_FACES);
    b.u32(3);
    b.u32(1);
    b.u8(SG_MATERIAL);
    b.u32(4);
    b.bytes(b"Rock");
    b.u8(SG_INDEX_TYPES);
    b.u32(1);
    b.u8(IDX_VERTICES);
    b.u8(SG_VERT_ATTRIBS);
    b.u32(4);
    b.u32(0x1); // SG_VA_INTEGER_0
    b.u32(24);
    for i in 0u32..3 {
        b.u32(i);
        b.u32(7); // attribute value: skipped
    }
    let btg = Btg::parse(&b.0).unwrap();
    assert_eq!(btg.version, 10);
    assert_eq!(btg.origin, [1.0, 2.0, 3.0]);
    let scene = btg.scene(None).unwrap();
    assert_eq!(scene.triangle_count(), 1);
    assert_eq!(scene.meshes[0].material.name, "Rock");
}

#[test]
fn strips_and_fans_triangulate_like_the_obj_path() {
    let mut b = Buf(Vec::new());
    b.u32(0x5347_0007);
    b.u32(0);
    b.u16(4);
    b.header(SG_BOUNDING_SPHERE, 0, 0); // no bounding sphere: origin 0
    b.header(SG_VERTEX_LIST, 0, 1);
    let verts = [
        [0.0f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [2.0, 0.0, 0.0],
    ];
    b.u32((verts.len() * 12) as u32);
    for v in verts {
        for x in v {
            b.f32(x);
        }
    }
    let face = |b: &mut Buf, kind: u8, material: &str| {
        b.header(kind, 2, 1);
        b.u8(SG_MATERIAL);
        b.u32(material.len() as u32);
        b.bytes(material.as_bytes());
        b.u8(SG_INDEX_TYPES);
        b.u32(1);
        b.u8(IDX_VERTICES | IDX_TEXCOORDS_0);
    };
    // strip of 4 vertices -> 2 triangles
    face(&mut b, SG_TRIANGLE_STRIPS, "Strip");
    b.u32(16);
    for i in 0u16..4 {
        b.u16(i);
        b.u16(0);
    }
    // fan of 4 vertices -> 2 triangles
    face(&mut b, SG_TRIANGLE_FANS, "Fan");
    b.u32(16);
    for i in 0u16..4 {
        b.u16(i);
        b.u16(0);
    }
    let btg = Btg::parse(&b.0).unwrap();
    let scene = btg.scene(None).unwrap();
    assert_eq!(scene.triangle_count(), 4);
    let by = |n: &str| {
        scene
            .meshes
            .iter()
            .find(|m| m.material.name == n)
            .unwrap()
            .triangle_count()
    };
    assert_eq!(by("Strip"), 2);
    assert_eq!(by("Fan"), 2);
}

#[test]
fn a_bad_magic_or_truncated_file_is_an_error_not_a_panic() {
    assert!(Btg::parse(b"not a btg file").is_err());
    let mut b = Buf(Vec::new());
    b.u32(0x5347_0007);
    b.u32(0);
    b.u16(1);
    // claim a bounding sphere but truncate before its bytes
    b.header(SG_BOUNDING_SPHERE, 0, 1);
    b.u32(999);
    assert!(Btg::parse(&b.0).is_err());
}

#[test]
fn a_gzipped_tile_is_read_through_the_same_path() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("fgbtg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.btg.gz");
    let mut enc = flate2::write::GzEncoder::new(
        std::fs::File::create(&path).unwrap(),
        flate2::Compression::fast(),
    );
    enc.write_all(&synthetic_v7()).unwrap();
    enc.finish().unwrap();
    let btg = Btg::read(&path).unwrap();
    assert_eq!(btg.nodes.len(), 3);
    assert_eq!(btg.scene(None).unwrap().triangle_count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Differential check against SimGear's `decode_binobj` + the OBJ parser on
/// a real TerraSync tile. Ignored by default (needs an external tree):
///   DECODE=... LOWI_BTG=... cargo test -p fg-assets -- --ignored btg
#[test]
#[ignore]
fn lowi_matches_decode_binobj_native() {
    let decode = std::env::var("DECODE").expect("DECODE=path/to/decode_binobj");
    let tile = std::env::var("BTG").expect("BTG=path/to/tile.btg.gz");
    let out = std::process::Command::new(decode)
        .arg(&tile)
        .output()
        .unwrap();
    assert!(out.status.success());
    let obj_text = String::from_utf8(out.stdout).unwrap();
    let from_obj = obj::parse(&obj_text).unwrap();
    let from_btg = Btg::read(&tile).unwrap().scene(None).unwrap();
    assert_eq!(from_obj.meshes.len(), from_btg.meshes.len());
    // `decode_binobj` prints %.5f: a couple of sliver triangles round to
    // zero area in one path and not in the other (LOWI: 15031 vs 15029).
    let d = from_obj
        .triangle_count()
        .abs_diff(from_btg.triangle_count());
    assert!(
        d <= 4,
        "triangoli: OBJ {} vs BTG {}",
        from_obj.triangle_count(),
        from_btg.triangle_count()
    );
    let names = |s: &Scene| {
        let mut v: Vec<_> = s.meshes.iter().map(|m| m.material.name.clone()).collect();
        v.sort();
        v
    };
    assert_eq!(names(&from_obj), names(&from_btg));
    for (a, b) in from_obj.meshes.iter().zip(&from_btg.meshes) {
        assert!((a.bounds().min.x - b.bounds().min.x).abs() < 2e-3);
        assert!((a.bounds().max.z - b.bounds().max.z).abs() < 2e-3);
        // Normals/UVs must match too (the OBJ has %.5f rounding).
        for (p, q) in a.normals.iter().zip(&b.normals) {
            for k in 0..3 {
                assert!((p[k] - q[k]).abs() < 2e-2, "normal {p:?} vs {q:?}");
            }
        }
        for (p, q) in a.uvs.iter().zip(&b.uvs) {
            for k in 0..2 {
                assert!((p[k] - q[k]).abs() < 2e-3, "uv {p:?} vs {q:?}");
            }
        }
    }
}
