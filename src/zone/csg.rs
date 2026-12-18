//! Radiant-style brush creation, plane clipping, CSG operations (hollow, subtract),
//! and 2D orthographic view projection helpers (`XY`, `XZ`, `YZ`).

use super::mapsrc::{Brush, Side, NO_ID};
use crate::physics::brush_vertices;

/// 2D orthographic viewport plane matching Radiant conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrthoPlane {
    /// Top view (X right, Y up, looking down -Z).
    XY,
    /// Front view (X right, Z up, looking along Y).
    XZ,
    /// Side view (Y right, Z up, looking along X).
    YZ,
}

impl OrthoPlane {
    pub fn project(self, p: [f64; 3]) -> [f64; 2] {
        match self {
            OrthoPlane::XY => [p[0], p[1]],
            OrthoPlane::XZ => [p[0], p[2]],
            OrthoPlane::YZ => [p[1], p[2]],
        }
    }

    pub fn unproject(self, uv: [f64; 2], depth: f64) -> [f64; 3] {
        match self {
            OrthoPlane::XY => [uv[0], uv[1], depth],
            OrthoPlane::XZ => [uv[0], depth, uv[1]],
            OrthoPlane::YZ => [depth, uv[0], uv[1]],
        }
    }

    pub fn snap(v: f64, grid: f64) -> f64 {
        if grid > 0.0 { (v / grid).round() * grid } else { v }
    }
}

/// Creates a 6-sided axis-aligned brush spanning `[lo, hi]`.
pub fn axis_aligned_brush(lo: [f64; 3], hi: [f64; 3], material: &str) -> Brush {
    Brush {
        sides: vec![
            Side { normal: [1.0, 0.0, 0.0], dist: hi[0], material: material.into() },
            Side { normal: [-1.0, 0.0, 0.0], dist: -lo[0], material: material.into() },
            Side { normal: [0.0, 1.0, 0.0], dist: hi[1], material: material.into() },
            Side { normal: [0.0, -1.0, 0.0], dist: -lo[1], material: material.into() },
            Side { normal: [0.0, 0.0, 1.0], dist: hi[2], material: material.into() },
            Side { normal: [0.0, 0.0, -1.0], dist: -lo[2], material: material.into() },
        ],
        contents: 1,
        id: NO_ID,
    }
}

/// Clips `brush` against the half-space `dot(normal, p) <= dist`.
/// Returns `None` if the clipped brush is empty/degenerate (fewer than 4 vertices).
pub fn clip_brush(brush: &Brush, normal: [f64; 3], dist: f64, material: &str) -> Option<Brush> {
    let mut out = brush.clone();
    out.id = NO_ID;
    let len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if len < 1e-8 {
        return None;
    }
    let n = [normal[0] / len, normal[1] / len, normal[2] / len];
    let d = dist / len;
    // Replace nearly identical coplanar side or append new side
    if let Some(existing) = out.sides.iter_mut().find(|s| {
        let dot = s.normal[0] * n[0] + s.normal[1] * n[1] + s.normal[2] * n[2];
        dot > 0.9999
    }) {
        existing.dist = existing.dist.min(d);
    } else {
        out.sides.push(Side { normal: n, dist: d, material: material.into() });
    }
    let verts = brush_vertices(&out);
    if verts.len() < 4 {
        return None;
    }
    // Reject flat/degenerate 0-thickness slabs whose vertices are coplanar.
    let v0 = verts[0];
    let v1 = verts.iter().copied().find(|v| (*v - v0).length() > 1e-3)?;
    let e1 = v1 - v0;
    let v2 = verts.iter().copied().find(|v| e1.cross(*v - v0).length() > 1e-3)?;
    let nrm = e1.cross(v2 - v0).normalize_or_zero();
    let has_volume = verts.iter().any(|v| (nrm.dot(*v - v0)).abs() > 1e-3);
    if has_volume { Some(out) } else { None }
}

/// Hollows an axis-aligned box brush into 6 wall brushes of `thickness`.
pub fn hollow_brush(brush: &Brush, thickness: f64) -> Vec<Brush> {
    let verts = brush_vertices(brush);
    if verts.len() < 4 || thickness <= 0.0 {
        return vec![brush.clone()];
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for v in &verts {
        let p = [v.x as f64, v.y as f64, v.z as f64];
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let mat = brush.sides.first().map(|s| s.material.as_str()).unwrap_or("caulk");
    let t = thickness;
    if (0..3).any(|i| hi[i] - lo[i] <= 2.0 * t) {
        return vec![brush.clone()];
    }
    vec![
        // Floor & ceiling
        axis_aligned_brush([lo[0], lo[1], lo[2]], [hi[0], hi[1], lo[2] + t], mat),
        axis_aligned_brush([lo[0], lo[1], hi[2] - t], [hi[0], hi[1], hi[2]], mat),
        // Left & right walls (X)
        axis_aligned_brush([lo[0], lo[1], lo[2] + t], [lo[0] + t, hi[1], hi[2] - t], mat),
        axis_aligned_brush([hi[0] - t, lo[1], lo[2] + t], [hi[0], hi[1], hi[2] - t], mat),
        // Front & back walls (Y)
        axis_aligned_brush([lo[0] + t, lo[1], lo[2] + t], [hi[0] - t, lo[1] + t, hi[2] - t], mat),
        axis_aligned_brush([lo[0] + t, hi[1] - t, lo[2] + t], [hi[0] - t, hi[1], hi[2] - t], mat),
    ]
}

/// CSG subtract: splits `target` along each face plane of `cutter`, keeping all
/// non-empty exterior fragments. Returns `[target]` unchanged if they do not overlap.
pub fn subtract_brush(target: &Brush, cutter: &Brush) -> Vec<Brush> {
    // Check overlap by testing whether clipping target by all cutter planes yields a valid core.
    let mut core = Some(target.clone());
    for s in &cutter.sides {
        core = core.and_then(|c| clip_brush(&c, s.normal, s.dist, &s.material));
    }
    if core.is_none() {
        return vec![target.clone()];
    }

    let mut remainder = target.clone();
    let mut fragments = Vec::new();
    for s in &cutter.sides {
        let neg_n = [-s.normal[0], -s.normal[1], -s.normal[2]];
        if let Some(outside) = clip_brush(&remainder, neg_n, -s.dist, &s.material) {
            fragments.push(outside);
        }
        match clip_brush(&remainder, s.normal, s.dist, &s.material) {
            Some(inside) => remainder = inside,
            None => break,
        }
    }
    fragments
}

/// Computes the axis-aligned bounding box of `brush` from its half-space intersections.
pub fn brush_aabb(brush: &Brush) -> Option<super::colltree::Aabb> {
    let verts = brush_vertices(brush);
    if verts.is_empty() {
        return None;
    }
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for v in verts {
        lo[0] = lo[0].min(v.x);
        lo[1] = lo[1].min(v.y);
        lo[2] = lo[2].min(v.z);
        hi[0] = hi[0].max(v.x);
        hi[1] = hi[1].max(v.y);
        hi[2] = hi[2].max(v.z);
    }
    Some(super::colltree::Aabb { lo, hi })
}

/// Builds a `colltree::Tree` from `brushes` and validates it with `Tree::check`.
/// Returns `(tree, missed_brushes)` where an empty `missed_brushes` confirms every brush
/// is reachable by queries touching its bounds.
pub fn rebuild_and_check_colltree(brushes: &[Brush], leaf_size: usize) -> (super::colltree::Tree, Vec<(u16, &'static str)>) {
    let mut boxes = Vec::with_capacity(brushes.len());
    let mut contents = Vec::with_capacity(brushes.len());
    let mut members = Vec::with_capacity(brushes.len());
    for (i, b) in brushes.iter().enumerate() {
        if let Some(aabb) = brush_aabb(b) {
            members.push(boxes.len() as u16);
            boxes.push(aabb);
            contents.push(b.contents.max(1));
        } else {
            let _ = i;
        }
    }
    let tree = super::colltree::Tree::build(&boxes, &contents, &members, leaf_size);
    let missed = tree.check(0, &boxes, &members, 1.0, 16);
    (tree, missed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_brush_halves_box_volume() {
        let box_b = axis_aligned_brush([0.0, 0.0, 0.0], [100.0, 100.0, 100.0], "caulk");
        let clipped = clip_brush(&box_b, [1.0, 0.0, 0.0], 50.0, "caulk").expect("non-empty");
        let verts = brush_vertices(&clipped);
        assert_eq!(verts.len(), 8);
        let max_x = verts.iter().map(|v| v.x).fold(f32::NEG_INFINITY, f32::max);
        assert!((max_x - 50.0).abs() < 1e-3);
    }

    #[test]
    fn hollow_brush_produces_six_wall_brushes() {
        let room = axis_aligned_brush([0.0, 0.0, 0.0], [256.0, 256.0, 128.0], "caulk");
        let walls = hollow_brush(&room, 16.0);
        assert_eq!(walls.len(), 6);
        for w in &walls {
            assert_eq!(brush_vertices(w).len(), 8);
        }
    }

    #[test]
    fn subtract_brush_splits_overlapping_boxes() {
        let target = axis_aligned_brush([0.0, 0.0, 0.0], [100.0, 100.0, 100.0], "caulk");
        let cutter = axis_aligned_brush([40.0, 0.0, 0.0], [60.0, 100.0, 100.0], "caulk");
        let frags = subtract_brush(&target, &cutter);
        assert_eq!(frags.len(), 2);

        let disjoint = axis_aligned_brush([500.0, 0.0, 0.0], [600.0, 100.0, 100.0], "caulk");
        assert_eq!(subtract_brush(&target, &disjoint).len(), 1);
    }

    #[test]
    fn ortho_projection_round_trips_with_snap() {
        let p = [33.2, -17.9, 64.1];
        let uv = OrthoPlane::XY.project(p);
        let snapped = [OrthoPlane::snap(uv[0], 16.0), OrthoPlane::snap(uv[1], 16.0)];
        let back = OrthoPlane::XY.unproject(snapped, p[2]);
        assert_eq!(back, [32.0, -16.0, 64.1]);
    }

    #[test]
    fn rebuilt_colltree_passes_check_for_csg_brushes() {
        let room = axis_aligned_brush([0.0, 0.0, 0.0], [256.0, 256.0, 128.0], "caulk");
        let walls = hollow_brush(&room, 16.0);
        let (tree, missed) = rebuild_and_check_colltree(&walls, 2);
        assert!(!tree.nodes.is_empty());
        assert!(missed.is_empty(), "missed brushes: {missed:?}");
    }
}
