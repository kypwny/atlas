//! Unified multi-game weapon bundle, model, and animation collection & porting exporter
//! covering CoD4 (`iw3`), MW2 (`iw4`), MW3 (`iw5`), Black Ops II (`t6`), and Call of Duty Online (`codol`).

use super::{ExportModel, Formats, Options, gdt, safe};
use crate::anim::Animation;
use crate::imgexport::{ImageFormat, NormalDecodeMode, NormalFix, TexturePackMode};
use crate::model::Model;
use crate::modelindex::ModelIndex;
use crate::modelsource;
use crate::sound::{self, AudioFormat, Sound};
use crate::source::{self, Catalog};
use crate::zone::fastfile::{self, Family};
use crate::zone::iw_assets::{self, ExtractedAnim, ExtractedModel, SoundAliasDef, WeaponBundle};
use crate::zone::schema_walk::Game;
use crate::zone::{Zone, export as zexport, t6_anims, t6_models};
use anyhow::{Context, Result};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameKind {
    CoDol,
    Iw3,
    T4,
    Iw4,
    T5,
    Iw5,
    T6,
    Nx1,
    Iw6,
    Iw7,
}

impl GameKind {
    pub fn label(self) -> &'static str {
        match self {
            GameKind::CoDol => "Call of Duty Online",
            GameKind::Iw3 => "Call of Duty 4 (IW3)",
            GameKind::T4 => "World at War (T4)",
            GameKind::Iw4 => "Modern Warfare 2 (IW4)",
            GameKind::T5 => "Black Ops 1 (T5)",
            GameKind::Iw5 => "Modern Warfare 3 (IW5)",
            GameKind::T6 => "Black Ops II (T6)",
            GameKind::Nx1 => "Future Warfare (NX1)",
            GameKind::Iw6 => "Ghosts (IW6)",
            GameKind::Iw7 => "Infinite Warfare (IW7)",
        }
    }

    pub fn schema_game(self) -> Option<Game> {
        match self {
            GameKind::Iw3 => Some(Game::Iw3),
            GameKind::T4 => Some(Game::T4),
            GameKind::Iw4 => Some(Game::Iw4),
            GameKind::T5 => Some(Game::T5),
            GameKind::Iw5 => Some(Game::Iw5),
            GameKind::T6 => Some(Game::T6),
            GameKind::CoDol | GameKind::Nx1 | GameKind::Iw6 | GameKind::Iw7 => None,
        }
    }
}

/// Detects the primary supported game of a game folder or single `.ff` file without extracting `.ifs` archives.
pub fn detect_game_kind(path: &Path) -> Option<GameKind> {
    let files = if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        zexport::survey_files_loose(path)
    };
    for f in files {
        let mut magic = [0u8; 4];
        if std::fs::File::open(&f).and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic)).is_ok() && &magic == b"NXff" {
            return Some(GameKind::Nx1);
        }
        if let Ok(p) = fastfile::peek(&f) {
            if p.big_endian {
                continue;
            }
            match (p.family, p.version) {
                (Family::Iw, v) if matches!(v, fastfile::VERSION_C1 | fastfile::VERSION_QA | fastfile::VERSION_319) => return Some(GameKind::CoDol),
                (Family::Iw, 5) => return Some(GameKind::Iw3),
                (Family::Iw, fastfile::VERSION_T4) => return Some(GameKind::T4),
                (Family::Iw, 276) => return Some(GameKind::Iw4),
                (Family::Iw, fastfile::VERSION_T5) => return Some(GameKind::T5),
                (Family::Iw, 1) => return Some(GameKind::Iw5),
                (Family::Iw, crate::zone::iw6::VERSION_IW6) => return Some(GameKind::Iw6),
                (Family::Iw, crate::zone::iw7::VERSION_IW7) => return Some(GameKind::Iw7),
                (Family::Treyarch, fastfile::VERSION_BO2) => return Some(GameKind::T6),
                _ => {}
            }
        }
    }
    if !path.is_file() && path.join("IIPS").is_dir() {
        return Some(GameKind::CoDol);
    }
    None
}

fn zone_paths(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        zexport::survey_files(path)
    }
}

/// All weapons, sound aliases, and localized display strings collected from a game folder or zone.
#[derive(Default)]
pub struct WeaponCatalog {
    pub game: Option<GameKind>,
    pub weapons: Vec<WeaponBundle>,
    /// Compact decoded scalar weapon attributes keyed by lowercase weapon name (survives warm cache reload).
    pub stats_by_weapon: HashMap<String, crate::weapon_def::WeaponStats>,
    pub sound_aliases: Vec<SoundAliasDef>,
    pub localize: BTreeMap<String, String>,
    pub zones_read: usize,
}

impl WeaponCatalog {
    pub fn display_text<'a>(&'a self, key: &'a str) -> &'a str {
        self.localize.get(key).map(String::as_str).unwrap_or(key)
    }
}

fn prioritize_weapon_zones(files: &mut [PathBuf]) {
    let rank = |p: &Path| -> u8 {
        let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name.starts_with("common") || name.starts_with("patch") {
            0
        } else if name.contains("common") || name.contains("patch") {
            1
        } else if name.ends_with("_load.ff") || name.starts_with("en_") || name.starts_with("fr_") || name.starts_with("de_") || name.starts_with("es_") || name.starts_with("it_") || name.starts_with("ru_") || name.starts_with("pl_") || name.starts_with("jp_") || name.starts_with("ko_") {
            3
        } else {
            2
        }
    };
    files.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
}

pub fn collect_weapons(root: &Path, progress: Option<&(AtomicUsize, AtomicUsize)>) -> Result<WeaponCatalog> {
    collect_weapons_with(root, progress, &|_, _, _| {})
}

/// Parallel, prioritized weapon scan that invokes `on_chunk` after each zone yields weapons or sound aliases.
/// Per-zone results are cached on disk (`zone-weapons-<hash>.bin`) keyed by `(size, mtime)`, so unchanged
/// `.ff` files are served directly from disk without decrypting or inflating.
pub fn collect_weapons_with(
    root: &Path,
    progress: Option<&(AtomicUsize, AtomicUsize)>,
    on_chunk: &(dyn Fn(GameKind, &[WeaponBundle], &[SoundAliasDef]) + Sync),
) -> Result<WeaponCatalog> {
    use crate::ifs_cache::fingerprint;
    use crate::zone_cache::{WeaponScanCache, WeaponZoneEntry, cache_file, zone_key};

    let kind = detect_game_kind(root).with_context(|| format!("no supported CoD4/MW2/MW3/BO2/CoDOL zones found at {}", root.display()))?;
    let mut files = zone_paths(root);
    prioritize_weapon_zones(&mut files);
    if let Some(p) = progress {
        p.0.store(0, Ordering::Relaxed);
        p.1.store(files.len(), Ordering::Relaxed);
    }

    let cpath = cache_file("zone-weapons", root);
    let prev_cache = cpath.as_deref().map(WeaponScanCache::load).unwrap_or_default();
    let stamps: Vec<(String, Option<crate::ifs_cache::Fingerprint>)> = files
        .iter()
        .map(|p| (zone_key(root, p), fingerprint(p)))
        .collect();
    let any_miss = stamps.iter().any(|(k, fp)| {
        fp.is_none_or(|fp| prev_cache.zones.get(k).is_none_or(|e| e.fingerprint != fp))
    });

    let codol_key = if kind == GameKind::CoDol && any_miss {
        Some(zexport::find_key(root)?)
    } else {
        None
    };

    let next_idx = AtomicUsize::new(0);
    let zones_read = AtomicUsize::new(0);
    let merged = std::sync::Mutex::new((
        BTreeSet::<String>::new(),
        BTreeSet::<(String, String)>::new(),
        Vec::<WeaponBundle>::new(),
        HashMap::<String, crate::weapon_def::WeaponStats>::new(),
        Vec::<SoundAliasDef>::new(),
        Vec::<(String, Vec<(String, String)>)>::new(),
        iw_assets::CodolWeaponRecipes::default(),
    ));
    let fresh_entries = std::sync::Mutex::new(Vec::<(String, WeaponZoneEntry)>::new());
    let total_bytes: u64 = files.iter().map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
    let avg_bytes = total_bytes / files.len().max(1) as u64;
    let max_workers = if avg_bytes > 20 * 1024 * 1024 { 2 } else { 4 };
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, max_workers).min(files.len().max(1));

    std::thread::scope(|s| {
        for _ in 0..workers {
            let files = &files;
            let stamps = &stamps;
            let prev_cache = &prev_cache;
            let codol_key = &codol_key;
            let next_idx = &next_idx;
            let zones_read = &zones_read;
            let merged = &merged;
            let fresh_entries = &fresh_entries;
            s.spawn(move || {
                let mut raw_buf = Vec::new();
                loop {
                let i = next_idx.fetch_add(1, Ordering::Relaxed);
                if i >= files.len() {
                    break;
                }
                let path = &files[i];
                let (zkey, fp) = (&stamps[i].0, stamps[i].1);

                let (ws, wstats, als, locs, recs, ok) = if let Some(fp) = fp
                    && let Some(hit) = prev_cache.zones.get(zkey)
                    && hit.fingerprint == fp
                {
                    let stats = hit
                        .weapon_stats
                        .iter()
                        .map(|(tag, pairs)| crate::weapon_def::WeaponStats::from_compact_attrs(*tag, pairs))
                        .collect();
                    (hit.weapons.clone(), stats, hit.sound_aliases.clone(), hit.localize.clone(), hit.recipes.clone(), true)
                } else {
                    let computed = match kind {
                        GameKind::CoDol => {
                            let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            if let Some(key) = codol_key.as_ref()
                                && let Ok(z) = Zone::open_shared(path, key)
                            {
                                let (ws, als, locs, recs) = zexport::zone_weapons_aliases_localize_recipes(&z, &zname);
                                (ws, als, locs, recs, true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                        GameKind::Iw3 | GameKind::T4 | GameKind::Iw4 | GameKind::T5 | GameKind::Iw5 => {
                            let g = kind.schema_game().unwrap();
                            if let Ok(assets) = iw_assets::read_zone_mode_buf(g, path, iw_assets::ReadMode::MetadataOnly, &mut raw_buf) {
                                (assets.weapons, assets.sound_aliases, Vec::new(), iw_assets::CodolWeaponRecipes::default(), true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                        GameKind::T6 => {
                            if let Ok((ws, aliases)) = t6_models::read_weapons_and_sounds(path) {
                                (ws, aliases, Vec::new(), iw_assets::CodolWeaponRecipes::default(), true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                        GameKind::Nx1 => {
                            if let Ok(assets) = iw_assets::read_nx1_zone(path) {
                                (assets.weapons, assets.sound_aliases, Vec::new(), iw_assets::CodolWeaponRecipes::default(), true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                        GameKind::Iw6 => {
                            if let Ok(assets) = crate::zone::iw6_assets::read_iw6_zone(path) {
                                (assets.weapons, assets.sound_aliases, Vec::new(), iw_assets::CodolWeaponRecipes::default(), true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                        GameKind::Iw7 => {
                            if let Ok(assets) = crate::zone::iw7_assets::read_iw7_zone(path) {
                                (assets.weapons, assets.sound_aliases, Vec::new(), iw_assets::CodolWeaponRecipes::default(), true)
                            } else {
                                (Vec::new(), Vec::new(), Vec::new(), iw_assets::CodolWeaponRecipes::default(), false)
                            }
                        }
                    };
                    let decoded_stats: Vec<crate::weapon_def::WeaponStats> = computed
                        .0
                        .iter()
                        .map(|w| crate::weapon_def::WeaponStats::decode(&w.record))
                        .collect();
                    if computed.4 && let Some(fp) = fp {
                        let compact_stats = decoded_stats
                            .iter()
                            .map(crate::weapon_def::WeaponStats::to_compact_attrs)
                            .collect();
                        fresh_entries.lock().unwrap().push((
                            zkey.clone(),
                            WeaponZoneEntry {
                                fingerprint: fp,
                                weapons: computed.0.clone(),
                                weapon_stats: compact_stats,
                                sound_aliases: computed.1.clone(),
                                localize: computed.2.clone(),
                                recipes: computed.3.clone(),
                            },
                        ));
                    }
                    (computed.0, decoded_stats, computed.1, computed.2, computed.3, computed.4)
                };

                if ok {
                    zones_read.fetch_add(1, Ordering::Relaxed);
                    let mut new_w = Vec::new();
                    let mut new_a = Vec::new();
                    {
                        let mut g = merged.lock().unwrap();
                        if !recs.is_empty() {
                            g.6.extend(recs);
                        }
                        for (idx, w) in ws.into_iter().enumerate() {
                            let key = w.name.to_ascii_lowercase();
                            if g.0.insert(key.clone()) {
                                if let Some(st) = wstats.get(idx) {
                                    g.3.insert(key, st.clone());
                                }
                                new_w.push(w.clone());
                                g.2.push(w);
                            }
                        }
                        for a in als {
                            if g.1.insert((a.alias_name.to_ascii_lowercase(), a.sound_file.to_ascii_lowercase())) {
                                new_a.push(a.clone());
                                g.4.push(a);
                            }
                        }
                        if !locs.is_empty() {
                            g.5.push((zkey.clone(), locs));
                        }
                    }
                    if !new_w.is_empty() || !new_a.is_empty() {
                        on_chunk(kind, &new_w, &new_a);
                    }
                }
                if let Some(p) = progress {
                    p.0.fetch_add(1, Ordering::Relaxed);
                }
            }
            });
        }
    });

    if let Some(cp) = cpath.as_deref() {
        let fresh = fresh_entries.into_inner().unwrap();
        let live: std::collections::HashSet<&str> = stamps.iter().map(|(k, _)| k.as_str()).collect();
        let had_stale = prev_cache.zones.keys().any(|k| !live.contains(k.as_str()));
        if !fresh.is_empty() || had_stale {
            let mut next_cache = prev_cache;
            next_cache.zones.retain(|k, _| live.contains(k.as_str()));
            for (k, entry) in fresh {
                next_cache.zones.insert(k, entry);
            }
            let _ = next_cache.save(cp);
        }
    }

    let (_, _, mut weapons, stats_by_weapon, sound_aliases, mut zone_locs, all_recipes) = merged.into_inner().unwrap();
    if kind == GameKind::CoDol && !all_recipes.is_empty() {
        zexport::apply_codol_weapon_recipes(&mut weapons, &all_recipes);
    }
    weapons.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    zone_locs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut localize = BTreeMap::new();
    for (_, pairs) in zone_locs {
        for (k, v) in pairs {
            localize.entry(k).or_insert(v);
        }
    }
    Ok(WeaponCatalog {
        game: Some(kind),
        weapons,
        stats_by_weapon,
        sound_aliases,
        localize,
        zones_read: zones_read.load(Ordering::Relaxed),
    })
}

/// Orders zone files so `common*` and previously high-yield zones scan first for fast streaming,
/// while skipping zones whose cached fingerprint already proved they contain zero assets of this kind.
fn plan_zone_work(
    root: &Path,
    files: &[PathBuf],
    cache: &crate::zone_cache::ZonePresenceCache,
    for_models: bool,
) -> (Vec<(PathBuf, String, Option<crate::ifs_cache::Fingerprint>)>, usize) {
    use crate::ifs_cache::fingerprint;
    use crate::zone_cache::zone_key;

    let mut skipped = 0usize;
    let mut work: Vec<(u32, bool, PathBuf, String, Option<crate::ifs_cache::Fingerprint>)> = Vec::with_capacity(files.len());
    for path in files {
        let zkey = zone_key(root, path);
        let fp = fingerprint(path);
        let cached_count = fp.and_then(|f| {
            let e = cache.zones.get(&zkey)?;
            (e.fingerprint == f).then(|| if for_models { e.models } else { e.anims }).flatten()
        });
        if cached_count == Some(0) {
            skipped += 1;
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_common = stem == "common_mp" || stem == "common" || stem.starts_with("common_");
        let priority = cached_count.unwrap_or(1);
        work.push((priority, is_common, path.clone(), zkey, fp));
    }
    work.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)).then_with(|| a.3.cmp(&b.3)));
    let planned = work.into_iter().map(|(_, _, p, k, fp)| (p, k, fp)).collect();
    (planned, skipped)
}

/// Collects every decoded animation across all zones of `root` (CoDOL, IW3, IW4, IW5, T6, NX1, IW6, IW7).
pub fn collect_anims(root: &Path, progress: Option<&(AtomicUsize, AtomicUsize)>) -> Result<Vec<ExtractedAnim>> {
    collect_anims_with(root, progress, &|_| {})
}

/// Parallel, streaming animation collector with targeted [`iw_assets::ReadMode::AnimsOnly`] decoding,
/// reusable per-worker buffers, and per-zone presence caching (`zone-presence-<hash>.bin`).
pub fn collect_anims_with<F>(
    root: &Path,
    progress: Option<&(AtomicUsize, AtomicUsize)>,
    on_batch: &F,
) -> Result<Vec<ExtractedAnim>>
where
    F: Fn(&[ExtractedAnim]) + Sync,
{
    use crate::zone_cache::{ZonePresenceCache, ZonePresenceEntry, cache_file};
    use std::collections::HashSet;
    use std::sync::Mutex;

    let kind = detect_game_kind(root).with_context(|| format!("no supported zones found at {}", root.display()))?;
    let files = zone_paths(root);
    let cpath = cache_file("zone-presence", root);
    let mut cache = cpath.as_deref().map(ZonePresenceCache::load).unwrap_or_default();
    let (work, skipped) = plan_zone_work(root, &files, &cache, false);

    if let Some(p) = progress {
        p.0.store(skipped, Ordering::Relaxed);
        p.1.store(files.len(), Ordering::Relaxed);
    }
    if work.is_empty() {
        return Ok(Vec::new());
    }

    let codol_key = if kind == GameKind::CoDol { Some(zexport::find_key(root)?) } else { None };
    let next_idx = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4)
        .min(work.len());
    let merged: Mutex<(HashSet<String>, Vec<ExtractedAnim>)> = Mutex::new((HashSet::new(), Vec::new()));
    let presence_updates: Mutex<Vec<(String, crate::ifs_cache::Fingerprint, u32)>> = Mutex::new(Vec::new());
    let failed: Mutex<Vec<String>> = Mutex::new(Vec::new());

    std::thread::scope(|s| {
        for _ in 0..workers {
            let work = &work;
            let next_idx = &next_idx;
            let codol_key = &codol_key;
            let merged = &merged;
            let presence_updates = &presence_updates;
            let failed = &failed;
            s.spawn(move || {
                let mut raw_buf: Vec<u8> = Vec::new();
                loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((path, zkey, fp)) = work.get(i) else { break };
                    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let zone_res: Result<Vec<ExtractedAnim>> = match kind {
                        GameKind::CoDol => match codol_key.as_ref().map(|k| Zone::open_shared(path, k)) {
                            Some(Ok(z)) => Ok(zexport::zone_anims(&z)
                                .into_iter()
                                .map(|raw| {
                                    let bone_count = raw.bone_names.len();
                                    let name = raw.name.clone();
                                    let anim = raw.decode().map_err(|e| format!("{e:#}"));
                                    ExtractedAnim { name, zone: zname.clone(), bone_count, anim }
                                })
                                .collect()),
                            Some(Err(e)) => Err(e),
                            None => Ok(Vec::new()),
                        },
                        GameKind::Iw3 | GameKind::T4 | GameKind::Iw4 | GameKind::T5 | GameKind::Iw5 => {
                            let g = kind.schema_game().unwrap();
                            iw_assets::read_zone_mode_buf(g, path, iw_assets::ReadMode::AnimsOnly, &mut raw_buf)
                                .map(|a| a.anims)
                        }
                        GameKind::T6 => t6_anims::read_anims_file(path).map(|(anims, _)| {
                            anims
                                .into_iter()
                                .filter(|a| !a.name.starts_with(','))
                                .map(|a| ExtractedAnim {
                                    name: a.name,
                                    zone: zname.clone(),
                                    bone_count: a.bone_count,
                                    anim: a.anim,
                                })
                                .collect()
                        }),
                        GameKind::Nx1 => iw_assets::read_nx1_zone(path).map(|a| a.anims),
                        GameKind::Iw6 => crate::zone::iw6_assets::read_iw6_zone(path).map(|a| a.anims),
                        GameKind::Iw7 => crate::zone::iw7_assets::read_iw7_zone(path).map(|a| a.anims),
                    };

                    match zone_res {
                        Ok(anims) => {
                            if let Some(fp) = fp {
                                presence_updates.lock().unwrap_or_else(|p| p.into_inner()).push((
                                    zkey.clone(),
                                    *fp,
                                    anims.len() as u32,
                                ));
                            }
                            let mut fresh = Vec::new();
                            {
                                let mut g = merged.lock().unwrap_or_else(|p| p.into_inner());
                                for a in anims {
                                    if g.0.insert(a.name.to_ascii_lowercase()) {
                                        fresh.push(a.clone());
                                        g.1.push(a);
                                    }
                                }
                            }
                            if !fresh.is_empty() {
                                on_batch(&fresh);
                            }
                        }
                        Err(e) => {
                            let mut f = failed.lock().unwrap_or_else(|p| p.into_inner());
                            if f.len() < 5 {
                                f.push(format!("{zname}: {e:#}"));
                            } else {
                                f.push(String::new());
                            }
                        }
                    }
                    if let Some(p) = progress {
                        p.0.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    let fails = failed.into_inner().unwrap_or_else(|p| p.into_inner());
    if !fails.is_empty() {
        let samples: Vec<&str> = fails.iter().filter(|s| !s.is_empty()).map(String::as_str).collect();
        crate::log::log(&format!(
            "collect_anims: skipped {} unreadable zone(s) (sample: {})",
            fails.len(),
            samples.join("; ")
        ));
    }

    let updates = presence_updates.into_inner().unwrap_or_else(|p| p.into_inner());
    if !updates.is_empty() && let Some(cp) = cpath.as_deref() {
        for (k, fp, count) in updates {
            let entry = cache.zones.entry(k).or_insert(ZonePresenceEntry {
                fingerprint: fp,
                models: None,
                anims: None,
            });
            if entry.fingerprint != fp {
                entry.fingerprint = fp;
                entry.models = None;
            }
            entry.anims = Some(count);
        }
        let _ = cache.save(cp);
    }

    let mut out = merged.into_inner().unwrap_or_else(|p| p.into_inner()).1;
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

/// Collects zone-embedded models for IW3, IW4, IW5, T6, NX1, IW6, and IW7 (used by unified Models tab & `--exportmodel` fallback).
pub fn collect_zone_models(root: &Path, progress: Option<&(AtomicUsize, AtomicUsize)>) -> Result<Vec<ExtractedModel>> {
    let out = std::sync::Mutex::new(Vec::new());
    collect_zone_models_with(root, progress, &|batch| {
        out.lock().unwrap_or_else(|p| p.into_inner()).extend(batch);
    })?;
    let mut list = out.into_inner().unwrap_or_else(|p| p.into_inner());
    list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(list)
}

/// Parallel, zero-duplicate streaming zone-model collector with targeted [`iw_assets::ReadMode::ModelsOnly`]
/// decoding, bounded per-worker buffers, and per-zone presence caching (`zone-presence-<hash>.bin`).
pub fn collect_zone_models_with<F>(
    root: &Path,
    progress: Option<&(AtomicUsize, AtomicUsize)>,
    on_batch: &F,
) -> Result<usize>
where
    F: Fn(Vec<ExtractedModel>) + Sync,
{
    use crate::zone_cache::{ZonePresenceCache, ZonePresenceEntry, cache_file};
    use std::collections::HashSet;
    use std::sync::Mutex;

    let kind = detect_game_kind(root).with_context(|| format!("no supported zones found at {}", root.display()))?;
    if kind == GameKind::CoDol {
        return Ok(0);
    }
    let files = zone_paths(root);
    let cpath = cache_file("zone-presence", root);
    let mut cache = cpath.as_deref().map(ZonePresenceCache::load).unwrap_or_default();
    let (work, skipped) = plan_zone_work(root, &files, &cache, true);

    if let Some(p) = progress {
        p.0.store(skipped, Ordering::Relaxed);
        p.1.store(files.len(), Ordering::Relaxed);
    }
    if work.is_empty() {
        return Ok(0);
    }

    let next_idx = AtomicUsize::new(0);
    let total_bytes: u64 = work.iter().map(|(p, _, _)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
    let avg_bytes = total_bytes / work.len().max(1) as u64;
    let max_workers = if avg_bytes > 20 * 1024 * 1024 { 2 } else { 4 };
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, max_workers))
        .unwrap_or(2)
        .min(work.len());
    let seen: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let presence_updates: Mutex<Vec<(String, crate::ifs_cache::Fingerprint, u32)>> = Mutex::new(Vec::new());
    let failed: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let total_models = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for _ in 0..workers {
            let work = &work;
            let next_idx = &next_idx;
            let seen = &seen;
            let presence_updates = &presence_updates;
            let failed = &failed;
            let total_models = &total_models;
            s.spawn(move || {
                let mut raw_buf: Vec<u8> = Vec::new();
                loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((path, zkey, fp)) = work.get(i) else { break };
                    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let zone_res: Result<Vec<ExtractedModel>> = match kind {
                        GameKind::Iw3 | GameKind::T4 | GameKind::Iw4 | GameKind::T5 | GameKind::Iw5 => {
                            let g = kind.schema_game().unwrap();
                            iw_assets::read_zone_mode_buf(g, path, iw_assets::ReadMode::ModelsOnly, &mut raw_buf)
                                .map(|a| a.models)
                        }
                        GameKind::T6 => t6_models::read_models_file(path).map(|(models, _)| {
                            models
                                .models
                                .iter()
                                .map(|m| t6_models::to_extracted_model(m, &zname))
                                .collect()
                        }),
                        GameKind::Nx1 => iw_assets::read_nx1_zone(path).map(|a| a.models),
                        GameKind::Iw6 => crate::zone::iw6_assets::read_iw6_zone(path).map(|a| a.models),
                        GameKind::Iw7 => crate::zone::iw7_assets::read_iw7_zone(path).map(|a| a.models),
                        GameKind::CoDol => Ok(Vec::new()),
                    };
                    if raw_buf.capacity() > 64 * 1024 * 1024 {
                        raw_buf = Vec::new();
                    }

                    match zone_res {
                        Ok(models) => {
                            let valid: Vec<ExtractedModel> = models
                                .into_iter()
                                .filter(|m| !m.lods.is_empty() && m.lods.iter().any(|l| !l.parts.is_empty()))
                                .collect();
                            if let Some(fp) = fp {
                                presence_updates.lock().unwrap_or_else(|p| p.into_inner()).push((
                                    zkey.clone(),
                                    *fp,
                                    valid.len() as u32,
                                ));
                            }
                            let mut fresh = Vec::new();
                            {
                                let mut g = seen.lock().unwrap_or_else(|p| p.into_inner());
                                for m in valid {
                                    if g.insert(m.name.to_ascii_lowercase()) {
                                        fresh.push(m);
                                    }
                                }
                            }
                            if !fresh.is_empty() {
                                total_models.fetch_add(fresh.len(), Ordering::Relaxed);
                                on_batch(fresh);
                            }
                        }
                        Err(e) => {
                            let mut f = failed.lock().unwrap_or_else(|p| p.into_inner());
                            if f.len() < 5 {
                                f.push(format!("{zname}: {e:#}"));
                            } else {
                                f.push(String::new());
                            }
                        }
                    }
                    if let Some(p) = progress {
                        p.0.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    let fails = failed.into_inner().unwrap_or_else(|p| p.into_inner());
    if !fails.is_empty() {
        let samples: Vec<&str> = fails.iter().filter(|s| !s.is_empty()).map(String::as_str).collect();
        crate::log::log(&format!(
            "collect_zone_models: skipped {} unreadable zone(s) (sample: {})",
            fails.len(),
            samples.join("; ")
        ));
    }

    let updates = presence_updates.into_inner().unwrap_or_else(|p| p.into_inner());
    if !updates.is_empty() && let Some(cp) = cpath.as_deref() {
        for (k, fp, count) in updates {
            let entry = cache.zones.entry(k).or_insert(ZonePresenceEntry {
                fingerprint: fp,
                models: None,
                anims: None,
            });
            if entry.fingerprint != fp {
                entry.fingerprint = fp;
                entry.anims = None;
            }
            entry.models = Some(count);
        }
        let _ = cache.save(cp);
    }

    Ok(total_models.load(Ordering::Relaxed))
}

/// Collects deduplicated materials across every zone of an IW3, IW4, IW5, T6, or NX1 game folder (for the Materials tab).
pub fn collect_materials(root: &Path, progress: Option<&(AtomicUsize, AtomicUsize)>) -> Result<Vec<crate::modelindex::Material>> {
    let kind = detect_game_kind(root).with_context(|| format!("no supported zones found at {}", root.display()))?;
    if kind == GameKind::CoDol {
        anyhow::bail!("use the model index for {}", kind.label());
    }
    let files = zone_paths(root);
    if let Some(p) = progress {
        p.0.store(0, Ordering::Relaxed);
        p.1.store(files.len(), Ordering::Relaxed);
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for path in &files {
        let mats = match kind {
            GameKind::Nx1 => iw_assets::read_nx1_materials(path).ok(),
            GameKind::Iw6 => crate::zone::iw6_assets::read_iw6_materials(path).ok(),
            GameKind::Iw7 => crate::zone::iw7_assets::read_iw7_materials(path).ok(),
            _ => kind.schema_game().and_then(|g| iw_assets::read_zone_materials(g, path).ok()),
        };
        if let Some(mats) = mats {
            for m in mats {
                if seen.insert(m.name.to_ascii_lowercase()) {
                    out.push(m);
                }
            }
        }
        if let Some(p) = progress {
            p.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

/// Finds animations matching exact names or `prefix*` across any supported game.
pub fn find_animations_any(root: &Path, names: &[String]) -> Result<(Vec<Animation>, Vec<String>)> {
    if names.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let matches = |n: &str| {
        names.iter().any(|pat| match pat.strip_suffix('*') {
            Some(prefix) => n.starts_with(prefix),
            None => n.eq_ignore_ascii_case(pat),
        })
    };
    let mut found = Vec::new();
    let mut problems = Vec::new();
    for ea in collect_anims(root, None)? {
        if matches(&ea.name) {
            match ea.anim {
                Ok(a) => found.push(a),
                Err(e) => problems.push(format!("{}: {e}", ea.name)),
            }
        }
    }
    Ok((found, problems))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WeaponPreset {
    #[default]
    CastBlender,
    Bo3ApeGdt,
    Iw4xOat,
    RawAll,
}

impl WeaponPreset {
    pub const ALL: [(WeaponPreset, &'static str); 4] = [
        (WeaponPreset::CastBlender, "Cast (Blender / Maya)"),
        (WeaponPreset::Bo3ApeGdt, "BO3 APE + GDT"),
        (WeaponPreset::Iw4xOat, "IW4x / CoD4 / OAT"),
        (WeaponPreset::RawAll, "All formats"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            WeaponPreset::CastBlender => "cast",
            WeaponPreset::Bo3ApeGdt => "bo3",
            WeaponPreset::Iw4xOat => "oat",
            WeaponPreset::RawAll => "all",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "cast" | "blender" => WeaponPreset::CastBlender,
            "bo3" | "ape" | "bo3-gdt" => WeaponPreset::Bo3ApeGdt,
            "oat" | "iw4x" | "cod4" => WeaponPreset::Iw4xOat,
            "all" | "raw" => WeaponPreset::RawAll,
            _ => return None,
        })
    }

    pub fn to_options(self) -> WeaponExportOptions {
        match self {
            WeaponPreset::CastBlender => WeaponExportOptions {
                preset: self,
                export: Options {
                    formats: Formats { glb: false, obj: false, xmodel_export: false, xanim_export: false, semodel: false, cast: true, separate_cast_anims: true, seanim: false },
                    images: true,
                    image_format: ImageFormat::Png,
                    normal_fix: NormalFix::OpenGl,
                    normal_mode: NormalDecodeMode::Auto,
                    texture_pack: TexturePackMode::PbrMetRough,
                    scale: 1.0,
                    unit: super::Unit::Default,
                    bake: false,
                },
                with_hands: None,
                all_lods: false,
                gdt: false,
                gdt_preset: gdt::GdtPreset::Bo3Ape,
                zone_source_csv: false,
                audio_format: AudioFormat::Wav,
            },
            WeaponPreset::Bo3ApeGdt => WeaponExportOptions {
                preset: self,
                export: Options {
                    formats: Formats { glb: false, obj: false, xmodel_export: true, xanim_export: true, semodel: false, cast: true, separate_cast_anims: true, seanim: false },
                    images: true,
                    image_format: ImageFormat::Tiff,
                    normal_fix: NormalFix::DirectX,
                    normal_mode: NormalDecodeMode::Auto,
                    texture_pack: TexturePackMode::SplitSpecGloss,
                    scale: 1.0,
                    unit: super::Unit::Default,
                    bake: false,
                },
                with_hands: None,
                all_lods: true,
                gdt: true,
                gdt_preset: gdt::GdtPreset::Bo3Ape,
                zone_source_csv: false,
                audio_format: AudioFormat::Wav,
            },
            WeaponPreset::Iw4xOat => WeaponExportOptions {
                preset: self,
                export: Options {
                    formats: Formats { glb: false, obj: false, xmodel_export: true, xanim_export: true, semodel: false, cast: false, separate_cast_anims: false, seanim: false },
                    images: true,
                    image_format: ImageFormat::Dds,
                    normal_fix: NormalFix::None,
                    normal_mode: NormalDecodeMode::Auto,
                    texture_pack: TexturePackMode::Raw,
                    scale: 1.0,
                    unit: super::Unit::Default,
                    bake: false,
                },
                with_hands: None,
                all_lods: true,
                gdt: true,
                gdt_preset: gdt::GdtPreset::LegacyOat,
                zone_source_csv: true,
                audio_format: AudioFormat::Wav,
            },
            WeaponPreset::RawAll => WeaponExportOptions {
                preset: self,
                export: Options {
                    formats: Formats { glb: true, obj: false, xmodel_export: true, xanim_export: true, semodel: true, cast: true, separate_cast_anims: true, seanim: true },
                    images: true,
                    image_format: ImageFormat::Png,
                    normal_fix: NormalFix::OpenGl,
                    normal_mode: NormalDecodeMode::Auto,
                    texture_pack: TexturePackMode::PbrMetRough,
                    scale: 1.0,
                    unit: super::Unit::Default,
                    bake: false,
                },
                with_hands: None,
                all_lods: true,
                gdt: true,
                gdt_preset: gdt::GdtPreset::Bo3Ape,
                zone_source_csv: true,
                audio_format: AudioFormat::Wav,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeaponExportOptions {
    pub preset: WeaponPreset,
    pub export: Options,
    pub with_hands: Option<String>,
    pub all_lods: bool,
    pub gdt: bool,
    pub gdt_preset: gdt::GdtPreset,
    pub zone_source_csv: bool,
    pub audio_format: AudioFormat,
}

impl Default for WeaponExportOptions {
    fn default() -> Self {
        WeaponPreset::CastBlender.to_options()
    }
}

#[derive(Clone, Debug, Default)]
pub struct WeaponExportReport {
    pub weapon: String,
    pub models_exported: usize,
    pub anims_exported: usize,
    pub images_missing: usize,
    pub sounds_exported: usize,
    pub sounds_missing: Vec<String>,
    pub files_written: Vec<PathBuf>,
}

fn load_model_by_name(
    _root: &Path,
    kind: GameKind,
    name: &str,
    codol_catalog: Option<&modelsource::ModelCatalog>,
    codol_index: Option<&ModelIndex>,
    zone_models: &HashMap<String, ExtractedModel>,
) -> Option<ExtractedModel> {
    let key = name.trim_start_matches(',').to_ascii_lowercase();
    if kind == GameKind::CoDol {
        if let Some(cat) = codol_catalog {
            let file = codol_index
                .and_then(|i| i.models.iter().find(|m| m.name.eq_ignore_ascii_case(&key)))
                .and_then(|m| m.lods.first().and_then(|l| l.file.clone()))
                .map(|f| f.trim_start_matches(',').to_string())
                .unwrap_or_else(|| key.clone());
            if let Some(entry) = cat.entries.iter().find(|e| e.name.eq_ignore_ascii_case(&file)) {
                if let Ok(bytes) = cat.providers[entry.provider].read(&entry.key) {
                    if let Ok(m) = Model::parse(&bytes) {
                        let em = ExportModel::from_streamed(&m, codol_index, &file);
                        return Some(ExtractedModel {
                            name: em.name,
                            zone: String::new(),
                            bones: em.bones,
                            lods: vec![iw_assets::ExtractedLod { dist: 0.0, parts: em.parts }],
                            materials: em.materials,
                        });
                    }
                }
            }
        }
    }
    zone_models.get(&key).cloned()
}

/// Exports a single weapon's full bundle (models, animations, textures, sounds, `weapon.json`, optional `.gdt` / `zone_source`).
/// The default export folder of a weapon: `base/<weapon name>`.
pub fn weapon_dir(base: &Path, bundle: &WeaponBundle) -> PathBuf {
    super::named_dir(base, &bundle.name)
}

pub fn export_weapon(
    root: &Path,
    bundle: &WeaponBundle,
    aliases: &[SoundAliasDef],
    out_dir: &Path,
    opts: &WeaponExportOptions,
) -> Result<WeaponExportReport> {
    let kind = detect_game_kind(root).context("unknown game folder")?;
    let mut report = WeaponExportReport { weapon: bundle.name.clone(), ..Default::default() };
    std::fs::create_dir_all(out_dir)?;

    let img_catalog: Option<Catalog> = {
        let providers = source::discover(root);
        if providers.is_empty() { None } else { Some(source::scan(providers, &source::Progress::default())) }
    };

    // Load models (either CoDOL streamed catalog + index, or zone-embedded models)
    let codol_catalog = (kind == GameKind::CoDol).then(|| modelsource::scan(modelsource::discover(root)));
    let codol_index = if kind == GameKind::CoDol {
        let p = (AtomicUsize::new(0), AtomicUsize::new(0));
        zexport::build_index(root, &p).ok().map(|txt| ModelIndex::parse(&txt))
    } else {
        None
    };
    let mut zone_model_map: HashMap<String, ExtractedModel> = HashMap::new();
    if kind != GameKind::CoDol {
        if let Ok(list) = collect_zone_models(root, None) {
            for m in list {
                zone_model_map.entry(m.name.to_ascii_lowercase()).or_insert(m);
            }
        }
    }

    // Gather target model names
    let mut model_names: Vec<String> = Vec::new();
    for m in bundle.viewmodels.iter().chain(&bundle.worldmodels).chain(bundle.extra_models.iter().map(|(_, n)| n)) {
        let clean = m.trim_start_matches(',').to_string();
        if !clean.is_empty() && !model_names.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
            model_names.push(clean);
        }
    }
    if let Some(hands) = opts.with_hands.as_ref().or(bundle.hand_model.as_ref()) {
        let clean = hands.trim_start_matches(',').to_string();
        if !clean.is_empty() && !model_names.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
            model_names.push(clean);
        }
    }

    // Collect & decode animations
    let anim_names: Vec<String> = bundle.anims.iter().map(|a| a.anim_name.clone()).collect();
    let (anims, _) = if anim_names.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        find_animations_any(root, &anim_names)?
    };

    let mut gdt_models: Vec<(ExportModel, Vec<(String, f32)>)> = Vec::new();
    let mut bind_model: Option<ExportModel> = None;

    for mname in &model_names {
        let Some(em_full) = load_model_by_name(root, kind, mname, codol_catalog.as_ref(), codol_index.as_ref(), &zone_model_map) else {
            continue;
        };
        let lod_count = if opts.all_lods { em_full.lods.len().max(1) } else { 1 };
        let mut lod_paths = Vec::new();
        for lod_idx in 0..lod_count {
            let mut em = em_full.to_export_model(lod_idx);
            if lod_idx > 0 {
                em.name = format!("{}_lod{lod_idx}", em_full.name);
            }
            if bind_model.is_none() && bundle.viewmodels.iter().any(|v| v.eq_ignore_ascii_case(mname)) {
                bind_model = Some(em.clone());
            }
            // Attach animations only on the primary viewmodel (LOD0)
            let is_primary_vm = lod_idx == 0 && bundle.viewmodels.first().is_some_and(|v| v.eq_ignore_ascii_case(mname));
            let anim_slice = if is_primary_vm { &anims[..] } else { &[] };
            let (written, missing) = super::export(&em, out_dir, img_catalog.as_ref(), &opts.export, anim_slice)?;
            report.images_missing += missing.len();
            report.files_written.extend(written);
            if opts.export.formats.xmodel_export {
                lod_paths.push((format!("xmodel\\{}.XMODEL_EXPORT", safe(&em.name)), em_full.lods.get(lod_idx).map(|l| l.dist).unwrap_or(0.0)));
            }
        }
        gdt_models.push((em_full.to_export_model(0), lod_paths));
        report.models_exported += 1;
    }

    // Ensure animations are still exported if no viewmodel was present in the zones
    if bundle.viewmodels.is_empty() && !anims.is_empty() {
        let dummy = bind_model.clone().unwrap_or_else(|| ExportModel { name: bundle.name.clone(), ..Default::default() });
        let mut anim_opts = opts.export.clone();
        anim_opts.formats.glb = false;
        anim_opts.formats.obj = false;
        anim_opts.formats.xmodel_export = false;
        anim_opts.formats.semodel = false;
        anim_opts.formats.cast = false;
        anim_opts.images = false;
        let (written, _) = super::export(&dummy, out_dir, None, &anim_opts, &anims)?;
        report.files_written.extend(written);
    }
    report.anims_exported = anims.len();

    // Resolve and export sounds (from weapon aliases + notetrackSoundMap + anim sndnt# notifies)
    let mut wanted_aliases: BTreeSet<String> = BTreeSet::new();
    for (_, a) in &bundle.sound_aliases {
        wanted_aliases.insert(a.to_ascii_lowercase());
    }
    for (_, a) in &bundle.notetrack_sounds {
        wanted_aliases.insert(a.to_ascii_lowercase());
    }
    for anim in &anims {
        for (note, _) in &anim.notifies {
            if let Some(rest) = note.strip_prefix("sndnt#") {
                if let Some((_, mapped)) = bundle.notetrack_sounds.iter().find(|(k, _)| k.eq_ignore_ascii_case(rest)) {
                    wanted_aliases.insert(mapped.to_ascii_lowercase());
                } else {
                    wanted_aliases.insert(rest.to_ascii_lowercase());
                }
            }
        }
    }

    let matched_aliases: Vec<SoundAliasDef> = aliases
        .iter()
        .filter(|a| wanted_aliases.contains(&a.alias_name.to_ascii_lowercase()))
        .cloned()
        .collect();

    if !matched_aliases.is_empty() || !wanted_aliases.is_empty() {
        let mut sound_index: HashMap<String, Sound> = HashMap::new();
        for zf in zone_paths(root) {
            if let Ok(list) = sound::read_zone_with_root(&zf, Some(root)) {
                for s in list {
                    sound_index.entry(s.name.replace('\\', "/").to_ascii_lowercase()).or_insert(s);
                }
            }
        }
        for s in sound::read_streamed(root) {
            sound_index.entry(s.name.replace('\\', "/").to_ascii_lowercase()).or_insert(s);
        }

        let sdir = out_dir.join("sound");
        let mut exported_sound_files = BTreeSet::new();
        for alias in &matched_aliases {
            let fkey = alias.sound_file.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
            let found = sound_index.get(&fkey).or_else(|| {
                let stem = fkey.rsplit_once('.').map(|(a, _)| a).unwrap_or(&fkey);
                sound_index.iter().find(|(k, _)| k.rsplit_once('.').map(|(a, _)| a).unwrap_or(k.as_str()) == stem).map(|(_, v)| v)
            });
            if let Some(snd) = found {
                if exported_sound_files.insert(fkey) {
                    let (ext, bytes) = snd.export_as(opts.audio_format);
                    let rel = snd.name.replace('\\', "/");
                    let rel_stem = rel.rsplit_once('.').map(|(a, _)| a).unwrap_or(&rel);
                    let dest = sdir.join(format!("{rel_stem}.{ext}"));
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&dest, bytes)?;
                    report.files_written.push(dest);
                    report.sounds_exported += 1;
                }
            } else if !alias.sound_file.is_empty() {
                report.sounds_missing.push(format!("{} -> {}", alias.alias_name, alias.sound_file));
            }
        }

        if !matched_aliases.is_empty() {
            let csv_path = out_dir.join("soundaliases.csv");
            std::fs::write(&csv_path, gdt::soundaliases_csv(&matched_aliases))?;
            report.files_written.push(csv_path);
        }
    }

    // Write GDT & zone_source CSV if enabled
    if opts.gdt {
        let model_refs: Vec<(&ExportModel, Vec<(String, f32)>)> = gdt_models.iter().map(|(m, l)| (m, l.clone())).collect();
        let anim_refs: Vec<(&Animation, String)> = anims.iter().map(|a| (a, format!("xanim\\{}.XANIM_EXPORT", safe(&a.name)))).collect();
        let gdt_text = gdt::build_gdt(&model_refs, &anim_refs, opts.export.image_format.extension(), opts.gdt_preset);
        let gdt_path = out_dir.join(format!("{}.gdt", safe(&bundle.name)));
        std::fs::write(&gdt_path, gdt_text)?;
        report.files_written.push(gdt_path);
    }

    if opts.zone_source_csv {
        let zs_dir = out_dir.join("zone_source");
        std::fs::create_dir_all(&zs_dir)?;
        let mnames: Vec<String> = gdt_models.iter().map(|(m, _)| m.name.clone()).collect();
        let anames: Vec<String> = anims.iter().map(|a| a.name.clone()).collect();
        let matnames: Vec<String> = gdt_models.iter().flat_map(|(m, _)| m.materials.iter().map(|x| x.name.clone())).collect();
        let snames: Vec<String> = matched_aliases.iter().map(|a| a.alias_name.clone()).collect();
        let zs_path = zs_dir.join(format!("{}.csv", safe(&bundle.name)));
        std::fs::write(&zs_path, gdt::zone_source_csv(&mnames, &anames, &matnames, &snames))?;
        report.files_written.push(zs_path);
    }

    // Write weapon.json manifest
    let manifest = json!({
        "name": bundle.name,
        "display_name": bundle.display_name,
        "game": bundle.game,
        "zone": bundle.zone,
        "viewmodels": bundle.viewmodels,
        "worldmodels": bundle.worldmodels,
        "hand_model": bundle.hand_model,
        "extra_models": bundle.extra_models,
        "anims": bundle.anims.iter().map(|a| json!({ "slot": a.slot, "name": a.anim_name })).collect::<Vec<_>>(),
        "hide_tags": bundle.hide_tags,
        "notetrack_sounds": bundle.notetrack_sounds,
        "sound_aliases": bundle.sound_aliases,
        "effects": bundle.effects,
        "materials": bundle.materials,
        "export_summary": {
            "models_exported": report.models_exported,
            "anims_exported": report.anims_exported,
            "images_missing": report.images_missing,
            "sounds_exported": report.sounds_exported,
            "sounds_missing": report.sounds_missing,
        }
    });
    let json_path = out_dir.join("weapon.json");
    std::fs::write(&json_path, serde_json::to_vec_pretty(&manifest)?)?;
    report.files_written.push(json_path);

    Ok(report)
}

/// Fallback for `--exportmodel` when a game has zone-embedded models (IW3/IW4/IW5/T6) instead of CoDOL streamed files.
pub fn export_zone_model_by_name(root: &Path, name: &str, out_dir: &Path, opts: &Options, anim_names: &[String]) -> Result<(Vec<PathBuf>, Vec<String>)> {
    let models = collect_zone_models(root, None)?;
    let found = models
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .with_context(|| format!("no zone model named {name}"))?;
    let em = found.to_export_model(0);
    let img_catalog = {
        let p = source::discover(root);
        let prog = source::Progress::default();
        if p.is_empty() { None } else { Some(source::scan(p, &prog)) }
    };
    let (anims, _) = find_animations_any(root, anim_names)?;
    super::export(&em, out_dir, img_catalog.as_ref(), opts, &anims)
}
