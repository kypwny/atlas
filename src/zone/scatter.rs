//! Deterministic mesh/model painter backed by Rapier `CollisionWorld` raycasts.
//!
//! Computes surface-normal-aligned static model placements within a brush radius
//! with configurable spacing, yaw/scale jitter, and single-checkpoint undo integration.

use super::mapedit::MapEdit;
use super::mapsrc::StaticModel;
use crate::physics::CollisionWorld;
use glam::{Mat3, Vec3};

#[derive(Clone, Debug)]
pub struct ScatterSettings {
    pub model_name: String,
    pub radius: f32,
    pub min_spacing: f32,
    pub count: usize,
    pub scale_min: f32,
    pub scale_max: f32,
    pub align_to_normal: bool,
    pub seed: u32,
}

impl Default for ScatterSettings {
    fn default() -> Self {
        Self {
            model_name: String::new(),
            radius: 128.0,
            min_spacing: 24.0,
            count: 8,
            scale_min: 0.9,
            scale_max: 1.1,
            align_to_normal: true,
            seed: 0x1337_BEEF,
        }
    }
}

struct XorShift(u32);

impl XorShift {
    fn next_f32(&mut self) -> f32 {
        let mut x = if self.0 == 0 { 0x6D2B_79F5 } else { self.0 };
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// Builds a CoD-convention `[forward, left, up]` orthonormal axis aligned to `up`.
pub fn axis_from_up_and_yaw(up: Vec3, yaw_rad: f32) -> [[f64; 3]; 3] {
    let u = up.normalize_or(Vec3::Z);
    let helper = if u.z.abs() < 0.99 { Vec3::Z } else { Vec3::X };
    let tangent = helper.cross(u).normalize_or(Vec3::X);
    let bitangent = u.cross(tangent).normalize_or(Vec3::Y);
    let (sy, cy) = yaw_rad.sin_cos();
    let forward = (tangent * cy + bitangent * sy).normalize_or(Vec3::X);
    let left = u.cross(forward).normalize_or(Vec3::Y);
    [
        [forward.x as f64, forward.y as f64, forward.z as f64],
        [left.x as f64, left.y as f64, left.z as f64],
        [u.x as f64, u.y as f64, u.z as f64],
    ]
}

/// Generates deterministic, surface-aligned [`StaticModel`] placements on `world`
/// around `center`, casting along `-surface_normal`.
pub fn scatter_on_surface(
    world: &CollisionWorld,
    settings: &ScatterSettings,
    center: Vec3,
    surface_normal: Vec3,
) -> Vec<StaticModel> {
    if world.is_empty() || settings.count == 0 {
        return Vec::new();
    }
    let up = surface_normal.normalize_or(Vec3::Z);
    let helper = if up.z.abs() < 0.99 { Vec3::Z } else { Vec3::X };
    let t1 = helper.cross(up).normalize_or(Vec3::X);
    let t2 = up.cross(t1).normalize_or(Vec3::Y);
    let mut rng = XorShift(settings.seed);
    let mut out: Vec<StaticModel> = Vec::with_capacity(settings.count);
    let min_sp2 = settings.min_spacing.max(0.0) * settings.min_spacing.max(0.0);
    let ray_half = settings.radius.max(64.0) * 2.0;

    for _ in 0..(settings.count * 6) {
        if out.len() >= settings.count {
            break;
        }
        let r = settings.radius * rng.next_f32().sqrt();
        let theta = rng.next_f32() * std::f32::consts::TAU;
        let offset = t1 * (r * theta.cos()) + t2 * (r * theta.sin());
        let from = center + offset + up * ray_half;
        let to = center + offset - up * ray_half;
        let Some(hit) = world.cast_segment(from, to) else { continue };
        if out.iter().any(|m| {
            let p = Vec3::new(m.origin[0] as f32, m.origin[1] as f32, m.origin[2] as f32);
            p.distance_squared(hit.point) < min_sp2
        }) {
            continue;
        }
        let yaw = rng.next_f32() * std::f32::consts::TAU;
        let scale = settings.scale_min + rng.next_f32() * (settings.scale_max - settings.scale_min).max(0.0);
        let align = if settings.align_to_normal { hit.normal } else { Vec3::Z };
        let axis = axis_from_up_and_yaw(align, yaw);
        let rot = Mat3::from_cols(
            Vec3::new(axis[0][0] as f32, axis[0][1] as f32, axis[0][2] as f32),
            Vec3::new(axis[1][0] as f32, axis[1][1] as f32, axis[1][2] as f32),
            Vec3::new(axis[2][0] as f32, axis[2][1] as f32, axis[2][2] as f32),
        );
        let _ = rot;
        out.push(StaticModel {
            name: settings.model_name.clone(),
            origin: [hit.point.x as f64, hit.point.y as f64, hit.point.z as f64],
            axis,
            angles: [0.0, yaw.to_degrees() as f64, 0.0],
            scale: scale as f64,
        });
    }
    out
}

/// Commits an entire paint stroke as a single undoable step on `doc`.
pub fn commit_scatter_stroke(doc: &mut MapEdit, models: Vec<StaticModel>) -> usize {
    if models.is_empty() {
        return 0;
    }
    let count = models.len();
    doc.checkpoint();
    doc.source_mut().models.extend(models);
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::{Brush, Side};

    fn floor_world() -> CollisionWorld {
        let floor = Brush {
            sides: vec![
                Side { normal: [1.0, 0.0, 0.0], dist: 500.0, material: "concrete".into() },
                Side { normal: [-1.0, 0.0, 0.0], dist: 500.0, material: "concrete".into() },
                Side { normal: [0.0, 1.0, 0.0], dist: 500.0, material: "concrete".into() },
                Side { normal: [0.0, -1.0, 0.0], dist: 500.0, material: "concrete".into() },
                Side { normal: [0.0, 0.0, 1.0], dist: 0.0, material: "concrete".into() },
                Side { normal: [0.0, 0.0, -1.0], dist: 16.0, material: "concrete".into() },
            ],
            contents: 1,
            id: 0,
        };
        CollisionWorld::from_brushes(&[floor])
    }

    #[test]
    fn scatter_is_deterministic_aligned_and_spaced() {
        let world = floor_world();
        let settings = ScatterSettings {
            model_name: "prop_crate".into(),
            radius: 200.0,
            min_spacing: 30.0,
            count: 6,
            seed: 42,
            ..Default::default()
        };
        let a = scatter_on_surface(&world, &settings, Vec3::ZERO, Vec3::Z);
        let b = scatter_on_surface(&world, &settings, Vec3::ZERO, Vec3::Z);
        assert_eq!(a.len(), 6);
        for (ma, mb) in a.iter().zip(&b) {
            assert_eq!(ma.origin, mb.origin);
            assert!(ma.origin[2].abs() < 1e-2);
            assert!((ma.axis[2][2] - 1.0).abs() < 1e-4);
        }
    }
}
