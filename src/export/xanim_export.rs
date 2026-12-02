//! `XANIM_EXPORT` version 3: the text animation format of Call of Duty 4 / World at War / Black Ops / MW2 / BO3 / OAT.
//!
//! Layout:
//! - `ANIMATION` / `VERSION 3`
//! - `NUMPARTS N` and `PART i "<name>"`
//! - `FRAMERATE <fps>`, `NUMFRAMES <frames>`
//! - Per frame `0..frames`: `FRAME <f>`, then per part: `PART i`, `OFFSET x y z`, `SCALE 1 1 1`, `X ...`, `Y ...`, `Z ...`
//! - `NOTETRACKS`, `PART 0`, `NUMTRACKS M`, and per track: `TRACK i`, `NUMKEYS K`, `FRAME <f> "<note>"`

use super::xmodel_export::quat_axes;
use super::ExportModel;
use crate::anim::{Animation, BoneTrack};
use crate::modelindex::Skeleton;
use crate::pose;
use std::fmt::Write;

fn skeleton_of(model: &ExportModel) -> Option<Skeleton> {
    if model.bones.is_empty() {
        return None;
    }
    Some(Skeleton {
        names: model.bones.iter().map(|b| b.name.clone()).collect(),
        parents: model.bones.iter().map(|b| b.parent).collect(),
        local: model.bones.iter().map(|b| (b.local.1, b.local.0)).collect(),
        global: model.bones.iter().map(|b| (b.global.1, b.global.0)).collect(),
    })
}

/// Writes `anim` as `XANIM_EXPORT` version 3 text. Locations are multiplied by `scale` (1.0 keeps the game's inches).
/// When `model` is provided with a skeleton, world-space bone poses are computed via [`pose::pose`]; otherwise the
/// animation's own tracks are sampled directly.
pub fn write(anim: &Animation, model: Option<&ExportModel>, scale: f32) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "// atlas XANIM_EXPORT file\n// Animation: {}\nANIMATION\nVERSION 3\n", anim.name);

    let tracks = anim.tracks_with_delta();
    let skel = model.and_then(skeleton_of);
    let part_names: Vec<String> = match &skel {
        Some(s) => s.names.clone(),
        None if !tracks.is_empty() => tracks.iter().map(|t| t.name.clone()).collect(),
        None => vec!["tag_origin".to_string()],
    };

    let _ = writeln!(o, "NUMPARTS {}", part_names.len());
    for (i, name) in part_names.iter().enumerate() {
        let _ = writeln!(o, "PART {i} \"{name}\"");
    }
    let frame_count = anim.num_frames as usize + 1;
    let _ = writeln!(o, "\nFRAMERATE {:.6}", anim.frame_rate.max(1.0));
    let _ = writeln!(o, "NUMFRAMES {frame_count}\n");

    let track_map: Vec<Option<&BoneTrack>> = part_names.iter().map(|n| tracks.iter().find(|t| &t.name == n)).collect();

    for f in 0..frame_count {
        let _ = writeln!(o, "FRAME {f}");
        if let Some(s) = &skel {
            let posed = pose::pose(s, anim, f as f32);
            for (i, xf) in posed.iter().enumerate() {
                let p = xf.pos;
                let q = [xf.rot.x, xf.rot.y, xf.rot.z, xf.rot.w];
                let a = quat_axes(q);
                let _ = writeln!(o, "PART {i}");
                let _ = writeln!(o, "OFFSET {:.6}, {:.6}, {:.6}", p.x * scale, p.y * scale, p.z * scale);
                let _ = writeln!(o, "SCALE 1.000000, 1.000000, 1.000000");
                for (axis, v) in ["X", "Y", "Z"].iter().zip(a) {
                    let _ = writeln!(o, "{axis} {:.6}, {:.6}, {:.6}", v[0], v[1], v[2]);
                }
            }
        } else {
            for (i, tr) in track_map.iter().enumerate() {
                let p = tr.and_then(|t| t.translation_at(f as f32)).unwrap_or([0.0; 3]);
                let q = tr.and_then(|t| t.rotation_at(f as f32)).unwrap_or([0.0, 0.0, 0.0, 1.0]);
                let a = quat_axes(q);
                let _ = writeln!(o, "PART {i}");
                let _ = writeln!(o, "OFFSET {:.6}, {:.6}, {:.6}", p[0] * scale, p[1] * scale, p[2] * scale);
                let _ = writeln!(o, "SCALE 1.000000, 1.000000, 1.000000");
                for (axis, v) in ["X", "Y", "Z"].iter().zip(a) {
                    let _ = writeln!(o, "{axis} {:.6}, {:.6}, {:.6}", v[0], v[1], v[2]);
                }
            }
        }
        let _ = writeln!(o);
    }

    // Group notifies by name while preserving first-seen order
    let mut grouped: Vec<(String, Vec<u32>)> = Vec::new();
    for (name, time) in &anim.notifies {
        let fr = (time * anim.num_frames as f32).round().max(0.0) as u32;
        if let Some(entry) = grouped.iter_mut().find(|(n, _)| n == name) {
            entry.1.push(fr);
        } else {
            grouped.push((name.clone(), vec![fr]));
        }
    }

    let _ = writeln!(o, "NOTETRACKS");
    let _ = writeln!(o, "PART 0");
    let _ = writeln!(o, "NUMTRACKS {}", grouped.len());
    for (i, (name, frames)) in grouped.iter().enumerate() {
        let _ = writeln!(o, "TRACK {i}");
        let _ = writeln!(o, "NUMKEYS {}", frames.len());
        for &fr in frames {
            let _ = writeln!(o, "FRAME {fr} \"{name}\"");
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{BoneTrack, Rotation, Translation};
    use crate::export::ExportBone;

    #[test]
    fn writes_version_3_xanim_export_with_notetracks_and_world_pose() {
        let model = ExportModel {
            name: "gun".into(),
            bones: vec![
                ExportBone { name: "tag_origin".into(), parent: -1, local: ([0.0; 3], [0.0, 0.0, 0.0, 1.0]), global: ([0.0; 3], [0.0, 0.0, 0.0, 1.0]) },
                ExportBone { name: "j_gun".into(), parent: 0, local: ([2.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]), global: ([2.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]) },
            ],
            ..Default::default()
        };
        let anim = Animation {
            name: "vm_fire".into(),
            num_frames: 2,
            frame_rate: 30.0,
            looped: false,
            asset_type: 1,
            tracks: vec![BoneTrack {
                name: "tag_origin".into(),
                rot: Rotation::Keys { at: vec![0, 2], q: vec![[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.70710677, 0.70710677]] },
                trans: Translation::None,
            }],
            delta: None,
            notifies: vec![("sndnt#fire".into(), 0.0), ("end".into(), 1.0)],
        };
        let txt = write(&anim, Some(&model), 1.0);
        for marker in [
            "ANIMATION",
            "VERSION 3",
            "NUMPARTS 2",
            "PART 0 \"tag_origin\"",
            "PART 1 \"j_gun\"",
            "FRAMERATE 30.000000",
            "NUMFRAMES 3",
            "FRAME 0",
            "FRAME 2",
            "NOTETRACKS",
            "NUMTRACKS 2",
            "FRAME 0 \"sndnt#fire\"",
            "FRAME 2 \"end\"",
        ] {
            assert!(txt.contains(marker), "missing {marker} in:\n{txt}");
        }
        // At frame 2, tag_origin rotated 90 deg around Z so j_gun's offset (2,0,0) becomes (0,2,0)
        assert!(txt.contains("OFFSET 0.000000, 2.000000, 0.000000"), "{txt}");
    }
}
