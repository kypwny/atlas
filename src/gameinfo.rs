//! What a game folder is, from its files: the zones' fastfile versions, the images' IWI versions, and whether what is needed to
//! read it (for 3.19: the IFS helper, the DLL it knows and the client key) is in place.

use crate::ifs_cache::fingerprint;
use crate::iwi;
use crate::zone::export;
use crate::zone::fastfile::version_info;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub ok: bool,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameInfo {
    pub root: PathBuf,
    /// Best guess at the game and build, for headings.
    pub name: String,
    pub zones: Vec<String>,
    pub images: Vec<String>,
    pub notes: Vec<Note>,
    /// Metadata signature of the folder when this summary was built (`0` when absent/legacy).
    pub stamp: u64,
    /// Whether executable client-key probing (`deep`) was included in this summary.
    pub deep: bool,
}

fn ok(text: impl Into<String>) -> Note {
    Note { ok: true, text: text.into() }
}

fn problem(text: impl Into<String>) -> Note {
    Note { ok: false, text: text.into() }
}

/// The IWI version of the first image found loose in the folder or in an IWD, if any.
fn sample_image_version(root: &Path) -> Option<u8> {
    for sub in ["main", "hires", "raw", ""] {
        let dir = if sub.is_empty() { root.to_path_buf() } else { root.join(sub) };
        let images = if dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("images")) { dir.clone() } else { dir.join("images") };
        if let Ok(rd) = std::fs::read_dir(&images) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("iwi")) {
                    let mut head = vec![0u8; 4];
                    if std::fs::File::open(e.path()).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && &head[..3] == b"IWi" {
                        return Some(head[3]);
                    }
                }
            }
        }
    }
    None
}

/// Computes a fast metadata-only signature (file names, sizes and mtimes) of the paths [`detect`] inspects.
/// Returns a non-zero `u64` (`0` is reserved for unstamped legacy cache entries).
pub fn folder_stamp(root: &Path) -> u64 {
    let mut h = Sha256::new();
    h.update(b"atlas-gameinfo-stamp-v1\0");
    let root_meta = std::fs::metadata(root).ok();
    h.update([u8::from(root_meta.as_ref().is_some_and(|m| m.is_dir()))]);

    let hash_dir = |h: &mut Sha256, tag: &str, dir: &Path| {
        h.update(tag.as_bytes());
        h.update([0]);
        let mut rows: Vec<(String, u64, i64, u32)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                if !m.is_file() {
                    return None;
                }
                let (secs, nanos) = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or((0, 0), |d| (d.as_secs() as i64, d.subsec_nanos()));
                Some((e.file_name().to_string_lossy().into_owned(), m.len(), secs, nanos))
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        h.update((rows.len() as u32).to_le_bytes());
        for (name, len, secs, nanos) in rows {
            h.update(name.as_bytes());
            h.update([0]);
            h.update(len.to_le_bytes());
            h.update(secs.to_le_bytes());
            h.update(nanos.to_le_bytes());
        }
    };

    let hash_file = |h: &mut Sha256, tag: &str, path: &Path| {
        h.update(tag.as_bytes());
        h.update([0]);
        match fingerprint(path) {
            Some(fp) => {
                h.update([1]);
                h.update(fp.size.to_le_bytes());
                h.update(fp.secs.to_le_bytes());
                h.update(fp.nanos.to_le_bytes());
            }
            None => h.update([0]),
        }
    };

    hash_dir(&mut h, "root", root);
    for f in export::survey_files_loose(root) {
        let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy();
        hash_file(&mut h, &format!("ff:{rel}"), &f);
    }
    for sub in ["main/images", "hires/images", "raw/images", "images", "hash_pkg", "IIPS/IIPSDownload", "raw/video", "main/video", "video", "zone", "zone/all", "main", "english", "all"] {
        hash_dir(&mut h, sub, &root.join(sub));
    }
    hash_file(&mut h, "ifs2", &root.join("IIPS").join("IFS2.dll"));
    hash_file(&mut h, "casc_idx", &root.join("Data").join("data.idx"));
    h.update([u8::from(root.join("Data").join("config").is_dir())]);
    match crate::ifs::helper_path() {
        Some(p) => hash_file(&mut h, "ifs_helper", &p),
        None => h.update(b"no_ifs_helper\0"),
    }

    let digest = h.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap()).max(1)
}

/// Looks at a folder. With `deep`, also checks the things that cost time: for an installation with `.ifs` archives, whether the
/// client key can be found in an executable.
pub fn detect(root: &Path, deep: bool) -> GameInfo {
    let mut info = GameInfo { root: root.to_path_buf(), stamp: folder_stamp(root), deep, ..Default::default() };
    let survey = export::survey(root);
    for ((family, version), n) in &survey.by_version {
        info.zones.push(format!("{n} zones, fastfile v{version}: {}", version_info(*family, *version).build));
    }
    if let Some(((family, version), _)) = survey.by_version.first() {
        info.name = version_info(*family, *version).build.to_string();
    }
    if let Some(v) = sample_image_version(root) {
        let e = iwi::engine(v);
        info.images.push(e.label(v));
        if info.name.is_empty() {
            info.name = e.game.to_string();
        }
    }
    if info.name.is_empty() {
        info.name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string());
    }
    detect_newer_packages(root, &mut info);
    let ifs_dir = root.join("IIPS").join("IIPSDownload");
    let dll = root.join("IIPS").join("IFS2.dll");
    if ifs_dir.is_dir() && dll.is_file() {
        let archives = std::fs::read_dir(&ifs_dir).map(|rd| rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("ifs"))).count()).unwrap_or(0);
        info.notes.push(ok(format!("{archives} .ifs archives (the images, models and zones of this build live in them)")));
        match crate::ifs::helper_path() {
            Some(p) => info.notes.push(ok(format!("IFS helper: {}", p.display()))),
            None => info.notes.push(problem("IFS helper not built: run cargo build --release --target i686-pc-windows-msvc in tools/ifs_helper")),
        }
        match crate::ifs::dll_is_known(&dll) {
            Some(true) => info.notes.push(ok("IFS2.dll is a build the helper knows")),
            Some(false) => info.notes.push(problem("IFS2.dll is not a build the helper knows (it checks the file's SHA-256)")),
            None => info.notes.push(problem("IFS2.dll could not be read")),
        }
        if deep {
            match crate::ifs::LooseKey::find(root) {
                Some(_) => info.notes.push(ok("client key found in an executable of this folder")),
                None => info.notes.push(problem("no executable in this folder carries the client key")),
            }
        }
    }
    if info.zones.is_empty() && info.images.is_empty() && info.notes.is_empty() {
        info.notes.push(problem("no zones, images or archives found here (is this the game folder?)"));
    }
    info
}

/// Newer titles (BO7 / MW 2019-2026 / Vanguard / WZM): no `.ff` zones on disk.
/// Saluki loads them from `*.ipak / *.xpak (+*.toc) / *.xsub / *.sabs` plus the
/// `hash_pkg/*.cdb` name databases (or Blizzard CASC `Data/`). This only reports
/// what is present so the viewer/extractor can pick the right package reader;
/// per-title `XModel/XAnim/GfxImage` layouts are still decoded title by title.
fn detect_newer_packages(root: &Path, info: &mut GameInfo) {
    let count_ext = |ext: &str| {
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)))
            .count()
    };
    let hash_pkg = root.join("hash_pkg");
    if hash_pkg.is_dir() {
        let cdbs = std::fs::read_dir(&hash_pkg).map(|rd| rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("cdb"))).count()).unwrap_or(0);
        info.notes.push(ok(format!("hash_pkg: {cdbs} .cdb name databases (Saluki hash_pkg.zip set)")));
        if info.name == root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() {
            info.name = "Modern CoD packages (hash_pkg present: BO7 / MW 2019+ / Vanguard / WZM)".to_string();
        }
    }
    for (ext, what) in [("sabs", "sound banks"), ("sabl", "sound bank labels"), ("ipak", "texture packages"), ("pak", "stream packages"), ("xpak", "stream packages"), ("xsub", "sub-packages"), ("pk3", "zip packages")] {
        let n = count_ext(ext);
        if n > 0 {
            info.notes.push(ok(format!("{n} .{ext} {what}")));
        }
    }
    let paks = crate::pak::PakStore::discover(root);
    if !paks.files.is_empty() && count_ext("pak") == 0 {
        info.notes.push(ok(format!("{} .pak stream packages in subfolders", paks.files.len())));
    }
    let movies = crate::movies::discover(root);
    if !movies.is_empty() {
        info.notes.push(ok(format!("{} .bik/.bk2 movies", movies.len())));
    }
    // `*xpakfile.toc` sidecars Saluki's xpak TOC reader expects.
    let tocs = std::fs::read_dir(root).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().ends_with("xpakfile.toc")).count();
    if tocs > 0 {
        info.notes.push(ok(format!("{tocs} xpak TOC sidecars (*xpakfile.toc)")));
    }
    if root.join("Data").join("data.idx").is_file() || root.join("Data").is_dir() && root.join("Data").join("config").is_dir() {
        let extra = match crate::casc::CascStorage::open(root) {
            Ok(c) => format!(" ({} .idx entries, {} data.* archives)", c.entries.len(), c.data_files.len()),
            Err(_) => String::new(),
        };
        info.notes.push(ok(format!("CASC storage (Data/){extra}")));
    }
}

pub fn cache_path() -> Option<PathBuf> {
    crate::config::env_var_os("CACHE").map(PathBuf::from).or_else(crate::config::cache_dir).map(|d| d.join("games.json"))
}

impl GameInfo {
    /// True when the folder's files or metadata changed since this summary was recorded (or when loaded from an older cache).
    pub fn is_stale(&self) -> bool {
        self.stamp == 0 || self.stamp != folder_stamp(&self.root)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "root": self.root.to_string_lossy(),
            "name": self.name,
            "zones": self.zones,
            "images": self.images,
            "notes": self.notes.iter().map(|n| json!({ "ok": n.ok, "text": n.text })).collect::<Vec<_>>(),
            "stamp": format!("{:016x}", self.stamp),
            "deep": self.deep,
        })
    }

    pub fn from_json(v: &Value) -> Option<GameInfo> {
        let root = PathBuf::from(v["root"].as_str()?);
        let name = v["name"].as_str()?.to_string();
        let strings = |k: &str| -> Vec<String> {
            v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        let notes = v["notes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|n| Some(Note { ok: n["ok"].as_bool()?, text: n["text"].as_str()?.to_string() }))
                    .collect()
            })
            .unwrap_or_default();
        let stamp = v["stamp"].as_str().and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0);
        let deep = v["deep"].as_bool().unwrap_or(false);
        Some(GameInfo { root, name, zones: strings("zones"), images: strings("images"), notes, stamp, deep })
    }
}

/// Loads cached folder summaries from disk; missing or damaged files return an empty map.
pub fn load_cache(path: &Path) -> HashMap<String, GameInfo> {
    let Some(v) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return HashMap::new();
    };
    let Some(obj) = v["games"].as_object() else {
        return HashMap::new();
    };
    obj.iter().filter_map(|(k, entry)| GameInfo::from_json(entry).map(|info| (k.clone(), info))).collect()
}

pub fn save_cache(path: &Path, cache: &HashMap<String, GameInfo>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let games: serde_json::Map<String, Value> = cache.iter().map(|(k, info)| (k.clone(), info.to_json())).collect();
    let doc = json!({ "v": 2, "games": games });
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&doc).unwrap_or_default())?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_a_version_9_image_is_named_after_the_game() {
        let dir = std::env::temp_dir().join(format!("codol-gameinfo-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("main").join("images")).unwrap();
        let mut iwi = b"IWi\x09".to_vec();
        iwi.extend(vec![0u8; 28]);
        std::fs::write(dir.join("main").join("images").join("x.iwi"), iwi).unwrap();
        let g = detect(&dir, false);
        assert_eq!(g.name, "Call of Duty Online");
        assert_eq!(g.images, vec!["Call of Duty Online (IWI v9)".to_string()]);
        assert!(!g.is_stale());
        // Adding a fastfile invalidates the folder stamp.
        let mut ff = b"IWffu100".to_vec();
        ff.extend_from_slice(&423u32.to_le_bytes());
        std::fs::write(dir.join("mp_test.ff"), ff).unwrap();
        assert!(g.is_stale());
        let g2 = detect(&dir, false);
        assert!(!g2.is_stale());
        assert!(g2.zones.iter().any(|z| z.contains("423")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_folder_says_so() {
        let dir = std::env::temp_dir().join(format!("codol-gameinfo-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let g = detect(&dir, false);
        assert!(g.notes.iter().any(|n| !n.ok && n.text.contains("no zones")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_survives_a_save_and_load_and_flags_unstamped_entries_stale() {
        let path = std::env::temp_dir().join(format!("atlas-games-cache-{}.json", std::process::id()));
        let mut map = HashMap::new();
        map.insert(
            "D:/Games/mwr".into(),
            GameInfo {
                root: PathBuf::from("D:/Games/mwr"),
                name: "Modern Warfare Remastered".into(),
                zones: vec!["205 zones, fastfile v66: Modern Warfare Remastered".into()],
                images: vec!["Call of Duty: MWR (IWI v13)".into()],
                notes: vec![ok("ready"), problem("missing key")],
                stamp: 0x1234_5678_9abc_def0,
                deep: true,
            },
        );
        save_cache(&path, &map).unwrap();
        // Overwrite existing file atomically a second time to verify rename-replace behavior on Windows.
        save_cache(&path, &map).unwrap();
        assert_eq!(load_cache(&path), map);

        // Legacy v1 JSON without `stamp` loads with stamp == 0 so `is_stale()` triggers a refresh.
        std::fs::write(
            &path,
            br#"{"v":1,"games":{"D:/Games/old":{"root":"D:/Games/old","name":"Old","zones":[],"images":[],"notes":[]}}}"#,
        )
        .unwrap();
        let legacy = load_cache(&path);
        assert!(legacy["D:/Games/old"].is_stale());

        std::fs::write(&path, b"{ broken").unwrap();
        assert!(load_cache(&path).is_empty());
        let _ = std::fs::remove_file(&path);
        assert!(load_cache(Path::new("/nonexistent/atlas-games-cache.json")).is_empty());
    }
}
