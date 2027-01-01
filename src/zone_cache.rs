//! On-disk per-zone caches for derived metadata, model exports, and weapon/sound-alias catalogs.
//!
//! Mirroring [`crate::ifs_cache`], each installation gets compact binary cache files in the user's
//! cache folder (`ATLAS_CACHE` overrides [`crate::config::cache_dir`]). Entries are keyed by zone
//! relative path (or canonical path for standalone files) and [`Fingerprint`] (`size`, `secs`,
//! `nanos`). Any zone whose size and modification time still match is served directly from disk
//! without reading, decrypting, or inflating the `.ff`; changed or new zones are re-indexed and
//! written atomically via a temporary sibling file.

use crate::ifs_cache::{Fingerprint, fingerprint};
use crate::zone::iw_assets::{CodolWeaponRecipes, SoundAliasDef, WeaponBundle, WeaponDetailCamo, WeaponPartAttachment, WeaponSlotAnim};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC_INDEX: &[u8; 8] = b"CZINDEX1";
const MAGIC_MODELS: &[u8; 8] = b"CZMDLEX1";
const MAGIC_WEAPONS: &[u8; 8] = b"CZWPNSC8";
const MAGIC_T6IMG: &[u8; 8] = b"CZT6IMG1";
const MAGIC_PRESENCE: &[u8; 8] = b"CZPRES01";
const MAGIC_LZ4: &[u8; 8] = b"ATLZ4\x01\0\0";

/// Default upper bound for Atlas on-disk metadata caches (`64 MiB`).
pub const DEFAULT_MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// Default upper bound for extracted CoDOL `.ff` scratch files in `codol-zones/` (`128 MiB`).
pub const DEFAULT_MAX_SCRATCH_BYTES: u64 = 128 * 1024 * 1024;

/// Summary of Atlas on-disk metadata cache usage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub files: usize,
    pub total_bytes: u64,
}

/// Breakdown of metadata caches versus extracted `.ff` scratch files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DetailedCacheStats {
    pub cache_dir: Option<PathBuf>,
    pub metadata: CacheStats,
    pub scratch: CacheStats,
}

impl DetailedCacheStats {
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.metadata.total_bytes.saturating_add(self.scratch.total_bytes)
    }
}

/// Measures both compact metadata caches (`zone-*.bin`, `ifs-*.bin`, `install-*.bin`) and extracted
/// `.ff` scratch files in `codol-zones/`.
#[must_use]
pub fn detailed_stats() -> DetailedCacheStats {
    let (sf, sb) = crate::ifs::scratch_stats();
    DetailedCacheStats {
        cache_dir: active_cache_dir(),
        metadata: stats(),
        scratch: CacheStats {
            files: sf,
            total_bytes: sb,
        },
    }
}

/// Evicts oldest files in both metadata caches and extracted `.ff` scratch files.
pub fn enforce_all_budgets() -> (u64, u64) {
    (
        enforce_budget(DEFAULT_MAX_CACHE_BYTES),
        crate::ifs::prune_zone_scratch(DEFAULT_MAX_SCRATCH_BYTES),
    )
}

/// Removes all Atlas metadata cache files and extracted `.ff` scratch files.
pub fn clear_all() -> (u64, u64) {
    (enforce_budget(0), crate::ifs::clear_zone_scratch())
}

fn active_cache_dir() -> Option<PathBuf> {
    crate::config::env_var_os("CACHE").map(PathBuf::from).or_else(crate::config::cache_dir)
}

fn is_cache_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    (name.starts_with("zone-") || name.starts_with("ifs-") || name.starts_with("install-") || name.starts_with("model-index-"))
        && name.ends_with(".bin")
}

/// Measures the number and total size of Atlas metadata cache files on disk.
#[must_use]
pub fn stats() -> CacheStats {
    let Some(dir) = active_cache_dir() else { return CacheStats::default() };
    let Ok(rd) = std::fs::read_dir(dir) else { return CacheStats::default() };
    let mut out = CacheStats::default();
    for e in rd.flatten() {
        let p = e.path();
        if is_cache_file(&p) && let Ok(m) = e.metadata() && m.is_file() {
            out.files += 1;
            out.total_bytes = out.total_bytes.saturating_add(m.len());
        }
    }
    out
}

/// Evicts the oldest Atlas metadata cache files (`zone-*.bin`, `ifs-*.bin`) until usage fits in `max_bytes`.
/// Returns the number of bytes reclaimed.
pub fn enforce_budget(max_bytes: u64) -> u64 {
    let Some(dir) = active_cache_dir() else { return 0 };
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !is_cache_file(&p) {
                return None;
            }
            let m = e.metadata().ok()?;
            m.is_file().then(|| (p, m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)))
        })
        .collect();
    let mut total: u64 = entries.iter().map(|(_, s, _)| *s).sum();
    if total <= max_bytes {
        return 0;
    }
    entries.sort_by_key(|(_, _, t)| *t);
    let mut freed = 0u64;
    for (p, sz, _) in entries {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
            freed = freed.saturating_add(sz);
        }
    }
    freed
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Cache file path under `ATLAS_CACHE` / `cache_dir()` for `prefix` and `scope` (`root` or standalone file).
pub fn cache_file(prefix: &str, scope: &Path) -> Option<PathBuf> {
    let dir = crate::config::env_var_os("CACHE").map(PathBuf::from).or_else(crate::config::cache_dir)?;
    let canon = scope.canonicalize().unwrap_or_else(|_| scope.to_path_buf());
    let hash = Sha256::digest(canon.to_string_lossy().to_ascii_lowercase().as_bytes());
    let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    Some(dir.join(format!("{prefix}-{hex}.bin")))
}

/// Normalised key for `zone_path` inside `root` (falls back to lowercase full path outside `root`).
pub fn zone_key(root: &Path, zone_path: &Path) -> String {
    zone_path
        .strip_prefix(root)
        .unwrap_or(zone_path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn read_cache(path: &Path) -> Vec<u8> {
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    if let Some(body) = raw.strip_prefix(MAGIC_LZ4) {
        lz4_flex::decompress_size_prepended(body).unwrap_or_default()
    } else {
        raw
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let compressed = lz4_flex::compress_prepend_size(bytes);
    let mut payload = Vec::with_capacity(MAGIC_LZ4.len() + compressed.len());
    payload.extend_from_slice(MAGIC_LZ4);
    payload.extend_from_slice(&compressed);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, &payload)?;
    let res = std::fs::rename(&tmp, path);
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else if seq.is_multiple_of(8) {
        let _ = enforce_budget(DEFAULT_MAX_CACHE_BYTES);
    }
    res
}

// ---- Binary wire primitives -------------------------------------------------------------------------

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
    fn opt_string(&mut self) -> Option<Option<String>> {
        if self.bool()? {
            Some(Some(self.string()?))
        } else {
            Some(None)
        }
    }
    fn fingerprint(&mut self) -> Option<Fingerprint> {
        Some(Fingerprint {
            size: self.u64()?,
            secs: self.u64()? as i64,
            nanos: self.u32()?,
        })
    }
    fn strings(&mut self) -> Option<Vec<String>> {
        let n = self.u32()? as usize;
        if n > self.0.len() / 4 {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.string()?);
        }
        Some(out)
    }
    fn pairs(&mut self) -> Option<Vec<(String, String)>> {
        let n = self.u32()? as usize;
        if n > self.0.len() / 8 {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push((self.string()?, self.string()?));
        }
        Some(out)
    }
}

fn put_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}

fn put_bool(out: &mut Vec<u8>, v: bool) {
    out.push(u8::from(v));
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            put_bool(out, true);
            put_str(out, s);
        }
        None => put_bool(out, false),
    }
}

fn put_fingerprint(out: &mut Vec<u8>, fp: Fingerprint) {
    put_u64(out, fp.size);
    put_u64(out, fp.secs as u64);
    put_u32(out, fp.nanos);
}

fn put_strings(out: &mut Vec<u8>, list: &[String]) {
    put_u32(out, list.len() as u32);
    for s in list {
        put_str(out, s);
    }
}

fn put_pairs(out: &mut Vec<u8>, list: &[(String, String)]) {
    put_u32(out, list.len() as u32);
    for (a, b) in list {
        put_str(out, a);
        put_str(out, b);
    }
}

// ---- 1. Per-zone derived asset / string / record index ----------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneIndexEntry {
    pub fingerprint: Fingerprint,
    pub version: u32,
    pub image_len: u64,
    /// Named assets `(type_name, asset_name)`.
    pub assets: Vec<(String, String)>,
    /// Script-string pool (`None` for external references).
    pub script_strings: Vec<Option<String>>,
    /// Raw directory entries `(asset_type_id, header_or_reference)`.
    pub records: Vec<(u32, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneIndexCache {
    pub zones: HashMap<String, ZoneIndexEntry>,
}

impl ZoneIndexCache {
    pub fn load(path: &Path) -> Self {
        Self::parse(&read_cache(path)).unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC_INDEX {
            return None;
        }
        let count = r.u32()? as usize;
        let mut zones = HashMap::new();
        for _ in 0..count {
            let key = r.string()?;
            let fingerprint = r.fingerprint()?;
            let version = r.u32()?;
            let image_len = r.u64()?;
            let assets = r.pairs()?;
            let ns = r.u32()? as usize;
            if ns > r.0.len() {
                return None;
            }
            let mut script_strings = Vec::with_capacity(ns);
            for _ in 0..ns {
                script_strings.push(r.opt_string()?);
            }
            let nr = r.u32()? as usize;
            if nr > r.0.len() / 12 {
                return None;
            }
            let mut records = Vec::with_capacity(nr);
            for _ in 0..nr {
                records.push((r.u32()?, r.u64()?));
            }
            zones.insert(
                key,
                ZoneIndexEntry {
                    fingerprint,
                    version,
                    image_len,
                    assets,
                    script_strings,
                    records,
                },
            );
        }
        r.0.is_empty().then_some(Self { zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_INDEX);
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        put_u32(&mut out, keys.len() as u32);
        for k in keys {
            let e = &self.zones[k];
            put_str(&mut out, k);
            put_fingerprint(&mut out, e.fingerprint);
            put_u32(&mut out, e.version);
            put_u64(&mut out, e.image_len);
            put_pairs(&mut out, &e.assets);
            put_u32(&mut out, e.script_strings.len() as u32);
            for s in &e.script_strings {
                put_opt_str(&mut out, s.as_deref());
            }
            put_u32(&mut out, e.records.len() as u32);
            for &(ty, ptr) in &e.records {
                put_u32(&mut out, ty);
                put_u64(&mut out, ptr);
            }
        }
        atomic_write(path, &out)
    }
}

/// Returns `(type, name)` pairs for a CoDOL zone, serving directly from `zone-index-<hash>.bin`
/// without finding the key or inflating the `.ff` whenever its size and mtime match.
pub fn codol_asset_list(root: &Path, zone_path: &Path) -> Result<Vec<(String, String)>> {
    let fp = fingerprint(zone_path);
    let key_name = zone_key(root, zone_path);
    let cpath = cache_file("zone-index", root);
    let mut cache = cpath.as_deref().map(ZoneIndexCache::load).unwrap_or_default();
    if let Some(fp) = fp
        && let Some(hit) = cache.zones.get(&key_name)
        && hit.fingerprint == fp
    {
        return Ok(hit.assets.clone());
    }
    let archive_key = crate::zone::export::find_key(root)?;
    let zone = crate::zone::Zone::open_shared(zone_path, &archive_key)?;
    let assets: Vec<(String, String)> = crate::zone::export::zone_asset_list(&zone)
        .into_iter()
        .map(|(ty, name)| (ty.to_string(), name))
        .collect();
    if let (Some(fp), Some(cp)) = (fp, cpath.as_deref()) {
        let records = zone.assets.iter().map(|a| (a.asset_type, a.reference as u64)).collect();
        cache.zones.insert(
            key_name,
            ZoneIndexEntry {
                fingerprint: fp,
                version: zone.version,
                image_len: zone.data.len() as u64,
                assets: assets.clone(),
                script_strings: zone.script_strings(),
                records,
            },
        );
        let _ = cache.save(cp);
    }
    Ok(assets)
}

/// Returns the cached S1 derived index (`image_len`, `script_strings`, `asset_records`) for `zone_path`,
/// inflating only when the file is uncached or modified.
pub fn s1_index(zone_path: &Path) -> Result<ZoneIndexEntry> {
    let fp = fingerprint(zone_path);
    let scope = zone_path.parent().unwrap_or(zone_path);
    let key_name = zone_key(scope, zone_path);
    let cpath = cache_file("zone-s1", scope);
    let mut cache = cpath.as_deref().map(ZoneIndexCache::load).unwrap_or_default();
    if let Some(fp) = fp
        && let Some(hit) = cache.zones.get(&key_name)
        && hit.fingerprint == fp
    {
        return Ok(hit.clone());
    }
    let z = crate::zone::s1::open(zone_path)?;
    let entry = ZoneIndexEntry {
        fingerprint: fp.unwrap_or_default(),
        version: z.header.version,
        image_len: z.image.len() as u64,
        assets: Vec::new(),
        script_strings: z.script_strings().unwrap_or_default(),
        records: z.asset_records().unwrap_or_default(),
    };
    if let (Some(_), Some(cp)) = (fp, cpath.as_deref()) {
        cache.zones.insert(key_name, entry.clone());
        let _ = cache.save(cp);
    }
    Ok(entry)
}

/// Returns the cached IW7 derived index (`image_len`, `script_strings`) for `zone_path`,
/// inflating only when the file is uncached or modified.
pub fn iw7_index(zone_path: &Path) -> Result<ZoneIndexEntry> {
    let fp = fingerprint(zone_path);
    let scope = zone_path.parent().unwrap_or(zone_path);
    let key_name = zone_key(scope, zone_path);
    let cpath = cache_file("zone-iw7", scope);
    let mut cache = cpath.as_deref().map(ZoneIndexCache::load).unwrap_or_default();
    if let Some(fp) = fp
        && let Some(hit) = cache.zones.get(&key_name)
        && hit.fingerprint == fp
    {
        return Ok(hit.clone());
    }
    let z = crate::zone::iw7::open(zone_path)?;
    let entry = ZoneIndexEntry {
        fingerprint: fp.unwrap_or_default(),
        version: z.header.version,
        image_len: z.image.len() as u64,
        assets: Vec::new(),
        script_strings: z.script_strings(),
        records: Vec::new(),
    };
    if let (Some(_), Some(cp)) = (fp, cpath.as_deref()) {
        cache.zones.insert(key_name, entry.clone());
        let _ = cache.save(cp);
    }
    Ok(entry)
}

// ---- 2. Per-zone CoDOL model/material export chunks (`build_index`) ---------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelExportCache {
    /// `zone_key -> (fingerprint, exported_tsv_chunk)`.
    pub zones: HashMap<String, (Fingerprint, String)>,
}

impl ModelExportCache {
    pub fn load(path: &Path) -> Self {
        Self::parse(&read_cache(path)).unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC_MODELS {
            return None;
        }
        let count = r.u32()? as usize;
        let mut zones = HashMap::new();
        for _ in 0..count {
            let k = r.string()?;
            let fp = r.fingerprint()?;
            let chunk = r.string()?;
            zones.insert(k, (fp, chunk));
        }
        r.0.is_empty().then_some(Self { zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_MODELS);
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        put_u32(&mut out, keys.len() as u32);
        for k in keys {
            let (fp, chunk) = &self.zones[k];
            put_str(&mut out, k);
            put_fingerprint(&mut out, *fp);
            put_str(&mut out, chunk);
        }
        atomic_write(path, &out)
    }

    /// Assembles all cached per-zone TSV chunks into a single model index string in deterministic key order.
    #[must_use]
    pub fn to_index_text(&self) -> String {
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        let mut out = String::from("#codol-zone-export 1\n");
        for k in keys {
            if let Some((_, chunk)) = self.zones.get(k) {
                out.push_str(chunk);
            }
        }
        out
    }
}

// ---- 3. Per-zone weapon + sound-alias + localize scan cache (`collect_weapons_with`) ----------------

/// Compact losslessly-encoded scalar weapon attributes (`layout_tag`, `Vec<(field_spec_idx, raw_bits)>`).
pub type CompactWeaponAttrs = (Option<u8>, Vec<(u16, u32)>);

#[derive(Clone, Debug, Default)]
pub struct WeaponZoneEntry {
    pub fingerprint: Fingerprint,
    pub weapons: Vec<WeaponBundle>,
    /// Parallel to `weapons`: compact scalar stats so attributes survive warm cache reload with zero raw blobs.
    pub weapon_stats: Vec<CompactWeaponAttrs>,
    pub sound_aliases: Vec<SoundAliasDef>,
    pub localize: Vec<(String, String)>,
    /// CoDOL 3.19 cross-zone modular weapon recipes (`mp/coweapmodels/*`, `mp/coweapitems/*`, `mp/coweapitemswea.csv`).
    pub recipes: CodolWeaponRecipes,
}

#[derive(Clone, Debug, Default)]
pub struct WeaponScanCache {
    pub zones: HashMap<String, WeaponZoneEntry>,
}

fn put_weapon(out: &mut Vec<u8>, w: &WeaponBundle) {
    put_str(out, &w.name);
    put_str(out, &w.display_name);
    put_str(out, &w.zone);
    put_str(out, &w.game);
    put_opt_str(out, w.base_weapon.as_deref());
    put_strings(out, &w.viewmodels);
    put_strings(out, &w.worldmodels);
    put_opt_str(out, w.hand_model.as_deref());
    put_pairs(out, &w.extra_models);
    put_u32(out, w.attachments.len() as u32);
    for att in &w.attachments {
        put_str(out, &att.item);
        put_str(out, &att.group);
        put_str(out, &att.viewmodel);
        put_str(out, &att.worldmodel);
        put_str(out, &att.tag);
        put_bool(out, att.is_default);
    }
    put_u32(out, w.detail_camos.len() as u32);
    for dc in &w.detail_camos {
        put_str(out, &dc.camo_id);
        put_str(out, &dc.label);
        put_str(out, &dc.detail_image);
        put_f32(out, dc.detail_scale[0]);
        put_f32(out, dc.detail_scale[1]);
        put_bool(out, dc.is_default);
    }
    put_u32(out, w.anims.len() as u32);
    for a in &w.anims {
        put_str(out, &a.slot);
        put_str(out, &a.anim_name);
    }
    put_strings(out, &w.hide_tags);
    put_pairs(out, &w.notetrack_sounds);
    put_pairs(out, &w.sound_aliases);
    put_pairs(out, &w.effects);
    put_pairs(out, &w.materials);
    // Intentionally omit raw weapon definition blobs (`w.record`, up to 4,124 B each) from the on-disk
    // cache so Atlas stores compact metadata/tables only and never duplicates retail game data.
}

fn read_weapon(r: &mut Reader<'_>) -> Option<WeaponBundle> {
    let name = r.string()?;
    let display_name = r.string()?;
    let zone = r.string()?;
    let game = r.string()?;
    let base_weapon = r.opt_string()?;
    let viewmodels = r.strings()?;
    let worldmodels = r.strings()?;
    let hand_model = r.opt_string()?;
    let extra_models = r.pairs()?;
    let natt = r.u32()? as usize;
    if natt > r.0.len() / 12 {
        return None;
    }
    let mut attachments = Vec::with_capacity(natt);
    for _ in 0..natt {
        attachments.push(WeaponPartAttachment {
            item: r.string()?,
            group: r.string()?,
            viewmodel: r.string()?,
            worldmodel: r.string()?,
            tag: r.string()?,
            is_default: r.bool()?,
        });
    }
    let ndc = r.u32()? as usize;
    if ndc > r.0.len() / 12 {
        return None;
    }
    let mut detail_camos = Vec::with_capacity(ndc);
    for _ in 0..ndc {
        detail_camos.push(WeaponDetailCamo {
            camo_id: r.string()?,
            label: r.string()?,
            detail_image: r.string()?,
            detail_scale: [r.f32()?, r.f32()?],
            is_default: r.bool()?,
        });
    }
    let na = r.u32()? as usize;
    if na > r.0.len() / 8 {
        return None;
    }
    let mut anims = Vec::with_capacity(na);
    for _ in 0..na {
        anims.push(WeaponSlotAnim {
            slot: r.string()?,
            anim_name: r.string()?,
        });
    }
    let hide_tags = r.strings()?;
    let notetrack_sounds = r.pairs()?;
    let sound_aliases = r.pairs()?;
    let effects = r.pairs()?;
    let materials = r.pairs()?;
    Some(WeaponBundle {
        name,
        display_name,
        zone,
        game,
        base_weapon,
        viewmodels,
        worldmodels,
        hand_model,
        extra_models,
        attachments,
        detail_camos,
        anims,
        hide_tags,
        notetrack_sounds,
        sound_aliases,
        effects,
        materials,
        record: Vec::new(),
    })
}

fn put_recipes(out: &mut Vec<u8>, rec: &CodolWeaponRecipes) {
    put_u32(out, rec.defaults.len() as u32);
    for (w, parent, defs) in &rec.defaults {
        put_str(out, w);
        put_str(out, parent);
        put_pairs(out, defs);
    }
    put_u32(out, rec.camo_items.len() as u32);
    for (w, item, cid) in &rec.camo_items {
        put_str(out, w);
        put_str(out, item);
        put_str(out, cid);
    }
    put_u32(out, rec.models.len() as u32);
    for (w, cid, wm, vm, scale) in &rec.models {
        put_str(out, w);
        put_str(out, cid);
        put_str(out, wm);
        put_str(out, vm);
        put_f32(out, scale[0]);
        put_f32(out, scale[1]);
    }
    put_u32(out, rec.items.len() as u32);
    for (g, item, w, cid, wm, vm, tag) in &rec.items {
        put_str(out, g);
        put_str(out, item);
        put_str(out, w);
        put_str(out, cid);
        put_str(out, wm);
        put_str(out, vm);
        put_str(out, tag);
    }
}

fn read_recipes(r: &mut Reader<'_>) -> Option<CodolWeaponRecipes> {
    let nd = r.u32()? as usize;
    if nd > r.0.len() / 8 {
        return None;
    }
    let mut defaults = Vec::with_capacity(nd);
    for _ in 0..nd {
        defaults.push((r.string()?, r.string()?, r.pairs()?));
    }
    let nc = r.u32()? as usize;
    if nc > r.0.len() / 6 {
        return None;
    }
    let mut camo_items = Vec::with_capacity(nc);
    for _ in 0..nc {
        camo_items.push((r.string()?, r.string()?, r.string()?));
    }
    let nm = r.u32()? as usize;
    if nm > r.0.len() / 12 {
        return None;
    }
    let mut models = Vec::with_capacity(nm);
    for _ in 0..nm {
        models.push((r.string()?, r.string()?, r.string()?, r.string()?, [r.f32()?, r.f32()?]));
    }
    let ni = r.u32()? as usize;
    if ni > r.0.len() / 14 {
        return None;
    }
    let mut items = Vec::with_capacity(ni);
    for _ in 0..ni {
        items.push((r.string()?, r.string()?, r.string()?, r.string()?, r.string()?, r.string()?, r.string()?));
    }
    Some(CodolWeaponRecipes { defaults, camo_items, models, items })
}

fn put_alias(out: &mut Vec<u8>, a: &SoundAliasDef) {
    put_str(out, &a.alias_name);
    put_str(out, &a.sound_file);
    put_bool(out, a.is_streamed);
    put_f32(out, a.vol_min);
    put_f32(out, a.vol_max);
    put_f32(out, a.pitch_min);
    put_f32(out, a.pitch_max);
    put_f32(out, a.dist_min);
    put_f32(out, a.dist_max);
    put_bool(out, a.looping);
    put_opt_str(out, a.secondary_alias.as_deref());
    put_str(out, &a.zone);
}

fn read_alias(r: &mut Reader<'_>) -> Option<SoundAliasDef> {
    Some(SoundAliasDef {
        alias_name: r.string()?,
        sound_file: r.string()?,
        is_streamed: r.bool()?,
        vol_min: r.f32()?,
        vol_max: r.f32()?,
        pitch_min: r.f32()?,
        pitch_max: r.f32()?,
        dist_min: r.f32()?,
        dist_max: r.f32()?,
        looping: r.bool()?,
        secondary_alias: r.opt_string()?,
        zone: r.string()?,
    })
}

fn put_compact_stats(out: &mut Vec<u8>, stats: &CompactWeaponAttrs) {
    match stats.0 {
        Some(tag) => {
            put_bool(out, true);
            put_u8(out, tag);
        }
        None => put_bool(out, false),
    }
    put_u32(out, stats.1.len() as u32);
    for &(idx, bits) in &stats.1 {
        out.extend_from_slice(&idx.to_le_bytes());
        put_u32(out, bits);
    }
}

fn read_compact_stats(r: &mut Reader<'_>) -> Option<CompactWeaponAttrs> {
    let tag = if r.bool()? { Some(r.u8()?) } else { None };
    let n = r.u32()? as usize;
    if n > r.0.len() / 6 {
        return None;
    }
    let mut pairs = Vec::with_capacity(n);
    for _ in 0..n {
        let idx = u16::from_le_bytes(r.take(2)?.try_into().ok()?);
        let bits = r.u32()?;
        pairs.push((idx, bits));
    }
    Some((tag, pairs))
}

impl WeaponScanCache {
    pub fn load(path: &Path) -> Self {
        Self::parse(&read_cache(path)).unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC_WEAPONS {
            return None;
        }
        let count = r.u32()? as usize;
        let mut zones = HashMap::new();
        for _ in 0..count {
            let key = r.string()?;
            let fingerprint = r.fingerprint()?;
            let nw = r.u32()? as usize;
            if nw > r.0.len() / 16 {
                return None;
            }
            let mut weapons = Vec::with_capacity(nw);
            let mut weapon_stats = Vec::with_capacity(nw);
            for _ in 0..nw {
                weapons.push(read_weapon(&mut r)?);
                weapon_stats.push(read_compact_stats(&mut r)?);
            }
            let na = r.u32()? as usize;
            if na > r.0.len() / 16 {
                return None;
            }
            let mut sound_aliases = Vec::with_capacity(na);
            for _ in 0..na {
                sound_aliases.push(read_alias(&mut r)?);
            }
            let localize = r.pairs()?;
            let recipes = read_recipes(&mut r)?;
            zones.insert(
                key,
                WeaponZoneEntry {
                    fingerprint,
                    weapons,
                    weapon_stats,
                    sound_aliases,
                    localize,
                    recipes,
                },
            );
        }
        r.0.is_empty().then_some(Self { zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_WEAPONS);
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        put_u32(&mut out, keys.len() as u32);
        for k in keys {
            let e = &self.zones[k];
            put_str(&mut out, k);
            put_fingerprint(&mut out, e.fingerprint);
            put_u32(&mut out, e.weapons.len() as u32);
            for (i, w) in e.weapons.iter().enumerate() {
                put_weapon(&mut out, w);
                let empty = (None, Vec::new());
                let cs = e.weapon_stats.get(i).unwrap_or(&empty);
                put_compact_stats(&mut out, cs);
            }
            put_u32(&mut out, e.sound_aliases.len() as u32);
            for a in &e.sound_aliases {
                put_alias(&mut out, a);
            }
            put_pairs(&mut out, &e.localize);
            put_recipes(&mut out, &e.recipes);
        }
        atomic_write(path, &out)
    }
}

// ---- 4. Per-zone Black Ops II `GfxImage` `(hash -> name)` cache (`collect_image_names`) --------------

/// On-disk per-zone `(u32 hash, image_name)` cache for Black Ops II IPAK name resolution so warm
/// launches never re-decrypt or re-walk 11 GB of `.ff` zones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct T6ImageNameCache {
    pub zones: HashMap<String, (Fingerprint, Vec<(u32, String)>)>,
}

impl T6ImageNameCache {
    #[must_use]
    pub fn load(path: &Path) -> Self {
        Self::parse(&read_cache(path)).unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC_T6IMG {
            return None;
        }
        let count = r.u32()? as usize;
        let mut zones = HashMap::with_capacity(count.min(2048));
        for _ in 0..count {
            let key = r.string()?;
            let fp = r.fingerprint()?;
            let n = r.u32()? as usize;
            if n > r.0.len() / 8 {
                return None;
            }
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push((r.u32()?, r.string()?));
            }
            zones.insert(key, (fp, items));
        }
        r.0.is_empty().then_some(Self { zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_T6IMG);
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        put_u32(&mut out, keys.len() as u32);
        for k in keys {
            if let Some((fp, items)) = self.zones.get(k) {
                put_str(&mut out, k);
                put_fingerprint(&mut out, *fp);
                put_u32(&mut out, items.len() as u32);
                for (hash, name) in items {
                    put_u32(&mut out, *hash);
                    put_str(&mut out, name);
                }
            }
        }
        atomic_write(path, &out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_index_cache_round_trips_and_rejects_damage() {
        let dir = std::env::temp_dir().join(format!("atlas_zidx_test_{}", std::process::id()));
        let path = dir.join("idx.bin");
        let mut c = ZoneIndexCache::default();
        c.zones.insert(
            "mp_rust.ff".into(),
            ZoneIndexEntry {
                fingerprint: Fingerprint { size: 1024, secs: 1_700_000_000, nanos: 42 },
                version: 423,
                image_len: 8192,
                assets: vec![("xmodel".into(), "viewmodel_ak47".into()), ("image".into(), "ak47_col".into())],
                script_strings: vec![Some("j_gun".into()), None, Some("tag_flash".into())],
                records: vec![(4, 0x100), (10, 0x200)],
            },
        );
        c.save(&path).unwrap();
        let back = ZoneIndexCache::load(&path);
        assert_eq!(back, c);

        let raw = std::fs::read(&path).unwrap();
        assert!(ZoneIndexCache::parse(&raw[..raw.len() - 1]).is_none());
        let mut bad_magic = raw;
        bad_magic[7] = b'9';
        assert!(ZoneIndexCache::parse(&bad_magic).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_and_weapon_caches_round_trip_and_overwrite_atomically() {
        let dir = std::env::temp_dir().join(format!("atlas_zscan_test_{}", std::process::id()));
        let mpath = dir.join("models.bin");
        let wpath = dir.join("weapons.bin");

        let mut mc = ModelExportCache::default();
        mc.zones.insert(
            "common_mp.ff".into(),
            (Fingerprint { size: 55, secs: 100, nanos: 1 }, "zone\tcommon_mp.ff\t423\nmodel\tx\t1\t1\t1\n".into()),
        );
        mc.save(&mpath).unwrap();
        mc.save(&mpath).unwrap();
        assert_eq!(ModelExportCache::load(&mpath), mc);

        let mut wc = WeaponScanCache::default();
        wc.zones.insert(
            "mp_rust.ff".into(),
            WeaponZoneEntry {
                fingerprint: Fingerprint { size: 99, secs: 200, nanos: 3 },
                weapons: vec![WeaponBundle {
                    name: "ak47_mp".into(),
                    display_name: "WEAPON_AK47".into(),
                    zone: "mp_rust.ff".into(),
                    game: "codol".into(),
                    base_weapon: None,
                    viewmodels: vec!["viewmodel_ak47".into()],
                    worldmodels: vec!["weapon_ak47".into()],
                    hand_model: Some("viewhands_usmc".into()),
                    extra_models: vec![("knife".into(), "viewmodel_knife".into())],
                    attachments: vec![WeaponPartAttachment {
                        item: "barrel_default".into(),
                        group: "bar".into(),
                        viewmodel: "viewmodel_ak47_barrel".into(),
                        worldmodel: "weapon_ak47_barrel".into(),
                        tag: "tag_barrel".into(),
                        is_default: true,
                    }],
                    detail_camos: vec![WeaponDetailCamo {
                        camo_id: "170".into(),
                        label: "Camo #170 (weapon_detail_170)".into(),
                        detail_image: "weapon_detail_170".into(),
                        detail_scale: [2.0, 1.0],
                        is_default: true,
                    }],
                    anims: vec![WeaponSlotAnim { slot: "idle".into(), anim_name: "viewmodel_ak47_idle".into() }],
                    hide_tags: vec!["tag_silencer".into()],
                    notetrack_sounds: vec![("clip_out".into(), "weap_ak47_clipout".into())],
                    sound_aliases: vec![("fireSound".into(), "weap_ak47_fire_plr".into())],
                    effects: vec![("viewFlashEffect".into(), "muzzleflash_ak47".into())],
                    materials: vec![("hudIcon".into(), "hud_icon_ak47".into())],
                    record: vec![0xAB; 4124],
                }],
                weapon_stats: vec![(Some(1), vec![(0, 85), (1, 45.0f32.to_bits())])],
                sound_aliases: vec![SoundAliasDef {
                    alias_name: "weap_ak47_fire_plr".into(),
                    sound_file: "weapons/ak47/fire.wav".into(),
                    is_streamed: false,
                    vol_min: 0.8,
                    vol_max: 1.0,
                    pitch_min: 0.95,
                    pitch_max: 1.05,
                    dist_min: 100.0,
                    dist_max: 2500.0,
                    looping: false,
                    secondary_alias: Some("weap_ak47_echo".into()),
                    zone: "mp_rust.ff".into(),
                }],
                localize: vec![("WEAPON_AK47".into(), "AK-47".into())],
                recipes: CodolWeaponRecipes::default(),
            },
        );
        wc.save(&wpath).unwrap();
        let back = WeaponScanCache::load(&wpath);
        let z = &back.zones["mp_rust.ff"];
        assert_eq!(z.fingerprint, wc.zones["mp_rust.ff"].fingerprint);
        assert_eq!(z.weapons.len(), 1);
        assert_eq!(z.weapons[0].name, "ak47_mp");
        assert!(z.weapons[0].record.is_empty(), "raw weapon records must not be duplicated into disk cache");
        assert_eq!(z.weapon_stats.len(), 1);
        assert_eq!(z.weapon_stats[0], (Some(1), vec![(0, 85), (1, 45.0f32.to_bits())]));
        assert_eq!(z.weapons[0].hand_model.as_deref(), Some("viewhands_usmc"));
        assert_eq!(z.weapons[0].anims[0].anim_name, "viewmodel_ak47_idle");
        assert_eq!(z.sound_aliases.len(), 1);
        assert_eq!(z.sound_aliases[0].secondary_alias.as_deref(), Some("weap_ak47_echo"));
        assert_eq!(z.localize, vec![("WEAPON_AK47".into(), "AK-47".into())]);

        let raw = std::fs::read(&wpath).unwrap();
        assert!(WeaponScanCache::parse(&raw[..raw.len() - 2]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_file_filter_matches_only_atlas_metadata_caches() {
        let dir = std::path::Path::new("cache");
        assert!(is_cache_file(&dir.join("zone-weapons-0123abcd.bin")));
        assert!(is_cache_file(&dir.join("zone-presence-0123abcd.bin")));
        assert!(is_cache_file(&dir.join("model-index-0123abcd.bin")));
        assert!(is_cache_file(&dir.join("ifs-deadbeef.bin")));
        assert!(!is_cache_file(&dir.join("atlas.ini")));
        assert!(!is_cache_file(&dir.join("model.cast")));
    }

    #[test]
    fn zone_presence_cache_round_trips_and_rejects_damage() {
        let dir = std::env::temp_dir().join(format!("atlas_zpres_test_{}", std::process::id()));
        let path = dir.join("zone-presence-test.bin");
        let mut pc = ZonePresenceCache::default();
        pc.zones.insert(
            "zone/english/common_mp.ff".into(),
            ZonePresenceEntry {
                fingerprint: Fingerprint { size: 4096, secs: 1234, nanos: 5 },
                models: Some(420),
                anims: Some(1800),
            },
        );
        pc.zones.insert(
            "zone/english/ui_mp.ff".into(),
            ZonePresenceEntry {
                fingerprint: Fingerprint { size: 512, secs: 1235, nanos: 0 },
                models: Some(0),
                anims: None,
            },
        );
        pc.save(&path).unwrap();
        assert_eq!(ZonePresenceCache::load(&path), pc);
        let raw = std::fs::read(&path).unwrap();
        assert!(ZonePresenceCache::parse(&raw[..raw.len() - 1]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- 5. Per-zone model/anim presence & yield cache (`collect_anims_with` / `collect_zone_models_with`) ----

/// Lightweight per-zone count cache (stores zero retail asset data) so warm scans skip empty zones
/// and prioritize high-yield zones (such as `common_mp.ff`) first for instant streaming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZonePresenceEntry {
    pub fingerprint: Fingerprint,
    pub models: Option<u32>,
    pub anims: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZonePresenceCache {
    pub zones: HashMap<String, ZonePresenceEntry>,
}

impl ZonePresenceCache {
    pub fn load(path: &Path) -> Self {
        Self::parse(&read_cache(path)).unwrap_or_default()
    }

    fn parse(data: &[u8]) -> Option<Self> {
        let mut r = Reader(data);
        if r.take(8)? != MAGIC_PRESENCE {
            return None;
        }
        let count = r.u32()? as usize;
        let mut zones = HashMap::new();
        for _ in 0..count {
            let k = r.string()?;
            let fingerprint = r.fingerprint()?;
            let models = if r.bool()? { Some(r.u32()?) } else { None };
            let anims = if r.bool()? { Some(r.u32()?) } else { None };
            zones.insert(k, ZonePresenceEntry { fingerprint, models, anims });
        }
        r.0.is_empty().then_some(Self { zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_PRESENCE);
        let mut keys: Vec<&String> = self.zones.keys().collect();
        keys.sort();
        put_u32(&mut out, keys.len() as u32);
        for k in keys {
            let e = &self.zones[k];
            put_str(&mut out, k);
            put_fingerprint(&mut out, e.fingerprint);
            put_bool(&mut out, e.models.is_some());
            if let Some(m) = e.models {
                put_u32(&mut out, m);
            }
            put_bool(&mut out, e.anims.is_some());
            if let Some(a) = e.anims {
                put_u32(&mut out, a);
            }
        }
        atomic_write(path, &out)
    }
}
