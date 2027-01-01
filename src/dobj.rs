//! Unified Call of Duty multi-model `DObj` composer, attachment hierarchy, and 192-bit `HidePartBits`.
//!
//! Matches retail CoD's `DObj` model composition:
//! - Part 0 is the root skeleton (e.g. viewhands, player body, or destructible base).
//! - Subsequent parts attach their root bones directly to a named tag bone on a parent part
//!   (e.g. primary gun -> `(0, "tag_weapon")`, akimbo -> `(0, "tag_weapon1")`, optics -> `(1, "tag_optic")`,
//!   knife -> `(0, "tag_knife_attach")`).
//! - `HidePartBits` uses CoD's 192-bit MSB-first layout (`[u32; 6]`, bit `0x8000_0000 >> (bone & 31)`),
//!   propagating hidden state to all descendant bones.
//! - First-person viewmodels align the entire posed DObj by `tag_view_posed.inverse()` so `tag_view`
//!   always sits at the camera eye origin `(0, 0, 0)` looking along `+X`.

use crate::anim::Animation;
use crate::model::Model;
use crate::modelindex::{MaterialState, Skeleton, SurfaceTextures};
use crate::pose::{self, Xform};
use glam::Vec3;
use std::collections::{BTreeSet, HashSet};

/// 192-bit MSB-first bone hide mask matching CoD's `partBits[6]` / `hidePartBits`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HidePartBits {
    pub words: [u32; 6],
}

impl HidePartBits {
    pub const EMPTY: Self = Self { words: [0; 6] };

    #[must_use]
    pub const fn from_words(words: [u32; 6]) -> Self {
        Self { words }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.words[0] == 0
            && self.words[1] == 0
            && self.words[2] == 0
            && self.words[3] == 0
            && self.words[4] == 0
            && self.words[5] == 0
    }

    pub fn set_bone(&mut self, bone: usize) {
        if let Some(w) = self.words.get_mut(bone >> 5) {
            *w |= 0x8000_0000u32 >> (bone & 31);
        }
    }

    pub fn clear_bone(&mut self, bone: usize) {
        if let Some(w) = self.words.get_mut(bone >> 5) {
            *w &= !(0x8000_0000u32 >> (bone & 31));
        }
    }

    #[must_use]
    pub fn is_hidden(&self, bone: usize) -> bool {
        self.words
            .get(bone >> 5)
            .is_some_and(|w| (w & (0x8000_0000u32 >> (bone & 31))) != 0)
    }

    pub fn union_with(&mut self, other: Self) {
        for (dst, src) in self.words.iter_mut().zip(other.words) {
            *dst |= src;
        }
    }

    /// Builds a `HidePartBits` mask for `skel` marking every bone in `hidden_tags` and all its descendants.
    #[must_use]
    pub fn from_tag_names(skel: &Skeleton, hidden_tags: &BTreeSet<String>) -> Self {
        if hidden_tags.is_empty() {
            return Self::EMPTY;
        }
        let lowered: HashSet<String> = hidden_tags.iter().map(|s| s.to_ascii_lowercase()).collect();
        let mut out = Self::EMPTY;
        for i in 0..skel.names.len() {
            let mut hidden = lowered.contains(&skel.names[i].to_ascii_lowercase());
            if !hidden
                && let Some(&p) = skel.parents.get(i)
                && p >= 0
                && (p as usize) < i
            {
                hidden = out.is_hidden(p as usize);
            }
            if hidden {
                out.set_bone(i);
            }
        }
        out
    }

    /// Returns a compact hash for pose dirty-checking.
    #[must_use]
    pub const fn digest(&self) -> u32 {
        self.words[0]
            ^ self.words[1].rotate_left(5)
            ^ self.words[2].rotate_left(11)
            ^ self.words[3].rotate_left(17)
            ^ self.words[4].rotate_left(23)
            ^ self.words[5].rotate_left(29)
    }
}

/// Parent attachment specification for a non-root part inside a [`DObj`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DObjAttach {
    pub parent_part: usize,
    pub tag: String,
}

/// Input part specification passed to [`DObj::compose`].
pub struct DObjPartSpec {
    pub name: String,
    pub model: Model,
    pub skel: Skeleton,
    pub weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub tex: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
    pub attach: Option<DObjAttach>,
}

/// Resolved part metadata inside a composed [`DObj`].
pub struct DObjPart {
    pub name: String,
    pub surface_range: std::ops::Range<usize>,
    pub skel: Skeleton,
    pub bind: Vec<Xform>,
    pub weights: Vec<Vec<Vec<(u32, f32)>>>,
    /// `(parent_part_idx, parent_bone_idx)` when attached to a parent part's tag bone.
    pub attach_bone: Option<(usize, usize)>,
    pub last_world_bones: Vec<Xform>,
}

/// Multi-model posed scene object (viewmodels, modular weapons, characters, destructibles).
pub struct DObj {
    pub base_model: Model,
    pub posed_model: Model,
    pub surface_tex: Vec<SurfaceTextures>,
    pub surface_states: Vec<Option<MaterialState>>,
    pub surface_env: Vec<Option<[f32; 4]>>,
    pub surface_visible: Vec<bool>,
    pub parts: Vec<DObjPart>,
    /// `(part_idx, bone_idx)` for `tag_view` when present.
    pub tag_view: Option<(usize, usize)>,
    /// `(part_idx, bone_idx)` for `tag_camera` when present.
    pub tag_camera: Option<(usize, usize)>,
}

impl DObj {
    /// Composes `part_specs` into a single GPU-ready [`DObj`] with resolved parent-tag attachments.
    #[must_use]
    pub fn compose(name: String, part_specs: Vec<DObjPartSpec>) -> Self {
        let mut surfaces = Vec::new();
        let mut surface_tex = Vec::new();
        let mut surface_states = Vec::new();
        let mut surface_env = Vec::new();
        let mut parts: Vec<DObjPart> = Vec::with_capacity(part_specs.len());

        for spec in part_specs {
            let start = surfaces.len();
            for ((s, t), (st, env)) in spec
                .model
                .surfaces
                .into_iter()
                .zip(spec.tex)
                .zip(spec.states.into_iter().zip(spec.env))
            {
                surfaces.push(s);
                surface_tex.push(t);
                surface_states.push(st);
                surface_env.push(env);
            }
            let end = surfaces.len();
            let attach_bone = spec.attach.and_then(|a| {
                let parent = parts.get(a.parent_part)?;
                let b_idx = pose::bone_index(&parent.skel, &a.tag)?;
                Some((a.parent_part, b_idx))
            });
            let bind = pose::bind_pose(&spec.skel);
            let bone_count = bind.len();
            parts.push(DObjPart {
                name: spec.name,
                surface_range: start..end,
                skel: spec.skel,
                bind,
                weights: spec.weights,
                attach_bone,
                last_world_bones: vec![Xform::IDENTITY; bone_count],
            });
        }

        let find_tag = |tag: &str| {
            parts
                .iter()
                .enumerate()
                .find_map(|(pi, p)| pose::bone_index(&p.skel, tag).map(|bi| (pi, bi)))
        };
        let tag_view = find_tag("tag_view");
        let tag_camera = find_tag("tag_camera");
        let surface_visible = vec![true; surfaces.len()];
        let base_model = Model { name, surfaces };
        let posed_model = base_model.clone();

        Self {
            base_model,
            posed_model,
            surface_tex,
            surface_states,
            surface_env,
            surface_visible,
            parts,
            tag_view,
            tag_camera,
        }
    }

    /// Evaluates every part's skeleton at `(anim, frame)`, resolves parent-tag attachments,
    /// optionally aligns `tag_view` to eye origin `(0, 0, 0)` (`align_tag_view`), applies `root_xf`,
    /// and skins all part vertices respecting per-part `hide_bits`.
    pub fn pose_and_skin(
        &mut self,
        anim: Option<&Animation>,
        frame: f32,
        root_xf: Xform,
        align_tag_view: bool,
        part_hide: &[HidePartBits],
    ) {
        // 1. Evaluate each part's local-chain skeleton in its own space, then chain parent attachments.
        let mut local_posed: Vec<Vec<Xform>> = Vec::with_capacity(self.parts.len());
        let mut part_attach_world: Vec<Xform> = Vec::with_capacity(self.parts.len());

        for (pi, part) in self.parts.iter().enumerate() {
            let bones = match anim {
                Some(a) => pose::pose(&part.skel, a, frame),
                None => part.bind.clone(),
            };
            let attach_xf = match part.attach_bone {
                Some((parent_pi, parent_bi)) if parent_pi < pi => {
                    let parent_root = part_attach_world[parent_pi];
                    let parent_bone = local_posed[parent_pi]
                        .get(parent_bi)
                        .copied()
                        .unwrap_or(Xform::IDENTITY);
                    parent_root.then(parent_bone)
                }
                _ => Xform::IDENTITY,
            };
            part_attach_world.push(attach_xf);
            local_posed.push(bones);
        }

        // 2. Align the entire DObj to `tag_view` (CoD's camera-eye bone) if requested.
        let aligned_root = if align_tag_view
            && let Some((v_pi, v_bi)) = self.tag_view
            && let Some(&tv_local) = local_posed.get(v_pi).and_then(|b| b.get(v_bi))
        {
            let tv_world = part_attach_world[v_pi].then(tv_local);
            root_xf.then(tv_world.inverse())
        } else {
            root_xf
        };

        // 3. Skin each part and record final world-space bones for tag queries (muzzle flash, bone gizmo).
        for (pi, part) in self.parts.iter_mut().enumerate() {
            let part_xf = aligned_root.then(part_attach_world[pi]);
            let bones = &local_posed[pi];
            let hide = part_hide.get(pi).copied().unwrap_or(HidePartBits::EMPTY);
            skin_part_surfaces(
                &mut self.posed_model,
                &self.base_model,
                &part.weights,
                &part.bind,
                bones,
                part_xf,
                part.surface_range.clone(),
                hide,
            );
            part.last_world_bones = bones.iter().map(|b| part_xf.then(*b)).collect();
        }
    }

    /// Queries the final world-space transform of a named tag bone across all parts (e.g. `tag_flash`).
    #[must_use]
    pub fn tag_world_xform(&self, tag: &str) -> Option<Xform> {
        for part in &self.parts {
            if let Some(bi) = pose::bone_index(&part.skel, tag)
                && let Some(&xf) = part.last_world_bones.get(bi)
            {
                return Some(xf);
            }
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn skin_part_surfaces(
    posed_model: &mut Model,
    base_model: &Model,
    weights: &[Vec<Vec<(u32, f32)>>],
    bind: &[Xform],
    bones: &[Xform],
    part_xf: Xform,
    range: std::ops::Range<usize>,
    hide: HidePartBits,
) {
    let skin_mats: Vec<Xform> = bind
        .iter()
        .zip(bones)
        .map(|(b, p)| part_xf.then(p.then(b.inverse())))
        .collect();
    let collapse_pt: [f32; 3] = part_xf.pos.into();
    let has_hide = !hide.is_empty();
    let start = range.start;

    for s_idx in range {
        let local_i = s_idx - start;
        let (Some(o), Some(s), Some(ws)) = (
            posed_model.surfaces.get_mut(s_idx),
            base_model.surfaces.get(s_idx),
            weights.get(local_i),
        ) else {
            continue;
        };
        for ((ov, v), w) in o.vertices.iter_mut().zip(&s.vertices).zip(ws) {
            if w.is_empty() {
                ov.pos = part_xf.apply(Vec3::from(v.pos)).into();
                ov.normal = (part_xf.rot * Vec3::from(v.normal)).normalize_or_zero().into();
                continue;
            }
            if has_hide && w.iter().any(|&(bone, wt)| wt > 0.01 && hide.is_hidden(bone as usize)) {
                ov.pos = collapse_pt;
                ov.normal = [0.0, 0.0, 1.0];
                continue;
            }
            let (p, nrm) = (Vec3::from(v.pos), Vec3::from(v.normal));
            let (mut np, mut nn) = (Vec3::ZERO, Vec3::ZERO);
            for &(bone, weight) in w {
                let m = skin_mats.get(bone as usize).copied().unwrap_or(part_xf);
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
    use crate::model::{Surface, Vertex};

    fn dummy_skel(names: &[&str], parents: &[i32], globals: &[[f32; 3]]) -> Skeleton {
        Skeleton {
            names: names.iter().map(|s| (*s).to_string()).collect(),
            parents: parents.to_vec(),
            local: globals.iter().map(|p| ([0.0, 0.0, 0.0, 1.0], *p)).collect(),
            global: globals.iter().map(|p| ([0.0, 0.0, 0.0, 1.0], *p)).collect(),
        }
    }

    fn unit_surface(pos: [f32; 3]) -> Surface {
        let v = Vertex {
            pos,
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            binormal_sign: 1.0,
            uv: [0.0, 0.0],
            color: [255; 4],
        };
        Surface {
            vertices: vec![v],
            indices: vec![],
            rigid: vec![],
            blend_counts: [0; 4],
            blend: vec![],
            header: [0u8; 84],
        }
    }

    #[test]
    fn hide_part_bits_propagates_to_descendants_and_clears_cleanly() {
        let skel = dummy_skel(
            &["j_gun", "tag_silencer", "j_silencer_tip", "tag_optic"],
            &[-1, 0, 1, 0],
            &[[0.0; 3]; 4],
        );
        let tags: BTreeSet<String> = ["tag_silencer".into()].into_iter().collect();
        let mut bits = HidePartBits::from_tag_names(&skel, &tags);
        assert!(!bits.is_hidden(0));
        assert!(bits.is_hidden(1));
        assert!(bits.is_hidden(2), "descendant of hidden tag must also be hidden");
        assert!(!bits.is_hidden(3));
        bits.clear_bone(1);
        assert!(!bits.is_hidden(1));
    }

    #[test]
    fn dobj_attaches_gun_to_tag_weapon_and_aligns_tag_view_to_eye() {
        let hands_skel = dummy_skel(
            &["tag_view", "tag_weapon"],
            &[-1, 0],
            &[[0.0, 0.0, 60.0], [10.0, -3.0, 56.0]],
        );
        let gun_skel = dummy_skel(&["j_gun", "tag_flash"], &[-1, 0], &[[0.0, 0.0, 0.0], [20.0, 0.0, 2.0]]);

        let mut dobj = DObj::compose(
            "fpv".into(),
            vec![
                DObjPartSpec {
                    name: "hands".into(),
                    model: Model { name: "hands".into(), surfaces: vec![unit_surface([0.0, 0.0, 60.0])] },
                    skel: hands_skel,
                    weights: vec![vec![vec![(0, 1.0)]]],
                    tex: vec![SurfaceTextures::default()],
                    states: vec![None],
                    env: vec![None],
                    attach: None,
                },
                DObjPartSpec {
                    name: "gun".into(),
                    model: Model { name: "gun".into(), surfaces: vec![unit_surface([20.0, 0.0, 2.0])] },
                    skel: gun_skel,
                    weights: vec![vec![vec![(1, 1.0)]]],
                    tex: vec![SurfaceTextures::default()],
                    states: vec![None],
                    env: vec![None],
                    attach: Some(DObjAttach { parent_part: 0, tag: "tag_weapon".into() }),
                },
            ],
        );

        dobj.pose_and_skin(None, 0.0, Xform::IDENTITY, true, &[]);
        let tv = dobj.tag_world_xform("tag_view").unwrap();
        assert!(tv.pos.length() < 1e-4, "tag_view should align to eye origin (0,0,0), got {:?}", tv.pos);
        let flash = dobj.tag_world_xform("tag_flash").unwrap();
        assert!(
            (flash.pos - Vec3::new(30.0, -3.0, -2.0)).length() < 1e-3,
            "tag_flash should sit at tag_weapon + (20,0,2) relative to tag_view, got {:?}",
            flash.pos
        );
    }
}
