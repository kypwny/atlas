//! Call of Duty: Infinite Warfare (`iw7`, v1619) asset extraction:
//! DXGI + `imagefile*.pak` textures, materials, data tables, sounds (`.sabl`/`.sabs`),
//! models, animations, weapons, and FX.

use super::iw_assets::{
    ExtractedAnim, ExtractedLod, ExtractedModel, SoundAliasDef, WeaponBundle, WeaponSlotAnim,
    ZoneAssets,
};
use super::iw6_assets::{
    MAPTYPE_2D, MAPTYPE_CUBE, dxgi_format_info, dxgi_to_iwi_header, dxgi_top_mip_to_iwi,
};
use super::iw7::{self, XStreamFile};
use super::iw7_walk::{
    self, ASSET_ANIM_PACKAGE, ASSET_FX, ASSET_IMAGE, ASSET_LOCALIZE_ENTRY, ASSET_LUA_FILE,
    ASSET_MATERIAL, ASSET_RAWFILE, ASSET_SCRIPTFILE, ASSET_SFX_PACKAGE, ASSET_SOUND_BANK,
    ASSET_SOUND_BANK_TRANSIENT, ASSET_STRINGTABLE, ASSET_TECHNIQUE_SET, ASSET_VFX,
    ASSET_VFX_PACKAGE, ASSET_WEAPON, ASSET_XANIMPARTS, ASSET_XMODEL, ASSET_XMODEL_SURFS, Addr,
    View,
};
use crate::anim::{RawAnim, RawDelta};
use crate::data::SchemaWeapon;
use crate::export::{ExportBone, ExportMaterial, Part};
use crate::iwi;
use crate::model::{Rigid, Vertex, unpack_unit};
use crate::modelindex::{
    MaterialState, SEMANTIC_COLOR, SEMANTIC_DETAIL, SEMANTIC_NORMAL, SEMANTIC_SPECULAR,
};
use crate::pak::PakStore;
use crate::source::{Listing, Provider};
use crate::zone::replay::DataRec;
use crate::zone::t6_models::half_to_f32;
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// =================================================================================================================
// Images (DXGI inline + `imagefile*.pak` IWC/LZ4 streamed)
// =================================================================================================================

enum Iw7ImagePayload {
    Inline(Vec<u8>),
    Streamed {
        stream: XStreamFile,
        zone_stem: String,
    },
}

struct Iw7ImageEntry {
    name: String,
    width: u32,
    height: u32,
    is_cube: bool,
    level_count: u8,
    dxgi_fmt: u32,
    iwi_size: u64,
    payload: Iw7ImagePayload,
}

struct Iw7ImageIndex {
    root: PathBuf,
    pak: PakStore,
    entries: Vec<Iw7ImageEntry>,
    by_name: HashMap<String, usize>,
}

/// Lazy image provider for Call of Duty: Infinite Warfare (`iw7`, v1619) zones + `imagefile*.pak` archives.
///
/// Walking zones captures `GfxImage` metadata (and inline bytes for non-streamed textures); `.pak`
/// IWC/LZ4 decompression and BC4/BC6H/BC7 decoding happen lazily on `Provider::read`.
pub struct Iw7ImageProvider {
    label: String,
    root: PathBuf,
    zones: Vec<PathBuf>,
    cache: OnceLock<Iw7ImageIndex>,
}

impl Iw7ImageProvider {
    pub fn new(label: impl Into<String>, root: PathBuf, zones: Vec<PathBuf>) -> Self {
        Self { label: label.into(), root, zones, cache: OnceLock::new() }
    }

    fn index(&self) -> &Iw7ImageIndex {
        self.cache.get_or_init(|| {
            let pak = PakStore::discover_prefix(&self.root, "imagefile");
            let mut entries = Vec::new();
            let mut seen = HashSet::new();
            for zpath in &self.zones {
                let Ok(z) = iw7::open(zpath) else { continue };
                let zone_stem = zpath
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                collect_images_from_zone(&z, &zone_stem, &self.root, &pak, &mut seen, &mut entries);
            }
            let by_name = entries.iter().enumerate().map(|(i, e)| (e.name.clone(), i)).collect();
            Iw7ImageIndex { root: self.root.clone(), pak, entries, by_name }
        })
    }

    /// Decodes a named image directly to a GPU-ready [`crate::modeltex::TexImage`] (for per-map rendering).
    pub fn tex_image(&self, name: &str) -> Result<crate::modeltex::TexImage> {
        let key = name.strip_prefix(',').unwrap_or(name).to_ascii_lowercase();
        let idx = *self
            .index()
            .by_name
            .get(&key)
            .with_context(|| format!("IW7 image {name:?} not in zone"))?;
        let data = self.read(&idx.to_string())?;
        let header = iwi::Header::parse(&data)?;
        let l = iwi::decode_level(&data, &header, 0)?;
        Ok(crate::modeltex::TexImage {
            mips: vec![crate::modeltex::MipLevel {
                width: l.width,
                height: l.height,
                rgba: l.faces.into_iter().next().context("empty image")?,
            }],
            clamp_u: header.flags & 0x10 != 0,
            clamp_v: header.flags & 0x20 != 0,
        })
    }
}

fn find_zone_pak(root: &Path, zone_stem: &str) -> Option<PathBuf> {
    if zone_stem.is_empty() {
        return None;
    }
    let name = format!("{zone_stem}.pak");
    for dir in [root.to_path_buf(), root.join("english"), root.join("zone")] {
        let p = dir.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn read_iw7_image_stream(root: &Path, pak: &PakStore, zone_stem: &str, rec: XStreamFile) -> Result<Vec<u8>> {
    let len = rec.offset_end.saturating_sub(rec.offset) as usize;
    let raw = if pak.files.contains_key(&(rec.file_index as u32)) {
        pak.read_slice(rec.file_index as u32, rec.offset, len, None)?
    } else if let Some(zp) = find_zone_pak(root, zone_stem) {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&zp).with_context(|| zp.display().to_string())?;
        f.seek(SeekFrom::Start(rec.offset))?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf)?;
        buf
    } else {
        anyhow::bail!("missing IW7 imagefile{}.pak (and {zone_stem}.pak)", rec.file_index);
    };
    if raw.len() >= 4 && &raw[0..4] == b"\x02IWC" {
        iw7::inflate_iwc_stream(&raw, false)
    } else if raw.len() >= 8 && raw.starts_with(b"IWffs100") {
        iw7::inflate_assetfile_slice(&raw)
    } else {
        Ok(raw)
    }
}

fn collect_images_from_zone(
    zone: &iw7::Zone,
    zone_stem: &str,
    root: &Path,
    pak: &PakStore,
    seen: &mut HashSet<String>,
    out: &mut Vec<Iw7ImageEntry>,
) {
    let has_zone_pak = find_zone_pak(root, zone_stem).is_some();
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| {
        if ty != ASSET_IMAGE {
            return;
        }
        let Some(name_ptr) = v.ptr(hdr.add(0x68)) else { return };
        let Some(raw_name) = v.cstr(name_ptr) else { return };
        if raw_name.is_empty() || raw_name.starts_with(',') {
            return;
        }
        let name = raw_name.to_ascii_lowercase();
        let dxgi_fmt = v.u32(hdr.add(0x18)).unwrap_or(0);
        if dxgi_format_info(dxgi_fmt).is_none() {
            return;
        }
        let map_type = v.u8(hdr.add(0x20)).unwrap_or(MAPTYPE_2D);
        if map_type != MAPTYPE_2D && map_type != MAPTYPE_CUBE {
            return;
        }
        let is_cube = map_type == MAPTYPE_CUBE;
        let base_w = v.u16(hdr.add(0x30)).unwrap_or(0) as u32;
        let base_h = v.u16(hdr.add(0x32)).unwrap_or(0) as u32;
        let level_count = v.u8(hdr.add(0x38)).unwrap_or(1).max(1);
        let streamed = v.u8(hdr.add(0x39)).unwrap_or(0) != 0;

        if streamed {
            let Some(recs) = v.image_streams(id) else { return };
            // Pick the highest-resolution populated stream slice whose pak exists.
            let mut best: Option<(u64, u32, u32, XStreamFile)> = None;
            for k in 0..4usize {
                let rec = recs[k];
                if rec.offset_end <= rec.offset {
                    continue;
                }
                let available = pak.files.contains_key(&(rec.file_index as u32)) || has_zone_pak;
                if !available {
                    continue;
                }
                let sw = v.u16(hdr.add(0x48 + k * 8)).unwrap_or(0) as u32;
                let sh = v.u16(hdr.add(0x48 + k * 8 + 2)).unwrap_or(0) as u32;
                let w = if sw > 0 { sw } else { base_w };
                let h = if sh > 0 { sh } else { base_h };
                if w == 0 || h == 0 {
                    continue;
                }
                let area = (w as u64) * (h as u64);
                if best.as_ref().is_none_or(|b| area >= b.0) {
                    best = Some((area, w, h, rec));
                }
            }
            let Some((_, w, h, rec)) = best else { return };
            let Ok((_, iwi_size)) = dxgi_to_iwi_header(w, h, is_cube, dxgi_fmt) else { return };
            if seen.insert(name.clone()) {
                out.push(Iw7ImageEntry {
                    name,
                    width: w,
                    height: h,
                    is_cube,
                    level_count: 1,
                    dxgi_fmt,
                    iwi_size: iwi_size as u64,
                    payload: Iw7ImagePayload::Streamed {
                        stream: rec,
                        zone_stem: zone_stem.to_string(),
                    },
                });
            }
        } else {
            if base_w == 0 || base_h == 0 {
                return;
            }
            let Some(px) = v.inline_image_pixels(id) else { return };
            let Ok((_, iwi_size)) = dxgi_to_iwi_header(base_w, base_h, is_cube, dxgi_fmt) else { return };
            if seen.insert(name.clone()) {
                out.push(Iw7ImageEntry {
                    name,
                    width: base_w,
                    height: base_h,
                    is_cube,
                    level_count,
                    dxgi_fmt,
                    iwi_size: iwi_size as u64,
                    payload: Iw7ImagePayload::Inline(px.to_vec()),
                });
            }
        }
    };
    let _ = iw7_walk::walk_with(zone, Some(&mut hook));
}

impl Provider for Iw7ImageProvider {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        Ok(self
            .index()
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| Listing { name: e.name.clone(), key: i.to_string(), size: e.iwi_size })
            .collect())
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let idx: usize = key.parse()?;
        let e = self.index().entries.get(idx).context("no such IW7 image")?;
        let (mut head, _) = dxgi_to_iwi_header(e.width, e.height, e.is_cube, e.dxgi_fmt)?;
        head.truncate(n);
        Ok(head)
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let idx: usize = key.parse()?;
        let index = self.index();
        let e = index.entries.get(idx).context("no such IW7 image")?;
        match &e.payload {
            Iw7ImagePayload::Inline(raw) => {
                dxgi_top_mip_to_iwi(e.width, e.height, e.is_cube, e.level_count as usize, e.dxgi_fmt, raw)
            }
            Iw7ImagePayload::Streamed { stream, zone_stem } => {
                let raw = read_iw7_image_stream(&index.root, &index.pak, zone_stem, *stream)?;
                dxgi_top_mip_to_iwi(e.width, e.height, e.is_cube, 1, e.dxgi_fmt, &raw)
            }
        }
    }
}

// =================================================================================================================
// Materials
// =================================================================================================================

pub(crate) fn read_iw7_material(
    v: &View<'_>,
    hdr: Addr,
    images: &HashMap<u32, String>,
    techsets: &HashMap<u32, String>,
) -> Option<(ExportMaterial, Vec<crate::modelindex::Texture>)> {
    let name_ptr = v.ptr(hdr)?;
    let name = v.cstr(name_ptr)?.trim_start_matches(',').to_string();
    if name.is_empty() {
        return None;
    }
    let mut mat = ExportMaterial { name, ..Default::default() };

    if let Some(ts_id) = v.asset_id_at_slot(hdr.add(0x38)) {
        if let Some(ts) = techsets.get(&ts_id) {
            mat.techset = Some(ts.trim_start_matches(',').to_string());
        }
    }

    // Render state from GfxStateBits table (+0xe8 count, +0xf0 table, stride 44 bytes, stateBitsEntry[152] at +0x50)
    let sb_count = v.u8(hdr.add(0xe8)).unwrap_or(0) as usize;
    let sb_table = v.ptr(hdr.add(0xf0)).unwrap_or(Addr::NULL);
    if sb_count > 0 && !sb_table.is_null() {
        let sort_key = v.u8(hdr.add(0x0a)).unwrap_or(0);
        let picked = [9usize, 4, 5, 6, 2, 3]
            .into_iter()
            .chain(0..152)
            .find_map(|slot| {
                let idx = v.u8(hdr.add(0x50 + slot))? as usize;
                (idx != 255 && idx < sb_count).then_some((slot, idx))
            });
        if let Some((slot, idx)) = picked {
            let at = sb_table.add(idx * 44);
            if let (Some(b0), Some(b1)) = (v.u32(at), v.u32(at.add(4))) {
                mat.state = Some(MaterialState {
                    sort_key,
                    src: (b0 & 15) as u8,
                    dst: ((b0 >> 4) & 15) as u8,
                    op: ((b0 >> 8) & 7) as u8,
                    alpha_test: match (b0 >> 11) & 7 {
                        2 => 1,
                        4 => 2,
                        6 => 3,
                        _ => 0,
                    },
                    cull: ((b0 >> 14) & 3) as u8,
                    depth_write: (b1 & 1) != 0,
                    polygon_offset: (b1 & 0x10) != 0,
                    technique: slot as u8,
                });
            }
        }
    }

    // Constants (+0x31 count, +0x48 table, stride 32: u32 hash, char[12] name, f32[4] literal)
    let c_count = v.u8(hdr.add(0x31)).unwrap_or(0) as usize;
    let c_table = v.ptr(hdr.add(0x48)).unwrap_or(Addr::NULL);
    if c_count > 0 && c_count <= 64 && !c_table.is_null() {
        for i in 0..c_count {
            let at = c_table.add(i * 32);
            if let Some(raw) = v.bytes(at.add(4), 12) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let cname = String::from_utf8_lossy(&raw[..end]).into_owned();
                if let (Some(f0), Some(f1), Some(f2), Some(f3)) = (
                    v.f32(at.add(16)),
                    v.f32(at.add(20)),
                    v.f32(at.add(24)),
                    v.f32(at.add(28)),
                ) {
                    mat.constants.push((cname, [f0, f1, f2, f3]));
                }
            }
        }
    }

    // Textures (+0x30 count, +0x40 table, stride 16: +0x00 hash, +0x06 sampler, +0x07 semantic, +0x08 GfxImage*)
    let mut textures = Vec::new();
    let tex_count = v.u8(hdr.add(0x30)).unwrap_or(0) as usize;
    let tex_table = v.ptr(hdr.add(0x40)).unwrap_or(Addr::NULL);
    if tex_count > 0 && !tex_table.is_null() {
        for i in 0..tex_count {
            let row = tex_table.add(i * 16);
            let hash = v.u32(row).unwrap_or(0);
            let sampler = v.u8(row.add(6)).unwrap_or(0);
            let sem = v.u8(row.add(7)).unwrap_or(0);
            let img = v
                .asset_id_at_slot(row.add(8))
                .and_then(|id| images.get(&id))
                .map(|s| s.trim_start_matches(',').to_string())
                .filter(|s| !s.is_empty());
            textures.push(crate::modelindex::Texture {
                semantic: sem,
                sampler,
                hash,
                image: img.clone(),
            });
            let Some(img) = img else { continue };
            match sem {
                // TS_COLOR_MAP (2) and TS_COLOR_SPECULAR_MAP (14)
                SEMANTIC_COLOR | 14 => {
                    if mat.textures.color.is_none() {
                        mat.textures.color = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                SEMANTIC_DETAIL => {
                    if mat.textures.detail.is_none() {
                        mat.textures.detail = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                // TS_NORMAL_MAP (5) and TS_NORMAL_OCCLUSSION_GLOSS_MAP (15)
                SEMANTIC_NORMAL | 15 => {
                    if mat.textures.normal.is_none() {
                        mat.textures.normal = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                // TS_SPECULAR_MAP (8) and TS_SPECULAR_OCCLUSION_MAP (9)
                SEMANTIC_SPECULAR | 9 => {
                    if mat.textures.spec.is_none() {
                        mat.textures.spec = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                _ => mat.textures.extra.push((sem, img)),
            }
        }
    }

    Some((mat, textures))
}

/// Reads every `Material` of an IW7 (Infinite Warfare) fastfile for the Materials tab.
pub fn read_iw7_materials(path: &Path) -> Result<Vec<crate::modelindex::Material>> {
    let zone = iw7::open(path)?;
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut out = Vec::new();
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x68)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, textures)) = read_iw7_material(v, hdr, &images, &techsets) {
                out.push(crate::modelindex::Material {
                    name: m.name,
                    textures,
                    techset: m.techset,
                    render: m.state,
                    constants: m.constants,
                });
            }
        }
        _ => {}
    };
    let _ = iw7_walk::walk_with(&zone, Some(&mut hook));
    Ok(out)
}

// =================================================================================================================
// Sounds (SndBank -> .sabl / .sabs 2UX# v4 FLAC/PCM)
// =================================================================================================================

fn find_game_root_for_zone(path: &Path) -> PathBuf {
    let mut cur = path.parent().unwrap_or(path);
    for _ in 0..3 {
        let name = cur.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.eq_ignore_ascii_case("zone") || name.eq_ignore_ascii_case("english") || name.eq_ignore_ascii_case("all") {
            if let Some(p) = cur.parent() {
                cur = p;
                continue;
            }
        }
        break;
    }
    cur.to_path_buf()
}

fn find_sab_file(root: &Path, zone_dir: &Path, bank_name: &str, ext: &str) -> Option<PathBuf> {
    let mut stems = Vec::new();
    let trimmed = bank_name.trim_start_matches(',');
    if !trimmed.is_empty() {
        stems.push(trimmed.to_string());
        if let Some((base, _)) = trimmed.split_once('.') {
            if !base.is_empty() {
                stems.push(base.to_string());
            }
        }
    }
    for stem in stems {
        let fname = format!("{stem}.{ext}");
        for dir in [zone_dir, root, &root.join("english"), &root.join("zone")] {
            let p = dir.join(&fname);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Reads every loaded sound from the `.sabl` (and referenced `.sabs`) banks associated with an
/// Infinite Warfare (`iw7`, v1619) fastfile's `SndBank` assets.
pub fn read_iw7_sounds(path: &Path) -> Result<Vec<crate::sound::Sound>> {
    let zone = iw7::open(path)?;
    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone_dir = path.parent().unwrap_or(path);
    let root = find_game_root_for_zone(path);

    // Collect (bank_name, bank_zone, vec of (alias_name, asset_id, asset_file_name)) from SndBank / SndBankTransient.
    let mut banks: Vec<(String, String, Vec<(String, u32, String)>)> = Vec::new();
    let mut seen_banks: HashSet<String> = HashSet::new();
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, _id: u32| {
        if ty != ASSET_SOUND_BANK && ty != ASSET_SOUND_BANK_TRANSIENT {
            return;
        }
        let bank_name = v
            .ptr(hdr)
            .and_then(|p| v.cstr(p))
            .map(|s| s.trim_start_matches(',').to_string())
            .unwrap_or_default();
        let bank_zone = v
            .ptr(hdr.add(0x08))
            .and_then(|p| v.cstr(p))
            .map(|s| s.trim_start_matches(',').to_string())
            .unwrap_or_default();
        if bank_name.is_empty() && bank_zone.is_empty() {
            return;
        }
        let key = format!("{bank_name}|{bank_zone}").to_ascii_lowercase();
        if !seen_banks.insert(key) {
            return;
        }
        let alias_count = v.u32(hdr.add(0x20)).unwrap_or(0) as usize;
        let alias_arr = v.ptr(hdr.add(0x28)).unwrap_or(Addr::NULL);
        let mut aliases = Vec::new();
        if !alias_arr.is_null() && alias_count > 0 && alias_count <= 200_000 {
            for i in 0..alias_count {
                let list = alias_arr.add(i * 0x20);
                let list_name = v.ptr(list).and_then(|p| v.cstr(p)).unwrap_or_default();
                let head = v.ptr(list.add(0x10)).unwrap_or(Addr::NULL);
                let cnt = v.i32(list.add(0x18)).unwrap_or(0).clamp(0, 64) as usize;
                if head.is_null() || cnt == 0 {
                    continue;
                }
                for j in 0..cnt {
                    let a = head.add(j * 0xc8);
                    let aname = v
                        .ptr(a)
                        .and_then(|p| v.cstr(p))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| list_name.clone());
                    let asset_file = v.ptr(a.add(0x20)).and_then(|p| v.cstr(p)).unwrap_or_default();
                    let asset_id = v.u32(a.add(0x34)).unwrap_or(0);
                    if asset_id != 0 {
                        let label = if cnt > 1 { format!("{aname}_{j}") } else { aname };
                        aliases.push((label, asset_id, asset_file));
                    }
                }
            }
        }
        banks.push((bank_name, bank_zone, aliases));
    };
    let _ = iw7_walk::walk_with(&zone, Some(&mut hook));

    // Also include the zone's own stem as a candidate `.sabl` bank (e.g. `code_post_gfx.sabl`).
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        banks.push((stem.to_string(), stem.to_string(), Vec::new()));
    }

    let mut out = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut opened_sabs: HashSet<PathBuf> = HashSet::new();
    for (bank_name, bank_zone, aliases) in banks {
        let Some(sabl_path) = find_sab_file(&root, zone_dir, &bank_name, "sabl")
            .or_else(|| find_sab_file(&root, zone_dir, &bank_zone, "sabl"))
        else {
            continue;
        };
        if !opened_sabs.insert(sabl_path.clone()) {
            continue;
        }
        let Ok(sab) = crate::sab::Sab::open(&sabl_path) else { continue };
        let by_id: HashMap<u32, usize> = sab
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.stream_key as u32, i))
            .collect();

        let mut used_entries = HashSet::new();
        for (alias_name, asset_id, asset_file) in &aliases {
            let Some(&idx) = by_id.get(asset_id) else { continue };
            used_entries.insert(idx);
            let e = &sab.entries[idx];
            let name = if !alias_name.is_empty() {
                alias_name.clone()
            } else if !asset_file.is_empty() {
                asset_file.clone()
            } else if let Some(en) = &e.name {
                en.clone()
            } else {
                format!("{bank_name}_{asset_id:08x}")
            };
            if !seen_names.insert(name.to_ascii_lowercase()) {
                continue;
            }
            if let Ok(data) = sab.payload(e) {
                out.push(crate::sound::Sound {
                    name,
                    zone: zname.clone(),
                    format: e.codec,
                    channels: e.channels,
                    rate: e.rate,
                    bits: 16,
                    block_align: 0,
                    data,
                });
            }
        }
        // Include any remaining loaded entries from the `.sabl` by their embedded names.
        for (idx, e) in sab.entries.iter().enumerate() {
            if used_entries.contains(&idx) {
                continue;
            }
            let name = e
                .name
                .clone()
                .unwrap_or_else(|| format!("{bank_name}_{:08x}", e.stream_key as u32));
            if !seen_names.insert(name.to_ascii_lowercase()) {
                continue;
            }
            if let Ok(data) = sab.payload(e) {
                out.push(crate::sound::Sound {
                    name,
                    zone: zname.clone(),
                    format: e.codec,
                    channels: e.channels,
                    rate: e.rate,
                    bits: 16,
                    block_align: 0,
                    data,
                });
            }
        }
    }
    Ok(out)
}

// =================================================================================================================
// Data tab records (Localize, RawFile, ScriptFile, LuaFile, StringTable, SchemaWeapon)
// =================================================================================================================

/// Reads localized strings, rawfiles, scripts, lua files, string tables, and weapon stats from an IW7 zone.
pub fn read_iw7_zone_data(path: &Path, zone_name: &str) -> Result<(Vec<DataRec>, Vec<SchemaWeapon>)> {
    let zone = iw7::open(path)?;
    let mut recs = Vec::new();
    let mut weapons = Vec::new();
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, _id: u32| match ty {
        ASSET_LOCALIZE_ENTRY => {
            let text = v.ptr(hdr).and_then(|p| v.cstr(p));
            let key = v.ptr(hdr.add(8)).and_then(|p| v.cstr(p));
            if key.as_ref().is_some_and(|k| !k.is_empty() && !k.starts_with(',')) {
                recs.push(DataRec::Localize { key, text });
            }
        }
        ASSET_RAWFILE => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            if name.is_empty() || name.starts_with(',') {
                return;
            }
            let comp = v.u32(hdr.add(8)).unwrap_or(0) as usize;
            let raw_len = v.u32(hdr.add(12)).unwrap_or(0) as usize;
            let buf_len = if comp > 0 { comp } else { raw_len };
            let Some(ptr) = v.ptr(hdr.add(16)).filter(|p| !p.is_null()) else { return };
            if let Some(bytes) = v.bytes(ptr, buf_len) {
                recs.push(DataRec::RawFile {
                    name: Some(name),
                    compressed: comp > 0,
                    length: raw_len,
                    bytes: bytes.to_vec(),
                });
            }
        }
        ASSET_SCRIPTFILE => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            if name.is_empty() || name.starts_with(',') {
                return;
            }
            let comp = v.u32(hdr.add(8)).unwrap_or(0) as usize;
            let raw_len = v.u32(hdr.add(12)).unwrap_or(0) as usize;
            if comp > 0 {
                if let Some(ptr) = v.ptr(hdr.add(24)).filter(|p| !p.is_null()) {
                    if let Some(bytes) = v.bytes(ptr, comp) {
                        recs.push(DataRec::RawFile {
                            name: Some(format!("{name}.gsc")),
                            compressed: true,
                            length: raw_len,
                            bytes: bytes.to_vec(),
                        });
                    }
                }
            }
        }
        ASSET_LUA_FILE => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            if name.is_empty() || name.starts_with(',') {
                return;
            }
            let len = v.u32(hdr.add(8)).unwrap_or(0) as usize;
            if let Some(ptr) = v.ptr(hdr.add(16)).filter(|p| !p.is_null()) {
                if let Some(bytes) = v.bytes(ptr, len) {
                    recs.push(DataRec::RawFile {
                        name: Some(name),
                        compressed: false,
                        length: len,
                        bytes: bytes.to_vec(),
                    });
                }
            }
        }
        ASSET_STRINGTABLE => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            if name.is_empty() || name.starts_with(',') {
                return;
            }
            let cols = v.u32(hdr.add(8)).unwrap_or(0) as usize;
            let rows = v.u32(hdr.add(12)).unwrap_or(0) as usize;
            let total = cols.saturating_mul(rows);
            if total == 0 || total > 2_000_000 {
                return;
            }
            let Some(arr) = v.ptr(hdr.add(16)).filter(|p| !p.is_null()) else { return };
            let mut cells = Vec::with_capacity(total);
            for i in 0..total {
                cells.push(v.ptr(arr.add(i * 16)).and_then(|p| v.cstr(p)));
            }
            recs.push(DataRec::StringTable { name: Some(name), columns: cols, rows, cells });
        }
        ASSET_WEAPON => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            if name.is_empty() || name.starts_with(',') {
                return;
            }
            let display = v.ptr(hdr.add(0x10)).and_then(|p| v.cstr(p)).unwrap_or_default();
            let mut stats = Vec::new();
            if let Some(wd) = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null()) {
                if let Some(x) = v.i32(wd.add(0x22c)) { stats.push(("weapType", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x234)) { stats.push(("weapClass", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x244)) { stats.push(("fireType", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x1dc)) { stats.push(("iFireTime", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x4a4)) { stats.push(("iMaxAmmo", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x4d0)) { stats.push(("damage", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x8e8)) { stats.push(("minDamage", x.to_string())); }
            }
            if let Some(x) = v.i32(hdr.add(0xbc)) { stats.push(("iClipSize", x.to_string())); }
            if let Some(x) = v.i32(hdr.add(0xb4)) { stats.push(("iAdsTransInTime", x.to_string())); }
            if let Some(x) = v.f32(hdr.add(0xb0)).filter(|f| f.is_finite()) {
                stats.push(("fAdsZoomFov", format!("{x}")));
            }
            weapons.push(SchemaWeapon {
                name,
                display,
                zone: zone_name.to_string(),
                game: "iw7",
                stats,
            });
        }
        _ => {}
    };
    let _ = iw7_walk::walk_with(&zone, Some(&mut hook));
    Ok((recs, weapons))
}

// =================================================================================================================
// Models (XModel + XModelSurfs), Animations (XAnimParts), Sound Aliases, and Weapons
// =================================================================================================================

fn decode_iw7_vertices(raw: &[u8]) -> Vec<Vertex> {
    let mut out = Vec::with_capacity(raw.len() / 32);
    for v in raw.chunks_exact(32) {
        let f = |o: usize| f32::from_le_bytes([v[o], v[o + 1], v[o + 2], v[o + 3]]);
        let u32_at = |o: usize| u32::from_le_bytes([v[o], v[o + 1], v[o + 2], v[o + 3]]);
        let u16_at = |o: usize| u16::from_le_bytes([v[o], v[o + 1]]);
        let pos = [f(0), f(4), f(8)];
        let color = [v[16], v[17], v[18], v[19]];
        let uv = [half_to_f32(u16_at(20)), half_to_f32(u16_at(22))];
        let normal = unpack_unit(u32_at(24));
        let tangent = unpack_unit(u32_at(28));
        out.push(Vertex { pos, normal, tangent, binormal_sign: 1.0, uv, color });
    }
    out
}

fn decode_iw7_skin_weights(
    vert_count: usize,
    rigid: &[Rigid],
    blend_counts: &[u16; 8],
    blend: &[u16],
) -> Vec<Vec<(u32, f32)>> {
    let mut weights: Vec<Vec<(u32, f32)>> = vec![Vec::new(); vert_count];
    if !rigid.is_empty() {
        let mut cursor = 0usize;
        for r in rigid {
            let bone = (r.bone_offset / 64) as u32;
            let end = (cursor + r.vert_count as usize).min(vert_count);
            for w in &mut weights[cursor..end] {
                *w = vec![(bone, 1.0)];
            }
            cursor = end;
        }
        return weights;
    }
    let mut v = 0usize;
    let mut p = 0usize;
    for (k, &cnt) in blend_counts.iter().enumerate() {
        let n_bones = k + 1;
        for _ in 0..cnt as usize {
            if v >= vert_count || p >= blend.len() {
                break;
            }
            if n_bones == 1 {
                weights[v] = vec![((blend[p] / 64) as u32, 1.0)];
                p += 1;
            } else {
                let need = 2 * k + 1;
                if p + need > blend.len() {
                    break;
                }
                let b0 = (blend[p] / 64) as u32;
                p += 1;
                let mut rest = Vec::with_capacity(n_bones);
                let mut sum = 0.0f32;
                for _ in 0..k {
                    let b = (blend[p] / 64) as u32;
                    let w = blend[p + 1] as f32 / 65536.0;
                    p += 2;
                    sum += w;
                    if w > 0.0 {
                        rest.push((b, w));
                    }
                }
                let w0 = (1.0 - sum).max(0.0);
                let mut vw = Vec::with_capacity(n_bones);
                if w0 > 0.0 || rest.is_empty() {
                    vw.push((b0, if rest.is_empty() { 1.0 } else { w0 }));
                }
                vw.extend(rest);
                weights[v] = vw;
            }
            v += 1;
        }
    }
    for w in &mut weights {
        if w.is_empty() {
            *w = vec![(0, 1.0)];
        }
    }
    weights
}

pub(crate) fn read_iw7_xsurface(v: &View<'_>, s: Addr, name: String, mat_slot: usize) -> Option<Part> {
    let vert_count = v.u16(s.add(0x02))? as usize;
    let tri_count = v.u16(s.add(0x04))? as usize;
    let rigid_count = v.u8(s.add(0x06))? as usize;
    let verts_ptr = v.ptr(s.add(0x20))?;
    let tris_ptr = v.ptr(s.add(0x28))?;
    if vert_count == 0 || tri_count == 0 || verts_ptr.is_null() || tris_ptr.is_null() {
        return None;
    }

    let vbytes = v.bytes(verts_ptr, vert_count * 32)?;
    let vertices = decode_iw7_vertices(vbytes);

    let tbytes = v.bytes(tris_ptr, tri_count * 6)?;
    let faces: Vec<[u32; 3]> = tbytes
        .chunks_exact(6)
        .map(|t| [
            u16::from_le_bytes([t[0], t[1]]) as u32,
            u16::from_le_bytes([t[2], t[3]]) as u32,
            u16::from_le_bytes([t[4], t[5]]) as u32,
        ])
        .filter(|t| t.iter().all(|&i| (i as usize) < vertices.len()))
        .collect();
    if faces.is_empty() {
        return None;
    }

    let mut rigid = Vec::new();
    let rigid_ptr = v.ptr(s.add(0x48)).unwrap_or(Addr::NULL);
    if rigid_count > 0 && !rigid_ptr.is_null() {
        if let Some(rbytes) = v.bytes(rigid_ptr, rigid_count * 16) {
            for r in rbytes.chunks_exact(16) {
                rigid.push(Rigid {
                    bone_offset: u16::from_le_bytes([r[0], r[1]]),
                    vert_count: u16::from_le_bytes([r[2], r[3]]),
                    tri_offset: u16::from_le_bytes([r[4], r[5]]),
                    tri_count: u16::from_le_bytes([r[6], r[7]]),
                });
            }
        }
    }

    let mut blend_counts = [0u16; 8];
    for (k, slot) in blend_counts.iter_mut().enumerate() {
        *slot = v.u16(s.add(0x08 + k * 2)).unwrap_or(0);
    }
    let blend_bytes = (v.u32(s.add(0x18)).unwrap_or(0) as usize) & !1;
    let mut blend = Vec::new();
    let blend_ptr = v.ptr(s.add(0x50)).unwrap_or(Addr::NULL);
    if blend_bytes > 0 && !blend_ptr.is_null() {
        if let Some(bbytes) = v.bytes(blend_ptr, blend_bytes) {
            blend = bbytes.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
        }
    }

    let weights = decode_iw7_skin_weights(vertices.len(), &rigid, &blend_counts, &blend);
    Some(Part {
        name,
        positions: vertices.iter().map(|vx| vx.pos).collect(),
        normals: vertices.iter().map(|vx| vx.normal).collect(),
        uvs: vertices.iter().map(|vx| vx.uv).collect(),
        uvs1: Vec::new(),
        colors: vertices.iter().map(|vx| vx.color).collect(),
        weights,
        faces,
        material: mat_slot,
    })
}

pub(crate) fn read_iw7_xmodelsurfs(v: &View<'_>, hdr: Addr) -> Vec<Part> {
    let name = v
        .ptr(hdr)
        .and_then(|p| v.cstr(p))
        .map(|s| s.trim_start_matches(',').to_string())
        .unwrap_or_else(|| "surf".to_string());
    let surfs_ptr = v.ptr(hdr.add(0x08)).unwrap_or(Addr::NULL);
    let num_surfs = v.u16(hdr.add(0x10)).unwrap_or(0) as usize;
    if surfs_ptr.is_null() || num_surfs == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(num_surfs);
    for k in 0..num_surfs {
        if let Some(p) = read_iw7_xsurface(v, surfs_ptr.add(k * 0x100), format!("{name}_{k}"), k) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn read_iw7_xmodel(
    v: &View<'_>,
    hdr: Addr,
    zone: &str,
    materials: &HashMap<u32, ExportMaterial>,
    surfs_map: &HashMap<u32, Vec<Part>>,
) -> Option<ExtractedModel> {
    let raw_name = v.ptr(hdr).and_then(|p| v.cstr(p))?;
    if raw_name.is_empty() || raw_name.starts_with(',') {
        return None;
    }
    let name = raw_name;
    let num_lods = (v.u8(hdr.add(0x0b)).unwrap_or(0) as usize).min(6);
    let num_bones = v.u8(hdr.add(0x14))? as usize;
    let num_roots = v.u8(hdr.add(0x15))? as usize;
    let num_client = v.u16(hdr.add(0x18)).unwrap_or(0) as usize;
    let total_bones = num_bones + num_client;
    let num_surfs = v.u16(hdr.add(0x1a))? as usize;
    let strings = v.script_strings();

    let mut model = ExtractedModel { name: name.clone(), zone: zone.to_string(), ..Default::default() };

    let names = v.ptr(hdr.add(0x98)).unwrap_or(Addr::NULL);
    let parents = v.ptr(hdr.add(0xa0)).unwrap_or(Addr::NULL);
    let quats = v.ptr(hdr.add(0xa8)).unwrap_or(Addr::NULL);
    let trans = v.ptr(hdr.add(0xb0)).unwrap_or(Addr::NULL);
    let base = v.ptr(hdr.add(0xc0)).unwrap_or(Addr::NULL);
    if total_bones > 0 && !names.is_null() && !base.is_null() {
        for b in 0..total_bones {
            let sidx = v.u32(names.add(4 * b))? as usize;
            let bone_name = strings
                .get(sidx)
                .and_then(|o| o.clone())
                .unwrap_or_else(|| format!("bone_{b}"));
            let root = b < num_roots;
            let parent = if root || parents.is_null() {
                -1
            } else {
                let p = b as i32 - v.u8(parents.add(b - num_roots))? as i32;
                if p >= 0 && (p as usize) < total_bones { p } else { -1 }
            };
            let mat_at = base.add(32 * b);
            let global = (
                [v.f32(mat_at.add(16))?, v.f32(mat_at.add(20))?, v.f32(mat_at.add(24))?],
                [v.f32(mat_at)?, v.f32(mat_at.add(4))?, v.f32(mat_at.add(8))?, v.f32(mat_at.add(12))?],
            );
            let local = if root || quats.is_null() || trans.is_null() {
                ([0.0; 3], [0.0, 0.0, 0.0, 1.0])
            } else {
                let k = b - num_roots;
                let q = |c: usize| v.u16(quats.add(8 * k + 2 * c)).map(|w| w as i16 as f32 / 32767.0);
                (
                    [v.f32(trans.add(12 * k))?, v.f32(trans.add(12 * k + 4))?, v.f32(trans.add(12 * k + 8))?],
                    [q(0)?, q(1)?, q(2)?, q(3)?],
                )
            };
            model.bones.push(ExportBone { name: bone_name, parent, local, global });
        }
    }

    let handles = v.ptr(hdr.add(0xd8)).unwrap_or(Addr::NULL);
    for i in 0..num_surfs {
        let mat = if handles.is_null() {
            ExportMaterial { name: format!("material_{i}"), ..Default::default() }
        } else {
            v.asset_id_at_slot(handles.add(8 * i))
                .and_then(|id| materials.get(&id).cloned())
                .unwrap_or_else(|| ExportMaterial { name: format!("material_{i}"), ..Default::default() })
        };
        model.materials.push(mat);
    }

    for l in 0..num_lods {
        let lod = hdr.add(0xe0 + l * 64);
        let dist = v.f32(lod).unwrap_or(0.0);
        let count = v.u16(lod.add(0x04)).unwrap_or(0) as usize;
        let first = v.u16(lod.add(0x06)).unwrap_or(0) as usize;
        let mut parts = Vec::new();
        if let Some(ms_id) = v.asset_id_at_slot(lod.add(0x08)) {
            if let Some(src_parts) = surfs_map.get(&ms_id) {
                for (k, p) in src_parts.iter().take(count).enumerate() {
                    let mut p = p.clone();
                    p.name = format!("{name}_{}", first + k);
                    p.material = first + k;
                    parts.push(p);
                }
            }
        }
        model.lods.push(ExtractedLod { dist, parts });
    }
    Some(model)
}

fn read_iw7_xanim(v: &View<'_>, hdr: Addr) -> Option<RawAnim> {
    let name = v.ptr(hdr).and_then(|p| v.cstr(p))?;
    if name.is_empty() || name.starts_with(',') {
        return None;
    }
    let rnd_short_cnt = v.u32(hdr.add(0x58))? as usize;
    let rnd_byte_cnt = v.u32(hdr.add(0x5c))? as usize;
    let index_count = v.u32(hdr.add(0x60))? as usize;
    let framerate = v.f32(hdr.add(0x64))?;
    let data_byte_cnt = v.u16(hdr.add(0x6c))? as usize;
    let data_short_cnt = v.u16(hdr.add(0x6e))? as usize;
    let data_int_cnt = v.u16(hdr.add(0x70))? as usize;
    let num_frames = v.u16(hdr.add(0x74))?;
    let flags = v.u8(hdr.add(0x76))?;
    let bone_counts: Vec<u8> = (0..10).map(|i| v.u8(hdr.add(0x77 + i))).collect::<Option<_>>()?;
    let notify_count = v.u8(hdr.add(0x81))? as usize;
    let asset_type = v.u8(hdr.add(0x82))?;

    let mut header = vec![0u8; 88];
    header[14..16].copy_from_slice(&num_frames.to_le_bytes());
    header[16] = flags & 1;
    header[17..27].copy_from_slice(&bone_counts);
    header[28] = asset_type;
    header[40..44].copy_from_slice(&framerate.to_le_bytes());
    let total = bone_counts[9] as usize;

    let strings = v.script_strings();
    let names_ptr = v.ptr(hdr.add(0x08)).unwrap_or(Addr::NULL);
    let mut bone_names = Vec::with_capacity(total);
    for i in 0..total {
        let s = if names_ptr.is_null() { 0 } else { v.u32(names_ptr.add(4 * i))? as usize };
        bone_names.push(strings.get(s).and_then(|o| o.clone()).unwrap_or_default());
    }

    let mut notifies = Vec::with_capacity(notify_count);
    let notify_ptr = v.ptr(hdr.add(0x48)).unwrap_or(Addr::NULL);
    if !notify_ptr.is_null() {
        for i in 0..notify_count {
            let at = notify_ptr.add(8 * i);
            let s = v.u32(at)? as usize;
            let n = strings.get(s).and_then(|o| o.clone()).unwrap_or_default();
            notifies.push((n, v.f32(at.add(4))?));
        }
    }

    let array = |off: usize, count: usize, width: usize| -> Option<Vec<u8>> {
        let p = v.ptr(hdr.add(off))?;
        if p.is_null() || count == 0 {
            return Some(Vec::new());
        }
        Some(v.bytes(p, count * width)?.to_vec())
    };
    let le16 = |b: Vec<u8>| -> Vec<i16> { b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect() };
    let width = if num_frames < 256 { 1usize } else { 2usize };
    let idx_ptr = v.ptr(hdr.add(0x40)).unwrap_or(Addr::NULL);
    let indices: Vec<u16> = if idx_ptr.is_null() || index_count == 0 {
        Vec::new()
    } else {
        let b = v.bytes(idx_ptr, index_count * width)?;
        if width == 1 {
            b.iter().map(|&x| x as u16).collect()
        } else {
            b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        }
    };

    let mut raw = RawAnim {
        name,
        header,
        bone_names,
        notifies,
        data_byte: array(0x10, data_byte_cnt, 1)?,
        data_short: le16(array(0x18, data_short_cnt, 2)?),
        data_int: array(0x20, data_int_cnt, 4)?
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        random_short: le16(array(0x28, rnd_short_cnt, 2)?),
        random_byte: array(0x30, rnd_byte_cnt, 1)?,
        indices,
        delta: [None, None, None],
    };

    let delta_ptr = v.ptr(hdr.add(0x50)).unwrap_or(Addr::NULL);
    if !delta_ptr.is_null() {
        let slots = [
            v.ptr(delta_ptr).unwrap_or(Addr::NULL),
            v.ptr(delta_ptr.add(8)).unwrap_or(Addr::NULL),
            v.ptr(delta_ptr.add(16)).unwrap_or(Addr::NULL),
        ];
        for (i, &t) in slots.iter().enumerate() {
            if t.is_null() {
                continue;
            }
            let dheader = v.bytes(t, 4)?.to_vec();
            let size = u16::from_le_bytes([dheader[0], dheader[1]]) as usize;
            let u = t.add(8);
            let mut d = RawDelta { header: dheader, ..Default::default() };
            if size == 0 {
                d.constant = v.bytes(u, [12, 4, 8][i])?.to_vec();
            } else {
                let count = size + 1;
                if i == 0 {
                    d.frames = v.bytes(u, 24)?.to_vec();
                    d.indices = v.bytes(u.add(0x20), count * width)?.to_vec();
                    let fptr = v.ptr(u.add(0x18)).unwrap_or(Addr::NULL);
                    if !fptr.is_null() {
                        let stride = if d.header[2] != 0 { 3 } else { 6 };
                        d.data = v.bytes(fptr, count * stride)?.to_vec();
                    }
                } else {
                    d.indices = v.bytes(u.add(0x08), count * width)?.to_vec();
                    let fptr = v.ptr(u).unwrap_or(Addr::NULL);
                    if !fptr.is_null() {
                        let stride = if i == 1 { 4 } else { 8 };
                        d.data = v.bytes(fptr, count * stride)?.to_vec();
                    }
                }
            }
            raw.delta[i] = Some(d);
        }
    }
    Some(raw)
}

fn push_unique(list: &mut Vec<String>, val: String) {
    let clean = val.trim_start_matches(',').to_string();
    if !clean.is_empty() && !list.contains(&clean) {
        list.push(clean);
    }
}

fn push_role_unique(list: &mut Vec<(String, String)>, role: &str, val: String) {
    let clean = val.trim_start_matches(',').to_string();
    if !clean.is_empty() && !list.iter().any(|(r, v)| r == role && v == &clean) {
        list.push((role.to_string(), clean));
    }
}

#[allow(clippy::too_many_arguments)]
fn read_iw7_weapon(
    v: &View<'_>,
    hdr: Addr,
    zone: &str,
    models: &HashMap<u32, String>,
    anim_packages: &HashMap<u32, Vec<WeaponSlotAnim>>,
    sfx_packages: &HashMap<u32, Vec<(String, String)>>,
    vfx_packages: &HashMap<u32, Vec<(String, String)>>,
    materials: &HashMap<u32, String>,
) -> Option<WeaponBundle> {
    let raw_name = v.ptr(hdr).and_then(|p| v.cstr(p))?;
    if raw_name.is_empty() || raw_name.starts_with(',') {
        return None;
    }
    let display_name = v.ptr(hdr.add(0x10)).and_then(|p| v.cstr(p)).unwrap_or_default();
    let wd = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null())?;
    let strings = v.script_strings();

    let mut b = WeaponBundle {
        name: raw_name,
        display_name,
        zone: zone.to_string(),
        game: "iw7".to_string(),
        ..Default::default()
    };

    // Viewmodels
    for off in [0x08usize, 0x10, 0x18, 0x20] {
        if let Some(id) = v.asset_id_at_slot(wd.add(off)) {
            if let Some(n) = models.get(&id) {
                push_unique(&mut b.viewmodels, n.clone());
            }
        }
    }
    // Worldmodels
    for off in [0x28usize, 0x30, 0x38, 0x40, 0x48, 0x50] {
        if let Some(id) = v.asset_id_at_slot(wd.add(off)) {
            if let Some(n) = models.get(&id) {
                push_unique(&mut b.worldmodels, n.clone());
            }
        }
    }

    // Animations from WeaponAnimPackage* (szXAnims +0x1c0, right +0x1c8, left +0x1d0)
    let mut seen_anims: HashSet<String> = HashSet::new();
    for off in [0x1c0usize, 0x1c8, 0x1d0] {
        if let Some(pid) = v.asset_id_at_slot(wd.add(off)) {
            if let Some(pkg) = anim_packages.get(&pid) {
                for a in pkg {
                    if seen_anims.insert(a.anim_name.to_ascii_lowercase()) {
                        b.anims.push(a.clone());
                    }
                }
            }
        }
    }

    // Hide tags (WeaponCompleteDef.hideTags at +0x20, 32 i32 script strings)
    if let Some(arr) = v.ptr(hdr.add(0x20)).filter(|p| !p.is_null()) {
        for i in 0..32usize {
            let Some(idx) = v.u32(arr.add(4 * i)) else { break };
            if idx != 0 {
                if let Some(tag) = strings.get(idx as usize).and_then(|o| o.clone()).filter(|s| !s.is_empty()) {
                    push_unique(&mut b.hide_tags, tag);
                }
            }
        }
    }

    // Effects from WeaponVFXPackage* (+0x350)
    if let Some(pid) = v.asset_id_at_slot(wd.add(0x350)) {
        if let Some(vfx) = vfx_packages.get(&pid) {
            for (role, fx) in vfx {
                push_role_unique(&mut b.effects, role, fx.clone());
            }
        }
    }

    // Sound aliases from WeaponSFXPackage* (+0x358)
    if let Some(pid) = v.asset_id_at_slot(wd.add(0x358)) {
        if let Some(sfx) = sfx_packages.get(&pid) {
            for (role, snd) in sfx {
                push_role_unique(&mut b.sound_aliases, role, snd.clone());
            }
        }
    }

    // Materials
    for (role, base, off) in [
        ("reticleCenter", wd, 0x368usize),
        ("reticleSide", wd, 0x370),
        ("killIcon", hdr, 0xe0),
        ("dpadIcon", hdr, 0xe8),
    ] {
        if let Some(id) = v.asset_id_at_slot(base.add(off)) {
            if let Some(mn) = materials.get(&id) {
                push_role_unique(&mut b.materials, role, mn.clone());
            }
        }
    }

    Some(b)
}

/// Helper to pre-load sibling `techsets_<zone>.ff` material definitions when present.
pub(crate) fn preload_techset_materials(path: &Path) -> HashMap<String, ExportMaterial> {
    let mut out = HashMap::new();
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else {
        return out;
    };
    let ts_path = dir.join(format!("techsets_{stem}.ff"));
    if !ts_path.is_file() {
        return out;
    }
    let Ok(mats) = read_iw7_materials(&ts_path) else {
        return out;
    };
    for m in mats {
        let key = m.name.trim_start_matches(',').to_ascii_lowercase();
        let mut em = ExportMaterial {
            name: m.name,
            techset: m.techset,
            state: m.render,
            constants: m.constants,
            ..Default::default()
        };
        for t in m.textures {
            let Some(img) = t.image else { continue };
            match t.semantic {
                SEMANTIC_COLOR | 14 => {
                    if em.textures.color.is_none() {
                        em.textures.color = Some(img);
                    } else {
                        em.textures.extra.push((t.semantic, img));
                    }
                }
                SEMANTIC_DETAIL => {
                    if em.textures.detail.is_none() {
                        em.textures.detail = Some(img);
                    } else {
                        em.textures.extra.push((t.semantic, img));
                    }
                }
                SEMANTIC_NORMAL | 15 => {
                    if em.textures.normal.is_none() {
                        em.textures.normal = Some(img);
                    } else {
                        em.textures.extra.push((t.semantic, img));
                    }
                }
                SEMANTIC_SPECULAR | 9 => {
                    if em.textures.spec.is_none() {
                        em.textures.spec = Some(img);
                    } else {
                        em.textures.extra.push((t.semantic, img));
                    }
                }
                _ => em.textures.extra.push((t.semantic, img)),
            }
        }
        if em.textures.color.is_some() || !out.contains_key(&key) {
            out.insert(key, em);
        }
    }
    out
}

/// Reads models, animations, sound aliases, and weapons from a Call of Duty: Infinite Warfare (`iw7`, v1619) fastfile.
pub fn read_iw7_zone(path: &Path) -> Result<ZoneAssets> {
    let mut materials_by_name = preload_techset_materials(path);
    let zone = iw7::open(path)?;
    let zone_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let mut out = ZoneAssets::default();
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut materials: HashMap<u32, ExportMaterial> = HashMap::new();
    let mut material_names: HashMap<u32, String> = HashMap::new();
    let mut xmodelsurfs: HashMap<u32, Vec<Part>> = HashMap::new();
    let mut xmodelsurfs_by_name: HashMap<String, Vec<Part>> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut anim_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();
    let mut anim_packages: HashMap<u32, Vec<WeaponSlotAnim>> = HashMap::new();
    let mut sfx_packages: HashMap<u32, Vec<(String, String)>> = HashMap::new();
    let mut vfx_packages: HashMap<u32, Vec<(String, String)>> = HashMap::new();

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x68)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, _)) = read_iw7_material(v, hdr, &images, &techsets) {
                let key = m.name.to_ascii_lowercase();
                let is_stub = v.ptr(hdr).and_then(|p| v.cstr(p)).is_some_and(|s| s.starts_with(','));
                let resolved = if is_stub {
                    materials_by_name.get(&key).cloned().unwrap_or(m)
                } else {
                    if m.textures.color.is_some() || !materials_by_name.contains_key(&key) {
                        materials_by_name.insert(key, m.clone());
                    }
                    m
                };
                material_names.insert(id, resolved.name.clone());
                materials.insert(id, resolved);
            }
        }
        ASSET_FX | ASSET_VFX => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                effect_names.insert(id, n);
            }
        }
        ASSET_XMODEL_SURFS => {
            let parts = read_iw7_xmodelsurfs(v, hdr);
            let raw_name = v.ptr(hdr).and_then(|p| v.cstr(p)).unwrap_or_default();
            let key = raw_name.trim_start_matches(',').to_ascii_lowercase();
            let resolved = if parts.is_empty() && !key.is_empty() {
                xmodelsurfs_by_name.get(&key).cloned().unwrap_or(parts)
            } else {
                if !parts.is_empty() && !key.is_empty() {
                    xmodelsurfs_by_name.insert(key, parts.clone());
                }
                parts
            };
            xmodelsurfs.insert(id, resolved);
        }
        ASSET_XMODEL => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                model_names.insert(id, n);
            }
            if let Some(m) = read_iw7_xmodel(v, hdr, &zone_name, &materials, &xmodelsurfs) {
                out.models.push(m);
            }
        }
        ASSET_XANIMPARTS => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                anim_names.insert(id, n);
            }
            if let Some(raw_anim) = read_iw7_xanim(v, hdr) {
                let bone_count = raw_anim.bone_names.len();
                let name = raw_anim.name.clone();
                let anim = raw_anim.decode().map_err(|e| format!("{e:#}"));
                out.anims.push(ExtractedAnim { name, zone: zone_name.clone(), bone_count, anim });
            }
        }
        ASSET_ANIM_PACKAGE => {
            let mut list = Vec::new();
            if let Some(arr) = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null()) {
                for i in 0..0x104usize {
                    if let Some(aid) = v.asset_id_at_slot(arr.add(8 * i)) {
                        if let Some(aname) = anim_names.get(&aid) {
                            let clean = aname.trim_start_matches(',').to_string();
                            if !clean.is_empty() {
                                list.push(WeaponSlotAnim { slot: format!("anim_{i}"), anim_name: clean });
                            }
                        }
                    }
                }
            }
            anim_packages.insert(id, list);
        }
        ASSET_SFX_PACKAGE => {
            let mut list = Vec::new();
            if let Some(snds) = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null()) {
                for (role, off) in [
                    ("pickupSound", 0x08usize),
                    ("fireSound", 0x50),
                    ("fireSoundPlayer", 0x58),
                    ("fireLoopSound", 0x80),
                    ("fireLastSound", 0xa0),
                    ("emptyFireSound", 0xd0),
                    ("rechamberSound", 0xf0),
                    ("reloadSound", 0x100),
                    ("reloadSoundPlayer", 0x108),
                    ("reloadEmptySound", 0x110),
                    ("reloadEmptySoundPlayer", 0x118),
                    ("raiseSound", 0x180),
                    ("firstRaiseSound", 0x190),
                    ("putawaySound", 0x1a0),
                ] {
                    if let Some(s) = v.ptr(snds.add(off)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                        list.push((role.to_string(), s));
                    }
                }
            }
            sfx_packages.insert(id, list);
        }
        ASSET_VFX_PACKAGE => {
            let mut list = Vec::new();
            if let Some(vfx) = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null()) {
                for (role, off) in [
                    ("viewFlashEffect", 0x00usize),
                    ("worldFlashEffect", 0x10),
                    ("viewFlashADSEffect", 0x20),
                    ("viewShellEjectEffect", 0x60),
                    ("worldShellEjectEffect", 0x70),
                ] {
                    if let Some(eid) = v.asset_id_at_slot(vfx.add(off)) {
                        if let Some(en) = effect_names.get(&eid) {
                            let clean = en.trim_start_matches(',').to_string();
                            if !clean.is_empty() {
                                list.push((role.to_string(), clean));
                            }
                        }
                    }
                }
            }
            vfx_packages.insert(id, list);
        }
        ASSET_SOUND_BANK | ASSET_SOUND_BANK_TRANSIENT => {
            let alias_count = v.u32(hdr.add(0x20)).unwrap_or(0) as usize;
            let alias_arr = v.ptr(hdr.add(0x28)).unwrap_or(Addr::NULL);
            if !alias_arr.is_null() && alias_count > 0 && alias_count <= 200_000 {
                for i in 0..alias_count {
                    let list = alias_arr.add(i * 0x20);
                    let list_name = v.ptr(list).and_then(|p| v.cstr(p));
                    let head = v.ptr(list.add(0x10)).unwrap_or(Addr::NULL);
                    let cnt = v.i32(list.add(0x18)).unwrap_or(0).clamp(0, 64) as usize;
                    if head.is_null() || cnt == 0 {
                        continue;
                    }
                    for j in 0..cnt {
                        let a = head.add(j * 0xc8);
                        let Some(alias_name) = v
                            .ptr(a)
                            .and_then(|p| v.cstr(p))
                            .filter(|s| !s.is_empty())
                            .or_else(|| list_name.clone())
                        else {
                            continue;
                        };
                        let sound_file = v.ptr(a.add(0x20)).and_then(|p| v.cstr(p)).unwrap_or_default();
                        let flags = v.u32(a.add(0x6c)).unwrap_or(0);
                        out.sound_aliases.push(SoundAliasDef {
                            alias_name,
                            sound_file,
                            is_streamed: ((flags >> 4) & 3) == 2,
                            vol_min: v.f32(a.add(0x48)).unwrap_or(1.0),
                            vol_max: v.f32(a.add(0x4c)).unwrap_or(1.0),
                            pitch_min: v.f32(a.add(0x54)).unwrap_or(1.0),
                            pitch_max: v.f32(a.add(0x58)).unwrap_or(1.0),
                            dist_min: v.f32(a.add(0x60)).unwrap_or(100.0),
                            dist_max: v.f32(a.add(0x64)).unwrap_or(1000.0),
                            looping: (flags & 1) != 0,
                            secondary_alias: v.ptr(a.add(0x10)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
                            zone: zone_name.clone(),
                        });
                    }
                }
            }
        }
        ASSET_WEAPON => {
            if let Some(w) = read_iw7_weapon(
                v,
                hdr,
                &zone_name,
                &model_names,
                &anim_packages,
                &sfx_packages,
                &vfx_packages,
                &material_names,
            ) {
                out.weapons.push(w);
            }
        }
        _ => {}
    };
    let rep = iw7_walk::walk_with(&zone, Some(&mut hook));
    if let Some(fail) = rep.failure {
        out.walk_failure = Some(format!(
            "asset {} ({}) at {:#x}: {}",
            fail.asset_index,
            iw7_walk::asset_type_name(fail.ty),
            fail.offset,
            fail.reason
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_real_iw7_inline_and_streamed_images() {
        let root = Path::new(r"d:\Games\iw_game_files");
        if !root.exists() {
            return;
        }
        let zones: Vec<PathBuf> = ["code_pre_gfx.ff", "common_mp.ff"]
            .into_iter()
            .map(|n| root.join(n))
            .filter(|p| p.exists())
            .collect();
        if zones.is_empty() {
            return;
        }
        let prov = Iw7ImageProvider::new("iw7 test", root.to_path_buf(), zones);
        let list = prov.list().unwrap();
        assert!(!list.is_empty(), "expected IW7 images");

        let index = prov.index();
        let mut inline_ok = 0usize;
        let mut streamed_ok = 0usize;
        for (i, e) in index.entries.iter().enumerate() {
            let is_streamed = matches!(e.payload, Iw7ImagePayload::Streamed { .. });
            if is_streamed && streamed_ok >= 10 {
                continue;
            }
            if !is_streamed && inline_ok >= 10 {
                continue;
            }
            let data = prov.read(&i.to_string()).unwrap_or_else(|err| {
                panic!("decode IW7 image {} ({}x{} fmt {} streamed={is_streamed}): {err}", e.name, e.width, e.height, e.dxgi_fmt)
            });
            let head = prov.read_head(&i.to_string(), 32).unwrap();
            assert_eq!(&data[..32], &head[..32], "header mismatch for {}", e.name);
            let h = iwi::Header::parse(&data).unwrap();
            let lvl = iwi::decode_level(&data, &h, 0).unwrap();
            assert_eq!(lvl.width, e.width);
            assert_eq!(lvl.height, e.height);
            assert!(!lvl.faces.is_empty());
            if is_streamed {
                streamed_ok += 1;
            } else {
                inline_ok += 1;
            }
            if inline_ok >= 10 && streamed_ok >= 10 {
                break;
            }
        }
        eprintln!(
            "IW7 images: {} total (inline_ok={inline_ok}, streamed_ok={streamed_ok})",
            list.len()
        );
        assert!(inline_ok > 0, "expected at least one inline IW7 image");
        assert!(streamed_ok > 0, "expected at least one streamed IW7 image");
    }

    #[test]
    fn reads_real_iw7_materials_sounds_and_data() {
        let root = Path::new(r"d:\Games\iw_game_files");
        let pre = root.join("code_pre_gfx.ff");
        let post = root.join("code_post_gfx.ff");
        let eng = root.join("eng_code_post_gfx.ff");
        let common = root.join("common_mp.ff");
        if !pre.is_file() || !post.is_file() || !common.is_file() {
            return;
        }
        let mats = read_iw7_materials(&post).expect("materials");
        let with_tex = mats.iter().filter(|m| m.textures.iter().any(|t| t.image.is_some())).count();
        let total_tex_slots: usize = mats.iter().map(|m| m.textures.len()).sum();
        eprintln!("code_post_gfx.ff: mats={}, with_tex={}, total_tex_slots={}", mats.len(), with_tex, total_tex_slots);
        assert!(!mats.is_empty(), "expected materials in code_post_gfx.ff");
        assert!(with_tex > 0, "expected IW7 materials with resolved images");

        let data_zone = if eng.is_file() { &eng } else { &common };
        let (recs, _weaps) = read_iw7_zone_data(data_zone, "data.ff").expect("data");
        assert!(!recs.is_empty(), "expected localize/stringtable/rawfile data");

        let snds = read_iw7_sounds(&post).expect("sounds");
        assert!(!snds.is_empty(), "expected sounds from code_post_gfx.sabl");
        let decoded = snds.iter().take(10).filter(|s| s.pcm16().is_some()).count();
        eprintln!(
            "IW7 data/mats/sounds OK: {} mats ({} w/ tex), {} data recs, {} sounds ({}/10 decoded to PCM16)",
            mats.len(),
            with_tex,
            recs.len(),
            snds.len(),
            decoded
        );
        assert!(decoded > 0, "expected IW7 .sabl FLAC sounds to decode to PCM16");
    }

    #[test]
    fn reads_real_iw7_models_anims_and_weapons() {
        let common = Path::new(r"d:\Games\iw_game_files\common_core_mp.ff");
        if !common.is_file() {
            return;
        }
        let assets = read_iw7_zone(common).expect("read_iw7_zone");
        assert!(assets.walk_failure.is_none(), "walk failure: {:?}", assets.walk_failure);
        let models_with_geo = assets.models.iter().filter(|m| m.lods.iter().any(|l| !l.parts.is_empty())).count();
        let anims_ok = assets.anims.iter().filter(|a| a.anim.is_ok()).count();
        eprintln!(
            "IW7 common_core_mp.ff assets OK: {} models ({} w/ geo), {} anims ({} decoded), {} sound aliases, {} weapons",
            assets.models.len(),
            models_with_geo,
            assets.anims.len(),
            anims_ok,
            assets.sound_aliases.len(),
            assets.weapons.len()
        );
        assert!(models_with_geo > 10, "expected >10 IW7 models with geometry");
        assert!(anims_ok > 10, "expected >10 decoded IW7 animations");
        assert!(!assets.sound_aliases.is_empty(), "expected IW7 sound aliases");
        assert!(!assets.weapons.is_empty(), "expected IW7 weapons");
    }
}
