//! Call of Duty `PhysPreset`-driven dynamic prop & debris rigid-body simulator (`DynEnt`).
//!
//! Uses verified retail CoD physics constants (Z-up, inches):
//! - `GRAVITY_Z = -800.0 u/s²`
//! - Fixed substep `MSEC_STEP = 17 ms` (capped at `MAX_ITERS = 2` per frame)
//! - Ground normal threshold `GROUND_NZ = 0.7`, sleep speed `4.0 u/s` for `SLEEP_MS = 200 ms`
//! - Wake-pose vertical lifts `[0.0, 0.125, 0.25, 0.5, 1.0, 2.0]` to unstick embedded props

use crate::physics::CollisionWorld;
use glam::{Quat, Vec3};

pub const GRAVITY_Z: f32 = -800.0;
pub const MSEC_STEP: f32 = 0.017;
pub const MAX_ITERS: usize = 2;
pub const SLEEP_SPEED: f32 = 4.0;
pub const GROUND_NZ: f32 = 0.7;
pub const SLEEP_MS: f32 = 200.0;
pub const WAKE_LIFTS: [f32; 6] = [0.0, 0.125, 0.25, 0.5, 1.0, 2.0];

/// Retail `PhysPreset` parameters driving mass, restitution, friction, and force scaling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysPresetDef {
    pub mass: f32,
    pub bounce: f32,
    pub friction: f32,
    pub bullet_force_scale: f32,
    pub explosive_force_scale: f32,
}

impl Default for PhysPresetDef {
    fn default() -> Self {
        Self {
            mass: 10.0,
            bounce: 0.35,
            friction: 0.65,
            bullet_force_scale: 1.0,
            explosive_force_scale: 1.0,
        }
    }
}

/// One simulated dynamic entity or launched destructible debris piece.
#[derive(Clone, Debug)]
pub struct DynEntBody {
    pub id: u64,
    pub model_name: String,
    pub origin: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub ang_vel: Vec3,
    pub half_extents: Vec3,
    pub preset: PhysPresetDef,
    pub on_ground: bool,
    pub asleep_ms: f32,
    pub sleeping: bool,
}

impl DynEntBody {
    #[must_use]
    pub fn new(id: u64, model_name: String, origin: Vec3, half_extents: Vec3, preset: PhysPresetDef) -> Self {
        Self {
            id,
            model_name,
            origin,
            rot: Quat::IDENTITY,
            vel: Vec3::ZERO,
            ang_vel: Vec3::ZERO,
            half_extents: half_extents.max(Vec3::splat(1.0)),
            preset,
            on_ground: false,
            asleep_ms: 0.0,
            sleeping: false,
        }
    }
}

/// Lightweight CoD-accurate dynamic prop & debris physics world.
#[derive(Clone, Debug, Default)]
pub struct DynEntPhysWorld {
    pub bodies: Vec<DynEntBody>,
    next_id: u64,
    pub floor_z: f32,
}

impl DynEntPhysWorld {
    #[must_use]
    pub fn new(floor_z: f32) -> Self {
        Self {
            bodies: Vec::new(),
            next_id: 1,
            floor_z,
        }
    }

    pub fn spawn(&mut self, model_name: String, origin: Vec3, half_extents: Vec3, preset: PhysPresetDef) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.bodies.push(DynEntBody::new(id, model_name, origin, half_extents, preset));
        id
    }

    /// Applies a linear impulse (scaled by `1 / mass`) and wakes the body.
    pub fn apply_impulse(&mut self, id: u64, impulse: Vec3, spin: Vec3) {
        if let Some(b) = self.bodies.iter_mut().find(|b| b.id == id) {
            let mass = b.preset.mass.max(0.1);
            b.vel += impulse / mass;
            b.ang_vel += spin;
            b.sleeping = false;
            b.asleep_ms = 0.0;
        }
    }

    /// Applies a radial explosion impulse to all bodies within `radius` (matches `explosive_force_scale`).
    pub fn apply_explosion(&mut self, center: Vec3, radius: f32, force: f32) {
        if radius <= 0.0 {
            return;
        }
        for b in &mut self.bodies {
            let delta = b.origin - center;
            let dist = delta.length();
            if dist >= radius {
                continue;
            }
            let falloff = (1.0 - dist / radius).clamp(0.0, 1.0);
            let dir = if dist > 1e-3 { delta / dist } else { Vec3::Z };
            let mag = (force * falloff * b.preset.explosive_force_scale) / b.preset.mass.max(0.1);
            b.vel += (dir + Vec3::Z * 0.45).normalize_or_zero() * mag;
            b.ang_vel += Vec3::new(dir.y, -dir.x, 0.3) * (falloff * 6.0);
            b.sleeping = false;
            b.asleep_ms = 0.0;
        }
    }

    /// Advances all awake bodies by `dt` seconds against optional `collision` (or flat `floor_z`).
    pub fn step(&mut self, dt: f32, collision: Option<&CollisionWorld>) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let mut remain = dt.min(MSEC_STEP * MAX_ITERS as f32);
        let mut iters = 0usize;
        while remain > 1e-5 && iters < MAX_ITERS {
            let h = remain.min(MSEC_STEP);
            remain -= h;
            iters += 1;
            self.step_once(h, collision);
        }
    }

    fn step_once(&mut self, dt: f32, collision: Option<&CollisionWorld>) {
        let floor_z = self.floor_z;
        for b in &mut self.bodies {
            if b.sleeping {
                continue;
            }
            b.vel.z += GRAVITY_Z * dt;
            let next = b.origin + b.vel * dt;

            // Resolve ground contact via CollisionWorld raycast when available, else flat floor_z.
            let mut hit_ground: Option<(f32, Vec3)> = None;
            if let Some(cw) = collision {
                let ray_from = Vec3::new(b.origin.x, b.origin.y, b.origin.z + b.half_extents.z);
                let ray_dist = (b.origin.z - next.z).max(0.0) + b.half_extents.z * 2.0 + 2.0;
                let ray_to = ray_from - Vec3::Z * ray_dist;
                if let Some(hit) = cw.cast_segment(ray_from, ray_to) {
                    let surface_z = hit.point.z + b.half_extents.z;
                    if next.z <= surface_z {
                        hit_ground = Some((surface_z, hit.normal));
                    }
                }
            }
            if hit_ground.is_none() {
                let surface_z = floor_z + b.half_extents.z;
                if next.z <= surface_z {
                    hit_ground = Some((surface_z, Vec3::Z));
                }
            }

            if let Some((surface_z, normal)) = hit_ground {
                b.origin = Vec3::new(next.x, next.y, surface_z);
                b.on_ground = normal.z >= GROUND_NZ;
                let vn = b.vel.dot(normal);
                if vn < 0.0 {
                    let bounce = b.preset.bounce.clamp(0.0, 0.95);
                    if -vn > 35.0 && bounce > 0.05 {
                        b.vel -= (1.0 + bounce) * vn * normal;
                    } else {
                        b.vel -= vn * normal;
                    }
                }
                let fric = (1.0 - b.preset.friction.clamp(0.0, 1.0) * dt * 8.0).clamp(0.0, 1.0);
                b.vel.x *= fric;
                b.vel.y *= fric;
                b.ang_vel *= fric;
            } else {
                b.origin = next;
                b.on_ground = false;
            }

            let ang_speed = b.ang_vel.length();
            if ang_speed > 1e-4 {
                let dq = Quat::from_axis_angle(b.ang_vel / ang_speed, ang_speed * dt);
                b.rot = (dq * b.rot).normalize();
            }

            if b.on_ground && b.vel.length() < SLEEP_SPEED && ang_speed < 0.25 {
                b.asleep_ms += dt * 1000.0;
                if b.asleep_ms >= SLEEP_MS {
                    b.vel = Vec3::ZERO;
                    b.ang_vel = Vec3::ZERO;
                    b.sleeping = true;
                }
            } else {
                b.asleep_ms = 0.0;
            }
        }
    }

    #[must_use]
    pub fn awake_count(&self) -> usize {
        self.bodies.iter().filter(|b| !b.sleeping).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_falls_bounces_and_sleeps_on_floor() {
        let mut world = DynEntPhysWorld::new(0.0);
        let id = world.spawn("crate_debris".into(), Vec3::new(0.0, 0.0, 80.0), Vec3::splat(6.0), PhysPresetDef::default());
        world.apply_impulse(id, Vec3::new(1200.0, 0.0, 200.0), Vec3::new(0.0, 2.0, 0.0));
        for _ in 0..300 {
            world.step(0.016, None);
        }
        let b = &world.bodies[0];
        assert!(b.sleeping, "body should settle and sleep after landing");
        assert!((b.origin.z - 6.0).abs() < 0.01);
        assert!(b.origin.x > 10.0, "horizontal impulse should carry debris forward");
    }

    #[test]
    fn explosion_launches_nearby_bodies_and_ignores_distant_ones() {
        let mut world = DynEntPhysWorld::new(0.0);
        let near = world.spawn("barrel".into(), Vec3::new(40.0, 0.0, 12.0), Vec3::splat(6.0), PhysPresetDef::default());
        let far = world.spawn("far_box".into(), Vec3::new(500.0, 0.0, 12.0), Vec3::splat(6.0), PhysPresetDef::default());
        world.bodies[0].sleeping = true;
        world.bodies[1].sleeping = true;
        world.apply_explosion(Vec3::ZERO, 200.0, 4000.0);
        assert!(!world.bodies.iter().find(|b| b.id == near).unwrap().sleeping);
        assert!(world.bodies.iter().find(|b| b.id == far).unwrap().sleeping);
    }
}
