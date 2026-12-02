//! Infinity Ward `.pak` stream package reader (`imagefile*.pak` for Ghosts,
//! `assetfile*.pak` for Infinite Warfare).
//!
//! Ghosts (`IWffu100` v565) and Infinite Warfare (`IWff0100` v1619) store
//! streamed mip maps and surface payloads in numbered `.pak` files alongside
//! the zones. Each `.pak` is opened lazily by index and sliced by `(offset, size)`.

use anyhow::{Context, Result, bail};
use flate2::read::ZlibDecoder;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PakKind {
    /// Ghosts `imagefile*.pak` (`IWffu100` v565)
    Ghosts,
    /// Infinite Warfare `assetfile*.pak` (`IWff0100` v1619)
    InfiniteWarfare,
    /// Generic raw/zlib-framed `.pak`
    Generic,
}

#[derive(Debug)]
pub struct PakFile {
    pub index: u32,
    pub path: PathBuf,
    pub kind: PakKind,
    pub size: u64,
}

/// Discovers and reads numbered `.pak` archives under a game folder.
#[derive(Debug, Default)]
pub struct PakStore {
    pub files: BTreeMap<u32, PakFile>,
}

fn parse_pak_index(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".pak")?;
    let digits: String = stem.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect();
    if digits.is_empty() { None } else { digits.parse().ok() }
}

impl PakStore {
    pub fn discover(root: &Path) -> Self {
        Self::discover_filtered(root, None)
    }

    /// Discovers only `.pak` files whose filename starts with `prefix` (case-insensitive),
    /// e.g. `"imagefile"` or `"soundfile"`, so Ghosts `imagefile1.pak` and `soundfile1.pak`
    /// never collide on index `1`.
    pub fn discover_prefix(root: &Path, prefix: &str) -> Self {
        Self::discover_filtered(root, Some(prefix))
    }

    fn discover_filtered(root: &Path, prefix: Option<&str>) -> Self {
        let mut store = Self::default();
        let prefix_lower = prefix.map(|p| p.to_ascii_lowercase());
        let mut dirs = vec![root.to_path_buf()];
        for sub in ["zone", "zone/all", "zone/english", "main", "english", "all"] {
            dirs.push(root.join(sub));
        }
        for d in dirs {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|n| n.to_str()) else { continue };
                let lower = fname.to_ascii_lowercase();
                if !lower.ends_with(".pak") {
                    continue;
                }
                if let Some(ref pfx) = prefix_lower {
                    if !lower.starts_with(pfx.as_str()) {
                        continue;
                    }
                }
                let Some(idx) = parse_pak_index(fname) else { continue };
                let Ok(meta) = e.metadata() else { continue };
                let mut head = [0u8; 12];
                let kind = if File::open(&p).and_then(|mut f| f.read_exact(&mut head)).is_ok() {
                    match (&head[..8], u32::from_le_bytes(head[8..12].try_into().unwrap_or([0; 4]))) {
                        (b"IWffu100" | b"IWff0100", 565) => PakKind::Ghosts,
                        (b"IWff0100" | b"IWffu100", 1619) => PakKind::InfiniteWarfare,
                        _ => PakKind::Generic,
                    }
                } else {
                    PakKind::Generic
                };
                store.files.entry(idx).or_insert(PakFile { index: idx, path: p, kind, size: meta.len() });
            }
        }
        store
    }

    /// Reads `size` bytes at `offset` from `.pak` #`index`, inflating zlib (`78 9c`/`78 da`/`78 01`)
    /// or LZ4 payloads when `expected_uncompressed` is provided.
    pub fn read_slice(&self, index: u32, offset: u64, size: usize, expected_uncompressed: Option<usize>) -> Result<Vec<u8>> {
        let pf = self.files.get(&index).with_context(|| format!("missing pak #{index}"))?;
        if offset.saturating_add(size as u64) > pf.size {
            bail!("pak #{index} slice {offset:#x}+{size:#x} exceeds file size {:#x}", pf.size);
        }
        let mut f = File::open(&pf.path).with_context(|| pf.path.display().to_string())?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; size];
        f.read_exact(&mut buf)?;

        if buf.len() >= 2 && buf[0] == 0x78 && matches!(buf[1], 0x01 | 0x5E | 0x9C | 0xDA) {
            let mut out = Vec::new();
            if ZlibDecoder::new(&buf[..]).read_to_end(&mut out).is_ok() && !out.is_empty() {
                return Ok(out);
            }
        }
        if let Some(uncomp) = expected_uncompressed {
            if uncomp > buf.len() {
                if let Ok(out) = lz4_flex::block::decompress(&buf, uncomp) {
                    return Ok(out);
                }
            }
        }
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numbered_pak_names() {
        assert_eq!(parse_pak_index("imagefile1.pak"), Some(1));
        assert_eq!(parse_pak_index("imagefile153.pak"), Some(153));
        assert_eq!(parse_pak_index("assetfile42.pak"), Some(42));
        assert_eq!(parse_pak_index("misc.pak"), None);
    }

    #[test]
    fn reads_and_inflates_zlib_slice() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("atlas-pak-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pak_path = dir.join("imagefile7.pak");
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"hello ghosts pak").unwrap();
        let z = enc.finish().unwrap();
        let mut raw = vec![0u8; 64];
        raw.extend_from_slice(&z);
        std::fs::write(&pak_path, &raw).unwrap();

        let store = PakStore::discover(&dir);
        assert_eq!(store.files.len(), 1);
        let got = store.read_slice(7, 64, z.len(), None).unwrap();
        assert_eq!(got, b"hello ghosts pak");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
