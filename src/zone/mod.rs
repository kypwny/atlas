//! CoDOL zone images: the container (`fastfile`), the directory (this file) and the stream replay.

pub mod cursor;
pub mod addon;
pub mod audit;
pub mod backend;
pub mod compile;
pub mod compile_tier2;
pub mod convert;
pub mod convert_basic;
pub mod convert_cli;
pub mod convert_clip;
pub mod convert_codol;
pub mod convert_dev;
pub mod convert_engine;
pub mod convert_fx;
pub mod convert_from_codol;
pub mod convert_gfx;
pub mod convert_iw3;
pub mod convert_iw3_world;
pub mod convert_iw5;
pub mod convert_model;
pub mod convert_nx1;
pub mod convert_sound;
pub mod convert_world;
pub mod convert_zone;
pub mod const_zone;
pub mod export;
pub mod fastfile;
pub mod hq;
pub mod h2;
pub mod iw_assets;
pub mod linker;
pub mod iw_world;
pub mod iw6;
pub mod iw6_assets;
pub mod iw6_walk;
pub mod iw6_world;
pub mod iw7;
pub mod iw7_assets;
pub mod iw7_walk;
pub mod iw7_world;
pub mod s1;
pub mod s2;
pub mod export_map;
pub mod csg;
pub mod mapsrc;
pub mod mapscene;
pub mod scatter;
pub mod spatial;
pub mod ncs;
pub mod mapwrite;
pub mod mapedit;
pub mod colltree;
pub mod clipwrite;
pub mod worldwrite;
pub mod terrain;
pub mod replay;
pub mod stock;
pub mod t4_t5;
pub mod t6;
pub mod t6_anims;
pub mod t6_models;
pub mod t6_files;
pub mod t6_rebuild;
pub mod t6_write;
pub mod t6_world;
pub mod usermap;
pub mod nx1;
pub mod newtitles;
pub mod schema_walk;
pub mod world;
pub mod writer;
mod replay_more;
mod replay_world;

use anyhow::{Context, Result, bail};

/// Total inflated bytes the shared zone cache keeps alive for reuse across `Zone::open_shared`
/// and `schema_walk::ZoneImage::open_shared`.
const ZONE_CACHE_BUDGET: usize = 256 << 20;

/// Drops all inflated zones currently held in the in-memory shared cache.
pub fn clear_zone_cache() {
    let mut c = ZONE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.clear();
}

enum SharedZone {
    Codol(std::sync::Arc<Zone>),
    Schema(schema_walk::Game, std::sync::Arc<schema_walk::ZoneImage>),
}

impl SharedZone {
    fn bytes(&self) -> usize {
        match self {
            SharedZone::Codol(z) => z.data.len(),
            SharedZone::Schema(_, z) => z.image.len(),
        }
    }
}

struct CacheEntry {
    path: std::path::PathBuf,
    len: u64,
    mtime: Option<std::time::SystemTime>,
    zone: SharedZone,
}

static ZONE_CACHE: std::sync::Mutex<Vec<CacheEntry>> = std::sync::Mutex::new(Vec::new());

fn file_stamp(path: &std::path::Path) -> Result<(std::path::PathBuf, u64, Option<std::time::SystemTime>)> {
    let meta = std::fs::metadata(path).with_context(|| path.display().to_string())?;
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok((canon, meta.len(), meta.modified().ok()))
}

fn insert_cached(cache: &mut Vec<CacheEntry>, entry: CacheEntry, budget: usize) {
    cache.retain(|e| e.path != entry.path);
    cache.push(entry);
    let mut total: usize = cache.iter().map(|e| e.zone.bytes()).sum();
    while cache.len() > 1 && total > budget {
        total -= cache.remove(0).zone.bytes();
    }
}

pub(crate) fn open_schema_shared(game: schema_walk::Game, path: &std::path::Path) -> Result<std::sync::Arc<schema_walk::ZoneImage>> {
    let (canon, len, mtime) = file_stamp(path)?;
    {
        let mut c = ZONE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = c.iter().position(|e| {
            e.path == canon && e.len == len && e.mtime == mtime && matches!(&e.zone, SharedZone::Schema(g, _) if *g == game)
        }) {
            let hit = c.remove(i);
            let SharedZone::Schema(_, ref z) = hit.zone else { unreachable!() };
            let out = z.clone();
            c.push(hit);
            return Ok(out);
        }
    }
    let bytes = std::fs::read(&canon).with_context(|| path.display().to_string())?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = std::sync::Arc::new(
        schema_walk::ZoneImage::open(game, &stem, &bytes).with_context(|| format!("opening {}", path.display()))?,
    );
    let mut c = ZONE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    insert_cached(&mut c, CacheEntry { path: canon, len, mtime, zone: SharedZone::Schema(game, zone.clone()) }, ZONE_CACHE_BUDGET);
    Ok(zone)
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    cursor::le_u32(b, o).unwrap_or(0)
}

pub fn u16_at(b: &[u8], o: usize) -> u32 {
    u32::from(cursor::le_u16(b, o).unwrap_or(0))
}

/// One directory entry.
#[derive(Clone, Copy, Debug)]
pub struct AssetEntry {
    pub asset_type: u32,
    /// Offset of the asset's first byte in the zone image.
    pub start: usize,
    pub extent: usize,
    pub reference: u32,
}

/// An inflated zone: 40-byte header, block sizes, script-string pool, asset directory, then the asset stream.
pub struct Zone {
    pub version: u32,
    pub data: Vec<u8>,
    pub block_sizes: [u32; 8],
    pub string_count: usize,
    pub table_offset: usize,
    pub assets: Vec<AssetEntry>,
}

impl Zone {
    /// Validates the layout like the server loader (`CODOL_OpenZoneImage`): the directory's extents must tile the
    /// stream exactly.
    pub fn from_image(version: u32, data: Vec<u8>) -> Result<Zone> {
        let size = data.len();
        if size < 0x38 || u32_at(&data, 0) as usize != size - 0x28 {
            bail!("zone size field does not match the image ({size} bytes)");
        }
        let string_count = u32_at(&data, 0x28) as usize;
        let asset_count = u32_at(&data, 0x30) as usize;
        let mut block_sizes = [0u32; 8];
        for (i, b) in block_sizes.iter_mut().enumerate() {
            *b = u32_at(&data, 8 + 4 * i);
        }
        let pointers = 0x38;
        if string_count > (size - pointers) / 4 {
            bail!("string count out of range");
        }
        let mut pos = pointers + string_count * 4;
        for i in 0..string_count {
            if u32_at(&data, pointers + 4 * i) == u32::MAX {
                let Some(n) = data[pos..].iter().position(|&c| c == 0) else { bail!("unterminated script string") };
                pos += n + 1;
            }
        }
        let table_offset = pos;
        if asset_count > (size - pos) / 16 {
            bail!("asset count out of range");
        }
        let mut end = pos + asset_count * 16;
        let mut assets = Vec::with_capacity(asset_count);
        for i in 0..asset_count {
            let e = pos + 16 * i;
            let (offset, extent) = (u32_at(&data, e + 4) as usize, u32_at(&data, e + 12) as usize);
            if offset > size - 0x28 || offset + 0x28 != end || extent > size - end {
                bail!("asset {i}: extent does not continue the stream");
            }
            assets.push(AssetEntry { asset_type: u32_at(&data, e), start: offset + 0x28, extent, reference: u32_at(&data, e + 8) });
            end += extent;
        }
        if end != size {
            bail!("asset extents end at {end}, image is {size} bytes");
        }
        Ok(Zone { version, data, block_sizes, string_count, table_offset, assets })
    }

    pub fn open(path: &std::path::Path, key: &fastfile::ArchiveKey) -> Result<Zone> {
        let o = fastfile::open(path, key)?;
        Zone::from_image(o.version, o.image)
    }

    /// Like [`Zone::open`], but shares one inflated image between callers. Entries are keyed by path, size and
    /// modification time (a changed file is re-read) and the least recently used go once the total passes
    /// `ZONE_CACHE_BUDGET` bytes. The newest entry is always kept, however large.
    pub fn open_shared(path: &std::path::Path, key: &fastfile::ArchiveKey) -> Result<std::sync::Arc<Zone>> {
        let (canon, len, mtime) = file_stamp(path)?;
        {
            let mut c = ZONE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = c.iter().position(|e| {
                e.path == canon && e.len == len && e.mtime == mtime && matches!(e.zone, SharedZone::Codol(_))
            }) {
                let hit = c.remove(i);
                let SharedZone::Codol(ref z) = hit.zone else { unreachable!() };
                let out = z.clone();
                c.push(hit);
                return Ok(out);
            }
        }
        // inflate outside the lock so other zones can load meanwhile
        let zone = std::sync::Arc::new(Zone::open(&canon, key)?);
        let mut c = ZONE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        insert_cached(&mut c, CacheEntry { path: canon, len, mtime, zone: SharedZone::Codol(zone.clone()) }, ZONE_CACHE_BUDGET);
        Ok(zone)
    }

    /// Script strings in order; `None` for entries that reference another zone's pool.
    pub fn script_strings(&self) -> Vec<Option<String>> {
        let mut pos = 0x38 + self.string_count * 4;
        (0..self.string_count)
            .map(|i| {
                if u32_at(&self.data, 0x38 + 4 * i) == u32::MAX {
                    let n = self.data[pos..].iter().position(|&c| c == 0).unwrap();
                    let s = String::from_utf8_lossy(&self.data[pos..pos + n]).into_owned();
                    pos += n + 1;
                    Some(s)
                } else {
                    None
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Arc;

    fn synthetic_iw3_fastfile(image_len: usize) -> Vec<u8> {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
        enc.write_all(&vec![0u8; image_len.max(64)]).unwrap();
        let compressed = enc.finish().unwrap();
        let mut raw = b"IWffu100".to_vec();
        raw.extend_from_slice(&5u32.to_le_bytes());
        raw.extend_from_slice(&compressed);
        raw
    }

    #[test]
    fn shared_cache_reuses_unchanged_zones_and_reloads_modified_ones() {
        let path = std::env::temp_dir().join(format!("atlas-zone-cache-{}.ff", std::process::id()));
        std::fs::write(&path, synthetic_iw3_fastfile(64)).unwrap();

        let first = schema_walk::ZoneImage::open_shared(schema_walk::Game::Iw3, &path).unwrap();
        let second = schema_walk::ZoneImage::open_shared(schema_walk::Game::Iw3, &path).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "second open should share the cached Arc");

        std::fs::write(&path, synthetic_iw3_fastfile(128)).unwrap();
        let third = schema_walk::ZoneImage::open_shared(schema_walk::Game::Iw3, &path).unwrap();
        assert!(!Arc::ptr_eq(&first, &third), "modified file should reload");
        assert_eq!(third.image.len(), 128);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lru_evicts_oldest_entries_above_budget_but_keeps_newest() {
        let entry = |name: &str, size: usize| CacheEntry {
            path: std::path::PathBuf::from(name),
            len: size as u64,
            mtime: None,
            zone: SharedZone::Schema(
                schema_walk::Game::Iw3,
                Arc::new(schema_walk::ZoneImage {
                    name: name.into(),
                    image: vec![0u8; size],
                    block_sizes: Vec::new(),
                }),
            ),
        };
        let mut cache = Vec::new();
        insert_cached(&mut cache, entry("a.ff", 100), 250);
        insert_cached(&mut cache, entry("b.ff", 100), 250);
        assert_eq!(cache.len(), 2);

        // Adding 100 pushes total to 300 > 250, evicting oldest ("a.ff").
        insert_cached(&mut cache, entry("c.ff", 100), 250);
        let paths: Vec<_> = cache.iter().map(|e| e.path.to_str().unwrap()).collect();
        assert_eq!(paths, vec!["b.ff", "c.ff"]);

        // Even an entry larger than the budget stays as the sole entry.
        insert_cached(&mut cache, entry("huge.ff", 500), 250);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache[0].path.to_str().unwrap(), "huge.ff");
    }
}
