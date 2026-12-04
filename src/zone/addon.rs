//! Type-42 addon map entities, the only map asset the shipped co-op zones carry: a map name, the entity text and the trigger
//! model/hull/slab arrays, with no stages. Read-only here; [`super::mapsrc`] treats a zone that has only this record as an
//! entity list, and the writer refuses it.
//!
//! Measured against the reference server's `codol_map_entities.c` and `codol_assets.h`: a 36-byte header is the QA form
//! (`name` at +0, entity-string pointer at +4, `numEntityChars` at +8, then the three count/pointer pairs at +12..+35). The
//! 3.19 co-op records add 16 header bytes (52 bytes) and an inline name after them; the 36-byte attempt rejects those on the
//! entity-string NUL check, so the 52-byte layout is only tried when the first one does not fit.
//!
//! A pooled (non-inline) name keeps its reference in [`AddonMapEnts::name_reference`] and leaves [`AddonMapEnts::name`]
//! empty; the trigger arrays are validated but not decoded (the editor shows entities, not triggers).

use anyhow::{bail, Result};

/// Asset type of the addon record.
pub const TYPE: u32 = 42;

/// `0xFFFFFFFF`: the data follows inline, in the stream.
const INLINE: u32 = u32::MAX;

const STRIDES: [usize; 3] = [8, 32, 20];

/// One parsed addon map-entities record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddonMapEnts {
    /// Header size the record matched: 36 (QA) or 52 (3.19).
    pub header: usize,
    /// The map name when it is inline; a pooled name stays empty.
    pub name: Option<String>,
    /// Raw name reference, kept so a pooled name can be resolved later.
    pub name_reference: u32,
    /// The entity text without its terminating NUL.
    pub text: String,
    /// Trigger model count.
    pub models: u32,
    /// Trigger hull count.
    pub hulls: u32,
    /// Trigger slab count.
    pub slabs: u32,
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

/// A NUL-terminated string at `at`, bounded by the record; returns it and the position after the NUL.
fn cstr(d: &[u8], at: usize) -> Result<(String, usize)> {
    let Some(n) = d[at..].iter().position(|&c| c == 0) else { bail!("string at {at} is not terminated inside the record") };
    Ok((String::from_utf8_lossy(&d[at..at + n]).into_owned(), at + n + 1))
}

/// Parses a type-42 asset. `data` must be exactly the asset's extent.
pub fn read(data: &[u8]) -> Result<AddonMapEnts> {
    read_at(data, 36).or_else(|first| read_at(data, 52).map_err(|_| first))
}

fn read_at(data: &[u8], header: usize) -> Result<AddonMapEnts> {
    if data.len() < header {
        bail!("record of {} bytes is shorter than its {header}-byte header", data.len());
    }
    if u32_at(data, 4) == 0 {
        bail!("no entity-string pointer; this is not an addon map-entities record");
    }
    let name_reference = u32_at(data, 0);
    let mut pos = header;
    let name = if name_reference == INLINE {
        let (s, next) = cstr(data, pos)?;
        pos = next;
        Some(s)
    } else {
        None
    };
    let n = u32_at(data, 8) as usize;
    if n == 0 || n > data.len() - pos {
        bail!("entity text of {n} bytes does not fit the record");
    }
    if data[pos + n - 1] != 0 || data[pos..pos + n - 1].contains(&0) {
        bail!("entity text is not one NUL-terminated string");
    }
    let text = String::from_utf8_lossy(&data[pos..pos + n - 1]).into_owned();
    pos += n;
    let mut counts = [0u32; 3];
    for (i, stride) in STRIDES.iter().enumerate() {
        counts[i] = u32_at(data, 12 + 8 * i);
        if counts[i] == 0 {
            continue;
        }
        if u32_at(data, 16 + 8 * i) != INLINE {
            bail!("trigger array {i} points elsewhere; only inline arrays are supported");
        }
        let len = counts[i] as usize * stride;
        if len > data.len() - pos {
            bail!("trigger array {i} of {} records does not fit the record", counts[i]);
        }
        pos += len;
    }
    Ok(AddonMapEnts { header, name, name_reference, text, models: counts[0], hulls: counts[1], slabs: counts[2] })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record with an inline name, inline text and empty trigger arrays.
    fn record(header: usize, name: &str, text: &str) -> Vec<u8> {
        let mut b = vec![0u8; header];
        b[0..4].copy_from_slice(&INLINE.to_le_bytes());
        b[4..8].copy_from_slice(&INLINE.to_le_bytes());
        b[8..12].copy_from_slice(&((text.len() + 1) as u32).to_le_bytes());
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        b.extend_from_slice(text.as_bytes());
        b.push(0);
        b
    }

    #[test]
    fn a_qa_record_reads_its_name_and_entity_text() {
        let text = "{\n\"classname\" \"worldspawn\"\n}\n";
        let r = read(&record(36, "so_coop", text)).unwrap();
        assert_eq!(r.header, 36);
        assert_eq!(r.name.as_deref(), Some("so_coop"));
        assert_eq!(r.text, text);
        assert_eq!((r.models, r.hulls, r.slabs), (0, 0, 0));
    }

    #[test]
    fn a_319_record_falls_back_to_the_52_byte_header() {
        let text = "{\n\"classname\" \"worldspawn\"\n}\n";
        let b = record(52, "so_coop_319", text);
        // The 36-byte attempt reads the zero padding at +36 as an empty name, then finds NULs inside the entity text.
        let r = read(&b).unwrap();
        assert_eq!(r.header, 52);
        assert_eq!(r.name.as_deref(), Some("so_coop_319"));
        assert_eq!(r.text, text);
    }

    #[test]
    fn a_trigger_array_past_the_record_is_rejected() {
        let mut b = record(36, "so_coop", "{\n}\n");
        b[12..16].copy_from_slice(&3u32.to_le_bytes());
        b[16..20].copy_from_slice(&INLINE.to_le_bytes());
        assert!(read(&b).is_err(), "three 8-byte models do not fit after the text");
    }

    #[test]
    fn a_pooled_name_keeps_its_reference_and_no_text() {
        let text = "{\n\"classname\" \"worldspawn\"\n}\n";
        let mut b = vec![0u8; 36];
        let pooled = 0x2000_0004u32;
        b[0..4].copy_from_slice(&pooled.to_le_bytes());
        b[4..8].copy_from_slice(&INLINE.to_le_bytes());
        b[8..12].copy_from_slice(&((text.len() + 1) as u32).to_le_bytes());
        b.extend_from_slice(text.as_bytes());
        b.push(0);
        let r = read(&b).unwrap();
        assert_eq!(r.name, None);
        assert_eq!(r.name_reference, pooled);
        assert_eq!(r.text, text);
    }

    #[test]
    fn a_record_without_an_entity_string_is_not_an_addon() {
        let mut b = record(36, "so_coop", "{\n}\n");
        b[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(read(&b).is_err());
    }
}
