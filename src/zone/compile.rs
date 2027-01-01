//! CoDOL 3.19 (`VERSION_319`, v461) standalone binary asset serializers.
//!
//! Emits byte-exact v461 asset streams compatible with [`super::writer::ZoneBuilder::new_empty`]
//! and [`super::replay::Replay`] for `r1xo` `mod.ff` and custom usermap compilation.
//!
//! Tier-1 assets (this module):
//! - `RawFile` (type 36: `.gsc`, `.csc`, `.vision`, `.cfg`, `.menu`)
//! - `LocalizeEntry` (type 27: `.str` localized strings)
//! - `StringTable` (type 37: `.csv` tables)
//! - `GfxImage` (type 10: inline or streamed IWI v9 from `.iwi`, `.dds`, or `.png`)
//! - `MaterialTechniqueSet` (type 9: v461 212-byte named stock reference)
//! - `Material` (type 5: v461 104-byte header, `GfxStateBits`, constants, texture slots)
//! - `AddonMapEnts` (type 42: v461 52-byte header) & `NetConstStrings` (type 44)

use super::replay::{INLINE, INSERT};
use crate::iwi;
use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write;

// CoDOL 3.19 (v461) XAssetType numeric IDs.
pub const TYPE_XANIM: u32 = 2;
pub const TYPE_XMODELSURFS: u32 = 3;
pub const TYPE_XMODEL: u32 = 4;
pub const TYPE_MATERIAL: u32 = 5;
pub const TYPE_TECHSET: u32 = 9;
pub const TYPE_IMAGE: u32 = 10;
pub const TYPE_SOUND_ALIAS: u32 = 11;
pub const TYPE_SOUND_CURVE: u32 = 12;
pub const TYPE_LOADED_SOUND: u32 = 13;
pub const TYPE_CLIPMAP: u32 = 15;
pub const TYPE_COMWORLD: u32 = 16;
pub const TYPE_GAMEWORLD_MP: u32 = 18;
pub const TYPE_MAP_ENTS: u32 = 19;
pub const TYPE_FXWORLD: u32 = 20;
pub const TYPE_GFXWORLD: u32 = 21;
pub const TYPE_LOCALIZE: u32 = 27;
pub const TYPE_WEAPON: u32 = 28;
pub const TYPE_FX: u32 = 30;
pub const TYPE_RAWFILE: u32 = 36;
pub const TYPE_STRINGTABLE: u32 = 37;
pub const TYPE_ADDON_MAP_ENTS: u32 = 42;
pub const TYPE_WEAPON_ATTACHMENT: u32 = 43;
pub const TYPE_NET_CONST_STRINGS: u32 = 44;

/// Placeholder word written into asset streams before [`super::writer::ZoneBuilder::build_standalone`]
/// patches it to a real block-3 address. Must not be `0`, `INLINE`, or `INSERT`.
pub const PLACEHOLDER_PTR: u32 = 0x3000_0001;

/// Fixed-size little-endian header builder with bounds-checked writes.
pub struct Hdr(pub Vec<u8>);

impl Hdr {
    #[must_use]
    pub fn new(size: usize) -> Self {
        Self(vec![0u8; size])
    }

    pub fn u8(&mut self, off: usize, v: u8) {
        if let Some(slot) = self.0.get_mut(off) {
            *slot = v;
        }
    }

    pub fn u16(&mut self, off: usize, v: u16) {
        if let Some(dst) = self.0.get_mut(off..off + 2) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
    }

    pub fn u32(&mut self, off: usize, v: u32) {
        if let Some(dst) = self.0.get_mut(off..off + 4) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
    }

    pub fn f32(&mut self, off: usize, v: f32) {
        self.u32(off, v.to_bits());
    }

    pub fn raw(&mut self, off: usize, bytes: &[u8]) {
        if let Some(dst) = self.0.get_mut(off..off + bytes.len()) {
            dst.copy_from_slice(bytes);
        }
    }
}

/// Helper to push NUL-terminated strings and little-endian primitives into an asset stream.
pub fn push_cstr(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

/// CoD `StringTable_HashString` (lowercase ASCII polynomial hash, base 31).
#[must_use]
pub fn string_table_hash(s: &str) -> u32 {
    let mut hash = 0u32;
    for b in s.bytes() {
        let c = b.to_ascii_lowercase();
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(c));
    }
    hash
}

/// CoD `R_HashString` (DJB-style hash used for material texture & constant names).
#[must_use]
pub fn r_hash_string(s: &str) -> u32 {
    let mut hash = 0u32;
    for b in s.bytes() {
        let c = b.to_ascii_lowercase();
        hash = u32::from(c) ^ hash.wrapping_mul(33);
    }
    hash
}

/// Compiles a `RawFile` (type 36) asset payload for CoDOL 3.19.
///
/// When `compress` is `true` and `data` is non-empty, the payload is zlib-compressed; otherwise
/// it is stored uncompressed with a trailing NUL terminator (`len + 1` bytes).
pub fn compile_rawfile(name: &str, data: &[u8], compress: bool) -> Result<Vec<u8>> {
    if name.is_empty() {
        bail!("RawFile name must not be empty");
    }
    let raw_len = u32::try_from(data.len()).context("RawFile exceeds 4 GiB")?;
    let (compressed_len, payload) = if compress && !data.is_empty() {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).context("compressing RawFile")?;
        let z = enc.finish().context("finishing RawFile compression")?;
        let zlen = u32::try_from(z.len()).context("compressed RawFile exceeds 4 GiB")?;
        (zlen, z)
    } else {
        let mut plain = Vec::with_capacity(data.len() + 1);
        plain.extend_from_slice(data);
        plain.push(0);
        (0u32, plain)
    };

    let mut hdr = Hdr::new(16);
    hdr.u32(0, INLINE);
    hdr.u32(4, compressed_len);
    hdr.u32(8, raw_len);
    hdr.u32(12, INLINE);

    let mut out = Vec::with_capacity(16 + name.len() + 1 + payload.len());
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Compiles a `LocalizeEntry` (type 27) asset payload for CoDOL 3.19.
///
/// Layout: 8-byte header `{value_ptr=INLINE, key_ptr=INLINE}`, followed by NUL-terminated `value`
/// and NUL-terminated `key`.
#[must_use]
pub fn compile_localize(key: &str, value: &str) -> Vec<u8> {
    let mut hdr = Hdr::new(8);
    hdr.u32(0, INLINE);
    hdr.u32(4, INLINE);
    let mut out = Vec::with_capacity(8 + value.len() + key.len() + 2);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, value);
    push_cstr(&mut out, key);
    out
}

/// Parses a CoD `.str` localized string file (`REFERENCE` + `LANG_ENGLISH` pairs).
#[must_use]
pub fn parse_str_file(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut cur_ref: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("REFERENCE") {
            let key = rest.trim().trim_matches('"').to_string();
            if !key.is_empty() {
                cur_ref = Some(key);
            }
        } else if let Some(rest) = line.strip_prefix("LANG_ENGLISH")
            && let Some(key) = cur_ref.take()
        {
            let val = unquote_str_value(rest.trim());
            entries.push((key, val));
        }
    }
    entries
}

fn unquote_str_value(s: &str) -> String {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses a CSV string into uniform-width rows for [`compile_string_table`].
#[must_use]
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let mut cells = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_quotes {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        let _ = chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    cur.push(c);
                }
            } else if c == '"' {
                in_quotes = true;
            } else if c == ',' {
                cells.push(std::mem::take(&mut cur));
            } else {
                cur.push(c);
            }
        }
        cells.push(cur);
        rows.push(cells);
    }
    let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    for r in &mut rows {
        r.resize(max_cols, String::new());
    }
    rows
}

/// Compiles a `StringTable` (type 37) asset payload for CoDOL 3.19.
pub fn compile_string_table(name: &str, rows: &[Vec<String>]) -> Result<Vec<u8>> {
    if name.is_empty() {
        bail!("StringTable name must not be empty");
    }
    let row_count = rows.len();
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let cell_count = row_count.checked_mul(col_count).context("StringTable dimensions overflow")?;

    let mut hdr = Hdr::new(16);
    hdr.u32(0, INLINE);
    hdr.u32(4, u32::try_from(col_count).context("too many columns")?);
    hdr.u32(8, u32::try_from(row_count).context("too many rows")?);
    hdr.u32(12, if cell_count > 0 { INLINE } else { 0 });

    let mut out = Vec::with_capacity(16 + name.len() + 1 + cell_count * 12);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);

    if cell_count > 0 {
        for r in rows {
            for c in 0..col_count {
                let text = r.get(c).map(String::as_str).unwrap_or("");
                out.extend_from_slice(&INLINE.to_le_bytes());
                out.extend_from_slice(&string_table_hash(text).to_le_bytes());
            }
        }
        for r in rows {
            for c in 0..col_count {
                let text = r.get(c).map(String::as_str).unwrap_or("");
                push_cstr(&mut out, text);
            }
        }
    }
    Ok(out)
}

/// Compiled `GfxImage` (type 10, v461 52-byte header) plus optional loose IWI v9 file for streamed textures.
#[derive(Clone, Debug)]
pub struct CompiledImage {
    pub bytes: Vec<u8>,
    pub loose_iwi9: Option<Vec<u8>>,
    pub width: u16,
    pub height: u16,
}

/// Maps an IWI format code to `(D3DFORMAT, bytes_per_block_or_pixel, is_block_compressed)`.
const fn iwi_format_d3d(fmt: u8) -> Option<(u32, u32, bool)> {
    Some(match fmt {
        1 => (0x15, 4, false),         // D3DFMT_A8R8G8B8 (BGRA8)
        3 => (0x33, 2, false),         // D3DFMT_A8L8
        4 => (0x32, 1, false),         // D3DFMT_L8
        5 => (0x1c, 1, false),         // D3DFMT_A8
        0xB => (0x3154_5844, 8, true), // DXT1
        0xC => (0x3354_5844, 16, true), // DXT3
        0xD => (0x3554_5844, 16, true), // DXT5
        _ => return None,
    })
}

fn mip_level_bytes(w: u32, h: u32, bpb: u32, block: bool) -> u32 {
    if block {
        w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * bpb
    } else {
        w.max(1) * h.max(1) * bpb
    }
}

fn emit_gfx_image_header(
    name: &str,
    map_type: u8,
    semantic: u8,
    category: u8,
    srgb: bool,
    width: u16,
    height: u16,
    depth: u16,
    card_mem: [u32; 4],
    load_def: Option<&[u8]>,
) -> Vec<u8> {
    let mut hdr = Hdr::new(52);
    hdr.u32(0, if load_def.is_some() { INLINE } else { 0 });
    hdr.u8(4, map_type);
    hdr.u8(5, semantic);
    hdr.u8(6, category);
    hdr.u8(7, u8::from(srgb));
    if load_def.is_some() {
        hdr.u32(12, 1); // noPicmip for inline
    } else {
        hdr.u32(8, 0x0001_0200);
    }
    for (i, &m) in card_mem.iter().enumerate() {
        hdr.u32(16 + 4 * i, m);
    }
    hdr.u16(32, width);
    hdr.u16(34, height);
    hdr.u16(36, depth.max(1));
    hdr.u8(38, u8::from(load_def.is_none())); // delayLoadPixels
    hdr.u32(40, 2);
    hdr.u32(48, INLINE);

    let extra = load_def.map_or(0, <[u8]>::len);
    let mut out = Vec::with_capacity(52 + name.len() + 1 + extra);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);
    if let Some(def) = load_def {
        out.extend_from_slice(def);
    }
    out
}

/// Builds a CoDOL 3.19 IWI v9 file from mip levels ordered **largest-first**.
fn encode_iwi9(
    iwi_fmt: u8,
    flags: u32,
    width: u16,
    height: u16,
    depth: u16,
    mips_largest_first: &[&[u8]],
) -> Vec<u8> {
    let total_pixels: usize = mips_largest_first.iter().map(|m| m.len()).sum();
    let file_size = (32 + total_pixels) as u32;
    let mut sizes = [file_size; 4];
    let mut running = file_size;
    for (picmip, m) in mips_largest_first.iter().enumerate().take(3) {
        running = running.saturating_sub(m.len() as u32);
        if picmip + 1 < 4 {
            sizes[picmip + 1] = running.max(32);
        }
    }

    let mut out = Vec::with_capacity(32 + total_pixels);
    out.extend_from_slice(b"IWi\x09");
    out.extend_from_slice(&flags.to_le_bytes());
    out.push(iwi_fmt);
    out.push(0);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&depth.max(1).to_le_bytes());
    for s in sizes {
        out.extend_from_slice(&s.to_le_bytes());
    }
    // IWI stores mip levels smallest-first on disk.
    for m in mips_largest_first.iter().rev() {
        out.extend_from_slice(m);
    }
    out
}

/// Compiles a `GfxImage` (type 10) from an `.iwi` file (v6, v8, or v9).
pub fn compile_image_from_iwi(
    name: &str,
    raw: &[u8],
    semantic: u8,
    streamed: bool,
) -> Result<CompiledImage> {
    let hdr = iwi::Header::parse(raw).context("parsing source IWI")?;
    let (d3d, bpb, block) = iwi_format_d3d(hdr.format)
        .with_context(|| format!("unsupported IWI format code {} for '{name}'", hdr.format))?;
    let w = u16::try_from(hdr.width).context("IWI width > 65535")?;
    let h = u16::try_from(hdr.height).context("IWI height > 65535")?;
    let d = u16::try_from(hdr.depth.max(1)).context("IWI depth > 65535")?;
    let faces = hdr.face_count() as u32;
    let levels = hdr.mip_count() as u32;
    let map_type = match hdr.map_type() {
        iwi::MapType::Tex2D => 3,
        iwi::MapType::Cube => 4,
        iwi::MapType::Volume => 5,
        iwi::MapType::Tex1D => 3,
    };

    let pixels = raw.get(hdr.len..).context("truncated IWI pixel body")?;
    let level_sz = |l: u32| mip_level_bytes((hdr.width >> l).max(1), (hdr.height >> l).max(1), bpb, block);
    let total: u32 = (0..levels).map(level_sz).sum::<u32>() * faces;
    if (pixels.len() as u32) < total {
        bail!("IWI '{name}' pixel body is {} bytes, need {total}", pixels.len());
    }

    // Reorder from IWI (smallest-first) to GfxImageLoadDef (face-major, largest-first).
    let mut offsets = Vec::new();
    let mut cur = 0usize;
    for l in (0..levels).rev() {
        let sz = level_sz(l) as usize;
        for f in 0..faces {
            offsets.push((f, l, cur, sz));
            cur += sz;
        }
    }

    let mut load_def = Vec::with_capacity(16 + total as usize);
    load_def.extend_from_slice(&[levels.min(255) as u8, 0, 0, 0]);
    load_def.extend_from_slice(&hdr.flags.to_le_bytes());
    load_def.extend_from_slice(&d3d.to_le_bytes());
    load_def.extend_from_slice(&total.to_le_bytes());
    for f in 0..faces {
        for l in 0..levels {
            if let Some(&(_, _, start, sz)) = offsets.iter().find(|&&(ff, ll, _, _)| ff == f && ll == l) {
                load_def.extend_from_slice(&pixels[start..start + sz]);
            }
        }
    }

    let srgb = semantic == 2; // colorMap
    if streamed && map_type == 3 {
        let loose = if hdr.version == 9 {
            raw.to_vec()
        } else {
            let mut mips = Vec::new();
            for l in 0..levels {
                if let Some(&(_, _, start, sz)) = offsets.iter().find(|&&(ff, ll, _, _)| ff == 0 && ll == l) {
                    mips.push(&pixels[start..start + sz]);
                }
            }
            encode_iwi9(hdr.format, hdr.flags, w, h, d, &mips)
        };
        let bytes = emit_gfx_image_header(name, map_type, semantic, 3, srgb, w, h, d, [total; 4], None);
        Ok(CompiledImage { bytes, loose_iwi9: Some(loose), width: w, height: h })
    } else {
        let bytes = emit_gfx_image_header(name, map_type, semantic, 5, srgb, w, h, d, [total; 4], Some(&load_def));
        Ok(CompiledImage { bytes, loose_iwi9: None, width: w, height: h })
    }
}

/// Compiles a `GfxImage` (type 10) from a `.dds` file (DXT1, DXT3, DXT5, or 32-bit uncompressed).
pub fn compile_image_from_dds(
    name: &str,
    raw: &[u8],
    semantic: u8,
    streamed: bool,
) -> Result<CompiledImage> {
    if raw.len() < 128 || raw.get(..4) != Some(b"DDS ") {
        bail!("'{name}' is not a valid DDS file");
    }
    let h_u32 = u32::from_le_bytes(raw[12..16].try_into().context("DDS height")?);
    let w_u32 = u32::from_le_bytes(raw[16..20].try_into().context("DDS width")?);
    let mip_raw = u32::from_le_bytes(raw[28..32].try_into().context("DDS mip count")?).max(1);
    let pf_flags = u32::from_le_bytes(raw[80..84].try_into().context("DDS pf flags")?);
    let fourcc = &raw[84..88];
    let rgb_bits = u32::from_le_bytes(raw[88..92].try_into().context("DDS rgb bits")?);

    let (iwi_fmt, d3d, bpb, block) = if pf_flags & 0x4 != 0 {
        match fourcc {
            b"DXT1" => (0xB, 0x3154_5844u32, 8u32, true),
            b"DXT3" => (0xC, 0x3354_5844u32, 16u32, true),
            b"DXT5" => (0xD, 0x3554_5844u32, 16u32, true),
            other => bail!("unsupported DDS FourCC {:?} for '{name}'", String::from_utf8_lossy(other)),
        }
    } else if rgb_bits == 32 {
        (1, 0x15u32, 4u32, false)
    } else {
        bail!("unsupported uncompressed DDS bit depth {rgb_bits} for '{name}'");
    };

    let w = u16::try_from(w_u32).context("DDS width > 65535")?;
    let h = u16::try_from(h_u32).context("DDS height > 65535")?;
    let full_levels = 1 + w_u32.max(h_u32).max(1).next_power_of_two().trailing_zeros();
    let levels = if mip_raw <= 1 { 1 } else { mip_raw.min(full_levels) };
    let flags: u32 = if levels <= 1 { 0x03 } else { 0x01 };

    let body = &raw[128..];
    let mut mips: Vec<&[u8]> = Vec::with_capacity(levels as usize);
    let mut pos = 0usize;
    for l in 0..levels {
        let sz = mip_level_bytes((w_u32 >> l).max(1), (h_u32 >> l).max(1), bpb, block) as usize;
        let Some(slice) = body.get(pos..pos + sz) else {
            bail!("DDS '{name}' truncated at mip level {l}");
        };
        mips.push(slice);
        pos += sz;
    }

    let total = pos as u32;
    let srgb = semantic == 2;
    if streamed {
        let loose = encode_iwi9(iwi_fmt, flags, w, h, 1, &mips);
        let bytes = emit_gfx_image_header(name, 3, semantic, 3, srgb, w, h, 1, [total; 4], None);
        Ok(CompiledImage { bytes, loose_iwi9: Some(loose), width: w, height: h })
    } else {
        let mut load_def = Vec::with_capacity(16 + pos);
        load_def.extend_from_slice(&[levels.min(255) as u8, 0, 0, 0]);
        load_def.extend_from_slice(&flags.to_le_bytes());
        load_def.extend_from_slice(&d3d.to_le_bytes());
        load_def.extend_from_slice(&total.to_le_bytes());
        for m in &mips {
            load_def.extend_from_slice(m);
        }
        let bytes = emit_gfx_image_header(name, 3, semantic, 5, srgb, w, h, 1, [total; 4], Some(&load_def));
        Ok(CompiledImage { bytes, loose_iwi9: None, width: w, height: h })
    }
}

/// Compiles a `GfxImage` (type 10) from a `.png` (or any `image`-supported) file as BGRA8 (`D3DFMT_A8R8G8B8`).
pub fn compile_image_from_png(
    name: &str,
    raw: &[u8],
    semantic: u8,
    streamed: bool,
) -> Result<CompiledImage> {
    let img = image::load_from_memory(raw)
        .with_context(|| format!("decoding image '{name}'"))?
        .to_rgba8();
    let (w_u32, h_u32) = img.dimensions();
    let w = u16::try_from(w_u32).context("image width > 65535")?;
    let h = u16::try_from(h_u32).context("image height > 65535")?;
    let rgba = img.as_raw();
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(px[3]);
    }
    let total = u32::try_from(bgra.len()).context("image exceeds 4 GiB")?;
    let flags: u32 = 0x03; // IMG_FLAG_NOPICMIP | IMG_FLAG_NOMIPMAPS (1 level)
    let srgb = semantic == 2;
    if streamed {
        let loose = encode_iwi9(1, flags, w, h, 1, &[&bgra]);
        let bytes = emit_gfx_image_header(name, 3, semantic, 3, srgb, w, h, 1, [total; 4], None);
        Ok(CompiledImage { bytes, loose_iwi9: Some(loose), width: w, height: h })
    } else {
        let mut load_def = Vec::with_capacity(16 + bgra.len());
        load_def.extend_from_slice(&[1u8, 0, 0, 0]);
        load_def.extend_from_slice(&flags.to_le_bytes());
        load_def.extend_from_slice(&0x15u32.to_le_bytes()); // D3DFMT_A8R8G8B8
        load_def.extend_from_slice(&total.to_le_bytes());
        load_def.extend_from_slice(&bgra);
        let bytes = emit_gfx_image_header(name, 3, semantic, 5, srgb, w, h, 1, [total; 4], Some(&load_def));
        Ok(CompiledImage { bytes, loose_iwi9: None, width: w, height: h })
    }
}

/// Emits a 4x4 mid-grey DXT1 placeholder `GfxImage` (type 10).
#[must_use]
pub fn compile_image_placeholder(name: &str, semantic: u8) -> CompiledImage {
    let mut load_def = Vec::with_capacity(24);
    load_def.extend_from_slice(&[1u8, 0, 0, 0]);
    load_def.extend_from_slice(&0x03u32.to_le_bytes());
    load_def.extend_from_slice(&0x3154_5844u32.to_le_bytes());
    load_def.extend_from_slice(&8u32.to_le_bytes());
    load_def.extend_from_slice(&[0x10, 0x84, 0x10, 0x84, 0, 0, 0, 0]);
    let bytes = emit_gfx_image_header(name, 3, semantic, 5, semantic == 2, 4, 4, 1, [8; 4], Some(&load_def));
    CompiledImage { bytes, loose_iwi9: None, width: 4, height: 4 }
}

/// Compiles a named `MaterialTechniqueSet` reference (type 9, v461 212-byte header).
///
/// The leading comma instructs the CoDOL 3.19 loader to bind the stock technique set of that name.
#[must_use]
pub fn compile_techset_ref(techset_name: &str) -> Vec<u8> {
    let clean = techset_name.trim().strip_prefix(',').unwrap_or(techset_name.trim());
    let ref_name = format!(",{clean}");
    let mut hdr = Hdr::new(212);
    hdr.u32(0, INLINE);
    let mut out = Vec::with_capacity(212 + ref_name.len() + 1);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, &ref_name);
    out
}

/// One texture slot inside a [`MaterialSpec`].
#[derive(Clone, Debug)]
pub struct MaterialTexSpec {
    pub name: String,
    pub semantic: u8,
    pub sampler: u8,
    /// Asset index of the target `GfxImage` inside the [`super::writer::ZoneBuilder`].
    pub image_asset_idx: usize,
}

/// One shader constant inside a [`MaterialSpec`].
#[derive(Clone, Debug)]
pub struct MaterialConstSpec {
    pub name: String,
    pub value: [f32; 4],
}

/// High-level specification for compiling a CoDOL 3.19 v461 `Material` (type 5).
#[derive(Clone, Debug)]
pub struct MaterialSpec {
    pub name: String,
    pub sort_key: u8,
    pub camera_region: u8,
    pub surface_type_bits: u32,
    pub game_flags: u8,
    pub textures: Vec<MaterialTexSpec>,
    pub constants: Vec<MaterialConstSpec>,
    pub state_bits: Vec<[u32; 2]>,
    pub is_2d: bool,
}

impl MaterialSpec {
    /// Standard 2D/UI material (e.g. loadscreens, HUD icons).
    #[must_use]
    pub fn ui_2d(name: impl Into<String>, image_asset_idx: usize) -> Self {
        Self {
            name: name.into(),
            sort_key: 48,
            camera_region: 5,
            surface_type_bits: 0,
            game_flags: 0x10,
            textures: vec![MaterialTexSpec {
                name: "colorMap".into(),
                semantic: 2,
                sampler: 0x09, // clamp + linear
                image_asset_idx,
            }],
            constants: Vec::new(),
            state_bits: vec![[0x0000_0000, 0x0000_0000]],
            is_2d: true,
        }
    }

    /// Standard lit opaque 3D world/model material.
    #[must_use]
    pub fn lit_opaque(name: impl Into<String>, textures: Vec<MaterialTexSpec>) -> Self {
        Self {
            name: name.into(),
            sort_key: 4,
            camera_region: 0,
            surface_type_bits: 0,
            game_flags: 0x10,
            textures,
            constants: Vec::new(),
            state_bits: vec![[0x0000_0000, 0x0000_0004]],
            is_2d: false,
        }
    }
}

/// Compiles a CoDOL 3.19 v461 `Material` (type 5, 104-byte header).
///
/// Returns `(bytes, refs)` where `refs` contains `(word_offset, target_asset_index)` entries
/// for `techniqueSet` and every texture's `GfxImage` pointer.
pub fn compile_material(
    spec: &MaterialSpec,
    techset_asset_idx: usize,
) -> Result<(Vec<u8>, Vec<(usize, usize)>)> {
    if spec.name.is_empty() {
        bail!("Material name must not be empty");
    }
    let state_bits = if spec.state_bits.is_empty() {
        vec![[0u32, if spec.is_2d { 0 } else { 4 }]]
    } else {
        spec.state_bits.clone()
    };

    let ntex = u8::try_from(spec.textures.len()).context("too many material textures")?;
    let nconst = u8::try_from(spec.constants.len()).context("too many material constants")?;
    let nbits = u8::try_from(state_bits.len()).context("too many material stateBits")?;

    let mut hdr = Hdr::new(104);
    hdr.u32(16, INLINE); // name
    hdr.u32(20, spec.surface_type_bits);
    hdr.u8(26, spec.game_flags);
    hdr.u8(28, spec.sort_key);
    hdr.u8(29, 1); // atlasRows
    hdr.u8(30, 1); // atlasCols

    // 49 stateBitsEntry slots (v461 layout at +32..+81).
    let mut entries = [0xFFu8; 49];
    if spec.is_2d {
        // 2D/UI techniques use slot 0/4 (emissive / unlit).
        entries[0] = 0;
        entries[4] = 0;
    } else {
        // Standard lit techniques: depth prepass, shadow, lit, emissive, v461 slot 46.
        for &slot in &[0usize, 2, 4, 9, 10, 11, 12, 13, 14, 46] {
            entries[slot] = 0;
        }
    }
    hdr.raw(32, &entries);
    hdr.u8(81, ntex);
    hdr.u8(82, nconst);
    hdr.u8(83, nbits);
    hdr.u8(84, 0); // stateFlags
    hdr.u8(85, spec.camera_region);
    hdr.u32(88, PLACEHOLDER_PTR); // techniqueSet asset ref
    hdr.u32(92, if ntex > 0 { INLINE } else { 0 });
    hdr.u32(96, if nconst > 0 { INLINE } else { 0 });
    hdr.u32(100, if nbits > 0 { INLINE } else { 0 });

    let mut out = Vec::with_capacity(
        104 + spec.name.len() + 1 + spec.textures.len() * 12 + spec.constants.len() * 32 + state_bits.len() * 8,
    );
    let mut refs = Vec::with_capacity(1 + spec.textures.len());
    out.extend_from_slice(&hdr.0);
    refs.push((88, techset_asset_idx));
    push_cstr(&mut out, &spec.name);

    // Texture table: 12 bytes per texture.
    for tex in &spec.textures {
        let hash = r_hash_string(&tex.name);
        let bytes = tex.name.as_bytes();
        let name_start = bytes.first().copied().unwrap_or(0);
        let name_end = bytes.last().copied().unwrap_or(0);
        out.extend_from_slice(&hash.to_le_bytes());
        out.push(name_start);
        out.push(name_end);
        out.push(tex.sampler);
        out.push(tex.semantic);
        let ptr_off = out.len();
        out.extend_from_slice(&PLACEHOLDER_PTR.to_le_bytes());
        refs.push((ptr_off, tex.image_asset_idx));
    }

    // Constant table: 32 bytes per constant.
    for c in &spec.constants {
        let hash = r_hash_string(&c.name);
        out.extend_from_slice(&hash.to_le_bytes());
        let mut short_name = [0u8; 12];
        let src = c.name.as_bytes();
        let take = src.len().min(12);
        short_name[..take].copy_from_slice(&src[..take]);
        out.extend_from_slice(&short_name);
        for v in c.value {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }

    // State bits table: 8 bytes per GfxStateBits.
    for sb in &state_bits {
        out.extend_from_slice(&sb[0].to_le_bytes());
        out.extend_from_slice(&sb[1].to_le_bytes());
    }

    Ok((out, refs))
}

/// Compiles a CoDOL 3.19 `NetConstStrings` (type 44) pool asset.
#[must_use]
pub fn compile_net_const_strings(name: &str, category: u32, entries: &[String]) -> Vec<u8> {
    let mut sorted: Vec<&str> = entries
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty() && !s.starts_with(','))
        .collect();
    sorted.sort_by_key(|s| s.to_ascii_lowercase());
    sorted.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let mut hdr = Hdr::new(20);
    hdr.u32(0, INLINE);
    hdr.u32(4, category);
    hdr.u32(8, 3); // source_type = level
    hdr.u32(12, sorted.len() as u32);
    hdr.u32(16, if sorted.is_empty() { 0 } else { INLINE });

    let mut out = Vec::with_capacity(20 + name.len() + 1 + sorted.len() * 20);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);
    if !sorted.is_empty() {
        for _ in 0..sorted.len() {
            out.extend_from_slice(&INLINE.to_le_bytes());
        }
        for s in sorted {
            push_cstr(&mut out, s);
        }
    }
    out
}

/// Compiles a CoDOL 3.19 `AddonMapEnts` (type 42, 52-byte header) asset.
#[must_use]
pub fn compile_addon_map_ents_319(name: &str, entity_text: &str) -> Vec<u8> {
    let mut hdr = Hdr::new(52);
    hdr.u32(0, INLINE);
    hdr.u32(4, INLINE);
    hdr.u32(8, (entity_text.len() + 1) as u32);
    hdr.u32(36, INLINE); // 3.19 stage-pointer marker (stageCount at +40 = 0)
    let mut out = Vec::with_capacity(52 + name.len() + entity_text.len() + 2);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, name);
    push_cstr(&mut out, entity_text);
    out
}

/// Helper for callers that emit directory entries using `INSERT` so other assets can reference them.
#[must_use]
pub const fn insert_ref() -> u32 {
    INSERT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::backend::{CodolBackend, TargetBackend};
    use crate::zone::fastfile::VERSION_319;
    use crate::zone::replay::{DataRec, Replay};
    use crate::zone::writer::ZoneBuilder;
    use crate::zone::Zone;
    use crate::project::TargetGame;

    #[test]
    fn tier1_standalone_zone_roundtrips_through_replay_and_backend_validation() {
        let mut zb = ZoneBuilder::new_empty(VERSION_319);
        let s0 = zb.intern_string("j_mainroot").unwrap();
        let s1 = zb.intern_string("tag_flash").unwrap();
        let s0_dup = zb.intern_string("j_mainroot").unwrap();
        assert_eq!(s0, 0);
        assert_eq!(s1, 1);
        assert_eq!(s0_dup, 0);

        // 1. RawFile (compressed + uncompressed)
        let gsc = compile_rawfile("maps/mp/_mod.gsc", b"init() { level.mod = true; }\n", true).unwrap();
        zb.push_asset(TYPE_RAWFILE, INSERT, gsc);
        let cfg = compile_rawfile("mod.cfg", b"set sv_cheats 1\n", false).unwrap();
        zb.push_asset(TYPE_RAWFILE, INSERT, cfg);

        // 2. LocalizeEntry
        let loc = compile_localize("MOD_TITLE", "Atlas Mod");
        zb.push_asset(TYPE_LOCALIZE, INSERT, loc);

        // 3. StringTable
        let rows = parse_csv("id,name,cost\n0,ak47,100\n1,m4a1,200\n");
        let tbl = compile_string_table("mp/custom_table.csv", &rows).unwrap();
        zb.push_asset(TYPE_STRINGTABLE, INSERT, tbl);

        // 4. GfxImage (from PNG) + TechSet ref + Material
        let mut png_bytes = Vec::new();
        {
            let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 120, 60, 255]));
            let mut cur = std::io::Cursor::new(&mut png_bytes);
            img.write_to(&mut cur, image::ImageFormat::Png).unwrap();
        }
        let compiled_img = compile_image_from_png("custom_col", &png_bytes, 2, false).unwrap();
        let img_idx = zb.push_asset(TYPE_IMAGE, INSERT, compiled_img.bytes);
        let ts_idx = zb.push_asset(TYPE_TECHSET, INSERT, compile_techset_ref("2d"));
        let (mat_bytes, mat_refs) = compile_material(&MaterialSpec::ui_2d("custom_ui_mat", img_idx), ts_idx).unwrap();
        zb.push_linked(TYPE_MATERIAL, INSERT, mat_bytes, mat_refs, Vec::new(), Vec::new());

        // 5. NetConstStrings + AddonMapEnts
        let ncs = compile_net_const_strings("ncs_mat_level", 1, &["custom_ui_mat".into()]);
        zb.push_asset(TYPE_NET_CONST_STRINGS, INSERT, ncs);
        let addon = compile_addon_map_ents_319("mp_mod", "{\n\"classname\" \"worldspawn\"\n}\n");
        zb.push_asset(TYPE_ADDON_MAP_ENTS, INSERT, addon);

        let built = zb.build_standalone().unwrap();
        assert_eq!(built.dangling, 0, "expected 0 dangling references");
        assert_eq!(built.relocated, 2, "expected techset + image pointers relocated");

        // Replay back and verify every asset decoded cleanly.
        let zone = Zone::from_image(VERSION_319, built.image).unwrap();
        assert_eq!(zone.string_count, 2);
        assert_eq!(zone.assets.len(), 9);

        let mut r = Replay::new(&zone).unwrap();
        for i in 0..zone.assets.len() {
            r.replay_asset(&zone, i).unwrap();
        }
        assert!(r.dangling_references().is_empty());

        let raw_count = r.rec.data.iter().filter(|d| matches!(d, DataRec::RawFile { .. })).count();
        let loc_count = r.rec.data.iter().filter(|d| matches!(d, DataRec::Localize { .. })).count();
        let tbl_count = r.rec.data.iter().filter(|d| matches!(d, DataRec::StringTable { .. })).count();
        assert_eq!(raw_count, 2);
        assert_eq!(loc_count, 1);
        assert_eq!(tbl_count, 1);
        assert_eq!(r.rec.materials.len(), 1);
        assert_eq!(r.rec.materials[0].name.as_deref(), Some("custom_ui_mat"));
        assert_eq!(r.rec.images.len(), 1);

        let backend = CodolBackend::new(TargetGame::Codol319);
        let report = backend.validate_zone(&zone);
        assert!(report.is_ok(), "validate_zone errors: {:?}", report.issues);
    }

    #[test]
    fn parses_cod_str_and_csv_files() {
        let str_text = "\
// Localized strings
REFERENCE           MOD_HELLO
LANG_ENGLISH        \"Hello \\\"Atlas\\\"\\nWorld\"

REFERENCE           MOD_BYE
LANG_ENGLISH        \"Goodbye\"
";
        let pairs = parse_str_file(str_text);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0], ("MOD_HELLO".into(), "Hello \"Atlas\"\nWorld".into()));
        assert_eq!(pairs[1], ("MOD_BYE".into(), "Goodbye".into()));
    }
}
