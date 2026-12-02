//! Call of Duty: Ghosts (`iw6`, fastfile version 565) container and zone image reader.
//!
//! Layout verified across all 812 zones in `d:\Games\ghosts_game_files` (78 `IWffu100` + 734 `IWff0100`):
//! - Header: magic (`IWffu100` unsigned or `IWff0100` signed), `u32 version = 565` at `+0x08`,
//!   `allowUpdate/compressor/ptrSize/longSize` at `+0x0c..+0x10`, `u32 scount` at `+0x18`,
//!   `scount` 24-byte stream records at `+0x1c`, then 16-byte size preamble.
//! - Body starts at `body_off = 0x1c + scount * 24 + 16`:
//!   - Unsigned (`IWffu100`): one zlib stream directly at `body_off`.
//!   - Signed (`IWff0100`): `0x4000`-byte `IWffs100` auth block at `body_off`, followed by zlib stream
//!     chunks of `0x20_0000` (2 MiB) separated by `0x2000`-byte (8 KiB) SHA-256 hash blocks.
//! - Inflated zone image (little-endian 64-bit):
//!   - `XFile` (`0x48` bytes): `u64 size` (`size + 0x48 == image.len()`), `u64 externalSize`, 7 × `u64` block sizes.
//!   - `XAssetList` (`0x28` bytes at `+0x48..+0x70`): `i32 stringCount`, `u64 strings`, `i32 assetCount`,
//!     `u64 assets`, `u64 globals`. Inline pointers use `0xfdfdfdff_ffffffff`.
//!   - Immediately after `+0x70`: `stringCount` pointer slots + inline NUL-terminated script strings,
//!     then `XGlobals` / `XGfxGlobals` (when `globals` is inline), then `assetCount` × 16-byte
//!     `{u32 kind, u32 pad, u64 ptr}` `XAsset` records.

use anyhow::{Context, Result, bail};
use flate2::read::ZlibDecoder;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

pub const VERSION_IW6: u32 = 565;
const AUTH_HEADER_SIZE: usize = 0x4000;
const CHUNK_STRIDE: usize = 0x20_0000;
const HASH_BLOCK_SIZE: usize = 0x2000;
/// 64-bit pointer marker meaning the pointed-to data follows inline in the stream.
pub const STRING_INLINE: u64 = 0xFDFD_FDFF_FFFF_FFFF;

/// One 24-byte `XStreamFile` record from the Ghosts fastfile header (`+0x1c`),
/// describing a streamed mip slice inside `imagefile{pak_index}.pak`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamRecord {
    pub is_localized: u16,
    pub pak_index: u16,
    pub checksum: u32,
    pub offset: u64,
    pub offset_end: u64,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub signed: bool,
    pub version: u32,
    pub declared_size: u64,
    pub block_sizes: [u64; 7],
    pub streams: Vec<StreamRecord>,
    pub image: Vec<u8>,
    pub string_count: usize,
    pub asset_count: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct AssetRecord {
    pub kind: u32,
    pub ptr: u64,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Streams a signed Ghosts fastfile body (`0x4000` `IWffs100` auth header, then `0x20_0000`-byte
/// chunks separated by `0x2000`-byte hash blocks) directly into `ZlibDecoder` with zero extra copies.
struct SignedIw6Reader<'a> {
    after: &'a [u8],
    pos: usize,
    rem_in_chunk: usize,
}

impl<'a> SignedIw6Reader<'a> {
    fn new(body: &'a [u8]) -> Self {
        let after = body.get(AUTH_HEADER_SIZE..).unwrap_or(&[]);
        Self { after, pos: 0, rem_in_chunk: CHUNK_STRIDE }
    }
}

impl Read for SignedIw6Reader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos >= self.after.len() {
                return Ok(0);
            }
            if self.rem_in_chunk == 0 {
                self.pos = self.pos.saturating_add(HASH_BLOCK_SIZE);
                self.rem_in_chunk = CHUNK_STRIDE;
                continue;
            }
            let avail = (self.after.len() - self.pos).min(self.rem_in_chunk);
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&self.after[self.pos..self.pos + n]);
            self.pos += n;
            self.rem_in_chunk -= n;
            return Ok(n);
        }
    }
}

pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    if raw.len() < 0x2c {
        bail!("too short for a Ghosts fastfile ({} bytes)", raw.len());
    }
    let signed = match &raw[..8] {
        b"IWff0100" => true,
        b"IWffu100" => false,
        other => bail!("not a Ghosts fastfile ({:?})", String::from_utf8_lossy(other)),
    };
    let version = u32_at(raw, 8);
    if version != VERSION_IW6 {
        bail!("Ghosts fastfile version {version} ({VERSION_IW6} expected)");
    }
    let scount = u32_at(raw, 0x18) as usize;
    let body_off = 0x1cusize.saturating_add(scount.saturating_mul(24)).saturating_add(16);
    if body_off + 16 > raw.len() {
        bail!("Ghosts fastfile stream table ({scount} records) runs past end of file");
    }
    let mut streams = Vec::with_capacity(scount);
    for i in 0..scount {
        let o = 0x1c + i * 24;
        streams.push(StreamRecord {
            is_localized: u16::from_le_bytes([raw[o], raw[o + 1]]),
            pak_index: u16::from_le_bytes([raw[o + 2], raw[o + 3]]),
            checksum: u32_at(raw, o + 4),
            offset: u64_at(raw, o + 8),
            offset_end: u64_at(raw, o + 16),
        });
    }

    let body = &raw[body_off..];
    let mut image = Vec::new();
    if signed {
        if body.get(..8) != Some(b"IWffs100".as_slice()) {
            bail!("signed Ghosts fastfile missing IWffs100 block at {body_off:#x}");
        }
        if body.len() <= AUTH_HEADER_SIZE {
            bail!("signed Ghosts fastfile ends inside IWffs100 auth block");
        }
        let mut dec = ZlibDecoder::new(SignedIw6Reader::new(body));
        let mut head = [0u8; 8];
        dec.read_exact(&mut head).context("inflating signed Ghosts zone (no size word)")?;
        let declared = u64_at(&head, 0);
        if let Some(cap) = declared.checked_add(0x48).filter(|&n| n <= 4 << 30) {
            image.reserve(cap as usize);
        }
        image.extend_from_slice(&head);
        dec.read_to_end(&mut image).context("inflating signed Ghosts zone")?;
    } else {
        let mut dec = ZlibDecoder::new(body);
        let mut head = [0u8; 8];
        dec.read_exact(&mut head).context("inflating unsigned Ghosts zone (no size word)")?;
        let declared = u64_at(&head, 0);
        if let Some(cap) = declared.checked_add(0x48).filter(|&n| n <= 4 << 30) {
            image.reserve(cap as usize);
        }
        image.extend_from_slice(&head);
        dec.read_to_end(&mut image).context("inflating unsigned Ghosts zone")?;
    }

    if image.len() < 0x48 {
        bail!("Ghosts zone image too small ({} bytes)", image.len());
    }
    let declared_size = u64_at(&image, 0);
    let mut block_sizes = [0u64; 7];
    for (i, slot) in block_sizes.iter_mut().enumerate() {
        *slot = u64_at(&image, 0x10 + 8 * i);
    }

    // XAssetList at +0x48..+0x70: i32 stringCount (+0x48), u64 strings (+0x50),
    // i32 assetCount (+0x58), u64 assets (+0x60), u64 globals (+0x68).
    let (string_count, asset_count) = if image.len() >= 0x70 {
        (u32_at(&image, 0x48) as usize, u32_at(&image, 0x58) as usize)
    } else {
        (0, 0)
    };
    Ok(Zone { signed, version, declared_size, block_sizes, streams, image, string_count, asset_count })
}

pub fn open(path: &Path) -> Result<Zone> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    open_bytes(&raw)
}

impl Zone {
    /// Returns the offset immediately after the inline script-string table.
    fn script_strings_end(&self) -> Option<usize> {
        let base = 0x70usize;
        let ptrs_end = base.checked_add(self.string_count.checked_mul(8)?)?;
        if ptrs_end > self.image.len() {
            return None;
        }
        let mut at = ptrs_end;
        for i in 0..self.string_count {
            if u64_at(&self.image, base + i * 8) == STRING_INLINE {
                let n = self.image.get(at..)?.iter().position(|&b| b == 0)?;
                at += n + 1;
            }
        }
        Some(at)
    }

    /// Reads the inline script-string table starting at `+0x70`.
    pub fn script_strings(&self) -> Vec<Option<String>> {
        let base = 0x70usize;
        let Some(ptrs_end) = base.checked_add(self.string_count.saturating_mul(8)) else {
            return Vec::new();
        };
        if ptrs_end > self.image.len() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.string_count);
        let mut at = ptrs_end;
        for i in 0..self.string_count {
            if u64_at(&self.image, base + i * 8) != STRING_INLINE {
                out.push(None);
                continue;
            }
            let Some(n) = self.image.get(at..).and_then(|s| s.iter().position(|&b| b == 0)) else {
                break;
            };
            out.push(Some(String::from_utf8_lossy(&self.image[at..at + n]).into_owned()));
            at += n + 1;
        }
        out
    }

    /// Advances past the inline `XGlobals` / `XGfxGlobals` block (when `XAssetList.globals` is inline).
    fn skip_xglobals(&self, mut at: usize) -> Option<usize> {
        if self.image.len() < 0x70 {
            return None;
        }
        if u64_at(&self.image, 0x68) != STRING_INLINE {
            return Some(at);
        }
        // XGlobals { XGfxGlobals* gfxGlobals; }
        if at + 8 > self.image.len() {
            return None;
        }
        let gfx_ptr = u64_at(&self.image, at);
        at += 8;
        if gfx_ptr != STRING_INLINE {
            return Some(at);
        }
        // XGfxGlobals (0x68 bytes):
        //   +0x00 u32 depthStencilStateCount, +0x04 u32 blendStateCount
        //   +0x08 u64* depthStencilStateBits, +0x10 u32* blendStateBits (4 bytes/entry in IW6)
        //   +0x18/+0x20 runtime pointers
        //   +0x28 u32 perPrimCBCount, +0x2c u32 perObjCBCount, +0x30 u32 stableCBCount (+0x34 pad)
        //   +0x38/+0x40/+0x48 u32* CB sizes arrays
        //   +0x50/+0x58/+0x60 runtime pointers
        if at + 0x68 > self.image.len() {
            return None;
        }
        let ds_count = u32_at(&self.image, at) as usize;
        let bs_count = u32_at(&self.image, at + 4) as usize;
        let ds_ptr = u64_at(&self.image, at + 0x08);
        let bs_ptr = u64_at(&self.image, at + 0x10);
        let pp_count = u32_at(&self.image, at + 0x28) as usize;
        let po_count = u32_at(&self.image, at + 0x2c) as usize;
        let st_count = u32_at(&self.image, at + 0x30) as usize;
        let pp_ptr = u64_at(&self.image, at + 0x38);
        let po_ptr = u64_at(&self.image, at + 0x40);
        let st_ptr = u64_at(&self.image, at + 0x48);
        at += 0x68;
        if ds_ptr == STRING_INLINE {
            at = at.checked_add(ds_count.checked_mul(8)?)?;
        }
        if bs_ptr == STRING_INLINE {
            at = at.checked_add(bs_count.checked_mul(4)?)?;
        }
        if pp_ptr == STRING_INLINE {
            at = at.checked_add(pp_count.checked_mul(4)?)?;
        }
        if po_ptr == STRING_INLINE {
            at = at.checked_add(po_count.checked_mul(4)?)?;
        }
        if st_ptr == STRING_INLINE {
            at = at.checked_add(st_count.checked_mul(4)?)?;
        }
        (at <= self.image.len()).then_some(at)
    }

    /// Returns the offset immediately after `XAsset[asset_count]`, where the first asset payload starts,
    /// along with the parsed `XAsset` directory records.
    pub fn asset_directory_and_stream_start(&self) -> Option<(Vec<AssetRecord>, usize)> {
        let after_strs = self.script_strings_end()?;
        let at = self.skip_xglobals(after_strs)?;
        let end = at.checked_add(self.asset_count.checked_mul(16)?)?;
        if end > self.image.len() {
            return None;
        }
        let mut out = Vec::with_capacity(self.asset_count);
        for i in 0..self.asset_count {
            let o = at + i * 16;
            out.push(AssetRecord {
                kind: u32_at(&self.image, o),
                ptr: u64_at(&self.image, o + 8),
            });
        }
        Some((out, end))
    }

    /// Reads the `{u32 kind, u32 pad, u64 ptr}` asset directory following the script strings and `XGlobals`.
    pub fn asset_records(&self) -> Vec<AssetRecord> {
        if self.asset_count == 0 {
            return Vec::new();
        }
        self.asset_directory_and_stream_start().map(|(r, _)| r).unwrap_or_default()
    }

    pub fn summary_by_type(&self) -> BTreeMap<u32, usize> {
        let mut counts = BTreeMap::new();
        for r in self.asset_records() {
            *counts.entry(r.kind).or_default() += 1;
        }
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_ghosts_header() {
        assert!(open_bytes(b"IWffu100\x05\0\0\0").is_err());
    }

    #[test]
    fn real_ghosts_zones_open_if_present() {
        for (p, min_assets, expect_signed) in [
            (r"d:\Games\ghosts_game_files\zone\code_nvidia.ff", 40usize, false),
            (r"d:\Games\ghosts_game_files\zone\code_nvidia_mp.ff", 40, true),
            (r"d:\Games\ghosts_game_files\zone\common_mp.ff", 8000, true),
        ] {
            let path = Path::new(p);
            if !path.is_file() {
                continue;
            }
            let z = open(path).expect(p);
            assert_eq!(z.version, VERSION_IW6);
            assert_eq!(z.signed, expect_signed);
            assert_eq!(z.declared_size + 0x48, z.image.len() as u64, "{p}");
            let strs = z.script_strings();
            assert_eq!(strs.len(), z.string_count, "{p}");
            if z.string_count > 0 {
                assert!(strs.iter().any(|s| s.is_some()), "{p}: expected inline script strings");
            }
            let recs = z.asset_records();
            assert_eq!(recs.len(), z.asset_count, "{p}");
            assert!(recs.len() >= min_assets, "{p}: {} assets", recs.len());
            for r in &recs {
                assert!(r.kind < 80, "{p}: implausible asset kind {}", r.kind);
            }
        }
    }

    /// Verifies every `.ff` file under `d:\Games\ghosts_game_files` (all 812 zones) when
    /// `ATLAS_TEST_ALL_IW6=1` is set (kept opt-in so `cargo test --lib` stays sub-second).
    #[test]
    fn all_real_ghosts_zones_open_and_parse_when_requested() {
        if std::env::var_os("ATLAS_TEST_ALL_IW6").is_none() {
            return;
        }
        let root = Path::new(r"d:\Games\ghosts_game_files");
        if !root.is_dir() {
            return;
        }
        fn collect(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect(&p, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        collect(root, &mut files);
        files.sort();
        assert_eq!(files.len(), 812, "expected 812 Ghosts zones");

        let failures = std::sync::Mutex::new(Vec::<String>::new());
        let ok_count = std::sync::atomic::AtomicUsize::new(0);
        let total_assets = std::sync::atomic::AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(12);
        let idx = std::sync::atomic::AtomicUsize::new(0);

        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| loop {
                    let i = idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= files.len() {
                        break;
                    }
                    let f = &files[i];
                    let rel = f.strip_prefix(root).unwrap_or(f).display().to_string();
                    match open(f) {
                        Err(e) => failures.lock().unwrap().push(format!("{rel}: open error: {e:#}")),
                        Ok(z) => {
                            if z.declared_size + 0x48 != z.image.len() as u64 {
                                failures.lock().unwrap().push(format!(
                                    "{rel}: declared_size {:#x} + 0x48 != image.len() {:#x}",
                                    z.declared_size,
                                    z.image.len()
                                ));
                                continue;
                            }
                            let strs = z.script_strings();
                            if strs.len() != z.string_count {
                                failures.lock().unwrap().push(format!(
                                    "{rel}: script_strings {} != string_count {}",
                                    strs.len(),
                                    z.string_count
                                ));
                                continue;
                            }
                            let recs = z.asset_records();
                            if recs.len() != z.asset_count {
                                failures.lock().unwrap().push(format!(
                                    "{rel}: asset_records {} != asset_count {}",
                                    recs.len(),
                                    z.asset_count
                                ));
                                continue;
                            }
                            if let Some(bad) = recs.iter().find(|r| r.kind >= 80) {
                                failures.lock().unwrap().push(format!(
                                    "{rel}: implausible asset kind {} (asset_count={})",
                                    bad.kind, z.asset_count
                                ));
                                continue;
                            }
                            ok_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            total_assets.fetch_add(recs.len(), std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            }
        });

        let fails = failures.into_inner().unwrap();
        let ok = ok_count.load(std::sync::atomic::Ordering::Relaxed);
        let assets = total_assets.load(std::sync::atomic::Ordering::Relaxed);
        eprintln!("IW6 verification: {ok}/{} zones OK, {assets} total asset records, {} failures", files.len(), fails.len());
        for f in fails.iter().take(25) {
            eprintln!("  FAIL: {f}");
        }
        assert!(fails.is_empty(), "{} of {} Ghosts zones failed", fails.len(), files.len());
    }
}
