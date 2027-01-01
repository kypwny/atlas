//! Game data as tables. The zones carry more than geometry: string tables (weapon stats, perks, class setups ...),
//! localised strings (display names), raw files (scripts, configs, menus). This module collects them from every zone of a
//! game folder (CoDOL, CoD4, MW2, MW3, Black Ops II, and NX1) and writes them as CSV / JSON / files, the way a data
//! compiler for a game database would need them (the job EthanC's Hyde does for modern Call of Duty from Jekyll dumps).

use crate::zone::export::{find_key, survey_files};
use crate::zone::replay::{DataRec, Replay};
use crate::zone::schema_walk::{self, Game as SchemaGame};
use crate::zone::{Zone, fastfile, stock};
use anyhow::{Context, Result, bail};
use flate2::read::ZlibDecoder;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// One string table, as it is in the game: a grid of text cells.
#[derive(Debug, Clone)]
pub struct Table {
    pub name: String,
    pub zone: String,
    pub columns: usize,
    pub rows: usize,
    pub cells: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RawFile {
    pub name: String,
    pub zone: String,
    pub bytes: Vec<u8>,
}

/// The weapon fields the tables know: IW4 name, type and offsets in each game's record (from `tools/data/weapon_fields.tsv`, made by
/// aligning IW4, QA and 3.19 records weapon by weapon: see docs).
const WEAPON_FIELDS: &str = include_str!("../tools/data/weapon_fields.tsv");

struct FieldDef {
    name: String,
    ty: String,
    /// Offset in the record of each layout: IW4 (1,784 bytes), QA (3,624), 3.19 (4,124).
    offsets: [Option<usize>; 3],
}

fn field_defs() -> Vec<FieldDef> {
    WEAPON_FIELDS
        .lines()
        .skip(1)
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() < 7 {
                return None;
            }
            let o = |s: &str| s.parse::<usize>().ok();
            Some(FieldDef { name: c[1].to_string(), ty: c[2].to_string(), offsets: [o(c[0]), o(c[3]), o(c[5])] })
        })
        .collect()
}

/// A scalar read out of a record as text: `None` for pointers, arrays and offsets outside the record.
fn field_value(record: &[u8], offset: usize, ty: &str) -> Option<String> {
    if ty.ends_with('*') || ty.contains('[') {
        return None;
    }
    let at = |n: usize| record.get(offset..offset + n);
    let ty = ty.trim();
    if ty == "float" {
        let v = f32::from_le_bytes(at(4)?.try_into().ok()?);
        return Some(if v.is_finite() { format!("{v}") } else { String::new() });
    }
    if ty == "bool" || ty == "char" || ty == "unsigned char" {
        return Some(at(1)?[0].to_string());
    }
    if ty.contains("__int16") || ty == "short" || ty == "unsigned short" || ty == "uint16_t" {
        return Some(u16::from_le_bytes(at(2)?.try_into().ok()?).to_string());
    }
    // int, unsigned int, enums, bit fields' storage words
    Some(i32::from_le_bytes(at(4)?.try_into().ok()?).to_string())
}

/// The weapons of a game as two CSV tables: every field with a known place in the record, and a short summary of the stats that
/// matter. Which column a record layout uses is told by its size.
/// The weapons of a game as tables, one pair per record layout present (IW4, QA, 3.19; which one a record is told by its size):
/// every field with a known place in the record, and a short summary of the stats that matter. The first row is the header.
fn weapon_grids(weapons: &BTreeMap<String, Weapon>, localize: &BTreeMap<String, (String, String)>) -> Vec<(&'static str, Table, Table)> {
    const SUMMARY: [&str; 17] = [
        "weaponClass", "weapType", "inventoryType", "fireType", "iClipSize", "iFireTime", "iReloadTime", "iReloadEmptyTime", "iAdsTransInTime", "fAdsZoomFov", "playerDamage", "damage", "minDamage", "iStartAmmo", "iMaxAmmo", "moveSpeedScale", "iRaiseTime",
    ];
    const TAGS: [&str; 3] = ["iw4", "qa", "3.19"];
    let defs = field_defs();
    let mut out = Vec::new();
    for (kind, tag) in TAGS.iter().enumerate() {
        let layout = |len: usize| len == [1784usize, 3624, 4124][kind];
        let group: Vec<&Weapon> = weapons.values().filter(|w| layout(w.record.len())).collect();
        let Some(first) = group.first() else { continue };
        let columns: Vec<&FieldDef> = defs.iter().filter(|d| d.offsets[kind].is_some_and(|o| field_value(&first.record, o, &d.ty).is_some())).collect();
        let summary: Vec<&FieldDef> = columns.iter().copied().filter(|d| SUMMARY.contains(&d.name.as_str())).collect();
        let build = |cols: &[&FieldDef], name: &str| {
            let width = 4 + cols.len();
            let mut cells: Vec<String> = ["name", "display_key", "display_text", "zone"].iter().map(|s| s.to_string()).collect();
            cells.extend(cols.iter().map(|d| d.name.clone()));
            for w in &group {
                let text = localize.get(&w.display).map(|(t, _)| t.clone()).unwrap_or_default();
                cells.extend([w.name.clone(), w.display.clone(), text, w.zone.clone()]);
                cells.extend(cols.iter().map(|d| field_value(&w.record, d.offsets[kind].unwrap(), &d.ty).unwrap_or_default()));
            }
            Table { name: name.to_string(), zone: String::new(), columns: width, rows: 1 + group.len(), cells }
        };
        out.push((*tag, build(&columns, &format!("weapons ({tag})")), build(&summary, &format!("weapons summary ({tag})"))));
    }
    out
}

/// A weapon definition as stored in a zone.
#[derive(Debug, Clone)]
pub struct Weapon {
    pub name: String,
    /// The display-name key (looked up in the localised strings).
    pub display: String,
    pub record: Vec<u8>,
    pub zone: String,
}

/// A weapon definition whose scalar stats were read directly through a zone schema (IW3, IW5, T6, NX1).
#[derive(Debug, Clone)]
pub struct SchemaWeapon {
    pub game: &'static str,
    pub name: String,
    pub display: String,
    pub zone: String,
    pub stats: Vec<(&'static str, String)>,
}

/// Scalar weapon stat fields extracted generically through `schema_walk` / `nx1_walk`.
const SCHEMA_WEAPON_FIELDS: &[(&str, &str, bool)] = &[
    // (column_name, field_name_in_struct, is_float)
    ("weaponClass", "weapClass", false),
    ("weapType", "weapType", false),
    ("inventoryType", "inventoryType", false),
    ("fireType", "fireType", false),
    ("iClipSize", "iClipSize", false),
    ("iFireTime", "iFireTime", false),
    ("iReloadTime", "iReloadTime", false),
    ("iReloadEmptyTime", "iReloadEmptyTime", false),
    ("iAdsTransInTime", "iAdsTransInTime", false),
    ("fAdsZoomFov", "fAdsZoomFov", true),
    ("playerDamage", "playerDamage", false),
    ("damage", "damage", false),
    ("minDamage", "minDamage", false),
    ("iStartAmmo", "iStartAmmo", false),
    ("iMaxAmmo", "iMaxAmmo", false),
    ("moveSpeedScale", "moveSpeedScale", true),
    ("iRaiseTime", "iRaiseTime", false),
];

/// Everything found in a game folder, each name kept once (the first zone that has it).
#[derive(Debug, Default)]
pub struct GameData {
    pub tables: BTreeMap<String, Table>,
    /// key -> (text, zone)
    pub localize: BTreeMap<String, (String, String)>,
    pub rawfiles: BTreeMap<String, RawFile>,
    /// (kind, name) -> header bytes of models, materials, technique sets, images and surfaces, for comparing layouts between games.
    pub headers: BTreeMap<(String, String), Vec<u8>>,
    /// internal name -> weapon; see `DataRec::Weapon` for the record layouts.
    pub weapons: BTreeMap<String, Weapon>,
    /// internal name -> weapon stats read via zone schema (IW3, IW5, T6, NX1).
    pub schema_weapons: BTreeMap<String, SchemaWeapon>,
    pub zones_read: usize,
    pub zones_failed: usize,
}

impl Table {
    pub fn cell(&self, row: usize, column: usize) -> &str {
        self.cells.get(row * self.columns + column).map(String::as_str).unwrap_or("")
    }

    /// RFC 4180 CSV.
    pub fn to_csv(&self) -> String {
        let mut out = String::new();
        for r in 0..self.rows {
            for c in 0..self.columns {
                if c > 0 {
                    out.push(',');
                }
                let v = self.cell(r, c);
                if v.contains([',', '"', '\n', '\r']) {
                    out.push('"');
                    out.push_str(&v.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(v);
                }
            }
            out.push('\n');
        }
        out
    }
}

fn add(data: &mut GameData, zone: &str, recs: Vec<DataRec>) {
    for r in recs {
        match r {
            DataRec::StringTable { name, columns, rows, cells } => {
                let Some(name) = name else { continue };
                let cells = cells.into_iter().map(|c| c.unwrap_or_default()).collect();
                data.tables.entry(name.to_ascii_lowercase()).or_insert(Table { name, zone: zone.to_string(), columns, rows, cells });
            }
            DataRec::Localize { key, text } => {
                if let Some(key) = key {
                    data.localize.entry(key).or_insert((text.unwrap_or_default(), zone.to_string()));
                }
            }
            DataRec::Header { kind, name, bytes } => {
                if let Some(name) = name {
                    data.headers.entry((kind.to_string(), name)).or_insert(bytes);
                }
            }
            DataRec::Weapon { name, display, record } => {
                if let Some(name) = name {
                    data.weapons.entry(name.clone()).or_insert(Weapon { name, display: display.unwrap_or_default(), record, zone: zone.to_string() });
                }
            }
            DataRec::RawFile { name, compressed, length, bytes } => {
                let Some(name) = name else { continue };
                let bytes = if compressed {
                    let mut out = Vec::with_capacity(length);
                    if ZlibDecoder::new(&bytes[..]).read_to_end(&mut out).is_err() {
                        continue;
                    }
                    out
                } else {
                    // stored with a trailing NUL
                    bytes[..length.min(bytes.len())].to_vec()
                };
                data.rawfiles.entry(name.to_ascii_lowercase()).or_insert(RawFile { name, zone: zone.to_string(), bytes });
            }
        }
    }
}

/// The data records of one CoDOL zone.
pub fn zone_data(zone: &Zone) -> Vec<DataRec> {
    zone_data_named(zone, "")
}

/// The data records of one CoDOL zone, using `zone_name` to name extracted mapents and NetConstStrings tables.
pub fn zone_data_named(zone: &Zone, zone_name: &str) -> Vec<DataRec> {
    let Ok(mut replay) = Replay::new(zone) else { return Vec::new() };
    let stem = zone_name.strip_suffix(".ff").unwrap_or(zone_name);
    for i in 0..zone.assets.len() {
        let _ = replay.replay_asset(zone, i);
        let e = zone.assets[i];
        // Fallback: if Replay::weapon_461 did not emit a record for a 3.19 weapon asset, extract by directory extent.
        if zone.version == fastfile::VERSION_319 && e.asset_type == 28 && e.reference >= 0xffff_fffe && e.extent >= WEAPON_319 {
            let blob = &zone.data[e.start..e.start + e.extent];
            let first = crate::zone::u32_at(blob, 0);
            // the inline strings follow the record in field order: internal name, then display name
            let mut at = WEAPON_319;
            let mut read = |word: u32| -> Option<String> {
                if word == u32::MAX {
                    let n = blob[at..].iter().position(|&c| c == 0)?;
                    let s = String::from_utf8_lossy(&blob[at..at + n]).into_owned();
                    at += n + 1;
                    Some(s)
                } else {
                    replay.pool_string(word)
                }
            };
            let name = read(first);
            let display = read(crate::zone::u32_at(blob, 4));
            replay.rec.data.push(DataRec::Weapon { name, display, record: blob[..WEAPON_319].to_vec() });
        }
    }
    let mut emitted_mapents = false;
    for &(hdr, at, n) in &replay.rec.map_ents {
        if n <= 1 || at + n > zone.data.len() {
            continue;
        }
        let slice = &zone.data[at..at + n];
        let trimmed = slice.strip_suffix(&[0]).unwrap_or(slice);
        if trimmed.is_empty() {
            continue;
        }
        let name_ref = crate::zone::u32_at(&zone.data[hdr..], 0);
        let resolved = if name_ref == u32::MAX {
            // Inline name sits immediately before the entity text (between header and `at`).
            let raw_name = (hdr + 36..at)
                .rev()
                .find(|&p| zone.data[p] == 0 && p > hdr + 36)
                .and_then(|end| {
                    let start = (hdr + 36..end).rev().find(|&p| zone.data[p] == 0).map_or(hdr + 36, |p| p + 1);
                    let s = String::from_utf8_lossy(&zone.data[start..end]).into_owned();
                    (!s.is_empty() && s.is_ascii()).then_some(s)
                });
            raw_name
        } else {
            replay.pool_string(name_ref)
        };
        let label = if stem.is_empty() { "unnamed" } else { stem };
        let file_name = match resolved.filter(|s| !s.is_empty() && !s.contains('\0')) {
            Some(raw) => {
                let base = raw.strip_suffix(".d3dbsp").unwrap_or(&raw);
                if base.ends_with(".mapents") {
                    base.to_string()
                } else {
                    format!("{base}.mapents")
                }
            }
            None => format!("mapents/{label}.mapents"),
        };
        let bytes = trimmed.to_vec();
        let length = bytes.len();
        replay.rec.data.push(DataRec::RawFile { name: Some(file_name), compressed: false, length, bytes });
        emitted_mapents = true;
    }
    if !emitted_mapents {
        for e in &zone.assets {
            if matches!(e.asset_type, 19 | 42) && e.extent >= 36 && e.start + e.extent <= zone.data.len() {
                if let Ok(parsed) = crate::zone::addon::read(&zone.data[e.start..e.start + e.extent]) {
                    if !parsed.text.is_empty() {
                        let label = if stem.is_empty() { "unnamed" } else { stem };
                        let file_name = match parsed.name.filter(|s| !s.is_empty()) {
                            Some(raw) => {
                                let base = raw.strip_suffix(".d3dbsp").unwrap_or(&raw);
                                if base.ends_with(".mapents") { base.to_string() } else { format!("{base}.mapents") }
                            }
                            None => format!("addon_mapents/{label}.mapents"),
                        };
                        let bytes = parsed.text.into_bytes();
                        let length = bytes.len();
                        replay.rec.data.push(DataRec::RawFile { name: Some(file_name), compressed: false, length, bytes });
                    }
                }
            }
        }
    }
    // Extract 3.19 NetConstStrings (type 44) pools as a searchable CSV table in Data -> Tables.
    if zone.version == fastfile::VERSION_319 {
        if let Ok(ncs) = crate::zone::ncs::read(zone) {
            if ncs.total_entries() > 0 {
                let mut cells: Vec<Option<String>> = vec![
                    Some("category".into()),
                    Some("index".into()),
                    Some("configstring".into()),
                    Some("name".into()),
                ];
                let mut rows = 1usize;
                for (cat_idx, cat) in ncs.categories.iter().enumerate() {
                    let cat_name = crate::zone::ncs::Ncs::layout(cat_idx).map(|l| l.name).unwrap_or("unknown");
                    for (pos, entry) in cat.entries.iter().enumerate() {
                        let Some(entry_name) = entry.name.as_ref() else { continue };
                        let cs = ncs.configstring_index(cat_idx, pos).map(|v| v.to_string()).unwrap_or_default();
                        cells.push(Some(cat_name.to_string()));
                        cells.push(Some(pos.to_string()));
                        cells.push(Some(cs));
                        cells.push(Some(entry_name.clone()));
                        rows += 1;
                    }
                }
                if rows > 1 {
                    let label = if stem.is_empty() { "zone" } else { stem };
                    replay.rec.data.push(DataRec::StringTable {
                        name: Some(format!("ncs/{label}.csv")),
                        columns: 4,
                        rows,
                        cells,
                    });
                }
            }
        }
    }
    std::mem::take(&mut replay.rec.data)
}

/// Size of the 3.19 weapon record.
pub const WEAPON_319: usize = 4124;

fn read_schema_weapon_stats(
    read_u32: &dyn Fn(&str, u32, &str) -> Option<u32>,
    read_f32: &dyn Fn(&str, u32, &str) -> Option<f32>,
    comp_struct: &str,
    comp_hdr: u32,
    def_struct: &str,
    def_hdr: u32,
) -> Vec<(&'static str, String)> {
    let mut stats = Vec::new();
    for &(col, field, is_float) in SCHEMA_WEAPON_FIELDS {
        let alt_field = if field == "weapClass" { Some("weaponClass") } else { None };
        let val = if is_float {
            read_f32(comp_struct, comp_hdr, field)
                .or_else(|| read_f32(def_struct, def_hdr, field))
                .or_else(|| alt_field.and_then(|f| read_f32(def_struct, def_hdr, f)))
                .filter(|v| v.is_finite())
                .map(|v| format!("{v}"))
        } else {
            read_u32(comp_struct, comp_hdr, field)
                .or_else(|| read_u32(def_struct, def_hdr, field))
                .or_else(|| alt_field.and_then(|f| read_u32(def_struct, def_hdr, f)))
                .map(|v| (v as i32).to_string())
        };
        if let Some(s) = val {
            stats.push((col, s));
        }
    }
    stats
}

fn t6_data_to_recs(d: schema_walk::T6Data) -> Vec<DataRec> {
    let mut recs = Vec::with_capacity(d.localize.len() + d.rawfiles.len() + d.stringtables.len());
    for (key, text) in d.localize {
        recs.push(DataRec::Localize { key: Some(key), text: Some(text) });
    }
    for (name, bytes) in d.rawfiles {
        let length = bytes.len();
        recs.push(DataRec::RawFile { name: Some(name), compressed: false, length, bytes });
    }
    for t in d.stringtables {
        recs.push(DataRec::StringTable {
            name: Some(t.name),
            columns: t.columns,
            rows: t.rows,
            cells: t.cells.into_iter().map(Some).collect(),
        });
    }
    recs
}

fn read_schema_zone_data(game: SchemaGame, path: &Path, zone_name: &str) -> Result<(Vec<DataRec>, Vec<SchemaWeapon>)> {
    let img = schema_walk::ZoneImage::open_shared(game, path)?;
    let mut iw4_weapons: Vec<DataRec> = Vec::new();
    let mut schema_weapons: Vec<SchemaWeapon> = Vec::new();
    let tag = game.name();

    let mut hook = |v: &schema_walk::View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        match (game, ty) {
            (SchemaGame::Iw4, "WeaponCompleteDef") => {
                let name = v.member("WeaponCompleteDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p));
                let display = v.member("WeaponCompleteDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p));
                let comp_sz = v.struct_size("WeaponCompleteDef").unwrap_or(116) as usize;
                let def_sz = v.struct_size("WeaponDef").unwrap_or(1668) as usize;
                let def_ptr = v.member("WeaponCompleteDef", "weapDef").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
                if let (Some(cb), Some(db)) = (v.bytes(hdr, comp_sz), (def_ptr != 0).then(|| v.bytes(def_ptr, def_sz)).flatten()) {
                    let mut record = Vec::with_capacity(comp_sz + def_sz);
                    record.extend_from_slice(cb);
                    record.extend_from_slice(db);
                    iw4_weapons.push(DataRec::Weapon { name, display, record });
                }
            }
            (SchemaGame::Iw3 | SchemaGame::T4, "WeaponDef") => {
                let Some(name) = v.member("WeaponDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) else { return };
                let display = v.member("WeaponDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
                let ru = |st: &str, base: u32, f: &str| v.member(st, f).and_then(|o| v.u32(base + o));
                let rf = |st: &str, base: u32, f: &str| v.member(st, f).and_then(|o| v.f32(base + o));
                let stats = read_schema_weapon_stats(&ru, &rf, "WeaponDef", hdr, "WeaponDef", hdr);
                schema_weapons.push(SchemaWeapon { game: tag, name, display, zone: zone_name.to_string(), stats });
            }
            (SchemaGame::Iw5, "WeaponCompleteDef") => {
                let Some(name) = v.member("WeaponCompleteDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) else { return };
                let display = v.member("WeaponCompleteDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
                let def_hdr = v.member("WeaponCompleteDef", "weapDef").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
                let ru = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.u32(base + o))).flatten();
                let rf = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.f32(base + o))).flatten();
                let stats = read_schema_weapon_stats(&ru, &rf, "WeaponCompleteDef", hdr, "WeaponDef", def_hdr);
                schema_weapons.push(SchemaWeapon { game: tag, name, display, zone: zone_name.to_string(), stats });
            }
            (SchemaGame::T5 | SchemaGame::T6, "WeaponVariantDef") => {
                let Some(name) = v.member("WeaponVariantDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) else { return };
                let display = v.member("WeaponVariantDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
                let def_hdr = v.member("WeaponVariantDef", "weapDef").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
                let ru = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.u32(base + o))).flatten();
                let rf = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.f32(base + o))).flatten();
                let stats = read_schema_weapon_stats(&ru, &rf, "WeaponVariantDef", hdr, "WeaponDef", def_hdr);
                schema_weapons.push(SchemaWeapon { game: tag, name, display, zone: zone_name.to_string(), stats });
            }
            _ => {}
        }
    };

    let report = schema_walk::walk_with(game, &img, Some(&mut hook));
    let mut recs = t6_data_to_recs(report.data);
    recs.extend(iw4_weapons);
    Ok((recs, schema_weapons))
}

fn read_nx1_zone_data(path: &Path, zone_name: &str) -> Result<(Vec<DataRec>, Vec<SchemaWeapon>)> {
    let raw = std::fs::read(path).with_context(|| path.display().to_string())?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let img = schema_walk::ZoneImage::open(SchemaGame::Nx1, &stem, &raw)?;
    let mut schema_weapons: Vec<SchemaWeapon> = Vec::new();
    let mut hook = |v: &schema_walk::View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        if ty == "WeaponCompleteDef" {
            let Some(name) = v.member("WeaponCompleteDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) else { return };
            let display = v.member("WeaponCompleteDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
            let def_hdr = v.member("WeaponCompleteDef", "weapDef").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
            let ru = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.u32(base + o))).flatten();
            let rf = |st: &str, base: u32, f: &str| (base != 0).then(|| v.member(st, f).and_then(|o| v.f32(base + o))).flatten();
            let stats = read_schema_weapon_stats(&ru, &rf, "WeaponCompleteDef", hdr, "WeaponDef", def_hdr);
            schema_weapons.push(SchemaWeapon { game: "nx1", name, display, zone: zone_name.to_string(), stats });
        }
    };
    let report = schema_walk::walk_with(SchemaGame::Nx1, &img, Some(&mut hook));
    let mut recs = Vec::with_capacity(report.data.localize.len() + report.data.rawfiles.len() + report.data.stringtables.len());
    for (key, text) in report.data.localize {
        recs.push(DataRec::Localize { key: Some(key), text: Some(text) });
    }
    for (name, bytes) in report.data.rawfiles {
        let length = bytes.len();
        recs.push(DataRec::RawFile { name: Some(name), compressed: false, length, bytes });
    }
    for t in report.data.stringtables {
        recs.push(DataRec::StringTable {
            name: Some(t.name),
            columns: t.columns,
            rows: t.rows,
            cells: t.cells.into_iter().map(Some).collect(),
        });
    }
    Ok((recs, schema_weapons))
}

fn is_nx1_file(path: &Path) -> bool {
    let mut m = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut m)).is_ok_and(|_| &m == b"NXff")
}

/// Collects the data of every zone under a game folder (CoDOL, CoD4, MW2, MW3, Black Ops II, and NX1).
pub fn collect(root: &Path, progress: Option<&(std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize)>) -> Result<GameData> {
    use std::sync::atomic::Ordering;
    let zones = if root.is_file() { vec![root.to_path_buf()] } else { survey_files(root) };
    if zones.is_empty() {
        bail!("no fastfiles found under {}", root.display());
    }
    if let Some(p) = progress {
        p.1.store(zones.len(), Ordering::Relaxed);
    }
    let key = find_key(root).ok();
    let mut data = GameData::default();
    for path in &zones {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let read = (|| -> Result<(Vec<DataRec>, Vec<SchemaWeapon>)> {
            if is_nx1_file(path) {
                return read_nx1_zone_data(path, &name);
            }
            let peek = fastfile::peek(path)?;
            if !peek.big_endian {
                match (peek.family, peek.version) {
                    (fastfile::Family::Iw, 5) => return read_schema_zone_data(SchemaGame::Iw3, path, &name),
                    (fastfile::Family::Iw, fastfile::VERSION_T4) => return read_schema_zone_data(SchemaGame::T4, path, &name),
                    (fastfile::Family::Iw, stock::VERSION_IW4_PC) => {
                        return read_schema_zone_data(SchemaGame::Iw4, path, &name).or_else(|_| {
                            let (_, image) = stock::open(&std::fs::read(path)?)?;
                            Ok((stock::probe_data(&image).unwrap_or_default(), Vec::new()))
                        });
                    }
                    (fastfile::Family::Iw, fastfile::VERSION_T5) => return read_schema_zone_data(SchemaGame::T5, path, &name),
                    (fastfile::Family::Iw, 1) => return read_schema_zone_data(SchemaGame::Iw5, path, &name),
                    (fastfile::Family::Iw, crate::zone::iw6::VERSION_IW6) => return crate::zone::iw6_assets::read_iw6_zone_data(path, &name),
                    (fastfile::Family::Iw, crate::zone::iw7::VERSION_IW7) => return crate::zone::iw7_assets::read_iw7_zone_data(path, &name),
                    (fastfile::Family::Treyarch, fastfile::VERSION_BO2) => return read_schema_zone_data(SchemaGame::T6, path, &name),
                    (fastfile::Family::Iw, stock::VERSION_ALPHA2) => {
                        let (_, image) = stock::open(&std::fs::read(path)?)?;
                        return Ok((stock::probe_data(&image).unwrap_or_default(), Vec::new()));
                    }
                    _ => {}
                }
            }
            let key = key.as_ref().context("no archive key")?;
            Ok((zone_data_named(&*Zone::open_shared(path, key)?, &name), Vec::new()))
        })();
        match read {
            Ok((recs, sws)) => {
                data.zones_read += 1;
                add(&mut data, &name, recs);
                for w in sws {
                    data.schema_weapons.entry(w.name.clone()).or_insert(w);
                }
            }
            Err(_) => data.zones_failed += 1,
        }
        if let Some(p) = progress {
            p.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(data)
}

/// A game-relative path made safe to write under a folder: no drive, no `..`, forward slashes.
pub fn safe_path(name: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in Path::new(&name.replace('\\', "/")).components() {
        if let Component::Normal(p) = c {
            out.push(p);
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from("unnamed") } else { out }
}

fn json_string(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

impl GameData {
    /// The weapon tables (full and summary) for each record layout found.
    pub fn weapon_grids(&self) -> Vec<(&'static str, Table, Table)> {
        let mut out = weapon_grids(&self.weapons, &self.localize);
        if !self.schema_weapons.is_empty() {
            let mut by_game: BTreeMap<&'static str, Vec<&SchemaWeapon>> = BTreeMap::new();
            for w in self.schema_weapons.values() {
                by_game.entry(w.game).or_default().push(w);
            }
            for (tag, group) in by_game {
                let mut cols: Vec<&'static str> = Vec::new();
                for &(col, _, _) in SCHEMA_WEAPON_FIELDS {
                    if group.iter().any(|w| w.stats.iter().any(|(k, _)| *k == col)) {
                        cols.push(col);
                    }
                }
                let width = 4 + cols.len();
                let mut cells: Vec<String> = ["name", "display_key", "display_text", "zone"].iter().map(|s| s.to_string()).collect();
                cells.extend(cols.iter().map(|c| (*c).to_string()));
                for w in &group {
                    let text = self.localize.get(&w.display).map(|(t, _)| t.clone()).unwrap_or_default();
                    cells.extend([w.name.clone(), w.display.clone(), text, w.zone.clone()]);
                    for &c in &cols {
                        let val = w.stats.iter().find(|(k, _)| *k == c).map(|(_, v)| v.clone()).unwrap_or_default();
                        cells.push(val);
                    }
                }
                let full = Table { name: format!("weapons ({tag})"), zone: String::new(), columns: width, rows: 1 + group.len(), cells: cells.clone() };
                let summary = Table { name: format!("weapons summary ({tag})"), zone: String::new(), columns: width, rows: 1 + group.len(), cells };
                out.push((tag, full, summary));
            }
        }
        out
    }

    /// Writes `stringtables/<name>` (CSV), `rawfiles/<name>`, `localize.csv`, `localize.json` and `index.json` under `out`.
    pub fn write(&self, out: &Path) -> Result<()> {
        for t in self.tables.values() {
            let mut p = out.join("stringtables").join(safe_path(&t.name));
            if p.extension().is_none() {
                p.set_extension("csv");
            }
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(&p, t.to_csv())?;
        }
        for f in self.rawfiles.values() {
            let p = out.join("rawfiles").join(safe_path(&f.name));
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(&p, &f.bytes)?;
        }
        let mut csv = String::from("key,text,zone\n");
        let mut json = String::from("{\n");
        for (i, (k, (text, zone))) in self.localize.iter().enumerate() {
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            csv.push_str(&format!("{},{},{}\n", q(k), q(text), q(zone)));
            json.push_str(&format!("  {}: {}{}\n", json_string(k), json_string(text), if i + 1 < self.localize.len() { "," } else { "" }));
        }
        json.push('}');
        std::fs::create_dir_all(out)?;
        let grids = self.weapon_grids();
        let mut weapons_json = Vec::new();
        for (tag, full, short) in &grids {
            // one layout per game folder in practice; a folder with several gets a suffix
            let suffix = if grids.len() > 1 { format!("_{}", tag.replace('.', "")) } else { String::new() };
            std::fs::write(out.join(format!("weapons{suffix}.csv")), full.to_csv())?;
            std::fs::write(out.join(format!("weapons_summary{suffix}.csv")), short.to_csv())?;
            if full.rows > 1 && full.columns > 0 {
                let headers: Vec<&str> = (0..full.columns).map(|c| full.cell(0, c)).collect();
                for r in 1..full.rows {
                    let mut obj = serde_json::Map::new();
                    obj.insert("layout".into(), serde_json::Value::String((*tag).to_string()));
                    for (c, h) in headers.iter().enumerate() {
                        let v = full.cell(r, c);
                        if !v.is_empty() {
                            obj.insert((*h).to_string(), serde_json::Value::String(v.to_string()));
                        }
                    }
                    weapons_json.push(serde_json::Value::Object(obj));
                }
            }
        }
        if !weapons_json.is_empty() {
            std::fs::write(out.join("weapons.json"), serde_json::to_vec_pretty(&weapons_json)?)?;
        }
        // Camo & AnimPkg structured JSON extracted from string tables matching camo/animpkg schemas
        let table_to_json = |t: &Table| -> Vec<serde_json::Value> {
            if t.rows == 0 || t.columns == 0 {
                return Vec::new();
            }
            let mut rows = Vec::new();
            for r in 0..t.rows {
                let cells: Vec<serde_json::Value> = (0..t.columns).map(|c| serde_json::Value::String(t.cell(r, c).to_string())).collect();
                rows.push(serde_json::json!({ "table": t.name, "zone": t.zone, "row": r, "cells": cells }));
            }
            rows
        };
        let mut camos_json = Vec::new();
        let mut animpkgs_json = Vec::new();
        for t in self.tables.values() {
            let lower = t.name.to_ascii_lowercase();
            if lower.contains("camo") {
                camos_json.extend(table_to_json(t));
            }
            if lower.contains("animpkg") || lower.contains("anim_pkg") || lower.contains("gesture") {
                animpkgs_json.extend(table_to_json(t));
            }
        }
        if !camos_json.is_empty() {
            std::fs::write(out.join("camos.json"), serde_json::to_vec_pretty(&camos_json)?)?;
        }
        if !animpkgs_json.is_empty() {
            std::fs::write(out.join("animpkgs.json"), serde_json::to_vec_pretty(&animpkgs_json)?)?;
        }
        std::fs::write(out.join("localize.csv"), csv)?;
        std::fs::write(out.join("localize.json"), json)?;
        let index = format!(
            "{{\n  \"zones_read\": {},\n  \"zones_failed\": {},\n  \"stringtables\": {},\n  \"localized_strings\": {},\n  \"rawfiles\": {}\n}}\n",
            self.zones_read,
            self.zones_failed,
            self.tables.len(),
            self.localize.len(),
            self.rawfiles.len()
        );
        std::fs::write(out.join("index.json"), index)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_what_needs_it() {
        let t = Table { name: "t".into(), zone: "z".into(), columns: 2, rows: 2, cells: vec!["a".into(), "b,c".into(), "d\"e".into(), "".into()] };
        assert_eq!(t.to_csv(), "a,\"b,c\"\n\"d\"\"e\",\n");
    }

    #[test]
    fn paths_cannot_leave_the_output_folder() {
        assert_eq!(safe_path("../../x\\y.csv"), PathBuf::from("x/y.csv"));
        assert_eq!(safe_path("C:\\a\\b"), PathBuf::from("a/b"));
        assert_eq!(safe_path(""), PathBuf::from("unnamed"));
    }

    #[test]
    fn real_iw3_and_iw4_zones_collect_tables_rawfiles_and_weapons() {
        let iw3_common = Path::new(r"d:\Games\cod4_game_files\zone\english\common_mp.ff");
        if iw3_common.is_file() {
            let d = collect(iw3_common, None).unwrap();
            assert_eq!(d.zones_read, 1);
            assert!(!d.rawfiles.is_empty(), "IW3 rawfiles");
            assert!(!d.schema_weapons.is_empty(), "IW3 weapons");
            let grids = d.weapon_grids();
            assert!(grids.iter().any(|(tag, full, _)| *tag == "iw3" && full.rows > 1));
        }
        let iw3_loc = Path::new(r"d:\Games\cod4_game_files\zone\english\localized_common_mp.ff");
        if iw3_loc.is_file() {
            let d = collect(iw3_loc, None).unwrap();
            assert_eq!(d.zones_read, 1);
            assert!(!d.localize.is_empty(), "IW3 localize");
        }
        let iw3_ui = Path::new(r"d:\Games\cod4_game_files\zone\english\patch_mp.ff");
        if iw3_ui.is_file() {
            let d = collect(iw3_ui, None).unwrap();
            assert_eq!(d.zones_read, 1);
            assert!(!d.tables.is_empty(), "IW3 stringtables in patch_mp.ff (raw={}, loc={})", d.rawfiles.len(), d.localize.len());
        }
        let iw4 = Path::new(r"d:\Games\mw2_game_files\zone\english\common_mp.ff");
        if iw4.is_file() {
            let d = collect(iw4, None).unwrap();
            assert_eq!(d.zones_read, 1);
            assert!(!d.tables.is_empty(), "IW4 stringtables");
            assert!(!d.rawfiles.is_empty(), "IW4 rawfiles");
            assert!(!d.weapons.is_empty(), "IW4 1784-byte weapon records");
            let grids = d.weapon_grids();
            assert!(grids.iter().any(|(tag, full, _)| *tag == "iw4" && full.rows > 1));
        }
    }

    #[test]
    fn real_codol_319_extracts_mapents_addon_csvs_and_ncs() {
        let Ok(game_root) = std::env::var("CODOL_TEST_319") else { return };
        let Ok(zones_dir) = std::env::var("CODOL_TEST_319_ZONES") else { return };
        let key = find_key(Path::new(&game_root)).expect("3.19 archive key");

        let factory_ff = Path::new(&zones_dir).join("zm_factory_sh.ff");
        if factory_ff.is_file() {
            let z = Zone::open_shared(&factory_ff, &key).expect("open zm_factory_sh.ff");
            let mut gd = GameData::default();
            add(&mut gd, "zm_factory_sh.ff", zone_data_named(&z, "zm_factory_sh.ff"));
            assert!(gd.tables.contains_key("mp/zombiemode_factory.csv"), "zm_factory_sh.ff must emit mp/zombiemode_factory.csv");
            assert!(gd.tables.contains_key("ncs/zm_factory_sh.csv"), "zm_factory_sh.ff must emit ncs/zm_factory_sh.csv");
            assert!(
                gd.rawfiles.keys().any(|k| k.ends_with(".mapents")),
                "zm_factory_sh.ff must emit a .mapents rawfile; got {:?}",
                gd.rawfiles.keys().collect::<Vec<_>>()
            );
        }

        let island_ff = Path::new(&zones_dir).join("za_island.ff");
        if island_ff.is_file() {
            let z = Zone::open_shared(&island_ff, &key).expect("open za_island.ff");
            let mut gd = GameData::default();
            add(&mut gd, "za_island.ff", zone_data_named(&z, "za_island.ff"));
            for name in [
                "mp/zarena_island_waves_recruit.csv",
                "mp/zarena_island_waves_veteran.csv",
                "mp/zarena_island_waves_hero.csv",
                "mp/zarena_island_waves_unlimited.csv",
                "ncs/za_island.csv",
            ] {
                assert!(gd.tables.contains_key(name), "za_island.ff missing table {name}");
            }
            assert!(gd.rawfiles.keys().any(|k| k.ends_with(".mapents")), "za_island.ff must emit .mapents");
        }

        let col_addon_ff = Path::new(&zones_dir).join("zarena_addon_za_coliseum.ff");
        if col_addon_ff.is_file() {
            let z = Zone::open_shared(&col_addon_ff, &key).expect("open zarena_addon_za_coliseum.ff");
            let mut gd = GameData::default();
            add(&mut gd, "zarena_addon_za_coliseum.ff", zone_data_named(&z, "zarena_addon_za_coliseum.ff"));
            let me = gd
                .rawfiles
                .values()
                .find(|r| r.name.ends_with(".mapents"))
                .expect("zarena_addon_za_coliseum.ff must emit AddonMapEnts .mapents");
            let txt = String::from_utf8_lossy(&me.bytes);
            assert!(txt.contains("zombie_spawn"), "AddonMapEnts should contain zombie_spawn entities");
        }
    }
}
