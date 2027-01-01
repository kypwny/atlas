//! 1:1 Call of Duty first-person player movement (`PM_Move`) against [`CollisionWorld`].
//!
//! Uses authentic CoD engine constants (Z-up, inches):
//! - Stand / Crouch / Prone eye heights: `60u` / `40u` / `11u` (hull heights `70u` / `50u` / `30u`)
//! - `g_speed = 190 u/s` (sprint `285 u/s`, crouch `123.5 u/s`, prone `57 u/s`)
//! - `g_gravity = 800 u/s²`, `jump_height = 39u` (`vz ≈ 249.8 u/s`), `step_height = 18u`

use crate::physics::CollisionWorld;
use glam::Vec3;

pub const PLAYER_RADIUS: f32 = 15.0;
pub const STEP_HEIGHT: f32 = 18.0;
pub const GRAVITY: f32 = 800.0;
/// `sqrt(2 * g_gravity * jump_height)` for `g_gravity = 800`, `jump_height = 39`.
pub const JUMP_VELOCITY: f32 = 249.7999;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stance {
    #[default]
    Stand,
    Crouch,
    Prone,
}

impl Stance {
    #[must_use]
    pub const fn eye_height(self) -> f32 {
        match self {
            Self::Stand => 60.0,
            Self::Crouch => 40.0,
            Self::Prone => 11.0,
        }
    }

    #[must_use]
    pub const fn hull_height(self) -> f32 {
        match self {
            Self::Stand => 70.0,
            Self::Crouch => 50.0,
            Self::Prone => 30.0,
        }
    }

    #[must_use]
    pub const fn speed(self, sprinting: bool) -> f32 {
        match self {
            Self::Stand if sprinting => 285.0,
            Self::Stand => 190.0,
            Self::Crouch => 123.5,
            Self::Prone => 57.0,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stand => "Stand",
            Self::Crouch => "Crouch",
            Self::Prone => "Prone",
        }
    }
}

/// Frame input for [`PlayerState::step`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MoveInput {
    /// Forward/back wish (`-1.0..=1.0`).
    pub forward: f32,
    /// Right/left strafe wish (`-1.0..=1.0`).
    pub right: f32,
    pub jump: bool,
    pub sprint: bool,
    pub toggle_crouch: bool,
    pub toggle_prone: bool,
    /// Horizontal camera yaw in radians (matching `viewer::Camera::yaw`).
    pub yaw: f32,
}

/// Live CoD player physical state (feet position `pos`, velocity `vel`, stance, and ground state).
#[derive(Clone, Debug)]
pub struct PlayerState {
    pub pos: Vec3,
    pub vel: Vec3,
    pub stance: Stance,
    pub eye_z: f32,
    pub grounded: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            vel: Vec3::ZERO,
            stance: Stance::Stand,
            eye_z: Stance::Stand.eye_height(),
            grounded: false,
        }
    }
}

impl PlayerState {
    /// Spawns the player with their eyes at `eye_pos`.
    #[must_use]
    pub fn from_eye(eye_pos: Vec3) -> Self {
        Self {
            pos: Vec3::new(eye_pos.x, eye_pos.y, eye_pos.z - Stance::Stand.eye_height()),
            vel: Vec3::ZERO,
            stance: Stance::Stand,
            eye_z: Stance::Stand.eye_height(),
            grounded: false,
        }
    }

    /// World-space eye position of the player camera.
    #[must_use]
    pub fn eye_pos(&self) -> Vec3 {
        Vec3::new(self.pos.x, self.pos.y, self.pos.z + self.eye_z)
    }

    /// Advances the player by `dt` seconds against `world` (falls back to `Z = 0` plane if `world` is empty).
    pub fn step(&mut self, input: MoveInput, dt: f32, world: &CollisionWorld) {
        let dt = dt.clamp(1e-4, 0.05);

        if input.toggle_crouch {
            self.stance = if self.stance == Stance::Crouch { Stance::Stand } else { Stance::Crouch };
        }
        if input.toggle_prone {
            self.stance = if self.stance == Stance::Prone { Stance::Stand } else { Stance::Prone };
        }
        if input.jump && self.stance != Stance::Stand {
            self.stance = Stance::Stand;
        }

        // Smooth eye-height transition matching CoD's viewheight lerp.
        let target_eye = self.stance.eye_height();
        self.eye_z += (target_eye - self.eye_z) * (dt * 14.0).min(1.0);

        // Horizontal wish direction from camera yaw (`Camera::axes` convention: forward = -cos(yaw), -sin(yaw)).
        let fwd = Vec3::new(-input.yaw.cos(), -input.yaw.sin(), 0.0).normalize_or_zero();
        let right = Vec3::new(-fwd.y, fwd.x, 0.0);
        let wish = (fwd * input.forward + right * input.right).normalize_or_zero();
        let max_speed = self.stance.speed(input.sprint && input.forward > 0.25);

        if self.grounded {
            // Ground friction + acceleration.
            let hvel = Vec3::new(self.vel.x, self.vel.y, 0.0);
            let speed = hvel.length();
            if speed > 0.1 {
                let drop = speed.max(100.0) * 5.5 * dt;
                let next = (speed - drop).max(0.0) / speed;
                self.vel.x *= next;
                self.vel.y *= next;
            }
            let cur_along = self.vel.x * wish.x + self.vel.y * wish.y;
            let add = (max_speed - cur_along).max(0.0);
            let accel = (9.0 * max_speed * dt).min(add);
            self.vel.x += wish.x * accel;
            self.vel.y += wish.y * accel;
            if input.jump {
                self.vel.z = JUMP_VELOCITY;
                self.grounded = false;
            }
        } else {
            // Air control (gentle Quake/CoD strafe accel) + gravity.
            let cur_along = self.vel.x * wish.x + self.vel.y * wish.y;
            let add = (max_speed * 0.45 - cur_along).max(0.0);
            let accel = (2.0 * max_speed * dt).min(add);
            self.vel.x += wish.x * accel;
            self.vel.y += wish.y * accel;
            self.vel.z -= GRAVITY * dt;
        }

        // Horizontal move with step-up + wall slide.
        let hstep = Vec3::new(self.vel.x * dt, self.vel.y * dt, 0.0);
        if hstep.length_squared() > 1e-8 {
            self.move_horizontal(hstep, world);
        }

        // Vertical move + ground probe.
        let dz = self.vel.z * dt;
        let next_z = self.pos.z + dz;
        if world.is_empty() {
            if next_z <= 0.0 {
                self.pos.z = 0.0;
                self.vel.z = 0.0;
                self.grounded = true;
            } else {
                self.pos.z = next_z;
                self.grounded = false;
            }
            return;
        }

        // Ceiling check when rising.
        if dz > 0.0 {
            let head = self.pos + Vec3::new(0.0, 0.0, self.stance.hull_height() - 4.0);
            if let Some(hit) = world.cast_segment(head, head + Vec3::Z * (dz + 4.0)) {
                self.pos.z += (hit.toi - 4.0).max(0.0);
                self.vel.z = 0.0;
                self.grounded = false;
                return;
            }
        }

        // Downward ground probe from waist height.
        let probe_start = Vec3::new(self.pos.x, self.pos.y, next_z + STEP_HEIGHT);
        let probe_dist = STEP_HEIGHT + if self.grounded { 14.0 } else { 2.0 };
        if let Some(hit) = world.cast_segment(probe_start, probe_start - Vec3::Z * probe_dist)
            && hit.normal.z >= 0.7
            && self.vel.z <= 0.0
        {
            self.pos.z = hit.point.z;
            self.vel.z = 0.0;
            self.grounded = true;
        } else {
            self.pos.z = next_z;
            self.grounded = false;
        }
    }

    fn move_horizontal(&mut self, delta: Vec3, world: &CollisionWorld) {
        if world.is_empty() {
            self.pos += delta;
            return;
        }
        let dist = delta.length();
        let dir = delta / dist;
        let ankle = self.pos + Vec3::new(0.0, 0.0, 8.0);
        let waist = self.pos + Vec3::new(0.0, 0.0, STEP_HEIGHT + 8.0);
        if let Some(hit) = world.cast_segment(ankle, ankle + dir * (dist + PLAYER_RADIUS))
            .or_else(|| world.cast_segment(waist, waist + dir * (dist + PLAYER_RADIUS)))
        {
            // Try stepping up over a stair/curb <= STEP_HEIGHT.
            let step_clear = world.cast_segment(waist, waist + dir * (dist + PLAYER_RADIUS)).is_none();
            if self.grounded && step_clear && hit.normal.z < 0.7 {
                let down_start = Vec3::new(self.pos.x + delta.x, self.pos.y + delta.y, self.pos.z + STEP_HEIGHT + 6.0);
                if let Some(floor) = world.cast_segment(down_start, down_start - Vec3::Z * (STEP_HEIGHT + 10.0))
                    && floor.normal.z >= 0.7
                    && floor.point.z - self.pos.z <= STEP_HEIGHT + 0.5
                {
                    self.pos.x += delta.x;
                    self.pos.y += delta.y;
                    self.pos.z = floor.point.z;
                    return;
                }
            }
            // Slide along wall normal.
            let n2 = Vec3::new(hit.normal.x, hit.normal.y, 0.0).normalize_or_zero();
            let slide = delta - n2 * delta.dot(n2);
            let sdist = slide.length();
            if sdist > 1e-4 && world.cast_segment(waist, waist + (slide / sdist) * (sdist + PLAYER_RADIUS)).is_none() {
                self.pos += slide;
            }
            let vn = self.vel.x * n2.x + self.vel.y * n2.y;
            if vn < 0.0 {
                self.vel.x -= n2.x * vn;
                self.vel.y -= n2.y * vn;
            }
        } else {
            self.pos += delta;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_reaches_cod_39u_peak_and_lands() {
        let world = CollisionWorld::new();
        let mut p = PlayerState { grounded: true, ..Default::default() };
        let mut peak = 0.0f32;
        for step in 0..80 {
            let inp = MoveInput { jump: step == 0, ..Default::default() };
            p.step(inp, 1.0 / 60.0, &world);
            peak = peak.max(p.pos.z);
        }
        assert!((peak - 39.0).abs() < 2.5, "expected ~39u CoD jump peak, got {peak}");
        assert!(p.grounded && p.pos.z.abs() < 1e-3);
    }

    #[test]
    fn stance_transitions_adjust_eye_height() {
        let world = CollisionWorld::new();
        let mut p = PlayerState { grounded: true, ..Default::default() };
        p.step(MoveInput { toggle_crouch: true, ..Default::default() }, 0.016, &world);
        assert_eq!(p.stance, Stance::Crouch);
        for _ in 0..40 {
            p.step(MoveInput::default(), 0.016, &world);
        }
        assert!((p.eye_z - 40.0).abs() < 0.5);
    }

    #[test]
    fn walks_over_16u_step_on_triangle_mesh() {
        // Floor at z=0, step ledge at x>=40, z=14.
        let verts = vec![
            Vec3::new(-100.0, -100.0, 0.0), Vec3::new(100.0, -100.0, 0.0), Vec3::new(100.0, 100.0, 0.0), Vec3::new(-100.0, 100.0, 0.0),
            Vec3::new(30.0, -100.0, 14.0), Vec3::new(100.0, -100.0, 14.0), Vec3::new(100.0, 100.0, 14.0), Vec3::new(30.0, 100.0, 14.0),
            // Vertical riser at x=30
            Vec3::new(30.0, -100.0, 0.0), Vec3::new(30.0, 100.0, 0.0),
        ];
        let tris = vec![
            [0, 1, 2], [0, 2, 3],
            [4, 5, 6], [4, 6, 7],
            [8, 9, 7], [8, 7, 4],
        ];
        let world = CollisionWorld::from_triangles(&verts, &tris);
        let mut p = PlayerState { pos: Vec3::new(0.0, 0.0, 0.0), grounded: true, ..Default::default() };
        // yaw = PI => forward = +X; walk ~0.4s so player steps onto [30..100] ledge without walking off x=100.
        for _ in 0..26 {
            p.step(MoveInput { forward: 1.0, yaw: std::f32::consts::PI, ..Default::default() }, 1.0 / 60.0, &world);
        }
        assert!(p.pos.x > 32.0 && p.pos.x < 95.0 && (p.pos.z - 14.0).abs() < 1.0, "player failed to step onto 14u ledge: pos={:?}", p.pos);
    }
}
