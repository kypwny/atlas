//! Where images come from.
//!
//! A [`Provider`] lists and reads IWI files from one place (a loose folder, an
//! IWD archive, or - in a separate private add-on - something encrypted). The
//! catalogue merges every provider; the rest of the program never cares where
//! the bytes live.

use crate::iwi::{Header, MAX_HEADER_LEN};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub struct Listing {
    /// File name without directory or extension, lowercase.
    pub name: String,
    /// Provider-specific handle passed back to `read`.
    pub key: String,
    pub size: u64,
}

pub trait Provider: Send + Sync {
    fn label(&self) -> &str;
    fn list(&self) -> Result<Vec<Listing>>;
    fn read(&self, key: &str) -> Result<Vec<u8>>;
    /// First `n` bytes of an entry (headers). Override when cheaper than `read`.
    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let mut v = self.read(key)?;
        v.truncate(n);
        Ok(v)
    }
}

fn stem(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?;
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".iwi").map(str::to_owned)
}

/// A folder of loose `.iwi` files.
pub struct LooseDir {
    label: String,
    dir: PathBuf,
}

impl LooseDir {
    pub fn new(label: impl Into<String>, dir: PathBuf) -> Self {
        Self { label: label.into(), dir }
    }
}

impl Provider for LooseDir {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(&self.dir).with_context(|| format!("reading {}", self.dir.display()))? {
            let e = e?;
            let file_name = e.file_name().to_string_lossy().into_owned();
            if let Some(name) = stem(&file_name) {
                out.push(Listing { name, key: file_name, size: e.metadata().map(|m| m.len()).unwrap_or(0) });
            }
        }
        Ok(out)
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        std::fs::read(self.dir.join(key)).with_context(|| format!("reading {key}"))
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let mut f = File::open(self.dir.join(key)).with_context(|| format!("opening {key}"))?;
        let mut buf = vec![0u8; n];
        let mut got = 0;
        while got < n {
            let r = f.read(&mut buf[got..])?;
            if r == 0 {
                break;
            }
            got += r;
        }
        buf.truncate(got);
        Ok(buf)
    }
}

/// An IWD (zip) archive; images live under `images/`.
pub struct IwdArchive {
    label: String,
    zip: Mutex<zip::ZipArchive<File>>,
}

impl IwdArchive {
    pub fn open(path: &Path) -> Result<Self> {
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let zip = zip::ZipArchive::new(File::open(path)?).with_context(|| format!("opening {}", path.display()))?;
        Ok(Self { label, zip: Mutex::new(zip) })
    }
}

impl Provider for IwdArchive {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        let mut zip = self.zip.lock().unwrap();
        let mut out = Vec::new();
        for i in 0..zip.len() {
            let f = zip.by_index_raw(i)?;
            let n = f.name()?.replace('\\', "/");
            if n.to_ascii_lowercase().starts_with("images/") {
                if let Some(name) = stem(&n) {
                    out.push(Listing { name, key: i.to_string(), size: f.size() });
                }
            }
        }
        Ok(out)
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let mut zip = self.zip.lock().unwrap();
        let mut f = zip.by_index(key.parse()?)?;
        let mut v = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut v)?;
        Ok(v)
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let mut zip = self.zip.lock().unwrap();
        let f = zip.by_index(key.parse()?)?;
        let mut v = Vec::new();
        f.take(n as u64).read_to_end(&mut v)?;
        Ok(v)
    }
}

/// A Black Ops II IPAK. Images have no names inside the IPAK itself, only a hash of the name;
/// when opened from a game folder containing T6 `.ff` zones, `name_map` resolves those hashes to
/// their real `GfxImage` names lazily on the background scan thread, falling back to `0x<hash>`.
pub struct IpakArchive {
    label: String,
    ipak: crate::ipak::Ipak,
    name_root: Option<PathBuf>,
    name_map: Option<Arc<std::sync::OnceLock<std::collections::HashMap<u32, String>>>>,
}

impl IpakArchive {
    pub fn open(path: &Path) -> Result<Self> {
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { label, ipak: crate::ipak::Ipak::open(path)?, name_root: None, name_map: None })
    }

    pub fn open_with_zone_names(
        path: &Path,
        root: PathBuf,
        shared: Arc<std::sync::OnceLock<std::collections::HashMap<u32, String>>>,
    ) -> Result<Self> {
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { label, ipak: crate::ipak::Ipak::open(path)?, name_root: Some(root), name_map: Some(shared) })
    }
}

impl Provider for IpakArchive {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        let resolved = self.name_map.as_ref().zip(self.name_root.as_ref()).map(|(lock, root)| {
            lock.get_or_init(|| crate::zone::t6_models::collect_image_names(root))
        });
        Ok(self
            .ipak
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let name = resolved
                    .and_then(|m| m.get(&e.name_hash).cloned())
                    .unwrap_or_else(|| format!("0x{:08x}", e.name_hash));
                Listing { name, key: i.to_string(), size: e.size as u64 }
            })
            .collect())
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let e = self.ipak.entries.get(key.parse::<usize>()?).context("no such IPAK entry")?;
        self.ipak.read(e)
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let e = self.ipak.entries.get(key.parse::<usize>()?).context("no such IPAK entry")?;
        self.ipak.read_prefix(e, n)
    }
}

/// Inline (embedded `GfxImageLoadDef` / X360 physical) images extracted from IW3, IW4, IW5, T6, or NX1 fastfiles.
/// Loaded lazily inside [`Provider::list`] on the background scan thread.
pub struct ZoneImageProvider {
    label: String,
    zones: Vec<PathBuf>,
    cache: std::sync::OnceLock<Vec<crate::zone::iw_assets::InlineZoneImage>>,
}

impl ZoneImageProvider {
    pub fn new(label: impl Into<String>, zones: Vec<PathBuf>) -> Self {
        Self { label: label.into(), zones, cache: std::sync::OnceLock::new() }
    }

    fn images(&self) -> &[crate::zone::iw_assets::InlineZoneImage] {
        self.cache.get_or_init(|| {
            use crate::zone::fastfile::{self, Family};
            use crate::zone::schema_walk::Game;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for p in &self.zones {
                let mut magic = [0u8; 4];
                let list = if File::open(p).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"NXff" {
                    crate::zone::iw_assets::read_nx1_inline_images(p).unwrap_or_default()
                } else if let Ok(pk) = fastfile::peek(p) {
                    if pk.big_endian {
                        continue;
                    }
                    let game = match (pk.family, pk.version) {
                        (Family::Iw, 5) => Some(Game::Iw3),
                        (Family::Iw, fastfile::VERSION_T4) => Some(Game::T4),
                        (Family::Iw, 276) => Some(Game::Iw4),
                        (Family::Iw, fastfile::VERSION_T5) => Some(Game::T5),
                        (Family::Iw, 1) => Some(Game::Iw5),
                        (Family::Treyarch, fastfile::VERSION_BO2) => Some(Game::T6),
                        _ => None,
                    };
                    game.and_then(|g| crate::zone::iw_assets::read_inline_images(g, p).ok()).unwrap_or_default()
                } else {
                    continue;
                };
                for img in list {
                    if seen.insert(img.name.clone()) {
                        out.push(img);
                    }
                }
            }
            out
        })
    }
}

impl Provider for ZoneImageProvider {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        Ok(self
            .images()
            .iter()
            .enumerate()
            .map(|(i, img)| Listing { name: img.name.clone(), key: i.to_string(), size: img.iwi_bytes.len() as u64 })
            .collect())
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let idx: usize = key.parse()?;
        self.images().get(idx).map(|img| img.iwi_bytes.clone()).context("no such inline zone image")
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        let idx: usize = key.parse()?;
        let img = self.images().get(idx).context("no such inline zone image")?;
        Ok(img.iwi_bytes[..n.min(img.iwi_bytes.len())].to_vec())
    }
}

/// Finds image sources under a game folder (or a folder inside one).
///
/// Looks at the folder itself and at `main`, `hires` and `raw` below it for an
/// `images` folder of loose files and for `*.iwd` archives.
pub fn discover(root: &Path) -> Vec<Arc<dyn Provider>> {
    let mut found: Vec<Arc<dyn Provider>> = Vec::new();
    let mut seen = HashSet::new();
    let t6_names = Arc::new(std::sync::OnceLock::new());
    let mut dirs = vec![root.to_path_buf()];
    for sub in ["main", "hires", "raw", "zone", "zone/all"] {
        dirs.push(root.join(sub));
    }
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let tag = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let images = dir.join("images");
        let loose = if images.is_dir() {
            Some(images)
        } else if dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("images")) {
            Some(dir.clone())
        } else {
            None
        };
        if let Some(images) = loose {
            let canon = images.canonicalize().unwrap_or_else(|_| images.clone());
            if seen.insert(canon) {
                found.push(Arc::new(LooseDir::new(format!("{tag}/images"), images)));
            }
        }
        let mut iwds: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("iwd") || x.eq_ignore_ascii_case("pk3")))
            .collect();
        iwds.sort();
        for p in iwds {
            let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
            if !seen.insert(canon) {
                continue;
            }
            match IwdArchive::open(&p) {
                Ok(a) => found.push(Arc::new(a)),
                Err(e) => eprintln!("skipping {}: {e:#}", p.display()),
            }
        }
        let mut ipaks: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ipak")))
            .collect();
        ipaks.sort();
        if dir == root {
            found.extend(ifs_providers(root));
        }
        for p in ipaks {
            let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
            if !seen.insert(canon) {
                continue;
            }
            match IpakArchive::open_with_zone_names(&p, root.to_path_buf(), Arc::clone(&t6_names)) {
                Ok(a) => found.push(Arc::new(a)),
                Err(e) => eprintln!("skipping {}: {e:#}", p.display()),
            }
        }
    }
    // Inline zone textures (embedded GfxImageLoadDef / NX1 physical pixels) and IW6 (DXGI + .pak):
    let all_zones = crate::zone::export::survey_files(root);
    if !all_zones.is_empty() {
        let is_core = |p: &Path| {
            let n = p.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            n.starts_with("code_pre_gfx")
                || n.starts_with("code_post_gfx")
                || n.starts_with("code_nvidia")
                || n.starts_with("common")
                || n.starts_with("ui")
                || n.starts_with("patch")
                || n.starts_with("mp_menus")
        };
        let mut iw6_zones = Vec::new();
        let mut iw7_zones = Vec::new();
        let mut legacy_zones = Vec::new();
        for p in all_zones {
            match crate::zone::fastfile::peek(&p) {
                Ok(pk) if !pk.big_endian && pk.family == crate::zone::fastfile::Family::Iw && pk.version == crate::zone::iw6::VERSION_IW6 => {
                    iw6_zones.push(p);
                }
                Ok(pk) if !pk.big_endian && pk.family == crate::zone::fastfile::Family::Iw && pk.version == crate::zone::iw7::VERSION_IW7 => {
                    iw7_zones.push(p);
                }
                _ => legacy_zones.push(p),
            }
        }
        if !iw6_zones.is_empty() {
            let picked_iw6: Vec<PathBuf> = if iw6_zones.len() <= 24 {
                iw6_zones
            } else {
                let core: Vec<PathBuf> = iw6_zones.iter().filter(|p| is_core(p)).cloned().collect();
                if core.is_empty() { iw6_zones.into_iter().take(24).collect() } else { core }
            };
            found.push(Arc::new(crate::zone::iw6_assets::Iw6ImageProvider::new(
                "iw6 zones + pak",
                root.to_path_buf(),
                picked_iw6,
            )));
        }
        if !iw7_zones.is_empty() {
            let picked_iw7: Vec<PathBuf> = if iw7_zones.len() <= 24 {
                iw7_zones
            } else {
                let core: Vec<PathBuf> = iw7_zones.iter().filter(|p| is_core(p)).cloned().collect();
                if core.is_empty() { iw7_zones.into_iter().take(24).collect() } else { core }
            };
            found.push(Arc::new(crate::zone::iw7_assets::Iw7ImageProvider::new(
                "iw7 zones + pak",
                root.to_path_buf(),
                picked_iw7,
            )));
        }
        if !legacy_zones.is_empty() {
            let picked: Vec<PathBuf> = if found.is_empty() {
                legacy_zones
            } else {
                legacy_zones.into_iter().filter(|p| is_core(p)).collect()
            };
            if !picked.is_empty() {
                found.push(Arc::new(ZoneImageProvider::new("zone inline", picked)));
            }
        }
    }
    found
}

/// Image providers for an installation's `.ifs` archives (empty when it has none or the helper is not available).
fn ifs_providers(root: &Path) -> Vec<Arc<dyn Provider>> {
    crate::ifs::IfsStore::shared(root).map(|s| s.image_providers()).unwrap_or_default()
}

pub struct Variant {
    pub provider: usize,
    pub key: String,
    pub size: u64,
    pub header: Option<Header>,
    /// IWI version byte, known even when the header could not be parsed (an unsupported game, say).
    pub version: Option<u8>,
    pub error: Option<String>,
}

pub struct ImageEntry {
    pub name: String,
    pub variants: Vec<Variant>,
}

impl ImageEntry {
    pub fn header(&self) -> Option<&Header> {
        self.variants.iter().find_map(|v| v.header.as_ref())
    }
}

pub struct Catalog {
    pub providers: Vec<Arc<dyn Provider>>,
    pub entries: Vec<ImageEntry>,
}

impl Catalog {
    /// How many files carry each IWI version, most common first.
    pub fn versions(&self) -> Vec<(u8, usize)> {
        let mut m: BTreeMap<u8, usize> = BTreeMap::new();
        for v in self.entries.iter().flat_map(|e| &e.variants).filter_map(|v| v.version) {
            *m.entry(v).or_default() += 1;
        }
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }
}

/// Progress shared with the UI while scanning.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

/// Lists every provider and reads all headers (in parallel for loose files).
pub fn scan(providers: Vec<Arc<dyn Provider>>, progress: &Progress) -> Catalog {
    let mut by_name: BTreeMap<String, Vec<Variant>> = BTreeMap::new();
    for (pi, p) in providers.iter().enumerate() {
        let listing = match p.list() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("{}: {e:#}", p.label());
                continue;
            }
        };
        progress.total.fetch_add(listing.len(), Ordering::Relaxed);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
        let chunk = listing.len().div_ceil(threads).max(1);
        let results: Vec<Vec<(String, Variant)>> = std::thread::scope(|s| {
            let handles: Vec<_> = listing
                .chunks(chunk)
                .map(|part| {
                    let p = Arc::clone(p);
                    s.spawn(move || {
                        part.iter()
                            .map(|l| {
                                let head = p.read_head(&l.key, MAX_HEADER_LEN);
                                let version = head.as_ref().ok().filter(|b| b.len() > 3 && &b[..3] == b"IWi").map(|b| b[3]);
                                let (header, error) = match head.and_then(|b| Header::parse(&b)) {
                                    Ok(h) => (Some(h), None),
                                    Err(e) => (None, Some(format!("{e:#}"))),
                                };
                                progress.done.fetch_add(1, Ordering::Relaxed);
                                (l.name.clone(), Variant { provider: pi, key: l.key.clone(), size: l.size, header, version, error })
                            })
                            .collect()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (name, v) in results.into_iter().flatten() {
            by_name.entry(name).or_default().push(v);
        }
    }
    let entries = by_name.into_iter().map(|(name, variants)| ImageEntry { name, variants }).collect();
    Catalog { providers, entries }
}
