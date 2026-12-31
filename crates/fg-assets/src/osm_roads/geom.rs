//! Geometry helpers for the road cleanup task (C226).
//!
//! Pure functions: raw AC3D road parsing, ENU transform, per-ribbon boundary
//! loops and end-cap detection, 2D quad distance and convex hull. Kept apart
//! from `osm_roads.rs` to respect the 700-line file limit (ADR 0004 §3).

use std::collections::{HashMap, HashSet};

use fg_scene::{Blend, Material, Mesh};

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub components: usize,
    pub caps: usize,
    pub seams: usize,
    pub junctions: usize,
    pub patch_tris: usize,
    pub marking_quads: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Cap {
    pub(super) center: [f64; 3],
    pub(super) a: [f64; 3],
    pub(super) b: [f64; 3],
    pub(super) dir: [f64; 3],
    pub(super) width: f64,
    pub(super) comps: Vec<usize>,
}

pub(super) type P3 = [f64; 3];

pub(super) fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(super) fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(super) fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(super) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(super) fn hlen(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}
pub(super) fn hnorm(a: P3) -> P3 {
    let l = hlen(a);
    if l < 1e-9 {
        [0.0, 0.0, 0.0]
    } else {
        [a[0] / l, a[1] / l, a[2] / l]
    }
}

pub(super) struct AcRoad {
    pub(super) verts: Vec<P3>,
    pub(super) quads: Vec<[u32; 4]>,
    pub(super) uvs: Vec<[[f32; 2]; 4]>,
}

/// Parse raw AC3D positions and 4-ref surfaces (the road AC format).
pub(super) fn parse_ac_quads(text: &str) -> Option<AcRoad> {
    let lines: Vec<&str> = text.lines().collect();
    let ni = lines
        .iter()
        .position(|l| l.trim_start().starts_with("numvert "))?;
    let n: usize = lines[ni].split_whitespace().nth(1)?.parse().ok()?;
    let mut verts = Vec::with_capacity(n);
    for line in lines.get(ni + 1..ni + 1 + n)? {
        let mut it = line.split_whitespace();
        let x: f64 = it.next()?.parse().ok()?;
        let y: f64 = it.next()?.parse().ok()?;
        let z: f64 = it.next()?.parse().ok()?;
        verts.push([x, y, z]);
    }
    let si = lines
        .iter()
        .position(|l| l.trim_start().starts_with("numsurf "))?;
    let mut quads = Vec::new();
    let mut uvs = Vec::new();
    let mut i = si + 1;
    while i < lines.len() {
        let l = lines[i].trim();
        if l.starts_with("SURF ") || l == "SURF" {
            if i + 2 >= lines.len() {
                break;
            }
            let refs: usize = lines[i + 2]
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if refs == 4 && i + 6 < lines.len() {
                let mut q = [0u32; 4];
                let mut uv = [[0.0f32; 2]; 4];
                let mut ok = true;
                for k in 0..4 {
                    let mut it = lines[i + 3 + k].split_whitespace();
                    match (
                        it.next().and_then(|s| s.parse::<u32>().ok()),
                        it.next().and_then(|s| s.parse::<f32>().ok()),
                        it.next().and_then(|s| s.parse::<f32>().ok()),
                    ) {
                        (Some(idx), Some(u), Some(v)) => {
                            q[k] = idx;
                            uv[k] = [u, v];
                        }
                        _ => ok = false,
                    }
                }
                if ok {
                    quads.push(q);
                    uvs.push(uv);
                }
            }
            i += 3 + refs;
        } else {
            i += 1;
        }
    }
    Some(AcRoad { verts, quads, uvs })
}

/// Transform raw AC3D coordinates into the bucket ENU frame (metres).
pub(super) fn to_enu(
    raw: [f64; 3],
    anchor: [f64; 3], // geodetic lat, lon, elev
    origin: [f64; 3],
    ref_basis: ([f64; 3], [f64; 3], [f64; 3]),
) -> P3 {
    let base = fg_scene::geo::geod_to_ecef(anchor[0], anchor[1], anchor[2]);
    let (east, north, up) = fg_scene::geo::enu_basis(anchor[0], anchor[1]);
    let t = [
        base[0] - origin[0],
        base[1] - origin[1],
        base[2] - origin[2],
    ];
    // raw AC3D (x south, y up, z = -east) -> ECEF offset in the anchor frame.
    let rx = raw[0];
    let ry = raw[1];
    let rz = raw[2];
    let w = [
        t[0] - north[0] * rx + east[0] * (-rz) + up[0] * ry,
        t[1] - north[1] * rx + east[1] * (-rz) + up[1] * ry,
        t[2] - north[2] * rx + east[2] * (-rz) + up[2] * ry,
    ];
    let (e0, n0, u0) = ref_basis;
    [dot(w, e0), dot(w, n0), dot(w, u0)]
}

pub(super) fn from_enu(p: P3, ref_basis: ([f64; 3], [f64; 3], [f64; 3])) -> [f32; 3] {
    let (e0, n0, u0) = ref_basis;
    [
        (e0[0] * p[0] + n0[0] * p[1] + u0[0] * p[2]) as f32,
        (e0[1] * p[0] + n0[1] * p[1] + u0[1] * p[2]) as f32,
        (e0[2] * p[0] + n0[2] * p[1] + u0[2] * p[2]) as f32,
    ]
}

/// Connected component (one road ribbon) of a quad mesh.
/// Taubin smoothing along the road grid (lambda=0.45, mu=-0.47, two passes):
/// bends become softer without shrinking the carriageway width; the grid
/// corners (degree 2) stay pinned so the ends and UVs remain aligned.
pub(super) fn smooth_positions(verts: &[P3], quads: &[[u32; 4]]) -> Vec<P3> {
    let n = verts.len();
    let mut neighbors: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    for q in quads {
        for k in 0..4 {
            let a = q[k] as usize;
            let b = q[(k + 1) % 4] as usize;
            if a < n && b < n {
                neighbors[a].insert(b as u32);
                neighbors[b].insert(a as u32);
            }
        }
    }
    let mut p = verts.to_vec();
    for _ in 0..2 {
        for lambda in [0.45_f64, -0.47_f64] {
            let old = p.clone();
            for i in 0..n {
                if neighbors[i].len() <= 2 || neighbors[i].is_empty() {
                    continue;
                }
                let mut avg = [0.0; 3];
                for &j in &neighbors[i] {
                    avg = add(avg, old[j as usize]);
                }
                avg = scale(avg, 1.0 / neighbors[i].len() as f64);
                p[i] = add(scale(old[i], 1.0 - lambda), scale(avg, lambda));
            }
        }
    }
    p
}

pub(super) struct Ribbon {
    pub(super) boundary: Vec<P3>,
    pub(super) caps: Vec<([usize; 2], P3)>, // corner indices into boundary + midpoint
}

pub(super) fn find_ribbon(verts: &[P3], quads: &[[u32; 4]], qis: &[usize]) -> Option<Ribbon> {
    let mut edge_count: HashMap<(u32, u32), u32> = HashMap::new();
    let mut neighbors: HashMap<u32, HashSet<u32>> = HashMap::new();
    for &qi in qis {
        let q = quads[qi];
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            let key = if a < b { (a, b) } else { (b, a) };
            *edge_count.entry(key).or_default() += 1;
            neighbors.entry(a).or_default().insert(b);
            neighbors.entry(b).or_default().insert(a);
        }
    }
    let mut adj: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&(a, b), &c) in &edge_count {
        if c == 1 {
            adj.entry(a).or_default().push(b);
            adj.entry(b).or_default().push(a);
        }
    }
    if adj.len() < 4 {
        return None;
    }
    // Walk boundary loops; keep the longest.
    let mut seen: HashSet<u32> = HashSet::new();
    let mut best: Vec<P3> = Vec::new();
    let mut best_ids: Vec<u32> = Vec::new();
    for &start in adj.keys() {
        if seen.contains(&start) {
            continue;
        }
        let mut loop_pts = Vec::new();
        let mut loop_ids = Vec::new();
        let mut prev: Option<u32> = None;
        let mut cur = start;
        loop {
            if !seen.insert(cur) {
                break;
            }
            loop_pts.push(verts[cur as usize]);
            loop_ids.push(cur);
            let nexts = &adj[&cur];
            let Some(&nxt) = nexts.iter().find(|&&n| Some(n) != prev) else {
                break;
            };
            if nxt == start {
                break;
            }
            prev = Some(cur);
            cur = nxt;
            if loop_pts.len() > 20_000 {
                return None;
            }
        }
        if loop_pts.len() > best.len() {
            best = loop_pts;
            best_ids = loop_ids;
        }
    }
    if best.len() < 4 {
        return None;
    }
    let n = best.len();
    // Grid corners are the boundary vertices with exactly two unique
    // neighbours (degree 2); interior/side grid vertices have 3 or 4. Using
    // degrees is robust on curved ribbons and stepped sidewalks where the
    // turning-angle heuristic also finds curb corners.
    let mut corners: Vec<usize> = best_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| neighbors.get(id).map_or(0, HashSet::len) == 2)
        .map(|(i, _)| i)
        .collect();
    if corners.len() != 4 {
        // Fallback for non-grid ribbons: sharp turns along the boundary.
        corners.clear();
        for i in 0..n {
            let a = best[(i + n - 1) % n];
            let b = best[i];
            let c = best[(i + 1) % n];
            let v1 = hnorm(sub(b, a));
            let v2 = hnorm(sub(c, b));
            if hlen(sub(b, a)) < 1e-6 || hlen(sub(c, b)) < 1e-6 {
                continue;
            }
            let cross = v1[0] * v2[1] - v1[1] * v2[0];
            let dot_v = v1[0] * v2[0] + v1[1] * v2[1];
            let angle = cross.atan2(dot_v).abs();
            if angle > 35.0_f64.to_radians() {
                corners.push(i);
            }
        }
    }
    // Consecutive duplicate corners (tiny segments) are collapsed.
    corners.dedup();
    if corners.len() < 4 {
        return None;
    }
    // Arcs between consecutive corners; end-cap arcs have parallel side
    // tangents perpendicular to the cap vector. Side arcs satisfy the same
    // perpendicularity on a rectangle, so keep the two shortest candidates
    // (the caps are the cross-sections, narrower than the way is long).
    let mut candidates: Vec<([usize; 2], P3, f64)> = Vec::new();
    for ci in 0..corners.len() {
        let i0 = corners[ci];
        let i1 = corners[(ci + 1) % corners.len()];
        let mut pts = Vec::new();
        let mut i = i0;
        loop {
            pts.push(best[i]);
            if i == i1 {
                break;
            }
            i = (i + 1) % n;
            if pts.len() > n {
                break;
            }
        }
        if pts.len() < 2 {
            continue;
        }
        let cap_vec = sub(*pts.last().unwrap(), pts[0]);
        let cap_len = hlen(cap_vec);
        if cap_len < 0.5 || cap_len > 60.0 {
            continue;
        }
        let before = sub(best[i0], best[(i0 + n - 1) % n]);
        let after = sub(best[(i1 + 1) % n], best[i1]);
        let bv = hnorm(before);
        let av = hnorm(after);
        let parallel = dot(bv, av).abs();
        let perp = hnorm(cap_vec);
        let cap_perp = har_dot(perp, bv).abs().max(har_dot(perp, av).abs());
        if parallel > 0.7 && cap_perp < 0.45 {
            let mid = scale(add(pts[0], *pts.last().unwrap()), 0.5);
            candidates.push(([i0, i1], mid, cap_len));
        }
    }
    candidates.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    let caps: Vec<([usize; 2], P3)> = candidates
        .into_iter()
        .take(2)
        .map(|(idx, mid, _)| (idx, mid))
        .collect();
    Some(Ribbon {
        boundary: best,
        caps,
    })
}

pub(super) fn har_dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// Is the horizontal point `p` inside the quad footprint?
pub(super) fn point_in_quad(p: P3, q: &[P3; 4]) -> bool {
    let mut inside = false;
    let mut j = 3;
    for i in 0..4 {
        let (xi, yi) = (q[i][0], q[i][1]);
        let (xj, yj) = (q[j][0], q[j][1]);
        if ((yi > p[1]) != (yj > p[1])) && (p[0] < (xj - xi) * (p[1] - yi) / (yj - yi + 1e-30) + xi)
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Nearest horizontal distance from `p` to a quad (projected on the plane).
pub(super) fn quad_distance(p: P3, q: &[P3; 4]) -> f64 {
    // Inside test via winding of the four edges in horizontal projection.
    let mut inside = false;
    let mut j = 3;
    for i in 0..4 {
        let (xi, yi) = (q[i][0], q[i][1]);
        let (xj, yj) = (q[j][0], q[j][1]);
        if ((yi > p[1]) != (yj > p[1])) && (p[0] < (xj - xi) * (p[1] - yi) / (yj - yi + 1e-30) + xi)
        {
            inside = !inside;
        }
        j = i;
    }
    if inside {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let ab = [b[0] - a[0], b[1] - a[1]];
        let ap = [p[0] - a[0], p[1] - a[1]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1];
        let t = if l2 > 1e-12 {
            ((ap[0] * ab[0] + ap[1] * ab[1]) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = ap[0] - ab[0] * t;
        let dy = ap[1] - ab[1] * t;
        best = best.min((dx * dx + dy * dy).sqrt());
    }
    best
}

pub(super) fn convex_hull(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut lower: Vec<(f64, f64)> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], *lower.last().unwrap(), p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(f64, f64)> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], *upper.last().unwrap(), p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

pub(super) fn strip_mesh(name: &str, mat: Material, build: impl FnOnce(&mut Mesh)) -> Mesh {
    let mut m = Mesh {
        name: name.to_string(),
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        indices: Vec::new(),
        material: mat,
        texture: None,
        blend: Blend::Opaque,
        casts_shadow: false,
        wrap: true,
        double_sided: true,
        night_color: Vec::new(),
    };
    build(&mut m);
    m
}

/// Normalise a road AC file name (`..._3138128r42.ac` / `..._3138128rr42.ac`)
/// to the chunk key (`313812842`) so DETAILED/ROUGH variants pair up.
pub(super) fn road_chunk_key(name: &str) -> String {
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_end_matches(".ac");
    let tail = stem.rsplit('_').next().unwrap_or(stem);
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = tail[digits.len()..].trim_start_matches('r');
    format!("{digits}{rest}")
}
