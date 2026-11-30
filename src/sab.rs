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

#[derive(Clone, Debug)]
pub struct SabEntry {
    /// `stream_key` the zone's `sndbank_info` points at.
    pub stream_key: u64,
    pub name_hash: u64,
    pub offset: u64,
    pub size: u32,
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
            0x55 => "mp3",
            _ => "wav",
        }
    }

    /// Best-effort WAV: PCM/ADPCM via `atlas::sound`, otherwise the raw payload.
    pub fn export_bytes(&self) -> (String, Vec<u8>) {
        if matches!(self.codec, CODEC_PCM | CODEC_MS_ADPCM | CODEC_IMA_ADPCM) {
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
            if let Some(w) = crate::sound::to_wav(&s) {
                return ("wav".into(), w);
            }
        }
        (self.ext().into(), self.data.clone())
    }
}

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|w| u16::from_le_bytes([w[0], w[1]]))
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}
fn u64le(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8).and_then(|w| w.try_into().ok().map(u64::from_le_bytes))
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
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        Self::from_bytes(path, bytes).with_context(|| path.display().to_string())
    }

    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Self> {
        // Layout tried first: `SAB\x00` magic + u32 version + u32 count, then
        // 32-byte records {u64 stream_key, u64 name_hash, u32 offset, u32 size,
        // u16 codec, u16 channels, u32 rate}. Offsets are relative to the end
        // of the record table. Falls back to a record-table scan when the
        // magic is absent (some banks are raw tables).
        if bytes.len() >= 12 && &bytes[..4] == b"SAB\x00" {
            let count = u32le(&bytes, 8).ok_or_else(|| anyhow::anyhow!("SAB header is cut off"))? as usize;
            if count > 1 << 20 {
                bail!("implausible SAB entry count {count}");
            }
            let mut entries = Vec::new();
            for i in 0..count {
                let o = 12 + i * 32;
                let (Some(stream_key), Some(name_hash), Some(offset), Some(size), Some(codec), Some(channels), Some(rate)) =
                    (u64le(&bytes, o), u64le(&bytes, o + 8), u32le(&bytes, o + 16), u32le(&bytes, o + 20), u16le(&bytes, o + 24), u16le(&bytes, o + 26), u32le(&bytes, o + 28))
                else {
                    bail!("SAB record {i} is cut off");
                };
                entries.push(SabEntry { stream_key, name_hash, offset: offset as u64, size, codec, channels, rate });
            }
            let data_start = 12 + count * 32;
            for e in &entries {
                if e.offset.checked_add(e.size as u64).is_none_or(|end| data_start + end as usize > bytes.len()) {
                    bail!("SAB entry {:#x} points outside the file", e.stream_key);
                }
            }
            return Ok(Self { path: path.to_path_buf(), entries, data_start, bytes });
        }
        // Fallback: sibling `.sabl` label table + raw stream blobs. Without the
        // magic there is no trustworthy count, so refuse rather than mis-split.
        bail!("not a SAB bank (missing SAB\\0 magic); refusing to guess the table");
    }

    pub fn payload(&self, e: &SabEntry) -> Result<Vec<u8>> {
        let start = self.data_start + e.offset as usize;
        let end = start + e.size as usize;
        if end > self.bytes.len() {
            bail!("SAB entry {:#x} is cut off", e.stream_key);
        }
        Ok(self.bytes[start..end].to_vec())
    }

    pub fn sounds(&self, names: &crate::hashpkg::HashPkg) -> Vec<SabSound> {
        let bank = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut out = Vec::new();
        for e in &self.entries {
            let name = names
                .lookup_hash(e.name_hash)
                .or_else(|| names.lookup_hash(e.stream_key))
                .map(str::to_string)
                .unwrap_or_else(|| format!("stream_{:016x}", e.stream_key));
            let data = match self.payload(e) {
                Ok(d) => d,
                Err(_) => continue,
            };
            out.push(SabSound { name, bank: bank.clone(), stream_key: e.stream_key, codec: e.codec, channels: e.channels.max(1), rate: e.rate, data });
        }
        out
    }
}

/// `.sabs` files below a game folder (each with its `.sabl` sidecar when present).
pub fn discover(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    for sub in ["sound", "zone", "zone/all", "main"] {
        dirs.push(root.join(sub));
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sabs"))).collect();
        names.sort();
        out.extend(names);
    }
    out.sort();
    out.dedup();
    out
}

/// IWD audio: sound files shipped as plain blobs inside the game's zip archives
/// (`sound/*.wav|mp3|ogg|flac`, scrambled names on retail CoDOL open but copy).
pub fn read_iwd_audio(path: &Path) -> Result<Vec<SabSound>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).with_context(|| path.display().to_string())?).with_context(|| format!("opening {}", path.display()))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index_raw(i)?;
        if f.is_dir() {
            continue;
        }
        let name = f.name()?.to_string();
        let lower = name.to_ascii_lowercase();
        let codec = if lower.ends_with(".wav") {
            CODEC_PCM
        } else if lower.ends_with(".mp3") {
            0x55
        } else if lower.ends_with(".opus") {
            CODEC_OPUS
        } else if lower.ends_with(".flac") {
            CODEC_FLAC
        } else if lower.ends_with(".xma") {
            CODEC_XMA
        } else {
            continue;
        };
        let mut data = Vec::with_capacity(f.size() as usize);
        use std::io::Read as _;
        f.read_to_end(&mut data)?;
        let stem = name.rsplit('/').next().unwrap_or(&name).to_string();
        out.push(SabSound {
            name: stem,
            bank: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            stream_key: 0,
            codec,
            channels: 0,
            rate: 0,
            data,
        });
    }
    Ok(out)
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
}
