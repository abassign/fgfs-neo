//! # Mechanism: road-network cleanup task (`Roads/` layer, C226)
//!
//! The TerraSync `Roads/` layer is a **separate OSM layer** made of baked AC3D
//! ribbons (`OBJECT_ROAD_DETAILED/ROUGH`). Each OSM way is its own ribbon and
//! stops at the junction node: at intersections the ribbons leave gaps and
//! sharp cuts, and there is no horizontal signage. FlightGear's own generator
//! (`osm2city`) produces those ribbons per way; the newer `LINE_FEATURE_LIST`
//! pipeline likewise extrudes each way independently (`VPBLineFeatureRenderer`).
//!
//! This task reads the road layer **as a network**, reconstructs each ribbon's
//! two end cross-sections from its quad mesh (boundary loop + sharp-corner cap
//! arcs), finds junctions and collinear seams, and emits:
//! - asphalt patches filling the junction cores and the seams between ways
//!   (convex hull of the approaching caps, 4 cm above the ribbons);
//! - horizontal signage on every junction approach: stop line + zebra crossing
//!   (white quads, 8 cm above the road, no shadows).
//!
//! Contract:
//! - input: the Roads bucket STG text, its directory, terrain-frame ECEF
//!   `origin`, the detail level (`*_DETAILED` vs `*_ROUGH`);
//! - output: overlay meshes (`osm_roads_cleanup` asphalt, `osm_road_markings`
//!   white paint) in the same frame as the road AC meshes; statistics returned
//!   for the log. A missing/unreadable AC file is skipped, never fatal;
//! - invariants: components without exactly two cap arcs are left untouched;
//!   markings only on legs that meet another road or another way; all geometry
//!   uses the axis convention verified for AC3D (raw X=south, Y=up, Z=-east);
//! - tests: `two_roads_meeting_in_a_t_junction_get_a_patch_and_markings`,
//!   `a_collinear_seam_is_bridged_without_crosswalk`, `isolated_road_is_untouched`;
//! - not supported: curved-cap roads whose boundary has extra corner arcs,
//!   lane arrows / traffic lights / road-name signs, intersection LOD.

mod geom;
use std::collections::HashMap;
use std::path::Path;

use fg_scene::{Material, Mesh};
pub use geom::Stats;
use geom::*;

/// Horizontal cell size for the quad spatial index (metres).
const GRID_M: f64 = 20.0;
/// Maximum distance from an end cap to another road's surface for a junction.
const JOIN_RADIUS_M: f64 = 8.0;
/// Max distance between two end caps to be the same junction cluster.
const CLUSTER_M: f64 = 22.0;
/// Max gap between collinear ribbons to be bridged as a seam.
const SEAM_M: f64 = 12.0;
/// C227: raised 30 cm with a trapezoid embankment (30 cm out, 40 cm down).
const ROAD_LIFT_M: f64 = 0.30;
const SKIRT_OUT_M: f64 = 0.30;
const SKIRT_DOWN_M: f64 = 0.40;

/// Analyse the roads of one bucket and emit junction patches + markings.
pub fn process(
    stg: &str,
    dir: &Path,
    origin: [f64; 3],
    detailed: bool,
    texture: Option<&Path>,
) -> (Vec<Mesh>, Stats) {
    let mut ref_basis: Option<([f64; 3], [f64; 3], [f64; 3])> = None;
    let mut ribbon_caps: Vec<Vec<Cap>> = Vec::new();
    let mut boundaries: Vec<Vec<P3>> = Vec::new();
    let mut base_meshes: Vec<Mesh> = Vec::new();
    let mut comp_quads: Vec<Vec<[P3; 4]>> = Vec::new();
    let mut stats = Stats::default();

    // C228: some chunks exist only in the ROUGH files (e.g. 3138128 r42 near
    // LOWI); choose the requested detail level per chunk and fall back to the
    // other variant when it is the only one present.
    let mut chosen: HashMap<String, (bool, String, f64, f64, f64)> = HashMap::new();
    for line in stg.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut it = line.split_whitespace();
        let (Some(tok), Some(name)) = (it.next(), it.next()) else {
            continue;
        };
        let is_detail = match tok {
            "OBJECT_ROAD_DETAILED" => true,
            "OBJECT_ROAD_ROUGH" => false,
            _ => continue,
        };
        let num = |v: Option<&str>| v.and_then(|s| s.parse::<f64>().ok());
        let (Some(lon), Some(lat), Some(elev)) = (num(it.next()), num(it.next()), num(it.next()))
        else {
            continue;
        };
        let key = road_chunk_key(name);
        let want = is_detail == detailed;
        let entry = (is_detail, name.to_string(), lon, lat, elev);
        match chosen.get(&key) {
            Some((old_detail, ..)) if *old_detail == detailed || !want => {}
            _ => {
                chosen.insert(key, entry);
            }
        }
    }
    let mut ordered: Vec<_> = chosen.into_iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, (_, name, lon, lat, elev)) in ordered {
        let anchor = [lat, lon, elev];
        let basis = ref_basis.get_or_insert_with(|| fg_scene::geo::enu_basis(lat, lon));
        let path = dir.join(&name);
        let Ok(text) = crate::scenery::read_maybe_gz(&path) else {
            continue;
        };
        let Some(ac) = parse_ac_quads(&text) else {
            continue;
        };
        let verts: Vec<P3> = ac
            .verts
            .iter()
            .map(|&v| to_enu(v, anchor, origin, *basis))
            .collect();
        // Smooth the road grid (C227) and emit the raised road surface with
        // its original atlas UVs (V flipped like the AC3D loader).
        let smoothed = smooth_positions(&verts, &ac.quads);
        let road_mat = Material {
            name: "OSMRoadSurface".into(),
            diffuse: if texture.is_some() {
                [1.0, 1.0, 1.0]
            } else {
                [0.36, 0.36, 0.38]
            },
            ambient: [0.5, 0.5, 0.5],
            ..Default::default()
        };
        let mut bm = strip_mesh("osm_road_surface", road_mat, |_| {});
        bm.texture = texture.map(Path::to_path_buf);
        bm.double_sided = true;
        let up_world = from_enu([0.0, 0.0, 1.0], *basis);
        for (qi, q) in ac.quads.iter().enumerate() {
            let uv = ac.uvs.get(qi).copied().unwrap_or([[0.0; 2]; 4]);
            let base = bm.positions.len() as u32;
            for (k, &vi) in q.iter().enumerate() {
                let p = smoothed[vi as usize];
                bm.positions
                    .push(from_enu([p[0], p[1], p[2] + ROAD_LIFT_M], *basis));
                bm.normals.push(up_world);
                bm.uvs.push([uv[k][0], 1.0 - uv[k][1]]);
            }
            bm.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        if !bm.indices.is_empty() {
            base_meshes.push(bm);
        }
        // Connected components of the quad graph.
        let n = verts.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(parent: &mut [usize], x: usize) -> usize {
            if parent[x] != x {
                let p = parent[x];
                parent[x] = find(parent, p);
            }
            parent[x]
        }
        for q in &ac.quads {
            let r0 = find(&mut parent, q[0] as usize);
            for &v in &q[1..] {
                let rv = find(&mut parent, v as usize);
                parent[rv] = r0;
            }
        }
        let mut comps: HashMap<usize, Vec<usize>> = HashMap::new();
        for (qi, q) in ac.quads.iter().enumerate() {
            let r = find(&mut parent, q[0] as usize);
            comps.entry(r).or_default().push(qi);
        }
        for qis in comps.values() {
            let Some(ribbon) = find_ribbon(&verts, &ac.quads, qis) else {
                continue;
            };
            boundaries.push(ribbon.boundary.clone());
            if ribbon.caps.len() != 2 {
                stats.components += 1;
                continue;
            }
            let id = ribbon_caps.len();
            let mut caps = Vec::new();
            for (ci, idx) in ribbon.caps.iter().enumerate() {
                let other = &ribbon.caps[1 - ci].1;
                let center = idx.1;
                let a = ribbon.boundary[idx.0[0]];
                let b = ribbon.boundary[idx.0[1]];
                let width = hlen(sub(b, a));
                // Local outward normal of the cap (perpendicular to the cap
                // edge), oriented away from the ribbon's other end.
                let edge = sub(b, a);
                let perp = hnorm([edge[1], -edge[0], 0.0]);
                let away = sub(center, *other);
                let dir_out = if har_dot(perp, away) >= 0.0 {
                    perp
                } else {
                    [-perp[0], -perp[1], 0.0]
                };
                caps.push(Cap {
                    center,
                    a,
                    b,
                    dir: dir_out,
                    width,
                    comps: vec![id],
                });
            }
            // Store quads of this ribbon for proximity queries.
            let q4: Vec<[P3; 4]> = qis
                .iter()
                .map(|&qi| {
                    let q = ac.quads[qi];
                    [
                        verts[q[0] as usize],
                        verts[q[1] as usize],
                        verts[q[2] as usize],
                        verts[q[3] as usize],
                    ]
                })
                .collect();
            comp_quads.push(q4);
            stats.components += 1;
            stats.caps += caps.len();
            // Attach caps to a side table indexed by ribbon.
            ribbon_caps.push(caps);
        }
    }
    // Trapezoid embankment along every ribbon boundary (C227): top at the
    // raised road edge, bottom 30 cm outward and 40 cm down.
    if !boundaries.is_empty() {
        let basis = ref_basis.unwrap_or(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]));
        let road_mat = Material {
            name: "OSMRoadEmbankment".into(),
            diffuse: if texture.is_some() {
                [0.85, 0.85, 0.85]
            } else {
                [0.30, 0.30, 0.32]
            },
            ambient: [0.45, 0.45, 0.45],
            ..Default::default()
        };
        let mut sm = strip_mesh("osm_roads_embankment", road_mat, |_| {});
        sm.texture = texture.map(Path::to_path_buf);
        sm.double_sided = true;
        for loop_pts in &boundaries {
            let n = loop_pts.len();
            if n < 3 {
                continue;
            }
            let mut area = 0.0;
            for i in 0..n {
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % n];
                area += a[0] * b[1] - b[0] * a[1];
            }
            for i in 0..n {
                let a = loop_pts[i];
                let b = loop_pts[(i + 1) % n];
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let l = (dx * dx + dy * dy).sqrt();
                if l < 1e-6 {
                    continue;
                }
                let (nx, ny) = if area > 0.0 {
                    (dy / l, -dx / l)
                } else {
                    (-dy / l, dx / l)
                };
                let ta = [a[0], a[1], a[2] + ROAD_LIFT_M];
                let tb = [b[0], b[1], b[2] + ROAD_LIFT_M];
                let ba = [
                    a[0] + nx * SKIRT_OUT_M,
                    a[1] + ny * SKIRT_OUT_M,
                    a[2] - SKIRT_DOWN_M,
                ];
                let bb = [
                    b[0] + nx * SKIRT_OUT_M,
                    b[1] + ny * SKIRT_OUT_M,
                    b[2] - SKIRT_DOWN_M,
                ];
                let normal = from_enu([nx * 0.8, ny * 0.8, 0.6], basis);
                let base = sm.positions.len() as u32;
                for p in [ta, tb, bb, ba] {
                    sm.positions.push(from_enu(p, basis));
                    sm.normals.push(normal);
                    sm.uvs.push([0.18, 0.35]);
                }
                sm.indices
                    .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
        if !sm.indices.is_empty() {
            base_meshes.push(sm);
        }
    }
    if ribbon_caps.is_empty() {
        return (base_meshes, stats);
    }
    // Spatial index of quads by 20 m horizontal cells.
    type QuadGrid = HashMap<(i32, i32), Vec<(usize, [P3; 4])>>;
    let mut grid: QuadGrid = HashMap::new();
    for (ci, qs) in comp_quads.iter().enumerate() {
        for q in qs {
            let cx = ((q[0][0] + q[2][0]) * 0.5 / GRID_M).floor() as i32;
            let cy = ((q[0][1] + q[2][1]) * 0.5 / GRID_M).floor() as i32;
            grid.entry((cx, cy)).or_default().push((ci, *q));
        }
    }
    // Height of the road surface at a horizontal point (quad corners weighted
    // by inverse distance): keeps paint and patches on slopes.
    let surface_z = |x: f64, y: f64| -> Option<f64> {
        let cx = (x / GRID_M).floor() as i32;
        let cy = (y / GRID_M).floor() as i32;
        let p = [x, y, 0.0];
        let mut best: Option<(f64, f64)> = None;
        for gy in (cy - 1)..=(cy + 1) {
            for gx in (cx - 1)..=(cx + 1) {
                let Some(list) = grid.get(&(gx, gy)) else {
                    continue;
                };
                for (_, q) in list {
                    if point_in_quad(p, q) {
                        let mut wsum = 0.0;
                        let mut zsum = 0.0;
                        for v in q {
                            let d2 = (v[0] - x).powi(2) + (v[1] - y).powi(2) + 0.05;
                            let w = 1.0 / d2;
                            wsum += w;
                            zsum += w * v[2];
                        }
                        return Some(zsum / wsum);
                    }
                }
                for (_, q) in list {
                    let mid = scale(add(add(q[0], q[1]), add(q[2], q[3])), 0.25);
                    let d2 = (mid[0] - x).powi(2) + (mid[1] - y).powi(2);
                    if best.is_none_or(|(b, _)| d2 < b) {
                        best = Some((d2, (q[0][2] + q[1][2] + q[2][2] + q[3][2]) * 0.25));
                    }
                }
            }
        }
        best.map(|(_, z)| z)
    };
    let nearest_other = |p: P3, own: &[usize]| -> Option<(f64, P3)> {
        let cx = (p[0] / GRID_M).floor() as i32;
        let cy = (p[1] / GRID_M).floor() as i32;
        let rad = (JOIN_RADIUS_M / GRID_M).ceil() as i32 + 1;
        let mut best: Option<(f64, P3)> = None;
        for gy in (cy - rad)..=(cy + rad) {
            for gx in (cx - rad)..=(cx + rad) {
                let Some(list) = grid.get(&(gx, gy)) else {
                    continue;
                };
                for &(ci, q) in list {
                    if own.contains(&ci) {
                        continue;
                    }
                    let d = quad_distance(p, &q);
                    if d < best.map_or(f64::INFINITY, |b| b.0) {
                        let mid = scale(add(add(q[0], q[1]), add(q[2], q[3])), 0.25);
                        best = Some((d, mid));
                    }
                }
            }
        }
        best.filter(|(d, _)| *d <= JOIN_RADIUS_M)
    };
    // One physical road end is often split into several narrow bands
    // (sidewalk/asphalt/curb); merge caps that share the same station and
    // outward direction into one full-width cross-section before analysing
    // seams and junctions.
    let raw: Vec<Cap> = ribbon_caps.iter().flatten().cloned().collect();
    let mut merged: Vec<Cap> = Vec::new();
    let mut used_raw = vec![false; raw.len()];
    for i in 0..raw.len() {
        if used_raw[i] {
            continue;
        }
        used_raw[i] = true;
        let mut group = vec![i];
        let dir_i = hnorm(raw[i].dir);
        let mut k = 0;
        while k < group.len() {
            let cur = &raw[group[k]];
            for j in 0..raw.len() {
                if used_raw[j] {
                    continue;
                }
                let cj = &raw[j];
                if har_dot(hnorm(cur.dir), hnorm(cj.dir)) < 0.7 {
                    continue;
                }
                let diff = sub(cj.center, cur.center);
                let along = har_dot(diff, dir_i).abs();
                let lateral = (hlen(diff).powi(2) - along * along).max(0.0).sqrt();
                if along <= 2.5 && lateral <= 8.0 {
                    used_raw[j] = true;
                    group.push(j);
                }
            }
            k += 1;
        }
        if group.len() == 1 {
            merged.push(raw[i].clone());
            continue;
        }
        let dir: P3 = hnorm(
            group
                .iter()
                .fold([0.0; 3], |acc, &g| add(acc, hnorm(raw[g].dir))),
        );
        let right = [-dir[1], dir[0], 0.0];
        let center = scale(
            group
                .iter()
                .fold([0.0; 3], |acc, &g| add(acc, raw[g].center)),
            1.0 / group.len() as f64,
        );
        let mut lat_min = f64::INFINITY;
        let mut lat_max = f64::NEG_INFINITY;
        let mut zsum = 0.0;
        let mut comps: Vec<usize> = Vec::new();
        for &g in &group {
            for p in [raw[g].a, raw[g].b] {
                let lat = har_dot(sub(p, center), right);
                lat_min = lat_min.min(lat);
                lat_max = lat_max.max(lat);
                zsum += p[2];
            }
            for &c in &raw[g].comps {
                if !comps.contains(&c) {
                    comps.push(c);
                }
            }
        }
        let zc = zsum / (2.0 * group.len() as f64);
        let c3 = [center[0], center[1], zc];
        let a = add(c3, scale(right, lat_min));
        let b = add(c3, scale(right, lat_max));
        merged.push(Cap {
            center: c3,
            a,
            b,
            dir,
            width: (lat_max - lat_min).abs(),
            comps,
        });
    }
    let flat: Vec<(usize, Cap)> = merged.into_iter().map(|c| (c.comps[0], c)).collect();
    // Collinear seams (bridge without signage) vs junction legs.
    let mut seam_quads: Vec<[P3; 4]> = Vec::new();
    let mut seam_kind = vec![false; flat.len()];
    for i in 0..flat.len() {
        if seam_kind[i] {
            continue;
        }
        let (ri, ci) = &flat[i];
        for j in (i + 1)..flat.len() {
            if seam_kind[j] {
                continue;
            }
            let (rj, cj) = &flat[j];
            if ri == rj || ci.comps.iter().any(|c| cj.comps.contains(c)) {
                continue;
            }
            let d = hlen(sub(ci.center, cj.center));
            if d > SEAM_M {
                continue;
            }
            let dirs = har_dot(ci.dir, cj.dir);
            let perp = sub(ci.center, cj.center);
            let along = har_dot(perp, hnorm(ci.dir)).abs();
            let across = (hlen(perp).powi(2) - along * along).max(0.0).sqrt();
            if dirs < -0.4 && across < ci.width.max(cj.width) * 1.2 + 3.0 {
                seam_kind[i] = true;
                seam_kind[j] = true;
                let (a, b) = if along_on(ci, cj) { (ci, cj) } else { (cj, ci) };
                // Pair the corners that are closest so the bridge quad is not
                // twisted (a bow-tie would cover a huge area).
                let d_direct = hlen(sub(a.a, b.a)) + hlen(sub(a.b, b.b));
                let d_swapped = hlen(sub(a.a, b.b)) + hlen(sub(a.b, b.a));
                let bcorners = if d_direct <= d_swapped {
                    [b.a, b.b]
                } else {
                    [b.b, b.a]
                };
                seam_quads.push([a.a, a.b, bcorners[1], bcorners[0]]);
                stats.seams += 1;
                break;
            }
        }
    }
    let mut junction_legs: Vec<Cap> = Vec::new();
    for (i, (ri, ci)) in flat.iter().enumerate() {
        let _ = ri;
        if seam_kind[i] {
            continue;
        }
        if nearest_other(ci.center, &ci.comps).is_some() {
            junction_legs.push(ci.clone());
            continue;
        }
        // Two bare endpoints facing each other but not collinear also meet.
        if flat.iter().enumerate().any(|(j, (rj, cj))| {
            j != i
                && !seam_kind[j]
                && rj != ri
                && hlen(sub(ci.center, cj.center)) <= CLUSTER_M * 0.5
                && har_dot(ci.dir, cj.dir) > -0.5
        }) {
            junction_legs.push(ci.clone());
        }
    }
    // Cluster junction legs.
    let mut used = vec![false; junction_legs.len()];
    let mut clusters: Vec<Vec<Cap>> = Vec::new();
    for i in 0..junction_legs.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut group = vec![junction_legs[i].clone()];
        let mut k = 0;
        while k < group.len() {
            let base = group[k].center;
            for j in 0..junction_legs.len() {
                if !used[j] && hlen(sub(base, junction_legs[j].center)) <= CLUSTER_M {
                    used[j] = true;
                    group.push(junction_legs[j].clone());
                }
            }
            k += 1;
        }
        clusters.push(group);
    }
    stats.junctions = clusters.len();
    let mut patch_tris: Vec<[P3; 3]> = Vec::new();
    let mut mark_quads: Vec<[P3; 4]> = Vec::new();
    // Seam bridges.
    for q in seam_quads {
        let qq = q.map(|p| {
            let z = surface_z(p[0], p[1]).unwrap_or(p[2]) + ROAD_LIFT_M + 0.04;
            [p[0], p[1], z]
        });
        patch_tris.push([qq[0], qq[1], qq[2]]);
        patch_tris.push([qq[0], qq[2], qq[3]]);
    }
    for group in &clusters {
        // Extend every leg towards the nearest other road (or cluster centre).
        let mut pts: Vec<(P3, f64)> = Vec::new(); // (point, elevation)
        let mut centroid = [0.0; 3];
        for leg in group {
            let ext = {
                let target = nearest_other(leg.center, &leg.comps);
                let d = target.as_ref().map_or(6.0, |t| t.0);
                (d + 2.5 + leg.width * 0.25).clamp(3.0, 16.0)
            };
            let a2 = add(leg.a, scale(leg.dir, ext));
            let b2 = add(leg.b, scale(leg.dir, ext));
            let up = leg.center[2] + 0.04;
            for p in [leg.a, leg.b, a2, b2] {
                pts.push((p, up));
                centroid = add(centroid, p);
            }
        }
        let c3 = scale(centroid, 1.0 / pts.len() as f64);
        // Convex hull in the horizontal plane.
        let hull = convex_hull(&pts.iter().map(|(p, _)| (p[0], p[1])).collect::<Vec<_>>());
        if hull.len() >= 3 {
            // Recover elevation for hull vertices from the nearest generated point.
            let lift = |p: (f64, f64)| -> P3 {
                if let Some(z) = surface_z(p.0, p.1) {
                    return [p.0, p.1, z + ROAD_LIFT_M + 0.055];
                }
                let mut best = (f64::INFINITY, c3[2] + 0.04);
                for (q, up) in &pts {
                    let d = (q[0] - p.0).powi(2) + (q[1] - p.1).powi(2);
                    if d < best.0 {
                        best = (d, up + ROAD_LIFT_M + 0.04);
                    }
                }
                [p.0, p.1, best.1]
            };
            let center = lift((c3[0], c3[1]));
            for i in 0..hull.len() {
                let a = lift(hull[i]);
                let b = lift(hull[(i + 1) % hull.len()]);
                patch_tris.push([center, a, b]);
            }
            // Horizontal signage on each approaching leg (on the road side).
            for leg in group {
                if leg.width < 4.5 {
                    continue;
                }
                let out = hnorm(leg.dir);
                let right = [-out[1], out[0], 0.0];
                let base = leg.center;
                let lift = |p: P3| -> P3 {
                    let z = surface_z(p[0], p[1]).unwrap_or(p[2]) + ROAD_LIFT_M + 0.08;
                    [p[0], p[1], z]
                };
                let w = leg.width * 0.78;
                // Stop line: 0.35 m thick across the road, 0.8 m before the cap.
                let sc = add(base, scale(out, -0.8));
                let half_t = 0.175;
                let half_w = w * 0.5;
                let e1 = lift(add(add(sc, scale(right, -half_w)), scale(out, -half_t)));
                let e2 = lift(add(add(sc, scale(right, half_w)), scale(out, -half_t)));
                let e3 = lift(add(add(sc, scale(right, half_w)), scale(out, half_t)));
                let e4 = lift(add(add(sc, scale(right, -half_w)), scale(out, half_t)));
                mark_quads.push([e1, e2, e3, e4]);
                // Zebra crossing: stripes 2.4 m long along the road, 0.45 m wide,
                // centred 3.6 m before the cap.
                let zc = add(base, scale(out, -3.6));
                let stripe_w = 0.45;
                let gap = 0.45;
                let step = stripe_w + gap;
                let count = ((w + gap) / step).floor().max(1.0) as usize;
                let total = count as f64 * step - gap;
                for s in 0..count {
                    let lat = -total * 0.5 + s as f64 * step + stripe_w * 0.5;
                    let c = add(zc, scale(right, lat));
                    let a1 = lift(add(add(c, scale(right, -stripe_w * 0.5)), scale(out, -1.2)));
                    let a2 = lift(add(add(c, scale(right, stripe_w * 0.5)), scale(out, -1.2)));
                    let a3 = lift(add(add(c, scale(right, stripe_w * 0.5)), scale(out, 1.2)));
                    let a4 = lift(add(add(c, scale(right, -stripe_w * 0.5)), scale(out, 1.2)));
                    mark_quads.push([a1, a2, a3, a4]);
                }
            }
        }
    }
    let mut out = base_meshes;
    if !patch_tris.is_empty() {
        let basis = ref_basis.unwrap_or(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]));
        let mut mesh = strip_mesh(
            "osm_roads_cleanup",
            Material {
                name: "OSMRoadCleanup".into(),
                diffuse: [1.0, 1.0, 1.0],
                ambient: [0.35, 0.35, 0.35],
                ..Default::default()
            },
            |_| {},
        );
        // Sample the plain asphalt strip of osm2city/roads.png (u 0.125..0.25),
        // so junction patches match the brightness of the road ribbons.
        mesh.texture = texture.map(Path::to_path_buf);
        let normal = from_enu([0.0, 0.0, 1.0], basis);
        for tri in &patch_tris {
            let base = mesh.positions.len() as u32;
            for (i, p) in tri.iter().enumerate() {
                mesh.positions.push(from_enu(*p, basis));
                mesh.normals.push(normal);
                mesh.uvs.push([0.14 + 0.10 * (i as f32) / 2.0, 0.35]);
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
        stats.patch_tris = patch_tris.len();
        out.push(mesh);
    }
    if !mark_quads.is_empty() {
        let basis = ref_basis.unwrap_or(([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]));
        let mut mesh = strip_mesh(
            "osm_road_markings",
            Material {
                name: "OSMRoadMarkings".into(),
                diffuse: [0.92, 0.92, 0.88],
                ambient: [0.55, 0.55, 0.55],
                ..Default::default()
            },
            |_| {},
        );
        let normal = from_enu([0.0, 0.0, 1.0], basis);
        for q in &mark_quads {
            let base = mesh.positions.len() as u32;
            for p in q {
                mesh.positions.push(from_enu(*p, basis));
                mesh.normals.push(normal);
                mesh.uvs.push([0.0, 0.0]);
            }
            mesh.indices
                .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        stats.marking_quads = mark_quads.len();
        out.push(mesh);
    }
    (out, stats)
}

fn along_on(a: &Cap, b: &Cap) -> bool {
    // Which cap is behind the other along the common axis?
    har_dot(sub(b.center, a.center), a.dir) > 0.0
}

#[cfg(test)]
mod tests;
