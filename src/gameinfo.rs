//! What a game folder is, from its files: the zones' fastfile versions, the images' IWI versions, and whether what is needed to
//! read it (for 3.19: the IFS helper, the DLL it knows and the client key) is in place.

use crate::iwi;
use crate::zone::export;
use crate::zone::fastfile::version_info;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

/// Looks at a folder. With `deep`, also checks the things that cost time: for an installation with `.ifs` archives, whether the
/// client key can be found in an executable.
pub fn detect(root: &Path, deep: bool) -> GameInfo {
    let mut info = GameInfo { root: root.to_path_buf(), ..Default::default() };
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
    for (ext, what) in [("sabs", "sound banks"), ("sabl", "sound bank labels"), ("ipak", "texture packages"), ("xpak", "stream packages"), ("xsub", "sub-packages"), ("pk3", "zip packages")] {
        let n = count_ext(ext);
        if n > 0 {
            info.notes.push(ok(format!("{n} .{ext} {what}")));
        }
    }
    // `*xpakfile.toc` sidecars Saluki's xpak TOC reader expects.
    let tocs = std::fs::read_dir(root).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().ends_with("xpakfile.toc")).count();
    if tocs > 0 {
        info.notes.push(ok(format!("{tocs} xpak TOC sidecars (*xpakfile.toc)")));
    }
    if root.join("Data").join("data.idx").is_file() || root.join("Data").is_dir() && root.join("Data").join("config").is_dir() {
        info.notes.push(ok("CASC storage (Data/): MW 2019+ / Vanguard / WZM / HQ layout; names resolve via .wni or hash_pkg".to_string()));
    }
}

pub fn cache_path() -> Option<PathBuf> {
    crate::config::env_var_os("CACHE").map(PathBuf::from).or_else(crate::config::cache_dir).map(|d| d.join("games.json"))
}

impl GameInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "root": self.root.to_string_lossy(),
            "name": self.name,
            "zones": self.zones,
            "images": self.images,
            "notes": self.notes.iter().map(|n| json!({ "ok": n.ok, "text": n.text })).collect::<Vec<_>>(),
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
        Some(GameInfo { root, name, zones: strings("zones"), images: strings("images"), notes })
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
    let doc = json!({ "v": 1, "games": games });
    std::fs::write(path, serde_json::to_vec_pretty(&doc).unwrap_or_default())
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
    fn cache_survives_a_save_and_load() {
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
            },
        );
        save_cache(&path, &map).unwrap();
        assert_eq!(load_cache(&path), map);
        std::fs::write(&path, b"{ broken").unwrap();
        assert!(load_cache(&path).is_empty());
        let _ = std::fs::remove_file(&path);
        assert!(load_cache(Path::new("/nonexistent/atlas-games-cache.json")).is_empty());
    }
}
