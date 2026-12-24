//! Where images come from.
//!
//! A [`Provider`] lists and reads IWI files from one place (a loose folder, an
//! IWD archive, or - in a separate private add-on - something encrypted). The
//! catalogue merges every provider; the rest of the program never cares where
//! the bytes live.

use crate::iwi::{Header, MAX_HEADER_LEN};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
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
    /// Like [`Provider::list`], with optional live progress updates and cooperative cancellation.
    fn list_cancellable(
        &self,
        _progress: &Progress,
        _cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Listing>> {
        self.list()
    }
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
pub type SharedT6ImageNames = Arc<Mutex<Option<Arc<HashMap<u32, String>>>>>;

pub struct IpakArchive {
    label: String,
    ipak: crate::ipak::Ipak,
    name_root: Option<PathBuf>,
    name_map: Option<SharedT6ImageNames>,
}

impl IpakArchive {
    pub fn open(path: &Path) -> Result<Self> {
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { label, ipak: crate::ipak::Ipak::open(path)?, name_root: None, name_map: None })
    }

    pub fn open_with_zone_names(
        path: &Path,
        root: PathBuf,
        shared: SharedT6ImageNames,
    ) -> Result<Self> {
        let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Self { label, ipak: crate::ipak::Ipak::open(path)?, name_root: Some(root), name_map: Some(shared) })
    }

    fn resolve_names(
        &self,
        progress: Option<&Progress>,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<Arc<HashMap<u32, String>>> {
        let (lock, root) = self.name_map.as_ref().zip(self.name_root.as_ref())?;
        let mut guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.as_ref() {
            return Some(Arc::clone(existing));
        }
        let map = Arc::new(crate::zone::t6_models::collect_image_names_cancellable(
            root, progress, cancel,
        ));
        if !cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            *guard = Some(Arc::clone(&map));
        }
        Some(map)
    }
}

impl Provider for IpakArchive {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        let resolved = self.resolve_names(None, None);
        Ok(self
            .ipak
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let name = resolved
                    .as_ref()
                    .and_then(|m| m.get(&e.name_hash).cloned())
                    .unwrap_or_else(|| format!("0x{:08x}", e.name_hash));
                Listing { name, key: i.to_string(), size: u64::from(e.size) }
            })
            .collect())
    }

    fn list_cancellable(
        &self,
        progress: &Progress,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Listing>> {
        let resolved = self.resolve_names(Some(progress), Some(cancel));
        if cancel.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        Ok(self
            .ipak
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let name = resolved
                    .as_ref()
                    .and_then(|m| m.get(&e.name_hash).cloned())
                    .unwrap_or_else(|| format!("0x{:08x}", e.name_hash));
                Listing { name, key: i.to_string(), size: u64::from(e.size) }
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
    discover_inner(root, true)
}

/// Like [`discover`], omitting `.ifs` catalogue providers when callers query [`crate::ifs::IfsStore::tex_image`] directly.
pub fn discover_without_ifs(root: &Path) -> Vec<Arc<dyn Provider>> {
    discover_inner(root, false)
}

fn discover_inner(root: &Path, include_ifs: bool) -> Vec<Arc<dyn Provider>> {
    let mut found: Vec<Arc<dyn Provider>> = Vec::new();
    let mut seen = HashSet::new();
    let t6_names: SharedT6ImageNames = Arc::new(Mutex::new(None));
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
        if include_ifs && dir == root {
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
    // Inline zone textures (embedded GfxImageLoadDef / NX1 physical pixels) and IW6 (DXGI + .pak).
    // Use `survey_files_loose` so CoDOL installations never extract gigabytes of `.ff` archives from
    // `IIPS/*.ifs` during image discovery (CoDOL images come from `ifs_providers`).
    let all_zones = crate::zone::export::survey_files_loose(root);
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

const MAGIC_HDR_CACHE: &[u8; 8] = b"ATHDR001";
const MAGIC_HDR_LZ4: &[u8; 8] = b"ATLZ4\x01\0\0";

/// Compact LZ4-compressed cache of 64-byte image headers keyed by `(provider_label, key) -> (size, head_bytes)`.
/// Skips re-opening loose `.iwi` files and `.iwd` entries on warm launches; never caches pixel payloads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct HeaderCache {
    entries: HashMap<String, (u64, Vec<u8>)>,
}

impl HeaderCache {
    fn key(provider_label: &str, entry_key: &str) -> String {
        format!("{provider_label}\0{entry_key}")
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC_HDR_CACHE);
        let mut keys: Vec<&String> = self.entries.keys().collect();
        keys.sort();
        out.extend_from_slice(&(keys.len() as u32).to_le_bytes());
        for k in keys {
            let (sz, head) = &self.entries[k];
            let kb = k.as_bytes();
            out.extend_from_slice(&(kb.len() as u32).to_le_bytes());
            out.extend_from_slice(kb);
            out.extend_from_slice(&sz.to_le_bytes());
            let hlen = head.len().min(MAX_HEADER_LEN) as u8;
            out.push(hlen);
            out.extend_from_slice(&head[..usize::from(hlen)]);
        }
        let comp = lz4_flex::compress_prepend_size(&out);
        let mut payload = Vec::with_capacity(MAGIC_HDR_LZ4.len() + comp.len());
        payload.extend_from_slice(MAGIC_HDR_LZ4);
        payload.extend_from_slice(&comp);
        payload
    }

    fn from_bytes(raw: &[u8]) -> Option<Self> {
        let body = raw.strip_prefix(MAGIC_HDR_LZ4)?;
        let decoded = lz4_flex::decompress_size_prepended(body).ok()?;
        let mut cur = decoded.as_slice();
        fn take<'a>(c: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, b) = c.split_at_checked(n)?;
            *c = b;
            Some(a)
        }
        if take(&mut cur, 8)? != MAGIC_HDR_CACHE {
            return None;
        }
        let count = u32::from_le_bytes(take(&mut cur, 4)?.try_into().ok()?) as usize;
        if count > cur.len() / 13 {
            return None;
        }
        let mut entries = HashMap::with_capacity(count);
        for _ in 0..count {
            let klen = u32::from_le_bytes(take(&mut cur, 4)?.try_into().ok()?) as usize;
            let k = String::from_utf8(take(&mut cur, klen)?.to_vec()).ok()?;
            let sz = u64::from_le_bytes(take(&mut cur, 8)?.try_into().ok()?);
            let hlen = usize::from(*take(&mut cur, 1)?.first()?);
            if hlen > MAX_HEADER_LEN {
                return None;
            }
            let head = take(&mut cur, hlen)?.to_vec();
            entries.insert(k, (sz, head));
        }
        cur.is_empty().then_some(Self { entries })
    }

    fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| Self::from_bytes(&b)).unwrap_or_default()
    }

    fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        if std::fs::write(&tmp, self.to_bytes()).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Lists every provider and reads all headers (in parallel for loose files).
pub fn scan(providers: Vec<Arc<dyn Provider>>, progress: &Progress) -> Catalog {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    scan_cancellable_inner(None, providers, progress, &cancel)
}

/// Lists every provider and reads all headers with cooperative cancellation support.
pub fn scan_cancellable(
    providers: Vec<Arc<dyn Provider>>,
    progress: &Progress,
    cancel: &std::sync::atomic::AtomicBool,
) -> Catalog {
    scan_cancellable_inner(None, providers, progress, cancel)
}

/// Lists every provider and reads all headers, reusing a compact LZ4 header cache (`zone-imghead-<hash>.bin`)
/// under the user's cache directory so warm launches skip re-reading 64 bytes per `.iwi`/`.iwd` entry.
pub fn scan_cancellable_cached(
    root: &Path,
    providers: Vec<Arc<dyn Provider>>,
    progress: &Progress,
    cancel: &std::sync::atomic::AtomicBool,
) -> Catalog {
    let cpath = crate::zone_cache::cache_file("zone-imghead", root);
    scan_cancellable_inner(cpath.as_deref(), providers, progress, cancel)
}

fn scan_cancellable_inner(
    cache_path: Option<&Path>,
    providers: Vec<Arc<dyn Provider>>,
    progress: &Progress,
    cancel: &std::sync::atomic::AtomicBool,
) -> Catalog {
    let prev = cache_path.map(HeaderCache::load).unwrap_or_default();
    let mut next_entries: HashMap<String, (u64, Vec<u8>)> = HashMap::new();
    let mut dirty = false;
    let mut by_name: BTreeMap<String, Vec<Variant>> = BTreeMap::new();
    for (pi, p) in providers.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let listing = match p.list_cancellable(progress, cancel) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("{}: {e:#}", p.label());
                continue;
            }
        };
        let label = p.label().to_string();
        progress.total.fetch_add(listing.len(), Ordering::Relaxed);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16);
        let chunk = listing.len().div_ceil(threads).max(1);
        let results: Vec<Vec<(String, Variant, Option<(String, u64, Vec<u8>)>)>> = std::thread::scope(|s| {
            let handles: Vec<_> = listing
                .chunks(chunk)
                .map(|part| {
                    let p = Arc::clone(p);
                    let prev = &prev;
                    let label = &label;
                    s.spawn(move || {
                        let mut out = Vec::with_capacity(part.len());
                        for l in part {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            let ckey = if cache_path.is_some() {
                                Some(HeaderCache::key(label, &l.key))
                            } else {
                                None
                            };
                            let cached_head = ckey
                                .as_deref()
                                .and_then(|ck| prev.entries.get(ck))
                                .filter(|(sz, _)| *sz == l.size)
                                .map(|(_, h)| h.clone());
                            let (head, fresh) = match cached_head {
                                Some(h) => (Ok(h), None),
                                None => {
                                    let res = p.read_head(&l.key, MAX_HEADER_LEN);
                                    let to_store = match (&ckey, &res) {
                                        (Some(ck), Ok(b)) if b.len() <= MAX_HEADER_LEN => {
                                            Some((ck.clone(), l.size, b.clone()))
                                        }
                                        _ => None,
                                    };
                                    (res, to_store)
                                }
                            };
                            let version = head.as_ref().ok().filter(|b| b.len() > 3 && &b[..3] == b"IWi").map(|b| b[3]);
                            let (header, error) = match head.and_then(|b| Header::parse(&b)) {
                                Ok(h) => (Some(h), None),
                                Err(e) => (None, Some(format!("{e:#}"))),
                            };
                            progress.done.fetch_add(1, Ordering::Relaxed);
                            out.push((l.name.clone(), Variant { provider: pi, key: l.key.clone(), size: l.size, header, version, error }, fresh));
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (name, v, fresh) in results.into_iter().flatten() {
            if let Some(cp_ck) = fresh {
                dirty = true;
                next_entries.insert(cp_ck.0, (cp_ck.1, cp_ck.2));
            } else if cache_path.is_some() {
                let ck = HeaderCache::key(&label, &v.key);
                if let Some(old) = prev.entries.get(&ck) {
                    next_entries.insert(ck, old.clone());
                }
            }
            by_name.entry(name).or_default().push(v);
        }
    }
    if !cancel.load(Ordering::Relaxed)
        && let Some(cp) = cache_path
        && (dirty || next_entries.len() != prev.entries.len())
    {
        HeaderCache { entries: next_entries }.save(cp);
    }
    let entries = by_name.into_iter().map(|(name, variants)| ImageEntry { name, variants }).collect();
    Catalog { providers, entries }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyProvider(usize);
    impl Provider for DummyProvider {
        fn label(&self) -> &str { "dummy" }
        fn list(&self) -> Result<Vec<Listing>> {
            Ok((0..self.0).map(|i| Listing { name: format!("img_{i}"), key: format!("img_{i}.iwi"), size: 64 }).collect())
        }
        fn read(&self, _key: &str) -> Result<Vec<u8>> { Ok(Vec::new()) }
        fn read_head(&self, _key: &str, _n: usize) -> Result<Vec<u8>> { Ok(Vec::new()) }
    }

    #[test]
    fn scan_cancellable_stops_when_cancelled() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let prog = Progress::default();
        let cat = scan_cancellable(vec![Arc::new(DummyProvider(50))], &prog, &cancel);
        assert!(cat.entries.is_empty());
        assert_eq!(prog.done.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn header_cache_round_trips_and_rejects_corruption() {
        let mut hc = HeaderCache::default();
        hc.entries.insert(HeaderCache::key("main/images", "ak47.iwi"), (1024, b"IWi\x08\x01\x02\x03\x04".to_vec()));
        let bytes = hc.to_bytes();
        let back = HeaderCache::from_bytes(&bytes).unwrap();
        assert_eq!(back, hc);
        assert!(HeaderCache::from_bytes(&bytes[..bytes.len() - 2]).is_none());
        assert!(HeaderCache::from_bytes(b"corrupt").is_none());
    }
}
