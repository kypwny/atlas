//! Authentic Call of Duty first-person viewmodel kinematics (`CG_CalculateWeaponPosition`).
//!
//! Combines:
//! - First-order exponential look-sway spring (`SWAY_HALF_LIFE_SECONDS = 0.050`, `180°/s` ref rate, `0.25` gain)
//! - Stance static offsets (`Stand` / `Crouch` / `Prone`), damped cleanly during ADS
//! - CoD figure-8 movement bob waveform (walk & sprint)
//! - Vertical landing spring dip (`on_land`)
//! - Recoil gun kick, breathing sway, ADS sight alignment, and user `viewmodel_offset`

use crate::pose::Xform;
use crate::weapon_def::{WeaponSim, WeaponStats};
use glam::{Quat, Vec3};

pub const SWAY_HALF_LIFE_SECONDS: f32 = 0.050;
pub const SWAY_REFERENCE_RATE_DEG_S: f32 = 180.0;
pub const SWAY_ASSET_GAIN: f32 = 0.25;
/// Compressed depth-range scale used by retail CoD for the FPV viewmodel pass so barrels do not clip walls.
pub const FPV_DEPTH_RANGE_MAX: f32 = 0.30;

/// Player stance for viewmodel static offsets and eye height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FpvStance {
    #[default]
    Stand,
    Crouch,
    Prone,
}

impl FpvStance {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Stand, "Stand"),
        (Self::Crouch, "Crouch"),
        (Self::Prone, "Prone"),
    ];

    /// CoD stance eye height above the floor (inches).
    #[must_use]
    pub const fn eye_height(self) -> f32 {
        match self {
            Self::Stand => 60.0,
            Self::Crouch => 40.0,
            Self::Prone => 11.0,
        }
    }

    /// Subtle CoD stance static viewmodel offset `[forward, left, up]` in view space (damped to 0 in ADS).
    #[must_use]
    pub const fn static_offset(self) -> [f32; 3] {
        match self {
            Self::Stand => [0.0, 0.0, 0.0],
            Self::Crouch => [-0.45, 0.35, -0.55],
            Self::Prone => [-0.85, 0.65, -0.95],
        }
    }
}

/// Hip or ADS look-sway parameters derived from `WeaponDef`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponSwayParams {
    pub max_angle: f32,
    pub pitch_scale: f32,
    pub yaw_scale: f32,
    pub horiz_scale: f32,
    pub vert_scale: f32,
}

impl Default for WeaponSwayParams {
    fn default() -> Self {
        Self {
            max_angle: 8.0,
            pitch_scale: 0.35,
            yaw_scale: 0.35,
            horiz_scale: 0.12,
            vert_scale: 0.10,
        }
    }
}

impl WeaponSwayParams {
    #[must_use]
    pub fn from_stats(stats: &WeaponStats) -> (Self, Self) {
        let h = stats.sway_horiz_scale.unwrap_or(1.0).clamp(0.0, 3.0);
        let hip = Self {
            max_angle: 8.0,
            pitch_scale: 0.35 * h,
            yaw_scale: 0.35 * h,
            horiz_scale: 0.12 * h,
            vert_scale: 0.10 * h,
        };
        let ads = Self {
            max_angle: 2.5,
            pitch_scale: 0.12 * h,
            yaw_scale: 0.12 * h,
            horiz_scale: 0.03 * h,
            vert_scale: 0.025 * h,
        };
        (hip, ads)
    }

    #[must_use]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            max_angle: mix(self.max_angle, other.max_angle),
            pitch_scale: mix(self.pitch_scale, other.pitch_scale),
            yaw_scale: mix(self.yaw_scale, other.yaw_scale),
            horiz_scale: mix(self.horiz_scale, other.horiz_scale),
            vert_scale: mix(self.vert_scale, other.vert_scale),
        }
    }
}

/// First-order look-velocity sway spring + landing dip + stance interpolation state.
#[derive(Clone, Debug, Default)]
pub struct FpvKinematics {
    last_angles_deg: Option<[f32; 2]>,
    filtered_rate: [f32; 2],
    /// Current sway outputs: `[horiz, vert, pitch_deg, yaw_deg]`.
    pub sway: [f32; 4],
    pub stance: FpvStance,
    pub eye_z_smooth: f32,
    pub bob_phase: f32,
    pub bob_amp: f32,
    pub land_dip: f32,
    pub land_vel: f32,
}

impl FpvKinematics {
    pub fn reset(&mut self) {
        *self = Self {
            eye_z_smooth: FpvStance::Stand.eye_height(),
            ..Self::default()
        };
    }

    /// Triggers a vertical landing spring impulse (matching `viewweapon_land_origin_z`).
    pub fn on_land(&mut self, impact_speed: f32) {
        let mag = (impact_speed.abs() / 320.0).clamp(0.0, 1.5);
        self.land_vel -= mag * 14.0;
    }

    /// Advances look-sway spring, movement bob, stance eye smoothing, and landing dip.
    pub fn step(
        &mut self,
        dt: f32,
        yaw_rad: f32,
        pitch_rad: f32,
        ads_blend: f32,
        moving_speed: f32,
        sprinting: bool,
        grounded: bool,
        stats: &WeaponStats,
    ) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let angles_deg = [pitch_rad.to_degrees(), yaw_rad.to_degrees()];
        let decay = 0.5f32.powf(dt / SWAY_HALF_LIFE_SECONDS);

        if let Some(prev) = self.last_angles_deg {
            let dp = (angles_deg[0] - prev[0]) / dt;
            let mut dy = angles_deg[1] - prev[1];
            if dy > 180.0 {
                dy -= 360.0;
            } else if dy < -180.0 {
                dy += 360.0;
            }
            let dy_rate = dy / dt;
            self.filtered_rate[0] = self.filtered_rate[0] * decay + dp * (1.0 - decay);
            self.filtered_rate[1] = self.filtered_rate[1] * decay + dy_rate * (1.0 - decay);
        }
        self.last_angles_deg = Some(angles_deg);

        let (hip, ads) = WeaponSwayParams::from_stats(stats);
        let p = hip.lerp(ads, ads_blend);
        let drive_p = (self.filtered_rate[0] / SWAY_REFERENCE_RATE_DEG_S).clamp(-1.0, 1.0);
        let drive_y = (self.filtered_rate[1] / SWAY_REFERENCE_RATE_DEG_S).clamp(-1.0, 1.0);
        let limit = p.max_angle.abs() * SWAY_ASSET_GAIN;
        self.sway = [
            drive_y * limit * p.horiz_scale,
            drive_p * limit * p.vert_scale,
            drive_p * limit * p.pitch_scale,
            drive_y * limit * p.yaw_scale,
        ];

        // Smooth stance eye-height transition.
        let target_eye = self.stance.eye_height();
        if self.eye_z_smooth <= 1.0 {
            self.eye_z_smooth = target_eye;
        } else {
            self.eye_z_smooth += (target_eye - self.eye_z_smooth) * (dt * 12.0).min(1.0);
        }

        // CoD figure-8 movement bob waveform.
        let target_amp = if grounded && moving_speed > 10.0 {
            let norm = (moving_speed / 190.0).clamp(0.0, 1.6);
            if sprinting { norm * 1.15 } else { norm * 0.85 }
        } else {
            0.0
        };
        self.bob_amp += (target_amp - self.bob_amp) * (dt * 10.0).min(1.0);
        if self.bob_amp > 0.005 {
            self.bob_phase += dt * if sprinting { 11.5 } else { 8.5 };
        }

        // Critically damped vertical landing dip spring.
        let k = 120.0;
        let c = 18.0;
        let acc = -k * self.land_dip - c * self.land_vel;
        self.land_vel += acc * dt;
        self.land_dip = (self.land_dip + self.land_vel * dt).clamp(-2.5, 1.0);
        if self.land_dip.abs() < 0.001 && self.land_vel.abs() < 0.001 {
            self.land_dip = 0.0;
            self.land_vel = 0.0;
        }
    }

    /// Computes the local view-space weapon placement [`Xform`] (before world eye + look transform).
    ///
    /// When `tag_ads_xf` is provided (sampled from the weapon's `viewmodel_*_ads_up` `tag_ads` track
    /// at `sim.ads_blend`), it drives the authentic CoD sight alignment directly instead of guessing.
    #[must_use]
    pub fn local_placement(
        &self,
        sim: &WeaponSim,
        stats: &WeaponStats,
        user_offset: [f32; 3],
        tag_ads_xf: Option<Xform>,
        fp_mode: bool,
    ) -> Xform {
        let ads_damp = 1.0 - sim.ads_blend * 0.85;
        let sway_scale = stats.sway_horiz_scale.unwrap_or(1.0).clamp(0.0, 3.0) * ads_damp;
        let breath_y = (sim.time * 1.45).sin() * 0.12 * sway_scale;
        let breath_z = (sim.time * 2.9).sin() * 0.08 * sway_scale;

        let bob_y = self.bob_phase.sin() * 0.42 * self.bob_amp * ads_damp;
        let bob_z = (self.bob_phase * 2.0).cos().abs() * -0.32 * self.bob_amp * ads_damp;

        let stance_ofs = self.stance.static_offset();
        let (ads_pos, ads_rot) = if fp_mode && sim.ads_blend > 1e-4 {
            if let Some(xf) = tag_ads_xf {
                (xf.pos, xf.rot)
            } else {
                let t = sim.ads_blend * sim.ads_blend * (3.0 - 2.0 * sim.ads_blend);
                (Vec3::new(-1.5, 2.5, 1.2) * t, Quat::IDENTITY)
            }
        } else {
            (Vec3::ZERO, Quat::IDENTITY)
        };

        let pos = Vec3::new(
            user_offset[0] + stance_ofs[0] * ads_damp - sim.gun_kick[2] * 0.14 + ads_pos.x,
            user_offset[1] + stance_ofs[1] * ads_damp - self.sway[0] + breath_y + bob_y + ads_pos.y,
            user_offset[2] + stance_ofs[2] * ads_damp + self.sway[1] + breath_z + bob_z + self.land_dip * ads_damp + ads_pos.z,
        );
        let rot = ads_rot
            * Quat::from_euler(
                glam::EulerRot::YXZ,
                (sim.gun_kick[1] * 0.28 - self.sway[3]).to_radians(),
                (sim.gun_kick[0] * 0.38 - self.sway[2]).to_radians(),
                ((sim.time * 1.45).sin() * 0.35 * sway_scale + self.bob_phase.sin() * 0.9 * self.bob_amp * ads_damp).to_radians(),
            );
        Xform { rot, pos }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_sway_responds_to_turn_rate_and_decays_to_zero() {
        let mut kin = FpvKinematics::default();
        let stats = WeaponStats::default();
        kin.step(0.016, 0.0, 0.0, 0.0, 0.0, false, true, &stats);
        // Sharp yaw turn should produce non-zero horizontal & yaw sway.
        kin.step(0.016, 0.4, 0.0, 0.0, 0.0, false, true, &stats);
        assert!(kin.sway[0].abs() > 1e-4 && kin.sway[3].abs() > 1e-4);
        // Holding still decays sway smoothly back near zero.
        for _ in 0..40 {
            kin.step(0.016, 0.4, 0.0, 0.0, 0.0, false, true, &stats);
        }
        assert!(kin.sway[0].abs() < 1e-3);
    }

    #[test]
    fn landing_dip_deflects_downward_and_recovers() {
        let mut kin = FpvKinematics::default();
        let stats = WeaponStats::default();
        kin.on_land(300.0);
        kin.step(0.02, 0.0, 0.0, 0.0, 0.0, false, true, &stats);
        assert!(kin.land_dip < -0.05, "expected downward dip, got {}", kin.land_dip);
        for _ in 0..120 {
            kin.step(0.016, 0.0, 0.0, 0.0, 0.0, false, true, &stats);
        }
        assert!(kin.land_dip.abs() < 0.01);
    }
}
