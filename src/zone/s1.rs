//! S1-family fastfiles: Advanced Warfare, Modern Warfare Remastered (and its mods h1-mod/hmw-mod),
//! Modern Warfare 2 Campaign Remastered (`h2`), and WWII (`s2`). Supports both unsigned (`S1ffu100`)
//! and signed (`S1ff0100`) containers, plus the zone image's script-string table and asset records.
//!
//! Container (`S1ffu100` / `S1ff0100`, version 66 / 68..=120 / 1838):
//! - Header: u32 version, u8 allowUpdate, u8 compressor (1 = zlib one-shot, 4 = LZ4 blocks), u8 pointer
//!   size (8), u8 long size (4), u64 fileTime, u32 `scount` at `+0x18`, then `scount` 24-byte stream
//!   records `{u64 start, u64 end, u16 fileIndex, u16 isLocalized, u16 pad[3]}` from `+0x1c`.
//! - Payload at `0x1c + scount * 24`: `{u64 fileSize, u64 rawSize}`.
//!   - Signed `S1ff0100` files are **not encrypted**: immediately after the 16-byte size preamble (or
//!     directly at `table_end` if `S1ffs100` starts there), they contain an `0x8000`-byte `S1ffs100`
//!     authentication block, followed by stream data with a `0x4000`-byte SHA-256 hash block interleaved
//!     after every `0x800000` (8 MiB) of stream bytes (matching `DB_ReadXFileUncompressed` in AW/MWR/MW2R).
//!   - Inside the resulting contiguous stream:
//!     - zlib (compressor 1): one `78 da` stream.
//!     - LZ4 (compressor 4): `{u64 uncompressed, u32 blockSize | codec << 24}`, then per block
//!       `{u32 compressed, u32 raw}` and LZ4-block data, 4-byte aligned.
//!   Infinite Warfare's `IWff0100` v1619 is handled by [`super::iw7`].
//!
//! Zone image (little endian, 64-bit):
//! - u64 size word at `+0x00` (it counts the 72-byte image header plus the stream:
//!   `word + 72 == image.len()`, on every unsigned zone seen), u64 external size at `+0x08`, then the
//!   7 u64 block sizes at `+0x10..+0x48`.
//! - `XAssetList` at `+0x48`, 0x28 bytes, ending at `+0x70` (h1-mod `database.hpp`): `i32 stringList.count`
//!   at `+0x48`, `u64 stringList.strings` at `+0x50`, `i32 assetCount` at `+0x58`, `u64 assets` at
//!   `+0x60`, `u64 globals` at `+0x68`. Both array pointers hold `0xfdfdfdff_ffffffff`, marking the
//!   arrays as stored inline right after `XAssetList`: a slot keeping that value holds its text
//!   inline, in order, and a `0` slot belongs to another zone's pool.
//! - So the script strings are `stringList.count` slots at `+0x70` and the text starts at
//!   `0x70 + count * 8`. Verified exact: `ac130` 4,050 slots put an empty string then `tag_driver` at
//!   `0x7f00`; `hmw_post_gfx` 141 slots put `tag_origin` at `0x4d8`. `deu_hmw_common` and
//!   `mp_abandon_load` have `stringList.count == 0` - their 778 and 7 at `+0x58` are `assetCount`.
//! - The asset records are not decoded: this family interleaves `{u32 kind, u32 pad}` words with
//!   relocated pointer slots rather than the newer engine's `{u64 kind, u64 pointer}` records.
//!
//! Where this comes from: the zone-loading components of h1-mod, hmw-mod, iw7-mod and s1-mod
//! (`src/client/component/fastfiles.cpp` in each: custom `Sys_CreateFile` zone paths, the unsigned-zone
//! bypass at each `DB_InflateInit` site, `g_compressor` forced to 4 = LZ4 on stream reads) and the
//! `XAssetType` enumerations of their `database.hpp`/`structs.hpp`; the byte layout was read off the game
//! files and cross-checked against `engine-tools/harmony`'s zone code (`src/hm/zone/`), which reads the
//! newer `IWffa100` engine and documents the same `{kind, pointer}`-record idea there.

use anyhow::{Context, Result, bail};
use std::borrow::Cow;
use std::io::Read;
use std::path::Path;

pub const MAGIC_UNSIGNED: &[u8; 8] = b"S1ffu100";
pub const MAGIC_SIGNED: &[u8; 8] = b"S1ff0100";
pub const MAGIC_AUTH: &[u8; 8] = b"S1ffs100";
pub const VERSION_S1: u32 = 66;
/// Initial `S1ffs100` authentication block size in signed `S1ff0100` fastfiles.
const AUTH_BLOCK_SIZE: usize = 0x8000;
/// `DB_AuthLoad` inserts one 16 KiB hash block after every 8 MiB of stream bytes.
const HASH_STRIDE: usize = 0x80_0000;
const HASH_BYTES: usize = 0x4000;

/// A 64-bit string-pointer slot that holds its text inline, in order (the 32-bit engines use `u32::MAX`).
pub const STRING_INLINE: u64 = 0xfdfdfdff_ffffffff;
/// Compressor ids of the header's `+0x0d` byte.
const COMP_ZLIB: u8 = 1;
const COMP_LZ4: u8 = 4;
/// A container this reader leaves alone (signed, patch, other flavour).
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "refused: {}", self.0)
    }
}

impl std::error::Error for Refused {}

fn refuse<T>(why: impl Into<String>) -> Result<T> {
    Err(Refused(why.into()).into())
}

fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// One 24-byte stream record of the file header (a zone's `.pak`/`imagefile`/`soundfile` reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRecord {
    pub start: u64,
    pub end: u64,
    pub file_index: u16,
    pub is_localized: u16,
}

/// The fixed part of an S1-family header (unsigned `S1ffu100` or signed `S1ff0100`).
#[derive(Debug, Clone)]
pub struct Header {
    pub signed: bool,
    pub version: u32,
    pub allow_update: u8,
    pub compressor: u8,
    pub streams: Vec<StreamRecord>,
    /// Declared file size (the file length for every unsigned zone on disk).
    pub file_size: u64,
}

/// Image offset of `XAssetList`; the inline arrays begin where it ends.
pub const ASSET_LIST_AT: usize = 0x48;
pub const ASSET_LIST_END: usize = 0x70;

/// `XAssetList` of the zone image (h1-mod `database.hpp`): the script-string list and the asset list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetList {
    /// `stringList.count`; the pointers follow at [`ASSET_LIST_END`].
    pub string_count: i32,
    /// `stringList.strings`; [`STRING_INLINE`] means the array is stored inline.
    pub strings: u64,
    /// `assetCount`.
    pub asset_count: i32,
    /// `assets`; [`STRING_INLINE`] means the array is stored inline.
    pub assets: u64,
    /// `globals`.
    pub globals: u64,
}

/// Reads `XAssetList` from a zone image.
pub fn asset_list(image: &[u8]) -> Result<AssetList> {
    if image.len() < ASSET_LIST_END {
        bail!("zone image too short for XAssetList ({} bytes)", image.len());
    }
    let list = AssetList {
        string_count: i32_at(image, ASSET_LIST_AT),
        strings: u64_at(image, ASSET_LIST_AT + 8),
        asset_count: i32_at(image, ASSET_LIST_AT + 0x10),
        assets: u64_at(image, ASSET_LIST_AT + 0x18),
        globals: u64_at(image, ASSET_LIST_AT + 0x20),
    };
    if list.string_count < 0 || list.asset_count < 0 {
        bail!("XAssetList has a negative count (strings {}, assets {})", list.string_count, list.asset_count);
    }
    Ok(list)
}

/// Parses the header; returns it and the offset immediately after the stream-record table.
pub fn read_header(raw: &[u8]) -> Result<(Header, usize)> {
    if raw.len() < 0x1c {
        bail!("too short for a fastfile ({} bytes)", raw.len());
    }
    let signed = match &raw[..8] {
        m if m == MAGIC_UNSIGNED => false,
        m if m == MAGIC_SIGNED => true,
        other => bail!("not an S1-family fastfile ({:?})", String::from_utf8_lossy(other)),
    };
    let version = u32_at(raw, 8);
    if version != VERSION_S1 && version != 1838 && !(68..=120).contains(&version) {
        bail!("S1/S2-family fastfile version {version} (66, 68..=120, or 1838 expected)");
    }
    let (allow_update, compressor) = (raw[0x0c], raw[0x0d]);
    let scount = u32_at(raw, 0x18) as usize;
    let table_end = 0x1c + 24 * scount;
    if table_end > raw.len() {
        bail!("{scount} stream records run past the file");
    }
    let mut streams = Vec::with_capacity(scount);
    for i in 0..scount {
        let o = 0x1c + 24 * i;
        streams.push(StreamRecord {
            start: u64_at(raw, o),
            end: u64_at(raw, o + 8),
            file_index: u16::from_le_bytes(raw[o + 16..o + 18].try_into().unwrap()),
            is_localized: u16::from_le_bytes(raw[o + 18..o + 20].try_into().unwrap()),
        });
    }
    if table_end + 8 > raw.len() {
        bail!("file ends inside the payload preamble");
    }
    let file_size = if signed && raw.get(table_end..table_end + 8) == Some(MAGIC_AUTH.as_slice()) {
        raw.len() as u64
    } else {
        u64_at(raw, table_end)
    };
    Ok((Header { signed, version, allow_update, compressor, streams, file_size }, table_end))
}

/// An opened unsigned S1-family zone.
pub struct Zone {
    pub header: Header,
    /// The zone image: u64 stream size, 7 u64 block sizes, the string table, then the stream.
    pub image: Vec<u8>,
    /// The 7 block sizes of the image header.
    pub block_sizes: [u64; 7],
}

impl Zone {
    /// `XAssetList` of this image.
    pub fn asset_list(&self) -> Result<AssetList> {
        asset_list(&self.image)
    }

    /// The script strings in order; `None` for a slot that belongs to another zone's pool.
    ///
    /// A slot holding [`STRING_INLINE`] takes the next NUL-terminated string from the text that follows
    /// the pointer array, exactly as the 32-bit engines treat `u32::MAX`.
    pub fn script_strings(&self) -> Result<Vec<Option<String>>> {
        let list = asset_list(&self.image)?;
        let count = list.string_count as usize;
        let ptrs_end = ASSET_LIST_END + count * 8;
        if ptrs_end > self.image.len() {
            bail!("{count} string pointers run past the image ({} bytes)", self.image.len());
        }
        let mut strings = Vec::with_capacity(count);
        let mut at = ptrs_end;
        for i in 0..count {
            let p = u64_at(&self.image, ASSET_LIST_END + 8 * i);
            if p != STRING_INLINE {
                strings.push(None);
                continue;
            }
            let Some(n) = self.image.get(at..).and_then(|rest| rest.iter().position(|&c| c == 0)) else {
                bail!("unterminated script string {i} at {at:#x}");
            };
            let bytes = &self.image[at..at + n];
            strings.push(Some(String::from_utf8_lossy(bytes).into_owned()));
            at += n + 1;
        }
        Ok(strings)
    }

    /// A printable NUL-terminated string at `at`, when there is one.
    pub fn cstr(&self, at: usize) -> Option<&str> {
        let rest = self.image.get(at..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        let bytes = &rest[..end];
        (!bytes.is_empty() && bytes.iter().all(|&c| (0x20..0x7f).contains(&c) || c == b'\t'))
            .then(|| std::str::from_utf8(bytes).ok())
            .flatten()
    }

    /// Reads the `{u32 kind, u32 pad, u64 ptr}` asset directory that follows the inline script strings.
    pub fn asset_records(&self) -> Result<Vec<(u32, u64)>> {
        let list = asset_list(&self.image)?;
        let count = list.string_count as usize;
        let ptrs_end = ASSET_LIST_END + count * 8;
        if ptrs_end > self.image.len() {
            bail!("{count} string pointers run past the image");
        }
        let mut at = ptrs_end;
        for i in 0..count {
            if u64_at(&self.image, ASSET_LIST_END + 8 * i) == STRING_INLINE {
                let Some(n) = self.image.get(at..).and_then(|rest| rest.iter().position(|&c| c == 0)) else {
                    bail!("unterminated script string {i} at {at:#x}");
                };
                at += n + 1;
            }
        }
        let align_at = (at + 7) & !7;
        let acount = list.asset_count as usize;
        let mut out = Vec::with_capacity(acount.min(1 << 20));
        for i in 0..acount {
            let o = align_at + i * 16;
            if o + 16 > self.image.len() {
                break;
            }
            out.push((u32_at(&self.image, o), u64_at(&self.image, o + 8)));
        }
        Ok(out)
    }
}

/// Zero-copy view over an S1 stream that optionally skips `0x4000`-byte `DB_AuthLoad` hash blocks
/// interleaved after every `0x800000` (8 MiB) of stream bytes.
struct StridedStream<'a> {
    tail: &'a [u8],
    stride: usize,
    gap: usize,
    logical_len: usize,
}

impl<'a> StridedStream<'a> {
    fn plain(tail: &'a [u8]) -> Self {
        Self { tail, stride: usize::MAX / 2, gap: 0, logical_len: tail.len() }
    }

    fn signed(tail: &'a [u8]) -> Self {
        Self::with_stride(tail, HASH_STRIDE, HASH_BYTES)
    }

    fn with_stride(tail: &'a [u8], stride: usize, gap: usize) -> Self {
        let period = stride + gap;
        let full = tail.len() / period;
        let rem = tail.len() % period;
        let logical_len = full * stride + rem.min(stride);
        Self { tail, stride, gap, logical_len }
    }

    fn slice(&self, logical_pos: usize, len: usize) -> Option<Cow<'a, [u8]>> {
        if len > self.logical_len.checked_sub(logical_pos)? {
            return None;
        }
        if len == 0 {
            return Some(Cow::Borrowed(&[]));
        }
        if self.gap == 0 {
            return Some(Cow::Borrowed(&self.tail[logical_pos..logical_pos + len]));
        }
        let period = self.stride + self.gap;
        let chunk = logical_pos / self.stride;
        let in_chunk = logical_pos % self.stride;
        if in_chunk + len <= self.stride {
            let phys = chunk * period + in_chunk;
            return Some(Cow::Borrowed(&self.tail[phys..phys + len]));
        }
        let mut out = Vec::with_capacity(len);
        let mut cur = logical_pos;
        let mut left = len;
        while left > 0 {
            let c = cur / self.stride;
            let off = cur % self.stride;
            let take = left.min(self.stride - off);
            let p = c * period + off;
            out.extend_from_slice(&self.tail[p..p + take]);
            cur += take;
            left -= take;
        }
        Some(Cow::Owned(out))
    }
}

struct StridedReader<'a> {
    stream: StridedStream<'a>,
    pos: usize,
}

impl Read for StridedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let avail = self.stream.logical_len.saturating_sub(self.pos);
        if avail == 0 || buf.is_empty() {
            return Ok(0);
        }
        let n = avail.min(buf.len());
        let slice = self.stream.slice(self.pos, n).expect("in-bounds strided read");
        buf[..n].copy_from_slice(&slice);
        self.pos += n;
        Ok(n)
    }
}

fn is_zlib_header(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] == 0x78 && matches!(b[1], 0x01 | 0x5e | 0x9c | 0xda)
}

/// Inflates an unsigned (`S1ffu100`) or signed (`S1ff0100`) S1-family fastfile to its zone image.
pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    let (header, table_end) = read_header(raw)?;
    if !header.signed && header.file_size != raw.len() as u64 {
        bail!("declared file size {:#x} != file length {:#x}", header.file_size, raw.len());
    }
    if header.compressor != COMP_ZLIB && header.compressor != COMP_LZ4 {
        return refuse(format!("S1-family compressor {} (zlib 1 or LZ4 4 are read here)", header.compressor));
    }

    // Locate the start of the compressed stream (skipping `{u64 file_size, u64 raw_size}` and,
    // for signed `S1ff0100` files, the `0x8000`-byte `S1ffs100` authentication block).
    let (stream, auth_before_sizes) = if header.signed {
        let auth_at_table_end = raw.get(table_end..table_end + 8) == Some(MAGIC_AUTH.as_slice());
        let base = if auth_at_table_end {
            table_end.checked_add(AUTH_BLOCK_SIZE).context("signed auth block overflow")?
        } else {
            // Standard AW/MWR/MW2R layout: `{u64 file_size, u64 raw_size}` at `table_end..table_end+16`,
            // then `0x8000`-byte `S1ffs100` auth block before the strided compressed stream.
            table_end.checked_add(16 + AUTH_BLOCK_SIZE).context("signed auth block overflow")?
        };
        if base > raw.len() {
            bail!("file ends inside the S1ff0100 authentication block ({} bytes, need at least {base:#x})", raw.len());
        }
        (StridedStream::signed(&raw[base..]), auth_at_table_end)
    } else {
        if table_end + 16 > raw.len() {
            bail!("file ends inside the payload preamble");
        }
        (StridedStream::plain(&raw[table_end + 16..]), false)
    };

    let image = if header.compressor == COMP_ZLIB {
        let mut start = 0usize;
        if auth_before_sizes {
            if let Some(head2) = stream.slice(0, 2) {
                if !is_zlib_header(&head2) && stream.slice(16, 2).is_some_and(|h| is_zlib_header(&h)) {
                    start = 16;
                }
            }
        }
        // the stream's own preamble repeats the file length, not the inflated size, so take the size from
        // the image's first word (it counts the 72-byte header) instead of guessing a ratio
        let mut dec = flate2::read::ZlibDecoder::new(StridedReader { stream, pos: start });
        let mut head = [0u8; 8];
        dec.read_exact(&mut head).context("inflating the zone (no size word)")?;
        let total = u64_at(&head, 0).checked_add(72).filter(|n| *n <= 8 << 30).with_context(|| format!("zone image declares {:#x} bytes", u64_at(&head, 0)))? as usize;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&head);
        dec.read_to_end(&mut out).context("inflating the zone")?;
        out
    } else {
        let mut pre_off = 0usize;
        let pre = match stream.slice(0, 12) {
            Some(p) => {
                let word = u32_at(&p, 8);
                if auth_before_sizes && ((word >> 24) as u8 != COMP_LZ4 || (word & 0xff_ffff) == 0) {
                    if let Some(p2) = stream.slice(16, 12) {
                        pre_off = 16;
                        p2
                    } else {
                        p
                    }
                } else {
                    p
                }
            }
            None => bail!("file ends inside the LZ4 preamble"),
        };
        let total = u64_at(&pre, 0) as usize;
        let word = u32_at(&pre, 8);
        let (block_size, codec) = ((word & 0xff_ffff) as usize, (word >> 24) as u8);
        if codec != COMP_LZ4 || block_size == 0 {
            bail!("unexpected LZ4 preamble {word:#x}");
        }
        let mut pos = pre_off + 12;
        let mut jobs: Vec<crate::oodle::Lz4Job<'_>> = Vec::new();
        let mut planned = 0usize;
        while planned < total {
            let Some(h) = stream.slice(pos, 8) else { bail!("file ends inside the block header of block {} (image {planned}/{total})", jobs.len()) };
            let (comp, raw_len) = (u32_at(&h, 0) as usize, u32_at(&h, 4) as usize);
            pos += 8;
            if raw_len == 0 || raw_len > 0x100_000 || comp == 0 {
                bail!("bad block header at {pos:#x} (compressed {comp:#x}, raw {raw_len:#x})");
            }
            let Some(src) = stream.slice(pos, comp) else {
                bail!("bad block header at {pos:#x} (compressed {comp:#x}, raw {raw_len:#x})");
            };
            jobs.push(crate::oodle::Lz4Job {
                index: jobs.len(),
                stream_off: pos,
                src,
                raw_len,
            });
            planned += raw_len;
            pos = (pos + comp + 3) & !3;
        }
        crate::oodle::decode_lz4_blocks(&jobs, &|j| format!("block at {:#x}", j.stream_off))?
    };
    if image.len() < 0x48 {
        bail!("zone image too small ({} bytes)", image.len());
    }
    let mut block_sizes = [0u64; 7];
    for (i, b) in block_sizes.iter_mut().enumerate() {
        *b = u64_at(&image, 0x10 + 8 * i);
    }
    Ok(Zone { header, image, block_sizes })
}

pub fn open(path: &Path) -> Result<Zone> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    open_bytes(&raw).with_context(|| path.display().to_string())
}

/// Returns the cached S1 derived index (`image_len`, `script_strings`, `asset_records`) for `path`,
/// inflating only when the file is uncached or modified on disk.
pub fn index_cached(path: &Path) -> Result<crate::zone_cache::ZoneIndexEntry> {
    crate::zone_cache::s1_index(path)
}

/// `atlas --s1info FILE...`: the container of unsigned S1-family fastfiles and their string tables.
pub fn command(args: &[String]) -> Result<()> {
    if args.is_empty() {
        bail!("usage: atlas --s1info FILE.ff...");
    }
    for path in args {
        let raw = std::fs::read(path).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
        match open_bytes(&raw) {
            Ok(z) => {
                let named = z.header.streams.iter().filter(|s| s.file_index != 0 || s.is_localized != 0).count();
                let tag = if z.header.signed { "S1ff0100" } else { "S1ffu100" };
                println!(
                    "{path}: {tag} version {}, {} bytes, image {} (size word {:#x} + {}, compressor {})",
                    z.header.version,
                    z.header.file_size,
                    z.image.len(),
                    u64_at(&z.image, 0),
                    72,
                    z.header.compressor
                );
                println!("  {} stream records, {named} naming a .pak/imagefile/soundfile, blocks {:?}", z.header.streams.len(), z.block_sizes);
                if let Ok(list) = z.asset_list() {
                    println!("  XAssetList: {} script strings, {} assets, globals {:#x}", list.string_count, list.asset_count, list.globals);
                    if let Ok(strs) = z.script_strings() {
                        let head: Vec<&str> = strs.iter().take(8).map(|s| s.as_deref().unwrap_or("<other zone>")).collect();
                        println!("    first strings: {head:?}");
                    }
                }
            }
            Err(e) => println!("{path}: {e:#}"),
        }
    }
    Ok(())
}

/// `atlas --s1dump FILE.ff OUT.bin`: write the inflated zone image (development aid).
pub fn command_dump(args: &[String]) -> Result<()> {
    let (Some(path), Some(out)) = (args.first(), args.get(1)) else {
        bail!("usage: atlas --s1dump FILE.ff OUT.bin");
    };
    let raw = std::fs::read(path).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
    let z = open_bytes(&raw)?;
    std::fs::write(out, &z.image).map_err(|e| anyhow::anyhow!("{out}: {e}"))?;
    println!("{path}: wrote {} bytes to {out}", z.image.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lz4_literal_block(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + data.len() / 255 + 4);
        if data.len() < 15 {
            out.push((data.len() as u8) << 4);
        } else {
            out.push(0xF0);
            let mut rem = data.len() - 15;
            while rem >= 255 {
                out.push(255);
                rem -= 255;
            }
            out.push(rem as u8);
        }
        out.extend_from_slice(data);
        out
    }

    fn sample_zone_image(payload_str: &str) -> Vec<u8> {
        let mut image = vec![0u8; ASSET_LIST_END + 8];
        image[ASSET_LIST_AT..ASSET_LIST_AT + 4].copy_from_slice(&1i32.to_le_bytes());
        image[ASSET_LIST_AT + 8..ASSET_LIST_AT + 16].copy_from_slice(&STRING_INLINE.to_le_bytes());
        image[ASSET_LIST_END..ASSET_LIST_END + 8].copy_from_slice(&STRING_INLINE.to_le_bytes());
        image.extend_from_slice(payload_str.as_bytes());
        image.push(0);
        let declared = (image.len() - 72) as u64;
        image[0..8].copy_from_slice(&declared.to_le_bytes());
        image
    }

    fn build_signed_s1_header(compressor: u8, file_size: u64, auth_after_sizes: bool) -> Vec<u8> {
        let mut raw = MAGIC_SIGNED.to_vec();
        raw.extend_from_slice(&VERSION_S1.to_le_bytes());
        raw.extend_from_slice(&[0u8, compressor, 8, 4, 0, 0, 0, 0]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes()); // scount = 0
        if auth_after_sizes {
            raw.extend_from_slice(&file_size.to_le_bytes());
            raw.extend_from_slice(&0u64.to_le_bytes());
        }
        let mut auth = vec![0u8; AUTH_BLOCK_SIZE];
        auth[..8].copy_from_slice(MAGIC_AUTH);
        raw.extend_from_slice(&auth);
        raw
    }

    fn interleave_hashes(stream: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(stream.len() + (stream.len() / HASH_STRIDE) * HASH_BYTES);
        let mut off = 0usize;
        while off < stream.len() {
            let take = (stream.len() - off).min(HASH_STRIDE);
            out.extend_from_slice(&stream[off..off + take]);
            off += take;
            if take == HASH_STRIDE && off < stream.len() {
                // Non-zero sentinel bytes so any failure to skip the hash block corrupts decompression.
                out.extend(std::iter::repeat_n(0xA5u8, HASH_BYTES));
            }
        }
        out
    }

    #[test]
    fn truncated_signed_zone_errors_cleanly() {
        let mut raw = MAGIC_SIGNED.to_vec();
        raw.extend_from_slice(&VERSION_S1.to_le_bytes());
        raw.extend_from_slice(&[0u8, COMP_LZ4, 8, 4, 0, 0, 0, 0]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&[0u8; 32]);
        let e = open_bytes(&raw).err().unwrap();
        assert!(e.to_string().contains("authentication block"), "{e:#}");
    }

    #[test]
    fn opens_signed_s1_zlib_and_lz4_with_interleaved_hash_blocks() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        // 1. Signed zlib zone (S1ffs100 after the 16-byte size preamble).
        let img = sample_zone_image("tag_signed_zlib");
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&img).unwrap();
        let zbytes = enc.finish().unwrap();
        let mut raw_z = build_signed_s1_header(COMP_ZLIB, 0, true);
        raw_z.extend_from_slice(&zbytes);
        let z = open_bytes(&raw_z).unwrap();
        assert!(z.header.signed);
        assert_eq!(z.image, img);
        assert_eq!(z.script_strings().unwrap(), vec![Some("tag_signed_zlib".to_string())]);

        // 2. Signed LZ4 zone crossing the 8 MiB (0x800000) hash-block boundary so an 0x4000 hash block
        //    splits an LZ4 block right down the middle.
        let mut big_img = sample_zone_image("tag_signed_lz4_big");
        let target_len = HASH_STRIDE + 0x20_000;
        big_img.resize(target_len, 0x3Cu8);
        let declared = (big_img.len() - 72) as u64;
        big_img[0..8].copy_from_slice(&declared.to_le_bytes());

        let mut logical = Vec::new();
        logical.extend_from_slice(&(big_img.len() as u64).to_le_bytes());
        let word: u32 = 0x10_000 | ((COMP_LZ4 as u32) << 24);
        logical.extend_from_slice(&word.to_le_bytes());
        for chunk in big_img.chunks(0x10_000) {
            let block = lz4_literal_block(chunk);
            logical.extend_from_slice(&(block.len() as u32).to_le_bytes());
            logical.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            logical.extend_from_slice(&block);
            while logical.len() % 4 != 0 {
                logical.push(0);
            }
        }
        let strided = interleave_hashes(&logical);
        assert!(strided.len() > logical.len() + HASH_BYTES - 1, "must contain an interleaved 0x4000 hash block");
        let mut raw_l = build_signed_s1_header(COMP_LZ4, 0, true);
        raw_l.extend_from_slice(&strided);
        let z2 = open_bytes(&raw_l).unwrap();
        assert!(z2.header.signed);
        assert_eq!(z2.image.len(), big_img.len());
        assert_eq!(z2.image, big_img);
        assert_eq!(z2.script_strings().unwrap(), vec![Some("tag_signed_lz4_big".to_string())]);

        // 3. Signed LZ4 zone where S1ffs100 sits directly at table_end.
        let img3 = sample_zone_image("tag_signed_alt_auth");
        let mut logical3 = Vec::new();
        logical3.extend_from_slice(&(img3.len() as u64).to_le_bytes());
        logical3.extend_from_slice(&word.to_le_bytes());
        let blk3 = lz4_literal_block(&img3);
        logical3.extend_from_slice(&(blk3.len() as u32).to_le_bytes());
        logical3.extend_from_slice(&(img3.len() as u32).to_le_bytes());
        logical3.extend_from_slice(&blk3);
        let mut raw_alt = build_signed_s1_header(COMP_LZ4, 0, false);
        raw_alt.extend_from_slice(&logical3);
        let z3 = open_bytes(&raw_alt).unwrap();
        assert!(z3.header.signed);
        assert_eq!(z3.image, img3);
    }

    #[test]
    fn rejects_other_magics() {
        let mut raw = b"IWffu100".to_vec();
        raw.extend_from_slice(&[0u8; 64]);
        assert!(open_bytes(&raw).is_err());
    }

    fn zone_with_image(image: Vec<u8>) -> Zone {
        Zone {
            header: Header { signed: false, version: VERSION_S1, allow_update: 0, compressor: COMP_ZLIB, streams: Vec::new(), file_size: 0 },
            image,
            block_sizes: [0; 7],
        }
    }

    #[test]
    fn asset_list_reads_the_five_fields() {
        let mut image = vec![0u8; ASSET_LIST_END];
        image[ASSET_LIST_AT..ASSET_LIST_AT + 4].copy_from_slice(&3i32.to_le_bytes());
        image[ASSET_LIST_AT + 8..ASSET_LIST_AT + 16].copy_from_slice(&STRING_INLINE.to_le_bytes());
        image[ASSET_LIST_AT + 0x10..ASSET_LIST_AT + 0x14].copy_from_slice(&4i32.to_le_bytes());
        image[ASSET_LIST_AT + 0x18..ASSET_LIST_AT + 0x20].copy_from_slice(&STRING_INLINE.to_le_bytes());
        image[ASSET_LIST_AT + 0x20..ASSET_LIST_AT + 0x28].copy_from_slice(&0x1234u64.to_le_bytes());
        assert_eq!(
            asset_list(&image).unwrap(),
            AssetList { string_count: 3, strings: STRING_INLINE, asset_count: 4, assets: STRING_INLINE, globals: 0x1234 }
        );
        let mut negative = image.clone();
        negative[ASSET_LIST_AT..ASSET_LIST_AT + 4].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(asset_list(&negative).is_err());
    }

    #[test]
    fn script_strings_read_the_inline_text_in_order() {
        let count = 3usize;
        let mut image = vec![0u8; ASSET_LIST_END + count * 8];
        image[ASSET_LIST_AT..ASSET_LIST_AT + 4].copy_from_slice(&(count as i32).to_le_bytes());
        image[ASSET_LIST_AT + 8..ASSET_LIST_AT + 16].copy_from_slice(&STRING_INLINE.to_le_bytes());
        let slots = [STRING_INLINE, 0, STRING_INLINE]; // middle slot belongs to another zone
        for (i, v) in slots.iter().enumerate() {
            image[ASSET_LIST_END + 8 * i..ASSET_LIST_END + 8 * i + 8].copy_from_slice(&v.to_le_bytes());
        }
        image.extend_from_slice(b"alpha\0beta\0");
        assert_eq!(
            zone_with_image(image.clone()).script_strings().unwrap(),
            vec![Some("alpha".to_string()), None, Some("beta".to_string())]
        );
        // a pointer array that runs past the image is an error, not a slice panic
        let mut truncated = image.clone();
        truncated.truncate(ASSET_LIST_END + 8);
        assert!(zone_with_image(truncated).script_strings().is_err());
    }

    #[test]
    fn short_payloads_error_instead_of_panicking() {
        // file_size word equals the file length, so read_header accepts it; the preamble then does not fit
        for compressor in [COMP_ZLIB, COMP_LZ4] {
            let mut raw = b"S1ffu100".to_vec();
            raw.extend_from_slice(&VERSION_S1.to_le_bytes());
            raw.extend_from_slice(&[0u8, compressor, 8, 4, 0, 0, 0, 0]);
            raw.extend_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(&0u32.to_le_bytes()); // scount
            raw.extend_from_slice(&36u64.to_le_bytes()); // declared file size == raw.len()
            assert_eq!(raw.len(), 36);
            let e = open_bytes(&raw).err().expect("short preamble must be an error");
            assert!(e.to_string().contains("preamble"), "compressor {compressor}: {e:#}");
        }
    }

    #[test]
    fn stream_records_parse() {
        let mut raw = b"S1ffu100".to_vec();
        // +0x08 version, +0x0c allowUpdate, +0x0d compressor, +0x0e pointer size, +0x0f long size,
        // +0x10..0x18 fileTime, then scount at +0x18
        raw.extend_from_slice(&66u32.to_le_bytes());
        raw.extend_from_slice(&[1u8, COMP_ZLIB, 8, 4, 0, 0, 0, 0]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&2u32.to_le_bytes());
        for (start, end, idx) in [(0x600000u64, 0x13c0000u64, 96u16), (0u64, 0u64, 0u16)] {
            raw.extend_from_slice(&start.to_le_bytes());
            raw.extend_from_slice(&end.to_le_bytes());
            raw.extend_from_slice(&idx.to_le_bytes());
            raw.extend_from_slice(&[0u8; 6]);
        }
        // the declared file size word that opens the payload
        let size_at = raw.len();
        raw.extend_from_slice(&size_at.to_le_bytes());
        let (h, pos) = read_header(&raw).unwrap();
        assert_eq!((h.version, h.compressor, h.streams.len(), pos), (66, COMP_ZLIB, 2, 0x1c + 48));
        assert_eq!((h.streams[0].start, h.streams[0].file_index), (0x600000, 96));
    }

// ---- real game files (skipped when the install folder is not given) --------------------------------

use std::path::{Path, PathBuf};

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn zone_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            zone_files(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
            out.push(p);
        }
    }
}

/// Every `S1ffu100` and `S1ff0100` zone under `CODOL_TEST_MWR` opens with the size word, block table,
/// `XAssetList`, and inline script strings intact.
#[test]
fn real_mwr_zones_open_or_are_refused() {
    let Some(root) = env_dir("CODOL_TEST_MWR") else {
        eprintln!("SKIP: CODOL_TEST_MWR not set in this process");
        return;
    };
    let mut files = Vec::new();
    zone_files(&root, &mut files);
    eprintln!("CODOL_TEST_MWR={} -> {} zone files", root.display(), files.len());
    assert!(files.len() > 1000, "{} zones", files.len());
    let (mut unsigned, mut signed, mut other) = (0usize, 0usize, 0usize);
    for f in &files {
        let raw = std::fs::read(f).unwrap();
        match open_bytes(&raw) {
            Ok(z) => {
                if z.header.signed {
                    signed += 1;
                } else {
                    unsigned += 1;
                    assert_eq!(z.header.file_size as usize, raw.len(), "{}", f.display());
                }
                // the size word counts the 72-byte image header plus the stream
                let declared = u64_at(&z.image, 0);
                assert_eq!(declared + 72, z.image.len() as u64, "{}: size {declared:#x} vs image {:#x}", f.display(), z.image.len());
                // XAssetList and its inline string table must be readable on every zone
                let list = z.asset_list().unwrap_or_else(|e| panic!("{}: {e:#}", f.display()));
                let strings = z.script_strings().unwrap_or_else(|e| panic!("{}: {e:#}", f.display()));
                assert_eq!(strings.len(), list.string_count as usize, "{}", f.display());
            }
            Err(e) if e.downcast_ref::<Refused>().is_some() => other += 1,
            Err(_) => {
                // `hmw-mod/zone/hmw_launcher.ff` is 64 bytes of ASCII '0': a placeholder, not a zone.
                // Anything else that is neither a zone nor refused must fail this test.
                assert!(raw == [b'0'; 64], "{} is neither a zone nor the '0' placeholder", f.display());
                other += 1;
            }
        }
    }
    assert!(unsigned >= 200, "{unsigned} unsigned zones (of {})", files.len());
    assert!(signed > 0, "the folder holds signed zones too");
    assert!(other <= 1, "{other} zones neither opened nor refused");
}

/// The zones the layout was measured on keep their recorded block sizes, `XAssetList` and script strings.
#[test]
fn real_mwr_zones_keep_their_measured_shape() {
    let Some(root) = env_dir("CODOL_TEST_MWR") else { return };
    let cases: [(&str, [u64; 7], i32, i32); 4] = [
        ("hmw-mod/zone/deu_hmw_common.ff", [0x3118, 0, 0, 0xc273, 0, 0, 0], 0, 778),
        ("hmw-usermaps/mp_abandon/mp_abandon_load.ff", [0x1fbb1c, 0, 0x70, 0x6ac, 0, 8, 0], 0, 7),
        ("hmw-mod/zone/hmw_post_gfx.ff", [0x1dd1b0c4, 0, 0x358, 0x18f54f1, 0, 0xb40, 0], 141, 1258),
        ("ac130.ff", [0x600090, 0, 0x3ee10, 0x1194075c, 0, 0x2208, 0x22df4], 4050, 5854),
    ];
    let mut seen = 0;
    for (name, blocks, strings, assets) in cases {
        let p = root.join(name);
        assert!(p.is_file(), "{} is missing from CODOL_TEST_MWR", p.display());
        seen += 1;
        let z = open(&p).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(z.block_sizes, blocks, "{name}");
        let declared = u64_at(&z.image, 0);
        assert_eq!(declared + 72, z.image.len() as u64, "{name}");
        let list = z.asset_list().unwrap();
        assert_eq!((list.string_count, list.asset_count), (strings, assets), "{name}");
        let got = z.script_strings().unwrap();
        assert_eq!(got.len(), strings as usize, "{name}");
        // the text starts at `0x70 + count * 8`: ac130 opens with a pooled slot, then an empty string
        if strings > 0 {
            assert!(got.iter().any(|s| s.is_some()), "{name}: no inline text");
        }
        if name.ends_with("ac130.ff") {
            assert_eq!((got[0].as_deref(), got[1].as_deref(), got[2].as_deref()), (None, Some(""), Some("tag_driver")), "{name}");
        }
        if name.ends_with("hmw_post_gfx.ff") {
            assert_eq!(got[0].as_deref(), Some("tag_origin"), "{name}");
        }
    }
    assert_eq!(seen, cases.len(), "measured zones were skipped");
}
}
