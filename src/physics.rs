//! Physics & collision queries powered by `rapier3d` (Apache-2.0, GPL-3.0-compatible).
//!
//! Provides a static collision world built from Atlas [`MapSource`](crate::zone::mapsrc::MapSource)
//! brush half-spaces (converted to convex hulls) or triangle soups, plus:
//! - ray/segment casting for FX surface bounce and spawn sightline checks
//! - sphere/capsule overlap checks for player spawn clearance
//! - rigid-body drop-to-ground settling for Map Editor prop/prefab placement

use crate::zone::mapsrc::Brush;
use glam::Vec3;
use rapier3d::prelude::*;

/// Material-derived physics contact properties.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceProps {
    pub friction: f32,
    pub restitution: f32,
}

impl Default for SurfaceProps {
    fn default() -> Self {
        Self { friction: 0.6, restitution: 0.25 }
    }
}

/// Infers friction and restitution from a brush material name.
pub fn surface_props_for_material(name: &str) -> SurfaceProps {
    let m = name.to_ascii_lowercase();
    if m.contains("ice") || m.contains("snow") {
        SurfaceProps { friction: 0.12, restitution: 0.15 }
    } else if m.contains("metal") || m.contains("steel") || m.contains("iron") || m.contains("grate") {
        SurfaceProps { friction: 0.45, restitution: 0.45 }
    } else if m.contains("glass") || m.contains("window") {
        SurfaceProps { friction: 0.3, restitution: 0.5 }
    } else if m.contains("wood") || m.contains("plank") || m.contains("crate") {
        SurfaceProps { friction: 0.65, restitution: 0.25 }
    } else if m.contains("dirt") || m.contains("mud") || m.contains("grass") || m.contains("sand") || m.contains("soil") {
        SurfaceProps { friction: 0.9, restitution: 0.08 }
    } else if m.contains("concrete") || m.contains("brick") || m.contains("stone") || m.contains("asphalt") || m.contains("rock") {
        SurfaceProps { friction: 0.72, restitution: 0.22 }
    } else {
        SurfaceProps::default()
    }
}

/// One ray/segment collision hit in Atlas/CoD world coordinates (Z-up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionHit {
    pub point: Vec3,
    pub normal: Vec3,
    pub toi: f32,
}

/// Static collision world built from map brushes or triangles.
pub struct CollisionWorld {
    rigid_body_set: RigidBodySet,
    collider_set: ColliderSet,
    pipeline: PhysicsPipeline,
    island_manager: IslandManager,
    broad_phase: DefaultBroadPhase,
    narrow_phase: NarrowPhase,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    ccd_solver: CCDSolver,
    collider_count: usize,
    triangle_count: usize,
    debug_lines: Vec<(Vec3, Vec3)>,
}

impl Default for CollisionWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl CollisionWorld {
    /// Creates an empty collision world.
    pub fn new() -> Self {
        Self {
            rigid_body_set: RigidBodySet::new(),
            collider_set: ColliderSet::new(),
            pipeline: PhysicsPipeline::new(),
            island_manager: IslandManager::new(),
            broad_phase: DefaultBroadPhase::new(),
            narrow_phase: NarrowPhase::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            ccd_solver: CCDSolver::new(),
            collider_count: 0,
            triangle_count: 0,
            debug_lines: Vec::new(),
        }
    }

    /// Returns cached AABB wireframe edge segments for rendering a collision debug overlay.
    pub fn debug_wireframe_lines(&self) -> &[(Vec3, Vec3)] {
        &self.debug_lines
    }

    pub fn collider_count(&self) -> usize {
        self.collider_count
    }

    pub fn triangle_count(&self) -> usize {
        self.triangle_count
    }

    pub fn is_empty(&self) -> bool {
        self.collider_count == 0
    }

    /// Builds a static collision world from a list of map [`Brush`]es by intersecting
    /// each brush's plane triples into convex-hull vertices. Brushes with fewer than
    /// 4 valid vertices are skipped.
    pub fn from_brushes(brushes: &[Brush]) -> Self {
        let mut world = Self::new();
        for brush in brushes {
            let verts = brush_vertices(brush);
            if verts.len() >= 4 {
                let pts: Vec<rapier3d::math::Vector> = verts
                    .iter()
                    .map(|p| rapier3d::math::Vector::new(p.x, p.y, p.z))
                    .collect();
                if let Some(collider) = ColliderBuilder::convex_hull(&pts) {
                    let props = brush
                        .sides
                        .first()
                        .map(|s| surface_props_for_material(&s.material))
                        .unwrap_or_default();
                    let (mut lo, mut hi) = (verts[0], verts[0]);
                    for &v in &verts[1..] {
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                    push_aabb_lines(&mut world.debug_lines, lo, hi);
                    world.collider_set.insert(collider.friction(props.friction).restitution(props.restitution));
                    world.collider_count += 1;
                }
            }
        }
        world.sync_queries();
        world
    }

    /// Builds a static collision world from an explicit triangle soup.
    pub fn from_triangles(vertices: &[Vec3], indices: &[[u32; 3]]) -> Self {
        let mut world = Self::new();
        if vertices.is_empty() || indices.is_empty() {
            return world;
        }
        let pts: Vec<rapier3d::math::Vector> = vertices
            .iter()
            .map(|p| rapier3d::math::Vector::new(p.x, p.y, p.z))
            .collect();
        if let Ok(collider) = ColliderBuilder::trimesh(pts, indices.to_vec()) {
            world.collider_set.insert(collider.friction(0.6).restitution(0.3));
            world.collider_count += 1;
            world.triangle_count += indices.len();
        }
        world.sync_queries();
        world
    }

    /// Synchronizes the broad-phase BVH so queries immediately see newly inserted colliders.
    fn sync_queries(&mut self) {
        if self.collider_count == 0 {
            return;
        }
        let mut soft_bodies = SoftBodySet::new();
        let params = IntegrationParameters { dt: 0.0, ..IntegrationParameters::default() };
        self.pipeline.step(
            rapier3d::math::Vector::ZERO,
            &params,
            &mut self.island_manager,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.rigid_body_set,
            &mut self.collider_set,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut soft_bodies,
            &mut self.ccd_solver,
            &(),
            &(),
        );
    }

    /// Casts a segment from `from` to `to` and returns the closest hit, if any.
    pub fn cast_segment(&self, from: Vec3, to: Vec3) -> Option<CollisionHit> {
        let delta = to - from;
        let max_toi = delta.length();
        if max_toi < 1e-6 {
            return None;
        }
        let dir = delta / max_toi;
        let ray = Ray::new(
            rapier3d::math::Vector::new(from.x, from.y, from.z),
            rapier3d::math::Vector::new(dir.x, dir.y, dir.z),
        );
        let qp = self.broad_phase.as_query_pipeline(
            self.narrow_phase.query_dispatcher(),
            &self.rigid_body_set,
            &self.collider_set,
            QueryFilter::default(),
        );
        let (_handle, hit) = qp.cast_ray_and_get_normal(&ray, max_toi, true)?;
        let toi = hit.time_of_impact;
        let point = from + dir * toi;
        let normal = Vec3::new(hit.normal.x, hit.normal.y, hit.normal.z).normalize_or(Vec3::Z);
        Some(CollisionHit { point, normal, toi })
    }

    /// Returns true if an upright cylinder/capsule representing a CoD player
    /// (centered at `feet + (0, 0, height * 0.5)`) intersects any solid collider.
    pub fn capsule_blocked(&self, feet: Vec3, radius: f32, height: f32) -> bool {
        let half_seg = ((height - 2.0 * radius) * 0.5).max(0.1);
        let center = feet + Vec3::new(0.0, 0.0, radius + half_seg);
        let shape = Capsule::new_z(half_seg, radius);
        let iso = Pose::from_parts(
            rapier3d::math::Vector::new(center.x, center.y, center.z),
            rapier3d::math::Rotation::IDENTITY,
        );
        let qp = self.broad_phase.as_query_pipeline(
            self.narrow_phase.query_dispatcher(),
            &self.rigid_body_set,
            &self.collider_set,
            QueryFilter::default(),
        );
        qp.intersect_shape(iso, &shape).next().is_some()
    }

    /// Drops a dynamic prop (approximated by a box with `half_extents`) from `start`
    /// under CoD gravity (`-800 units/s²`) until it settles on the collision geometry
    /// or `max_steps` elapse. Returns the settled center position.
    pub fn drop_to_ground(&self, start: Vec3, half_extents: Vec3, max_steps: usize) -> Vec3 {
        if self.is_empty() {
            return start;
        }
        let mut bodies = self.rigid_body_set.clone();
        let mut colliders = self.collider_set.clone();
        let mut islands = self.island_manager.clone();
        let mut broad = self.broad_phase.clone();
        let mut narrow = self.narrow_phase.clone();
        let mut impulse_joints = self.impulse_joints.clone();
        let mut multibody_joints = self.multibody_joints.clone();
        let mut soft_bodies = SoftBodySet::new();
        let mut ccd = self.ccd_solver.clone();
        let mut pipeline = PhysicsPipeline::new();

        let rb = RigidBodyBuilder::dynamic()
            .translation(rapier3d::math::Vector::new(start.x, start.y, start.z))
            .linear_damping(0.25)
            .angular_damping(0.5)
            .build();
        let handle = bodies.insert(rb);
        let col = ColliderBuilder::cuboid(
            half_extents.x.max(0.5),
            half_extents.y.max(0.5),
            half_extents.z.max(0.5),
        )
        .friction(0.8)
        .restitution(0.05)
        .build();
        colliders.insert_with_parent(col, handle, &mut bodies);

        let gravity = rapier3d::math::Vector::new(0.0, 0.0, -800.0);
        let params = IntegrationParameters {
            dt: 1.0 / 60.0,
            ..IntegrationParameters::default()
        };

        let mut prev_pos = start;
        let mut still_frames = 0u32;
        for _ in 0..max_steps.max(1) {
            pipeline.step(
                gravity,
                &params,
                &mut islands,
                &mut broad,
                &mut narrow,
                &mut bodies,
                &mut colliders,
                &mut impulse_joints,
                &mut multibody_joints,
                &mut soft_bodies,
                &mut ccd,
                &(),
                &(),
            );
            let t = bodies[handle].translation();
            let cur = Vec3::new(t.x, t.y, t.z);
            if (cur - prev_pos).length() < 0.05 {
                still_frames += 1;
                if still_frames >= 8 {
                    return cur;
                }
            } else {
                still_frames = 0;
            }
            prev_pos = cur;
        }
        prev_pos
    }

    /// Unused helper guard so `pipeline` stays initialized for future stepped simulations.
    #[allow(dead_code)]
    fn _keep_fields_used(&mut self) {
        let _ = (&mut self.pipeline, &mut self.island_manager, &mut self.impulse_joints, &mut self.multibody_joints, &mut self.ccd_solver);
    }
}

fn push_aabb_lines(out: &mut Vec<(Vec3, Vec3)>, lo: Vec3, hi: Vec3) {
    let c = [
        Vec3::new(lo.x, lo.y, lo.z),
        Vec3::new(hi.x, lo.y, lo.z),
        Vec3::new(hi.x, hi.y, lo.z),
        Vec3::new(lo.x, hi.y, lo.z),
        Vec3::new(lo.x, lo.y, hi.z),
        Vec3::new(hi.x, lo.y, hi.z),
        Vec3::new(hi.x, hi.y, hi.z),
        Vec3::new(lo.x, hi.y, hi.z),
    ];
    for &(a, b) in &[(0,1),(1,2),(2,3),(3,0),(4,5),(5,6),(6,7),(7,4),(0,4),(1,5),(2,6),(3,7)] {
        out.push((c[a], c[b]));
    }
}

/// Computes the convex vertex cloud of a [`Brush`] by intersecting all non-coplanar
/// triples of its side planes and retaining points inside every half-space.
pub fn brush_vertices(brush: &Brush) -> Vec<Vec3> {
    const EPS: f64 = 1e-3;
    let sides = &brush.sides;
    let mut out = Vec::new();
    let n = sides.len();
    for i in 0..n {
        let ni = glam::DVec3::from(sides[i].normal);
        for j in (i + 1)..n {
            let nj = glam::DVec3::from(sides[j].normal);
            let n_ij = ni.cross(nj);
            for k in (j + 1)..n {
                let nk = glam::DVec3::from(sides[k].normal);
                let det = n_ij.dot(nk);
                if det.abs() < 1e-7 {
                    continue;
                }
                let p = (nj.cross(nk) * sides[i].dist
                    + nk.cross(ni) * sides[j].dist
                    + n_ij * sides[k].dist)
                    / det;
                if !p.is_finite() {
                    continue;
                }
                let inside = sides.iter().all(|s| glam::DVec3::from(s.normal).dot(p) <= s.dist + EPS);
                if inside {
                    let v = Vec3::new(p.x as f32, p.y as f32, p.z as f32);
                    if !out.iter().any(|e: &Vec3| (*e - v).length_squared() < 1e-4) {
                        out.push(v);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::Side;

    fn aabb_brush(lo: [f64; 3], hi: [f64; 3]) -> Brush {
        Brush {
            sides: vec![
                Side { normal: [1.0, 0.0, 0.0], dist: hi[0], material: "caulk".into() },
                Side { normal: [-1.0, 0.0, 0.0], dist: -lo[0], material: "caulk".into() },
                Side { normal: [0.0, 1.0, 0.0], dist: hi[1], material: "caulk".into() },
                Side { normal: [0.0, -1.0, 0.0], dist: -lo[1], material: "caulk".into() },
                Side { normal: [0.0, 0.0, 1.0], dist: hi[2], material: "caulk".into() },
                Side { normal: [0.0, 0.0, -1.0], dist: -lo[2], material: "caulk".into() },
            ],
            contents: 1,
            id: 0,
        }
    }

    #[test]
    fn brush_vertices_produces_eight_corners_for_box() {
        let verts = brush_vertices(&aabb_brush([0.0, 0.0, 0.0], [100.0, 50.0, 20.0]));
        assert_eq!(verts.len(), 8);
    }

    #[test]
    fn cast_segment_and_drop_to_ground_hit_floor_brush() {
        let floor = aabb_brush([-500.0, -500.0, -16.0], [500.0, 500.0, 0.0]);
        let world = CollisionWorld::from_brushes(&[floor]);
        assert_eq!(world.collider_count(), 1);

        let hit = world.cast_segment(Vec3::new(0.0, 0.0, 50.0), Vec3::new(0.0, 0.0, -50.0)).expect("hits floor");
        assert!(hit.point.z.abs() < 1e-2, "hit z={}", hit.point.z);
        assert!(hit.normal.z > 0.99, "normal={:?}", hit.normal);

        let settled = world.drop_to_ground(Vec3::new(0.0, 0.0, 120.0), Vec3::new(8.0, 8.0, 12.0), 240);
        assert!((settled.z - 12.0).abs() < 1.5, "settled z={}", settled.z);
    }

    #[test]
    fn capsule_blocked_detects_embedded_spawn() {
        let wall = aabb_brush([-10.0, -10.0, 0.0], [10.0, 10.0, 80.0]);
        let world = CollisionWorld::from_brushes(&[wall]);
        assert!(world.capsule_blocked(Vec3::new(0.0, 0.0, 0.0), 15.0, 70.0));
        assert!(!world.capsule_blocked(Vec3::new(100.0, 0.0, 0.0), 15.0, 70.0));
        assert_eq!(world.debug_wireframe_lines().len(), 12);
    }

    #[test]
    fn surface_props_differentiate_materials() {
        let ice = surface_props_for_material("ice_sheet");
        let dirt = surface_props_for_material("dirt_wet");
        let metal = surface_props_for_material("metal_grate");
        assert!(ice.friction < dirt.friction);
        assert!(metal.restitution > dirt.restitution);
    }
}
