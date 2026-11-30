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
use std::path::Path;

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

/// The fixed part of an IW7 header, all of it readable without any key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    /// `+0x18`: the uncompressed size of the stream (matches the IWC total on every zone measured).
    pub declared_total: u64,
    /// `+0xd0`: the file length on the 567 zones of the common variant.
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
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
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
    let Some(stream_at) = find(raw, STREAM_MAGIC) else {
        bail!("no IWC stream in the file");
    };
    if stream_at == 0 {
        bail!("IWC stream at offset 0");
    }
    Ok(Header {
        version,
        declared_total: u64_at(raw, 0x18),
        declared_size: u64_at(raw, 0xd0),
        stream_at,
        file_len: raw.len(),
    })
}

fn find(hay: &[u8], needle: &[u8; 3]) -> Option<usize> {
    hay.windows(3).position(|w| w == needle)
}

/// Strips the `0x4000`-byte hash blocks interleaved every `0x800000` bytes from `stream_base`.
/// Zero-copy when the stream fits inside one 8 MiB chunk.
fn strip_hash_blocks(raw: &[u8], stream_base: usize) -> Cow<'_, [u8]> {
    let tail = &raw[stream_base..];
    if tail.len() <= HASH_STRIDE {
        return Cow::Borrowed(tail);
    }
    let mut out = Vec::with_capacity(tail.len());
    let mut pos = 0;
    while pos < tail.len() {
        let end = (pos + HASH_STRIDE).min(tail.len());
        out.extend_from_slice(&tail[pos..end]);
        pos = end.saturating_add(HASH_BYTES);
    }
    Cow::Owned(out)
}

/// Inflates an IW7 fastfile to its zone image.
pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    let header = read_header(raw)?;
    let stream_base = header.stream_at - 1;
    let stream = strip_hash_blocks(raw, stream_base);
    if stream.len() < PREAMBLE {
        bail!("file ends inside the IWC preamble");
    }
    let total = u64_at(&stream, 4) as usize;
    let word = u32_at(&stream, 12);
    let (block_size, codec) = ((word & 0xff_ffff) as usize, word >> 24);
    if total == 0 || total > 8 << 30 {
        bail!("stream declares {total:#x} bytes");
    }
    if codec != CODEC_LZ4 || block_size == 0 {
        bail!("stream codec {codec}, block size {block_size:#x} (LZ4 expected)");
    }
    let mut image: Vec<u8> = Vec::new();
    image.try_reserve(total).map_err(|_| anyhow::anyhow!("cannot allocate {total} bytes"))?;
    let mut pos = PREAMBLE;
    let mut blocks = 0u32;
    while image.len() < total {
        let Some(h) = stream.get(pos..pos + 12) else {
            bail!("stream ends inside block {blocks} (image {}/{total})", image.len());
        };
        let (comp, block_raw, flags) = (u32_at(h, 0) as usize, u32_at(h, 4) as usize, u32_at(h, 8));
        if comp == 0 || block_raw == 0 || block_raw > block_size || flags != 0 || pos + 12 + comp > stream.len() {
            bail!("bad block {blocks} header at {pos:#x} (compressed {comp:#x}, raw {block_raw:#x}, flags {flags:#x})");
        }
        crate::oodle::lz4_block_append(&stream[pos + 12..pos + 12 + comp], block_raw, &mut image)
            .with_context(|| format!("block {blocks} at stream+{pos:#x}"))?;
        pos = (pos + 12 + comp + 3) & !3;
        blocks += 1;
    }
    if image.len() != total {
        bail!("stream decoded {} bytes, {total} declared", image.len());
    }
    if header.declared_total != 0 && header.declared_total != total as u64 {
        bail!("stream is {total} bytes but the header declares {:#x}", header.declared_total);
    }
    Ok(Zone { header, image })
}

/// Opens and inflates a file.
pub fn open(path: &Path) -> Result<Zone> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    open_bytes(&raw)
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
