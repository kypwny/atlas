//! S1-family fastfiles: Advanced Warfare, Modern Warfare Remastered (and its mods h1-mod/hmw-mod) and
//! Infinite Warfare. The unsigned container and the zone image's script-string table.
//!
//! Container (`S1ffu100`, version 66):
//! - Header: u32 version 66, u8 allowUpdate, u8 compressor (1 = zlib one-shot, 4 = LZ4 blocks), u8 pointer
//!   size (8), u8 long size (4), u32 fileTime, u32 `scount` at `+0x18`, then `scount` 24-byte stream
//!   records `{u64 start, u64 end, u16 fileIndex, u16 isLocalized, u16 pad[3]}` from `+0x1c`.
//! - Payload at `0x1c + scount * 24`: u64 file size (equals the file length on every zone seen).
//!   zlib (compressor 1): one `78 da` stream, as in `hmw-mod/zone/deu_hmw_common.ff` (0xf38b bytes from
//!   0x3500) and every `_load` zone. LZ4 (compressor 4): u64 compressed, u64 raw, u64 uncompressed,
//!   u32 `blockSize | codec << 24`, then per block u32 compressed, u32 raw and LZ4-block data, 4-byte
//!   aligned (`ac130.ff`: 5,872 blocks to 0x16efcfac, ending exactly at the file end).
//! - `S1ff0100` (signed) is refused: body is the `S1ffs100` authentication block plus hash tables and
//!   high-entropy stream blocks (no zlib/LZ4/deflate payload anywhere), and this reader holds no keys.
//!   Infinite Warfare's `IWff0100` v1619 is recognised only so a folder survey can name it.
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
use std::io::Read;
use std::path::Path;

pub const MAGIC_UNSIGNED: &[u8; 8] = b"S1ffu100";
pub const MAGIC_SIGNED: &[u8; 8] = b"S1ff0100";
pub const VERSION_S1: u32 = 66;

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

/// The fixed part of an unsigned S1-family header.
#[derive(Debug, Clone)]
pub struct Header {
    pub version: u32,
    pub allow_update: u8,
    pub compressor: u8,
    pub streams: Vec<StreamRecord>,
    /// Declared file size (the file length for every zone on disk).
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

/// Parses the header; returns it and the offset of its payload.
pub fn read_header(raw: &[u8]) -> Result<(Header, usize)> {
    if raw.len() < 0x1c {
        bail!("too short for a fastfile ({} bytes)", raw.len());
    }
    if &raw[..8] == MAGIC_SIGNED {
        return refuse("S1ff0100: signed (a 256-byte RSA signature in an S1ffs100 block); the payload codec of signed zones is not implemented");
    }
    if &raw[..8] != MAGIC_UNSIGNED {
        bail!("not an unsigned S1-family fastfile ({:?})", String::from_utf8_lossy(&raw[..8.min(raw.len())]));
    }
    let version = u32_at(raw, 8);
    if version != VERSION_S1 {
        bail!("S1-family fastfile version {version} (66 expected)");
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
    let file_size = u64_at(raw, table_end);
    Ok((Header { version, allow_update, compressor, streams, file_size }, table_end))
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
}

/// Inflates an unsigned S1-family fastfile to its zone image.
pub fn open_bytes(raw: &[u8]) -> Result<Zone> {
    let (header, mut pos) = read_header(raw)?;
    if header.file_size != raw.len() as u64 {
        bail!("declared file size {:#x} != file length {:#x}", header.file_size, raw.len());
    }
    if header.compressor != COMP_ZLIB && header.compressor != COMP_LZ4 {
        return refuse(format!("S1-family compressor {} (zlib 1 or LZ4 4 are read here)", header.compressor));
    }
    let image = if header.compressor == COMP_ZLIB {
        // `{u64 compressed, u64 raw}` then one zlib stream
        if pos + 16 > raw.len() {
            bail!("file ends inside the zlib preamble");
        }
        pos += 16;
        // the stream's own preamble repeats the file length, not the inflated size, so take the size from
        // the image's first word (it counts the 72-byte header) instead of guessing a ratio
        let mut dec = flate2::read::ZlibDecoder::new(&raw[pos..]);
        let mut head = [0u8; 8];
        dec.read_exact(&mut head).context("inflating the zone (no size word)")?;
        let total = u64_at(&head, 0).checked_add(72).filter(|n| *n <= 8 << 30).with_context(|| format!("zone image declares {:#x} bytes", u64_at(&head, 0)))? as usize;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&head);
        dec.read_to_end(&mut out).context("inflating the zone")?;
        out
    } else {
        if pos + 28 > raw.len() {
            bail!("file ends inside the LZ4 preamble");
        }
        let total = u64_at(raw, pos + 16) as usize;
        let word = u32_at(raw, pos + 24);
        let (block_size, codec) = ((word & 0xff_ffff) as usize, (word >> 24) as u8);
        if codec != COMP_LZ4 || block_size == 0 {
            bail!("unexpected LZ4 preamble {word:#x}");
        }
        pos += 28;
        let mut image: Vec<u8> = Vec::new();
        image.try_reserve(total + 256).map_err(|_| anyhow::anyhow!("cannot allocate {total} bytes"))?;
        while image.len() < total {
            let Some(h) = raw.get(pos..pos + 8) else { bail!("file ends inside the block header of block {} (image {}/{total})", image.len(), image.len()) };
            let (comp, raw_len) = (u32_at(h, 0) as usize, u32_at(h, 4) as usize);
            pos += 8;
            if raw_len == 0 || raw_len > 0x100_000 || comp == 0 || pos + comp > raw.len() {
                bail!("bad block header at {pos:#x} (compressed {comp:#x}, raw {raw_len:#x})");
            }
            crate::oodle::lz4_block_append(&raw[pos..pos + comp], raw_len, &mut image).with_context(|| format!("block at {pos:#x}"))?;
            pos = (pos + comp + 3) & !3;
        }
        image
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
                println!(
                    "{path}: S1ffu100 version {}, {} bytes, image {} (size word {:#x} + {}, compressor {})",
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

    #[test]
    fn refuses_signed_zones() {
        let mut raw = b"S1ff0100".to_vec();
        raw.extend_from_slice(&[0u8; 64]);
        let e = open_bytes(&raw).err().unwrap();
        assert!(e.downcast_ref::<Refused>().is_some(), "{e:#}");
    }

    #[test]
    fn rejects_other_magics() {
        let mut raw = b"IWffu100".to_vec();
        raw.extend_from_slice(&[0u8; 64]);
        assert!(open_bytes(&raw).is_err());
    }

    fn zone_with_image(image: Vec<u8>) -> Zone {
        Zone {
            header: Header { version: VERSION_S1, allow_update: 0, compressor: COMP_ZLIB, streams: Vec::new(), file_size: 0 },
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

/// Every unsigned `S1ffu100` zone under `CODOL_TEST_MWR` opens with the size word and block table the
/// header promises; every signed `S1ff0100` zone is refused (never read as garbage).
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
                unsigned += 1;
                assert_eq!(z.header.file_size as usize, raw.len(), "{}", f.display());
                // the size word counts the 72-byte image header plus the stream
                let declared = u64_at(&z.image, 0);
                assert_eq!(declared + 72, z.image.len() as u64, "{}: size {declared:#x} vs image {:#x}", f.display(), z.image.len());
                // XAssetList and its inline string table must be readable on every unsigned zone
                let list = z.asset_list().unwrap_or_else(|e| panic!("{}: {e:#}", f.display()));
                let strings = z.script_strings().unwrap_or_else(|e| panic!("{}: {e:#}", f.display()));
                assert_eq!(strings.len(), list.string_count as usize, "{}", f.display());
            }
            Err(e) if e.downcast_ref::<Refused>().is_some() => signed += 1,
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
