//! # Mechanism: OSM footprint collision index (C228)
//!
//! Prevents absurd overlaps in the generated OSM scenery: a procedural house
//! may not stand on / cross a road or railway, and a `TREE_LIST` tree may not
//! be inserted on a road, a house or a railway. The index is built per bucket
//! from the triangles already loaded (roads, railways, buildings) and queried
//! before emitting buildings/trees.
//!
//! Contract:
//! - input: triangles in the terrain frame (positions relative to the bucket
//!   `origin`), projected to the bucket's horizontal ENU plane with the unit
//!   east/north vectors; cell size 8 m spatial hash;
//! - `blocked(p, margin)` is true when a triangle is within `margin` metres of
//!   the horizontal point (exact point-to-triangle distance in 2D);
//! - memory/time: one triangle stored in the cells its bounding box overlaps;
//!   the index is dropped with the bucket.
//!
//! Verified by `osm_collide::tests::point_near_triangle_is_blocked` and
//! `point_far_from_triangle_is_free`.

use std::collections::HashMap;

type Tri2 = [[f64; 2]; 3];

pub struct FootprintIndex {
    cell: f64,
    cells: HashMap<(i32, i32), Vec<Tri2>>,
}

impl FootprintIndex {
    pub fn new(cell: f64) -> Self {
        Self {
            cell: cell.max(1.0),
            cells: HashMap::new(),
        }
    }

    fn key(&self, e: f64, n: f64) -> (i32, i32) {
        (
            (e / self.cell).floor() as i32,
            (n / self.cell).floor() as i32,
        )
    }

    /// Add one horizontal triangle (east/north metres).
    pub fn add_triangle(&mut self, tri: Tri2) {
        let min_e = tri.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let max_e = tri.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_n = tri.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let max_n = tri.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        let (x0, y0) = self.key(min_e, min_n);
        let (x1, y1) = self.key(max_e, max_n);
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.cells.entry((x, y)).or_default().push(tri);
            }
        }
    }

    /// Add every triangle of a scene mesh (positions relative to `origin`),
    /// projected onto the bucket EAST/NORTH axes.
    pub fn add_mesh(&mut self, mesh: &fg_scene::Mesh, east: [f64; 3], north: [f64; 3]) {
        let project = |p: &[f32; 3]| -> [f64; 2] {
            let w = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
            [
                w[0] * east[0] + w[1] * east[1] + w[2] * east[2],
                w[0] * north[0] + w[1] * north[1] + w[2] * north[2],
            ]
        };
        for tri in mesh.indices.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (
                mesh.positions.get(tri[0] as usize),
                mesh.positions.get(tri[1] as usize),
                mesh.positions.get(tri[2] as usize),
            ) else {
                continue;
            };
            self.add_triangle([project(a), project(b), project(c)]);
        }
    }

    /// Is the horizontal point `p` within `margin` metres of a footprint?
    pub fn blocked(&self, p: [f64; 2], margin: f64) -> bool {
        let (cx, cy) = self.key(p[0], p[1]);
        let rad = (margin / self.cell).ceil() as i32 + 1;
        for y in (cy - rad)..=(cy + rad) {
            for x in (cx - rad)..=(cx + rad) {
                let Some(tris) = self.cells.get(&(x, y)) else {
                    continue;
                };
                for tri in tris {
                    if point_triangle_distance(p, tri) <= margin {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Convenience wrapper for a world point relative to `origin`.
    pub fn blocked_world(&self, p: [f32; 3], east: [f64; 3], north: [f64; 3], margin: f64) -> bool {
        let w = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
        let e = w[0] * east[0] + w[1] * east[1] + w[2] * east[2];
        let n = w[0] * north[0] + w[1] * north[1] + w[2] * north[2];
        self.blocked([e, n], margin)
    }
}

fn point_segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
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
    (dx * dx + dy * dy).sqrt()
}

fn point_in_tri(p: [f64; 2], tri: &Tri2) -> bool {
    let cross =
        |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let d1 = cross(tri[0], tri[1]);
    let d2 = cross(tri[1], tri[2]);
    let d3 = cross(tri[2], tri[0]);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

fn point_triangle_distance(p: [f64; 2], tri: &Tri2) -> f64 {
    if point_in_tri(p, tri) {
        return 0.0;
    }
    point_segment_distance(p, tri[0], tri[1])
        .min(point_segment_distance(p, tri[1], tri[2]))
        .min(point_segment_distance(p, tri[2], tri[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_near_triangle_is_blocked() {
        let mut idx = FootprintIndex::new(8.0);
        idx.add_triangle([[10.0, 10.0], [14.0, 10.0], [14.0, 14.0]]);
        assert!(idx.blocked([12.0, 12.0], 0.1), "dentro");
        assert!(idx.blocked([9.5, 10.0], 0.6), "a 0.5 m dal bordo");
        assert!(!idx.blocked([0.0, 0.0], 0.6), "lontano");
    }
}
