//! Zone image writer: the inverse of the reader. A zone is taken apart into its prefix (script strings) and assets, the
//! assets are edited (replaced, removed, inserted), and the image is put back together with a new directory, block sizes
//! and relocated references.
//!
//! The stream addresses things in "block 3" memory: script strings, the directory and every persistent allocation, in the
//! order the loader makes them. Words that point at earlier memory (names, asset references) therefore change whenever
//! something before them grows or shrinks. The walker records every such word (`Replay::alias_words`) and every block-3
//! allocation; the old address of each unchanged allocation is paired with its new one and the words are rewritten.
//! Assets supplied by the caller are taken as they are: they may point at script strings (which never move) but at
//! nothing whose address depends on the edit.

use super::replay::Replay;
use super::{AssetEntry, Zone, u32_at};
use anyhow::{Result, bail};
use std::collections::HashMap;

#[derive(Clone)]
pub struct BuilderAsset {
    pub asset_type: u32,
    pub reference: u32,
    pub bytes: Vec<u8>,
    /// Index in the zone this was taken from; `None` for assets the caller made.
    pub origin: Option<usize>,
    /// Set when the caller changed the bytes: the walker's allocations for it are not paired with the old ones.
    pub fresh: bool,
    /// An asset whose structure the caller rebuilt: which old allocations became which new ones, and where new pointers go.
    pub rebuilt: Option<Rebuilt>,
    /// Standalone builds: `(word_offset_in_bytes, target_asset_index)` patched to the target asset's block-3 pointer slot.
    pub refs: Vec<(usize, usize)>,
    /// Standalone builds: `(word_offset_in_bytes, target_offset_in_self_bytes)` patched to a block-3 address inside this asset.
    pub inner: Vec<(usize, usize)>,
    /// Standalone builds: `(word_offset_in_bytes, target_asset_index, target_offset_in_target_bytes)` patched to a block-3 address inside another asset.
    pub outer: Vec<(usize, usize, usize)>,
}

/// How a rebuilt asset relates to the original one. Allocation numbers count the asset's own block-3 allocations in stream order.
#[derive(Clone, Debug, Default)]
pub struct Rebuilt {
    /// (old allocation, new allocation): the same thing in both; pointers to the old one (from anywhere) follow it. Old
    /// allocations that are not listed are gone, and nothing may point at them.
    pub pairs: Vec<(usize, usize)>,
    /// (offset of the pointer word in the new bytes, new allocation, byte offset inside it): a pointer written for the new
    /// layout. The word's value in the bytes is only a placeholder (any block-3 looking address).
    pub links: Vec<(usize, usize, usize)>,
    /// (offset of a pointer word, its final value): an address the caller knows will not move (into an earlier, unchanged part of
    /// the zone). Such words are left out of the relocation and written as given.
    pub fixed: Vec<(usize, u32)>,
}

pub struct ZoneBuilder {
    version: u32,
    /// The first 0x28 bytes (block sizes and size are recomputed).
    header: Vec<u8>,
    /// From the string count at 0x28 up to the directory.
    prefix: Vec<u8>,
    original_block_sizes: [u32; 8],
    pub assets: Vec<BuilderAsset>,
    /// Interned script strings for standalone (`new_empty`) builds.
    script_strings: Vec<String>,
    script_string_map: HashMap<String, u16>,
    standalone: bool,
}

/// A finished image.
pub struct Built {
    pub image: Vec<u8>,
    pub block_sizes: [u32; 8],
    /// References the final walk could not resolve; compare with the original zone's count.
    pub dangling: usize,
    /// Words rewritten to a new address.
    pub relocated: usize,
}

struct Block3 {
    /// (address, length, index of the asset in its own zone's list)
    starts: Vec<(u32, usize)>,
    per_asset: HashMap<usize, Vec<usize>>,
}

/// Walks every asset with tracing on; returns the walk's block peaks, the allocations and the alias words.
struct Walked {
    peaks: [usize; 8],
    block3: Block3,
    allocs3_info: Vec<(usize, bool)>,
    aliases: Vec<super::replay::AliasWord>,
    dangling: usize,
    directory_reference: u32,
}

fn walk(zone: &Zone) -> Result<Walked> {
    let mut r = Replay::new(zone).map_err(|f| anyhow::anyhow!("zone prefix: {} at {}", f.what, f.at))?;
    r.enable_tracing();
    for i in 0..zone.assets.len() {
        r.replay_asset(zone, i).map_err(|f| anyhow::anyhow!("asset {i} (type {}): {} at {:#x}", zone.assets[i].asset_type, f.what, f.at))?;
    }
    let mut block3 = Block3 { starts: Vec::new(), per_asset: HashMap::new() };
    for &(asset, address, length) in r.block3_allocations() {
        block3.per_asset.entry(asset).or_default().push(block3.starts.len());
        block3.starts.push((address, length));
    }
    Ok(Walked {
        peaks: r.block_positions(),
        block3,
        allocs3_info: r.block3_allocation_info().to_vec(),
        aliases: r.alias_words(),
        dangling: r.dangling_references().len(),
        directory_reference: r.directory_reference,
    })
}

impl ZoneBuilder {
    /// Creates an empty standalone zone builder for `version` (e.g. [`super::fastfile::VERSION_319`]),
    /// without cloning any stock `base_zone`.
    #[must_use]
    pub fn new_empty(version: u32) -> ZoneBuilder {
        ZoneBuilder {
            version,
            header: vec![0u8; 0x28],
            prefix: Vec::new(),
            original_block_sizes: [0u32; 8],
            assets: Vec::new(),
            script_strings: Vec::new(),
            script_string_map: HashMap::new(),
            standalone: true,
        }
    }

    pub fn from_zone(z: &Zone) -> ZoneBuilder {
        ZoneBuilder {
            version: z.version,
            header: z.data[..0x28].to_vec(),
            prefix: z.data[0x28..z.table_offset].to_vec(),
            original_block_sizes: z.block_sizes,
            assets: z
                .assets
                .iter()
                .enumerate()
                .map(|(i, e)| BuilderAsset {
                    asset_type: e.asset_type,
                    reference: e.reference,
                    bytes: z.data[e.start..e.start + e.extent].to_vec(),
                    origin: Some(i),
                    fresh: false,
                    rebuilt: None,
                    refs: Vec::new(),
                    inner: Vec::new(),
                    outer: Vec::new(),
                })
                .collect(),
            script_strings: Vec::new(),
            script_string_map: HashMap::new(),
            standalone: false,
        }
    }

    /// Returns the target fastfile version of this builder.
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    /// Interns a script string (bone/tag/surface/notetrack name) into the deduplicated
    /// script-string pool of a standalone zone, returning its `u16` index.
    pub fn intern_string(&mut self, s: &str) -> Result<u16> {
        if let Some(&idx) = self.script_string_map.get(s) {
            return Ok(idx);
        }
        let idx = u16::try_from(self.script_strings.len())
            .map_err(|_| anyhow::anyhow!("script string table exceeded 65535 entries"))?;
        self.script_strings.push(s.to_string());
        self.script_string_map.insert(s.to_string(), idx);
        Ok(idx)
    }

    /// Returns all interned script strings in pool order.
    #[must_use]
    pub fn script_strings(&self) -> &[String] {
        &self.script_strings
    }

    /// Appends a standalone asset without cross-asset symbolic links, returning its index.
    pub fn push_asset(&mut self, asset_type: u32, reference: u32, bytes: Vec<u8>) -> usize {
        self.push_linked(asset_type, reference, bytes, Vec::new(), Vec::new(), Vec::new())
    }

    /// Appends a standalone asset with symbolic cross-asset / intra-asset pointer fixups, returning its index.
    pub fn push_linked(
        &mut self,
        asset_type: u32,
        reference: u32,
        bytes: Vec<u8>,
        refs: Vec<(usize, usize)>,
        inner: Vec<(usize, usize)>,
        outer: Vec<(usize, usize, usize)>,
    ) -> usize {
        let idx = self.assets.len();
        self.assets.push(BuilderAsset {
            asset_type,
            reference,
            bytes,
            origin: None,
            fresh: true,
            rebuilt: None,
            refs,
            inner,
            outer,
        });
        idx
    }

    pub fn replace(&mut self, index: usize, bytes: Vec<u8>) {
        let a = &mut self.assets[index];
        a.bytes = bytes;
        a.fresh = true;
    }

    /// Replaces an asset's bytes with an edit that keeps its structure (the same arrays in the same order, only some of them
    /// longer or shorter, such as a text nested in it). The asset stays "not fresh": its own pointers move with whatever it
    /// grew past, and what points into it follows its allocations. `build` refuses the result when the number of block-3
    /// allocations of the asset changed.
    pub fn replace_same_layout(&mut self, index: usize, bytes: Vec<u8>) {
        self.assets[index].bytes = bytes;
    }

    /// Replaces an asset with a rebuilt one (see [`Rebuilt`]): its own pointers must be right for the new layout already,
    /// except the words listed as links, which are filled in once the new addresses are known; pointers into it from other
    /// assets follow the paired allocations.
    pub fn replace_rebuilt(&mut self, index: usize, bytes: Vec<u8>, rebuilt: Rebuilt) {
        let a = &mut self.assets[index];
        a.bytes = bytes;
        a.rebuilt = Some(rebuilt);
    }

    pub fn remove(&mut self, index: usize) {
        self.assets.remove(index);
    }

    pub fn insert(&mut self, at: usize, asset_type: u32, reference: u32, bytes: Vec<u8>) {
        self.assets.insert(
            at,
            BuilderAsset {
                asset_type,
                reference,
                bytes,
                origin: None,
                fresh: true,
                rebuilt: None,
                refs: Vec::new(),
                inner: Vec::new(),
                outer: Vec::new(),
            },
        );
    }

    /// Builds the script-string + asset-directory prefix for standalone zones.
    fn standalone_prefix(&self) -> Vec<u8> {
        let sc = self.script_strings.len() as u32;
        let ac = self.assets.len() as u32;
        let strings_ptr = if sc > 0 { u32::MAX } else { 0 };
        let assets_ptr = if ac > 0 { u32::MAX } else { 0 };
        let text_bytes: usize = self.script_strings.iter().map(|s| s.len() + 1).sum();
        let mut prefix = Vec::with_capacity(16 + (sc as usize) * 4 + text_bytes);
        prefix.extend_from_slice(&sc.to_le_bytes());
        prefix.extend_from_slice(&strings_ptr.to_le_bytes());
        prefix.extend_from_slice(&ac.to_le_bytes());
        prefix.extend_from_slice(&assets_ptr.to_le_bytes());
        for _ in 0..sc {
            prefix.extend_from_slice(&u32::MAX.to_le_bytes());
        }
        for s in &self.script_strings {
            prefix.extend_from_slice(s.as_bytes());
            prefix.push(0);
        }
        prefix
    }

    /// Lays the parts out: header, script strings, directory, asset bytes.
    fn assemble(&self, sizes: [u32; 8]) -> Vec<u8> {
        let mut out = self.header.clone();
        for (i, s) in sizes.iter().enumerate() {
            out[8 + 4 * i..12 + 4 * i].copy_from_slice(&s.to_le_bytes());
        }
        let prefix = if self.standalone {
            self.standalone_prefix()
        } else {
            let mut p = self.prefix.clone();
            p[8..12].copy_from_slice(&(self.assets.len() as u32).to_le_bytes());
            p
        };
        out.extend_from_slice(&prefix);
        let mut offset = out.len() + 16 * self.assets.len() - 0x28;
        for a in &self.assets {
            out.extend_from_slice(&a.asset_type.to_le_bytes());
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            out.extend_from_slice(&a.reference.to_le_bytes());
            out.extend_from_slice(&(a.bytes.len() as u32).to_le_bytes());
            offset += a.bytes.len();
        }
        for a in &self.assets {
            out.extend_from_slice(&a.bytes);
        }
        let size = (out.len() - 0x28) as u32;
        out[0..4].copy_from_slice(&size.to_le_bytes());
        out
    }

    /// Builds a standalone zone image synthesized from [`ZoneBuilder::new_empty`] without a stock base zone.
    ///
    /// Performs a two-pass `Replay` walk:
    /// 1. Lays out the header, interned script strings, directory, and asset payloads with roomy blocks,
    ///    walks every asset with tracing enabled to discover exact block-3 pointer slots and data spans,
    ///    and patches all symbolic `refs`, `inner`, and `outer` links.
    /// 2. Writes exact block sizes into the header and re-walks the finished image to verify exact extents
    ///    and zero footprint drift.
    pub fn build_standalone(&self) -> Result<Built> {
        let roomy = [0x0f00_0000u32; 8];
        let mut image = self.assemble(roomy);
        let first = Zone::from_image(self.version, image.clone())?;
        let walked = walk(&first)?;

        // First 4-byte non-reading block-3 allocation per asset is its INSERT pointer slot.
        let mut slot_of: HashMap<usize, u32> = HashMap::new();
        for (asset_idx, indices) in &walked.block3.per_asset {
            for &k in indices {
                let (addr, len) = walked.block3.starts[k];
                let (_, read) = walked.allocs3_info[k];
                if len == 4 && !read {
                    slot_of.entry(*asset_idx).or_insert(addr);
                    break;
                }
            }
        }

        // Data spans in block 3 sorted by stream offset for inner/outer fixups.
        let mut spans: Vec<(usize, usize, u32)> = walked
            .block3
            .starts
            .iter()
            .zip(&walked.allocs3_info)
            .filter(|&(s, i)| i.1 && s.1 > 0)
            .map(|(&(addr, len), &(stream_at, _))| (stream_at, len, addr))
            .collect();
        spans.sort_by_key(|s| s.0);

        let resolve_span = |stream_off: usize| -> Result<u32> {
            let k = spans.partition_point(|s| s.0 <= stream_off);
            match k.checked_sub(1).and_then(|idx| spans.get(idx)) {
                Some(&(start, len, addr)) if stream_off - start <= len => {
                    Ok(addr + (stream_off - start) as u32)
                }
                _ => bail!("standalone fixup target at stream offset {stream_off:#x} has no block-3 span"),
            }
        };

        let mut relocated = 0usize;
        for (i, a) in self.assets.iter().enumerate() {
            let entry = first.assets[i];
            for &(word_off, target_idx) in &a.refs {
                if word_off + 4 > a.bytes.len() {
                    bail!("asset {i}: ref word offset {word_off:#x} out of bounds");
                }
                let target_addr = match slot_of.get(&target_idx) {
                    Some(&addr) => addr,
                    None => bail!(
                        "asset {i}: references asset {target_idx}, which reserved no block-3 pointer slot (use INSERT)"
                    ),
                };
                let dst = entry.start + word_off;
                image[dst..dst + 4].copy_from_slice(&target_addr.to_le_bytes());
                relocated += 1;
            }
            for &(word_off, inner_off) in &a.inner {
                if word_off + 4 > a.bytes.len() {
                    bail!("asset {i}: inner word offset {word_off:#x} out of bounds");
                }
                let target_addr = resolve_span(entry.start + inner_off)?;
                let dst = entry.start + word_off;
                image[dst..dst + 4].copy_from_slice(&target_addr.to_le_bytes());
                relocated += 1;
            }
            for &(word_off, target_idx, target_off) in &a.outer {
                if word_off + 4 > a.bytes.len() {
                    bail!("asset {i}: outer word offset {word_off:#x} out of bounds");
                }
                let Some(target_entry) = first.assets.get(target_idx) else {
                    bail!("asset {i}: outer target asset {target_idx} out of range");
                };
                let target_addr = resolve_span(target_entry.start + target_off)?;
                let dst = entry.start + word_off;
                image[dst..dst + 4].copy_from_slice(&target_addr.to_le_bytes());
                relocated += 1;
            }
        }

        // Pass 2: record exact block sizes and verify the finished image.
        let mut sizes = [0u32; 8];
        for (b, s) in sizes.iter_mut().enumerate() {
            *s = walked.peaks[b] as u32 + if b == 0 { 16 } else { 0 };
            image[8 + 4 * b..12 + 4 * b].copy_from_slice(&s.to_le_bytes());
        }
        let done = Zone::from_image(self.version, image)?;
        let check = walk(&done)?;
        for b in 0..8 {
            if check.peaks[b] != walked.peaks[b] {
                bail!(
                    "block {b} footprint changed from {} to {} after standalone relocation",
                    walked.peaks[b],
                    check.peaks[b]
                );
            }
        }
        Ok(Built {
            image: done.data,
            block_sizes: sizes,
            dangling: check.dangling,
            relocated,
        })
    }

    /// Builds the image. `original` is the zone this builder was made from (its walk gives the old addresses).
    pub fn build(&self, original: &Zone) -> Result<Built> {
        // pass 1: lay out with the old block sizes plus room, walk it, learn the new footprint
        let mut roomy = self.original_block_sizes;
        for s in roomy.iter_mut() {
            *s = (*s + 0x80_0000).min(0x0fff_ffff);
        }
        let mut image = self.assemble(roomy);
        let first = Zone::from_image(self.version, image.clone())?;
        let old = walk(original)?;
        let new = walk(&first)?;

        // old address -> new address, from the allocations of assets whose bytes were not touched
        let mut pairs: Vec<(u32, usize, u32)> = Vec::new(); // (old start, length, new start)
        for (j, a) in self.assets.iter().enumerate() {
            let (Some(o), false) = (a.origin, a.fresh) else { continue };
            let (Some(olds), Some(news)) = (old.block3.per_asset.get(&o), new.block3.per_asset.get(&j)) else { continue };
            if let Some(r) = &a.rebuilt {
                for &(x, y) in &r.pairs {
                    let (Some(&x), Some(&y)) = (olds.get(x), news.get(y)) else { bail!("asset {j}: allocation pair ({x}, {y}) is out of range ({} before, {} after)", olds.len(), news.len()) };
                    pairs.push((old.block3.starts[x].0, old.block3.starts[x].1, new.block3.starts[y].0));
                }
                continue;
            }
            if olds.len() != news.len() {
                bail!("asset {j}: {} block-3 allocations before, {} after", olds.len(), news.len());
            }
            for (&x, &y) in olds.iter().zip(news) {
                pairs.push((old.block3.starts[x].0, old.block3.starts[x].1, new.block3.starts[y].0));
            }
        }
        pairs.sort_by_key(|p| p.0);
        // old directory slot -> new slot (an asset's own address is a slot in the directory)
        let mut slots: HashMap<u32, u32> = HashMap::new();
        for (j, a) in self.assets.iter().enumerate() {
            if let Some(o) = a.origin {
                slots.insert(old.directory_reference + 16 * o as u32 + 8, new.directory_reference + 16 * j as u32 + 8);
            }
        }
        let first_alloc = old.block3.starts.first().map(|s| s.0).unwrap_or(u32::MAX);
        let fresh: Vec<bool> = self.assets.iter().map(|a| a.fresh).collect();
        let mut relocated = 0usize;
        let mut lost = Vec::new();
        // pointer words of rebuilt assets that are links (written below) and are not relocated like the others
        let mut link_words: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for (j, a) in self.assets.iter().enumerate() {
            if let (Some(r), Some(entry)) = (&a.rebuilt, first.assets.get(j)) {
                link_words.extend(r.links.iter().map(|l| entry.start + l.0));
                link_words.extend(r.fixed.iter().map(|f| entry.start + f.0));
            }
        }
        for w in &new.aliases {
            if fresh.get(w.asset).copied().unwrap_or(true) || link_words.contains(&w.at) {
                continue;
            }
            let v = w.value;
            let target = if let Some(n) = slots.get(&v) {
                *n
            } else if v < first_alloc && v >= old.directory_reference && v < old.directory_reference + 16 * original.assets.len() as u32 {
                lost.push((w.asset, v));
                continue;
            } else if v < first_alloc {
                v // script strings sit in front of everything that can change
            } else {
                let k = pairs.partition_point(|p| p.0 <= v);
                match k.checked_sub(1).map(|k| pairs[k]) {
                    Some((start, len, to)) if (v - start) as usize <= len => to + (v - start),
                    _ => {
                        lost.push((w.asset, v));
                        continue;
                    }
                }
            };
            if target != v {
                image[w.at..w.at + 4].copy_from_slice(&target.to_le_bytes());
                relocated += 1;
            }
        }
        if !lost.is_empty() {
            bail!("{} references point at memory that no longer exists, e.g. asset {} -> {:#x}", lost.len(), lost[0].0, lost[0].1);
        }
        // the pointers a rebuilt asset got for its new allocations
        for (j, a) in self.assets.iter().enumerate() {
            let (Some(r), Some(entry)) = (&a.rebuilt, first.assets.get(j)) else { continue };
            let Some(news) = new.block3.per_asset.get(&j) else { continue };
            for &(word, value) in &r.fixed {
                image[entry.start + word..entry.start + word + 4].copy_from_slice(&value.to_le_bytes());
            }
            for &(word, alloc, offset) in &r.links {
                let Some(&k) = news.get(alloc) else { bail!("asset {j}: link to allocation {alloc}, which does not exist ({} allocations)", news.len()) };
                let target = new.block3.starts[k].0 + offset as u32;
                image[entry.start + word..entry.start + word + 4].copy_from_slice(&target.to_le_bytes());
                relocated += 1;
            }
        }

        // pass 2: record the real sizes and check the finished image
        // a few zones declare more room than the walk uses (a type-42 record whose tail is not decoded): keep that margin
        let mut sizes = [0u32; 8];
        for (b, s) in sizes.iter_mut().enumerate() {
            let own = old.peaks[b] as u32 + if b == 0 { 16 } else { 0 };
            let slack = self.original_block_sizes[b].saturating_sub(own);
            *s = new.peaks[b] as u32 + if b == 0 { 16 } else { 0 } + slack;
        }
        for (i, s) in sizes.iter().enumerate() {
            image[8 + 4 * i..12 + 4 * i].copy_from_slice(&s.to_le_bytes());
        }
        let done = Zone::from_image(self.version, image)?;
        let check = walk(&done)?;
        for b in 0..8 {
            if check.peaks[b] != new.peaks[b] {
                bail!("block {b} footprint changed from {} to {} after relocation", new.peaks[b], check.peaks[b]);
            }
        }
        Ok(Built { image: done.data, block_sizes: sizes, dangling: check.dangling, relocated })
    }
}

/// How many references the zone's own walk could not resolve (the baseline for `Built::dangling`).
pub fn baseline_dangling(zone: &Zone) -> Result<usize> {
    Ok(walk(zone)?.dangling)
}

/// The assets of an image as plain entries (for callers that only want the directory).
pub fn directory(image: &[u8], version: u32) -> Result<Vec<AssetEntry>> {
    let _ = u32_at(image, 0);
    Ok(Zone::from_image(version, image.to_vec())?.assets)
}
