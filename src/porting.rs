//! Cross-title asset porting, transitive dependency resolution, and PBR-to-CoD texture packing.

use crate::modelindex::{Material, ModelIndex};
use crate::project::Workspace;
use crate::source::Catalog;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

/// Transitive dependency graph for an asset being inspected or ported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DependencyClosure {
    pub root_kind: String,
    pub root_name: String,
    pub models: BTreeSet<String>,
    pub materials: BTreeSet<String>,
    pub techsets: BTreeSet<String>,
    pub images: BTreeSet<String>,
    pub missing_images: BTreeSet<String>,
}

/// Summary returned after porting an asset closure into an Atlas project workspace.
#[derive(Clone, Debug, Default)]
pub struct PortReport {
    pub files_written: Vec<PathBuf>,
    pub images_ported: usize,
    pub images_missing: usize,
    pub manifest_entries_added: usize,
}

/// Computes the transitive dependency closure of a single [`Material`].
#[must_use]
pub fn resolve_material_closure(
    mat: &Material,
    known_images: Option<&HashSet<String>>,
) -> DependencyClosure {
    let mut c = DependencyClosure {
        root_kind: "material".into(),
        root_name: mat.name.clone(),
        ..Default::default()
    };
    c.materials.insert(mat.name.clone());
    if let Some(ts) = &mat.techset {
        c.techsets.insert(ts.clone());
    }
    for tex in &mat.textures {
        if let Some(img) = &tex.image {
            let clean = img.strip_prefix(',').unwrap_or(img).to_ascii_lowercase();
            c.images.insert(clean.clone());
            if let Some(known) = known_images
                && !known.contains(&clean)
            {
                c.missing_images.insert(clean);
            }
        }
    }
    c
}

/// Computes the transitive dependency closure of an indexed `XModel` (`model -> materials -> techsets + images`).
#[must_use]
pub fn resolve_model_closure(
    model_name: &str,
    index: &ModelIndex,
    known_images: Option<&HashSet<String>>,
) -> DependencyClosure {
    let mut c = DependencyClosure {
        root_kind: "xmodel".into(),
        root_name: model_name.to_string(),
        ..Default::default()
    };
    c.models.insert(model_name.to_string());
    if let Some(m) = index
        .models
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(model_name))
    {
        for mat_name in m.materials.iter().flatten() {
            if mat_name.is_empty() {
                continue;
            }
            c.materials.insert(mat_name.clone());
            if let Some(mat) = index.material(mat_name) {
                let sub = resolve_material_closure(mat, known_images);
                c.techsets.extend(sub.techsets);
                c.images.extend(sub.images);
                c.missing_images.extend(sub.missing_images);
            }
        }
    }
    c
}

/// Ports a [`Material`] and its referenced images into an active Atlas project's `ported/` and `zone_source/ported.csv`.
pub fn port_material_to_project(
    ws: &Workspace,
    mat: &Material,
    catalog: Option<&Catalog>,
    ifs: Option<&crate::ifs::IfsStore>,
) -> Result<PortReport> {
    let ported_dir = ws.root.join(&ws.project.paths.ported);
    let mat_dir = ported_dir.join("materials");
    let img_dir = ported_dir.join("images");
    let zone_src_dir = ws.root.join(&ws.project.paths.zone_source);
    std::fs::create_dir_all(&mat_dir)?;
    std::fs::create_dir_all(&img_dir)?;
    std::fs::create_dir_all(&zone_src_dir)?;

    let mut report = PortReport::default();
    let safe_name: String = mat
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .collect();

    // 1. Write material JSON descriptor.
    let mat_json = serde_json::json!({
        "name": mat.name,
        "techset": mat.techset,
        "render": mat.render.map(|r| r.describe()),
        "textures": mat.textures.iter().map(|t| serde_json::json!({
            "semantic": t.semantic,
            "sampler": t.sampler,
            "image": t.image,
        })).collect::<Vec<_>>(),
        "constants": mat.constants.iter().map(|(n, v)| serde_json::json!({"name": n, "value": v})).collect::<Vec<_>>(),
    });
    let mat_path = mat_dir.join(format!("{safe_name}.json"));
    std::fs::write(&mat_path, serde_json::to_string_pretty(&mat_json)?)?;
    report.files_written.push(mat_path);

    // 2. Decode and write referenced images as PNG.
    let closure = resolve_material_closure(mat, None);
    for img_name in &closure.images {
        match crate::modeltex::load_image_or_ifs(catalog, ifs, img_name) {
            Ok(tex) => {
                if let Some(m0) = tex.mips.first() {
                    let safe_img: String = img_name
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
                        .collect();
                    let out_png = img_dir.join(format!("{safe_img}.png"));
                    image::save_buffer(
                        &out_png,
                        &m0.rgba,
                        m0.width,
                        m0.height,
                        image::ColorType::Rgba8,
                    )
                    .with_context(|| format!("writing {}", out_png.display()))?;
                    report.files_written.push(out_png);
                    report.images_ported += 1;
                }
            }
            Err(_) => report.images_missing += 1,
        }
    }

    // 3. Append deduplicated entry to `zone_source/ported.csv`.
    let csv_path = zone_src_dir.join("ported.csv");
    let existing = std::fs::read_to_string(&csv_path).unwrap_or_default();
    let entry = format!("material,{}", mat.name);
    if !existing.lines().any(|l| l.trim().eq_ignore_ascii_case(&entry)) {
        let mut next = existing;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&entry);
        next.push('\n');
        std::fs::write(&csv_path, next)?;
        report.files_written.push(csv_path);
        report.manifest_entries_added += 1;
    }

    Ok(report)
}

/// Converts standard PBR Metallic/Roughness RGBA8 images into CoD specular-gloss RGBA8:
/// - `color_out`: dielectric diffuse albedo (`base * (1 - metallic * 0.85)`), alpha preserved
/// - `spec_out`: specular reflectance RGB (`lerp(0.04, base, metallic)`) with `gloss = 1.0 - roughness` in alpha.
pub fn pack_pbr_to_cod(
    base_rgba: &[u8],
    roughness_rgba: Option<&[u8]>,
    metallic_rgba: Option<&[u8]>,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .context("image dimensions overflow")?;
    if base_rgba.len() != expected {
        bail!("base_rgba length {} != expected {}", base_rgba.len(), expected);
    }
    if let Some(r) = roughness_rgba
        && r.len() != expected
    {
        bail!("roughness_rgba length {} != expected {}", r.len(), expected);
    }
    if let Some(m) = metallic_rgba
        && m.len() != expected
    {
        bail!("metallic_rgba length {} != expected {}", m.len(), expected);
    }

    let mut color_out = vec![0u8; expected];
    let mut spec_out = vec![0u8; expected];
    for px in (0..expected).step_by(4) {
        let br = f32::from(base_rgba[px]) / 255.0;
        let bg = f32::from(base_rgba[px + 1]) / 255.0;
        let bb = f32::from(base_rgba[px + 2]) / 255.0;
        let ba = base_rgba[px + 3];

        let rough = roughness_rgba.map_or(0.5, |r| f32::from(r[px]) / 255.0);
        let metal = metallic_rgba.map_or(0.0, |m| f32::from(m[px]) / 255.0);

        let diff_scale = 1.0 - metal * 0.85;
        color_out[px] = (br * diff_scale * 255.0).round().clamp(0.0, 255.0) as u8;
        color_out[px + 1] = (bg * diff_scale * 255.0).round().clamp(0.0, 255.0) as u8;
        color_out[px + 2] = (bb * diff_scale * 255.0).round().clamp(0.0, 255.0) as u8;
        color_out[px + 3] = ba;

        let f0 = 0.04;
        let sr = f0 + (br - f0) * metal;
        let sg = f0 + (bg - f0) * metal;
        let sb = f0 + (bb - f0) * metal;
        let gloss = (1.0 - rough).clamp(0.0, 1.0);
        spec_out[px] = (sr * 255.0).round().clamp(0.0, 255.0) as u8;
        spec_out[px + 1] = (sg * 255.0).round().clamp(0.0, 255.0) as u8;
        spec_out[px + 2] = (sb * 255.0).round().clamp(0.0, 255.0) as u8;
        spec_out[px + 3] = (gloss * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    Ok((color_out, spec_out))
}

/// Declarative source-to-`CoDOL` 3.19 (`v461`) technique-set remapper.
///
/// Maps IW3, IW4, IW5, T5, T6, IW6, and IW7 material techsets onto verified `CoDOL` 3.19
/// `TechniqueSet` names based on geometry domain (`wc_` world vs `mc_` model vs effect/UI)
/// and bound texture semantics (`normal`, `specular`).
#[must_use]
pub fn remap_techset_for_codol(source_techset: Option<&str>, has_normal: bool, has_spec: bool) -> &'static str {
    let raw = source_techset.unwrap_or("").trim().to_ascii_lowercase();
    let base = raw.strip_prefix(',').unwrap_or(&raw);

    if base.contains("sky") {
        return "wc_sky";
    }
    if base.contains("water") {
        return "wc_water";
    }
    if base.contains("effect") || base.starts_with("fx_") || base.contains("particle") {
        return if base.contains("add") { "effect_add_nofog" } else { "effect_zfeather_falloff" };
    }
    if base.starts_with("2d") || base.contains("hud") || base.contains("ui_") {
        return "2d";
    }
    if base.contains("unlit") || base.contains("emissive") {
        return if base.starts_with("wc_") { "wc_unlit" } else { "mc_unlit" };
    }
    if base.contains("decal") || base.contains("multiply") || base.contains("impact") {
        return "wc_unlit_multiply";
    }

    let is_world = base.starts_with("wc_") || base.starts_with("w_") || base.starts_with("l_");
    let alpha_test = base.contains("atest") || base.contains("_t0c0");
    match (is_world, alpha_test, has_normal, has_spec) {
        (true, true, true, true) => "wc_l_sm_t0c0n0s0",
        (true, true, true, false) => "wc_l_sm_t0c0n0",
        (true, true, false, _) => "wc_l_sm_t0c0",
        (true, false, true, true) => "wc_l_sm_r0c0n0s0",
        (true, false, true, false) => "wc_l_sm_r0c0n0",
        (true, false, false, true) => "wc_l_sm_r0c0s0",
        (true, false, false, false) => "wc_l_sm_r0c0",
        (false, true, true, true) => "mc_l_sm_t0c0n0s0",
        (false, true, true, false) => "mc_l_sm_t0c0n0",
        (false, true, false, _) => "mc_l_sm_t0c0",
        (false, false, true, true) => "mc_l_sm_r0c0n0s0",
        (false, false, true, false) => "mc_l_sm_r0c0n0",
        (false, false, false, true) => "mc_l_sm_r0c0s0",
        (false, false, false, false) => "mc_l_sm_r0c0",
    }
}

/// Summary of one ported material descriptor in `<project>/ported/materials/*.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortedMaterialEntry {
    pub path: PathBuf,
    pub name: String,
    pub current_techset: String,
    pub suggested_codol_techset: String,
    pub texture_count: usize,
    pub has_normal: bool,
    pub has_spec: bool,
}

/// Scans `<project>/ported/materials/*.json` and computes suggested `CoDOL` 3.19 techset mappings.
#[must_use]
pub fn scan_ported_materials(ws: &Workspace) -> Vec<PortedMaterialEntry> {
    let dir = ws.root.join(&ws.project.paths.ported).join("materials");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let name = val
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unnamed")
            .to_string();
        let current_techset = val
            .get("techset")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        let textures = val.get("textures").and_then(serde_json::Value::as_array);
        let texture_count = textures.map_or(0, Vec::len);
        let has_normal = textures.is_some_and(|arr| {
            arr.iter().any(|t| {
                t.get("semantic").and_then(serde_json::Value::as_u64) == Some(u64::from(crate::modelindex::SEMANTIC_NORMAL))
                    || t.get("semantic")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("normal"))
            })
        });
        let has_spec = textures.is_some_and(|arr| {
            arr.iter().any(|t| {
                t.get("semantic").and_then(serde_json::Value::as_u64) == Some(u64::from(crate::modelindex::SEMANTIC_SPECULAR))
                    || t.get("semantic")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("specular"))
            })
        });
        let suggested = remap_techset_for_codol(
            (!current_techset.is_empty()).then_some(current_techset.as_str()),
            has_normal,
            has_spec,
        )
        .to_string();
        entries.push(PortedMaterialEntry {
            path,
            name,
            current_techset,
            suggested_codol_techset: suggested,
            texture_count,
            has_normal,
            has_spec,
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// Rewrites `techset` in a ported material JSON descriptor on disk.
pub fn write_ported_material_techset(path: &std::path::Path, new_techset: &str) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut val: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "techset".to_string(),
            serde_json::Value::String(new_techset.trim().to_string()),
        );
    }
    std::fs::write(path, serde_json::to_string_pretty(&val)?)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modelindex::{SEMANTIC_COLOR, SEMANTIC_NORMAL, Texture};
    use crate::project::TargetGame;

    #[test]
    fn material_closure_and_project_port() {
        let m = Material {
            name: "mtl_crate_test".into(),
            techset: Some("wc_lit_sm".into()),
            render: None,
            textures: vec![
                Texture { semantic: SEMANTIC_COLOR, sampler: 0, hash: 1, image: Some(",crate_col".into()) },
                Texture { semantic: SEMANTIC_NORMAL, sampler: 1, hash: 2, image: Some("crate_nml".into()) },
            ],
            constants: vec![],
        };
        let known: HashSet<String> = ["crate_col".to_string()].into_iter().collect();
        let cl = resolve_material_closure(&m, Some(&known));
        assert_eq!(cl.images.len(), 2);
        assert!(cl.missing_images.contains("crate_nml"));

        let dir = std::env::temp_dir().join(format!("atlas_port_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = Workspace::init(&dir, "port_test", TargetGame::Codol319, None, None).unwrap();
        let rep = port_material_to_project(&ws, &m, None, None).unwrap();
        assert_eq!(rep.manifest_entries_added, 1);
        assert!(dir.join("ported/materials/mtl_crate_test.json").is_file());
        let csv = std::fs::read_to_string(dir.join("zone_source/ported.csv")).unwrap();
        assert!(csv.contains("material,mtl_crate_test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pbr_to_cod_spec_gloss_conversion() {
        // Pure chrome pixel: base=(200,200,200,255), roughness=0.2 (gloss=0.8), metallic=1.0
        let base = [200u8, 200, 200, 255];
        let rough = [51u8, 51, 51, 255];
        let metal = [255u8, 255, 255, 255];
        let (col, spec) = pack_pbr_to_cod(&base, Some(&rough), Some(&metal), 1, 1).unwrap();
        assert!(col[0] < 40, "metallic diffuse should darken, got {}", col[0]);
        assert!((spec[0] as i32 - 200).abs() <= 2, "metallic specular should match base, got {}", spec[0]);
        assert!((spec[3] as i32 - 204).abs() <= 2, "gloss alpha should be 1-roughness, got {}", spec[3]);
    }

    #[test]
    fn declarative_codol_techset_remapping_and_json_update() {
        assert_eq!(remap_techset_for_codol(Some("wc_l_sm_r0c0n0s0"), true, true), "wc_l_sm_r0c0n0s0");
        assert_eq!(remap_techset_for_codol(Some("lit_t6_weapon_gloss"), true, true), "mc_l_sm_r0c0n0s0");
        assert_eq!(remap_techset_for_codol(Some("wc_atest_foliage"), true, false), "wc_l_sm_t0c0n0");
        assert_eq!(remap_techset_for_codol(Some("fx_spark_add"), false, false), "effect_add_nofog");
        assert_eq!(remap_techset_for_codol(Some("wc_decal_impact"), false, false), "wc_unlit_multiply");

        let dir = std::env::temp_dir().join(format!("atlas_remap_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = Workspace::init(&dir, "remap_test", TargetGame::Codol319, None, None).unwrap();
        let m = Material {
            name: "mtl_bo2_gun".into(),
            techset: Some("lit_weapon_t6".into()),
            render: None,
            textures: vec![
                Texture { semantic: SEMANTIC_COLOR, sampler: 0, hash: 1, image: Some("gun_col".into()) },
                Texture { semantic: SEMANTIC_NORMAL, sampler: 1, hash: 2, image: Some("gun_nml".into()) },
            ],
            constants: vec![],
        };
        port_material_to_project(&ws, &m, None, None).unwrap();
        let scanned = scan_ported_materials(&ws);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].suggested_codol_techset, "mc_l_sm_r0c0n0");
        write_ported_material_techset(&scanned[0].path, &scanned[0].suggested_codol_techset).unwrap();
        let rescanned = scan_ported_materials(&ws);
        assert_eq!(rescanned[0].current_techset, "mc_l_sm_r0c0n0");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
