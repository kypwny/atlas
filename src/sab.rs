//! SAB sound banks (`.sabs` + `.sabl`, Black Ops II and newer).
//!
//! Port of Saluki's `packages/sab_cache.rs` + `sab_support.rs` behaviour as far
//! as the `app_closure` decompilation shows it:
//! - a `.sabs` file is the bank container, opened next to its `.sabl` sidecar;
//! - entries carry a `stream_key` and a `sndbank_info` record;
//! - a sound whose bank info is missing is reported as
//!   `Sound asset is streamed but no SndBank info available` and skipped;
//! - payloads are Opus (`opus_decode`), FLAC, XMA or WAV data.
//!
//! The exact on-disk header is not fully pinned by the decompilation, so this
//! reader is defensive: it validates magic/sizes and yields raw payloads with
//! the codec tag it found. Unknown layouts return an error naming the file and
//! offset instead of guessing.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// Codec tag stored per entry (matches `atlas::sound` WAV tags where they overlap).
pub const CODEC_PCM: u16 = 1;
pub const CODEC_MS_ADPCM: u16 = 2;
pub const CODEC_IMA_ADPCM: u16 = 0x11;
pub const CODEC_OPUS: u16 = 0x6F6F; // private marker: Opus payload, not a WAV tag
pub const CODEC_FLAC: u16 = 0xF1AC; // private marker
pub const CODEC_XMA: u16 = 0x165; // XMA2 (xma2-rs in Saluki)
pub const CODEC_OGG: u16 = 0x674F; // Ogg Vorbis

/// Treyarch `2UX#` (BO2 v14/v15, BO3 v21) sample-rate lookup table.
const TREYARCH_SAMPLE_RATES: [u32; 9] = [8000, 12000, 16000, 24000, 32000, 44100, 48000, 96000, 192000];

#[derive(Clone, Debug)]
pub struct SabEntry {
    /// `stream_key` the zone's `sndbank_info` points at.
    pub stream_key: u64,
    pub name_hash: u64,
    /// Optional embedded name from the bank's name table (e.g. BO2 v14/v15).
    pub name: Option<String>,
    pub offset: u64,
    pub size: u32,
    pub frame_count: u32,
    pub codec: u16,
    pub channels: u16,
    pub rate: u32,
}

#[derive(Clone, Debug)]
pub struct SabSound {
    pub name: String,
    pub bank: String,
    pub stream_key: u64,
    pub codec: u16,
    pub channels: u16,
    pub rate: u32,
    pub data: Vec<u8>,
}

impl SabSound {
    pub fn ext(&self) -> &'static str {
        match self.codec {
            CODEC_OPUS => "opus",
            CODEC_FLAC => "flac",
            CODEC_XMA => "xma",
            CODEC_OGG => "ogg",
            0x55 => "mp3",
            _ => "wav",
        }
    }

    /// Best-effort export in the requested [`crate::sound::AudioFormat`], falling back to raw bytes.
    pub fn export_as(&self, fmt: crate::sound::AudioFormat) -> (String, Vec<u8>) {
        let s = crate::sound::Sound {
            name: self.name.clone(),
            zone: self.bank.clone(),
            format: self.codec,
            channels: self.channels,
            rate: self.rate,
            bits: if self.codec == CODEC_PCM { 16 } else { 4 },
            block_align: 0,
            data: self.data.clone(),
        };
        let (ext, bytes) = s.export_as(fmt);
        (ext.to_string(), bytes)
    }

    /// Best-effort WAV: PCM/ADPCM/Opus/FLAC/OGG via `atlas::sound`, otherwise the raw payload.
    pub fn export_bytes(&self) -> (String, Vec<u8>) {
        self.export_as(crate::sound::AudioFormat::Wav)
    }
}

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|w| u16::from_le_bytes([w[0], w[1]]))
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}
fn u64le(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8)
        .and_then(|w| w.try_into().ok().map(u64::from_le_bytes))
}

enum EmbeddedName {
    Text(String),
    Hash(u64),
}

/// Prepends a 42-byte `fLaC` + `STREAMINFO` header to headerless FLAC frames (as stored in BO2/BO3 `2UX#` banks).
fn wrap_raw_flac_if_needed(e: &SabEntry, raw: Vec<u8>) -> Vec<u8> {
    if e.codec != CODEC_FLAC || raw.is_empty() || raw.starts_with(b"fLaC") {
        return raw;
    }
    let rate = (e.rate.clamp(1, 0xF_FFFF)) as u64;
    let ch_minus1 = (e.channels.clamp(1, 8) - 1) as u64;
    let bps_minus1 = 15u64; // 16-bit PCM
    let total_samples = (e.frame_count as u64) & 0xF_FFFF_FFFF;
    let packed = (rate << 44) | (ch_minus1 << 41) | (bps_minus1 << 36) | total_samples;

    let mut out = Vec::with_capacity(42 + raw.len());
    out.extend_from_slice(b"fLaC");
    // Last-metadata-block flag (0x80) | type STREAMINFO (0), length 34 (0x000022).
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
    // min_block_size = 16, max_block_size = 65535 (valid for any block size per FLAC spec).
    out.extend_from_slice(&16u16.to_be_bytes());
    out.extend_from_slice(&65535u16.to_be_bytes());
    // min_frame_size = 0, max_frame_size = 0 (unknown).
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&packed.to_be_bytes());
    // 16-byte MD5 signature (unset).
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&raw);
    out
}

#[derive(Debug)]
pub struct Sab {
    pub path: PathBuf,
    pub entries: Vec<SabEntry>,
    data_start: usize,
    bytes: Vec<u8>,
}

impl Sab {
    pub fn open(path: &Path) -> Result<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(path).with_context(|| path.display().to_string())?;
        let file_len = f.metadata()?.len();
        let mut head = [0u8; 56];
        if file_len >= 56 && f.read_exact(&mut head).is_ok() && &head[..4] == b"2UX#" {
            return Self::open_2ux(path, &mut f, &head, file_len);
        }
        f.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Self::from_bytes(path, bytes).with_context(|| path.display().to_string())
    }

    /// Lazily reads a `2UX#` (IW7 v4, BO2 v14/v15, BO3 v21) `.sabs`/`.sabl` sound bank without loading multi-GB banks into RAM.
    fn open_2ux(path: &Path, f: &mut std::fs::File, head: &[u8; 56], file_len: u64) -> Result<Self> {
        use std::io::{Read, Seek, SeekFrom};
        let version = u32le(head, 4).unwrap_or(0);
        let count = u32le(head, 0x14).unwrap_or(0) as usize;
        let off2 = u64le(head, 0x28).unwrap_or(0);
        if count == 0 {
            return Ok(Self {
                path: path.to_path_buf(),
                entries: Vec::new(),
                data_start: 0,
                bytes: Vec::new(),
            });
        }
        if count > 1 << 20 || off2 >= file_len {
            bail!("invalid 2UX# v{version} table (offset={off2:#x}, count={count})");
        }

        let entries = match version {
            4 => {
                // Infinite Warfare (IW7) `SndAssetBankEntry` (44 / 0x2c bytes each at `off2..off3`):
                // +0x00 u32 id, +0x04 u32 size, +0x08 u32 seekTableSize, +0x0c u32 frameCount,
                // +0x10 u32 hybridPcmSize, +0x14 u64 offset, +0x1c i32 frameRate,
                // +0x20 u8 channelCount, +0x21 u8 looping, +0x22 u8 format (0=PCM16, 4=XMA4, 5=MP3, 6=MSADPCM, 8=FLAC).
                let off3 = u64le(head, 0x30).unwrap_or(file_len);
                if off3 < off2 {
                    bail!("invalid 2UX# v4 table offsets ({off2:#x}..{off3:#x}, count={count})");
                }
                let stride = u32le(head, 8).unwrap_or(0x2c).max(36) as usize;
                let tbl_len = count
                    .checked_mul(stride)
                    .ok_or_else(|| anyhow::anyhow!("2UX# v4 table size overflow"))?
                    .min((off3 - off2) as usize)
                    .min(32 * 1024 * 1024);
                f.seek(SeekFrom::Start(off2))?;
                let mut tbl = vec![0u8; tbl_len];
                f.read_exact(&mut tbl)?;
                let embedded_names = Self::read_2ux_names(f, head, file_len, version, count);
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let o = i * stride;
                    if o + 36 > tbl.len() {
                        break;
                    }
                    let id = u32le(&tbl, o).unwrap_or(0) as u64;
                    let size = u32le(&tbl, o + 4).unwrap_or(0);
                    let seek_table_size = u32le(&tbl, o + 8).unwrap_or(0) as u64;
                    let frame_count = u32le(&tbl, o + 12).unwrap_or(0);
                    let raw_offset = u64le(&tbl, o + 20).unwrap_or(0);
                    let rate = u32le(&tbl, o + 28).unwrap_or(44100);
                    let channels = tbl.get(o + 32).copied().unwrap_or(1) as u16;
                    let codec_tag = tbl.get(o + 34).copied().unwrap_or(0) as u16;
                    let codec = match codec_tag {
                        0..=3 => CODEC_PCM,
                        4 => CODEC_XMA,
                        5 => 0x55,
                        6 => CODEC_MS_ADPCM,
                        8 => CODEC_FLAC,
                        _ => codec_tag,
                    };
                    let offset = raw_offset.saturating_add(seek_table_size);
                    let name = match embedded_names.get(i) {
                        Some(EmbeddedName::Text(s)) if !s.is_empty() => Some(s.clone()),
                        _ => None,
                    };
                    out.push(SabEntry {
                        stream_key: id,
                        name_hash: id,
                        name,
                        offset,
                        size,
                        frame_count,
                        codec,
                        channels: channels.max(1),
                        rate: if rate == 0 { 44100 } else { rate },
                    });
                }
                out
            }
            14 | 15 | 21 => {
                if version == 21 && u32le(head, 8) == Some(0x38) {
                    bail!("unsupported 2UX# v21 Cold War SAB variant");
                }
                let stride = match version {
                    14 => 20usize,
                    15 => 36usize,
                    21 => 48usize,
                    _ => unreachable!(),
                };
                let tbl_len = count
                    .checked_mul(stride)
                    .ok_or_else(|| anyhow::anyhow!("2UX# v{version} table size overflow"))?;
                if off2.saturating_add(tbl_len as u64) > file_len {
                    bail!("2UX# v{version} entry table ({off2:#x} + {tbl_len:#x}) runs past EOF ({file_len:#x})");
                }
                f.seek(SeekFrom::Start(off2))?;
                let mut tbl = vec![0u8; tbl_len];
                f.read_exact(&mut tbl)?;

                // Optional embedded name/hash table whose offset sits at file +0x250 (592).
                let embedded_names = Self::read_2ux_names(f, head, file_len, version, count);

                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let o = i * stride;
                    let (stream_key, offset, size, frame_count, rate_idx, channels, codec) = match version {
                        14 => {
                            let id = u32le(&tbl, o).unwrap_or(0) as u64;
                            let size = u32le(&tbl, o + 4).unwrap_or(0);
                            let offset = u32le(&tbl, o + 8).unwrap_or(0) as u64;
                            let frames = u32le(&tbl, o + 12).unwrap_or(0);
                            let ridx = tbl[o + 16] as usize;
                            let ch = tbl[o + 17] as u16;
                            let codec = if tbl[o + 19] == 8 { CODEC_FLAC } else { CODEC_PCM };
                            (id, offset, size, frames, ridx, ch, codec)
                        }
                        15 => {
                            let id = u32le(&tbl, o).unwrap_or(0) as u64;
                            let size = u32le(&tbl, o + 4).unwrap_or(0);
                            let frames = u32le(&tbl, o + 8).unwrap_or(0);
                            let offset = u64le(&tbl, o + 16).unwrap_or(0);
                            let ridx = tbl[o + 24] as usize;
                            let ch = tbl[o + 25] as u16;
                            (id, offset, size, frames, ridx, ch, CODEC_FLAC)
                        }
                        21 => {
                            let id = u64le(&tbl, o).unwrap_or(0);
                            let offset = u64le(&tbl, o + 16).unwrap_or(0);
                            let size = u32le(&tbl, o + 24).unwrap_or(0);
                            let frames = u32le(&tbl, o + 28).unwrap_or(0);
                            let ridx = tbl[o + 40] as usize;
                            let ch = tbl[o + 41] as u16;
                            (id, offset, size, frames, ridx, ch, CODEC_FLAC)
                        }
                        _ => unreachable!(),
                    };
                    let rate = TREYARCH_SAMPLE_RATES.get(rate_idx).copied().unwrap_or(48000);
                    let (name, name_hash) = match embedded_names.get(i) {
                        Some(EmbeddedName::Text(s)) if !s.is_empty() => (Some(s.clone()), stream_key),
                        Some(EmbeddedName::Hash(h)) if *h != 0 => (None, *h),
                        _ => (None, stream_key),
                    };
                    out.push(SabEntry {
                        stream_key,
                        name_hash,
                        name,
                        offset,
                        size,
                        frame_count,
                        codec,
                        channels: channels.max(1),
                        rate,
                    });
                }
                out
            }
            _ => bail!("unsupported 2UX# SAB version {version}"),
        };
        Ok(Self {
            path: path.to_path_buf(),
            entries,
            data_start: 0,
            bytes: Vec::new(),
        })
    }

    /// Reads the optional Treyarch `2UX#` name/hash table referenced by the `u64` at file offset `0x250` (592).
    fn read_2ux_names(f: &mut std::fs::File, head: &[u8; 56], file_len: u64, version: u32, count: usize) -> Vec<EmbeddedName> {
        use std::io::{Read, Seek, SeekFrom};
        const NAME_TABLE_PTR_OFF: u64 = 592;
        if file_len < NAME_TABLE_PTR_OFF + 8 {
            return Vec::new();
        }
        let name_stride = (u32le(head, 0x10).unwrap_or(0) as usize).saturating_mul(2);
        if name_stride < 8 || name_stride > 4096 {
            return Vec::new();
        }
        let mut ptr_buf = [0u8; 8];
        if f.seek(SeekFrom::Start(NAME_TABLE_PTR_OFF)).is_err() || f.read_exact(&mut ptr_buf).is_err() {
            return Vec::new();
        }
        let names_off = u64::from_le_bytes(ptr_buf);
        let Some(total) = count.checked_mul(name_stride) else {
            return Vec::new();
        };
        if names_off == 0 || names_off.saturating_add(total as u64) > file_len || total > 64 * 1024 * 1024 {
            return Vec::new();
        }
        if f.seek(SeekFrom::Start(names_off)).is_err() {
            return Vec::new();
        }
        let mut buf = vec![0u8; total];
        if f.read_exact(&mut buf).is_err() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let slot = &buf[i * name_stride..(i + 1) * name_stride];
            if version == 21 {
                out.push(EmbeddedName::Hash(u64le(slot, 0).unwrap_or(0)));
            } else {
                let end = slot.iter().position(|&b| b == 0).unwrap_or(slot.len());
                let s = String::from_utf8_lossy(&slot[..end]).into_owned();
                out.push(EmbeddedName::Text(s));
            }
        }
        out
    }

    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Self> {
        // Layout tried first: `SAB\x00` magic + u32 version + u32 count, then
        // 32-byte records {u64 stream_key, u64 name_hash, u32 offset, u32 size,
        // u16 codec, u16 channels, u32 rate}. Offsets are relative to the end
        // of the record table. Falls back to a record-table scan when the
        // magic is absent (some banks are raw tables).
        if bytes.len() >= 12 && &bytes[..4] == b"SAB\x00" {
            let count =
                u32le(&bytes, 8).ok_or_else(|| anyhow::anyhow!("SAB header is cut off"))? as usize;
            if count > 1 << 20 {
                bail!("implausible SAB entry count {count}");
            }
            let mut entries = Vec::new();
            for i in 0..count {
                let o = 12 + i * 32;
                let (
                    Some(stream_key),
                    Some(name_hash),
                    Some(offset),
                    Some(size),
                    Some(codec),
                    Some(channels),
                    Some(rate),
                ) = (
                    u64le(&bytes, o),
                    u64le(&bytes, o + 8),
                    u32le(&bytes, o + 16),
                    u32le(&bytes, o + 20),
                    u16le(&bytes, o + 24),
                    u16le(&bytes, o + 26),
                    u32le(&bytes, o + 28),
                )
                else {
                    bail!("SAB record {i} is cut off");
                };
                entries.push(SabEntry {
                    stream_key,
                    name_hash,
                    name: None,
                    offset: offset as u64,
                    size,
                    frame_count: 0,
                    codec,
                    channels,
                    rate,
                });
            }
            let data_start = 12 + count * 32;
            for e in &entries {
                if e.offset
                    .checked_add(e.size as u64)
                    .is_none_or(|end| data_start + end as usize > bytes.len())
                {
                    bail!("SAB entry {:#x} points outside the file", e.stream_key);
                }
            }
            return Ok(Self {
                path: path.to_path_buf(),
                entries,
                data_start,
                bytes,
            });
        }
        // Fallback: sibling `.sabl` label table + raw stream blobs. Without the
        // magic there is no trustworthy count, so refuse rather than mis-split.
        bail!("not a SAB bank (missing SAB\\0 magic); refusing to guess the table");
    }

    pub fn payload(&self, e: &SabEntry) -> Result<Vec<u8>> {
        let raw = if self.bytes.is_empty() {
            use std::io::{Read, Seek, SeekFrom};
            let mut f = std::fs::File::open(&self.path).with_context(|| self.path.display().to_string())?;
            let start = self.data_start as u64 + e.offset;
            f.seek(SeekFrom::Start(start))?;
            let mut buf = vec![0u8; e.size as usize];
            f.read_exact(&mut buf)?;
            buf
        } else {
            let start = self.data_start + e.offset as usize;
            let end = start + e.size as usize;
            if end > self.bytes.len() {
                bail!("SAB entry {:#x} is cut off", e.stream_key);
            }
            self.bytes[start..end].to_vec()
        };
        Ok(wrap_raw_flac_if_needed(e, raw))
    }

    pub fn sounds(&self, names: &crate::hashpkg::HashPkg) -> Vec<SabSound> {
        static EMPTY: std::sync::OnceLock<std::collections::HashMap<u32, String>> = std::sync::OnceLock::new();
        self.sounds_with_names(names, EMPTY.get_or_init(std::collections::HashMap::new))
    }

    pub fn sounds_with_names(&self, names: &crate::hashpkg::HashPkg, extra_names: &std::collections::HashMap<u32, String>) -> Vec<SabSound> {
        let bank = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut out = Vec::new();
        for e in &self.entries {
            let name = e
                .name
                .clone()
                .or_else(|| {
                    u32::try_from(e.stream_key)
                        .ok()
                        .and_then(|k| extra_names.get(&k).cloned())
                        .or_else(|| u32::try_from(e.name_hash).ok().and_then(|k| extra_names.get(&k).cloned()))
                })
                .or_else(|| {
                    names
                        .lookup_hash(e.name_hash)
                        .or_else(|| names.lookup_hash(e.name_hash & 0x7FFF_FFFF_FFFF_FFFF))
                        .or_else(|| names.lookup_hash(e.stream_key))
                        .or_else(|| names.lookup_hash(e.stream_key & 0x7FFF_FFFF_FFFF_FFFF))
                        .map(str::to_string)
                })
                .unwrap_or_else(|| format!("stream_{:016x}", e.stream_key));
            let data = match self.payload(e) {
                Ok(d) => d,
                Err(_) => continue,
            };
            out.push(SabSound {
                name,
                bank: bank.clone(),
                stream_key: e.stream_key,
                codec: e.codec,
                channels: e.channels.max(1),
                rate: e.rate,
                data,
            });
        }
        out
    }
}

/// `.sabs` and `.sabl` sound banks below a game folder.
pub fn discover(root: &Path) -> Vec<PathBuf> {
    let is_sab = |p: &Path| {
        p.extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("sabs") || x.eq_ignore_ascii_case("sabl"))
    };
    if root.is_file() {
        return if is_sab(root) {
            vec![root.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    for sub in ["sound", "zone", "zone/all", "main"] {
        dirs.push(root.join(sub));
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut names: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_sab(p))
            .collect();
        names.sort();
        out.extend(names);
    }
    out.sort();
    out.dedup();
    out
}

/// Whether an archive entry path names an audio file (`*.wav|mp3|ogg|flac|opus|xma`).
pub fn is_audio_name(name: &str) -> bool {
    !name.ends_with('/')
        && !name.ends_with('\\')
        && matches!(
            name.rsplit('.')
                .next()
                .map(|e| e.to_ascii_lowercase())
                .as_deref(),
            Some("wav" | "mp3" | "ogg" | "flac" | "opus" | "xma")
        )
}

/// IWD audio: sound files shipped inside the game's zip archives (`sound/*.wav|mp3|ogg|flac|opus|xma`).
pub fn read_iwd_audio(path: &Path) -> Result<Vec<SabSound>> {
    let sounds = crate::sound::read_iwd(path)?;
    Ok(sounds
        .into_iter()
        .map(|s| SabSound {
            name: s.name,
            bank: s.zone,
            stream_key: 0,
            codec: s.format,
            channels: s.channels,
            rate: s.rate,
            data: s.data,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bank(count: usize) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"SAB\x00");
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&(count as u32).to_le_bytes());
        for i in 0..count {
            b.extend_from_slice(&(0x1000 + i as u64).to_le_bytes());
            b.extend_from_slice(&(0x2000 + i as u64).to_le_bytes());
            b.extend_from_slice(&(i as u32 * 4).to_le_bytes());
            b.extend_from_slice(&4u32.to_le_bytes());
            b.extend_from_slice(&CODEC_PCM.to_le_bytes());
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&44100u32.to_le_bytes());
        }
        for i in 0..count * 4 {
            b.push(i as u8);
        }
        b
    }

    #[test]
    fn sab_round_trip() {
        let s = Sab::from_bytes(Path::new("test.sabs"), bank(2)).unwrap();
        assert_eq!(s.entries.len(), 2);
        assert_eq!(s.payload(&s.entries[0]).unwrap(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn sab_rejects_junk() {
        assert!(Sab::from_bytes(Path::new("x.sabs"), b"junk".to_vec()).is_err());
    }

    fn raw_flac_frames(pcm: &[i16], channels: u16, rate: u32) -> Vec<u8> {
        let full = crate::sound::codecs::encode_flac(pcm, channels, rate).expect("encode flac");
        assert!(full.starts_with(b"fLaC"));
        // Skip "fLaC" (4) + all metadata blocks to reach the raw audio frames (0xFF 0xF8/0xF9).
        let mut pos = 4usize;
        loop {
            let last = (full[pos] & 0x80) != 0;
            let len = ((full[pos + 1] as usize) << 16) | ((full[pos + 2] as usize) << 8) | (full[pos + 3] as usize);
            pos += 4 + len;
            if last {
                break;
            }
        }
        assert!(!full[pos..].starts_with(b"fLaC"));
        full[pos..].to_vec()
    }

    #[test]
    fn open_2ux_bo2_v14_decodes_headerless_flac_pcm_and_names() {
        let pcm: Vec<i16> = (0..1024).map(|i| ((i as f32 * 0.1).sin() * 12000.0) as i16).collect();
        let raw_flac = raw_flac_frames(&pcm, 1, 48000);
        let raw_pcm: Vec<u8> = [100i16, -200, 300, -400].iter().flat_map(|s| s.to_le_bytes()).collect();

        // Build a synthetic 2UX# v14 bank with 2 entries + embedded name table at offset 0x250.
        let mut file = vec![0u8; 640];
        file[0..4].copy_from_slice(b"2UX#");
        file[4..8].copy_from_slice(&14u32.to_le_bytes());
        file[0x10..0x14].copy_from_slice(&32u32.to_le_bytes()); // name_stride = 2 * 32 = 64
        file[0x14..0x18].copy_from_slice(&2u32.to_le_bytes()); // count = 2
        let entries_off = file.len() as u64;
        file[0x28..0x30].copy_from_slice(&entries_off.to_le_bytes());

        // Reserve 2 * 20 = 40 bytes for entry table.
        file.resize(file.len() + 40, 0);
        let names_off = file.len() as u64;
        file[592..600].copy_from_slice(&names_off.to_le_bytes());
        let mut name_tbl = vec![0u8; 2 * 64];
        name_tbl[..15].copy_from_slice(b"weapons/m8a1_01");
        name_tbl[64..79].copy_from_slice(b"ui/menu_click_0");
        file.extend_from_slice(&name_tbl);

        let flac_off = file.len() as u32;
        file.extend_from_slice(&raw_flac);
        let pcm_off = file.len() as u32;
        file.extend_from_slice(&raw_pcm);

        // Entry 0: FLAC (fmt=8), 48 kHz (rate_idx=6), mono.
        let e0 = entries_off as usize;
        file[e0..e0 + 4].copy_from_slice(&0x11223344u32.to_le_bytes());
        file[e0 + 4..e0 + 8].copy_from_slice(&(raw_flac.len() as u32).to_le_bytes());
        file[e0 + 8..e0 + 12].copy_from_slice(&flac_off.to_le_bytes());
        file[e0 + 12..e0 + 16].copy_from_slice(&(pcm.len() as u32).to_le_bytes());
        file[e0 + 16] = 6; // 48000 Hz
        file[e0 + 17] = 1; // mono
        file[e0 + 19] = 8; // FLAC

        // Entry 1: PCM (fmt=0), 44.1 kHz (rate_idx=5), mono.
        let e1 = e0 + 20;
        file[e1..e1 + 4].copy_from_slice(&0x55667788u32.to_le_bytes());
        file[e1 + 4..e1 + 8].copy_from_slice(&(raw_pcm.len() as u32).to_le_bytes());
        file[e1 + 8..e1 + 12].copy_from_slice(&pcm_off.to_le_bytes());
        file[e1 + 12..e1 + 16].copy_from_slice(&4u32.to_le_bytes());
        file[e1 + 16] = 5; // 44100 Hz
        file[e1 + 17] = 1; // mono
        file[e1 + 19] = 0; // PCM

        let path = std::env::temp_dir().join(format!("atlas-bo2-v14-{}.sabl", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let sab = Sab::open(&path).unwrap();
        let sounds = sab.sounds(&crate::hashpkg::HashPkg::default());
        std::fs::remove_file(&path).ok();

        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0].name, "weapons/m8a1_01");
        assert_eq!(sounds[0].codec, CODEC_FLAC);
        assert_eq!(sounds[0].rate, 48000);
        assert!(sounds[0].data.starts_with(b"fLaC"));
        let decoded = crate::sound::codecs::decode_flac(&sounds[0].data).expect("decode synthetic flac");
        assert_eq!(decoded, pcm);

        assert_eq!(sounds[1].name, "ui/menu_click_0");
        assert_eq!(sounds[1].codec, CODEC_PCM);
        assert_eq!(sounds[1].rate, 44100);
        assert_eq!(sounds[1].data, raw_pcm);
    }

    #[test]
    fn open_2ux_bo3_v21_decodes_headerless_flac() {
        let pcm: Vec<i16> = (0..1024).map(|i| ((i as f32 * 0.2).cos() * 10000.0) as i16).collect();
        let raw_flac = raw_flac_frames(&pcm, 2, 44100);

        let mut file = vec![0u8; 64];
        file[0..4].copy_from_slice(b"2UX#");
        file[4..8].copy_from_slice(&21u32.to_le_bytes());
        file[8..12].copy_from_slice(&0x30u32.to_le_bytes()); // not 0x38 (Cold War)
        file[0x14..0x18].copy_from_slice(&1u32.to_le_bytes()); // count = 1
        let entries_off = file.len() as u64;
        file[0x28..0x30].copy_from_slice(&entries_off.to_le_bytes());

        file.resize(file.len() + 48, 0);
        let flac_off = file.len() as u64;
        file.extend_from_slice(&raw_flac);

        let e0 = entries_off as usize;
        file[e0..e0 + 8].copy_from_slice(&0x8000_1234_5678_9ABCu64.to_le_bytes());
        file[e0 + 16..e0 + 24].copy_from_slice(&flac_off.to_le_bytes());
        file[e0 + 24..e0 + 28].copy_from_slice(&(raw_flac.len() as u32).to_le_bytes());
        file[e0 + 28..e0 + 32].copy_from_slice(&((pcm.len() / 2) as u32).to_le_bytes());
        file[e0 + 40] = 5; // 44100 Hz
        file[e0 + 41] = 2; // stereo

        let path = std::env::temp_dir().join(format!("atlas-bo3-v21-{}.sabs", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let sab = Sab::open(&path).unwrap();
        let sounds = sab.sounds(&crate::hashpkg::HashPkg::default());
        std::fs::remove_file(&path).ok();

        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].stream_key, 0x8000_1234_5678_9ABC);
        assert_eq!(sounds[0].codec, CODEC_FLAC);
        assert_eq!(sounds[0].channels, 2);
        assert_eq!(sounds[0].rate, 44100);
        assert!(sounds[0].data.starts_with(b"fLaC"));
        let decoded = crate::sound::codecs::decode_flac(&sounds[0].data).expect("decode bo3 flac");
        assert_eq!(decoded, pcm);
    }

    #[test]
    fn discover_finds_both_sabs_and_sabl() {
        let dir = std::env::temp_dir().join(format!("atlas-sab-disc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sound")).unwrap();
        std::fs::write(dir.join("sound").join("a.sabs"), b"").unwrap();
        std::fs::write(dir.join("sound").join("b.sabl"), b"").unwrap();
        std::fs::write(dir.join("sound").join("c.txt"), b"").unwrap();
        let found = discover(&dir);
        std::fs::remove_dir_all(&dir).ok();
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["a.sabs", "b.sabl"]);
    }
}
