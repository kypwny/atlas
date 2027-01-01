//! Turns a replayed zone into model-index records (the format described in `modelindex`).

use super::replay::{INSERT, MatRec, Recorder, Replay};
use super::Zone;
use super::fastfile::Family;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt::Write;

fn dash(s: Option<&str>) -> &str {
    match s {
        Some(s) if !s.is_empty() => s,
        _ => "-",
    }
}

fn material_for<'a>(rec: &'a Recorder, start: i64, reference: u32) -> Option<&'a MatRec> {
    let start = if start >= 0 { start } else { via_alias(rec, 5, reference)? };
    rec.material_by_start.get(&(start as usize)).map(|&i| &rec.materials[i])
}

fn via_alias(rec: &Recorder, ty: u32, reference: u32) -> Option<i64> {
    if reference == 0 {
        return None;
    }
    rec.aliases.get(&(ty, reference)).map(|&s| s as i64)
}

/// Appends the zone's models, materials and textures to `out`.
pub fn write_zone(out: &mut String, zone_name: &str, version: u32, rec: &Recorder, strings: &[Option<String>]) {
    let _ = writeln!(out, "zone\t{zone_name}\t{version}");
    for m in &rec.models {
        let Some(name) = &m.name else { continue };
        let _ = writeln!(out, "model\t{name}\t{}\t{}\t{}", m.bones, m.roots, m.surfs);
        if let Some(sk) = &m.skel {
            // bone names are resolved here (they index the zone's own script string table)
            let names: Vec<String> = sk
                .names
                .chunks_exact(2)
                .map(|c| strings.get(u16::from_le_bytes([c[0], c[1]]) as usize).and_then(|s| s.clone()).unwrap_or_else(|| "-".into()))
                .collect();
            let hex = |b: &[u8]| -> String { b.iter().map(|x| format!("{x:02x}")).collect() };
            let _ = writeln!(out, "skel	{name}	{}	{}	{}	{}	{}", names.join(","), hex(&sk.parents), hex(&sk.quats), hex(&sk.trans), hex(&sk.base));
        }
        for j in 0..4 {
            let sn = if m.lod_start[j] >= 0 { rec.surfs.get(&(m.lod_start[j] as usize)).and_then(|s| s.as_deref()) } else { None };
            let sn = sn.or_else(|| via_alias(rec, 3, m.lod_ref[j]).and_then(|s| rec.surfs.get(&(s as usize)).and_then(|s| s.as_deref())));
            let hex: String = m.lod[j].iter().map(|b| format!("{b:02x}")).collect();
            let _ = writeln!(out, "lod\t{name}\t{j}\t{hex}\t{}", dash(sn));
        }
        for j in 0..m.mat_start.len() {
            let mt = material_for(rec, m.mat_start[j], m.mat_ref[j]);
            let _ = writeln!(out, "mat\t{name}\t{j}\t{}", dash(mt.and_then(|m| m.name.as_deref())));
        }
    }
    let mut done: HashSet<*const MatRec> = HashSet::new();
    for m in &rec.models {
        for j in 0..m.mat_start.len() {
            let Some(mt) = material_for(rec, m.mat_start[j], m.mat_ref[j]) else { continue };
            let Some(mname) = &mt.name else { continue };
            if !done.insert(mt as *const MatRec) {
                continue;
            }
            let _ = writeln!(out, "material\t{mname}\t{}", mt.textures.len());
            for (k, t) in mt.textures.iter().enumerate() {
                let image = if t.image_start >= 0 { rec.images.get(&(t.image_start as usize)).and_then(|s| s.as_deref()) } else { None };
                let image = image.or_else(|| via_alias(rec, 10, t.image_ref).and_then(|s| rec.images.get(&(s as usize)).and_then(|s| s.as_deref())));
                let _ = writeln!(out, "tex\t{mname}\t{k}\t{}\t{}\t{:08x}\t{}", t.semantic, t.sampler, t.hash, dash(image));
            }
            // Render state: technique-set name, the stored header and the state-bits table (decoded by the index reader).
            let techset = if mt.techset_start >= 0 { rec.techsets.get(&(mt.techset_start as usize)).and_then(|s| s.as_deref()) } else { None };
            let techset = techset.or_else(|| via_alias(rec, 9, mt.techset_ref).and_then(|s| rec.techsets.get(&(s as usize)).and_then(|s| s.as_deref())));
            let hex = |b: &[u8]| -> String { b.iter().map(|x| format!("{x:02x}")).collect() };
            let _ = writeln!(out, "state\t{mname}\t{}\t{}\t{}", dash(techset), hex(&mt.header), hex(&mt.state_bits));
            for c in mt.constants.chunks_exact(32) {
                let name: String = c[4..16].iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
                let f = |o: usize| f32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
                let _ = writeln!(out, "const\t{mname}\t{name}\t{}\t{}\t{}\t{}", f(16), f(20), f(24), f(28));
            }
        }
    }
    let _ = INSERT;
}

/// Outcome of replaying one zone.
pub struct ZoneReport {
    pub assets: usize,
    pub failed: Vec<(usize, u32, String)>,
    pub models: usize,
    pub materials: usize,
}

/// Replays every asset of `zone` and appends its index records to `out`. Stops at the first asset that fails.
pub fn export_zone(zone: &Zone, zone_name: &str, out: &mut String) -> ZoneReport {
    let mut report = ZoneReport { assets: zone.assets.len(), failed: Vec::new(), models: 0, materials: 0 };
    let mut replay = match Replay::new(zone) {
        Ok(r) => r,
        Err(f) => {
            report.failed.push((usize::MAX, 0, format!("{} at {:#x}", f.what, f.at)));
            return report;
        }
    };
    // Like the C harness: a failed asset is reported and the walk resumes at the next directory entry.
    for i in 0..zone.assets.len() {
        if let Err(f) = replay.replay_asset(zone, i) {
            report.failed.push((i, zone.assets[i].asset_type, format!("{} at {:#x}", f.what, f.at)));
        }
    }
    report.models = replay.rec.models.len();
    report.materials = replay.rec.materials.len();
    write_zone(out, zone_name, zone.version, &replay.rec, &zone.script_strings());
    report
}

/// Appends the zone's animations as `anim` lines: name, header, bone names, notifies, then the flat data arrays (hex).
pub fn write_anims(out: &mut String, rec: &Recorder, strings: &[Option<String>], filter: Option<&str>) {
    let hex = |b: &[u8]| -> String { b.iter().map(|x| format!("{x:02x}")).collect() };
    let script = |i: u16| strings.get(i as usize).and_then(|s| s.clone()).unwrap_or_else(|| "-".into());
    for a in &rec.anims {
        let Some(name) = &a.name else { continue };
        if filter.is_some_and(|f| !name.contains(f)) {
            continue;
        }
        let delta_col = |d: &Option<super::replay::DeltaRec>| match d {
            Some(d) => format!("{}:{}:{}:{}:{}", hex(&d.header), hex(&d.constant), hex(&d.frames), hex(&d.indices), hex(&d.data)),
            None => "-".to_string(),
        };
        let names: Vec<String> = a.names.chunks_exact(2).map(|c| script(u16::from_le_bytes([c[0], c[1]]))).collect();
        let notifies: Vec<String> = a.notify.chunks_exact(8).map(|c| format!("{}:{}", script(u16::from_le_bytes([c[0], c[1]])), f32::from_le_bytes([c[4], c[5], c[6], c[7]]))).collect();
        let _ = writeln!(
            out,
            "anim	{name}	{}	{}	{}	{}	{}	{}	{}	{}	{}\t{}\t{}\t{}",
            hex(&a.header),
            names.join(","),
            notifies.join(","),
            hex(&a.data_byte),
            hex(&a.data_short),
            hex(&a.data_int),
            hex(&a.random_short),
            hex(&a.random_byte),
            hex(&a.indices),
            delta_col(&a.delta[0]),
            delta_col(&a.delta[1]),
            delta_col(&a.delta[2])
        );
    }
}

/// Turns a recorded animation into decodable raw arrays, resolving script strings through the zone's table.
pub fn raw_anim(a: &super::replay::AnimRec, strings: &[Option<String>]) -> Option<crate::anim::RawAnim> {
    let script = |i: u16| strings.get(i as usize).and_then(|s| s.clone()).unwrap_or_else(|| "-".into());
    let le16 = |b: &[u8]| -> Vec<i16> { b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect() };
    Some(crate::anim::RawAnim {
        name: a.name.clone()?,
        header: a.header.clone(),
        bone_names: a.names.chunks_exact(2).map(|c| script(u16::from_le_bytes([c[0], c[1]]))).collect(),
        notifies: a.notify.chunks_exact(8).map(|c| (script(u16::from_le_bytes([c[0], c[1]])), f32::from_le_bytes([c[4], c[5], c[6], c[7]]))).collect(),
        data_byte: a.data_byte.clone(),
        data_short: le16(&a.data_short),
        data_int: a.data_int.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        random_short: le16(&a.random_short),
        random_byte: a.random_byte.clone(),
        indices: a.indices.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
        delta: [0usize, 1, 2].map(|i| a.delta[i].as_ref().map(|d| crate::anim::RawDelta { header: d.header.clone(), constant: d.constant.clone(), frames: d.frames.clone(), indices: d.indices.clone(), data: d.data.clone() })),
    })
}

/// Replays a zone and returns its animations (raw, not yet decoded).
pub fn zone_anims(zone: &Zone) -> Vec<crate::anim::RawAnim> {
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    let strings = zone.script_strings();
    replay.rec.anims.iter().filter_map(|a| raw_anim(a, &strings)).collect()
}

/// Replays a zone and returns its resolved weapon bundles (CoDOL QA / 3.19).
pub fn zone_weapons(zone: &Zone, zone_name: &str) -> Vec<super::iw_assets::WeaponBundle> {
    use super::iw_assets::{WeaponBundle, WeaponSlotAnim, codol_weap_anim_slot_name};
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    let mut weapons: Vec<WeaponBundle> = replay
        .rec
        .weapons
        .into_iter()
        .map(|w| WeaponBundle {
            name: w.name,
            display_name: w.display_name,
            zone: zone_name.to_string(),
            game: "codol".to_string(),
            base_weapon: None,
            viewmodels: w.viewmodels,
            worldmodels: w.worldmodels,
            hand_model: w.hand_model,
            extra_models: w.extra_models,
            attachments: Vec::new(),
            detail_camos: Vec::new(),
            anims: w
                .anims
                .into_iter()
                .map(|(slot_idx, anim_name)| WeaponSlotAnim {
                    slot: codol_weap_anim_slot_name(slot_idx),
                    anim_name,
                })
                .collect(),
            hide_tags: Vec::new(),
            notetrack_sounds: Vec::new(),
            sound_aliases: w.sound_aliases,
            effects: w.effects,
            materials: w.materials,
            record: w.record,
        })
        .collect();
    resolve_codol_modular_weapons(&mut weapons, &replay.rec.data);
    weapons
}

/// Replays a zone and returns its sound aliases.
pub fn zone_sound_aliases(zone: &Zone, zone_name: &str) -> Vec<super::iw_assets::SoundAliasDef> {
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    replay
        .rec
        .sound_aliases
        .into_iter()
        .map(|a| super::iw_assets::SoundAliasDef {
            alias_name: a.alias_name,
            sound_file: a.sound_file,
            is_streamed: a.is_streamed,
            vol_min: a.vol_min,
            vol_max: a.vol_max,
            pitch_min: a.pitch_min,
            pitch_max: a.pitch_max,
            dist_min: a.dist_min,
            dist_max: a.dist_max,
            looping: a.looping,
            secondary_alias: a.secondary_alias,
            zone: zone_name.to_string(),
        })
        .collect()
}

/// Replays a CoDOL zone once and returns its weapons, sound aliases, and `(key, text)` localised strings.
pub fn zone_weapons_aliases_localize(
    zone: &Zone,
    zone_name: &str,
) -> (Vec<super::iw_assets::WeaponBundle>, Vec<super::iw_assets::SoundAliasDef>, Vec<(String, String)>) {
    let (w, a, l, _) = zone_weapons_aliases_localize_recipes(zone, zone_name);
    (w, a, l)
}

/// Replays a CoDOL zone once and returns its weapons, sound aliases, localised strings, and
/// cross-zone modular weapon recipes (`mp/coweapmodels/*`, `mp/coweapitems/*`, `mp/coweapitemswea.csv`).
pub fn zone_weapons_aliases_localize_recipes(
    zone: &Zone,
    zone_name: &str,
) -> (
    Vec<super::iw_assets::WeaponBundle>,
    Vec<super::iw_assets::SoundAliasDef>,
    Vec<(String, String)>,
    super::iw_assets::CodolWeaponRecipes,
) {
    use super::iw_assets::{CodolWeaponRecipes, SoundAliasDef, WeaponBundle, WeaponSlotAnim, codol_weap_anim_slot_name};
    use super::replay::DataRec;
    let Ok(mut replay) = Replay::new(zone) else {
        return (Vec::new(), Vec::new(), Vec::new(), CodolWeaponRecipes::default());
    };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    let recipes = extract_codol_weapon_recipes(&replay.rec.data);
    let mut weapons: Vec<WeaponBundle> = replay
        .rec
        .weapons
        .into_iter()
        .map(|w| WeaponBundle {
            name: w.name,
            display_name: w.display_name,
            zone: zone_name.to_string(),
            game: "codol".to_string(),
            base_weapon: None,
            viewmodels: w.viewmodels,
            worldmodels: w.worldmodels,
            hand_model: w.hand_model,
            extra_models: w.extra_models,
            attachments: Vec::new(),
            detail_camos: Vec::new(),
            anims: w
                .anims
                .into_iter()
                .map(|(slot_idx, anim_name)| WeaponSlotAnim {
                    slot: codol_weap_anim_slot_name(slot_idx),
                    anim_name,
                })
                .collect(),
            hide_tags: Vec::new(),
            notetrack_sounds: Vec::new(),
            sound_aliases: w.sound_aliases,
            effects: w.effects,
            materials: w.materials,
            record: w.record,
        })
        .collect();
    if !weapons.is_empty() && !recipes.is_empty() {
        apply_codol_weapon_recipes(&mut weapons, &recipes);
    }
    let aliases = replay
        .rec
        .sound_aliases
        .into_iter()
        .map(|a| SoundAliasDef {
            alias_name: a.alias_name,
            sound_file: a.sound_file,
            is_streamed: a.is_streamed,
            vol_min: a.vol_min,
            vol_max: a.vol_max,
            pitch_min: a.pitch_min,
            pitch_max: a.pitch_max,
            dist_min: a.dist_min,
            dist_max: a.dist_max,
            looping: a.looping,
            secondary_alias: a.secondary_alias,
            zone: zone_name.to_string(),
        })
        .collect();
    let localize = replay
        .rec
        .data
        .into_iter()
        .filter_map(|d| match d {
            DataRec::Localize { key: Some(k), text } => Some((k, text.unwrap_or_default())),
            _ => None,
        })
        .collect();
    (weapons, aliases, localize, recipes)
}

fn parse_detail_scale(raw: &str) -> [f32; 2] {
    let mut parts = raw.split_whitespace().filter_map(|p| p.parse::<f32>().ok());
    let u = parts.next().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(1.0);
    let v = parts.next().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(u);
    [u, v]
}

/// Extracts CoDOL 3.19 modular weapon recipe tables from a zone's StringTable assets so they can be
/// cached per-zone and cross-joined across `common_mp.ff` and `common_marketplace_lite*.ff`.
pub fn extract_codol_weapon_recipes(data: &[super::replay::DataRec]) -> super::iw_assets::CodolWeaponRecipes {
    use super::iw_assets::CodolWeaponRecipes;
    use super::replay::DataRec;

    let mut out = CodolWeaponRecipes::default();
    for rec in data {
        let DataRec::StringTable { name: Some(tname), columns, rows, cells } = rec else { continue };
        let norm = tname.replace('\\', "/").to_ascii_lowercase();
        let cell = |r: usize, c: usize| -> &str {
            cells
                .get(r * *columns + c)
                .and_then(|x| x.as_deref())
                .map(str::trim)
                .unwrap_or("")
        };

        if norm == "mp/coweapitemswea.csv" && *columns >= 2 {
            for r in 0..*rows {
                let w = cell(r, 0);
                if w.is_empty() || w.starts_with("//") {
                    continue;
                }
                let mut defs = Vec::new();
                let mut parent = String::new();
                if *columns >= 16 {
                    // Retail 67-column CoDOL 3.19 schema:
                    // cols 10..55 hold triples `(group, default_item, enabled_y_or_n)` and col 58 holds base weapon.
                    let mut c = 10;
                    while c + 2 < (*columns).min(55) {
                        let grp = cell(r, c);
                        let item = cell(r, c + 1);
                        let flag = cell(r, c + 2);
                        if !grp.is_empty()
                            && !item.is_empty()
                            && item != "0"
                            && !item.eq_ignore_ascii_case("none")
                            && flag.eq_ignore_ascii_case("y")
                        {
                            defs.push((grp.to_ascii_lowercase(), item.to_string()));
                        }
                        c += 3;
                    }
                    if *columns > 58 {
                        let p = cell(r, 58);
                        if !p.is_empty() && p.ends_with("_mp") {
                            parent = p.to_string();
                        }
                    }
                } else {
                    // Compact synthetic test layout: col 0 = weapon, cols 1.. = default item names.
                    for c in 1..*columns {
                        let val = cell(r, c);
                        if !val.is_empty() && val != "0" && !val.eq_ignore_ascii_case("none") {
                            defs.push((String::new(), val.to_string()));
                        }
                    }
                }
                out.defaults.push((w.to_string(), parent, defs));
            }
        } else if norm == "mp/coweapitems/cam.csv" && *columns >= 4 {
            for r in 0..*rows {
                let item = cell(r, 1);
                let w = cell(r, 2);
                let cid = cell(r, 3);
                if !item.is_empty() && !w.is_empty() && !cid.is_empty() && cid != "0" {
                    out.camo_items.push((w.to_string(), item.to_string(), cid.to_string()));
                }
            }
        } else if let Some(rest) = norm.strip_prefix("mp/coweapmodels/")
            && let Some(stem) = rest.strip_suffix(".csv")
            && *columns >= 4
        {
            for r in 0..*rows {
                let wcell = cell(r, 0);
                let w = if wcell.is_empty() { stem } else { wcell };
                if w.is_empty() || w.starts_with("//") {
                    continue;
                }
                let camo = cell(r, 1);
                let wm = cell(r, 2).trim_start_matches(',');
                let vm = cell(r, 3).trim_start_matches(',');
                let scale = if *columns >= 7 && cell(r, 5).eq_ignore_ascii_case("detailScale") {
                    parse_detail_scale(cell(r, 6))
                } else {
                    [1.0, 1.0]
                };
                if !wm.is_empty() || !vm.is_empty() {
                    out.models.push((w.to_string(), camo.to_string(), wm.to_string(), vm.to_string(), scale));
                }
            }
        } else if let Some(rest) = norm.strip_prefix("mp/coweapitems/")
            && let Some(group) = rest.strip_suffix(".csv")
            && *columns >= 6
        {
            // Retail CoDOL 3.19 `mp/coweapitems/<group>.csv` has 7..10 columns:
            //   col 0 = row key, col 1 = item, col 2 = weapon, col 3 = camoId, col 4 = world, col 5 = view, col 6 = tag.
            // Compact 6-column tables omit col 0:
            //   col 0 = item, col 1 = weapon, col 2 = camoId, col 3 = world, col 4 = view, col 5 = tag.
            let has_key_col = *columns >= 7;
            let (c_item, c_weap, c_camo, c_wm, c_vm, c_tag) = if has_key_col {
                (1, 2, 3, 4, 5, 6)
            } else {
                (0, 1, 2, 3, 4, 5)
            };
            for r in 0..*rows {
                let item = cell(r, c_item);
                let w = cell(r, c_weap);
                let camo = cell(r, c_camo);
                let wm = cell(r, c_wm).trim_start_matches(',');
                let vm = cell(r, c_vm).trim_start_matches(',');
                let tag = cell(r, c_tag);
                if item.is_empty() || w.is_empty() || vm.is_empty() || vm.eq_ignore_ascii_case("tag_origin") {
                    continue;
                }
                // Only keep base geometry rows (camoId == 0 / empty / nop); detail-camo rows are not separate XModels.
                if !camo.is_empty() && camo != "0" && !camo.eq_ignore_ascii_case("nop") {
                    continue;
                }
                out.items.push((
                    group.to_string(),
                    item.to_string(),
                    w.to_string(),
                    camo.to_string(),
                    wm.to_string(),
                    vm.to_string(),
                    tag.to_string(),
                ));
            }
        }
    }
    out
}

/// Applies cross-zone CoDOL 3.19 modular weapon recipes (base viewmodels/worldmodels, default
/// attachments, detail-map camos, and parent-weapon fallbacks) onto `weapons`.
pub fn apply_codol_weapon_recipes(
    weapons: &mut [super::iw_assets::WeaponBundle],
    recipes: &super::iw_assets::CodolWeaponRecipes,
) {
    use super::iw_assets::{WeaponDetailCamo, WeaponPartAttachment};
    use std::collections::{HashMap, HashSet};

    if weapons.is_empty() || recipes.is_empty() {
        return;
    }
    let weapon_index: HashMap<String, Vec<usize>> = {
        let mut m: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, w) in weapons.iter().enumerate() {
            m.entry(w.name.to_ascii_lowercase()).or_default().push(i);
        }
        m
    };

    // 1. Default attachment items, default camo items, and parent/base weapon links from `mp/coweapitemswea.csv`.
    let mut default_items: HashMap<String, HashSet<(String, String)>> = HashMap::new();
    let mut default_items_any_group: HashMap<String, HashSet<String>> = HashMap::new();
    let mut default_camo_item: HashMap<String, String> = HashMap::new();
    for (wname, parent, defs) in &recipes.defaults {
        let wkey = wname.to_ascii_lowercase();
        if let Some(indices) = weapon_index.get(&wkey)
            && !parent.is_empty()
        {
            for &wi in indices {
                if weapons[wi].base_weapon.is_none() {
                    weapons[wi].base_weapon = Some(parent.clone());
                }
            }
        }
        let gset = default_items.entry(wkey.clone()).or_default();
        let aset = default_items_any_group.entry(wkey.clone()).or_default();
        for (grp, item) in defs {
            let gl = grp.to_ascii_lowercase();
            let il = item.to_ascii_lowercase();
            if gl == "cam" {
                default_camo_item.entry(wkey.clone()).or_insert_with(|| il.clone());
            } else {
                gset.insert((gl, il.clone()));
                aset.insert(il);
            }
        }
    }

    // 2. Resolve `(weapon, default_camo_item) -> default camoId` via `mp/coweapitems/cam.csv`.
    let mut default_camo_id: HashMap<String, String> = HashMap::new();
    for (wname, item, cid) in &recipes.camo_items {
        let wkey = wname.to_ascii_lowercase();
        if default_camo_item
            .get(&wkey)
            .is_some_and(|wanted| wanted.eq_ignore_ascii_case(item))
        {
            default_camo_id.insert(wkey, cid.clone());
        }
    }

    // 3. Apply base models, variant models, and `weapon_detail_*` camo rows from `mp/coweapmodels/*.csv`.
    for (wname, camo, wm, vm, scale) in &recipes.models {
        let wkey = wname.to_ascii_lowercase();
        let Some(indices) = weapon_index.get(&wkey) else { continue };
        let is_base = camo == "0" || camo.is_empty();
        let vm_lc = vm.to_ascii_lowercase();
        let is_detail_img = !is_base && (vm_lc.starts_with("weapon_detail_") || vm_lc.contains("_detail_"));
        for &wi in indices {
            let w = &mut weapons[wi];
            if is_detail_img {
                let is_def = default_camo_id
                    .get(&wkey)
                    .is_some_and(|cid| cid.eq_ignore_ascii_case(camo));
                if !w.detail_camos.iter().any(|c| c.camo_id.eq_ignore_ascii_case(camo) && c.detail_image.eq_ignore_ascii_case(vm)) {
                    w.detail_camos.push(WeaponDetailCamo {
                        camo_id: camo.clone(),
                        label: if is_def {
                            format!("Variant Skin #{camo} ({vm})")
                        } else {
                            format!("Camo #{camo} ({vm})")
                        },
                        detail_image: vm.clone(),
                        detail_scale: *scale,
                        is_default: is_def,
                    });
                }
            } else if !vm.is_empty() && !vm.eq_ignore_ascii_case("tag_origin") {
                if is_base {
                    if let Some(pos) = w.viewmodels.iter().position(|m| m.eq_ignore_ascii_case(vm)) {
                        if pos != 0 {
                            let existing = w.viewmodels.remove(pos);
                            w.viewmodels.insert(0, existing);
                        }
                    } else {
                        w.viewmodels.insert(0, vm.clone());
                    }
                } else if !w.viewmodels.iter().any(|m| m.eq_ignore_ascii_case(vm)) {
                    w.viewmodels.push(vm.clone());
                }
            }
            if is_base
                && !wm.is_empty()
                && !wm.eq_ignore_ascii_case("tag_origin")
                && !w.worldmodels.iter().any(|m| m.eq_ignore_ascii_case(wm))
            {
                w.worldmodels.insert(0, wm.clone());
            }
        }
    }

    // 4. Apply modular attachment sub-models from `mp/coweapitems/<group>.csv`.
    for (group, item, wname, _camo, wm, vm, tag) in &recipes.items {
        let wkey = wname.to_ascii_lowercase();
        let Some(indices) = weapon_index.get(&wkey) else { continue };
        let gl = group.to_ascii_lowercase();
        let il = item.to_ascii_lowercase();
        let is_default = default_items
            .get(&wkey)
            .is_some_and(|set| set.contains(&(gl.clone(), il.clone())))
            || default_items_any_group
                .get(&wkey)
                .is_some_and(|set| set.contains(&il));
        let eff_tag = if tag.is_empty() { "j_gun".to_string() } else { tag.clone() };
        for &wi in indices {
            let w = &mut weapons[wi];
            if !w.attachments.iter().any(|a| {
                a.item.eq_ignore_ascii_case(item)
                    && a.viewmodel.eq_ignore_ascii_case(vm)
                    && a.tag.eq_ignore_ascii_case(&eff_tag)
            }) {
                w.attachments.push(WeaponPartAttachment {
                    item: item.clone(),
                    group: group.clone(),
                    viewmodel: vm.clone(),
                    worldmodel: wm.clone(),
                    tag: eff_tag.clone(),
                    is_default,
                });
            }
        }
    }

    // 5. Parent-weapon fallback: if a variant declares a `base_weapon` in `mp/coweapitemswea.csv`
    //    (e.g. an AA-12 variant without its own `coweapmodels` CSV) and still has no viewmodel or
    //    no default attachments, inherit them from the base weapon so every variant renders cleanly.
    let snapshots: HashMap<String, (Vec<String>, Vec<String>, Vec<WeaponPartAttachment>)> = weapons
        .iter()
        .map(|w| (w.name.to_ascii_lowercase(), (w.viewmodels.clone(), w.worldmodels.clone(), w.attachments.clone())))
        .collect();
    for w in weapons.iter_mut() {
        let Some(parent) = w.base_weapon.as_deref() else { continue };
        let Some((p_vms, p_wms, p_atts)) = snapshots.get(&parent.to_ascii_lowercase()) else { continue };
        if w.viewmodels.is_empty() && !p_vms.is_empty() {
            w.viewmodels.clone_from(p_vms);
        }
        if w.worldmodels.is_empty() && !p_wms.is_empty() {
            w.worldmodels.clone_from(p_wms);
        }
        if !w.attachments.iter().any(|a| a.is_default) && p_atts.iter().any(|a| a.is_default) {
            for att in p_atts.iter().filter(|a| a.is_default) {
                if !w.attachments.iter().any(|a| a.group.eq_ignore_ascii_case(&att.group) && a.is_default) {
                    w.attachments.push(att.clone());
                }
            }
        }
    }
}

/// Resolves CoDOL 3.19 modular weapon base models and attachment sub-models from a single zone's
/// `StringTable` recipe CSVs (`mp/coweapmodels/<weapon>.csv`, `mp/coweapitems/<group>.csv`, and
/// `mp/coweapitemswea.csv`), matching the retail client's `BG_CustomWeapon_LoadModelsAndTags`.
fn resolve_codol_modular_weapons(
    weapons: &mut [super::iw_assets::WeaponBundle],
    data: &[super::replay::DataRec],
) {
    let recipes = extract_codol_weapon_recipes(data);
    apply_codol_weapon_recipes(weapons, &recipes);
}

/// Replays a CoDOL zone and returns its embedded `LoadedSound` assets.
pub fn zone_loaded_sounds(zone: &Zone, zone_name: &str) -> Vec<crate::sound::Sound> {
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    replay
        .rec
        .loaded_sounds
        .into_iter()
        .map(|s| crate::sound::Sound {
            name: s.name,
            zone: zone_name.to_string(),
            format: s.format,
            channels: s.channels,
            rate: s.rate,
            bits: s.bits,
            block_align: s.block_align,
            data: s.data,
        })
        .collect()
}

/// The assets a zone defines, by name, as (zone builder type, name): models, materials, images, technique sets, model surfaces and
/// animations (the types whose names the replay records), in the order the zone stores them, each once.
pub fn zone_asset_list(zone: &Zone) -> Vec<(&'static str, String)> {
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    let rec = &replay.rec;
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut seen: HashSet<(&'static str, String)> = HashSet::new();
    let mut add = |ty: &'static str, name: &str| {
        let name = name.trim_start_matches(',');
        if !name.is_empty() && seen.insert((ty, name.to_string())) {
            out.push((ty, name.to_string()));
        }
    };
    let sorted = |m: &HashMap<usize, Option<String>>| -> Vec<String> {
        let mut v: Vec<(&usize, &Option<String>)> = m.iter().collect();
        v.sort_by_key(|(k, _)| **k);
        v.into_iter().filter_map(|(_, n)| n.clone()).collect()
    };
    for m in &rec.models {
        if let Some(n) = &m.name {
            add("xmodel", n);
        }
    }
    for n in sorted(&rec.surfs) {
        add("xmodelsurfs", &n);
    }
    for m in &rec.materials {
        if let Some(n) = &m.name {
            add("material", n);
        }
    }
    for n in sorted(&rec.techsets) {
        add("techset", &n);
    }
    for n in sorted(&rec.images) {
        add("image", &n);
    }
    for a in &rec.anims {
        if let Some(n) = &a.name {
            add("xanim", n);
        }
    }
    out
}

/// Replays one zone and appends its animations to `out`.
pub fn export_zone_anims(zone: &Zone, out: &mut String, filter: Option<&str>) -> usize {
    let Ok(mut replay) = Replay::new(zone) else { return 0 };
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
    }
    write_anims(out, &replay.rec, &zone.script_strings(), filter);
    replay.rec.anims.len()
}

/// Replays every zone of a game folder and returns the animation index text (`anim` lines).
pub fn build_anim_index(root: &Path, progress: &(AtomicUsize, AtomicUsize), filter: Option<&str>) -> Result<String> {
    let key = find_key(root)?;
    let zones = zone_files(root);
    if zones.is_empty() {
        bail!("no fastfiles found under {}", root.display());
    }
    progress.1.store(zones.len(), Ordering::Relaxed);
    let mut out = String::from("#codol-anim-export 1
");
    for path in &zones {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Ok(zone) = Zone::open_shared(path, &key) {
            let _ = writeln!(out, "zone	{name}	{}", zone.version);
            export_zone_anims(&zone, &mut out, filter);
        }
        progress.0.fetch_add(1, Ordering::Relaxed);
    }
    Ok(out)
}

use super::fastfile::ArchiveKey;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Finds the archive key in the game folder: a `c1_keys.bin`, or any executable that contains it.
pub fn find_key(root: &Path) -> Result<ArchiveKey> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for dir in [root.to_path_buf(), root.join("..")] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if name == "c1_keys.bin" || name.ends_with(".exe") {
                candidates.push(p);
            }
        }
    }
    // Smaller executables first: the key sits in the game's own client, not in the bundled helpers.
    candidates.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX));
    for c in &candidates {
        if let Ok(k) = ArchiveKey::load(c) {
            return Ok(k);
        }
    }
    bail!("no executable or c1_keys.bin with the archive key was found in {} (looked at {} files)", root.display(), candidates.len())
}

/// Loose `.ff` files under `client_shipRetail/<language>/` and directly in `root`, without
/// extracting members from `IIPS/*.ifs` archives.
pub fn zone_files_loose(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut scan = |dir: &Path| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                    out.push(p);
                }
            }
        }
    };
    scan(root);
    let ship = root.join("client_shipRetail");
    if let Ok(rd) = std::fs::read_dir(&ship) {
        let mut langs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        langs.sort();
        for l in langs {
            scan(&l);
        }
    }
    out.sort();
    out
}

/// Every `.ff` under `client_shipRetail/<language>/`, plus any directly in the folder.
pub fn zone_files(root: &Path) -> Vec<PathBuf> {
    let mut out = zone_files_loose(root);
    // Zones that exist only in the installation's IIPS archives: extract each once into the cache and list that local
    // file, so every reader keeps working with paths. Loose files win over archive members with the same name.
    if let Some(store) = crate::ifs::IfsStore::shared(root) {
        let mut names: Vec<String> = store.zone_entries().into_iter().map(|(_, _, zone)| zone).collect();
        names.sort();
        names.dedup();
        let from_ifs = store.ensure_zone_files(&names);
        out = crate::ifs::merge_loose_and_ifs(out, from_ifs);
    }
    out.sort();
    out
}

/// Fastfile versions found in a game folder's zones (headers only, so no key is needed).
#[derive(Clone, Debug, Default)]
pub struct ZoneSurvey {
    pub total: usize,
    /// ((family, version), zones), most common first.
    pub by_version: Vec<((Family, u32), usize)>,
    /// Files that are not fastfiles of a known family.
    pub unreadable: usize,
}

fn collect_survey_files(root: &Path, mut out: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = out.iter().cloned().collect();
    let zone = root.join("zone");
    let mut dirs = vec![zone.clone()];
    if let Ok(rd) = std::fs::read_dir(&zone) {
        let mut subs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subs.sort();
        dirs.extend(subs);
    }
    for d in dirs {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) && seen.insert(p.clone()) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

/// Every loose `.ff` a survey looks at without extracting members from `IIPS/*.ifs`.
pub fn survey_files_loose(root: &Path) -> Vec<PathBuf> {
    collect_survey_files(root, zone_files_loose(root))
}

/// Every `.ff` a survey looks at: the CoDOL layout (`zone_files`) plus Treyarch's `zone/<language>/` folders.
pub fn survey_files(root: &Path) -> Vec<PathBuf> {
    collect_survey_files(root, zone_files(root))
}

pub fn survey(root: &Path) -> ZoneSurvey {
    let files = survey_files_loose(root);
    let mut counts: BTreeMap<(Family, u32), usize> = BTreeMap::new();
    let mut unreadable = 0;
    let mut seen_stems: HashSet<String> = HashSet::new();
    for f in &files {
        if let Some(stem) = f.file_stem().and_then(|s| s.to_str()) {
            seen_stems.insert(stem.to_ascii_lowercase());
        }
        match super::fastfile::peek(f) {
            Ok(p) => *counts.entry((p.family, p.version)).or_default() += 1,
            Err(_) => unreadable += 1,
        }
    }
    let mut total = files.len();
    if let Some(store) = crate::ifs::IfsStore::shared(root) {
        for (_, _, zone) in store.zone_entries() {
            if seen_stems.insert(zone.to_ascii_lowercase()) {
                *counts
                    .entry((Family::Iw, super::fastfile::VERSION_319))
                    .or_default() += 1;
                total += 1;
            }
        }
    }
    let mut by_version: Vec<_> = counts.into_iter().collect();
    by_version.sort_by(|a, b| b.1.cmp(&a.1));
    ZoneSurvey { total, by_version, unreadable }
}

fn is_priority_common_zone(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name == "common_mp.ff"
        || name == "common.ff"
        || name.starts_with("common_marketplace")
        || name == "common_gametype_mp.ff"
        || name.starts_with("patch")
}

/// Replays every zone of a game folder in parallel and returns the model index text.
/// `progress` is (zones done, zones total). Per-zone exported chunks are cached on disk
/// (`zone-models-<hash>.bin`), so unchanged `.ff` files are not decrypted or inflated again.
pub fn build_index(root: &Path, progress: &(AtomicUsize, AtomicUsize)) -> Result<String> {
    build_index_with(root, progress, &|_| {})
}

/// Streaming variant of [`build_index`] that preloads common/marketplace weapon zones first and
/// invokes `on_partial` with a usable partial index as soon as those priority zones finish, before
/// indexing the remaining map zones.
pub fn build_index_with(
    root: &Path,
    progress: &(AtomicUsize, AtomicUsize),
    on_partial: &(dyn Fn(String) + Sync),
) -> Result<String> {
    use crate::ifs_cache::{Fingerprint, fingerprint};
    use crate::zone_cache::{ModelExportCache, cache_file, zone_key};
    use std::sync::Mutex;

    let mut zones = zone_files(root);
    if zones.is_empty() {
        bail!("no fastfiles found under {}", root.display());
    }
    // Preload common/marketplace/patch zones first so all CoDOL weapon models, modular parts,
    // and viewhands are indexed immediately instead of waiting behind hundreds of map zones.
    zones.sort_by_key(|p| (!is_priority_common_zone(p), p.clone()));
    let priority_count = zones.iter().take_while(|p| is_priority_common_zone(p)).count();

    progress.0.store(0, Ordering::Relaxed);
    progress.1.store(zones.len(), Ordering::Relaxed);

    let cpath = cache_file("zone-models", root);
    let mut cache = cpath.as_deref().map(ModelExportCache::load).unwrap_or_default();
    let mut live_keys = HashSet::with_capacity(zones.len());

    // Split into cache hits (served immediately) and misses (processed in parallel).
    let mut results: Vec<Option<String>> = vec![None; zones.len()];
    let mut prio_misses: Vec<(usize, PathBuf, String, Option<Fingerprint>)> = Vec::new();
    let mut rest_misses: Vec<(usize, PathBuf, String, Option<Fingerprint>)> = Vec::new();
    for (idx, path) in zones.iter().enumerate() {
        let zkey = zone_key(root, path);
        live_keys.insert(zkey.clone());
        let fp = fingerprint(path);
        if let Some(fp) = fp
            && let Some((cached_fp, chunk)) = cache.zones.get(&zkey)
            && *cached_fp == fp
        {
            results[idx] = Some(chunk.clone());
            progress.0.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if idx < priority_count {
            prio_misses.push((idx, path.clone(), zkey, fp));
        } else {
            rest_misses.push((idx, path.clone(), zkey, fp));
        }
    }

    let mut dirty = false;
    let archive_key = if !prio_misses.is_empty() || !rest_misses.is_empty() {
        Some(find_key(root)?)
    } else {
        None
    };

    let run_batch = |batch: &[(usize, PathBuf, String, Option<Fingerprint>)],
                     results: &mut [Option<String>],
                     cache: &mut ModelExportCache,
                     dirty: &mut bool| {
        if batch.is_empty() {
            return;
        }
        let archive_key = archive_key.as_ref().unwrap();
        let next_idx = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 8))
            .unwrap_or(4)
            .min(batch.len());
        let computed: Mutex<Vec<(usize, String, Option<Fingerprint>, String)>> = Mutex::new(Vec::new());
        let failed: Mutex<Vec<String>> = Mutex::new(Vec::new());

        std::thread::scope(|s| {
            for _ in 0..workers {
                let next_idx = &next_idx;
                let computed = &computed;
                let failed = &failed;
                s.spawn(move || loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((slot, path, zkey, fp)) = batch.get(i) else { break };
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    match Zone::open_shared(path, archive_key) {
                        Ok(zone) => {
                            let mut chunk = String::new();
                            export_zone(&zone, &name, &mut chunk);
                            computed.lock().unwrap_or_else(|p| p.into_inner()).push((*slot, zkey.clone(), *fp, chunk));
                        }
                        Err(e) => {
                            let mut f = failed.lock().unwrap_or_else(|p| p.into_inner());
                            if f.len() < 5 {
                                f.push(format!("{name}: {e:#}"));
                            } else {
                                f.push(String::new());
                            }
                        }
                    }
                    progress.0.fetch_add(1, Ordering::Relaxed);
                });
            }
        });

        let fails = failed.into_inner().unwrap_or_else(|p| p.into_inner());
        if !fails.is_empty() {
            let samples: Vec<&str> = fails.iter().filter(|s| !s.is_empty()).map(String::as_str).collect();
            crate::log::log(&format!(
                "build_index: skipped {} unreadable zone(s) (sample: {})",
                fails.len(),
                samples.join("; ")
            ));
        }

        for (slot, zkey, fp, chunk) in computed.into_inner().unwrap_or_else(|p| p.into_inner()) {
            results[slot] = Some(chunk.clone());
            if let Some(fp) = fp {
                cache.zones.insert(zkey, (fp, chunk));
                *dirty = true;
            }
        }
    };

    // Phase 1: Preload priority common/marketplace zones and emit a usable partial index immediately.
    run_batch(&prio_misses, &mut results, &mut cache, &mut dirty);
    if priority_count > 0 && !rest_misses.is_empty() {
        let mut partial = String::from("#codol-zone-export 1\n");
        for chunk in results.iter().take(priority_count).flatten() {
            partial.push_str(chunk);
        }
        if partial.contains("\nmodel\t") {
            on_partial(partial);
        }
    }

    // Phase 2: Index remaining map/DLC zones.
    run_batch(&rest_misses, &mut results, &mut cache, &mut dirty);

    let before = cache.zones.len();
    cache.zones.retain(|k, _| live_keys.contains(k));
    if cache.zones.len() != before {
        dirty = true;
    }
    if dirty && let Some(cp) = cpath.as_deref() {
        let _ = cache.save(cp);
    }

    let mut out = String::from("#codol-zone-export 1\n");
    for chunk in results.into_iter().flatten() {
        out.push_str(&chunk);
    }

    if !out.contains("\nmodel\t") {
        bail!("no models were found in {} zones", zones.len());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::iw_assets::WeaponBundle;
    use crate::zone::replay::DataRec;

    #[test]
    fn resolve_codol_modular_weapons_populates_base_viewmodel_camos_and_default_attachments() {
        let mut weapons = vec![WeaponBundle {
            name: "ak104_mp".into(),
            ..Default::default()
        }];
        let s = |v: &str| Some(v.to_string());
        let data = vec![
            DataRec::StringTable {
                name: Some("mp/coweapmodels/ak104_mp.csv".into()),
                columns: 4,
                rows: 2,
                cells: vec![
                    s("ak104_mp"), s("0"), s("weapon_ak104_base"), s("viewmodel_ak104_base"),
                    s("ak104_mp"), s("3"), s("weapon_ak104_gold"), s("viewmodel_ak104_gold"),
                ],
            },
            DataRec::StringTable {
                name: Some("mp/coweapitemswea.csv".into()),
                columns: 3,
                rows: 1,
                cells: vec![s("ak104_mp"), s("barrel_ak104_std"), s("stock_ak104_std")],
            },
            DataRec::StringTable {
                name: Some("mp/coweapitems/bar.csv".into()),
                columns: 6,
                rows: 2,
                cells: vec![
                    s("barrel_ak104_std"), s("ak104_mp"), s("0"), s("weapon_ak104_bar"), s("viewmodel_ak104_bar"), s("tag_barrel"),
                    s("barrel_ak104_sil"), s("ak104_mp"), s("0"), s("weapon_ak104_sil"), s("viewmodel_ak104_sil"), s("tag_barrel"),
                ],
            },
        ];
        resolve_codol_modular_weapons(&mut weapons, &data);
        let w = &weapons[0];
        assert_eq!(w.viewmodels, vec!["viewmodel_ak104_base", "viewmodel_ak104_gold"]);
        assert_eq!(w.worldmodels, vec!["weapon_ak104_base"]);
        assert_eq!(w.attachments.len(), 2);
        assert!(w.attachments[0].is_default);
        assert_eq!(w.attachments[0].viewmodel, "viewmodel_ak104_bar");
        assert_eq!(w.attachments[0].tag, "tag_barrel");
        assert!(!w.attachments[1].is_default);
    }

    #[test]
    fn cross_zone_retail_7col_recipes_resolve_models_attachments_detail_camo_and_parent_fallback() {
        let mut weapons = vec![
            WeaponBundle { name: "ak47_mp".into(), ..Default::default() },
            WeaponBundle { name: "ak47rainbow_mp".into(), ..Default::default() },
            WeaponBundle { name: "ak47fallback_mp".into(), ..Default::default() },
        ];
        let s = |v: &str| Some(v.to_string());
        // Simulate 67-column `mp/coweapitemswea.csv` from `common_marketplace_lite.ff`.
        let mut row_rainbow = vec![None; 67];
        row_rainbow[0] = s("ak47rainbow_mp");
        row_rainbow[13] = s("mag");
        row_rainbow[14] = s("mag_default");
        row_rainbow[15] = s("y");
        row_rainbow[37] = s("cam");
        row_rainbow[38] = s("cam_rainbow03ak47rainbow");
        row_rainbow[39] = s("y");
        row_rainbow[58] = s("ak47_mp");

        let mut row_fallback = vec![None; 67];
        row_fallback[0] = s("ak47fallback_mp");
        row_fallback[58] = s("ak47_mp");

        let mut row_base = vec![None; 67];
        row_base[0] = s("ak47_mp");
        row_base[13] = s("mag");
        row_base[14] = s("mag_default");
        row_base[15] = s("y");

        let mut wea_cells = Vec::new();
        wea_cells.extend(row_base);
        wea_cells.extend(row_rainbow);
        wea_cells.extend(row_fallback);

        let marketplace_data = vec![
            DataRec::StringTable { name: Some("mp/coweapitemswea.csv".into()), columns: 67, rows: 3, cells: wea_cells },
            DataRec::StringTable {
                name: Some("mp/coweapitems/cam.csv".into()),
                columns: 4,
                rows: 1,
                cells: vec![s("cam_rainbow03ak47rainbow_mp"), s("cam_rainbow03ak47rainbow"), s("ak47rainbow_mp"), s("170")],
            },
            DataRec::StringTable {
                name: Some("mp/coweapmodels/ak47_mp.csv".into()),
                columns: 4,
                rows: 1,
                cells: vec![s("ak47_mp"), s("0"), s("wea_ak47_ak47_blk"), s("wea_ak47_ak47_blk_vmgun")],
            },
            DataRec::StringTable {
                name: Some("mp/coweapmodels/ak47rainbow_mp.csv".into()),
                columns: 7,
                rows: 2,
                cells: vec![
                    s("ak47rainbow_mp"), s("0"), s("wea_ak47_ak47_blk"), s("wea_ak47_ak47_blk_vmgun"), None, None, None,
                    s("ak47rainbow_mp"), s("170"), None, s("weapon_detail_170"), s("3948059469"), s("detailScale"), s("2.00 1.00 0.00 0.00"),
                ],
            },
            DataRec::StringTable {
                name: Some("mp/coweapitems/mag.csv".into()),
                columns: 7,
                rows: 2,
                cells: vec![
                    s("mag_defaultak47_mp"), s("mag_default"), s("ak47_mp"), s("0"), s("mag_default_ak47_blk"), s("mag_default_ak47_blk_vmgun"), s("tag_clip"),
                    s("mag_defaultak47rainbow_mp"), s("mag_default"), s("ak47rainbow_mp"), s("0"), s("mag_default_ak47_blk"), s("mag_default_ak47_blk_vmgun"), s("tag_clip"),
                ],
            },
        ];

        let recipes = extract_codol_weapon_recipes(&marketplace_data);
        apply_codol_weapon_recipes(&mut weapons, &recipes);

        // Rainbow variant gets base model + default mag + default detail camo (weapon_detail_170 @ 2x1).
        let rb = &weapons[1];
        assert_eq!(rb.viewmodels, vec!["wea_ak47_ak47_blk_vmgun"]);
        assert_eq!(rb.attachments.len(), 1);
        assert!(rb.attachments[0].is_default);
        assert_eq!(rb.attachments[0].tag, "tag_clip");
        assert_eq!(rb.detail_camos.len(), 1);
        assert!(rb.detail_camos[0].is_default);
        assert_eq!(rb.detail_camos[0].detail_image, "weapon_detail_170");
        assert_eq!(rb.detail_camos[0].detail_scale, [2.0, 1.0]);

        // Variant without its own CSV inherits base weapon's viewmodel and default attachment.
        let fb = &weapons[2];
        assert_eq!(fb.viewmodels, vec!["wea_ak47_ak47_blk_vmgun"]);
        assert_eq!(fb.attachments.len(), 1);
        assert!(fb.attachments[0].is_default);
    }
}
