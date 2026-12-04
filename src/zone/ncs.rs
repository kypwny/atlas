//! Type-44 NetConstStrings of Call of Duty Online 3.19: the name pools the client turns into configstrings.
//!
//! A 3.19 NetConstStrings asset is a 20-byte header `{name_ptr, category, source_type, count, strings_ptr}` plus an optional
//! inline name and, when `strings_ptr` is `0xFFFFFFFF`, an array of `count` string pointers followed by the inline strings
//! (in pointer order). A pointer that is neither inline nor null names a string the loader placed in its third memory block
//! earlier in the zone; those are resolved through the zone's block replay when it succeeds and otherwise stay unnamed rather
//! than failing the read. Categories and their configstring bases are the measured 3.19 table (a category is a fixed slice
//! of the 12761 configstrings; the client's own loader fills it in asset order, deduplicated case-insensitively).

use super::replay::{INLINE, Replay};
use super::Zone;
use anyhow::Result;

/// One category of the 3.19 table: its configstring base, capacity and the first slot's offset from `base`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CategoryLayout {
    pub base: u32,
    pub capacity: u32,
    pub offset: u32,
    pub name: &'static str,
}

/// The measured 3.19 table (the client's `EA319_NCS_LAYOUT`). `base` >= 12761 means the category has no configstrings.
pub const LAYOUT: [CategoryLayout; 23] = [
    CategoryLayout { base: 2568, capacity: 1024, offset: 1, name: "mdl" },
    CategoryLayout { base: 4872, capacity: 1024, offset: 1, name: "mat" },
    CategoryLayout { base: 3592, capacity: 32, offset: 1, name: "veh" },
    CategoryLayout { base: 4136, capacity: 512, offset: 1, name: "vfx" },
    CategoryLayout { base: 952, capacity: 1500, offset: 1, name: "loc" },
    CategoryLayout { base: 12761, capacity: 0, offset: 0, name: "snd" },
    CategoryLayout { base: 3624, capacity: 512, offset: 1, name: "snl" },
    CategoryLayout { base: 4792, capacity: 16, offset: 1, name: "shk" },
    CategoryLayout { base: 4808, capacity: 64, offset: 0, name: "mnu" },
    CategoryLayout { base: 5896, capacity: 64, offset: 1, name: "tag" },
    CategoryLayout { base: 11797, capacity: 16, offset: 1, name: "hic" },
    CategoryLayout { base: 11813, capacity: 48, offset: 1, name: "mic" },
    CategoryLayout { base: 2564, capacity: 4, offset: 1, name: "sel" },
    CategoryLayout { base: 5960, capacity: 1700, offset: 1, name: "wep" },
    CategoryLayout { base: 856, capacity: 96, offset: 0, name: "hnt" },
    CategoryLayout { base: 12761, capacity: 0, offset: 0, name: "fxt" },
    CategoryLayout { base: 11862, capacity: 384, offset: 1, name: "ntk" },
    CategoryLayout { base: 7660, capacity: 9, offset: 1, name: "sts" },
    CategoryLayout { base: 7670, capacity: 4096, offset: 0, name: "ani" },
    CategoryLayout { base: 11765, capacity: 32, offset: 0, name: "atr" },
    CategoryLayout { base: 24, capacity: 320, offset: 0, name: "codinfo_dvar" },
    CategoryLayout { base: 344, capacity: 320, offset: 0, name: "codinfovalue_dvar" },
    CategoryLayout { base: 12761, capacity: 0, offset: 0, name: "network_dvar" },
];

/// Configstrings a 3.19 client has; slots beyond this have no name pool.
pub const CONFIGSTRING_COUNT: u32 = 12761;

pub const TYPE_NETCONSTSTRINGS: u32 = 44;

/// One pool entry: the raw pointer the asset stores and the string it resolved to (inline, shared, or unresolved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `0xFFFFFFFF` inline, `0` null, else the loader's block address.
    pub reference: u32,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Category {
    pub entries: Vec<Entry>,
}

impl Category {
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|e| e.name.as_deref())
    }
}

/// Every type-44 pool of a zone, in the order the assets appear.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ncs {
    pub categories: Vec<Category>,
    /// Type-44 assets met and read successfully.
    pub assets: usize,
    /// Type-44 assets with an out-of-bounds header, array or inline string: skipped whole.
    pub malformed: usize,
    /// Pointers that name earlier memory the block replay could not place (a valid zone should have none).
    pub unresolved: usize,
}

impl Ncs {
    pub fn new() -> Ncs {
        Ncs { categories: vec![Category::default(); LAYOUT.len()], ..Default::default() }
    }

    pub fn layout(category: usize) -> Option<&'static CategoryLayout> {
        LAYOUT.get(category)
    }

    pub fn category(&self, category: usize) -> &Category {
        &self.categories[category]
    }

    /// The configstring slot the `position`-th entry of `category` occupies, when the category has slots.
    pub fn configstring_index(&self, category: usize, position: usize) -> Option<u32> {
        let layout = LAYOUT.get(category)?;
        let slot = layout.base + layout.offset + position as u32;
        (layout.base < CONFIGSTRING_COUNT && slot < CONFIGSTRING_COUNT).then_some(slot)
    }

    /// Position of `name` in `category`, compared case-insensitively like the client does.
    pub fn find(&self, category: usize, name: &str) -> Option<usize> {
        self.categories.get(category)?.entries.iter().position(|e| e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }

    pub fn total_entries(&self) -> usize {
        self.categories.iter().map(|c| c.entries.len()).sum()
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// A NUL-terminated UTF-8/GBK string starting at `at`, not running past `end`.
fn string_at(data: &[u8], at: usize, end: usize) -> Option<String> {
    let slice = data.get(at..end)?;
    let n = slice.iter().position(|&c| c == 0)?;
    let bytes = &slice[..n];
    Some(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    })
}

/// Reads every type-44 pool of `zone`. A malformed asset is counted and skipped; a pointer the block replay cannot place is
/// kept as an entry without a name. Neither stops the read or a later conversion.
pub fn read(zone: &Zone) -> Result<Ncs> {
    let mut out = Ncs::new();
    // Only pay for the block replay when a pointer actually names earlier memory.
    let mut block_strings: Option<std::collections::HashMap<u32, usize>> = None;
    for asset in zone.assets.iter().filter(|a| a.asset_type == TYPE_NETCONSTSTRINGS) {
        let Some(data) = zone.data.get(asset.start..asset.start + asset.extent) else {
            out.malformed += 1;
            continue;
        };
        let Some(parsed) = parse_asset(data) else {
            out.malformed += 1;
            continue;
        };
        let mut entries: Vec<Entry> = Vec::new();
        let mut pos = parsed.strings_at;
        let mut ok = true;
        for reference in parsed.refs {
            let name = match reference {
                INLINE => {
                    let Some((s, after)) = take_string(data, pos) else {
                        ok = false;
                        break;
                    };
                    pos = after;
                    Some(s)
                }
                0 => None,
                address => {
                    if block_strings.is_none() {
                        block_strings = Some(replay_block3_strings(zone));
                    }
                    let offset = block_strings.as_ref().and_then(|m| m.get(&address)).copied();
                    let resolved = offset.and_then(|o| string_at(&zone.data, o, zone.data.len()));
                    if resolved.is_none() {
                        out.unresolved += 1;
                    }
                    resolved
                }
            };
            entries.push(Entry { reference, name });
        }
        if !ok {
            out.malformed += 1;
            continue;
        }
        out.assets += 1;
        for entry in entries {
            let duplicate = entry.name.as_deref().is_some_and(|name| {
                out.categories[parsed.category].entries.iter().any(|e| e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)))
            });
            if !duplicate {
                out.categories[parsed.category].entries.push(entry);
            }
        }
    }
    Ok(out)
}

/// One type-44 asset: its category, the string pointers in order, and where the inline strings begin.
struct Parsed {
    category: usize,
    refs: Vec<u32>,
    strings_at: usize,
}

/// Reads the 20-byte header, the optional inline name, and the pointer array. The strings themselves follow the array.
fn parse_asset(data: &[u8]) -> Option<Parsed> {
    if data.len() < 20 {
        return None;
    }
    let (name_ptr, category, _source, count, strings_ptr) = (u32_at(data, 0)?, u32_at(data, 4)?, u32_at(data, 8)?, u32_at(data, 12)?, u32_at(data, 16)?);
    let category = category as usize;
    if category >= LAYOUT.len() {
        return None;
    }
    let mut pos = 20usize;
    if name_ptr == INLINE {
        pos += data.get(pos..)?.iter().position(|&c| c == 0)? + 1;
    }
    let mut refs = Vec::new();
    if strings_ptr == INLINE && count > 0 {
        let count = count as usize;
        if count > data.len().saturating_sub(pos) / 4 {
            return None;
        }
        for i in 0..count {
            refs.push(u32_at(data, pos + 4 * i)?);
        }
        pos += count * 4;
    }
    Some(Parsed { category, refs, strings_at: pos })
}

/// An inline string at `pos` and the position after its terminator.
fn take_string(data: &[u8], pos: usize) -> Option<(String, usize)> {
    let slice = data.get(pos..)?;
    let n = slice.iter().position(|&c| c == 0)?;
    let bytes = &slice[..n];
    let s = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    };
    Some((s, pos + n + 1))
}

/// Block-3 address -> image offset for every string the zone's loader walk reads. An empty map when the walk fails: the
/// pointers then stay unresolved, which only costs names.
fn replay_block3_strings(zone: &Zone) -> std::collections::HashMap<u32, usize> {
    let Ok(mut replay) = Replay::new(zone) else { return Default::default() };
    for i in 0..zone.assets.len() {
        if replay.replay_asset(zone, i).is_err() {
            break;
        }
    }
    replay.block3_strings().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid zone image with the given assets: `(type, payload)`.
    fn image(assets: &[(u32, Vec<u8>)]) -> Zone {
        let head = 0x38usize;
        let table = head + 16 * assets.len();
        let stream: usize = assets.iter().map(|(_, b)| b.len()).sum();
        let size = table + stream;
        let mut data = vec![0u8; size];
        data[0..4].copy_from_slice(&((size - 0x28) as u32).to_le_bytes());
        data[0x30..0x34].copy_from_slice(&(assets.len() as u32).to_le_bytes());
        let mut offset = (table - 0x28) as u32;
        for (i, (ty, bytes)) in assets.iter().enumerate() {
            let e = head + 16 * i;
            data[e..e + 4].copy_from_slice(&ty.to_le_bytes());
            data[e + 4..e + 8].copy_from_slice(&offset.to_le_bytes());
            data[e + 8..e + 12].copy_from_slice(&u32::MAX.to_le_bytes());
            data[e + 12..e + 16].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            offset += bytes.len() as u32;
        }
        let mut at = table;
        for (_, bytes) in assets {
            data[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        }
        Zone::from_image(super::super::fastfile::VERSION_319, data).unwrap()
    }

    /// A type-44 asset with an inline name and inline strings.
    fn ncs_asset(category: u32, names: &[&str]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&INLINE.to_le_bytes());
        b.extend_from_slice(&category.to_le_bytes());
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&(names.len() as u32).to_le_bytes());
        b.extend_from_slice(&INLINE.to_le_bytes());
        b.extend_from_slice(b"ncs_test\0");
        for _ in names {
            b.extend_from_slice(&INLINE.to_le_bytes());
        }
        for n in names {
            b.extend_from_slice(n.as_bytes());
            b.push(0);
        }
        b
    }

    #[test]
    fn inline_pools_keep_asset_order_dedupe_case_insensitively_and_map_to_slots() {
        let zone = image(&[(44, ncs_asset(0, &["zeta", "alpha", "ZETA"])), (44, ncs_asset(3, &["fx_a", "fx_b"]))]);
        let ncs = read(&zone).unwrap();
        assert_eq!((ncs.assets, ncs.malformed, ncs.unresolved), (2, 0, 0));
        let mdl: Vec<&str> = ncs.category(0).names().collect();
        assert_eq!(mdl, ["zeta", "alpha"], "asset order, later case-variant dropped");
        let vfx: Vec<&str> = ncs.category(3).names().collect();
        assert_eq!(vfx, ["fx_a", "fx_b"]);
        assert_eq!(ncs.configstring_index(0, 0), Some(2568 + 1));
        assert_eq!(ncs.configstring_index(3, 1), Some(4136 + 1 + 1));
        assert_eq!(ncs.find(0, "ALPHA"), Some(1));
        assert_eq!(ncs.find(3, "missing"), None);
        assert_eq!(ncs.total_entries(), 4);
        assert!(ncs.categories.iter().enumerate().all(|(i, c)| c.entries.len() as u32 <= LAYOUT[i].capacity.max(1)));
    }

    #[test]
    fn a_pointer_array_past_the_asset_is_rejected_whole() {
        let mut broken = Vec::new();
        broken.extend_from_slice(&INLINE.to_le_bytes());
        broken.extend_from_slice(&0u32.to_le_bytes());
        broken.extend_from_slice(&3u32.to_le_bytes());
        broken.extend_from_slice(&1000u32.to_le_bytes());
        broken.extend_from_slice(&INLINE.to_le_bytes());
        broken.extend_from_slice(b"ncs_bad\0");
        let zone = image(&[(44, broken), (44, ncs_asset(0, &["kept"]))]);
        let ncs = read(&zone).unwrap();
        assert_eq!(ncs.malformed, 1);
        assert_eq!(ncs.assets, 1);
        assert_eq!(ncs.category(0).names().collect::<Vec<_>>(), ["kept"]);
    }

    #[test]
    fn an_unplaceable_shared_pointer_costs_the_name_but_not_the_read() {
        let mut asset = Vec::new();
        asset.extend_from_slice(&INLINE.to_le_bytes());
        asset.extend_from_slice(&0u32.to_le_bytes());
        asset.extend_from_slice(&3u32.to_le_bytes());
        asset.extend_from_slice(&1u32.to_le_bytes());
        asset.extend_from_slice(&INLINE.to_le_bytes());
        asset.extend_from_slice(b"ncs_shared\0");
        asset.extend_from_slice(&0x3000_0005u32.to_le_bytes());
        let zone = image(&[(44, asset)]);
        let ncs = read(&zone).unwrap();
        assert_eq!((ncs.assets, ncs.malformed, ncs.unresolved), (1, 0, 1));
        assert_eq!(ncs.category(0).names().count(), 0, "the pointer stays unnamed");
        assert_eq!(ncs.category(0).entries.len(), 1, "the reference is kept for round-tripping");
    }

    #[test]
    fn no_type_44_assets_is_an_empty_read() {
        let zone = image(&[(4, vec![0u8; 8])]);
        let ncs = read(&zone).unwrap();
        assert_eq!((ncs.assets, ncs.total_entries(), ncs.malformed), (0, 0, 0));
        assert_eq!(ncs.configstring_index(5, 0), None, "categories without slots name no configstring");
    }
}
