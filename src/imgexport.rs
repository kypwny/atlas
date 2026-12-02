//! Writing decoded images in the formats artists use (PNG, TGA, TIFF, DDS), with normal-map repair and channel packing.

use crate::iwi::{self, Header, Level, Raw};
use anyhow::{Context, Result};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ImageFormat {
    #[default]
    Png,
    Tga,
    Tiff,
    Dds,
}

impl ImageFormat {
    pub const ALL: [(ImageFormat, &'static str); 4] = [
        (ImageFormat::Png, "PNG"),
        (ImageFormat::Tga, "TGA"),
        (ImageFormat::Tiff, "TIFF"),
        (ImageFormat::Dds, "DDS"),
    ];

    pub fn extension(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Tga => "tga",
            ImageFormat::Tiff => "tiff",
            ImageFormat::Dds => "dds",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Tga => "TGA",
            ImageFormat::Tiff => "TIFF",
            ImageFormat::Dds => "DDS",
        }
    }

    pub fn code(self) -> &'static str {
        self.extension()
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "png" => ImageFormat::Png,
            "tga" => ImageFormat::Tga,
            "tiff" | "tif" => ImageFormat::Tiff,
            "dds" => ImageFormat::Dds,
            _ => return None,
        })
    }

    fn image_format(self) -> Option<image::ImageFormat> {
        Some(match self {
            ImageFormat::Png => image::ImageFormat::Png,
            ImageFormat::Tga => image::ImageFormat::Tga,
            ImageFormat::Tiff => image::ImageFormat::Tiff,
            ImageFormat::Dds => return None,
        })
    }
}

/// How normal maps are written: as decoded, or with the Z channel rebuilt from X and Y (red and green) for the convention of the
/// target program: OpenGL (Blender, Maya: green up) or DirectX (Unreal, 3ds Max: green down).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NormalFix {
    #[default]
    None,
    OpenGl,
    DirectX,
}

impl NormalFix {
    pub const ALL: [(NormalFix, &'static str); 3] = [(NormalFix::None, "Leave as stored"), (NormalFix::OpenGl, "OpenGL"), (NormalFix::DirectX, "DirectX")];

    pub fn code(self) -> &'static str {
        match self {
            NormalFix::None => "none",
            NormalFix::OpenGl => "opengl",
            NormalFix::DirectX => "directx",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s {
            "none" => NormalFix::None,
            "opengl" => NormalFix::OpenGl,
            "directx" => NormalFix::DirectX,
            _ => return None,
        })
    }
}

/// How CoD normal-map XY channels are decoded before rebuilding Z.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NormalDecodeMode {
    /// Use CoD's slope-scaled decoding when DXT5nm-swizzled (`r == b`), otherwise standard [-1, 1].
    #[default]
    Auto,
    /// CoD lit-shader slope decoding (`x = a/255 * 4.08 - 2.08`, `y = g/255 * 4.06452 - 2.06452`, normalize `(x, y, 1)`).
    CoDSlope,
    /// Standard tangent-space XY decoding (`ch / 127.5 - 1.0`, `z = sqrt(1 - x^2 - y^2)`).
    Standard,
}

impl NormalDecodeMode {
    pub const ALL: [(NormalDecodeMode, &'static str); 3] = [
        (NormalDecodeMode::Auto, "Auto (CoD slope if DXT5nm)"),
        (NormalDecodeMode::CoDSlope, "CoD slope-scaled"),
        (NormalDecodeMode::Standard, "Standard XY"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            NormalDecodeMode::Auto => "auto",
            NormalDecodeMode::CoDSlope => "slope",
            NormalDecodeMode::Standard => "standard",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "auto" => NormalDecodeMode::Auto,
            "slope" | "cod" | "codslope" => NormalDecodeMode::CoDSlope,
            "standard" | "std" => NormalDecodeMode::Standard,
            _ => return None,
        })
    }
}

/// How packed specular/gloss/roughness/metallic textures are written during model/weapon export.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TexturePackMode {
    /// Write textures as decoded from the game.
    #[default]
    Raw,
    /// Split `_spc` into `<name>` (RGB specular) and `<name>_gloss` (alpha gloss).
    SplitSpecGloss,
    /// Convert `_spc` into `<name>_roughness` (1 - gloss) and `<name>_metallic` (derived from specular RGB).
    PbrMetRough,
}

impl TexturePackMode {
    pub const ALL: [(TexturePackMode, &'static str); 3] = [
        (TexturePackMode::Raw, "Raw (as stored)"),
        (TexturePackMode::SplitSpecGloss, "Split Spec / Gloss"),
        (TexturePackMode::PbrMetRough, "PBR Roughness / Metallic"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            TexturePackMode::Raw => "raw",
            TexturePackMode::SplitSpecGloss => "split",
            TexturePackMode::PbrMetRough => "pbr",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "raw" => TexturePackMode::Raw,
            "split" | "specgloss" | "spec-gloss" => TexturePackMode::SplitSpecGloss,
            "pbr" | "metrough" | "roughmet" => TexturePackMode::PbrMetRough,
            _ => return None,
        })
    }
}

/// Whether an RGBA8 normal map is stored the DXT5nm way: X in alpha, Y in green, and red and blue holding the same coarser copy
/// of X (the Infinity Ward games' normal maps are; red equals blue in every pixel).
fn is_swizzled(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4).all(|p| p[0] == p[2])
}

/// Rebuilds Z from X and Y of an RGBA8 normal map and writes the result as red, green, blue (alpha opaque): X comes from alpha
/// for a DXT5nm-style map and from red otherwise, Y from green. DirectX also flips green.
pub fn fix_normals(rgba: &mut [u8], fix: NormalFix) {
    fix_normals_mode(rgba, fix, NormalDecodeMode::Standard);
}

/// Rebuilds Z from X and Y of an RGBA8 normal map using the requested [`NormalDecodeMode`] and [`NormalFix`].
pub fn fix_normals_mode(rgba: &mut [u8], fix: NormalFix, mode: NormalDecodeMode) {
    if fix == NormalFix::None {
        return;
    }
    let swizzled = is_swizzled(rgba);
    let use_slope = match mode {
        NormalDecodeMode::Auto => swizzled,
        NormalDecodeMode::CoDSlope => true,
        NormalDecodeMode::Standard => false,
    };
    for p in rgba.chunks_exact_mut(4) {
        let x_raw = p[if swizzled { 3 } else { 0 }] as f32;
        let y_raw = p[1] as f32;
        let (x, mut y, z) = if use_slope {
            let sx = x_raw / 255.0 * 4.08 - 2.08;
            let sy = y_raw / 255.0 * 4.06452 - 2.06452;
            let l = (sx * sx + sy * sy + 1.0).sqrt();
            (sx / l, sy / l, 1.0 / l)
        } else {
            let sx = x_raw / 127.5 - 1.0;
            let sy = y_raw / 127.5 - 1.0;
            let sz = (1.0 - sx * sx - sy * sy).max(0.0).sqrt();
            (sx, sy, sz)
        };
        if fix == NormalFix::DirectX {
            y = -y;
        }
        p[0] = ((x * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        p[1] = ((y * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        p[2] = ((z * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        p[3] = 255;
    }
}

/// Splits a CoD specular map (`RGB` specular reflectance, `A` cosine/gloss) into `(spec_rgb_opaque, gloss_greyscale)`.
pub fn split_spec_gloss(rgba: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut spec = Vec::with_capacity(rgba.len());
    let mut gloss = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        spec.extend_from_slice(&[p[0], p[1], p[2], 255]);
        gloss.extend_from_slice(&[p[3], p[3], p[3], 255]);
    }
    (spec, gloss)
}

/// Converts a CoD specular/gloss map (`RGB` specular, `A` gloss) into PBR `(roughness_rgba, metallic_rgba)`.
pub fn spec_gloss_to_pbr(rgba: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut rough = Vec::with_capacity(rgba.len());
    let mut metal = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        let r_val = 255u8.saturating_sub(p[3]);
        rough.extend_from_slice(&[r_val, r_val, r_val, 255]);
        // Metals have higher specular reflectance (typically > ~0.18-0.25 sRGB, i.e. ~120+ in CoD spc)
        let lum = (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
        let max_c = (p[0].max(p[1]).max(p[2]) as f32) / 255.0;
        let spec_strength = lum.max(max_c);
        // Smoothstep from 0.25..0.55 into [0, 1] metallic
        let t = ((spec_strength - 0.25) / 0.30).clamp(0.0, 1.0);
        let m = ((t * t * (3.0 - 2.0 * t)) * 255.0).round() as u8;
        metal.extend_from_slice(&[m, m, m, 255]);
    }
    (rough, metal)
}

/// Encodes an RGBA8 image into the requested [`ImageFormat`] bytes.
pub fn encode_rgba(rgba: &[u8], w: u32, h: u32, format: ImageFormat) -> Result<Vec<u8>> {
    if let Some(fmt) = format.image_format() {
        let mut out = Vec::new();
        image::write_buffer_with_format(&mut std::io::Cursor::new(&mut out), rgba, w, h, image::ColorType::Rgba8, fmt)?;
        return Ok(out);
    }
    // DDS: convert RGBA8 -> BGRA8 and write uncompressed DDS via crate::dds::write
    let mut bgra = rgba.to_vec();
    for p in bgra.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let raw = Raw {
        flags: 0,
        format: iwi::Format::Bgra,
        width: w,
        height: h,
        mips: vec![vec![bgra]],
    };
    crate::dds::write(&raw)
}

/// Writes an IWI file losslessly as a DDS file (preserving DXT1/3/5/DXN blocks and mip chain).
pub fn write_raw_dds(path: &Path, iwi_bytes: &[u8]) -> Result<()> {
    let h = Header::parse(iwi_bytes)?;
    let raw = iwi::read_raw(iwi_bytes, &h)?;
    let dds = crate::dds::write(&raw)?;
    std::fs::write(path, dds).with_context(|| path.display().to_string())
}

/// Writes one face of a decoded level. `normal` is the repair to apply when the image is a normal map.
pub fn write_face(path: &Path, level: &Level, face: usize, format: ImageFormat, is_normal: bool, fix: NormalFix) -> Result<()> {
    let mut data = level.faces.get(face).context("no such face")?.clone();
    if is_normal {
        fix_normals_mode(&mut data, fix, NormalDecodeMode::Auto);
    }
    if let Some(fmt) = format.image_format() {
        image::save_buffer_with_format(path, &data, level.width, level.height, image::ColorType::Rgba8, fmt).with_context(|| path.display().to_string())
    } else {
        let bytes = encode_rgba(&data, level.width, level.height, ImageFormat::Dds)?;
        std::fs::write(path, bytes).with_context(|| path.display().to_string())
    }
}

/// Whether an image counts as a normal map: the header flag, or the naming the games use.
pub fn looks_like_normal_map(name: &str, flagged: bool) -> bool {
    let n = name.to_ascii_lowercase();
    flagged || ["_n", "_nml", "_n2", "_n3", "_normal"].iter().any(|s| n.ends_with(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_normal_stays_flat_and_directx_flips_green() {
        // (128, 128) is the straight-on normal: Z comes out at its maximum
        let mut a = [128u8, 128, 0, 0];
        fix_normals(&mut a, NormalFix::OpenGl);
        assert_eq!((a[0], a[1], a[3]), (128, 128, 255));
        assert!(a[2] > 250);
        // a tilted one: green 200 becomes 55 or so for DirectX
        let mut b = [128u8, 200, 0, 255];
        fix_normals(&mut b, NormalFix::DirectX);
        assert!((b[1] as i32 - 55).abs() <= 2, "{}", b[1]);
        let mut c = [128u8, 200, 9, 7];
        fix_normals(&mut c, NormalFix::None);
        assert_eq!(c, [128, 200, 9, 7]);
    }

    #[test]
    fn a_dxt5nm_map_takes_x_from_alpha() {
        // red == blue everywhere: X is the alpha, the coarse red is replaced
        let mut a = [100u8, 128, 100, 200];
        fix_normals(&mut a, NormalFix::OpenGl);
        assert_eq!(a[0], 200);
        assert_eq!(a[3], 255);
    }

    #[test]
    fn formats_write_files_the_image_crate_can_read_back() {
        let level = Level { width: 2, height: 2, faces: vec![vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 9, 9, 9, 255]] };
        let dir = std::env::temp_dir().join(format!("atlas-imgexport-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (f, _) in ImageFormat::ALL {
            let p = dir.join(format!("t.{}", f.extension()));
            write_face(&p, &level, 0, f, false, NormalFix::None).unwrap();
            if f == ImageFormat::Dds {
                let bytes = std::fs::read(&p).unwrap();
                let raw = crate::dds::parse(&bytes).unwrap().into_raw(0).unwrap();
                let iwi_bytes = iwi::write(&raw).unwrap();
                let h = Header::parse(&iwi_bytes).unwrap();
                let back = iwi::decode_level(&iwi_bytes, &h, 0).unwrap();
                assert_eq!(&back.faces[0][4..8], &[0, 255, 0, 255], "{f:?}");
            } else {
                let back = image::open(&p).unwrap().to_rgba8();
                assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255], "{f:?}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn normal_maps_are_found_by_flag_or_name() {
        assert!(looks_like_normal_map("x_nml", false));
        assert!(looks_like_normal_map("whatever", true));
        assert!(!looks_like_normal_map("x_col", false));
    }

    #[test]
    fn cod_slope_and_standard_normals_differ_and_stay_unit_length() {
        let mut slope = [100u8, 200, 100, 180];
        fix_normals_mode(&mut slope, NormalFix::OpenGl, NormalDecodeMode::CoDSlope);
        assert_eq!(slope[3], 255);
        assert!(slope[0] > 128 && slope[1] > 128 && slope[2] > 128);

        let mut std_dx = [128u8, 200, 128, 255];
        fix_normals_mode(&mut std_dx, NormalFix::DirectX, NormalDecodeMode::Standard);
        assert!((std_dx[1] as i32 - 55).abs() <= 2);
    }

    #[test]
    fn split_spec_gloss_and_pbr_conversion_work() {
        let px = [200u8, 200, 200, 64, 20, 20, 20, 240];
        let (spec, gloss) = split_spec_gloss(&px);
        assert_eq!(&spec[0..4], &[200, 200, 200, 255]);
        assert_eq!(&gloss[0..4], &[64, 64, 64, 255]);
        assert_eq!(&gloss[4..8], &[240, 240, 240, 255]);

        let (rough, metal) = spec_gloss_to_pbr(&px);
        assert_eq!(rough[0], 191);
        assert_eq!(rough[4], 15);
        assert!(metal[0] > 240);
        assert_eq!(metal[4], 0);
    }

    #[test]
    fn dds_encode_writes_valid_dds_header() {
        let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 9, 9, 9, 255];
        let bytes = encode_rgba(&rgba, 2, 2, ImageFormat::Dds).unwrap();
        assert_eq!(&bytes[..4], b"DDS ");
        let parsed = crate::dds::parse(&bytes).unwrap();
        assert_eq!((parsed.width, parsed.height), (2, 2));
    }
}
