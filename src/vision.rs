//! Call of Duty `.vision` post-processing parser, serializer, presets, and GPU uniform packing.
//!
//! Reads `vision/<map>.vision` rawfiles (loose `raw/vision/` or embedded inside map fastfiles)
//! and packs `r_film*` / `r_glow*` parameters into 3 `float4` registers shared identically
//! across Direct3D 9, Direct3D 11, and wgpu.

use std::path::Path;

/// Built-in viewport vision/post-FX modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VisionPreset {
    #[default]
    MapDefault,
    RawLinear,
    Thermal,
    NightVision,
    HighContrast,
}

impl VisionPreset {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::MapDefault, "Vision: Map"),
        (Self::RawLinear, "Vision: Off"),
        (Self::Thermal, "Vision: Thermal"),
        (Self::NightVision, "Vision: Night Vision"),
        (Self::HighContrast, "Vision: High Contrast"),
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MapDefault => "Vision: Map",
            Self::RawLinear => "Vision: Off",
            Self::Thermal => "Vision: Thermal",
            Self::NightVision => "Vision: Night Vision",
            Self::HighContrast => "Vision: High Contrast",
        }
    }
}

/// Parsed CoD `.vision` post-processing & filmic color-grading state.
#[derive(Clone, Debug, PartialEq)]
pub struct VisionSettings {
    pub name: String,
    pub film_enable: bool,
    pub film_brightness: f32,
    pub film_contrast: f32,
    pub film_desaturation: f32,
    pub film_invert: bool,
    pub film_light_tint: [f32; 3],
    pub film_dark_tint: [f32; 3],
    pub glow_enable: bool,
    pub glow_intensity: f32,
    /// `0 = normal`, `1 = thermal`, `2 = night vision`.
    pub special_mode: u8,
}

impl Default for VisionSettings {
    fn default() -> Self {
        Self {
            name: "default".into(),
            film_enable: false,
            film_brightness: 0.0,
            film_contrast: 1.0,
            film_desaturation: 0.0,
            film_invert: false,
            film_light_tint: [1.0, 1.0, 1.0],
            film_dark_tint: [1.0, 1.0, 1.0],
            glow_enable: false,
            glow_intensity: 0.0,
            special_mode: 0,
        }
    }
}

impl VisionSettings {
    /// Returns the effective settings for `preset`, using `map_vision` when `MapDefault` is active.
    #[must_use]
    pub fn for_preset(preset: VisionPreset, map_vision: Option<&Self>) -> Self {
        match preset {
            VisionPreset::MapDefault => map_vision.cloned().unwrap_or_default(),
            VisionPreset::RawLinear => Self::default(),
            VisionPreset::Thermal => Self {
                name: "thermal".into(),
                film_enable: true,
                film_contrast: 1.35,
                film_desaturation: 1.0,
                special_mode: 1,
                ..Self::default()
            },
            VisionPreset::NightVision => Self {
                name: "nvg".into(),
                film_enable: true,
                film_brightness: 0.14,
                film_contrast: 1.25,
                film_desaturation: 0.9,
                film_invert: false,
                film_light_tint: [0.35, 1.25, 0.42],
                film_dark_tint: [0.06, 0.30, 0.08],
                glow_enable: true,
                glow_intensity: 0.35,
                special_mode: 2,
            },
            VisionPreset::HighContrast => Self {
                name: "high_contrast".into(),
                film_enable: true,
                film_brightness: 0.02,
                film_contrast: 1.28,
                film_desaturation: 0.12,
                film_invert: false,
                film_light_tint: [1.05, 1.02, 0.96],
                film_dark_tint: [0.88, 0.92, 1.02],
                glow_enable: true,
                glow_intensity: 0.2,
                special_mode: 0,
            },
        }
    }

    /// Parses a CoD `.vision` file (`"key" "value"` lines).
    #[must_use]
    pub fn parse_text(name: impl Into<String>, text: &str) -> Self {
        let mut v = Self { name: name.into(), ..Self::default() };
        for raw_line in text.lines() {
            let line = raw_line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((k, val)) = parse_quoted_pair(line) else { continue };
            match k.to_ascii_lowercase().as_str() {
                "r_filmenable" | "520" => v.film_enable = parse_f32(&val) > 0.5,
                "r_filmbrightness" | "521" => v.film_brightness = parse_f32(&val).clamp(-1.0, 1.0),
                "r_filmcontrast" | "522" => v.film_contrast = parse_f32(&val).clamp(0.1, 4.0),
                "r_filmdesaturation" | "523" => v.film_desaturation = parse_f32(&val).clamp(0.0, 1.0),
                "r_filminvert" | "525" => v.film_invert = parse_f32(&val) > 0.5,
                "r_filmlighttint" | "526" => {
                    if let Some(rgb) = parse_rgb(&val) {
                        v.film_light_tint = rgb;
                    }
                }
                "r_filmdarktint" | "528" => {
                    if let Some(rgb) = parse_rgb(&val) {
                        v.film_dark_tint = rgb;
                    }
                }
                "r_glow" | "511" => v.glow_enable = parse_f32(&val) > 0.5,
                "r_glowbloomintensity0" | "514" => v.glow_intensity = parse_f32(&val).clamp(0.0, 2.0),
                _ => {}
            }
        }
        v
    }

    /// Formats the settings back into a standard CoD `.vision` rawfile.
    #[must_use]
    pub fn to_vision_text(&self) -> String {
        format!(
            "r_glow                  \"{}\"\n\
             r_glowBloomIntensity0   \"{:.3}\"\n\
             r_filmEnable            \"{}\"\n\
             r_filmContrast          \"{:.3}\"\n\
             r_filmBrightness        \"{:.3}\"\n\
             r_filmDesaturation      \"{:.3}\"\n\
             r_filmInvert            \"{}\"\n\
             r_filmLightTint         \"{:.3} {:.3} {:.3}\"\n\
             r_filmDarkTint          \"{:.3} {:.3} {:.3}\"\n",
            u8::from(self.glow_enable),
            self.glow_intensity,
            u8::from(self.film_enable),
            self.film_contrast,
            self.film_brightness,
            self.film_desaturation,
            u8::from(self.film_invert),
            self.film_light_tint[0],
            self.film_light_tint[1],
            self.film_light_tint[2],
            self.film_dark_tint[0],
            self.film_dark_tint[1],
            self.film_dark_tint[2],
        )
    }

    /// Packs into 3 `float4` shader registers (`c40..c42` / `Uniforms`):
    /// - `film`: `[brightness, contrast, desaturation, glow_boost]`
    /// - `light_tint`: `[light_r, light_g, light_b, special_or_invert]`
    ///   (`w = 0` normal, `1` invert, `2` thermal, `3` night vision)
    /// - `dark_tint`: `[dark_r, dark_g, dark_b, enable (0/1)]`
    #[must_use]
    pub fn to_shader_uniforms(&self) -> ([f32; 4], [f32; 4], [f32; 4]) {
        let mode = match (self.special_mode, self.film_invert) {
            (1, _) => 2.0,
            (2, _) => 3.0,
            (_, true) => 1.0,
            _ => 0.0,
        };
        let glow = if self.glow_enable { self.glow_intensity } else { 0.0 };
        let enable = if self.film_enable || self.glow_enable || self.special_mode != 0 {
            1.0
        } else {
            0.0
        };
        (
            [self.film_brightness, self.film_contrast, self.film_desaturation, glow],
            [self.film_light_tint[0], self.film_light_tint[1], self.film_light_tint[2], mode],
            [self.film_dark_tint[0], self.film_dark_tint[1], self.film_dark_tint[2], enable],
        )
    }

    /// Discovers `vision/<map>.vision` from loose `raw/vision/` folders or embedded fastfile rawfiles.
    #[must_use]
    pub fn load_for_map(zone_path: &Path, root: &Path) -> Option<Self> {
        let stem = zone_path.file_stem()?.to_string_lossy().to_ascii_lowercase();
        let map_name = stem
            .strip_suffix("_load")
            .or_else(|| stem.strip_suffix("_patch"))
            .unwrap_or(&stem);
        let rel = format!("vision/{map_name}.vision");
        for cand in [
            root.join("raw").join(&rel),
            root.join("main").join(&rel),
            root.join(&rel),
        ] {
            if let Ok(text) = std::fs::read_to_string(&cand) {
                return Some(Self::parse_text(map_name, &text));
            }
        }
        // Reuse `map_fx::collect_map_rawfiles` so `.vision` extraction works across IW3..T6 and CoDOL with zero duplication.
        if let Ok(peek) = crate::zone::fastfile::peek(zone_path) {
            let key = crate::zone::export::find_key(root).ok();
            let rawfiles = crate::map_fx::collect_map_rawfiles(zone_path, root, &peek, key.as_ref());
            if let Some((rf_name, text)) = rawfiles
                .iter()
                .find(|(n, _)| n.to_ascii_lowercase().ends_with(".vision"))
            {
                return Some(Self::parse_text(rf_name.clone(), text));
            }
        }
        None
    }
}

fn parse_quoted_pair(line: &str) -> Option<(String, String)> {
    let mut parts = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut s = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                s.push(ch);
            }
            parts.push(s);
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                s.push(ch);
                chars.next();
            }
            parts.push(s);
        }
        if parts.len() == 2 {
            break;
        }
    }
    (parts.len() == 2).then(|| (parts.remove(0), parts.remove(0)))
}

fn parse_f32(s: &str) -> f32 {
    s.trim().parse::<f32>().unwrap_or(0.0)
}

fn parse_rgb(s: &str) -> Option<[f32; 3]> {
    let nums: Vec<f32> = s
        .split_whitespace()
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    (nums.len() >= 3).then(|| [nums[0].clamp(0.0, 4.0), nums[1].clamp(0.0, 4.0), nums[2].clamp(0.0, 4.0)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips_cod_vision_file() {
        let src = r#"
            r_glow                  "1"
            r_glowBloomIntensity0   "0.45"
            r_filmEnable            "1"
            r_filmContrast          "1.20"
            r_filmBrightness        "0.05"
            r_filmDesaturation      "0.25"
            r_filmInvert            "0"
            r_filmLightTint         "1.10 0.98 0.85"
            r_filmDarkTint          "0.80 0.86 0.95"
        "#;
        let v = VisionSettings::parse_text("mp_crash", src);
        assert!(v.film_enable);
        assert!(v.glow_enable);
        assert!((v.film_contrast - 1.2).abs() < 1e-4);
        assert!((v.film_light_tint[0] - 1.1).abs() < 1e-4);
        assert!((v.film_dark_tint[2] - 0.95).abs() < 1e-4);

        let rt = VisionSettings::parse_text("mp_crash", &v.to_vision_text());
        assert_eq!(rt.film_enable, v.film_enable);
        assert!((rt.glow_intensity - v.glow_intensity).abs() < 1e-3);
        assert!((rt.film_desaturation - v.film_desaturation).abs() < 1e-3);
    }

    #[test]
    fn thermal_and_nvg_presets_pack_special_mode() {
        let (_, lt, dt) = VisionSettings::for_preset(VisionPreset::Thermal, None).to_shader_uniforms();
        assert!((lt[3] - 2.0).abs() < 1e-5);
        assert!((dt[3] - 1.0).abs() < 1e-5);
        let (_, lt_nvg, _) = VisionSettings::for_preset(VisionPreset::NightVision, None).to_shader_uniforms();
        assert!((lt_nvg[3] - 3.0).abs() < 1e-5);
    }

    #[test]
    fn parses_codol_319_numeric_vision_dvars() {
        let src = r#"
            "511" "1"
            "514" "0.25"
            "520" "1"
            "522" "1.17"
            "521" "0.025"
            "523" "0"
            "525" "0"
            "526" "1.05 1 0.96"
            "528" "0.94 0.99 1.07"
        "#;
        let v = VisionSettings::parse_text("mp_nuked", src);
        assert!(v.glow_enable);
        assert!((v.glow_intensity - 0.25).abs() < 1e-4);
        assert!(v.film_enable);
        assert!((v.film_contrast - 1.17).abs() < 1e-4);
        assert!((v.film_brightness - 0.025).abs() < 1e-4);
        assert!((v.film_light_tint[0] - 1.05).abs() < 1e-4);
        assert!((v.film_dark_tint[2] - 1.07).abs() < 1e-4);
    }
}
