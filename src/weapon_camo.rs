//! Multi-generation Call of Duty weapon skin & camouflage resolver.
//!
//! Supports all three retail CoD skin architectures:
//! - **Gen 1 (IW3 / IW4 / IW5 / CoDOL):** `WeaponDef.gunXModel[0..16]` per-camo `XModel` slots.
//! - **Gen 2 (T5 / Black Ops 1):** `StringTable` material-clone texture swaps & gold/black palettes.
//! - **Gen 3 (T6 / Black Ops II):** `WeaponCamo` image sets (`solid`, `pattern`, UV `offset`, `scale`).

use crate::modelindex::SurfaceTextures;
use crate::modeltex::{MipLevel, TexImage};
use crate::zone::iw_assets::WeaponBundle;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Live animation / shader preview mode for custom camos in the Weapon Workbench viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CamoAnimMode {
    #[default]
    Static,
    ScrollUv,
    HueCycle,
    PulseGlow,
}

impl CamoAnimMode {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Static, "Static"),
        (Self::ScrollUv, "Scroll UV (Animated)"),
        (Self::HueCycle, "Rainbow / Hue Cycle"),
        (Self::PulseGlow, "Pulse Glow"),
    ];
}

/// Interactive Custom Camo Studio state: lets artists drop any `.png`/`.dds`/`.tga`/`.jpg`/`.iwi`
/// texture onto the live 3D viewmodel with UV tiling, scrolling, hue cycling, and glow pulsing.
#[derive(Clone, Debug)]
pub struct CustomCamoState {
    pub enabled: bool,
    pub path: Option<PathBuf>,
    pub tex_key: String,
    pub anim_mode: CamoAnimMode,
    pub uv_scale: f32,
    pub uv_offset: [f32; 2],
    pub scroll_speed: [f32; 2],
    pub tint: [f32; 3],
    pub pulse_speed: f32,
    pub pulse_strength: f32,
    /// When non-empty, only surfaces whose index is `true` receive the custom camo.
    pub surface_mask: Vec<bool>,
}

impl Default for CustomCamoState {
    fn default() -> Self {
        Self {
            enabled: false,
            path: None,
            tex_key: "__atlas_custom_camo__".to_string(),
            anim_mode: CamoAnimMode::Static,
            uv_scale: 1.0,
            uv_offset: [0.0, 0.0],
            scroll_speed: [0.18, 0.06],
            tint: [1.0, 1.0, 1.0],
            pulse_speed: 2.2,
            pulse_strength: 0.35,
            surface_mask: Vec::new(),
        }
    }
}

impl CustomCamoState {
    /// Computes the live `[r, g, b, 255]` vertex-color tint for the current animation time.
    #[must_use]
    pub fn live_color(&self, time: f32) -> [u8; 4] {
        let rgb = match self.anim_mode {
            CamoAnimMode::Static | CamoAnimMode::ScrollUv => self.tint,
            CamoAnimMode::HueCycle => {
                let h = (time * self.pulse_speed * 0.25).fract();
                let c = hsv_to_rgb(h, 0.85, 1.0);
                [c[0] * self.tint[0], c[1] * self.tint[1], c[2] * self.tint[2]]
            }
            CamoAnimMode::PulseGlow => {
                let p = 1.0 - self.pulse_strength + self.pulse_strength * (0.5 + 0.5 * (time * self.pulse_speed).sin());
                [self.tint[0] * p, self.tint[1] * p, self.tint[2] * p]
            }
        };
        [
            (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            255,
        ]
    }

    /// Computes live UV offset `(du, dv)` for the current time.
    #[must_use]
    pub fn live_uv_offset(&self, time: f32) -> [f32; 2] {
        match self.anim_mode {
            CamoAnimMode::ScrollUv => [
                (self.uv_offset[0] + time * self.scroll_speed[0]).rem_euclid(1.0),
                (self.uv_offset[1] + time * self.scroll_speed[1]).rem_euclid(1.0),
            ],
            _ => self.uv_offset,
        }
    }

    #[must_use]
    pub fn is_animated(&self) -> bool {
        self.enabled && self.anim_mode != CamoAnimMode::Static
    }
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((h6 % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h6 as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

/// Composites a CoDOL 3.19 tiled `weapon_detail_*` camo texture onto a weapon surface's base
/// albedo texture at `detail_scale`, preserving the base material's surface shading/AO/wear.
#[must_use]
pub fn composite_detail_camo(base: &TexImage, detail: &TexImage, detail_scale: [f32; 2]) -> TexImage {
    let (Some(bm), Some(dm)) = (base.mips.first(), detail.mips.first()) else {
        return base.clone();
    };
    let (bw, bh) = (bm.width as usize, bm.height as usize);
    let (dw, dh) = (dm.width as usize, dm.height as usize);
    if bw == 0 || bh == 0 || dw == 0 || dh == 0 {
        return base.clone();
    }
    let su = if detail_scale[0].is_finite() && detail_scale[0] > 0.0 { detail_scale[0] } else { 1.0 };
    let sv = if detail_scale[1].is_finite() && detail_scale[1] > 0.0 { detail_scale[1] } else { su };
    let mut out = vec![0u8; bw * bh * 4];
    for y in 0..bh {
        let v = ((y as f32 + 0.5) / bh as f32 * sv).rem_euclid(1.0);
        let dy = ((v * dh as f32) as usize).min(dh - 1);
        for x in 0..bw {
            let u = ((x as f32 + 0.5) / bw as f32 * su).rem_euclid(1.0);
            let dx = ((u * dw as f32) as usize).min(dw - 1);
            let bi = (y * bw + x) * 4;
            let di = (dy * dw + dx) * 4;
            let br = bm.rgba[bi] as f32 / 255.0;
            let bg = bm.rgba[bi + 1] as f32 / 255.0;
            let bb = bm.rgba[bi + 2] as f32 / 255.0;
            let ba = bm.rgba[bi + 3];
            let dr = dm.rgba[di] as f32 / 255.0;
            let dg = dm.rgba[di + 1] as f32 / 255.0;
            let db = dm.rgba[di + 2] as f32 / 255.0;
            // Preserve base metal/wood luminance & wear while applying the tiled camo pattern.
            let lum = (0.299 * br + 0.587 * bg + 0.114 * bb).clamp(0.0, 1.0);
            let shade = 0.42 + 0.90 * lum;
            let blend = 0.80;
            let r = (br * (1.0 - blend) + (dr * shade) * blend).clamp(0.0, 1.0);
            let g = (bg * (1.0 - blend) + (dg * shade) * blend).clamp(0.0, 1.0);
            let b = (bb * (1.0 - blend) + (db * shade) * blend).clamp(0.0, 1.0);
            out[bi] = (r * 255.0).round() as u8;
            out[bi + 1] = (g * 255.0).round() as u8;
            out[bi + 2] = (b * 255.0).round() as u8;
            out[bi + 3] = ba;
        }
    }
    TexImage {
        mips: vec![MipLevel { width: bm.width, height: bm.height, rgba: out }],
        clamp_u: base.clamp_u,
        clamp_v: base.clamp_v,
    }
}

/// Loads a local custom camo image (`.png`, `.jpg`, `.tga`, `.bmp`, `.dds`, or `.iwi`) into a GPU-ready [`TexImage`].
pub fn load_custom_camo_image(path: &Path) -> Result<TexImage> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "iwi" {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        return crate::modeltex::decode_iwi_bytes(&path.display().to_string(), &bytes);
    }
    let img = image::open(path)
        .with_context(|| format!("decoding custom camo {}", path.display()))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok(TexImage {
        mips: vec![MipLevel { width: w, height: h, rgba: img.into_raw() }],
        clamp_u: false,
        clamp_v: false,
    })
}

/// Engine generation of a resolved camo/skin variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CamoGen {
    ModelVariant,
    TextureSwap,
    WeaponCamoSet,
}

/// One selectable skin / camo variant for a weapon.
#[derive(Clone, Debug, PartialEq)]
pub struct CamoChoice {
    pub slot: usize,
    pub label: String,
    pub kind: CamoGen,
    /// Replacement `XModel` name for Gen 1 (`gunXModel[slot]`) camos.
    pub model_name: Option<String>,
    /// Per-material texture overrides for Gen 2 (T5) / Gen 3 (T6) camos.
    pub material_overrides: HashMap<String, SurfaceTextures>,
    /// Optional UV `(offset_u, offset_v, scale)` for T6 `WeaponCamo` patterns.
    pub uv_transform: Option<([f32; 2], f32)>,
}

/// Conventional IW4 / MW2 camo slot names (indices 0..=8).
const IW4_CAMO_LABELS: &[&str] = &[
    "Base",
    "Woodland",
    "Desert",
    "Arctic",
    "Digital",
    "Urban",
    "Blue Tiger",
    "Red Tiger",
    "Fall",
];

fn human_camo_label(slot: usize, model_name: &str) -> String {
    let lc = model_name.to_ascii_lowercase();
    for (kw, label) in [
        ("woodland", "Woodland"),
        ("desert", "Desert"),
        ("arctic", "Arctic"),
        ("digital", "Digital"),
        ("urban", "Urban"),
        ("blue_tiger", "Blue Tiger"),
        ("red_tiger", "Red Tiger"),
        ("orange_fall", "Fall"),
        ("fall", "Fall"),
        ("gold", "Gold"),
        ("platinum", "Platinum"),
        ("diamond", "Diamond"),
        ("carbon", "Carbon"),
        ("blood", "Blood"),
        ("neon", "Neon"),
    ] {
        if lc.contains(kw) {
            return format!("{label} ({model_name})");
        }
    }
    if let Some(&name) = IW4_CAMO_LABELS.get(slot) {
        format!("{name} ({model_name})")
    } else {
        format!("Skin #{slot} ({model_name})")
    }
}

/// Discovers all selectable Gen 1 (`gunXModel[0..16]`) camo/skin variants on `bundle`
/// whose model exists in `indexed_names` (or all non-placeholder models if `indexed_names` is empty).
#[must_use]
pub fn resolve_bundle_camos(bundle: &WeaponBundle, indexed_names: &[String]) -> Vec<CamoChoice> {
    let is_placeholder = |n: &str| {
        let lc = n.trim().trim_start_matches(',').to_ascii_lowercase();
        lc.is_empty() || matches!(lc.as_str(), "tag_origin" | "void" | "fx" | "defaultweapon" | "none")
    };
    let mut out = Vec::new();
    for (slot, vm) in bundle.viewmodels.iter().enumerate() {
        if is_placeholder(vm) {
            continue;
        }
        let clean = vm.trim_start_matches(',');
        if !indexed_names.is_empty()
            && !indexed_names.iter().any(|n| n.trim_start_matches(',').eq_ignore_ascii_case(clean))
        {
            continue;
        }
        out.push(CamoChoice {
            slot,
            label: human_camo_label(slot, clean),
            kind: CamoGen::ModelVariant,
            model_name: Some(clean.to_string()),
            material_overrides: HashMap::new(),
            uv_transform: None,
        });
    }
    out
}

/// Applies Gen 2 / Gen 3 `material_overrides` onto a surface texture list in place.
pub fn apply_material_overrides(
    surface_materials: &[Option<&str>],
    surface_tex: &mut [SurfaceTextures],
    overrides: &HashMap<String, SurfaceTextures>,
) -> usize {
    if overrides.is_empty() {
        return 0;
    }
    let mut replaced = 0usize;
    for (mat_name, tex) in surface_materials.iter().zip(surface_tex.iter_mut()) {
        let Some(name) = mat_name else { continue };
        let key = name.trim_start_matches(',').to_ascii_lowercase();
        if let Some(ov) = overrides.get(&key) {
            *tex = ov.clone();
            replaced += 1;
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_iw4_gun_xmodel_camo_slots_and_skips_placeholders() {
        let bundle = WeaponBundle {
            name: "ak47_mp".into(),
            viewmodels: vec![
                "tag_origin".into(),
                "viewmodel_ak47".into(),
                "viewmodel_ak47_red_tiger".into(),
                "viewmodel_ak47_gold".into(),
            ],
            ..Default::default()
        };
        let indexed = vec![
            "viewmodel_ak47".into(),
            "viewmodel_ak47_red_tiger".into(),
            "viewmodel_ak47_gold".into(),
        ];
        let camos = resolve_bundle_camos(&bundle, &indexed);
        assert_eq!(camos.len(), 3);
        assert_eq!(camos[0].model_name.as_deref(), Some("viewmodel_ak47"));
        assert!(camos[1].label.contains("Red Tiger"));
        assert!(camos[2].label.contains("Gold"));
    }

    #[test]
    fn applies_material_texture_overrides_case_and_comma_insensitively() {
        let mut tex = vec![SurfaceTextures {
            color: Some("base_col".into()),
            ..Default::default()
        }];
        let mut overrides = HashMap::new();
        overrides.insert(
            "mc/mtl_ak47".into(),
            SurfaceTextures {
                color: Some("camo_gold_col".into()),
                ..Default::default()
            },
        );
        let n = apply_material_overrides(&[Some(",mc/MTL_AK47")], &mut tex, &overrides);
        assert_eq!(n, 1);
        assert_eq!(tex[0].color.as_deref(), Some("camo_gold_col"));
    }
}
