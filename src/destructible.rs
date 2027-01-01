//! Multi-piece, multi-stage Call of Duty `DestructibleDef` state machine.
//!
//! Models retail destructible props (vehicles, barrels, crates, electronics):
//! - Up to 5 damage stages per piece with fractional `break_health` thresholds and optional `max_time` auto-advance.
//! - Parent damage propagation (`parent_piece`, `parent_damage_percent`).
//! - Emits concrete rendering & simulation events (`SpawnFx`, `PlaySound`, `SpawnDebris`) and computes
//!   the exact 192-bit [`HidePartBits`] mask for [`crate::dobj::DObj`].

use crate::dobj::HidePartBits;
use glam::Vec3;

/// One damage stage on a [`DestructiblePiece`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DestructibleStage {
    pub show_bone: Option<String>,
    /// Stage remains active while `piece_health >= piece.health * break_health`.
    pub break_health: f32,
    /// Optional timed auto-advance (seconds; `0.0` = disabled).
    pub max_time: f32,
    pub break_effect: Option<String>,
    pub break_effect_looping: bool,
    pub break_sound: Option<String>,
    pub loop_sound: Option<String>,
    pub spawn_models: [Option<String>; 3],
}

/// One breakable sub-part of a [`DestructibleDef`].
#[derive(Clone, Debug, PartialEq)]
pub struct DestructiblePiece {
    pub name: String,
    pub stages: [DestructibleStage; 5],
    pub parent_piece: Option<usize>,
    pub parent_damage_percent: f32,
    pub bullet_damage_scale: f32,
    pub explosive_damage_scale: f32,
    pub health: i32,
    pub launch_vel: Option<Vec3>,
    /// MSB-first hide bits covering all alternate damage-stage bones owned by this piece.
    pub hide_bones: [u32; 5],
}

impl DestructiblePiece {
    /// Returns the active stage index for `health` (matching CoD's `DestructiblePiece::stage`).
    #[must_use]
    pub fn stage_for_health(&self, piece_index: usize, health: i16) -> Option<usize> {
        for (i, st) in self.stages.iter().enumerate() {
            if f32::from(health) >= self.health as f32 * st.break_health {
                return st.show_bone.as_ref().map(|_| i);
            }
            if st.show_bone.is_none() {
                return if piece_index == 0 { i.checked_sub(1) } else { None };
            }
        }
        None
    }
}

/// Authored destructible asset definition.
#[derive(Clone, Debug, PartialEq)]
pub struct DestructibleDef {
    pub name: String,
    pub model: String,
    pub pieces: Vec<DestructiblePiece>,
}

/// Visual / audio / physics events emitted when a destructible piece transitions stages.
#[derive(Clone, Debug, PartialEq)]
pub enum DestructibleEvent {
    StageChanged { piece: usize, new_stage: Option<usize> },
    SpawnFx { piece: usize, effect: String, looping: bool },
    PlaySound { piece: usize, alias: String, looping: bool },
    SpawnDebris { piece: usize, model: String, launch_vel: Vec3 },
}

/// Live runtime state of one destructible instance in a 3D viewport or map preview.
#[derive(Clone, Debug)]
pub struct DestructibleState {
    pub health: Vec<i16>,
    pub stage: Vec<Option<usize>>,
    pub stage_elapsed: Vec<f32>,
}

impl DestructibleState {
    #[must_use]
    pub fn from_def(def: &DestructibleDef) -> Self {
        let health: Vec<i16> = def
            .pieces
            .iter()
            .map(|p| p.health.clamp(0, i32::from(i16::MAX)) as i16)
            .collect();
        let stage: Vec<Option<usize>> = def
            .pieces
            .iter()
            .enumerate()
            .map(|(i, p)| p.stage_for_health(i, health[i]))
            .collect();
        let stage_elapsed = vec![0.0; def.pieces.len()];
        Self { health, stage, stage_elapsed }
    }

    /// Applies damage to `piece_idx` (propagating to parent if configured) and returns any stage-transition events.
    pub fn apply_damage(
        &mut self,
        def: &DestructibleDef,
        piece_idx: usize,
        raw_damage: f32,
        is_explosive: bool,
    ) -> Vec<DestructibleEvent> {
        let mut events = Vec::new();
        self.apply_damage_inner(def, piece_idx, raw_damage, is_explosive, &mut events, 0);
        events
    }

    fn apply_damage_inner(
        &mut self,
        def: &DestructibleDef,
        piece_idx: usize,
        raw_damage: f32,
        is_explosive: bool,
        events: &mut Vec<DestructibleEvent>,
        depth: usize,
    ) {
        if depth > 8 || raw_damage <= 0.0 {
            return;
        }
        let Some(piece) = def.pieces.get(piece_idx) else { return };
        let Some(hp) = self.health.get_mut(piece_idx) else { return };
        let scale = if is_explosive { piece.explosive_damage_scale } else { piece.bullet_damage_scale };
        let dmg = (raw_damage * scale.max(0.0)).round() as i32;
        if dmg <= 0 {
            return;
        }
        *hp = (i32::from(*hp) - dmg).max(0) as i16;
        let new_stage = piece.stage_for_health(piece_idx, *hp);
        if self.stage.get(piece_idx).copied().flatten() != new_stage {
            self.stage[piece_idx] = new_stage;
            self.stage_elapsed[piece_idx] = 0.0;
            self.emit_stage_events(piece_idx, piece, new_stage, events);
        }
        if let Some(parent) = piece.parent_piece
            && piece.parent_damage_percent > 0.0
            && parent != piece_idx
        {
            self.apply_damage_inner(
                def,
                parent,
                raw_damage * piece.parent_damage_percent,
                is_explosive,
                events,
                depth + 1,
            );
        }
    }

    /// Advances timed stages (e.g. burning vehicle -> explosion after `max_time` seconds).
    pub fn step(&mut self, def: &DestructibleDef, dt: f32) -> Vec<DestructibleEvent> {
        let mut events = Vec::new();
        if !dt.is_finite() || dt <= 0.0 {
            return events;
        }
        for (i, piece) in def.pieces.iter().enumerate() {
            let Some(st_idx) = self.stage.get(i).copied().flatten() else { continue };
            let Some(st) = piece.stages.get(st_idx) else { continue };
            if st.max_time > 0.0 {
                self.stage_elapsed[i] += dt;
                if self.stage_elapsed[i] >= st.max_time {
                    self.stage_elapsed[i] = 0.0;
                    let next = (st_idx + 1 < piece.stages.len())
                        .then_some(st_idx + 1)
                        .filter(|&n| piece.stages[n].show_bone.is_some());
                    self.stage[i] = next;
                    self.emit_stage_events(i, piece, next, &mut events);
                }
            }
        }
        events
    }

    fn emit_stage_events(
        &self,
        piece_idx: usize,
        piece: &DestructiblePiece,
        new_stage: Option<usize>,
        events: &mut Vec<DestructibleEvent>,
    ) {
        events.push(DestructibleEvent::StageChanged { piece: piece_idx, new_stage });
        let Some(st) = new_stage.and_then(|idx| piece.stages.get(idx)) else { return };
        if let Some(fx) = &st.break_effect {
            events.push(DestructibleEvent::SpawnFx {
                piece: piece_idx,
                effect: fx.clone(),
                looping: st.break_effect_looping,
            });
        }
        if let Some(snd) = &st.break_sound {
            events.push(DestructibleEvent::PlaySound {
                piece: piece_idx,
                alias: snd.clone(),
                looping: false,
            });
        }
        if let Some(loop_snd) = &st.loop_sound {
            events.push(DestructibleEvent::PlaySound {
                piece: piece_idx,
                alias: loop_snd.clone(),
                looping: true,
            });
        }
        let vel = piece.launch_vel.unwrap_or(Vec3::new(0.0, 0.0, 140.0));
        for m in st.spawn_models.iter().flatten() {
            events.push(DestructibleEvent::SpawnDebris {
                piece: piece_idx,
                model: m.clone(),
                launch_vel: vel,
            });
        }
    }

    /// Computes the exact 192-bit [`HidePartBits`] mask for [`crate::dobj::DObj`].
    #[must_use]
    pub fn hide_parts(&self, def: &DestructibleDef, bone_names: &[String]) -> HidePartBits {
        let mut words = [0u32; 6];
        for piece in &def.pieces {
            for (w, h) in words.iter_mut().zip(piece.hide_bones) {
                *w |= h;
            }
        }
        let mut bits = HidePartBits::from_words(words);
        for (i, piece) in def.pieces.iter().enumerate() {
            if let Some(st_idx) = self.stage.get(i).copied().flatten()
                && let Some(show_name) = piece.stages.get(st_idx).and_then(|s| s.show_bone.as_deref())
                && let Some(bone) = bone_names.iter().position(|b| b.eq_ignore_ascii_case(show_name))
            {
                bits.clear_bone(bone);
            }
        }
        bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_car() -> DestructibleDef {
        let mut body_hide = [0u32; 5];
        body_hide[0] = (0x8000_0000 >> 0) | (0x8000_0000 >> 1);
        let mut door_hide = [0u32; 5];
        door_hide[0] = 0x8000_0000 >> 2;
        DestructibleDef {
            name: "veh_sedan".into(),
            model: "veh_sedan_destructible".into(),
            pieces: vec![
                DestructiblePiece {
                    name: "body".into(),
                    stages: [
                        DestructibleStage { show_bone: Some("tag_body_intact".into()), break_health: 0.5, ..Default::default() },
                        DestructibleStage {
                            show_bone: Some("tag_body_burning".into()),
                            break_health: 0.0,
                            max_time: 2.0,
                            break_effect: Some("fx/fire_car".into()),
                            break_effect_looping: true,
                            spawn_models: [Some("veh_sedan_hood_debris".into()), None, None],
                            ..Default::default()
                        },
                        DestructibleStage::default(),
                        DestructibleStage::default(),
                        DestructibleStage::default(),
                    ],
                    parent_piece: None,
                    parent_damage_percent: 0.0,
                    bullet_damage_scale: 1.0,
                    explosive_damage_scale: 2.0,
                    health: 200,
                    launch_vel: Some(Vec3::new(0.0, 0.0, 220.0)),
                    hide_bones: body_hide,
                },
                DestructiblePiece {
                    name: "door".into(),
                    stages: [
                        DestructibleStage { show_bone: Some("tag_door_fl".into()), break_health: 0.25, ..Default::default() },
                        DestructibleStage::default(),
                        DestructibleStage::default(),
                        DestructibleStage::default(),
                        DestructibleStage::default(),
                    ],
                    parent_piece: Some(0),
                    parent_damage_percent: 0.5,
                    bullet_damage_scale: 1.0,
                    explosive_damage_scale: 1.0,
                    health: 100,
                    launch_vel: None,
                    hide_bones: door_hide,
                },
            ],
        }
    }

    #[test]
    fn damage_transitions_stages_propagates_to_parent_and_updates_hide_bits() {
        let def = sample_car();
        let bones: Vec<String> = ["tag_body_intact", "tag_body_burning", "tag_door_fl"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let mut st = DestructibleState::from_def(&def);
        let initial = st.hide_parts(&def, &bones);
        assert!(!initial.is_hidden(0));
        assert!(initial.is_hidden(1));
        assert!(!initial.is_hidden(2));

        // 120 explosive damage on door -> breaks door (<25 HP) and propagates 60 * 2.0 = 120 to body (<100 HP -> stage 1!).
        let evs = st.apply_damage(&def, 1, 120.0, true);
        assert!(evs.iter().any(|e| matches!(e, DestructibleEvent::SpawnFx { effect, .. } if effect == "fx/fire_car")));
        assert!(evs.iter().any(|e| matches!(e, DestructibleEvent::SpawnDebris { model, .. } if model == "veh_sedan_hood_debris")));
        let after = st.hide_parts(&def, &bones);
        assert!(after.is_hidden(0));
        assert!(!after.is_hidden(1), "burning body bone should now be visible");
        assert!(after.is_hidden(2), "broken door should now be hidden");
    }
}
