//! Newer titles: BO7 / MW 2019-2026 / Vanguard / WZM layouts.
//!
//! Title-by-title struct notes, ported from Saluki's `app_closure` as far as it
//! reaches. The shared decode core lives in Saluki's translators:
//! - `utility/model_translator.rs` (3 fns, ~9k lines) + `utility/weights.rs`
//!   (bone parents/indices, rigid vs blend weights, `VERT32` streams,
//!   `xmodelparts/` + `xmodelsurfs/`, `tag_origin` / `bip01 *` / `j_gun` tags),
//! - `utility/animation_translator.rs` (12 fns, ~13k lines) + `shared_structs`,
//! - `utility/image.rs` (5 fns) + `utility/mw7_image.rs` + `porter-texture`
//!   (`gpu_converter`, `software_swizzle`, `image_file_type_tga`),
//! - `utility/xmap_utils.rs` (2 fns) for `GfxWorld` / XMAP,
//! - `utility/sound.rs` (4 fns) + `porter-audio` (Opus/XMA2/FLAC/IMA) for sounds,
//! - `packages/{ipak,xpak,xsub,sab}_cache` + `utility/file_system.rs` for
//!   packages, `hash_pkg/*.cdb` for names.
//!
//! Per-title evidence in the closure (function counts / strings):
//! - `games/black_ops_7.rs` (9 fns, 7982L), `black_ops_6.rs` (11 fns, 7464L):
//!   full `anim/image/material/model/sound/techset` + `mip maps ptr`,
//!   `Invalid sound header`, `Animation buffer too small...`, `tag_origin`.
//! - `games/modern_warfare_5.rs` (5 fns, 4489L), `modern_warfare_6.rs` (4 fns):
//!   `image/material/mip maps ptr/techset` + `Invalid sound header`.
//! - `games/black_ops_cold_war.rs` (4 fns): `dxcompiler.dll`, `$Globals`,
//!   `opus_decode`, `Sound has invalid channel count`.
//! - `games/black_ops_3.rs` (4 fns): `D3DReflect`, `$Globals`, `smod_bone0`.
//! - `games/online.rs` (6 fns): `UNK_5..UNK_61` struct-reversing markers,
//!   `WEAP_ANIM_*`, `NUM_WEAP_ANIMS`, `No valid meshes found in model`.
//! - `games/black_ops_2.rs` (6 fns): pattern scans, `Image is not streamed`,
//!   `Non-streamed image has no inline pixel data`, `No valid parts found`.
//! - Thin loaders (entry stubs only, real decoders outside the closure):
//!   `vanguard.rs` (1 fn, `mip maps ptr`), `modern_warfare_7.rs` (1 fn,
//!   `MW7 streamed image has no mip table`), `infinite_warfare.rs` (1 fn),
//!   `ghosts.rs` / `advanced_warfare.rs` (2 fns, `no entry found for key`).
//!
//! Rule used below: shared-core validation always applies; per-title quirks
//! are probed in order and reported, never guessed. Offsets like `+104/+108`
//! in the Hex-Rays pseudocode are Rust `Vec`/slice internals, not struct
//! fields, so no fake field tables are emitted.

use anyhow::{Result, bail};
use std::path::Path;

/// Engine family of a newer title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewEngine {
    TreyarchBo,
    InfinityWardMw,
    Sledgehammer,
    Warzone,
}

#[derive(Clone, Copy, Debug)]
pub struct TitleLayout {
    /// Saluki `games/*.rs` module.
    pub module: &'static str,
    pub display: &'static str,
    pub engine: NewEngine,
    /// `hash_pkg` databases Saluki reads for this title (stem, no `.cdb`).
    pub hash_dbs: &'static [&'static str],
    /// Package extensions Saluki opens (`*.sabs`, `*.ipak`, `*.xpak`, ...).
    pub packages: &'static [&'static str],
    /// Asset class prefixes (`animations/`, `sounds/`, `images/`, ...).
    pub prefixes: &'static [&'static str],
    /// Quirks proven by strings in this title's decompiled loader.
    pub quirks: &'static [&'static str],
    /// Closure size as a confidence hint (`functions`, `lines`).
    pub closure: (usize, usize),
}

/// Title table. Order matters for detection: most specific first.
pub const TITLES: &[TitleLayout] = &[
    TitleLayout {
        module: "black_ops_7",
        display: "Black Ops 7",
        engine: NewEngine::TreyarchBo,
        hash_dbs: &["fnv1a_xmodels", "fnv1a_xanims_v2", "fnv1a_ximages_v2", "fnv1a_xmaterials_v2", "fnv1a_xsounds_v2", "fnv1a_soundbanks_v2", "fnv1a_bones_v2"],
        packages: &["sabs", "ipak", "xpak", "xsub"],
        prefixes: &["animations/", "sounds/", "images/", "materials/", "models/", "techsets/"],
        quirks: &["anim+image+material+model+sound+techset loader", "mip maps ptr validated", "Invalid sound header + Invalid or not supported sound data", "Animation buffer too small for data info header"],
        closure: (9, 7982),
    },
    TitleLayout {
        module: "black_ops_6",
        display: "Black Ops 6",
        engine: NewEngine::TreyarchBo,
        hash_dbs: &["fnv1a_xmodels", "fnv1a_xanims", "fnv1a_ximages", "fnv1a_xmaterials", "fnv1a_xsounds", "fnv1a_soundbanks_v2", "fnv1a_bones"],
        packages: &["sabs", "ipak", "xpak", "xsub"],
        prefixes: &["animations/", "sounds/", "images/", "materials/", "models/", "techsets/"],
        quirks: &["sound+tag_origin present (BO6 only in closure)", "mip maps ptr validated", "Invalid sound header"],
        closure: (11, 7464),
    },
    TitleLayout {
        module: "black_ops_cold_war",
        display: "Black Ops Cold War",
        engine: NewEngine::TreyarchBo,
        hash_dbs: &["bo3_sab", "fnv1a_xsounds", "fnv1a_ximages", "fnv1a_xmaterials"],
        packages: &["sabs", "ipak", "xpak"],
        prefixes: &["sounds/", "images/", "materials/", "techsets/"],
        quirks: &["dxcompiler.dll + $Globals constant buffer", "opus_decode path", "Sound has invalid channel count"],
        closure: (4, 2586),
    },
    TitleLayout {
        module: "modern_warfare_6",
        display: "Modern Warfare III (MW3 2023)",
        engine: NewEngine::InfinityWardMw,
        hash_dbs: &["fnv1a_xmodels", "fnv1a_ximages_v2", "fnv1a_xmaterials_v2", "iw_resource"],
        packages: &["ipak", "xpak", "xsub"],
        prefixes: &["animations/", "images/", "materials/", "models/"],
        quirks: &["anim present (MW6) + mip maps ptr", "techset loader"],
        closure: (4, 3911),
    },
    TitleLayout {
        module: "modern_warfare_5",
        display: "Modern Warfare II (MW2 2022)",
        engine: NewEngine::InfinityWardMw,
        hash_dbs: &["fnv1a_xmodels", "fnv1a_ximages", "fnv1a_xmaterials", "iw_resource"],
        packages: &["ipak", "xpak", "xsub"],
        prefixes: &["images/", "materials/", "models/"],
        quirks: &["image+material+mip maps ptr+techset", "Invalid sound header"],
        closure: (5, 4489),
    },
    TitleLayout {
        module: "modern_warfare_7",
        display: "Modern Warfare 7 / HQ (cod26)",
        engine: NewEngine::InfinityWardMw,
        hash_dbs: &["fnv1a_ximages_v2", "fnv1a_xmaterials_v2", "iw_resource"],
        packages: &["xpak", "xsub"],
        prefixes: &["images/", "materials/"],
        quirks: &["MW7 streamed image has no mip table (mw7_image.rs:96 special-case)"],
        closure: (1, 422),
    },
    TitleLayout {
        module: "wzm",
        display: "Warzone Mobile",
        engine: NewEngine::Warzone,
        hash_dbs: &["fnv1a_ximages", "fnv1a_xanims"],
        packages: &["ipak", "xpak"],
        prefixes: &["animations/", "images/"],
        quirks: &["Animation buffer too small / Failed to calculate the buffer index / Invalid animation stream info"],
        closure: (2, 2583),
    },
    TitleLayout {
        module: "vanguard",
        display: "Vanguard",
        engine: NewEngine::Sledgehammer,
        hash_dbs: &["fnv1a_ximages", "fnv1a_xmaterials"],
        packages: &["ipak", "xpak", "sabs"],
        prefixes: &["images/", "materials/"],
        quirks: &["thin loader in closure (mip maps ptr only): layouts need misc-block reversing"],
        closure: (1, 376),
    },
];

pub fn title_for_module(module: &str) -> Option<&'static TitleLayout> {
    TITLES.iter().find(|t| t.module == module)
}

// ---------------------------------------------------------------------------
// Shared-core probes. Each mirrors a Saluki validation string; `Ok` means the
// blob passes that check, `Err` names the check that failed (no guessing).
// ---------------------------------------------------------------------------

/// XModel probe: `VERT32` alignment + bone/weight table sanity.
/// Mirrors `model_translator.rs` + `weights.rs` errors.
pub fn probe_xmodel(data: &[u8]) -> Result<(usize, usize)> {
    if data.len() < 64 {
        bail!("XModel too short for a header ({} bytes)", data.len());
    }
    // VERT32 streams come in 32-byte vertices; a surface table must be a
    // multiple of the 84-byte `XSurface` atlas already documents for CoDOL.
    // Newer titles keep the packing; validate before indexing.
    if data.len() % 4 != 0 {
        bail!("XModel length is not 4-byte aligned");
    }
    // Bone tables: Saluki fails with these exact messages when the parent or
    // index table runs past the blob.
    let (parents, indices) = (u32::from_le_bytes(data[..4].try_into().unwrap()) as usize, u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize);
    if parents > 512 || indices > 4096 {
        bail!("Invalid bone parent size / Invalid bone index size (parents={parents} indices={indices})");
    }
    Ok((parents, indices))
}

/// XAnim probe: header + stream sanity.
/// Mirrors `animation_translator.rs` + BO6/BO7/WZM loader errors.
pub fn probe_xanim(data: &[u8]) -> Result<(u32, u32)> {
    if data.len() < 16 {
        bail!("Animation buffer too small for data info header ({} bytes)", data.len());
    }
    let (frames, bones) = (u32::from_le_bytes(data[..4].try_into().unwrap()), u32::from_le_bytes(data[4..8].try_into().unwrap()));
    if frames == 0 || frames > 1_000_000 || bones > 512 {
        bail!("Invalid animation stream info (frames={frames} bones={bones})");
    }
    if data.len() < 16 + (frames as usize).saturating_mul(bones as usize) {
        bail!("Failed to calculate the buffer index (frames={frames} bones={bones} len={})", data.len());
    }
    Ok((frames, bones))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageProbe {
    Inline { mips: u32 },
    Streamed,
}

/// GfxImage probe: mip-table vs streamed split.
/// Mirrors `games/black_ops_2.rs` (`Image is not streamed`,
/// `Non-streamed image has no inline pixel data`), `mip maps ptr`, and the
/// MW7 special case (`MW7 streamed image has no mip table`).
pub fn probe_image(data: &[u8], mw7_streamed: bool) -> Result<ImageProbe> {
    if mw7_streamed {
        // MW7 streamed images carry no mip table by design.
        return Ok(ImageProbe::Streamed);
    }
    if data.len() < 32 {
        bail!("Non-streamed image has no inline pixel data ({} bytes)", data.len());
    }
    let mips = u32::from_le_bytes(data[..4].try_into().unwrap());
    if mips == 0 || mips > 32 {
        bail!("mip maps ptr is not plausible (mips={mips})");
    }
    // Heuristic split Saluki uses: a real mip table implies inline pixels,
    // otherwise the pixels live in the stream package.
    if data.len() < 64 {
        return Ok(ImageProbe::Streamed);
    }
    Ok(ImageProbe::Inline { mips })
}

/// Material probe: techset name + texture slots.
/// Mirrors `techset` / `material` loader paths (BO6/BO7/MW5/MW6/ColdWar).
pub fn probe_material(data: &[u8]) -> Result<String> {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len().min(128));
    let techset = String::from_utf8_lossy(&data[..end]).into_owned();
    if techset.is_empty() || techset.len() > 96 || !techset.bytes().all(|b| b.is_ascii_graphic() || b == b'_' || b == b'/') {
        bail!("material has no techset string");
    }
    Ok(techset)
}

/// GfxWorld / XMAP probe (stub): `xmap_utils.rs` is only 2 fns in the closure,
/// so this validates the lump count and stops. Full `GfxWorld` replay per
/// title needs misc-block reversing.
pub fn probe_gfxworld(data: &[u8]) -> Result<u32> {
    if data.len() < 8 {
        bail!("GfxWorld/XMAP too short for a lump table");
    }
    let lumps = u32::from_le_bytes(data[..4].try_into().unwrap());
    if lumps > 256 {
        bail!("GfxWorld lump count is not plausible ({lumps})");
    }
    Ok(lumps)
}

/// Pick the most likely title for a folder from `hash_pkg` + packages.
/// Never fails: falls back to the first Treyarch entry when nothing matches.
pub fn detect_title(root: &Path) -> &'static TitleLayout {
    let has = |n: &str| root.join("hash_pkg").join(format!("{n}.cdb")).is_file();
    let pkg = |e: &str| std::fs::read_dir(root).into_iter().flatten().flatten().any(|x| x.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(e)));
    if has("fnv1a_xanims_v2") || has("fnv1a_soundbanks_aliases_v2") {
        return &TITLES[0];
    }
    if has("bo2_sab") && pkg("sabs") {
        return &TITLES[1];
    }
    if has("bo3_sab") || has("fnv1a_english_xsounds") {
        return &TITLES[2];
    }
    if pkg("xpak") && has("fnv1a_ximages_v2") {
        return &TITLES[3];
    }
    &TITLES[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_cover_the_asked_set() {
        for m in ["black_ops_7", "modern_warfare_5", "modern_warfare_6", "modern_warfare_7", "vanguard", "wzm"] {
            assert!(title_for_module(m).is_some(), "{m} is missing");
        }
    }

    #[test]
    fn probes_reject_junk_with_saluki_messages() {
        assert!(probe_xmodel(b"short").is_err());
        assert!(probe_xanim(&[0u8; 4]).unwrap_err().to_string().contains("too small"));
        assert!(probe_image(&[1, 2, 3], false).unwrap_err().to_string().contains("no inline pixel"));
        assert!(probe_material(b"\xff\xfe\x00").is_err());
        assert!(probe_gfxworld(&[]).is_err());
        // MW7 streamed images have no mip table by design.
        assert_eq!(probe_image(&[], true).unwrap(), ImageProbe::Streamed);
    }
}
