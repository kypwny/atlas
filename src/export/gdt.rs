//! Call of Duty `.gdt` (Game Data Table), `soundaliases.csv`, and `zone_source/*.csv` emitters for
//! BO3 APE / ModTools, CoD4/WaW/BO1 ModTools, and OpenAssetTools (OAT).

use super::{ExportMaterial, ExportModel};
use crate::anim::Animation;
use crate::zone::iw_assets::SoundAliasDef;
use std::collections::BTreeSet;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GdtPreset {
    #[default]
    Bo3Ape,
    LegacyOat,
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn safe_id(s: &str) -> String {
    s.trim_start_matches(',')
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
        .collect()
}

fn image_entry(out: &mut String, name: &str, file_rel: &str, semantic: &str, preset: GdtPreset) {
    let id = safe_id(name);
    let _ = writeln!(out, "\t\"{id}\" ( \"image.gdf\" )");
    let _ = writeln!(out, "\t{{");
    let _ = writeln!(out, "\t\t\"baseImage\" \"{}\"", esc(file_rel));
    let _ = writeln!(out, "\t\t\"type\" \"image\"");
    match preset {
        GdtPreset::Bo3Ape => {
            let sem = match semantic {
                "normal" => "normalMap",
                "specular" => "specularMask",
                "gloss" => "glossMap",
                "ao" => "occlusionMap",
                _ => "diffuseMap",
            };
            let _ = writeln!(out, "\t\t\"semantic\" \"{sem}\"");
            let _ = writeln!(out, "\t\t\"compressionMethod\" \"compressed high color\"");
            if semantic == "normal" {
                let _ = writeln!(out, "\t\t\"normalize\" \"0\"");
            }
        }
        GdtPreset::LegacyOat => {
            let (fmt, usage) = match semantic {
                "normal" => ("DXT5", "normal map"),
                "specular" => ("DXT5", "specular map"),
                _ => ("DXT5", "color map"),
            };
            let _ = writeln!(out, "\t\t\"format\" \"{fmt}\"");
            let _ = writeln!(out, "\t\t\"usage\" \"{usage}\"");
        }
    }
    let _ = writeln!(out, "\t}}");
}

fn material_entry(out: &mut String, m: &ExportMaterial, image_ext: &str, preset: GdtPreset) {
    let id = safe_id(&m.name);
    let _ = writeln!(out, "\t\"{id}\" ( \"material.gdf\" )");
    let _ = writeln!(out, "\t{{");
    match preset {
        GdtPreset::Bo3Ape => {
            let _ = writeln!(out, "\t\t\"materialCategory\" \"Geometry\"");
            let _ = writeln!(out, "\t\t\"materialType\" \"lit\"");
            let _ = writeln!(out, "\t\t\"surfaceType\" \"metal\"");
        }
        GdtPreset::LegacyOat => {
            let _ = writeln!(out, "\t\t\"materialType\" \"model phong\"");
            let _ = writeln!(out, "\t\t\"surfaceType\" \"metal\"");
        }
    }
    if let Some(c) = &m.textures.color {
        let _ = writeln!(out, "\t\t\"colorMap\" \"images\\\\{}.{image_ext}\"", esc(c.trim_start_matches(',')));
    }
    if let Some(n) = &m.textures.normal {
        let _ = writeln!(out, "\t\t\"normalMap\" \"images\\\\{}.{image_ext}\"", esc(n.trim_start_matches(',')));
    }
    if let Some(s) = &m.textures.spec {
        let _ = writeln!(out, "\t\t\"specularMap\" \"images\\\\{}.{image_ext}\"", esc(s.trim_start_matches(',')));
    }
    if let Some(g) = &m.textures.gloss {
        let _ = writeln!(out, "\t\t\"glossMap\" \"images\\\\{}.{image_ext}\"", esc(g.trim_start_matches(',')));
    }
    if let Some(st) = &m.state {
        if st.blended() {
            let _ = writeln!(out, "\t\t\"blendFunc\" \"Blend\"");
        }
        if st.cull == 1 {
            let _ = writeln!(out, "\t\t\"cullFace\" \"None\"");
        }
        if st.alpha_test != 0 {
            let _ = writeln!(out, "\t\t\"alphaTest\" \"GE128\"");
        }
    }
    let _ = writeln!(out, "\t}}");
}

fn xmodel_entry(out: &mut String, model: &ExportModel, lod_files: &[(String, f32)], preset: GdtPreset) {
    let id = safe_id(&model.name);
    let _ = writeln!(out, "\t\"{id}\" ( \"xmodel.gdf\" )");
    let _ = writeln!(out, "\t{{");
    let mtype = if model.bones.len() > 1 { "animated" } else { "rigid" };
    let _ = writeln!(out, "\t\t\"type\" \"{mtype}\"");
    let slots = [
        ("filename", "highLodDist"),
        ("mediumLod", "mediumLodDist"),
        ("lowLod", "lowLodDist"),
        ("lowestLod", "lowestLodDist"),
    ];
    for (idx, (file_key, dist_key)) in slots.iter().enumerate() {
        if let Some((path, dist)) = lod_files.get(idx) {
            let _ = writeln!(out, "\t\t\"{file_key}\" \"{}\"", esc(path));
            if *dist > 0.0 {
                let _ = writeln!(out, "\t\t\"{dist_key}\" \"{:.1}\"", dist);
            }
        }
    }
    if preset == GdtPreset::Bo3Ape {
        let _ = writeln!(out, "\t\t\"Streamable\" \"0\"");
    }
    let _ = writeln!(out, "\t}}");
}

fn xanim_entry(out: &mut String, anim: &Animation, file_rel: &str) {
    let id = safe_id(&anim.name);
    let _ = writeln!(out, "\t\"{id}\" ( \"xanim.gdf\" )");
    let _ = writeln!(out, "\t{{");
    let _ = writeln!(out, "\t\t\"filename\" \"{}\"", esc(file_rel));
    let _ = writeln!(out, "\t\t\"framerate\" \"{:.0}\"", anim.frame_rate.max(1.0));
    let _ = writeln!(out, "\t\t\"looping\" \"{}\"", if anim.looped { 1 } else { 0 });
    let ty = if anim.delta.is_some() {
        "delta"
    } else if anim.asset_type == 1 {
        "absolute"
    } else {
        "relative"
    };
    let _ = writeln!(out, "\t\t\"type\" \"{ty}\"");
    if !anim.notifies.is_empty() {
        let notes: Vec<String> = anim
            .notifies
            .iter()
            .map(|(n, t)| format!("{}:{}", (t * anim.num_frames as f32).round().max(0.0) as u32, n))
            .collect();
        let _ = writeln!(out, "\t\t\"notetracks\" \"{}\"", esc(&notes.join(",")));
    }
    let _ = writeln!(out, "\t}}");
}

/// Builds a complete `.gdt` file for a set of exported models (with LOD file paths), materials, images, and animations.
pub fn build_gdt(
    models: &[(&ExportModel, Vec<(String, f32)>)],
    anims: &[(&Animation, String)],
    image_ext: &str,
    preset: GdtPreset,
) -> String {
    let mut out = String::from("{\n");
    let mut seen_imgs = BTreeSet::new();
    let mut seen_mats = BTreeSet::new();
    let mut seen_models = BTreeSet::new();
    let mut seen_anims = BTreeSet::new();

    for (model, _) in models {
        for m in &model.materials {
            for (sem, opt) in [
                ("color", &m.textures.color),
                ("normal", &m.textures.normal),
                ("specular", &m.textures.spec),
                ("gloss", &m.textures.gloss),
                ("ao", &m.textures.ao),
                ("emissive", &m.textures.emissive),
            ] {
                if let Some(img) = opt {
                    let clean = img.trim_start_matches(',');
                    if !clean.is_empty() && seen_imgs.insert(clean.to_ascii_lowercase()) {
                        let rel = format!("images\\{clean}.{image_ext}");
                        image_entry(&mut out, clean, &rel, sem, preset);
                    }
                }
            }
            let mkey = m.name.trim_start_matches(',').to_ascii_lowercase();
            if !mkey.is_empty() && seen_mats.insert(mkey) {
                material_entry(&mut out, m, image_ext, preset);
            }
        }
    }

    for (model, lod_files) in models {
        let key = model.name.to_ascii_lowercase();
        if seen_models.insert(key) {
            xmodel_entry(&mut out, model, lod_files, preset);
        }
    }

    for (anim, rel_path) in anims {
        let key = anim.name.to_ascii_lowercase();
        if seen_anims.insert(key) {
            xanim_entry(&mut out, anim, rel_path);
        }
    }

    out.push_str("}\n");
    out
}

/// Formats sound aliases as standard Call of Duty `soundaliases.csv`.
pub fn soundaliases_csv(aliases: &[SoundAliasDef]) -> String {
    let mut out = String::from("name,file,vol_min,vol_max,pitch_min,pitch_max,dist_min,dist_max,loop,secondaryaliasname\n");
    for a in aliases {
        let file = a.sound_file.replace('\\', "/");
        let lp = if a.looping { "looping" } else { "nonlooping" };
        let sec = a.secondary_alias.as_deref().unwrap_or("");
        let _ = writeln!(
            out,
            "{},{},{:.3},{:.3},{:.3},{:.3},{:.1},{:.1},{},{}",
            a.alias_name, file, a.vol_min, a.vol_max, a.pitch_min, a.pitch_max, a.dist_min, a.dist_max, lp, sec
        );
    }
    out
}

/// Formats a `zone_source/<weapon>.csv` asset list for OAT / ModTools.
pub fn zone_source_csv(models: &[String], anims: &[String], materials: &[String], sounds: &[String]) -> String {
    let mut out = String::from("// generated by atlas\n");
    for m in models {
        let _ = writeln!(out, "xmodel,{m}");
    }
    for a in anims {
        let _ = writeln!(out, "xanim,{a}");
    }
    for mat in materials {
        let _ = writeln!(out, "material,{mat}");
    }
    for s in sounds {
        let _ = writeln!(out, "sound,{s}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::ExportBone;
    use crate::modelindex::SurfaceTextures;

    #[test]
    fn builds_valid_gdt_and_csvs() {
        let model = ExportModel {
            name: "viewmodel_ak47".into(),
            bones: vec![
                ExportBone { name: "tag_origin".into(), parent: -1, ..Default::default() },
                ExportBone { name: "j_gun".into(), parent: 0, ..Default::default() },
            ],
            materials: vec![ExportMaterial {
                name: "mtl_ak47".into(),
                textures: SurfaceTextures {
                    color: Some("ak47_c".into()),
                    normal: Some("ak47_n".into()),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let anim = Animation {
            name: "vm_ak47_fire".into(),
            num_frames: 10,
            frame_rate: 30.0,
            looped: false,
            asset_type: 1,
            tracks: vec![],
            delta: None,
            notifies: vec![("sndnt#fire".into(), 0.0)],
        };
        let gdt = build_gdt(
            &[(&model, vec![("xmodel\\viewmodel_ak47.XMODEL_EXPORT".into(), 0.0)])],
            &[(&anim, "xanim\\vm_ak47_fire.XANIM_EXPORT".into())],
            "tiff",
            GdtPreset::Bo3Ape,
        );
        assert!(gdt.starts_with("{\n"));
        assert!(gdt.ends_with("}\n"));
        assert!(gdt.contains("\"ak47_c\" ( \"image.gdf\" )"));
        assert!(gdt.contains("\"ak47_n\" ( \"image.gdf\" )"));
        assert!(gdt.contains("\"mtl_ak47\" ( \"material.gdf\" )"));
        assert!(gdt.contains("\"viewmodel_ak47\" ( \"xmodel.gdf\" )"));
        assert!(gdt.contains("\"vm_ak47_fire\" ( \"xanim.gdf\" )"));

        let csv = soundaliases_csv(&[SoundAliasDef {
            alias_name: "weap_ak47_fire".into(),
            sound_file: "weapons/ak47/fire.wav".into(),
            vol_min: 0.9,
            vol_max: 1.0,
            pitch_min: 0.95,
            pitch_max: 1.05,
            dist_min: 100.0,
            dist_max: 2000.0,
            looping: false,
            secondary_alias: None,
            ..Default::default()
        }]);
        assert!(csv.contains("weap_ak47_fire,weapons/ak47/fire.wav"));
    }
}
