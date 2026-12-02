//! Call of Duty: Ghosts (`iw6`, v565) asset extraction and generalized DXGI/BC1–BC7 texture conversion.
//!
//! `dxgi_top_mip_to_iwi` and `dxgi_to_iwi_header` are engine-agnostic and shared across D3D11 CoD titles
//! (Ghosts, Advanced Warfare, MWR, Infinite Warfare, WWII).

use super::iw_assets::{
    ExtractedAnim, ExtractedLod, ExtractedModel, SoundAliasDef, WeaponBundle, WeaponSlotAnim,
    ZoneAssets,
};
use super::iw6::{self, StreamRecord};
use super::iw6_walk::{
    self, ASSET_FX, ASSET_IMAGE, ASSET_LOADED_SOUND, ASSET_LOCALIZE_ENTRY, ASSET_LUA_FILE,
    ASSET_MATERIAL, ASSET_RAWFILE, ASSET_SCRIPTFILE, ASSET_SOUND, ASSET_STRINGTABLE,
    ASSET_TECHNIQUE_SET, ASSET_WEAPON, ASSET_XANIMPARTS, ASSET_XMODEL, ASSET_XMODELSURFS, Addr,
    View,
};
use crate::anim::{RawAnim, RawDelta};
use crate::bc::{self, Bc};
use crate::data::SchemaWeapon;
use crate::export::{ExportBone, ExportMaterial, Part};
use crate::iwi::{self, Format, HEADER_LEN, Raw};
use crate::model::{Rigid, Vertex, unpack_unit};
use crate::modelindex::{
    MaterialState, SEMANTIC_COLOR, SEMANTIC_DETAIL, SEMANTIC_NORMAL, SEMANTIC_SPECULAR,
};
use crate::pak::PakStore;
use crate::source::{Listing, Provider};
use crate::zone::replay::DataRec;
use crate::zone::t6_models::half_to_f32;
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// IW6 `MapType` enum values (same as IW4/IW5/S1).
pub const MAPTYPE_2D: u8 = 3;
pub const MAPTYPE_3D: u8 = 4;
pub const MAPTYPE_CUBE: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DxgiKind {
    /// Stored bytes match an IWI format directly (DXT1/3/5/DXN/BGRA/Lum/Alpha).
    Direct(Format),
    /// Block-compressed format not native to IWI v9 (BC4/BC6H/BC7): decoded to BGRA8 on demand.
    Bcn(Bc),
    /// Uncompressed R8G8B8A8 (swizzled to BGRA8).
    Rgba8,
    /// Uncompressed R8G8 (expanded to BGRA8 with R=r, G=g, B=0, A=255).
    Rg8,
    /// Half-float RGBA16F (tonemapped to BGRA8).
    Rgba16F,
    /// Half-float R16F (converted to Lum8).
    R16F,
    /// Float R32F (converted to Lum8).
    R32F,
    /// 16-bit B5G6R5 (expanded to BGRA8).
    Bgr565,
}

/// Maps a D3D11 `DXGI_FORMAT` integer to `(decoding kind, output IWI format)`.
pub fn dxgi_format_info(dxgi_fmt: u32) -> Option<(DxgiKind, Format)> {
    Some(match dxgi_fmt {
        70 | 71 | 72 => (DxgiKind::Direct(Format::Dxt1), Format::Dxt1),
        73 | 74 | 75 => (DxgiKind::Direct(Format::Dxt3), Format::Dxt3),
        76 | 77 | 78 => (DxgiKind::Direct(Format::Dxt5), Format::Dxt5),
        79 | 80 | 81 => (DxgiKind::Bcn(Bc::Bc4), Format::Bgra),
        82 | 83 | 84 => (DxgiKind::Direct(Format::Dxn), Format::Dxn),
        94 | 95 => (DxgiKind::Bcn(Bc::Bc6hUnsigned), Format::Bgra),
        96 => (DxgiKind::Bcn(Bc::Bc6hSigned), Format::Bgra),
        97 | 98 | 99 => (DxgiKind::Bcn(Bc::Bc7), Format::Bgra),
        87 | 88 | 90 | 91 | 92 | 93 => (DxgiKind::Direct(Format::Bgra), Format::Bgra),
        27 | 28 | 29 | 30 | 31 | 32 => (DxgiKind::Rgba8, Format::Bgra),
        48 | 49 | 50 => (DxgiKind::Rg8, Format::Bgra),
        60 | 61 | 62 | 63 => (DxgiKind::Direct(Format::Lum), Format::Lum),
        65 => (DxgiKind::Direct(Format::Alpha), Format::Alpha),
        10 => (DxgiKind::Rgba16F, Format::Bgra),
        54 => (DxgiKind::R16F, Format::Lum),
        41 => (DxgiKind::R32F, Format::Lum),
        85 => (DxgiKind::Bgr565, Format::Bgra),
        _ => return None,
    })
}

/// Byte size of one 2D surface (one mip, one face) in its native `DXGI_FORMAT`.
pub fn dxgi_surface_bytes(dxgi_fmt: u32, w: u32, h: u32) -> Option<usize> {
    let (kind, _) = dxgi_format_info(dxgi_fmt)?;
    let w = w.max(1) as usize;
    let h = h.max(1) as usize;
    Some(match kind {
        DxgiKind::Direct(Format::Dxt1) | DxgiKind::Bcn(Bc::Bc4) => w.div_ceil(4) * h.div_ceil(4) * 8,
        DxgiKind::Direct(Format::Dxt3 | Format::Dxt5 | Format::Dxn)
        | DxgiKind::Bcn(Bc::Bc6hSigned | Bc::Bc6hUnsigned | Bc::Bc7) => w.div_ceil(4) * h.div_ceil(4) * 16,
        DxgiKind::Direct(Format::Bgra) | DxgiKind::Rgba8 | DxgiKind::R32F => w * h * 4,
        DxgiKind::Rg8 | DxgiKind::R16F | DxgiKind::Bgr565 => w * h * 2,
        DxgiKind::Direct(Format::Lum | Format::Alpha) => w * h,
        DxgiKind::Rgba16F => w * h * 8,
        _ => return None,
    })
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let frac = (bits & 0x03FF) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let mut f = frac;
            let mut e = -14i32;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03FF;
            f32::from_bits(sign | (((e + 127) as u32) << 23) | (f << 13))
        }
    } else if exp == 31 {
        f32::from_bits(sign | 0x7F80_0000 | (frac << 13))
    } else {
        f32::from_bits(sign | (((exp - 15 + 127) as u32) << 23) | (frac << 13))
    }
}

fn hdr_to_u8(v: f32) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let mapped = (v / (1.0 + v)).clamp(0.0, 1.0);
    (mapped.powf(1.0 / 2.2) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts one 2D DXGI surface (already sized to `dxgi_surface_bytes`) into IWI's stored surface format.
fn convert_dxgi_surface(kind: DxgiKind, w: u32, h: u32, src: &[u8]) -> Result<Vec<u8>> {
    match kind {
        DxgiKind::Direct(_) => Ok(src.to_vec()),
        DxgiKind::Bcn(bc_fmt) => {
            let mut rgba = bc::decode(bc_fmt, src, w, h);
            // IWI Format::Bgra stores B, G, R, A
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
            Ok(rgba)
        }
        DxgiKind::Rgba8 => {
            let mut out = Vec::with_capacity(src.len());
            for px in src.chunks_exact(4) {
                out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
            Ok(out)
        }
        DxgiKind::Rg8 => {
            let mut out = Vec::with_capacity(src.len() * 2);
            for px in src.chunks_exact(2) {
                out.extend_from_slice(&[0, px[1], px[0], 255]);
            }
            Ok(out)
        }
        DxgiKind::Rgba16F => {
            let mut out = Vec::with_capacity(src.len() / 2);
            for ch in src.chunks_exact(8) {
                let r = hdr_to_u8(f16_to_f32(u16::from_le_bytes([ch[0], ch[1]])));
                let g = hdr_to_u8(f16_to_f32(u16::from_le_bytes([ch[2], ch[3]])));
                let b = hdr_to_u8(f16_to_f32(u16::from_le_bytes([ch[4], ch[5]])));
                let a = (f16_to_f32(u16::from_le_bytes([ch[6], ch[7]])).clamp(0.0, 1.0) * 255.0).round() as u8;
                out.extend_from_slice(&[b, g, r, a]);
            }
            Ok(out)
        }
        DxgiKind::R16F => {
            let mut out = Vec::with_capacity(src.len() / 2);
            for ch in src.chunks_exact(2) {
                out.push(hdr_to_u8(f16_to_f32(u16::from_le_bytes([ch[0], ch[1]]))));
            }
            Ok(out)
        }
        DxgiKind::R32F => {
            let mut out = Vec::with_capacity(src.len() / 4);
            for ch in src.chunks_exact(4) {
                out.push(hdr_to_u8(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]])));
            }
            Ok(out)
        }
        DxgiKind::Bgr565 => {
            let mut out = Vec::with_capacity(src.len() * 2);
            for ch in src.chunks_exact(2) {
                let c = u16::from_le_bytes([ch[0], ch[1]]);
                let r = (((c >> 11) & 31) * 255 / 31) as u8;
                let g = (((c >> 5) & 63) * 255 / 63) as u8;
                let b = ((c & 31) * 255 / 31) as u8;
                out.extend_from_slice(&[b, g, r, 255]);
            }
            Ok(out)
        }
    }
}

/// Synthesizes the exact 32-byte IWI v9 header that [`dxgi_top_mip_to_iwi`] will produce, plus the total
/// output file size in bytes. Runs in O(1) without touching disk or decoding pixels.
pub fn dxgi_to_iwi_header(width: u32, height: u32, is_cube: bool, dxgi_fmt: u32) -> Result<(Vec<u8>, usize)> {
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        bail!("invalid image dimensions {width}x{height}");
    }
    let (_, out_fmt) = dxgi_format_info(dxgi_fmt).with_context(|| format!("unsupported DXGI format {dxgi_fmt}"))?;
    let faces = if is_cube { 6usize } else { 1usize };
    let surf_bytes = iwi::surface_bytes(out_fmt, width, height).context("unsupported output IWI format")?;
    let total = HEADER_LEN + surf_bytes * faces;
    let mut flags = 1u32; // no-picmip
    if is_cube {
        flags |= 1 << 16;
    }
    if iwi::full_mip_count(width, height) > 1 {
        flags |= 2; // no-mipmaps (single top level)
    }
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(b"IWi\x09");
    out.extend_from_slice(&flags.to_le_bytes());
    out.push(out_fmt.code());
    out.push(0);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    let total_u32 = total as u32;
    for _ in 0..4 {
        out.extend_from_slice(&total_u32.to_le_bytes());
    }
    Ok((out, total))
}

/// Converts a D3D11/DXGI texture payload (inline or `.pak`-streamed, largest-mip-first) into an IWI v9 file
/// containing the top mip level (1 face for 2D, 6 faces for cubemaps).
pub fn dxgi_top_mip_to_iwi(
    width: u32,
    height: u32,
    is_cube: bool,
    level_count: usize,
    dxgi_fmt: u32,
    raw_pixels: &[u8],
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        bail!("invalid image dimensions {width}x{height}");
    }
    let (kind, out_fmt) = dxgi_format_info(dxgi_fmt).with_context(|| format!("unsupported DXGI format {dxgi_fmt}"))?;
    let mip0_bytes = dxgi_surface_bytes(dxgi_fmt, width, height).context("surface size")?;
    let faces = if is_cube { 6usize } else { 1usize };

    let mut converted_faces = Vec::with_capacity(faces);
    if faces == 1 {
        let Some(slice) = raw_pixels.get(..mip0_bytes) else {
            bail!(
                "DXGI 2D {width}x{height} fmt {dxgi_fmt} truncated: have {} bytes, need {mip0_bytes}",
                raw_pixels.len()
            );
        };
        converted_faces.push(convert_dxgi_surface(kind, width, height, slice)?);
    } else {
        // Compute per-face mip chain stride for D3D11 cubemap layout ([face0 mips][face1 mips]...).
        let levels = level_count.max(1);
        let mut face_chain_bytes = 0usize;
        for l in 0..levels {
            let mw = (width >> l).max(1);
            let mh = (height >> l).max(1);
            face_chain_bytes += dxgi_surface_bytes(dxgi_fmt, mw, mh).unwrap_or(0);
        }
        let stride = if raw_pixels.len() >= face_chain_bytes * 6 && face_chain_bytes >= mip0_bytes {
            face_chain_bytes
        } else if raw_pixels.len() >= mip0_bytes * 6 {
            mip0_bytes
        } else {
            bail!(
                "DXGI cubemap {width}x{height} fmt {dxgi_fmt} truncated: have {} bytes, need at least {}",
                raw_pixels.len(),
                mip0_bytes * 6
            );
        };
        for f in 0..6 {
            let start = f * stride;
            let slice = &raw_pixels[start..start + mip0_bytes];
            converted_faces.push(convert_dxgi_surface(kind, width, height, slice)?);
        }
    }

    iwi::write(&Raw {
        flags: 1,
        format: out_fmt,
        width,
        height,
        mips: vec![converted_faces],
    })
}

/// Decoded metadata for one IW6 `GfxImage`, keeping pixel decode lazy until opened.
enum Iw6ImagePayload {
    Inline(Vec<u8>),
    Streamed(StreamRecord),
}

struct Iw6ImageEntry {
    name: String,
    width: u32,
    height: u32,
    is_cube: bool,
    level_count: u8,
    dxgi_fmt: u32,
    iwi_size: u64,
    payload: Iw6ImagePayload,
}

struct Iw6ImageIndex {
    pak: PakStore,
    entries: Vec<Iw6ImageEntry>,
    by_name: HashMap<String, usize>,
}

/// Lazy image provider for Call of Duty: Ghosts (`iw6`, v565) zones + `imagefile*.pak` archives.
///
/// Walking zones captures `GfxImage` metadata (and inline bytes for non-streamed textures); `.pak`
/// slices and BC4/BC6H/BC7 decoding happen lazily on `Provider::read`.
pub struct Iw6ImageProvider {
    label: String,
    root: PathBuf,
    zones: Vec<PathBuf>,
    cache: OnceLock<Iw6ImageIndex>,
}

impl Iw6ImageProvider {
    pub fn new(label: impl Into<String>, root: PathBuf, zones: Vec<PathBuf>) -> Self {
        Self { label: label.into(), root, zones, cache: OnceLock::new() }
    }

    fn index(&self) -> &Iw6ImageIndex {
        self.cache.get_or_init(|| {
            let pak = PakStore::discover_prefix(&self.root, "imagefile");
            let mut entries = Vec::new();
            let mut seen = HashSet::new();
            for zpath in &self.zones {
                let Ok(z) = iw6::open(zpath) else { continue };
                collect_images_from_zone(&z, &pak, &mut seen, &mut entries);
            }
            let by_name = entries.iter().enumerate().map(|(i, e)| (e.name.clone(), i)).collect();
            Iw6ImageIndex { pak, entries, by_name }
        })
    }

    /// Decodes a named image directly to a GPU-ready [`crate::modeltex::TexImage`] (for per-map rendering).
    pub fn tex_image(&self, name: &str) -> Result<crate::modeltex::TexImage> {
        let key = name.strip_prefix(',').unwrap_or(name).to_ascii_lowercase();
        let idx = *self.index().by_name.get(&key).with_context(|| format!("IW6 image {name:?} not in zone"))?;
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

fn collect_images_from_zone(
    zone: &iw6::Zone,
    pak: &PakStore,
    seen: &mut HashSet<String>,
    out: &mut Vec<Iw6ImageEntry>,
) {
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| {
        if ty != ASSET_IMAGE {
            return;
        }
        let Some(name_ptr) = v.ptr(hdr.add(0x60)) else { return };
        let Some(raw_name) = v.cstr(name_ptr) else { return };
        if raw_name.is_empty() || raw_name.starts_with(',') {
            return;
        }
        let name = raw_name.to_ascii_lowercase();
        let dxgi_fmt = v.u32(hdr.add(0x18)).unwrap_or(0);
        if dxgi_format_info(dxgi_fmt).is_none() {
            return;
        }
        let map_type = v.u8(hdr.add(0x1c)).unwrap_or(MAPTYPE_2D);
        if map_type != MAPTYPE_2D && map_type != MAPTYPE_CUBE {
            return;
        }
        let is_cube = map_type == MAPTYPE_CUBE;
        let base_w = v.u16(hdr.add(0x2c)).unwrap_or(0) as u32;
        let base_h = v.u16(hdr.add(0x2e)).unwrap_or(0) as u32;
        let level_count = v.u8(hdr.add(0x34)).unwrap_or(1).max(1);
        let streamed = v.u8(hdr.add(0x35)).unwrap_or(0) != 0;

        if streamed {
            let Some(recs) = v.image_streams(id) else { return };
            // Pick the highest-resolution populated stream slice (indices 3 -> 0) whose pak exists.
            let mut picked = None;
            for k in (0..4usize).rev() {
                let rec = recs[k];
                if rec.offset_end > rec.offset && pak.files.contains_key(&(rec.pak_index as u32)) {
                    let sw = v.u16(hdr.add(0x40 + k * 8)).unwrap_or(0) as u32;
                    let sh = v.u16(hdr.add(0x40 + k * 8 + 2)).unwrap_or(0) as u32;
                    let w = if sw > 0 { sw } else { base_w };
                    let h = if sh > 0 { sh } else { base_h };
                    if w > 0 && h > 0 {
                        picked = Some((w, h, rec));
                        break;
                    }
                }
            }
            let Some((w, h, rec)) = picked else { return };
            let Ok((_, iwi_size)) = dxgi_to_iwi_header(w, h, is_cube, dxgi_fmt) else { return };
            if seen.insert(name.clone()) {
                out.push(Iw6ImageEntry {
                    name,
                    width: w,
                    height: h,
                    is_cube,
                    level_count: 1,
                    dxgi_fmt,
                    iwi_size: iwi_size as u64,
                    payload: Iw6ImagePayload::Streamed(rec),
                });
            }
        } else {
            if base_w == 0 || base_h == 0 {
                return;
            }
            let data_len = v.u32(hdr.add(0x24)).unwrap_or(0) as usize;
            let Some(px_ptr) = v.ptr(hdr.add(0x38)).filter(|p| !p.is_null()) else { return };
            let Some(px) = v.bytes(px_ptr, data_len) else { return };
            let Ok((_, iwi_size)) = dxgi_to_iwi_header(base_w, base_h, is_cube, dxgi_fmt) else { return };
            if seen.insert(name.clone()) {
                out.push(Iw6ImageEntry {
                    name,
                    width: base_w,
                    height: base_h,
                    is_cube,
                    level_count,
                    dxgi_fmt,
                    iwi_size: iwi_size as u64,
                    payload: Iw6ImagePayload::Inline(px.to_vec()),
                });
            }
        }
    };
    let _ = iw6_walk::walk_with(zone, Some(&mut hook));
}

impl Provider for Iw6ImageProvider {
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
        let e = self.index().entries.get(idx).context("no such IW6 image")?;
        let (mut head, _) = dxgi_to_iwi_header(e.width, e.height, e.is_cube, e.dxgi_fmt)?;
        head.truncate(n);
        Ok(head)
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let idx: usize = key.parse()?;
        let index = self.index();
        let e = index.entries.get(idx).context("no such IW6 image")?;
        match &e.payload {
            Iw6ImagePayload::Inline(raw) => {
                dxgi_top_mip_to_iwi(e.width, e.height, e.is_cube, e.level_count as usize, e.dxgi_fmt, raw)
            }
            Iw6ImagePayload::Streamed(rec) => {
                let len = rec.offset_end.saturating_sub(rec.offset) as usize;
                let raw = index.pak.read_slice(rec.pak_index as u32, rec.offset, len, None)?;
                dxgi_top_mip_to_iwi(e.width, e.height, e.is_cube, 1, e.dxgi_fmt, &raw)
            }
        }
    }
}

// =================================================================================================================
// Materials
// =================================================================================================================

pub(crate) fn read_iw6_material(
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

    if let Some(ts_id) = v.asset_id_at_slot(hdr.add(0x1d0)) {
        if let Some(ts) = techsets.get(&ts_id) {
            mat.techset = Some(ts.trim_start_matches(',').to_string());
        }
    }

    // Render state from GfxStateBits table (+0x1e8, stride 28 bytes, loadBits[0..2] at +0x00..+0x08)
    let sb_count = v.u8(hdr.add(0x1c6)).unwrap_or(0) as usize;
    let sb_table = v.ptr(hdr.add(0x1e8)).unwrap_or(Addr::NULL);
    if sb_count > 0 && !sb_table.is_null() {
        let sort_key = v.u8(hdr.add(0x09)).unwrap_or(0);
        let picked = [9usize, 4, 5, 6, 2, 3]
            .into_iter()
            .chain(0..64)
            .find_map(|slot| {
                let idx = v.u8(hdr.add(0x28 + slot))? as usize;
                (idx != 255 && idx < sb_count).then_some((slot, idx))
            });
        if let Some((slot, idx)) = picked {
            let at = sb_table.add(idx * 28);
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

    // Constants (+0x1c5 count, +0x1e0 table, stride 32: u32 hash, char[12] name, f32[4] literal)
    let c_count = v.u8(hdr.add(0x1c5)).unwrap_or(0) as usize;
    let c_table = v.ptr(hdr.add(0x1e0)).unwrap_or(Addr::NULL);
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

    // Textures (+0x1c4 count, +0x1d8 table, stride 16: +0x00 hash, +0x06 sampler, +0x07 semantic, +0x08 image)
    let mut textures = Vec::new();
    let tex_count = v.u8(hdr.add(0x1c4)).unwrap_or(0) as usize;
    let tex_table = v.ptr(hdr.add(0x1d8)).unwrap_or(Addr::NULL);
    if tex_count > 0 && !tex_table.is_null() {
        for i in 0..tex_count {
            let row = tex_table.add(i * 16);
            let hash = v.u32(row).unwrap_or(0);
            let sampler = v.u8(row.add(6)).unwrap_or(0);
            let sem = v.u8(row.add(7)).unwrap_or(0);
            let img_id = if sem == 11 {
                v.ptr(row.add(8)).and_then(|w| v.asset_id_at_slot(w.add(0x40)))
            } else {
                v.asset_id_at_slot(row.add(8))
            };
            let img = img_id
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
                SEMANTIC_COLOR => {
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
                SEMANTIC_NORMAL => {
                    if mat.textures.normal.is_none() {
                        mat.textures.normal = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                SEMANTIC_SPECULAR => {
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

/// Reads every `Material` of an IW6 (Ghosts) fastfile for the Materials tab.
pub fn read_iw6_materials(path: &Path) -> Result<Vec<crate::modelindex::Material>> {
    let zone = iw6::open(path)?;
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut out = Vec::new();
    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x60)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, textures)) = read_iw6_material(v, hdr, &images, &techsets) {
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
    let _ = iw6_walk::walk_with(&zone, Some(&mut hook));
    Ok(out)
}

// =================================================================================================================
// Sounds (inline LoadedSound + streamed soundfile*.pak FLAC)
// =================================================================================================================

fn parse_flac_streaminfo(data: &[u8]) -> Option<(u32, u16, u16)> {
    if data.len() < 26 || &data[0..4] != b"fLaC" {
        return None;
    }
    if (data[4] & 0x7F) != 0 {
        return None;
    }
    let bits = u64::from_be_bytes(data[18..26].try_into().ok()?);
    let rate = (bits >> 44) as u32;
    let channels = (((bits >> 41) & 7) + 1) as u16;
    let bps = (((bits >> 36) & 31) + 1) as u16;
    (rate > 0 && channels > 0).then_some((rate, channels, bps))
}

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

/// Reads every inline `LoadedSound` (PCM/ADPCM/FLAC) and `soundfile*.pak` streamed FLAC sound
/// referenced by a Call of Duty: Ghosts (`iw6`, v565) fastfile.
pub fn read_iw6_sounds(path: &Path) -> Result<Vec<crate::sound::Sound>> {
    let zone = iw6::open(path)?;
    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let root = find_game_root_for_zone(path);
    let paks = PakStore::discover_prefix(&root, "soundfile");
    let eng_paks = PakStore::discover_prefix(&root, "eng_soundfile");

    let mut out = Vec::new();
    let mut seen_streamed: HashSet<(bool, u16, u64, u64)> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_LOADED_SOUND => {
            let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) else { return };
            let clean = name.trim_start_matches(',').to_string();
            if clean.is_empty() || name.starts_with(',') {
                return;
            }
            let Some(raw) = v.loaded_sound_bytes(id) else { return };
            if raw.is_empty() {
                return;
            }
            // XA2Sound at +0x08 -> RiffAudioInfo at +0x18:
            //   +0x00 sampleRate (u32), +0x10 channels (u16), +0x12 numBits (u16), +0x14 blockAlign (u16), +0x16 format (u8)
            let info = hdr.add(0x18);
            let mut rate = v.u32(info).unwrap_or(44100).max(8000);
            let mut channels = v.u16(info.add(0x10)).unwrap_or(1).max(1);
            let mut bits = v.u16(info.add(0x12)).unwrap_or(16);
            let block_align = v.u16(info.add(0x14)).unwrap_or(0);
            let raw_fmt = v.u8(info.add(0x16)).unwrap_or(0);
            let format = if raw.starts_with(b"fLaC") || raw_fmt == 5 {
                if let Some((fr, fc, fb)) = parse_flac_streaminfo(raw) {
                    rate = fr;
                    channels = fc;
                    bits = fb;
                }
                crate::sab::CODEC_FLAC
            } else {
                match raw_fmt {
                    0 | 1 => crate::sound::FORMAT_PCM,
                    2 | 4 => crate::sound::FORMAT_MS_ADPCM,
                    _ => crate::sound::FORMAT_PCM,
                }
            };
            if seen_names.insert(clean.to_ascii_lowercase()) {
                out.push(crate::sound::Sound {
                    name: clean,
                    zone: zname.clone(),
                    format,
                    channels,
                    rate,
                    bits,
                    block_align,
                    data: raw.to_vec(),
                });
            }
        }
        ASSET_SOUND => {
            let list_name = v.ptr(hdr).and_then(|p| v.cstr(p)).unwrap_or_default();
            let head = v.ptr(hdr.add(0x08)).unwrap_or(Addr::NULL);
            let cnt = v.u32(hdr.add(0x10)).unwrap_or(0).min(256) as usize;
            if head.is_null() || cnt == 0 {
                return;
            }
            for i in 0..cnt {
                let a = head.add(i * 200);
                let Some(sf) = v.ptr(a.add(0x28)).filter(|p| !p.is_null()) else { continue };
                let sft = v.u8(sf).unwrap_or(0);
                if sft != 2 && sft != 3 {
                    continue;
                }
                let is_loc = v.u16(sf.add(0x08)).unwrap_or(0) != 0;
                let file_idx = v.u16(sf.add(0x0a)).unwrap_or(0);
                if file_idx == 0 {
                    continue;
                }
                let off = v.u64(sf.add(0x10)).unwrap_or(0);
                let len = v.u64(sf.add(0x18)).unwrap_or(0);
                if len < 32 || len > 64 * 1024 * 1024 {
                    continue;
                }
                if !seen_streamed.insert((is_loc, file_idx, off, len)) {
                    continue;
                }
                let store = if is_loc && eng_paks.files.contains_key(&(file_idx as u32)) {
                    &eng_paks
                } else {
                    &paks
                };
                let Ok(data) = store.read_slice(file_idx as u32, off, len as usize, None) else { continue };
                let alias_name = v
                    .ptr(a)
                    .and_then(|p| v.cstr(p))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| list_name.clone());
                if alias_name.is_empty() {
                    continue;
                }
                let snd_name = if cnt > 1 { format!("{alias_name}_{i}") } else { alias_name };
                let (format, rate, channels, bits) = if let Some((fr, fc, fb)) = parse_flac_streaminfo(&data) {
                    (crate::sab::CODEC_FLAC, fr, fc, fb)
                } else {
                    (crate::sound::FORMAT_PCM, 44100, 1, 16)
                };
                if seen_names.insert(snd_name.to_ascii_lowercase()) {
                    out.push(crate::sound::Sound {
                        name: snd_name,
                        zone: zname.clone(),
                        format,
                        channels,
                        rate,
                        bits,
                        block_align: 0,
                        data,
                    });
                }
            }
        }
        _ => {}
    };
    let _ = iw6_walk::walk_with(&zone, Some(&mut hook));
    Ok(out)
}

// =================================================================================================================
// Data tab records (Localize, RawFile, ScriptFile, LuaFile, StringTable, SchemaWeapon)
// =================================================================================================================

/// Reads localized strings, rawfiles, scripts, lua files, string tables, and weapon stats from an IW6 zone.
pub fn read_iw6_zone_data(path: &Path, zone_name: &str) -> Result<(Vec<DataRec>, Vec<SchemaWeapon>)> {
    let zone = iw6::open(path)?;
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
                if let Some(x) = v.i32(wd.add(0x94)) { stats.push(("weapType", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0x98)) { stats.push(("weapClass", x.to_string())); }
                if let Some(x) = v.i32(wd.add(0xa4)) { stats.push(("fireType", x.to_string())); }
            }
            if let Some(x) = v.i32(hdr.add(0x9c)) { stats.push(("iClipSize", x.to_string())); }
            if let Some(x) = v.i32(hdr.add(0xa4)) { stats.push(("iFireTime", x.to_string())); }
            if let Some(x) = v.i32(hdr.add(0x94)) { stats.push(("iAdsTransInTime", x.to_string())); }
            if let Some(x) = v.f32(hdr.add(0x90)).filter(|f| f.is_finite()) {
                stats.push(("fAdsZoomFov", format!("{x}")));
            }
            if let Some(x) = v.i32(hdr.add(0xf8)) { stats.push(("iMaxAmmo", x.to_string())); }
            weapons.push(SchemaWeapon {
                name,
                display,
                zone: zone_name.to_string(),
                game: "iw6",
                stats,
            });
        }
        _ => {}
    };
    let _ = iw6_walk::walk_with(&zone, Some(&mut hook));
    Ok((recs, weapons))
}

// =================================================================================================================
// Models (XModel + XModelSurfs), Animations (XAnimParts), Sound Aliases, and Weapons
// =================================================================================================================

fn decode_iw6_vertices(raw: &[u8]) -> Vec<Vertex> {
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
        out.push(Vertex { pos, normal, tangent, binormal_sign: f(12), uv, color });
    }
    out
}

fn decode_iw6_skin_weights(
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

pub(crate) fn read_iw6_xsurface(v: &View<'_>, s: Addr, name: String, mat_slot: usize) -> Option<Part> {
    let vert_count = v.u16(s.add(0x02))? as usize;
    let tri_count = v.u16(s.add(0x04))? as usize;
    let rigid_count = v.u8(s.add(0x06))? as usize;
    let verts_ptr = v.ptr(s.add(0x18))?;
    let tris_ptr = v.ptr(s.add(0x20))?;
    if vert_count == 0 || tri_count == 0 || verts_ptr.is_null() || tris_ptr.is_null() {
        return None;
    }

    let vbytes = v.bytes(verts_ptr, vert_count * 32)?;
    let vertices = decode_iw6_vertices(vbytes);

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
    let rigid_ptr = v.ptr(s.add(0x40)).unwrap_or(Addr::NULL);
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
    let blend_words: usize = blend_counts.iter().enumerate().map(|(k, &c)| c as usize * (2 * k + 1)).sum();
    let mut blend = Vec::new();
    let blend_ptr = v.ptr(s.add(0x48)).unwrap_or(Addr::NULL);
    if blend_words > 0 && !blend_ptr.is_null() {
        if let Some(bbytes) = v.bytes(blend_ptr, blend_words * 2) {
            blend = bbytes.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
        }
    }

    let weights = decode_iw6_skin_weights(vertices.len(), &rigid, &blend_counts, &blend);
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

pub(crate) fn read_iw6_xmodelsurfs(v: &View<'_>, hdr: Addr) -> Vec<Part> {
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
        if let Some(p) = read_iw6_xsurface(v, surfs_ptr.add(k * 0xe8), format!("{name}_{k}"), k) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn read_iw6_xmodel(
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
    let num_bones = v.u8(hdr.add(0x08))? as usize;
    let num_roots = v.u8(hdr.add(0x09))? as usize;
    let num_surfs = v.u8(hdr.add(0x0a))? as usize;
    let strings = v.script_strings();

    let mut model = ExtractedModel { name: name.clone(), zone: zone.to_string(), ..Default::default() };

    let names = v.ptr(hdr.add(0x30)).unwrap_or(Addr::NULL);
    let parents = v.ptr(hdr.add(0x38)).unwrap_or(Addr::NULL);
    let quats = v.ptr(hdr.add(0x40)).unwrap_or(Addr::NULL);
    let trans = v.ptr(hdr.add(0x48)).unwrap_or(Addr::NULL);
    let base = v.ptr(hdr.add(0x58)).unwrap_or(Addr::NULL);
    if num_bones > 0 && !names.is_null() && !base.is_null() {
        for b in 0..num_bones {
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
                if p >= 0 && (p as usize) < num_bones { p } else { -1 }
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

    let handles = v.ptr(hdr.add(0x68)).unwrap_or(Addr::NULL);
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

    let num_lods = (v.u8(hdr.add(0x1f1)).unwrap_or(0) as usize).min(6);
    for l in 0..num_lods {
        let lod = hdr.add(0x70 + l * 64);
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

fn read_iw6_xanim(v: &View<'_>, hdr: Addr) -> Option<RawAnim> {
    let name = v.ptr(hdr).and_then(|p| v.cstr(p))?;
    if name.is_empty() || name.starts_with(',') {
        return None;
    }
    let data_byte_cnt = v.u16(hdr.add(0x08))? as usize;
    let data_short_cnt = v.u16(hdr.add(0x0a))? as usize;
    let data_int_cnt = v.u16(hdr.add(0x0c))? as usize;
    let rnd_byte_cnt = v.u16(hdr.add(0x0e))? as usize;
    let num_frames = v.u16(hdr.add(0x12))?;
    let flags = v.u8(hdr.add(0x14))?;
    let bone_counts: Vec<u8> = (0..10).map(|i| v.u8(hdr.add(0x15 + i))).collect::<Option<_>>()?;
    let notify_count = v.u8(hdr.add(0x1f))? as usize;
    let asset_type = v.u8(hdr.add(0x20))?;
    let rnd_short_cnt = v.u32(hdr.add(0x24))? as usize;
    let index_count = v.u32(hdr.add(0x28))? as usize;
    let framerate = v.f32(hdr.add(0x2c))?;

    let mut header = vec![0u8; 88];
    header[14..16].copy_from_slice(&num_frames.to_le_bytes());
    header[16] = flags & 1;
    header[17..27].copy_from_slice(&bone_counts);
    header[28] = asset_type;
    header[40..44].copy_from_slice(&framerate.to_le_bytes());
    let total = bone_counts[9] as usize;

    let strings = v.script_strings();
    let names_ptr = v.ptr(hdr.add(0x38)).unwrap_or(Addr::NULL);
    let mut bone_names = Vec::with_capacity(total);
    for i in 0..total {
        let s = if names_ptr.is_null() { 0 } else { v.u32(names_ptr.add(4 * i))? as usize };
        bone_names.push(strings.get(s).and_then(|o| o.clone()).unwrap_or_default());
    }

    let mut notifies = Vec::with_capacity(notify_count);
    let notify_ptr = v.ptr(hdr.add(0x78)).unwrap_or(Addr::NULL);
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
    let idx_ptr = v.ptr(hdr.add(0x70)).unwrap_or(Addr::NULL);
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
        data_byte: array(0x40, data_byte_cnt, 1)?,
        data_short: le16(array(0x48, data_short_cnt, 2)?),
        data_int: array(0x50, data_int_cnt, 4)?
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        random_short: le16(array(0x58, rnd_short_cnt, 2)?),
        random_byte: array(0x60, rnd_byte_cnt, 1)?,
        indices,
        delta: [None, None, None],
    };

    let delta_ptr = v.ptr(hdr.add(0x80)).unwrap_or(Addr::NULL);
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
            let u = t.add(8); // u is at +0x08 in all three 64-bit delta structs
            let mut d = RawDelta { header: dheader, ..Default::default() };
            if size == 0 {
                d.constant = v.bytes(u, [12, 4, 8][i])?.to_vec();
            } else {
                let count = size + 1;
                if i == 0 {
                    // XAnimPartTransFrames: +0x00 mins[3], +0x0c size[3], +0x18 frames*, +0x20 indices
                    d.frames = v.bytes(u, 24)?.to_vec();
                    d.indices = v.bytes(u.add(0x20), count * width)?.to_vec();
                    let fptr = v.ptr(u.add(0x18)).unwrap_or(Addr::NULL);
                    if !fptr.is_null() {
                        let stride = if d.header[2] != 0 { 3 } else { 6 };
                        d.data = v.bytes(fptr, count * stride)?.to_vec();
                    }
                } else {
                    // XAnimDeltaPartQuatDataFrames(2): +0x00 frames*, +0x08 indices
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

fn read_iw6_weapon(
    v: &View<'_>,
    hdr: Addr,
    zone: &str,
    models: &HashMap<u32, String>,
    anims: &HashMap<u32, String>,
    materials: &HashMap<u32, String>,
    effects: &HashMap<u32, String>,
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
        game: "iw6".to_string(),
        ..Default::default()
    };

    // Viewmodels (WeaponDef.gunXModel at +0x08, array of 64 XModel*)
    if let Some(arr) = v.ptr(wd.add(0x08)).filter(|p| !p.is_null()) {
        for i in 0..64usize {
            if let Some(id) = v.asset_id_at_slot(arr.add(8 * i)) {
                if let Some(n) = models.get(&id) {
                    push_unique(&mut b.viewmodels, n.clone());
                }
            }
        }
    }
    // Worldmodels (WeaponDef.worldModel at +0x2a8 in IW6 -> check +0x2a8 or stowOffsetModel +0xa90)
    if let Some(id) = v.asset_id_at_slot(wd.add(0x10)) {
        if let Some(n) = models.get(&id) {
            b.hand_model = Some(n.trim_start_matches(',').to_string());
        }
    }
    if let Some(id) = v.asset_id_at_slot(wd.add(0x18)) {
        if let Some(n) = models.get(&id) {
            push_unique(&mut b.worldmodels, n.clone());
        }
    }
    if let Some(id) = v.asset_id_at_slot(wd.add(0x20)) {
        if let Some(n) = models.get(&id) {
            push_unique(&mut b.viewmodels, n.clone());
        }
    }
    if let Some(arr) = v.ptr(wd.add(0x2d0)).filter(|p| !p.is_null()) {
        for i in 0..64usize {
            if let Some(id) = v.asset_id_at_slot(arr.add(8 * i)) {
                if let Some(n) = models.get(&id) {
                    push_unique(&mut b.worldmodels, n.clone());
                }
            }
        }
    }

    // Animations (WeaponCompleteDef.szXAnims at +0x38, array of 124 XAnimParts*)
    if let Some(arr) = v.ptr(hdr.add(0x38)).filter(|p| !p.is_null()) {
        for i in 0..124usize {
            if let Some(id) = v.asset_id_at_slot(arr.add(8 * i)) {
                if let Some(aname) = anims.get(&id) {
                    let clean = aname.trim_start_matches(',').to_string();
                    if !clean.is_empty() {
                        b.anims.push(WeaponSlotAnim { slot: format!("anim_{i}"), anim_name: clean });
                    }
                }
            }
        }
    }

    // Hide tags (WeaponCompleteDef.hideTags at +0x18, 32 u32 script strings)
    if let Some(arr) = v.ptr(hdr.add(0x18)).filter(|p| !p.is_null()) {
        for i in 0..32usize {
            let Some(idx) = v.u32(arr.add(4 * i)) else { break };
            if idx != 0 {
                if let Some(tag) = strings.get(idx as usize).and_then(|o| o.clone()).filter(|s| !s.is_empty()) {
                    push_unique(&mut b.hide_tags, tag);
                }
            }
        }
    }

    // Effects
    for (role, off) in [
        ("viewFlashEffect", 0xb8usize),
        ("worldFlashEffect", 0xc0),
        ("viewFlashADSEffect", 0xc8),
        ("viewShellEjectEffect", 0x260),
        ("worldShellEjectEffect", 0x268),
    ] {
        if let Some(id) = v.asset_id_at_slot(wd.add(off)) {
            if let Some(fx) = effects.get(&id) {
                push_role_unique(&mut b.effects, role, fx.clone());
            }
        }
    }

    // Sound aliases (in IW6 WeaponDef these are snd_alias_list_name: pointer to pointer to string)
    let rd_snd_name = |slot: Addr| -> Option<String> {
        let p = v.ptr(slot).filter(|p| !p.is_null())?;
        v.ptr(p).and_then(|sp| v.cstr(sp)).filter(|s| !s.is_empty())
    };
    for (role, off) in [
        ("pickupSound", 0xd0usize),
        ("fireSound", 0x108),
        ("fireSoundPlayer", 0x110),
        ("fireLoopSound", 0x120),
        ("fireLastSound", 0x140),
        ("emptyFireSound", 0x150),
        ("meleeSwipeSound", 0x160),
        ("rechamberSound", 0x180),
        ("reloadSound", 0x190),
        ("reloadSoundPlayer", 0x198),
        ("reloadEmptySound", 0x1a0),
        ("reloadEmptySoundPlayer", 0x1a8),
        ("raiseSound", 0x210),
        ("firstRaiseSound", 0x220),
        ("putawaySound", 0x230),
    ] {
        if let Some(s) = rd_snd_name(wd.add(off)) {
            push_role_unique(&mut b.sound_aliases, role, s);
        }
    }

    // Materials
    for (role, base, off) in [
        ("reticleCenter", wd, 0x288usize),
        ("reticleSide", wd, 0x290),
        ("killIcon", hdr, 0xd8),
        ("dpadIcon", hdr, 0xe0),
    ] {
        if let Some(id) = v.asset_id_at_slot(base.add(off)) {
            if let Some(mn) = materials.get(&id) {
                push_role_unique(&mut b.materials, role, mn.clone());
            }
        }
    }

    Some(b)
}

/// Reads models, animations, sound aliases, and weapons from a Call of Duty: Ghosts (`iw6`, v565) fastfile.
pub fn read_iw6_zone(path: &Path) -> Result<ZoneAssets> {
    let zone = iw6::open(path)?;
    let zone_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    let mut out = ZoneAssets::default();
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut materials: HashMap<u32, ExportMaterial> = HashMap::new();
    let mut material_names: HashMap<u32, String> = HashMap::new();
    let mut xmodelsurfs: HashMap<u32, Vec<Part>> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut anim_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();
    let mut loaded_sounds: HashMap<u32, String> = HashMap::new();

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x60)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, _)) = read_iw6_material(v, hdr, &images, &techsets) {
                material_names.insert(id, m.name.clone());
                materials.insert(id, m);
            }
        }
        ASSET_FX => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                effect_names.insert(id, n);
            }
        }
        ASSET_LOADED_SOUND => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                loaded_sounds.insert(id, n);
            }
        }
        ASSET_XMODELSURFS => {
            let parts = read_iw6_xmodelsurfs(v, hdr);
            xmodelsurfs.insert(id, parts);
        }
        ASSET_XMODEL => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                model_names.insert(id, n);
            }
            if let Some(m) = read_iw6_xmodel(v, hdr, &zone_name, &materials, &xmodelsurfs) {
                out.models.push(m);
            }
        }
        ASSET_XANIMPARTS => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                anim_names.insert(id, n);
            }
            if let Some(raw_anim) = read_iw6_xanim(v, hdr) {
                let bone_count = raw_anim.bone_names.len();
                let name = raw_anim.name.clone();
                let anim = raw_anim.decode().map_err(|e| format!("{e:#}"));
                out.anims.push(ExtractedAnim { name, zone: zone_name.clone(), bone_count, anim });
            }
        }
        ASSET_SOUND => {
            let list_name = v.ptr(hdr).and_then(|p| v.cstr(p));
            let head = v.ptr(hdr.add(0x08)).unwrap_or(Addr::NULL);
            let cnt = v.u32(hdr.add(0x10)).unwrap_or(0).min(256) as usize;
            if !head.is_null() && cnt > 0 {
                for i in 0..cnt {
                    let a = head.add(i * 200);
                    let Some(alias_name) = v
                        .ptr(a)
                        .and_then(|p| v.cstr(p))
                        .filter(|s| !s.is_empty())
                        .or_else(|| list_name.clone())
                    else {
                        continue;
                    };
                    let mut sound_file = String::new();
                    let mut is_streamed = false;
                    if let Some(sf) = v.ptr(a.add(0x28)).filter(|p| !p.is_null()) {
                        let sft = v.u8(sf).unwrap_or(0);
                        if sft == 1 {
                            if let Some(sid) = v.asset_id_at_slot(sf.add(0x08)) {
                                if let Some(n) = loaded_sounds.get(&sid) {
                                    sound_file = n.trim_start_matches(',').to_string();
                                }
                            }
                        } else if sft == 2 || sft == 3 {
                            is_streamed = true;
                            let fidx = v.u16(sf.add(0x0a)).unwrap_or(0);
                            if fidx > 0 {
                                sound_file = format!("soundfile{fidx}.pak");
                            }
                        }
                    }
                    out.sound_aliases.push(SoundAliasDef {
                        alias_name,
                        sound_file,
                        is_streamed,
                        vol_min: v.f32(a.add(0x34)).unwrap_or(1.0),
                        vol_max: v.f32(a.add(0x38)).unwrap_or(1.0),
                        pitch_min: v.f32(a.add(0x40)).unwrap_or(1.0),
                        pitch_max: v.f32(a.add(0x44)).unwrap_or(1.0),
                        dist_min: v.f32(a.add(0x48)).unwrap_or(100.0),
                        dist_max: v.f32(a.add(0x4c)).unwrap_or(1000.0),
                        looping: v.u32(a.add(0x54)).unwrap_or(0) & 1 != 0,
                        secondary_alias: v.ptr(a.add(0x10)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
                        zone: zone_name.clone(),
                    });
                }
            }
        }
        ASSET_WEAPON => {
            if let Some(w) = read_iw6_weapon(
                v,
                hdr,
                &zone_name,
                &model_names,
                &anim_names,
                &material_names,
                &effect_names,
            ) {
                out.weapons.push(w);
            }
        }
        _ => {}
    };
    let rep = iw6_walk::walk_with(&zone, Some(&mut hook));
    if let Some(fail) = rep.failure {
        out.walk_failure = Some(format!(
            "asset {} ({}) at {:#x}: {}",
            fail.asset_index,
            iw6_walk::asset_type_name(fail.ty),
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
    fn decodes_real_iw6_inline_and_pak_images() {
        let root = Path::new(r"d:\Games\ghosts_game_files");
        let zone_path = root.join(r"zone\code_nvidia.ff");
        if !zone_path.is_file() {
            return;
        }
        let prov = Iw6ImageProvider::new("iw6 test", root.to_path_buf(), vec![zone_path]);
        let list = prov.list().expect("list");
        assert!(!list.is_empty(), "expected IW6 images in code_nvidia.ff");

        let mut inline_ok = 0usize;
        let mut streamed_ok = 0usize;
        for (i, item) in list.iter().enumerate() {
            let head_bytes = prov.read_head(&item.key, iwi::MAX_HEADER_LEN).expect(&item.name);
            let head = iwi::Header::parse(&head_bytes).expect(&item.name);
            let full = prov.read(&item.key).unwrap_or_else(|e| panic!("read {} failed: {e:#}", item.name));
            assert_eq!(full.len() as u64, item.size, "size mismatch for {}", item.name);
            let parsed = iwi::Header::parse(&full).expect(&item.name);
            assert_eq!(parsed.width, head.width);
            assert_eq!(parsed.height, head.height);
            assert_eq!(parsed.format, head.format);
            let lvl = iwi::decode_level(&full, &parsed, 0).unwrap_or_else(|e| panic!("decode {} failed: {e:#}", item.name));
            assert_eq!(lvl.faces[0].len(), (parsed.width * parsed.height * 4) as usize);
            match &prov.index().entries[i].payload {
                Iw6ImagePayload::Inline(_) => inline_ok += 1,
                Iw6ImagePayload::Streamed(_) => streamed_ok += 1,
            }
        }
        eprintln!("IW6 code_nvidia.ff images decoded OK: {inline_ok} inline, {streamed_ok} streamed from imagefile*.pak");
        assert!(inline_ok > 0, "expected inline images");
        assert!(streamed_ok > 0, "expected streamed .pak images");
    }

    #[test]
    fn reads_real_iw6_materials_sounds_and_data() {
        let root = Path::new(r"d:\Games\ghosts_game_files");
        let nvidia = root.join(r"zone\code_nvidia.ff");
        let eng = root.join(r"zone\english\eng_common_mp.ff");
        let common = root.join(r"zone\common_mp.ff");
        if !nvidia.is_file() || !eng.is_file() || !common.is_file() {
            return;
        }
        let mats = read_iw6_materials(&nvidia).expect("materials");
        assert!(!mats.is_empty(), "expected materials in code_nvidia.ff");
        let with_tex = mats.iter().filter(|m| m.textures.iter().any(|t| t.image.is_some())).count();
        assert!(with_tex > 0, "expected materials with resolved images");

        let (recs, _weaps) = read_iw6_zone_data(&eng, "eng_common_mp.ff").expect("data");
        assert!(recs.len() > 50, "expected localize/stringtable/rawfile data in eng_common_mp.ff");

        let snds = read_iw6_sounds(&common).expect("sounds");
        assert!(!snds.is_empty(), "expected sounds in common_mp.ff");
        let decoded = snds.iter().take(10).filter(|s| s.pcm16().is_some()).count();
        eprintln!(
            "IW6 data/mats/sounds OK: {} mats ({} w/ tex), {} data recs, {} sounds ({}/10 decoded to PCM16)",
            mats.len(),
            with_tex,
            recs.len(),
            snds.len(),
            decoded
        );
        assert!(decoded > 0, "expected IW6 sounds to decode to PCM16");
    }

    #[test]
    fn reads_real_iw6_models_anims_and_weapons() {
        let common = Path::new(r"d:\Games\ghosts_game_files\zone\common_mp.ff");
        if !common.is_file() {
            return;
        }
        let assets = read_iw6_zone(common).expect("read_iw6_zone");
        assert!(assets.walk_failure.is_none(), "walk failure: {:?}", assets.walk_failure);
        let models_with_geo = assets.models.iter().filter(|m| m.lods.iter().any(|l| !l.parts.is_empty())).count();
        let anims_ok = assets.anims.iter().filter(|a| a.anim.is_ok()).count();
        eprintln!(
            "IW6 common_mp.ff assets OK: {} models ({} w/ geo), {} anims ({} decoded), {} sound aliases, {} weapons",
            assets.models.len(),
            models_with_geo,
            assets.anims.len(),
            anims_ok,
            assets.sound_aliases.len(),
            assets.weapons.len()
        );
        assert!(models_with_geo > 10, "expected >10 models with geometry");
        assert!(anims_ok > 10, "expected >10 decoded animations");
        assert!(!assets.sound_aliases.is_empty(), "expected sound aliases");
        assert!(!assets.weapons.is_empty(), "expected weapons");
    }
}
