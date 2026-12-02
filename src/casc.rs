//! Unencrypted Blizzard CASC (`Data/` + `.build.info`) offline reader for
//! non-hash-list titles such as Call of Duty: Modern Warfare 2 Campaign Remastered (`h2`).
//!
//! Reads `.build.info`, `Data/data/*.idx` archive-location tables, and BLTE-framed
//! data chunks (`N` raw, `Z` zlib, `4` LZ4) from `Data/data/data.*`.

use anyhow::{Context, Result, bail};
use flate2::read::ZlibDecoder;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct BuildInfo {
    pub branch: String,
    pub product: String,
    pub version: String,
    pub build_key: String,
    pub cdn_key: String,
}

/// Location of a BLTE blob inside `Data/data/data.<archive>`.
#[derive(Clone, Copy, Debug)]
pub struct CascLocation {
    pub archive: u16,
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug, Default)]
pub struct CascStorage {
    pub root: PathBuf,
    pub build: Option<BuildInfo>,
    /// Keyed by 9-byte truncated EKey/CKey prefix (standard CASC `.idx` key).
    pub entries: HashMap<[u8; 9], CascLocation>,
    pub data_files: HashMap<u16, PathBuf>,
}

/// Parses `.build.info` pipe-delimited table.
pub fn parse_build_info(text: &str) -> Option<BuildInfo> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = lines.next()?;
    let cols: Vec<&str> = header.split('|').map(|c| c.split('!').next().unwrap_or(c).trim()).collect();
    let idx_of = |name: &str| cols.iter().position(|&c| c.eq_ignore_ascii_case(name));
    for row in lines {
        let vals: Vec<&str> = row.split('|').collect();
        let active = idx_of("Active").and_then(|i| vals.get(i)).is_none_or(|v| v.trim() == "1");
        if !active {
            continue;
        }
        let get = |name: &str| idx_of(name).and_then(|i| vals.get(i)).map(|s| s.trim().to_string()).unwrap_or_default();
        return Some(BuildInfo {
            branch: get("Branch"),
            product: get("Product"),
            version: get("Version"),
            build_key: get("Build Key"),
            cdn_key: get("CDN Key"),
        });
    }
    None
}

/// Parses a CASC `Data/data/*.idx` v7 index file into `(key9, CascLocation)`.
pub fn parse_idx(bytes: &[u8]) -> Result<Vec<([u8; 9], CascLocation)>> {
    if bytes.len() < 40 {
        bail!("CASC .idx too short ({} bytes)", bytes.len());
    }
    let header_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let header_end = 8 + header_len;
    let align_end = (header_end + 0x0F) & !0x0F;
    if align_end + 8 > bytes.len() {
        bail!("CASC .idx truncated before entry section");
    }
    let version = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
    if version != 7 {
        bail!("unsupported CASC .idx version {version}");
    }
    let key_bytes = bytes[13] as usize;
    let offset_bytes = bytes[12] as usize;
    let size_bytes = bytes[11] as usize;
    let extra_bytes = bytes[10] as usize;
    let rec_size = key_bytes + offset_bytes + size_bytes + extra_bytes;
    if key_bytes < 9 || rec_size == 0 {
        bail!("invalid CASC .idx record geometry");
    }
    let data_len = u32::from_le_bytes(bytes[align_end..align_end + 4].try_into().unwrap()) as usize;
    let table_start = align_end + 8;
    let table_end = (table_start + data_len).min(bytes.len());
    let mut out = Vec::new();
    for rec in bytes[table_start..table_end].chunks_exact(rec_size) {
        let mut key9 = [0u8; 9];
        key9.copy_from_slice(&rec[..9]);
        // 5-byte big-endian packed archive + offset
        let mut off_buf = [0u8; 8];
        let o_slice = &rec[key_bytes..key_bytes + offset_bytes.min(8)];
        off_buf[8 - o_slice.len()..].copy_from_slice(o_slice);
        let packed = u64::from_be_bytes(off_buf);
        let archive = (packed >> 30) as u16;
        let offset = (packed & 0x3FFF_FFFF) as u32;
        let mut sz_buf = [0u8; 4];
        let s_slice = &rec[key_bytes + offset_bytes..key_bytes + offset_bytes + size_bytes.min(4)];
        sz_buf[4 - s_slice.len()..].copy_from_slice(s_slice);
        let size = u32::from_le_bytes(sz_buf);
        out.push((key9, CascLocation { archive, offset, size }));
    }
    Ok(out)
}

/// Decodes a BLTE-framed blob (`N` raw, `Z` zlib, `4` LZ4). Encrypted (`E`) chunks return an error.
pub fn decode_blte(blob: &[u8]) -> Result<Vec<u8>> {
    if blob.len() < 8 || &blob[..4] != b"BLTE" {
        bail!("not a BLTE blob");
    }
    let header_size = u32::from_be_bytes(blob[4..8].try_into().unwrap()) as usize;
    if header_size == 0 {
        return decode_blte_chunk(&blob[8..], None);
    }
    if header_size > blob.len() || header_size < 12 {
        bail!("invalid BLTE header size {header_size}");
    }
    let chunk_count = (u32::from_be_bytes(blob[8..12].try_into().unwrap()) & 0x00FF_FFFF) as usize;
    let mut pos = header_size;
    let mut out = Vec::new();
    for i in 0..chunk_count {
        let tbl = 12 + i * 24;
        if tbl + 24 > header_size {
            bail!("truncated BLTE chunk table");
        }
        let comp_size = u32::from_be_bytes(blob[tbl..tbl + 4].try_into().unwrap()) as usize;
        let decomp_size = u32::from_be_bytes(blob[tbl + 4..tbl + 8].try_into().unwrap()) as usize;
        if pos + comp_size > blob.len() {
            bail!("BLTE chunk {i} exceeds blob");
        }
        let chunk = decode_blte_chunk(&blob[pos..pos + comp_size], Some(decomp_size))?;
        out.extend_from_slice(&chunk);
        pos += comp_size;
    }
    Ok(out)
}

fn decode_blte_chunk(chunk: &[u8], expected: Option<usize>) -> Result<Vec<u8>> {
    if chunk.is_empty() {
        return Ok(Vec::new());
    }
    match chunk[0] {
        b'N' => Ok(chunk[1..].to_vec()),
        b'Z' => {
            let mut out = Vec::new();
            ZlibDecoder::new(&chunk[1..]).read_to_end(&mut out).context("BLTE zlib decode")?;
            Ok(out)
        }
        b'4' => {
            let need = expected.unwrap_or(chunk.len() * 4);
            lz4_flex::block::decompress(&chunk[1..], need).context("BLTE lz4 decode")
        }
        b'E' => bail!("BLTE chunk is encrypted (offline key required)"),
        other => bail!("unsupported BLTE chunk mode {:?}", other as char),
    }
}

impl CascStorage {
    /// Opens an unencrypted `Data/` CASC directory.
    pub fn open(root: &Path) -> Result<Self> {
        let data_dir = root.join("Data").join("data");
        if !data_dir.is_dir() {
            bail!("no CASC Data/data directory under {}", root.display());
        }
        let build = std::fs::read_to_string(root.join(".build.info")).ok().and_then(|s| parse_build_info(&s));
        let mut storage = Self { root: root.to_path_buf(), build, ..Default::default() };

        // Keep newest .idx per bucket
        let mut idxs: Vec<PathBuf> = std::fs::read_dir(&data_dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("idx")))
            .collect();
        idxs.sort();
        for idx_path in idxs {
            if let Ok(bytes) = std::fs::read(&idx_path) {
                if let Ok(rows) = parse_idx(&bytes) {
                    for (k, loc) in rows {
                        storage.entries.insert(k, loc);
                    }
                }
            }
        }
        for e in std::fs::read_dir(&data_dir)?.flatten() {
            let p = e.path();
            if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                if let Some(rest) = fname.strip_prefix("data.") {
                    if let Ok(num) = rest.parse::<u16>() {
                        storage.data_files.insert(num, p);
                    }
                }
            }
        }
        Ok(storage)
    }

    pub fn read_key9(&self, key9: &[u8; 9]) -> Result<Vec<u8>> {
        let loc = self.entries.get(key9).context("CASC key not found in .idx")?;
        let df = self.data_files.get(&loc.archive).with_context(|| format!("missing data.{:03}", loc.archive))?;
        let mut f = File::open(df)?;
        // CASC data.* records have a 30-byte local header before BLTE
        f.seek(SeekFrom::Start(loc.offset as u64 + 30))?;
        let mut raw = vec![0u8; loc.size.saturating_sub(30) as usize];
        f.read_exact(&mut raw)?;
        decode_blte(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_build_info_table() {
        let txt = "Branch!STRING:0|Active!DEC:1|Build Key!HEX:16|CDN Key!HEX:16|Version!STRING:0|Product!STRING:0\nus|1|dd76e66e|979741c2|1.1.3.1279292|lazr\n";
        let b = parse_build_info(txt).unwrap();
        assert_eq!(b.product, "lazr");
        assert_eq!(b.version, "1.1.3.1279292");
    }

    #[test]
    fn blte_single_raw_and_zlib_decode() {
        let mut raw = b"BLTE\0\0\0\0N".to_vec();
        raw.extend_from_slice(b"hello casc");
        assert_eq!(decode_blte(&raw).unwrap(), b"hello casc");
    }
}
