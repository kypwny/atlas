//! The editable parts of a map as drawable layers: collision brushes (as the solids their planes enclose), the brushes of brush
//! models, a marker per static model (an oriented box) and a marker per point entity, grouped by kind. The world surfaces come from
//! `zone::world`; these are what an editor adds on top. Everything is flat shaded with vertex colours.

use super::mapsrc::{Brush, Entity, MapSource, StaticModel};
use crate::model::{Surface, Vertex};

/// An editable object of a map, addressed by its index in the [`MapSource`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// `MapSource::models[index]`.
    Static(usize),
    /// `MapSource::entities[index]`.
    Entity(usize),
    /// `MapSource::world[brush]` for model 0, `MapSource::submodels[..].brush` for a brush model (its sub model id).
    Brush { model: u32, brush: usize },
}

/// Which object a run of a layer's vertices and triangles came from. Ranges index the layer's `surface`.
#[derive(Clone, Debug)]
pub struct Part {
    pub object: Object,
    pub vertices: std::ops::Range<usize>,
    pub triangles: std::ops::Range<usize>,
}

/// One layer: a name for the UI, the surface to draw and the object each run of it belongs to.
#[derive(Clone)]
pub struct Layer {
    pub name: &'static str,
    pub surface: Surface,
    pub parts: Vec<Part>,
}

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l == 0.0 { a } else { [a[0] / l, a[1] / l, a[2] / l] }
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    parts: Vec<Part>,
}

impl Mesh {
    /// Where the object about to be drawn starts (vertices, triangles).
    fn mark(&self) -> (usize, usize) {
        (self.vertices.len(), self.indices.len() / 3)
    }

    /// Records the run drawn since `from` as `object`'s.
    fn part(&mut self, from: (usize, usize), object: Object) {
        let (to_v, to_t) = self.mark();
        if to_v > from.0 || to_t > from.1 {
            self.parts.push(Part { object, vertices: from.0..to_v, triangles: from.1..to_t });
        }
    }
    /// A flat shaded convex polygon (counter-clockwise seen from where `normal` points), fanned into triangles.
    fn polygon(&mut self, points: &[V3], normal: V3, color: [u8; 4]) {
        if points.len() < 3 {
            return;
        }
        let base = self.vertices.len() as u32;
        let n = [normal[0] as f32, normal[1] as f32, normal[2] as f32];
        for p in points {
            self.vertices.push(Vertex { pos: [p[0] as f32, p[1] as f32, p[2] as f32], normal: n, tangent: [1.0, 0.0, 0.0], binormal_sign: 1.0, uv: [0.0, 0.0], color });
        }
        for k in 1..points.len() as u32 - 1 {
            self.indices.extend_from_slice(&[base, base + k, base + k + 1]);
        }
    }

    fn into_surface(self) -> Surface {
        Surface { vertices: self.vertices, indices: self.indices, rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] }
    }

    fn into_layer(self, name: &'static str) -> Layer {
        let Mesh { vertices, indices, parts } = self;
        Layer { name, surface: Surface { vertices, indices, rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] }, parts }
    }
}

/// The corners of the solid a brush's planes enclose, then one polygon per plane with at least three of them. Planes are
/// `normal . x <= dist`, normals pointing out. A brush whose planes enclose nothing gives no polygons.
pub fn brush_polygons(b: &Brush) -> Vec<(V3, Vec<V3>)> {
    brush_faces(b).into_iter().map(|(_, n, v)| (n, v)).collect()
}

/// [`brush_polygons`] with the index of the side each polygon lies on.
pub fn brush_faces(b: &Brush) -> Vec<(usize, V3, Vec<V3>)> {
    let p = &b.sides;
    let mut corners: Vec<V3> = Vec::new();
    for i in 0..p.len() {
        for j in i + 1..p.len() {
            for k in j + 1..p.len() {
                let (a, bb, c) = (p[i].normal, p[j].normal, p[k].normal);
                let det = dot(a, cross(bb, c));
                if det.abs() < 1e-6 {
                    continue;
                }
                let (bc, ca, ab) = (cross(bb, c), cross(c, a), cross(a, bb));
                let v: V3 = std::array::from_fn(|n| (p[i].dist * bc[n] + p[j].dist * ca[n] + p[k].dist * ab[n]) / det);
                if p.iter().all(|s| dot(s.normal, v) <= s.dist + 0.05) && !corners.iter().any(|c| dot(sub(*c, v), sub(*c, v)) < 1e-4) {
                    corners.push(v);
                }
            }
        }
    }
    let mut out = Vec::new();
    for (si, s) in p.iter().enumerate() {
        let on: Vec<V3> = corners.iter().copied().filter(|c| (dot(s.normal, *c) - s.dist).abs() < 0.05).collect();
        if on.len() < 3 {
            continue;
        }
        let n = unit(s.normal);
        let centre: V3 = std::array::from_fn(|k| on.iter().map(|c| c[k]).sum::<f64>() / on.len() as f64);
        let helper = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
        let u = unit(cross(helper, n));
        let v = cross(n, u);
        let mut sorted = on;
        sorted.sort_by(|a, b| {
            let (da, db) = (sub(*a, centre), sub(*b, centre));
            dot(da, v).atan2(dot(da, u)).total_cmp(&dot(db, v).atan2(dot(db, u)))
        });
        out.push((si, n, sorted));
    }
    out
}

/// Longest side of the box a brush's corners span; maps carry boundary and sky brushes tens of thousands of units wide.
fn extent(polys: &[(V3, Vec<V3>)]) -> f64 {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in polys.iter().flat_map(|(_, v)| v) {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max)
}

/// Brushes wider than this (units) are the map's boundary shell, not something one edits: they go to a layer of their own.
pub const OVERSIZED: f64 = 8192.0;

/// The contents bit of solid collision; every other kind of brush (hint, clip volumes, water, triggers' physics ..) is a volume the
/// player cannot touch as a wall and is drawn in a layer of its own.
pub const CONTENTS_SOLID: u32 = 1;

/// Where `add_brushes` puts the brushes that are not plain solid geometry.
struct Others<'a> {
    /// Non-solid contents (hint, clip, water ..).
    volumes: &'a mut Mesh,
    /// Solid brushes wider than [`OVERSIZED`] (the map's boundary shell).
    shell: &'a mut Mesh,
}

/// Draws the solid brushes into `mesh`; the others go to `others` when given (and are skipped otherwise). Each brush's
/// geometry is tagged with its object: `model` 0 is the world's brush list, any other value a sub model id.
fn add_brushes(mesh: &mut Mesh, mut others: Option<Others<'_>>, brushes: &[Brush], color: [u8; 4], model: u32) {
    for (brush, b) in brushes.iter().enumerate() {
        let polys = brush_polygons(b);
        let target = if b.contents & CONTENTS_SOLID == 0 {
            match others.as_mut() {
                Some(o) => &mut *o.volumes,
                None => &mut *mesh,
            }
        } else if extent(&polys) > OVERSIZED {
            match others.as_mut() {
                Some(o) => &mut *o.shell,
                None => continue,
            }
        } else {
            &mut *mesh
        };
        let from = target.mark();
        for (n, poly) in polys {
            target.polygon(&poly, n, color);
        }
        target.part(from, Object::Brush { model, brush });
    }
}

/// A box of half size `h` whose axes are the rows of `axis`, centred on `at`.
fn add_box(mesh: &mut Mesh, at: V3, axis: &[V3; 3], h: V3, color: [u8; 4]) {
    let corner = |sx: f64, sy: f64, sz: f64| -> V3 { std::array::from_fn(|k| at[k] + axis[0][k] * h[0] * sx + axis[1][k] * h[1] * sy + axis[2][k] * h[2] * sz) };
    // (axis index, sign) of each face, corners counter-clockwise seen from outside
    for (a, sign) in [(0usize, 1.0f64), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)] {
        let (b, c) = ((a + 1) % 3, (a + 2) % 3);
        let at_corner = |sb: f64, sc: f64| {
            let mut s = [0.0; 3];
            s[a] = sign;
            s[b] = sb;
            s[c] = sc;
            corner(s[0], s[1], s[2])
        };
        let mut pts = [at_corner(-1.0, -1.0), at_corner(1.0, -1.0), at_corner(1.0, 1.0), at_corner(-1.0, 1.0)];
        let n: V3 = std::array::from_fn(|k| axis[a][k] * sign);
        // the winding follows from the axis order b x c = a; flip when the sign is negative
        if sign < 0.0 {
            pts.reverse();
        }
        mesh.polygon(&pts, n, color);
    }
}

/// A flat shaded octahedron of radius `r`.
fn add_marker(mesh: &mut Mesh, at: V3, r: f64, color: [u8; 4]) {
    let p = |x: f64, y: f64, z: f64| -> V3 { [at[0] + x * r, at[1] + y * r, at[2] + z * r] };
    let (px, nx, py, ny, pz, nz) = (p(1.0, 0.0, 0.0), p(-1.0, 0.0, 0.0), p(0.0, 1.0, 0.0), p(0.0, -1.0, 0.0), p(0.0, 0.0, 1.0), p(0.0, 0.0, -1.0));
    for (top, a, b) in [(pz, px, py), (pz, py, nx), (pz, nx, ny), (pz, ny, px), (nz, py, px), (nz, nx, py), (nz, ny, nx), (nz, px, ny)] {
        let n = unit(cross(sub(a, top), sub(b, top)));
        let n = if dot(n, sub(top, at)) < 0.0 { [-n[0], -n[1], -n[2]] } else { n };
        // counter-clockwise seen from outside
        let tri = if dot(cross(sub(a, top), sub(b, top)), n) > 0.0 { [top, a, b] } else { [top, b, a] };
        mesh.polygon(&tri, n, color);
    }
}

/// The origin of an entity (`"origin" "x y z"`), when it has one.
pub fn origin_of(e: &Entity) -> Option<V3> {
    let mut it = e.get("origin")?.split_whitespace().map(|t| t.parse::<f64>());
    Some([it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?])
}

/// Which marker layer an entity belongs to.
pub fn entity_group(e: &Entity) -> &'static str {
    entity_group_for(e.get("classname").unwrap_or(""))
}

/// The marker group of a classname (the theme's fallback colours are keyed by these).
pub fn entity_group_for(class: &str) -> &'static str {
    if class.contains("spawn") || class.starts_with("info_player") || class == "mp_global_intermission" {
        "entities: spawns"
    } else if class.starts_with("node_") {
        "entities: path nodes"
    } else if class.starts_with("script_") {
        "entities: script"
    } else if class.starts_with("light") || class.starts_with("reflection") {
        "entities: lights"
    } else {
        "entities: other"
    }
}

fn model_box(m: &StaticModel) -> (V3, [V3; 3], V3) {
    let s = if m.scale > 0.0 { m.scale } else { 1.0 };
    (m.origin, m.axis, [10.0 * s, 10.0 * s, 10.0 * s])
}

/// The terrain collision as one layer: flat shaded triangles, tinted by material.
pub fn terrain_layer(t: &super::terrain::Terrain, base: [u8; 3]) -> Layer {
    let mut mesh = Mesh::default();
    for tri in t.triangles() {
        let p: [V3; 3] = std::array::from_fn(|i| [tri.p[i][0] as f64, tri.p[i][1] as f64, tri.p[i][2] as f64]);
        let n = unit(cross(sub(p[1], p[0]), sub(p[2], p[0])));
        // a tint per material, from its number: earth tones that differ from the brush layers' colours
        let h = (tri.material as u32).wrapping_mul(2654435761);
        let color = [
            base[0].wrapping_add((h >> 24) as u8 % 90),
            base[1].wrapping_add((h >> 16) as u8 % 90),
            base[2].wrapping_add((h >> 8) as u8 % 60),
            255,
        ];
        mesh.polygon(&p, n, color);
    }
    mesh.into_layer("collision: terrain")
}

/// Every layer of a map: collision brushes of the world, brushes of brush models, static models and the entity groups.
pub fn layers(m: &MapSource, colors: &crate::theme::MarkerColors) -> Vec<Layer> {
    let mut out = Vec::new();

    let (mut world, mut shell, mut volumes) = (Mesh::default(), Mesh::default(), Mesh::default());
    add_brushes(&mut world, Some(Others { volumes: &mut volumes, shell: &mut shell }), &m.world, colors.brush_world, 0);
    out.push(world.into_layer("collision: world brushes"));

    let mut movers = Mesh::default();
    for (model, brushes) in &m.submodels {
        add_brushes(&mut movers, None, brushes, colors.brush_mover, *model);
    }
    out.push(movers.into_layer("collision: brush models"));
    out.push(shell.into_layer("collision: boundary shell"));
    out.push(volumes.into_layer("collision: volumes (hint, clip ..)"));

    let mut statics = Mesh::default();
    for (index, sm) in m.models.iter().enumerate() {
        let from = statics.mark();
        let (at, axis, h) = model_box(sm);
        add_box(&mut statics, at, &axis, h, colors.static_model);
        statics.part(from, Object::Static(index));
    }
    out.push(statics.into_layer("static models"));

    let groups = ["entities: spawns", "entities: path nodes", "entities: script", "entities: lights", "entities: other"];
    let mut meshes: Vec<Mesh> = groups.iter().map(|_| Mesh::default()).collect();
    for (index, e) in m.entities.iter().enumerate() {
        if e.get("classname") == Some("worldspawn") || e.get("model").is_some_and(|v| v.starts_with('*')) {
            continue;
        }
        let Some(at) = origin_of(e) else { continue };
        let g = entity_group(e);
        let i = groups.iter().position(|x| *x == g).unwrap_or(groups.len() - 1);
        let from = meshes[i].mark();
        add_marker(&mut meshes[i], at, colors.entity_radius as f64, colors.entity_color(e.get("classname").unwrap_or("")));
        meshes[i].part(from, Object::Entity(index));
    }
    for (name, mesh) in groups.iter().zip(meshes) {
        out.push(mesh.into_layer(name));
    }
    out
}

/// The axis-aligned bounds of a set of points, when there are any.
fn point_bounds(points: impl Iterator<Item = V3>) -> Option<(V3, V3)> {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let mut any = false;
    for p in points {
        any = true;
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    any.then_some((lo, hi))
}

/// The box a static model's marker is drawn as: (centre, axis rows, half size).
pub fn static_box(m: &StaticModel) -> (V3, [V3; 3], V3) {
    model_box(m)
}

/// The eight corners of a static model's marker box.
pub fn static_box_corners(m: &StaticModel) -> [V3; 8] {
    let (at, axis, h) = model_box(m);
    let mut out = [[0.0; 3]; 8];
    for (i, c) in out.iter_mut().enumerate() {
        let s = [if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }, if i & 4 == 0 { -1.0 } else { 1.0 }];
        *c = std::array::from_fn(|k| at[k] + axis[0][k] * h[0] * s[0] + axis[1][k] * h[1] * s[1] + axis[2][k] * h[2] * s[2]);
    }
    out
}

/// A static model's marker box as a surface of its own (24 vertices, 36 indices), for a live preview of a move.
pub fn static_box_surface(m: &StaticModel, colors: &crate::theme::MarkerColors) -> Surface {
    let mut mesh = Mesh::default();
    let (at, axis, h) = model_box(m);
    add_box(&mut mesh, at, &axis, h, colors.static_model);
    mesh.into_surface()
}

/// An entity's marker as a surface of its own (24 vertices, 24 indices), for a live preview of a move.
pub fn entity_marker_surface(e: &Entity, colors: &crate::theme::MarkerColors) -> Option<Surface> {
    let at = origin_of(e)?;
    let mut mesh = Mesh::default();
    add_marker(&mut mesh, at, colors.entity_radius as f64, colors.entity_color(e.get("classname").unwrap_or("")));
    Some(mesh.into_surface())
}

/// A brush's axis-aligned bounds from the corners of its planes; `None` when its planes enclose nothing.
pub fn brush_bounds(b: &Brush) -> Option<(V3, V3)> {
    point_bounds(brush_polygons(b).into_iter().flat_map(|(_, p)| p))
}

/// The bounds of an entity's marker.
pub fn entity_bounds(e: &Entity, radius: f64) -> Option<(V3, V3)> {
    let at = origin_of(e)?;
    Some((std::array::from_fn(|k| at[k] - radius), std::array::from_fn(|k| at[k] + radius)))
}

fn submodel(m: &MapSource, id: u32) -> Option<&[Brush]> {
    m.submodels.iter().find(|(i, _)| *i == id).map(|(_, b)| b.as_slice())
}

/// The world-space bounds of an editable object.
pub fn object_bounds(m: &MapSource, object: Object, colors: &crate::theme::MarkerColors) -> Option<(V3, V3)> {
    match object {
        Object::Static(i) => {
            let sm = m.models.get(i)?;
            point_bounds(static_box_corners(sm).into_iter())
        }
        Object::Entity(i) => entity_bounds(m.entities.get(i)?, colors.entity_radius as f64),
        Object::Brush { model: 0, brush } => brush_bounds(m.world.get(brush)?),
        Object::Brush { model, brush } => brush_bounds(submodel(m, model)?.get(brush)?),
    }
}

/// Where the gizmo of an editable object sits: a static model's origin, an entity's origin, a brush's bounds centre.
pub fn object_origin(m: &MapSource, object: Object, colors: &crate::theme::MarkerColors) -> Option<V3> {
    match object {
        Object::Static(i) => Some(m.models.get(i)?.origin),
        Object::Entity(i) => origin_of(m.entities.get(i)?),
        Object::Brush { .. } => {
            let (lo, hi) = object_bounds(m, object, colors)?;
            Some(std::array::from_fn(|k| (lo[k] + hi[k]) * 0.5))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::Side;

    fn cube() -> Brush {
        let side = |n: V3, d: f64| Side { normal: n, dist: d, material: "x".into() };
        Brush {
            sides: vec![side([-1.0, 0.0, 0.0], 0.0), side([1.0, 0.0, 0.0], 64.0), side([0.0, -1.0, 0.0], 0.0), side([0.0, 1.0, 0.0], 32.0), side([0.0, 0.0, -1.0], 0.0), side([0.0, 0.0, 1.0], 16.0)],
            contents: CONTENTS_SOLID,
            id: crate::zone::mapsrc::NO_ID,
        }
    }

    #[test]
    fn a_box_brush_gives_six_quads_facing_out() {
        let polys = brush_polygons(&cube());
        assert_eq!(polys.len(), 6);
        for (n, p) in &polys {
            assert_eq!(p.len(), 4);
            // counter-clockwise seen from outside: the polygon's own normal points the way the plane's does
            let own = cross(sub(p[1], p[0]), sub(p[2], p[0]));
            assert!(dot(own, *n) > 0.0, "{n:?} {p:?}");
        }
        let mut mesh = Mesh::default();
        add_brushes(&mut mesh, None, &[cube()], [1, 2, 3, 255], 0);
        assert_eq!((mesh.vertices.len(), mesh.indices.len()), (24, 36));
    }

    #[test]
    fn a_wedge_and_an_open_brush() {
        let mut b = cube();
        // cut one corner off with a slanted plane
        b.sides.push(Side { normal: unit([1.0, 1.0, 0.0]), dist: unit([1.0, 1.0, 0.0])[0] * 90.0, material: "x".into() });
        assert_eq!(brush_polygons(&b).len(), 7);
        // two parallel planes enclose nothing finite
        let open = Brush { sides: cube().sides[..2].to_vec(), contents: 0, id: crate::zone::mapsrc::NO_ID };
        assert!(brush_polygons(&open).is_empty());
    }

    #[test]
    fn brushes_are_sorted_into_layers_by_contents_and_size() {
        let (mut solid, mut volumes, mut shell) = (Mesh::default(), Mesh::default(), Mesh::default());
        let mut hint = cube();
        hint.contents = 0x1000_0000;
        let mut huge = cube();
        for s in huge.sides.iter_mut().filter(|s| s.dist > 0.0) {
            s.dist += 20000.0;
        }
        add_brushes(&mut solid, Some(Others { volumes: &mut volumes, shell: &mut shell }), &[cube(), hint, huge], [0; 4], 0);
        assert_eq!((solid.vertices.len(), volumes.vertices.len(), shell.vertices.len()), (24, 24, 24));
        // without the extra layers only the plain solid brush is drawn
        let mut only = Mesh::default();
        let mut hint = cube();
        hint.contents = 0x1000_0000;
        add_brushes(&mut only, None, &[cube(), hint], [0; 4], 0);
        assert_eq!(only.vertices.len(), 48);
    }

    #[test]
    fn markers_and_boxes_have_the_expected_size() {
        let mut m = Mesh::default();
        add_marker(&mut m, [1.0, 2.0, 3.0], 5.0, [0; 4]);
        assert_eq!((m.vertices.len(), m.indices.len()), (24, 24));
        let mut m = Mesh::default();
        add_box(&mut m, [0.0; 3], &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [1.0; 3], [0; 4]);
        assert_eq!((m.vertices.len(), m.indices.len()), (24, 36));
        // every box face points away from the centre
        for t in m.indices.chunks(3) {
            let (a, b, c) = (m.vertices[t[0] as usize].pos, m.vertices[t[1] as usize].pos, m.vertices[t[2] as usize].pos);
            let f = |p: [f32; 3]| [p[0] as f64, p[1] as f64, p[2] as f64];
            let n = cross(sub(f(b), f(a)), sub(f(c), f(a)));
            let centre: V3 = std::array::from_fn(|k| (f(a)[k] + f(b)[k] + f(c)[k]) / 3.0);
            assert!(dot(n, centre) > 0.0);
        }
    }

    #[test]
    fn entities_are_grouped_by_class() {
        let e = |class: &str| Entity { keys: vec![("classname".into(), class.into())] };
        assert_eq!(entity_group(&e("mp_tdm_spawn_axis_start")), "entities: spawns");
        assert_eq!(entity_group(&e("node_pathnode")), "entities: path nodes");
        assert_eq!(entity_group(&e("script_origin")), "entities: script");
        assert_eq!(entity_group(&e("trigger_multiple")), "entities: other");
        let with = Entity { keys: vec![("origin".into(), "1 -2.5 3".into())] };
        assert_eq!(origin_of(&with), Some([1.0, -2.5, 3.0]));
    }
    #[test]
    fn layer_parts_tile_every_triangle_and_name_real_objects() {
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let m = MapSource {
            entities: vec![
                Entity { keys: vec![("classname".into(), "worldspawn".into())] },
                Entity { keys: vec![("classname".into(), "script_origin".into()), ("origin".into(), "1 2 3".into())] },
            ],
            world: vec![cube()],
            submodels: vec![(1, vec![cube()])],
            models: vec![StaticModel { name: "x".into(), origin: [0.0; 3], axis, angles: [0.0; 3], scale: 1.0 }],
            ..Default::default()
        };
        let mut parts = 0;
        for layer in layers(&m, &crate::theme::MarkerColors::default()) {
            let triangles = layer.surface.indices.len() / 3;
            let mut next = 0;
            for p in &layer.parts {
                assert_eq!(p.triangles.start, next, "{}: a part starts where the last one ended", layer.name);
                next = p.triangles.end;
                assert!(p.vertices.start < p.vertices.end && p.vertices.end <= layer.surface.vertices.len(), "{}", layer.name);
                match p.object {
                    Object::Static(i) => assert!(i < m.models.len()),
                    Object::Entity(i) => assert!(i < m.entities.len()),
                    Object::Brush { model: 0, brush } => assert!(brush < m.world.len()),
                    Object::Brush { model, brush } => assert!(m.submodels.iter().any(|(id, b)| *id == model && brush < b.len())),
                }
                parts += 1;
            }
            assert_eq!(next, triangles, "{}: the parts cover every triangle", layer.name);
        }
        assert_eq!(parts, 4, "one world brush, one brush-model brush, one static model and one entity marker");
    }

}
