//! Posing a skeleton with an animation and skinning a model with it (on the CPU).
//!
//! Each bone's local transform is the animation's rotation / translation where it drives that bone (matched by bone
//! name) and the model's own local pose otherwise; world transforms follow down the parent chain. A vertex is moved by
//! the weighted sum of `posed * inverse(bind)` of its bones.

use crate::anim::Animation;
use crate::model::Model;
use crate::modelindex::Skeleton;
use glam::{Quat, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct Xform {
    pub rot: Quat,
    pub pos: Vec3,
}

impl Xform {
    pub const IDENTITY: Xform = Xform { rot: Quat::IDENTITY, pos: Vec3::ZERO };

    /// `self` applied after `child` (parent * child).
    pub fn then(self, child: Xform) -> Xform {
        Xform { rot: self.rot * child.rot, pos: self.pos + self.rot * child.pos }
    }

    pub fn inverse(self) -> Xform {
        let r = self.rot.inverse();
        Xform { rot: r, pos: -(r * self.pos) }
    }

    pub fn apply(self, p: Vec3) -> Vec3 {
        self.rot * p + self.pos
    }

    /// Interpolates between `self` (`t = 0`) and `other` (`t = 1`).
    pub fn lerp(self, other: Xform, t: f32) -> Xform {
        let t = t.clamp(0.0, 1.0);
        Xform {
            rot: self.rot.slerp(other.rot, t).normalize(),
            pos: self.pos.lerp(other.pos, t),
        }
    }
}

fn quat(q: [f32; 4]) -> Quat {
    Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize()
}

/// The bind pose in model space.
pub fn bind_pose(skel: &Skeleton) -> Vec<Xform> {
    skel.global.iter().map(|(q, p)| Xform { rot: quat(*q), pos: Vec3::from(*p) }).collect()
}

/// Model-space transform of every bone at `frame` of `anim`.
///
/// Follows Call of Duty's `XAnim` convention: hand/body bones in absolute viewmodel animations
/// (`asset_type == 1`) use local translations directly, while descendants of `j_gun` (such as
/// `j_bolt`, `j_slide`, `j_clip`, `j_hammer`, `j_handle`) and relative animations (`asset_type == 0`)
/// apply translations relative to their bind local position (`bind_p + anim_p`).
pub fn pose(skel: &Skeleton, anim: &Animation, frame: f32) -> Vec<Xform> {
    let n = skel.names.len();
    let track_by_hash: std::collections::HashMap<u64, usize> = anim
        .tracks
        .iter()
        .enumerate()
        .map(|(idx, t)| (crate::rig::bone_hash(&t.name), idx))
        .collect();
    let mut is_or_under_j_gun = vec![false; n];
    let mut under_j_gun = vec![false; n];
    for i in 0..n {
        let p = skel.parents[i];
        let parent_gun = p >= 0 && (p as usize) < i && is_or_under_j_gun[p as usize];
        under_j_gun[i] = parent_gun;
        is_or_under_j_gun[i] = parent_gun || skel.names[i].eq_ignore_ascii_case("j_gun");
    }
    let relative_all = anim.asset_type == 0;
    let mut world: Vec<Xform> = Vec::with_capacity(n);
    for i in 0..n {
        let track = track_by_hash
            .get(&crate::rig::bone_hash(&skel.names[i]))
            .and_then(|&ti| anim.tracks.get(ti))
            .filter(|t| t.name.eq_ignore_ascii_case(&skel.names[i]))
            .or_else(|| anim.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(&skel.names[i])));
        let (bind_q, bind_p) = skel.local[i];
        let rot = track.and_then(|t| t.rotation_at(frame)).map(quat).unwrap_or_else(|| quat(bind_q));
        let pos = match track.and_then(|t| t.translation_at(frame)).map(Vec3::from) {
            Some(tp) if under_j_gun[i] || relative_all => Vec3::from(bind_p) + tp,
            Some(tp) => tp,
            None => Vec3::from(bind_p),
        };
        let local = Xform { rot, pos };
        // bones come after their parents in the stored order
        let w = match skel.parents[i] {
            p if p >= 0 && (p as usize) < world.len() => world[p as usize].then(local),
            _ => local,
        };
        world.push(w);
    }
    world
}

/// Samples a CoD `viewmodel_*_ads_up` animation's `tag_ads` overlay track at `ads_blend` (`0.0..=1.0`).
///
/// In retail CoD, `ads_up` is a 1-track animation driving `tag_ads` from `(0,0,0)` (hip) to the
/// weapon's exact sight-aligned view-space offset (ADS), layered on top of `idle`/`fire`.
pub fn sample_tag_ads(ads_anim: &Animation, ads_blend: f32) -> Option<Xform> {
    let track = ads_anim
        .tracks
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case("tag_ads"))?;
    let frame = ads_blend.clamp(0.0, 1.0) * (ads_anim.num_frames as f32);
    let rot = track.rotation_at(frame).map(quat).unwrap_or(Quat::IDENTITY);
    let pos = track.translation_at(frame).map(Vec3::from).unwrap_or(Vec3::ZERO);
    Some(Xform { rot, pos })
}

/// Evaluates root motion (`anim.delta`) at `frame`, returning `IDENTITY` when absent.
pub fn delta_at(anim: &Animation, frame: f32) -> Xform {
    let Some(d) = &anim.delta else { return Xform::IDENTITY };
    let tmp = crate::anim::BoneTrack { name: "tag_origin".into(), rot: d.rot.clone(), trans: d.trans.clone() };
    let rot = tmp.rotation_at(frame).map(quat).unwrap_or(Quat::IDENTITY);
    let pos = tmp.translation_at(frame).map(Vec3::from).unwrap_or(Vec3::ZERO);
    Xform { rot, pos }
}

/// Model-space transform of every bone at `frame` of `anim`, optionally applying root motion (`anim.delta`).
pub fn pose_with_delta(skel: &Skeleton, anim: &Animation, frame: f32, apply_delta: bool) -> Vec<Xform> {
    let mut world = pose(skel, anim, frame);
    if apply_delta && anim.delta.is_some() {
        let d = delta_at(anim, frame);
        for w in &mut world {
            *w = d.then(*w);
        }
    }
    world
}

/// Linearly/spherically blends two poses (`weight = 0.0` is `a`, `weight = 1.0` is `b`).
pub fn pose_blend(skel: &Skeleton, a: &Animation, frame_a: f32, b: &Animation, frame_b: f32, weight: f32) -> Vec<Xform> {
    let n = skel.names.len();
    let w_blend = weight.clamp(0.0, 1.0);
    let mut world: Vec<Xform> = Vec::with_capacity(n);
    for i in 0..n {
        let (bind_q, bind_p) = skel.local[i];
        let bind_local = Xform { rot: quat(bind_q), pos: Vec3::from(bind_p) };
        let sample = |anim: &Animation, frame: f32| {
            let track = anim.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(&skel.names[i]));
            let rot = track.and_then(|t| t.rotation_at(frame)).map(quat).unwrap_or(bind_local.rot);
            let pos = track.and_then(|t| t.translation_at(frame)).map(Vec3::from).unwrap_or(bind_local.pos);
            Xform { rot, pos }
        };
        let local = sample(a, frame_a).lerp(sample(b, frame_b), w_blend);
        let w = match skel.parents[i] {
            p if p >= 0 && (p as usize) < world.len() => world[p as usize].then(local),
            _ => local,
        };
        world.push(w);
    }
    world
}

/// Looks up a bone index by name (case-insensitive).
pub fn bone_index(skel: &Skeleton, name: &str) -> Option<usize> {
    skel.names.iter().position(|n| n.eq_ignore_ascii_case(name))
}

/// World/model-space transform of a named bone in `posed`.
pub fn bone_world_xform(skel: &Skeleton, posed: &[Xform], name: &str) -> Option<Xform> {
    let idx = bone_index(skel, name)?;
    posed.get(idx).copied()
}

/// Transform for an attachment mounted to `tag_name` with an optional `local_offset`.
pub fn attached_xform(skel: &Skeleton, posed: &[Xform], tag_name: &str, local_offset: Xform) -> Option<Xform> {
    Some(bone_world_xform(skel, posed, tag_name)?.then(local_offset))
}

/// Returns a copy of `model` with all vertices and normals transformed by `xform`.
pub fn transform_model(model: &Model, xform: Xform) -> Model {
    let mut out = model.clone();
    for s in &mut out.surfaces {
        for v in &mut s.vertices {
            v.pos = xform.apply(Vec3::from(v.pos)).into();
            v.normal = (xform.rot * Vec3::from(v.normal)).normalize_or_zero().into();
        }
    }
    out
}

/// A resolved notetrack event fired during animation playback.
#[derive(Clone, Debug, PartialEq)]
pub struct NotetrackEvent {
    pub name: String,
    pub time: f32,
    pub frame: f32,
    pub sound: Option<String>,
    pub fx: Option<String>,
    pub tag: Option<String>,
}

/// Returns notetracks crossed when playback advances from `prev_t` to `curr_t` (normalized `0.0..=1.0`).
/// When `looped` is true and `curr_t < prev_t`, treats it as wrapping through `1.0` back to `0.0`.
pub fn crossed_notetracks(notifies: &[(String, f32)], prev_t: f32, curr_t: f32, looped: bool) -> Vec<(String, f32)> {
    let prev = prev_t.clamp(0.0, 1.0);
    let curr = curr_t.clamp(0.0, 1.0);
    if (curr - prev).abs() < f32::EPSILON {
        return Vec::new();
    }
    let hits: Vec<(String, f32)> = if curr > prev {
        let mut h: Vec<(String, f32)> = notifies.iter().filter(|(_, t)| *t > prev && *t <= curr).cloned().collect();
        h.sort_by(|a, b| a.1.total_cmp(&b.1));
        h
    } else if looped {
        let mut tail: Vec<(String, f32)> = notifies.iter().filter(|(_, t)| *t > prev && *t <= 1.0).cloned().collect();
        tail.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut head: Vec<(String, f32)> = notifies.iter().filter(|(_, t)| *t >= 0.0 && *t <= curr).cloned().collect();
        head.sort_by(|a, b| a.1.total_cmp(&b.1));
        tail.extend(head);
        tail
    } else {
        Vec::new()
    };
    hits
}

/// Maps notetrack names (case-insensitive) to sound aliases, FX names, and bone tags.
#[derive(Clone, Debug, Default)]
pub struct NotetrackMap {
    pub sounds: std::collections::BTreeMap<String, String>,
    pub fx: std::collections::BTreeMap<String, (String, Option<String>)>,
}

impl NotetrackMap {
    /// Builds a map from a weapon's `(notetrack, sound_alias)` pairs plus conventional tag hints.
    pub fn from_weapon_sounds(pairs: &[(String, String)]) -> Self {
        let mut sounds = std::collections::BTreeMap::new();
        for (k, v) in pairs {
            sounds.insert(k.to_ascii_lowercase(), v.clone());
        }
        Self { sounds, fx: std::collections::BTreeMap::new() }
    }

    /// Conventional bone tag inferred from a notetrack name when no explicit tag is configured.
    pub fn default_tag_for(notetrack: &str) -> Option<&'static str> {
        let lower = notetrack.to_ascii_lowercase();
        if lower.contains("fire") || lower.contains("flash") || lower.contains("muzzle") {
            Some("tag_flash")
        } else if lower.contains("eject") || lower.contains("brass") || lower.contains("shell") {
            Some("tag_brass")
        } else if lower.contains("clip") || lower.contains("mag") || lower.contains("reload") {
            Some("tag_clip")
        } else {
            None
        }
    }

    /// Resolves a crossed notetrack into a [`NotetrackEvent`].
    pub fn resolve(&self, name: &str, time: f32, num_frames: u16) -> NotetrackEvent {
        let key = name.to_ascii_lowercase();
        let sound = self.sounds.get(&key).cloned();
        let (fx, explicit_tag) = match self.fx.get(&key) {
            Some((fx_name, tag)) => (Some(fx_name.clone()), tag.clone()),
            None => (None, None),
        };
        let tag = explicit_tag.or_else(|| Self::default_tag_for(name).map(str::to_string));
        NotetrackEvent { name: name.to_string(), time, frame: time * num_frames as f32, sound, fx, tag }
    }
}

/// A copy of `model` with positions and normals moved by the pose.
pub fn skin(model: &Model, bind: &[Xform], posed: &[Xform]) -> Model {
    let mut out = model.clone();
    skin_into(&mut out, model, &model.skin_weights(), bind, posed);
    out
}

/// Writes the posed positions and normals of `base` into `out` (a clone of it), with `weights` from
/// [`Model::skin_weights`] computed once: for posing the same model every frame.
pub fn skin_into(out: &mut Model, base: &Model, weights: &[Vec<Vec<(u32, f32)>>], bind: &[Xform], posed: &[Xform]) {
    let skin_mats: Vec<Xform> = bind.iter().zip(posed).map(|(b, p)| p.then(b.inverse())).collect();
    for ((o, s), weights) in out.surfaces.iter_mut().zip(&base.surfaces).zip(weights) {
        for ((ov, v), w) in o.vertices.iter_mut().zip(&s.vertices).zip(weights) {
            if w.is_empty() {
                continue;
            }
            let (p, nrm) = (Vec3::from(v.pos), Vec3::from(v.normal));
            let (mut np, mut nn) = (Vec3::ZERO, Vec3::ZERO);
            for &(bone, weight) in w {
                let m = skin_mats.get(bone as usize).copied().unwrap_or(Xform::IDENTITY);
                np += m.apply(p) * weight;
                nn += (m.rot * nrm) * weight;
            }
            ov.pos = np.into();
            ov.normal = nn.normalize_or_zero().into();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{BoneTrack, Rotation, Translation};

    fn skeleton() -> Skeleton {
        // root at the origin, child one unit along x
        Skeleton {
            names: vec!["root".into(), "child".into()],
            parents: vec![-1, 0],
            local: vec![([0.0, 0.0, 0.0, 1.0], [0.0; 3]), ([0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0])],
            global: vec![([0.0, 0.0, 0.0, 1.0], [0.0; 3]), ([0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0])],
        }
    }

    fn anim(tracks: Vec<BoneTrack>) -> Animation {
        Animation { name: "a".into(), num_frames: 1, frame_rate: 30.0, looped: false, asset_type: 1, delta: None, tracks, notifies: vec![] }
    }

    #[test]
    fn an_animation_that_drives_nothing_leaves_the_bind_pose() {
        let s = skeleton();
        let posed = pose(&s, &anim(vec![]), 0.0);
        for (a, b) in posed.iter().zip(bind_pose(&s)) {
            assert!((a.pos - b.pos).length() < 1e-6);
        }
    }

    #[test]
    fn rotating_the_root_carries_the_child_round() {
        let s = skeleton();
        // 90 degrees about z: the child's offset (1, 0, 0) becomes (0, 1, 0)
        let a = anim(vec![BoneTrack {
            name: "root".into(),
            rot: Rotation::Keys { at: vec![0], q: vec![[0.0, 0.0, 0.70710677, 0.70710677]] },
            trans: Translation::None,
        }]);
        let posed = pose(&s, &a, 0.0);
        assert!((posed[1].pos - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-5, "{:?}", posed[1].pos);
    }

    #[test]
    fn crossed_notetracks_handles_forward_and_loop_wrap() {
        let notifies = vec![
            ("start".into(), 0.0),
            ("clip_out".into(), 0.25),
            ("clip_in".into(), 0.6),
            ("end".into(), 0.95),
        ];
        // Normal forward step
        let hits = crossed_notetracks(&notifies, 0.1, 0.65, true);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, "clip_out");
        assert_eq!(hits[1].0, "clip_in");

        // Loop wrap-around across 1.0 -> 0.0 (chronological: tail then head)
        let wrap = crossed_notetracks(&notifies, 0.8, 0.3, true);
        assert_eq!(wrap.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["end", "start", "clip_out"]);

        // Non-looping rewind fires nothing
        assert!(crossed_notetracks(&notifies, 0.8, 0.3, false).is_empty());
    }

    #[test]
    fn notetrack_map_resolves_sounds_fx_and_default_tags() {
        let mut map = NotetrackMap::from_weapon_sounds(&[("fire".into(), "weap_ak47_fire".into())]);
        map.fx.insert("fire".into(), ("muzzleflashes/ak47".into(), None));
        let ev = map.resolve("fire", 0.5, 20);
        assert_eq!(ev.sound.as_deref(), Some("weap_ak47_fire"));
        assert_eq!(ev.fx.as_deref(), Some("muzzleflashes/ak47"));
        assert_eq!(ev.tag.as_deref(), Some("tag_flash"));
        assert!((ev.frame - 10.0).abs() < 1e-5);
    }

    #[test]
    fn pose_blend_interpolates_between_animations() {
        let s = skeleton();
        let a = anim(vec![BoneTrack {
            name: "child".into(),
            rot: Rotation::None,
            trans: Translation::Keys { at: vec![0], v: vec![[1.0, 0.0, 0.0]] },
        }]);
        let b = anim(vec![BoneTrack {
            name: "child".into(),
            rot: Rotation::None,
            trans: Translation::Keys { at: vec![0], v: vec![[3.0, 0.0, 0.0]] },
        }]);
        let p0 = pose_blend(&s, &a, 0.0, &b, 0.0, 0.0);
        let p5 = pose_blend(&s, &a, 0.0, &b, 0.0, 0.5);
        let p1 = pose_blend(&s, &a, 0.0, &b, 0.0, 1.0);
        assert!((p0[1].pos.x - 1.0).abs() < 1e-5);
        assert!((p5[1].pos.x - 2.0).abs() < 1e-5);
        assert!((p1[1].pos.x - 3.0).abs() < 1e-5);
    }

    #[test]
    fn delta_and_bone_attachment_transforms_work() {
        let s = skeleton();
        let mut a = anim(vec![]);
        a.delta = Some(crate::anim::DeltaTrack {
            rot: Rotation::None,
            trans: Translation::Keys { at: vec![0], v: vec![[10.0, 0.0, 0.0]] },
        });
        let p = pose_with_delta(&s, &a, 0.0, true);
        assert!((p[0].pos - Vec3::new(10.0, 0.0, 0.0)).length() < 1e-5);
        assert!((p[1].pos - Vec3::new(11.0, 0.0, 0.0)).length() < 1e-5);

        let attached = attached_xform(&s, &p, "child", Xform { rot: Quat::IDENTITY, pos: Vec3::new(0.0, 2.0, 0.0) }).unwrap();
        assert!((attached.pos - Vec3::new(11.0, 2.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn j_gun_child_bones_apply_relative_translation_from_bind_pose() {
        let skel = Skeleton {
            names: vec!["j_gun".into(), "j_bolt".into()],
            parents: vec![-1, 0],
            local: vec![([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0]), ([0.0, 0.0, 0.0, 1.0], [-1.2, 0.1, 1.7])],
            global: vec![([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0]), ([0.0, 0.0, 0.0, 1.0], [-1.2, 0.1, 1.7])],
        };
        let a = anim(vec![BoneTrack {
            name: "j_bolt".into(),
            rot: Rotation::None,
            trans: Translation::Keys { at: vec![0, 1], v: vec![[0.0, 0.0, 0.0], [-2.0, 0.0, 0.0]] },
        }]);
        let p0 = pose(&skel, &a, 0.0);
        let p1 = pose(&skel, &a, 1.0);
        // Frame 0: zero delta keeps j_bolt at its bind position (-1.2, 0.1, 1.7).
        assert!((p0[1].pos - Vec3::new(-1.2, 0.1, 1.7)).length() < 1e-5);
        // Frame 1: -2.0 delta slides j_bolt back to (-3.2, 0.1, 1.7).
        assert!((p1[1].pos - Vec3::new(-3.2, 0.1, 1.7)).length() < 1e-5);
    }

    #[test]
    fn sample_tag_ads_interpolates_from_hip_to_sight_offset() {
        let ads = Animation {
            name: "viewmodel_cheytac_ads_up".into(),
            num_frames: 10,
            frame_rate: 30.0,
            looped: false,
            asset_type: 1,
            delta: None,
            tracks: vec![BoneTrack {
                name: "tag_ads".into(),
                rot: Rotation::None,
                trans: Translation::Keys {
                    at: vec![0, 10],
                    v: vec![[0.0, 0.0, 0.0], [-6.0, 4.0, 0.6]],
                },
            }],
            notifies: vec![],
        };
        let hip = sample_tag_ads(&ads, 0.0).unwrap();
        let full = sample_tag_ads(&ads, 1.0).unwrap();
        assert!(hip.pos.length() < 1e-5);
        assert!((full.pos - Vec3::new(-6.0, 4.0, 0.6)).length() < 1e-4);
    }
}
