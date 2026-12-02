//! Infinite Warfare fastfiles (`IWff0100`, version 1619).
//!
//! These files are **not encrypted**. What the engine calls "signed" is one 256-byte RSA signature held in
//! an `IWffs100` block at `+0xe8`, plus `0x4000`-byte `DB_AuthLoad` hash blocks (512 × SHA-256)
//! interleaved every `0x800000` (8 MiB) of stream bytes. The payload itself is **LZ4** in an `IWC` framing:
//!
//! ```text
//! +0x00  magic "IWff0100", u32 version 1619
//! +0x18  u64 total: the uncompressed size of the stream (equals the IWC total on every zone measured)
//! +0xd0  u64 the file length (567 of the 682 zones here; the rest keep a different value there)
//! +0xe8  "IWffs100" + u32 0 + 256-byte RSA signature
//! STREAM 8-byte-aligned at `stream_base = stream_at - 1` (`0x80e8` on most zones):
//!          every `0x800000` bytes of stream data is followed by a `0x4000`-byte hash block to skip;
//!          inside the resulting contiguous stream:
//!            u8 0x02, "IWC"
//!            u64 total        uncompressed size of the whole stream
//!            u32 word         blockSize | codec << 24  (0x04010000: codec 4 = LZ4, 64 KiB blocks)
//!            blocks, until the decoded size reaches `total`:
//!              u32 compressed, u32 raw, u32 0
//!              `compressed` bytes of LZ4 block data; the next header is 4-byte aligned in the stream
//! ```
//!
//! The decoded stream is the zone image: it opens with a script-string table (a count, then pointer
//! slots holding `0xfffffffffffffffe` where the 32-bit engines put `u32::MAX`, then the text). The
//! region between the signature and the stream (`0x100..0x80e8` on most zones) holds asset names in
//! the clear and is not needed to decode.
//!
//! Where this comes from: measured on all 682 zones in `D:\Games\iw_game_files`. `iw7_ship.exe` is
//! Steam-DRM-wrapped (a cleartext stub at the entry point, then `.text` at 7.99 bits entropy), so the
//! framing was recovered directly from the files.

use anyhow::{Context, Result, bail};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub const MAGIC: &[u8; 8] = b"IWff0100";
pub const VERSION_IW7: u32 = 1619;
/// Marks the compressed stream; preceded by one `0x02` byte at `stream_base` and followed by
/// `{u64 total, u32 blockSize|codec<<24}`.
pub const STREAM_MAGIC: &[u8; 3] = b"IWC";
/// `word >> 24` on every zone measured.
const CODEC_LZ4: u32 = 4;
/// Offset of the first block header relative to `stream_base` (`u8 0x02 + "IWC" + u64 total + u32 word`).
const PREAMBLE: usize = 16;
/// `DB_AuthLoad` inserts one 16 KiB hash block after every 8 MiB of stream bytes.
const HASH_STRIDE: usize = 0x80_0000;
const HASH_BYTES: usize = 0x4000;

/// One 24-byte `XStreamFile` entry from an IW7 fastfile header (`shared_streams` or `image_streams`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XStreamFile {
    pub offset: u64,
    pub offset_end: u64,
    pub file_index: u16,
    pub is_localized: bool,
}

/// The fixed part of an IW7 header plus its external stream tables, all readable without any key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    /// `+0x18`: the uncompressed size of the stream (matches the IWC total on every zone measured).
    pub declared_total: u64,
    /// `+0x30..0x80`: declared size of each of the 10 `XFileBlock` memory blocks.
    pub block_sizes: [u64; 10],
    /// External shared-asset blobs in `assetfile{file_index}.pak` (`+0xc4` count, entries at `+0xd0`).
    pub shared_streams: Vec<XStreamFile>,
    /// Streamed image mip slices in `imagefile{file_index}.pak` (`+0xcc` count, right after `shared_streams`).
    pub image_streams: Vec<XStreamFile>,
    /// File length field immediately following the stream tables (`+0xd0` when both tables are empty).
    pub declared_size: u64,
    /// Offset of `"IWC"` (`0x80e9` on most zones; `stream_at - 1` is the 8-byte-aligned stream base).
    pub stream_at: usize,
    /// The file's length.
    pub file_len: usize,
}

impl Header {
    /// True when `+0xd0` really is this file's length (the common variant).
    pub fn size_matches(&self) -> bool {
        self.declared_size == self.file_len as u64
    }
}

/// An opened IW7 zone.
pub struct Zone {
    pub header: Header,
    /// The decoded zone image: a string table (count, `0xfe`-marked slots, text), then the asset stream.
    pub image: Vec<u8>,
    /// Game installation root (used to locate sibling `assetfile*.pak` shared asset streams).
    pub root: Option<PathBuf>,
}

/// One asset record parsed from the IW7 `XAssetList` directory.
#[derive(Clone, Copy, Debug)]
pub struct AssetRecord {
    pub kind: u32,
    pub ptr: u64,
}

impl Zone {
    /// Reads the inline script-string table (`u32 count` at `+0x00`, followed by `count`
    /// `u64` pointer slots holding `0xfffffffffffffffe` for inline strings, then NUL-terminated text).
    pub fn script_strings(&self) -> Vec<Option<String>> {
        if self.image.len() < 16 {
            return Vec::new();
        }
        // Scan first 0x80 bytes for the `0xfffffffffffffffe` pointer table start
        let Some(table_pos) = self.image.get(..0x100.min(self.image.len())).and_then(|head| {
            head.windows(8).position(|w| u64::from_le_bytes(w.try_into().unwrap()) == 0xFFFF_FFFF_FFFF_FFFE)
        }) else {
            return Vec::new();
        };
        if table_pos < 8 {
            return Vec::new();
        }
        let count = u32_at(&self.image, table_pos.saturating_sub(8)) as usize;
        let ptrs_end = table_pos + count.saturating_mul(8);
        if count == 0 || count > 1_000_000 || ptrs_end > self.image.len() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count);
        let mut at = ptrs_end;
        for i in 0..count {
            let p = u64_at(&self.image, table_pos + i * 8);
            if p != 0xFFFF_FFFF_FFFF_FFFE {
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

    /// Scans printable NUL-terminated asset names / paths in the zone image (for quick inventory).
    pub fn printable_strings(&self, limit: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut start = None;
        for (i, &b) in self.image.iter().enumerate() {
            if (0x20..0x7f).contains(&b) {
                if start.is_none() {
                    start = Some(i);
                }
            } else if b == 0 {
                if let Some(s) = start.take() {
                    if i - s >= 4 {
                        if let Ok(txt) = std::str::from_utf8(&self.image[s..i]) {
                            out.push(txt.to_string());
                            if out.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            } else {
                start = None;
            }
        }
        out
    }
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn read_stream_table(raw: &[u8], off: usize, count: usize) -> Option<Vec<XStreamFile>> {
    let bytes = count.checked_mul(24)?;
    if off.checked_add(bytes)? > raw.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = off + i * 24;
        out.push(XStreamFile {
            offset: u64_at(raw, base),
            offset_end: u64_at(raw, base + 8),
            file_index: u16::from_le_bytes(raw[base + 16..base + 18].try_into().unwrap()),
            is_localized: raw[base + 18] != 0,
        });
    }
    Some(out)
}

/// Reads the IW7 header. `raw` must be the whole file: the stream is located by scanning it.
pub fn read_header(raw: &[u8]) -> Result<Header> {
    if raw.len() < 0xd8 {
        bail!("too short for an IW7 fastfile ({} bytes)", raw.len());
    }
    if &raw[..8] != MAGIC {
        bail!("not an IW7 fastfile ({:?})", String::from_utf8_lossy(&raw[..8]));
    }
    let version = u32_at(raw, 8);
    if version != VERSION_IW7 {
        bail!("IW7 fastfile version {version} ({VERSION_IW7} expected)");
    }
    let mut block_sizes = [0u64; 10];
    for (i, slot) in block_sizes.iter_mut().enumerate() {
        *slot = u64_at(raw, 0x30 + i * 8);
    }
    let shared_count = u32_at(raw, 0xc4) as usize;
    let image_count = u32_at(raw, 0xcc) as usize;
    let shared_streams = read_stream_table(raw, 0xd0, shared_count).unwrap_or_default();
    let img_off = 0xd0 + shared_streams.len() * 24;
    let image_streams = read_stream_table(raw, img_off, image_count).unwrap_or_default();
    let after_tables = img_off + image_streams.len() * 24;
    let declared_size = if after_tables + 8 <= raw.len() {
        u64_at(raw, after_tables)
    } else {
        u64_at(raw, 0xd0)
    };
    let expected_base = after_tables + 0x8018;
    let stream_at = if raw.get(expected_base..expected_base + 4) == Some(b"\x02IWC") {
        expected_base + 1
    } else if let Some(rel) = find(&raw[after_tables.min(raw.len())..], STREAM_MAGIC) {
        after_tables + rel
    } else if let Some(pos) = find(raw, STREAM_MAGIC) {
        pos
    } else {
        bail!("no IWC stream in the file");
    };
    if stream_at == 0 {
        bail!("IWC stream at offset 0");
    }
    Ok(Header {
        version,
        declared_total: u64_at(raw, 0x18),
        block_sizes,
        shared_streams,
        image_streams,
        declared_size,
        stream_at,
        file_len: raw.len(),
    })
}

/// Inflates a raw `0x02 "IWC"` LZ4 stream (either plain, as in `imagefile*.pak`, or `DB_AuthLoad`
/// hashed every `0x800000` bytes with `0x4000`-byte hash blocks, as in `.ff` / `assetfile*.pak`).
pub fn inflate_iwc_stream(tail: &[u8], hashed: bool) -> Result<Vec<u8>> {
    let stream = if hashed {
        StridedStream::new(tail, HASH_STRIDE, HASH_BYTES)
    } else {
        StridedStream::new(tail, tail.len().max(1), 0)
    };
    let Some(pre) = stream.slice(0, PREAMBLE) else {
        bail!("file ends inside the IWC preamble");
    };
    if &pre[1..4] != STREAM_MAGIC {
        bail!("missing IWC stream magic");
    }
    let total = u64_at(&pre, 4) as usize;
    let word = u32_at(&pre, 12);
    let (block_size, codec) = ((word & 0xff_ffff) as usize, word >> 24);
    if total == 0 || total > 8 << 30 {
        bail!("stream declares {total:#x} bytes");
    }
    if codec != CODEC_LZ4 || block_size == 0 {
        bail!("stream codec {codec}, block size {block_size:#x} (LZ4 expected)");
    }
    let mut jobs: Vec<crate::oodle::Lz4Job<'_>> = Vec::new();
    let mut pos = PREAMBLE;
    let mut planned = 0usize;
    let mut blocks = 0u32;
    while planned < total {
        let Some(h) = stream.slice(pos, 12) else {
            bail!("stream ends inside block {blocks} (image {planned}/{total})");
        };
        let (comp, block_raw, flags) = (u32_at(&h, 0) as usize, u32_at(&h, 4) as usize, u32_at(&h, 8));
        if comp == 0 || block_raw == 0 || block_raw > block_size || flags != 0 {
            bail!("bad block {blocks} header at {pos:#x} (compressed {comp:#x}, raw {block_raw:#x}, flags {flags:#x})");
        }
        let Some(src) = stream.slice(pos + 12, comp) else {
            bail!("bad block {blocks} header at {pos:#x} (compressed {comp:#x}, raw {block_raw:#x}, flags {flags:#x})");
        };
        jobs.push(crate::oodle::Lz4Job {
            index: blocks as usize,
            stream_off: pos,
            src,
            raw_len: block_raw,
        });
        planned += block_raw;
        pos = (pos + 12 + comp + 3) & !3;
        blocks += 1;
    }
    if planned != total {
        bail!("stream decoded {planned} bytes, {total} declared");
    }
    crate::oodle::decode_lz4_blocks(&jobs, &|j| format!("block {} at stream+{:#x}", j.index, j.stream_off))
}

/// Inflates a signed `IWffs100` slice from an `assetfile*.pak` (locates the `"IWC"` stream past
/// the signature + auth hash preamble and inflates with `DB_AuthLoad` hash-block skipping).
pub fn inflate_assetfile_slice(slice: &[u8]) -> Result<Vec<u8>> {
    let hashed = slice.starts_with(b"IWffs100");
    let stream_base = if hashed && slice.len() >= 0x8004 && &slice[0x8000..0x8004] == b"\x02IWC" {
        0x8000
    } else if !hashed && slice.len() >= 4 && &slice[0..4] == b"\x02IWC" {
        0
    } else {
        let search_from = if hashed && slice.len() > 0x10c { 0x10c } else { 0 };
        let Some(rel) = find(&slice[search_from..], STREAM_MAGIC) else {
            bail!("no IWC stream in IW7 assetfile slice ({} bytes)", slice.len());
        };
        let at = search_from + rel;
        if at == 0 {
            bail!("IWC stream at offset 0 in assetfile slice");
        }
        at - 1
    };
    inflate_iwc_stream(&slice[stream_base..], hashed)
}

fn find(hay: &[u8], needle: &[u8; 3]) -> Option<usize> {
    hay.windows(3).position(|w| w == needle)
}

/// Zero-copy view over an IW7 stream with `0x4000`-byte hash blocks interleaved every `0x800000` bytes.
/// Borrows directly from `raw` for blocks inside an 8 MiB window and only allocates for the single block
/// straddling each 8 MiB boundary.
struct StridedStream<'a> {
    tail: &'a [u8],
    stride: usize,
    gap: usize,
    logical_len: usize,
}

impl<'a> StridedStream<'a> {
    fn new(tail: &'a [u8], stride: usize, gap: usize) -> Self {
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

/// Inflates an IW7 fastfile to its zone image.
pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    let header = read_header(raw)?;
    let stream_base = header.stream_at - 1;
    let image = inflate_iwc_stream(&raw[stream_base..], true)?;
    if header.declared_total != 0 && header.declared_total != image.len() as u64 {
        bail!("stream is {} bytes but the header declares {:#x}", image.len(), header.declared_total);
    }
    Ok(Zone { header, image, root: None })
}

fn find_game_root(path: &Path) -> PathBuf {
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

/// Opens and inflates a file.
pub fn open(path: &Path) -> Result<Zone> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    let mut z = open_bytes(&raw)?;
    z.root = Some(find_game_root(path));
    Ok(z)
}

/// Loads and inflates every `shared_streams` slice from sibling `assetfile*.pak` archives.
///
/// In Infinite Warfare (`iw7`), shared `XModelSurfs`, `Material`, and `GfxImage` assets live in
/// `assetfile{file_index}.pak` and are loaded into the front of `BLOCK_VIRTUAL` before the zone's
/// own `XAssetList` is walked.
pub fn load_shared_streams(zone: &Zone) -> Vec<Vec<u8>> {
    use std::collections::HashMap;
    use std::io::{Read, Seek, SeekFrom};

    if zone.header.shared_streams.is_empty() {
        return Vec::new();
    }
    let Some(root) = zone.root.as_deref() else {
        return Vec::new();
    };
    let pak = crate::pak::PakStore::discover_prefix(root, "assetfile");
    if pak.files.is_empty() {
        return Vec::new();
    }
    let mut handles: HashMap<u16, std::fs::File> = HashMap::new();
    let mut out = Vec::with_capacity(zone.header.shared_streams.len());
    for s in &zone.header.shared_streams {
        let len = s.offset_end.saturating_sub(s.offset) as usize;
        if len == 0 {
            out.push(Vec::new());
            continue;
        }
        let Some(pf) = pak.files.get(&(s.file_index as u32)) else {
            out.push(Vec::new());
            continue;
        };
        let f = match handles.entry(s.file_index) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let Ok(file) = std::fs::File::open(&pf.path) else {
                    out.push(Vec::new());
                    continue;
                };
                e.insert(file)
            }
        };
        if f.seek(SeekFrom::Start(s.offset)).is_err() {
            out.push(Vec::new());
            continue;
        }
        let mut raw = vec![0u8; len];
        if f.read_exact(&mut raw).is_err() {
            out.push(Vec::new());
            continue;
        }
        match inflate_assetfile_slice(&raw) {
            Ok(dec) => out.push(dec),
            Err(_) => out.push(Vec::new()),
        }
    }
    out
}

/// Returns the cached IW7 derived index (`image_len`, `script_strings`) for `path`,
/// inflating only when the file is uncached or modified on disk.
pub fn index_cached(path: &Path) -> Result<crate::zone_cache::ZoneIndexEntry> {
    crate::zone_cache::iw7_index(path)
}

/// `atlas --iw7info FILE.ff...`: the header, the stream and the decoded image size.
pub fn command(args: &[String]) -> Result<()> {
    if args.is_empty() {
        bail!("usage: atlas --iw7info FILE.ff...");
    }
    for path in args {
        match open(Path::new(path)) {
            Ok(z) => println!(
                "{path}: IWff0100 v{}, stream at {:#x}, image {} bytes, {} left after the stream (size word {})",
                z.header.version,
                z.header.stream_at,
                z.image.len(),
                z.header.file_len.saturating_sub(z.header.stream_at),
                if z.header.size_matches() { "matches" } else { "differs" }
            ),
            Err(e) => println!("{path}: {e:#}"),
        }
    }
    Ok(())
}

/// `atlas --iw7dump FILE.ff OUT.bin`: write the decoded zone image (development aid).
pub fn command_dump(args: &[String]) -> Result<()> {
    let (Some(path), Some(out)) = (args.first(), args.get(1)) else {
        bail!("usage: atlas --iw7dump FILE.ff OUT.bin");
    };
    let z = open(Path::new(path))?;
    std::fs::write(out, &z.image).map_err(|e| anyhow::anyhow!("{out}: {e}"))?;
    println!("{path}: wrote {} bytes to {out}", z.image.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An LZ4 block of literals only: `min(len,15) << 4`, the usual length extension, then the bytes.
    fn literal_block(data: &[u8]) -> Vec<u8> {
        let mut out = vec![(data.len().min(15) as u8) << 4];
        if data.len() >= 15 {
            let mut rest = data.len() - 15;
            while rest >= 255 {
                out.push(255);
                rest -= 255;
            }
            out.push(rest as u8);
        }
        out.extend_from_slice(data);
        out
    }

    /// A whole fastfile around one stream of `blocks`, each expanding to `raw`.
    fn synthetic(total: usize, blocks: &[(usize, Vec<u8>)]) -> Vec<u8> {
        let mut raw = vec![0u8; 0xd8]; // real header is 0xd8+ bytes before the 8-byte-aligned stream base
        raw[..8].copy_from_slice(MAGIC);
        raw[8..12].copy_from_slice(&VERSION_IW7.to_le_bytes());
        raw[0x18..0x20].copy_from_slice(&(total as u64).to_le_bytes());
        raw.push(0x02);
        raw.extend_from_slice(STREAM_MAGIC);
        raw.extend_from_slice(&(total as u64).to_le_bytes());
        raw.extend_from_slice(&0x0401_0000u32.to_le_bytes()); // LZ4, 64 KiB blocks
        for (raw_len, data) in blocks {
            raw.extend_from_slice(&(data.len() as u32).to_le_bytes());
            raw.extend_from_slice(&(*raw_len as u32).to_le_bytes());
            raw.extend_from_slice(&0u32.to_le_bytes());
            raw.extend_from_slice(data);
            while raw.len() % 4 != 0 {
                raw.push(0);
            }
        }
        raw
    }

    #[test]
    fn reads_the_header_and_finds_the_stream() {
        let raw = synthetic(16, &[(16, literal_block(b"0123456789abcdef"))]);
        let h = read_header(&raw).unwrap();
        assert_eq!(h.version, VERSION_IW7);
        assert_eq!(h.declared_total, 16);
        assert_eq!(h.stream_at, 0xd9);
        assert_eq!(raw[h.stream_at..h.stream_at + 3], *STREAM_MAGIC);
    }

    #[test]
    fn inflates_the_blocks_to_the_declared_total() {
        let raw = synthetic(32, &[(16, literal_block(b"AAAAAAAAAAAAAAAA")), (16, literal_block(b"BBBBBBBBBBBBBBBB"))]);
        let z = open_bytes(&raw).unwrap();
        assert_eq!(z.image, b"AAAAAAAAAAAAAAAABBBBBBBBBBBBBBBB");
        // a wrong declared total is an error, not a short decode
        let mut bad = raw.clone();
        bad[0x18..0x20].copy_from_slice(&31u64.to_le_bytes());
        assert!(open_bytes(&bad).is_err());
    }

    #[test]
    fn rejects_other_magics_and_versions() {
        let mut raw = synthetic(16, &[(16, literal_block(b"0123456789abcdef"))]);
        raw[..8].copy_from_slice(b"IWffu100");
        assert!(open_bytes(&raw).is_err_and(|e| e.to_string().contains("not an IW7")));
        let mut old = synthetic(16, &[(16, literal_block(b"0123456789abcdef"))]);
        old[8..12].copy_from_slice(&66u32.to_le_bytes());
        assert!(open_bytes(&old).is_err_and(|e| e.to_string().contains("version")));
        assert!(open_bytes(&[0u8; 0x200]).is_err());
    }

    #[test]
    fn strided_stream_borrows_inside_chunks_and_stitches_across_hash_gaps() {
        // Logical stream "0123456789ABCDEF" split into 6-byte chunks separated by 4-byte 'XXXX' hash gaps.
        let raw = b"012345XXXX6789ABXXXXCDEF";
        let s = StridedStream::new(raw, 6, 4);
        assert_eq!(s.logical_len, 16);
        assert!(matches!(s.slice(1, 4), Some(Cow::Borrowed(b"1234"))));
        assert_eq!(s.slice(4, 9).unwrap().as_ref(), b"456789ABC");
        assert_eq!(s.slice(0, 16).unwrap().as_ref(), b"0123456789ABCDEF");
        assert!(s.slice(13, 4).is_none());

        // A file ending inside a trailing hash gap ignores the gap bytes.
        let with_trailing_gap = b"012345XXXX6789ABXXXX";
        assert_eq!(StridedStream::new(with_trailing_gap, 6, 4).logical_len, 12);
    }

    #[test]
    fn index_cached_serves_unchanged_and_reloads_modified() {
        let dir = std::env::temp_dir().join(format!("atlas_iw7_idx_cache_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.ff");
        let mut img = vec![0u8; 8];
        img[..4].copy_from_slice(&2u32.to_le_bytes());
        img.extend_from_slice(&0xFFFF_FFFF_FFFF_FFFEu64.to_le_bytes());
        img.extend_from_slice(&0u64.to_le_bytes());
        img.extend_from_slice(b"tag_flash\0");
        let raw = synthetic(img.len(), &[(img.len(), literal_block(&img))]);
        std::fs::write(&path, &raw).unwrap();

        let first = index_cached(&path).unwrap();
        assert_eq!(first.image_len, img.len() as u64);
        assert_eq!(first.script_strings, vec![Some("tag_flash".into()), None]);
        let second = index_cached(&path).unwrap();
        assert_eq!(second, first);

        img.extend_from_slice(b"extra\0");
        let raw2 = synthetic(img.len(), &[(img.len(), literal_block(&img))]);
        std::fs::write(&path, &raw2).unwrap();
        let third = index_cached(&path).unwrap();
        assert_eq!(third.image_len, img.len() as u64);

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- real game files (skipped when the install folder is not given) --------------------------------

    fn zone_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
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

    /// Every `IWff0100` zone under `CODOL_TEST_IW7` inflates to exactly the size its header declares, and
    /// the stream sits at `0x80e9` on most of them.
    #[test]
    fn real_iw7_zones_inflate_to_their_declared_size() {
        let Some(root) = std::env::var_os("CODOL_TEST_IW7").map(std::path::PathBuf::from) else {
            eprintln!("SKIP: CODOL_TEST_IW7 not set");
            return;
        };
        let mut files = Vec::new();
        zone_files(&root, &mut files);
        eprintln!("CODOL_TEST_IW7={} -> {} zones", root.display(), files.len());
        assert!(files.len() > 500, "{} zones", files.len());
        let (mut ok, mut at_80e9) = (0usize, 0usize);
        for f in &files {
            let raw = std::fs::read(f).unwrap();
            let z = open_bytes(&raw).unwrap_or_else(|e| panic!("{}: {e:#}", f.display()));
            assert_eq!(z.image.len() as u64, z.header.declared_total, "{}", f.display());
            ok += 1;
            if z.header.stream_at == 0x80e9 {
                at_80e9 += 1;
            }
        }
        assert_eq!(ok, files.len());
        assert!(at_80e9 > 400, "only {at_80e9} of {} carry the stream at 0x80e9", files.len());
    }
}
