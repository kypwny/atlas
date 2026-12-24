//! Unified install discovery (`GameManifest`), string-interned metadata cache (`ATIDX001` + LZ4),
//! cooperative cancellation, and compact cache inspection/pruning helpers.
//!
//! Avoids re-walking game directories repeatedly and guarantees zero duplicated retail blobs
//! (`*.ff` fastfiles, textures, audio, or 4 KB weapon dumps) in persistent metadata caches.

use crate::ifs_cache::{Fingerprint, fingerprint};
use crate::project::TargetGame;
use crate::zone::fastfile::{self, Family};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const MAGIC_INSTALL: &[u8; 8] = b"ATIDX001";
const MAGIC_LZ4: &[u8; 8] = b"ATLZ4\x01\0\0";

/// Interned string identifier inside [`StringPool`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StrId(pub u32);

/// Compact deduplicated string table shared across metadata records (bones, materials, zones, tags).
#[derive(Clone, Debug, Default)]
pub struct StringPool {
    strings: Vec<String>,
    lookup: HashMap<String, StrId>,
}

impl StringPool {
    pub fn intern(&mut self, s: &str) -> StrId {
        if let Some(&id) = self.lookup.get(s) {
            return id;
        }
        let id = StrId(self.strings.len() as u32);
        let owned = s.to_string();
        self.strings.push(owned.clone());
        self.lookup.insert(owned, id);
        id
    }

    #[must_use]
    pub fn get(&self, id: StrId) -> &str {
        self.strings.get(id.0 as usize).map(String::as_str).unwrap_or("")
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

/// Discovered fastfile entry with fingerprint metadata (never loads/extracts the file).
#[derive(Clone, Debug)]
pub struct DiscoveredZone {
    pub path: PathBuf,
    pub name: String,
    pub fingerprint: Option<Fingerprint>,
    pub family: Option<Family>,
    pub version: Option<u32>,
}

/// Single-pass typed inventory of a game installation directory.
#[derive(Clone, Debug)]
pub struct GameManifest {
    pub root: PathBuf,
    pub detected_target: Option<TargetGame>,
    pub loose_zones: Vec<DiscoveredZone>,
    pub ifs_zone_count: usize,
    pub iwd_count: usize,
    pub sabs_count: usize,
    pub pak_count: usize,
    pub has_loose_images: bool,
    pub has_loose_models: bool,
}

impl GameManifest {
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "root": self.root.display().to_string(),
            "detected_target": self.detected_target.map(TargetGame::code),
            "loose_zones": self.loose_zones.len(),
            "ifs_zones": self.ifs_zone_count,
            "iwd_archives": self.iwd_count,
            "sabs_banks": self.sabs_count,
            "pak_archives": self.pak_count,
            "has_loose_images": self.has_loose_images,
            "has_loose_models": self.has_loose_models,
        })
    }
}

/// Discovers a game install's zones, archives, and format in one pass — **never** extracts `.ff`
/// files from `.ifs` archives into disk cache!
#[must_use]
pub fn discover_install(root: &Path) -> GameManifest {
    let mut loose_zones = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    let mut push_ff = |p: PathBuf| {
        if seen_paths.insert(p.clone()) {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let fp = fingerprint(&p);
            let peek = fastfile::peek(&p).ok();
            loose_zones.push(DiscoveredZone {
                path: p,
                name,
                fingerprint: fp,
                family: peek.as_ref().map(|k| k.family),
                version: peek.as_ref().map(|k| k.version),
            });
        }
    };

    let scan_ff_dir = |dir: &Path, push: &mut dyn FnMut(PathBuf)| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                    push(p);
                }
            }
        }
    };

    scan_ff_dir(root, &mut push_ff);
    for sub in ["client_shipRetail", "zone"] {
        let base = root.join(sub);
        scan_ff_dir(&base, &mut push_ff);
        if let Ok(rd) = std::fs::read_dir(&base) {
            let mut langs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            langs.sort();
            for lang in langs {
                scan_ff_dir(&lang, &mut push_ff);
            }
        }
    }
    loose_zones.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));

    let mut detected_target = None;
    for z in &loose_zones {
        if let (Some(Family::Iw), Some(v)) = (z.family, z.version) {
            detected_target = match v {
                fastfile::VERSION_319 => Some(TargetGame::Codol319),
                fastfile::VERSION_QA => Some(TargetGame::CodolQa),
                5 => Some(TargetGame::Iw3),
                276 => Some(TargetGame::Iw4),
                1 => Some(TargetGame::Iw5),
                _ => detected_target,
            };
            if detected_target.is_some() {
                break;
            }
        } else if let (Some(Family::Treyarch), Some(fastfile::VERSION_BO2)) = (z.family, z.version) {
            detected_target = Some(TargetGame::T6);
            break;
        }
    }

    let ifs_zone_count = crate::ifs::IfsStore::shared(root)
        .map(|s| {
            let mut names: Vec<String> = s.zone_entries().into_iter().map(|(_, _, z)| z).collect();
            names.sort();
            names.dedup();
            names.len()
        })
        .unwrap_or(0);
    if detected_target.is_none() && ifs_zone_count > 0 {
        detected_target = Some(TargetGame::Codol319);
    }

    let iwd_count = crate::sound::discover_iwds(root).len();
    let sabs_count = crate::sab::discover(root).len();
    let pak_count = crate::pak::PakStore::discover(root).files.len();
    let has_loose_images = root.join("images").is_dir() || root.join("main").join("images").is_dir();
    let has_loose_models = root.join("xmodel").is_dir() || root.join("main").join("models").is_dir();

    GameManifest {
        root: root.to_path_buf(),
        detected_target,
        loose_zones,
        ifs_zone_count,
        iwd_count,
        sabs_count,
        pak_count,
        has_loose_images,
        has_loose_models,
    }
}

/// One compact per-zone metadata record stored inside [`InstallIndex`].
#[derive(Clone, Debug, Default)]
pub struct ZoneMeta {
    pub name: StrId,
    pub fingerprint: Fingerprint,
    pub version: u32,
    pub asset_count: u32,
    pub model_count: u32,
    pub anim_count: u32,
    pub weapon_count: u32,
    /// Optional non-fatal error if this single zone failed to index (never aborts the whole install).
    pub error: Option<StrId>,
}

/// Unified interned, LZ4-compressed metadata index for an installation (`ATIDX001`).
#[derive(Clone, Debug, Default)]
pub struct InstallIndex {
    pub pool: StringPool,
    pub zones: Vec<ZoneMeta>,
}

impl InstallIndex {
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_INSTALL);
        out.extend_from_slice(&(self.pool.len() as u32).to_le_bytes());
        for s in &self.pool.strings {
            let b = s.as_bytes();
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        }
        out.extend_from_slice(&(self.zones.len() as u32).to_le_bytes());
        for z in &self.zones {
            out.extend_from_slice(&z.name.0.to_le_bytes());
            out.extend_from_slice(&z.fingerprint.size.to_le_bytes());
            out.extend_from_slice(&(z.fingerprint.secs as u64).to_le_bytes());
            out.extend_from_slice(&z.fingerprint.nanos.to_le_bytes());
            out.extend_from_slice(&z.version.to_le_bytes());
            out.extend_from_slice(&z.asset_count.to_le_bytes());
            out.extend_from_slice(&z.model_count.to_le_bytes());
            out.extend_from_slice(&z.anim_count.to_le_bytes());
            out.extend_from_slice(&z.weapon_count.to_le_bytes());
            match z.error {
                Some(e) => {
                    out.push(1);
                    out.extend_from_slice(&e.0.to_le_bytes());
                }
                None => out.push(0),
            }
        }
        let comp = lz4_flex::compress_prepend_size(&out);
        let mut payload = Vec::with_capacity(MAGIC_LZ4.len() + comp.len());
        payload.extend_from_slice(MAGIC_LZ4);
        payload.extend_from_slice(&comp);
        payload
    }

    #[must_use]
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let decoded = if let Some(body) = raw.strip_prefix(MAGIC_LZ4) {
            lz4_flex::decompress_size_prepended(body).ok()?
        } else {
            return None;
        };
        let mut cur = decoded.as_slice();
        fn take<'a>(c: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, b) = c.split_at_checked(n)?;
            *c = b;
            Some(a)
        }
        let r_u32 = |c: &mut &[u8]| Some(u32::from_le_bytes(take(c, 4)?.try_into().ok()?));
        let r_u64 = |c: &mut &[u8]| Some(u64::from_le_bytes(take(c, 8)?.try_into().ok()?));
        if take(&mut cur, 8)? != MAGIC_INSTALL {
            return None;
        }
        let n_str = r_u32(&mut cur)? as usize;
        if n_str > cur.len() / 4 {
            return None;
        }
        let mut pool = StringPool::default();
        for _ in 0..n_str {
            let len = r_u32(&mut cur)? as usize;
            let s = String::from_utf8(take(&mut cur, len)?.to_vec()).ok()?;
            pool.intern(&s);
        }
        let n_zones = r_u32(&mut cur)? as usize;
        if n_zones > cur.len() / 24 {
            return None;
        }
        let mut zones = Vec::with_capacity(n_zones);
        for _ in 0..n_zones {
            let name = StrId(r_u32(&mut cur)?);
            let fp = Fingerprint {
                size: r_u64(&mut cur)?,
                secs: r_u64(&mut cur)? as i64,
                nanos: r_u32(&mut cur)?,
            };
            let version = r_u32(&mut cur)?;
            let asset_count = r_u32(&mut cur)?;
            let model_count = r_u32(&mut cur)?;
            let anim_count = r_u32(&mut cur)?;
            let weapon_count = r_u32(&mut cur)?;
            let has_err = take(&mut cur, 1)?.first().copied()?;
            let error = match has_err {
                0 => None,
                1 => Some(StrId(r_u32(&mut cur)?)),
                _ => return None,
            };
            zones.push(ZoneMeta {
                name,
                fingerprint: fp,
                version,
                asset_count,
                model_count,
                anim_count,
                weapon_count,
                error,
            });
        }
        cur.is_empty().then_some(Self { pool, zones })
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&tmp, self.to_bytes())?;
        let res = std::fs::rename(&tmp, path);
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    #[must_use]
    pub fn load(path: &Path) -> Option<Self> {
        Self::from_bytes(&std::fs::read(path).ok()?)
    }
}

/// Helper checking cooperative cancellation flag cleanly.
#[must_use]
pub fn is_cancelled(flag: &Arc<AtomicBool>) -> bool {
    flag.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_index_round_trips_interned_lz4_and_rejects_corruption() {
        let mut idx = InstallIndex::default();
        let zname = idx.pool.intern("mp_afghan.ff");
        let zname2 = idx.pool.intern("mp_afghan.ff");
        assert_eq!(zname, zname2);
        let err = idx.pool.intern("truncated header");
        idx.zones.push(ZoneMeta {
            name: zname,
            fingerprint: Fingerprint { size: 42, secs: 100, nanos: 5 },
            version: 461,
            asset_count: 1200,
            model_count: 250,
            anim_count: 80,
            weapon_count: 12,
            error: Some(err),
        });
        let bytes = idx.to_bytes();
        let back = InstallIndex::from_bytes(&bytes).unwrap();
        assert_eq!(back.pool.len(), 2);
        assert_eq!(back.zones.len(), 1);
        assert_eq!(back.zones[0].version, 461);
        assert_eq!(back.pool.get(back.zones[0].name), "mp_afghan.ff");
        assert_eq!(back.pool.get(back.zones[0].error.unwrap()), "truncated header");
        // Truncated or corrupted input cleanly returns None.
        assert!(InstallIndex::from_bytes(&bytes[..bytes.len() - 2]).is_none());
        assert!(InstallIndex::from_bytes(b"garbage").is_none());
    }
}
