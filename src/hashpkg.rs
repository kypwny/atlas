//! `hash_pkg` name lookup (Saluki's CDB hash databases).
//!
//! Saluki keeps per-asset hash databases next to the game under `hash_pkg/`:
//! `bo2_ipak.cdb`, `bo2_sab.cdb`, `bo3_sab.cdb`, `fnv1a_xmodels.cdb`,
//! `fnv1a_xanims.cdb`, `fnv1a_ximages.cdb`, `fnv1a_xmaterials.cdb`,
//! `fnv1a_xsounds.cdb`, `fnv1a_soundbanks*.cdb`, `fnv1a_bones*.cdb`,
//! per-language `fnv1a_*_xsounds.cdb`, `fnv1a_strings.cdb`, `cod_constants.cdb`,
//! `cod_semantics.cdb`, refreshed from `hash_pkg.zip` (`commit_cache.dat`).
//!
//! The files are D. J. Bernstein CDBs (cdbmake format). This is a minimal
//! reader: header + hash tables, no locking. Keys are matched two ways because
//! the databases mix key forms:
//! - 8-byte little-endian FNV-1a hash (masked to 60/63 bits on lookup),
//! - raw name bytes.
//! Values are name strings (trailing NUL stripped). Unknown layouts are
//! skipped, never fatal: the lookup just misses.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// CDB hash of a key (Bernstein: `h = ((h << 5) + h) ^ b`, seed 5381).
pub fn cdb_hash(key: &[u8]) -> u32 {
    let mut h: u32 = 5381;
    for &b in key {
        h = h.wrapping_shl(5).wrapping_add(h) ^ b as u32;
    }
    h
}

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// One CDB file in memory.
#[derive(Clone, Debug, Default)]
pub struct Cdb {
    pub data: Vec<u8>,
}

impl Cdb {
    pub fn open(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| path.display().to_string())?;
        Self::from_bytes(data).with_context(|| path.display().to_string())
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self> {
        if data.len() < 2048 {
            anyhow::bail!("file too short for a CDB header");
        }
        // Sanity: every header slot points inside the file.
        for i in 0..256 {
            let pos = u32le(&data, i * 8).unwrap_or(0) as usize;
            let len = u32le(&data, i * 8 + 4).unwrap_or(0) as usize;
            if len > 0 && pos.checked_add(len * 8).is_none_or(|e| e > data.len()) {
                anyhow::bail!("CDB header slot {i} points outside the file");
            }
        }
        Ok(Self { data })
    }

    fn get_raw(&self, key: &[u8]) -> Option<Vec<u8>> {
        let b = &self.data;
        if b.len() < 2048 {
            return None;
        }
        let h = cdb_hash(key);
        let slot = (h & 255) as usize;
        let pos = u32le(b, slot * 8)? as usize;
        let len = u32le(b, slot * 8 + 4)? as usize;
        if len == 0 {
            return None;
        }
        let slots = len.checked_mul(2)?;
        let start = (h >> 8) % slots as u32;
        for k in 0..slots {
            let at = pos + (((start + k as u32) % slots as u32) as usize) * 8;
            let hslot = u32le(b, at)?;
            let rec = u32le(b, at + 4)? as usize;
            if rec == 0 {
                return None;
            }
            if hslot == h {
                let klen = u32le(b, rec)? as usize;
                let dlen = u32le(b, rec + 4)? as usize;
                let kstart = rec + 8;
                let dstart = kstart.checked_add(klen)?;
                let dend = dstart.checked_add(dlen)?;
                if dend > b.len() {
                    return None;
                }
                if &b[kstart..kstart + klen] == key {
                    return Some(b[dstart..dend].to_vec());
                }
            }
        }
        None
    }

    /// All records, best effort (header tables walked in order).
    pub fn records(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        let b = &self.data;
        if b.len() < 2048 {
            return out;
        }
        for slot in 0..256 {
            let (Some(pos), Some(len)) = (u32le(b, slot * 8), u32le(b, slot * 8 + 4)) else {
                continue;
            };
            let (pos, len) = (pos as usize, len as usize);
            let Some(slots) = len.checked_mul(2) else { continue };
            if slots == 0 {
                continue;
            }
            for k in 0..slots {
                let at = pos + k * 8;
                if at + 8 > b.len() {
                    break;
                }
                let rec = u32le(b, at + 4).unwrap_or(0) as usize;
                if rec == 0 || rec + 8 > b.len() {
                    continue;
                }
                let (klen, dlen) = (u32le(b, rec).unwrap_or(0) as usize, u32le(b, rec + 4).unwrap_or(0) as usize);
                if klen > 1 << 20 || dlen > 1 << 24 {
                    continue;
                }
                let (ks, ds) = (rec + 8, rec + 8 + klen);
                let de = ds + dlen;
                if de > b.len() {
                    continue;
                }
                out.push((b[ks..ks + klen].to_vec(), b[ds..de].to_vec()));
            }
        }
        out
    }

    pub fn get(&self, key: &[u8]) -> Option<String> {
        let v = self.get_raw(key)?;
        Some(String::from_utf8_lossy(&v).trim_matches('\0').to_string())
    }
}

/// A `hash_pkg` folder: every `*.cdb` loaded, by file stem.
#[derive(Default)]
pub struct HashPkg {
    pub dir: PathBuf,
    pub files: Vec<String>,
    db: HashMap<String, Cdb>,
    /// 8-byte LE hash -> name (built from records whose key is 8 bytes).
    by_hash: HashMap<u64, String>,
    /// lowercase name -> canonical name (from string values).
    by_name: HashMap<String, String>,
}

impl HashPkg {
    pub fn is_present(root: &Path) -> bool {
        root.join("hash_pkg").is_dir()
    }

    pub fn open(root: &Path) -> Result<Self> {
        Self::open_dir(&root.join("hash_pkg"))
    }

    pub fn open_dir(dir: &Path) -> Result<Self> {
        let mut out = Self { dir: dir.to_path_buf(), ..Default::default() };
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .with_context(|| dir.display().to_string())?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_ascii_lowercase().ends_with(".cdb"))
            .collect();
        names.sort();
        for n in names {
            let path = dir.join(&n);
            match Cdb::open(&path) {
                Ok(c) => {
                    for (k, v) in c.records() {
                        let name = String::from_utf8_lossy(&v).trim_matches('\0').to_string();
                        if name.is_empty() {
                            continue;
                        }
                        if k.len() == 8 {
                            let h = u64::from_le_bytes(k[..8].try_into().unwrap());
                            out.by_hash.entry(h).or_insert_with(|| name.clone());
                            // CDBs also store masked hashes; index masked forms too.
                            out.by_hash.entry(h & crate::hashindex::MASK63).or_insert_with(|| name.clone());
                            out.by_hash.entry(h & crate::hashindex::MASK60).or_insert_with(|| name.clone());
                        }
                        out.by_name.entry(name.to_ascii_lowercase()).or_insert(name);
                    }
                    out.files.push(n.clone());
                    out.db.insert(n, c);
                }
                Err(e) => eprintln!("skipping {}: {e:#}", path.display()),
            }
        }
        Ok(out)
    }

    pub fn lookup_hash(&self, h: u64) -> Option<&str> {
        self.by_hash
            .get(&h)
            .or_else(|| self.by_hash.get(&(h & crate::hashindex::MASK63)))
            .or_else(|| self.by_hash.get(&(h & crate::hashindex::MASK60)))
            .map(String::as_str)
    }

    /// FNV-1a variants of `name` looked up as 64/63/60-bit hashes.
    pub fn lookup_name(&self, name: &str) -> Option<&str> {
        if let Some(n) = self.by_name.get(&name.to_ascii_lowercase()) {
            return Some(n);
        }
        let lower = name.to_ascii_lowercase();
        for h in [crate::hashindex::fnv1a64(&lower), crate::hashindex::hash_iw_resource_lower(&lower)] {
            if let Some(n) = self.lookup_hash(h) {
                return Some(n);
            }
        }
        None
    }

    /// Raw key lookup in a single database file.
    pub fn get_in(&self, file: &str, key: &[u8]) -> Option<String> {
        self.db.get(file).and_then(|c| c.get(key))
    }

    pub fn asset_name(&self, kind: &str, hash: u64) -> Option<&str> {
        let _ = kind;
        self.lookup_hash(hash)
    }
}

/// Database file stems Saluki reads (kept for diagnostics / `--hashpkg` output).
pub const KNOWN_DBS: &[&str] = &[
    "bo2_ipak",
    "bo2_sab",
    "bo3_sab",
    "cod_constants",
    "cod_semantics",
    "fnv1a_americanspanish_xsounds",
    "fnv1a_animpkgs_v2",
    "fnv1a_bones",
    "fnv1a_bones_v2",
    "fnv1a_brazilianportugese_xsounds",
    "fnv1a_chinese_xsounds",
    "fnv1a_english_xsounds",
    "fnv1a_french_xsounds",
    "fnv1a_german_xsounds",
    "fnv1a_italian_xsounds",
    "fnv1a_japanese_xsounds",
    "fnv1a_korean_xsounds",
    "fnv1a_polish_xsounds",
    "fnv1a_russian_xsounds",
    "fnv1a_soundbanks_aliases",
    "fnv1a_soundbanks_aliases_v2",
    "fnv1a_soundbanks_v2",
    "fnv1a_spanish_xsounds",
    "fnv1a_strings",
    "fnv1a_xanims",
    "fnv1a_xanims_v2",
    "fnv1a_ximages",
    "fnv1a_ximages_v2",
    "fnv1a_xmaterials",
    "fnv1a_xmaterials_v2",
    "fnv1a_xmodels",
    "fnv1a_xsounds",
    "fnv1a_xsounds_v2",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_cdb(pairs: &[(&[u8], &[u8])]) -> Vec<u8> {
        // Minimal CDB with one hash table holding every record (256 slots share it).
        let mut tables: Vec<u8> = Vec::new();
        let mut recs: Vec<(u32, usize)> = Vec::new();
        for (k, v) in pairs {
            let rec = tables.len();
            recs.push((cdb_hash(k), rec));
            tables.extend_from_slice(&(k.len() as u32).to_le_bytes());
            tables.extend_from_slice(&(v.len() as u32).to_le_bytes());
            tables.extend_from_slice(k);
            tables.extend_from_slice(v);
        }
        // Build per-slot subtables: put every record in its own slot table.
        let mut header = vec![0u8; 2048];
        let mut body: Vec<u8> = Vec::new();
        // Simplest valid layout: one table per used slot, each with slots=len*2 entries.
        let mut by_slot: std::collections::BTreeMap<u8, Vec<(u32, usize)>> = Default::default();
        for (i, (k, _)) in pairs.iter().enumerate() {
            by_slot.entry((cdb_hash(k) & 255) as u8).or_default().push((recs[i].0, recs[i].1));
        }
        for (slot, items) in by_slot {
            let nslots = items.len() * 2;
            let base = body.len();
            // reserve table
            body.extend(vec![0u8; nslots * 8]);
            for (h, rel) in items {
                let start = (h >> 8) % nslots as u32;
                // linear probe for a free cell
                for k in 0..nslots {
                    let at = base + (((start + k as u32) % nslots as u32) as usize) * 8;
                    if u32le(&body, at + 4).unwrap_or(1) == 0 && body[at..at + 8].iter().all(|&b| b == 0) {
                        // record offset = 2048 + tables.len() + body.len() region... fix up below
                        body[at..at + 4].copy_from_slice(&h.to_le_bytes());
                        // placeholder: store index+1, patched after layout is known
                        body[at + 4..at + 8].copy_from_slice(&((rel + 1) as u32).to_le_bytes());
                        break;
                    }
                }
            }
            let pos = 2048 + tables.len() + base;
            // patch record offsets: table cell holds 2048 + tables.len() + rel
            for k in 0..nslots {
                let at = base + k * 8;
                let v = u32le(&body, at + 4).unwrap_or(0);
                if v != 0 {
                    let rel = (v - 1) as usize;
                    let abs = (2048 + tables.len() + rel) as u32;
                    body[at + 4..at + 8].copy_from_slice(&abs.to_le_bytes());
                }
            }
            header[slot as usize * 8..slot as usize * 8 + 4].copy_from_slice(&(pos as u32).to_le_bytes());
            header[slot as usize * 8 + 4..slot as usize * 8 + 8].copy_from_slice(&(items.len() as u32).to_le_bytes());
        }
        [header, tables, body].concat()
    }

    #[test]
    fn cdb_round_trip() {
        let bytes = tiny_cdb(&[(b"hello", b"world"), (&1234u64.to_le_bytes(), b"alias")]);
        let c = Cdb::from_bytes(bytes).unwrap();
        assert_eq!(c.get(b"hello").as_deref(), Some("world"));
        assert_eq!(c.get(&1234u64.to_le_bytes()).as_deref(), Some("alias"));
        assert!(c.get(b"nope").is_none());
    }

    #[test]
    fn known_list_covers_saluki_set() {
        assert!(KNOWN_DBS.contains(&"bo2_ipak"));
        assert!(KNOWN_DBS.contains(&"fnv1a_xmodels"));
        assert!(KNOWN_DBS.contains(&"fnv1a_soundbanks_v2"));
    }
}
