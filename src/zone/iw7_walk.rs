//! 64-bit zone stream walker for Call of Duty: Infinite Warfare (`iw7`, fastfile version 1619).
//!
//! Follows the game's 10-block memory model (`TEMP`, `TEMP_PRELOAD`, `TEMP_POSTLOAD`,
//! `IMAGE_STREAM`, `SHARED_STREAM`, `CALLBACK`, `RUNTIME`, `UNK7`, `VIRTUAL`, `SCRIPT`)
//! and 64-bit pointer encoding:
//! - `0`: null
//! - `0xFFFF_FFFF_FFFF_FFFF` (`-1`) or `0xFFFF_FFFF_FFFF_FFFE` (`-2`): inline data follows
//! - `0xFFFF_FFFF_FFFF_FFFD` (`-3`): inline + insert a reusable 8-byte slot in `BLOCK_VIRTUAL`
//! - anything else: untagged alias pointer `(block << 32) | (offset + 1)` with
//!   `block = (v >> 32) & 0xF` and `offset = (v & 0xFFFF_FFFF) - 1`.
//!
//! Special IW7 `zone_layout` rules (verified against `zonetool.exe` `zone_layout` at `0x142370300`):
//! - `pop_aligned_block = Some(BLOCK_TEMP_PRELOAD)` with `pop_alignment = 15` (16-byte align on pop)
//! - `end_anchored_block = Some(BLOCK_VIRTUAL)`: alias pointers targeting `BLOCK_VIRTUAL` are
//!   anchored to `declared_block_sizes[BLOCK_VIRTUAL] - final_off[BLOCK_VIRTUAL]`!

use super::iw7::{XStreamFile, Zone};
use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::Path;

pub const INLINE_1: u64 = 0xFFFF_FFFF_FFFF_FFFF;
pub const INLINE_2: u64 = 0xFFFF_FFFF_FFFF_FFFE;
pub const INSERT: u64 = 0xFFFF_FFFF_FFFF_FFFD;

pub const BLOCK_TEMP: usize = 0;
pub const BLOCK_TEMP_PRELOAD: usize = 1;
pub const BLOCK_TEMP_POSTLOAD: usize = 2;
pub const BLOCK_IMAGE_STREAM: usize = 3;
pub const BLOCK_SHARED_STREAM: usize = 4;
pub const BLOCK_CALLBACK: usize = 5;
pub const BLOCK_RUNTIME: usize = 6;
pub const BLOCK_UNK7: usize = 7;
pub const BLOCK_VIRTUAL: usize = 8;
pub const BLOCK_SCRIPT: usize = 9;
pub const BLOCK_COUNT: usize = 10;

// IW7 XAssetType IDs (80 asset types)
pub const ASSET_PHYSICSLIBRARY: u32 = 0;
pub const ASSET_PHYSICS_SFX_EVENT: u32 = 1;
pub const ASSET_PHYSICS_VFX_EVENT: u32 = 2;
pub const ASSET_PHYSICSASSET: u32 = 3;
pub const ASSET_PHYSICS_FX_PIPELINE: u32 = 4;
pub const ASSET_PHYSICS_FX_SHAPE: u32 = 5;
pub const ASSET_XANIMPARTS: u32 = 6;
pub const ASSET_XMODEL_SURFS: u32 = 7;
pub const ASSET_XMODEL: u32 = 8;
pub const ASSET_MAYHEM: u32 = 9;
pub const ASSET_MATERIAL: u32 = 10;
pub const ASSET_COMPUTESHADER: u32 = 11;
pub const ASSET_VERTEXSHADER: u32 = 12;
pub const ASSET_HULLSHADER: u32 = 13;
pub const ASSET_DOMAINSHADER: u32 = 14;
pub const ASSET_PIXELSHADER: u32 = 15;
pub const ASSET_VERTEXDECL: u32 = 16;
pub const ASSET_TECHNIQUE_SET: u32 = 17;
pub const ASSET_IMAGE: u32 = 18;
pub const ASSET_SOUND_GLOBALS: u32 = 19;
pub const ASSET_SOUND_BANK: u32 = 20;
pub const ASSET_SOUND_BANK_TRANSIENT: u32 = 21;
pub const ASSET_CLIPMAP: u32 = 22;
pub const ASSET_COMWORLD: u32 = 23;
pub const ASSET_GLASSWORLD: u32 = 24;
pub const ASSET_PATHDATA: u32 = 25;
pub const ASSET_NAVMESH: u32 = 26;
pub const ASSET_MAP_ENTS: u32 = 27;
pub const ASSET_FXWORLD: u32 = 28;
pub const ASSET_GFXWORLD: u32 = 29;
pub const ASSET_GFXWORLD_TRANSIENT_ZONE: u32 = 30;
pub const ASSET_IESPROFILE: u32 = 31;
pub const ASSET_LIGHT_DEF: u32 = 32;
pub const ASSET_UI_MAP: u32 = 33;
pub const ASSET_ANIMCLASS: u32 = 34;
pub const ASSET_PLAYERANIM: u32 = 35;
pub const ASSET_GESTURE: u32 = 36;
pub const ASSET_LOCALIZE_ENTRY: u32 = 37;
pub const ASSET_ATTACHMENT: u32 = 38;
pub const ASSET_WEAPON: u32 = 39;
pub const ASSET_VFX: u32 = 40;
pub const ASSET_FX: u32 = 41;
pub const ASSET_IMPACT_FX: u32 = 42;
pub const ASSET_SURFACE_FX: u32 = 43;
pub const ASSET_RAWFILE: u32 = 48;
pub const ASSET_SCRIPTFILE: u32 = 49;
pub const ASSET_STRINGTABLE: u32 = 50;
pub const ASSET_LEADERBOARD: u32 = 51;
pub const ASSET_VIRTUAL_LEADERBOARD: u32 = 52;
pub const ASSET_DDL: u32 = 54;
pub const ASSET_TRACER: u32 = 55;
pub const ASSET_VEHICLE: u32 = 56;
pub const ASSET_NET_CONST_STRINGS: u32 = 58;
pub const ASSET_LUA_FILE: u32 = 59;
pub const ASSET_SCRIPTABLE: u32 = 60;
pub const ASSET_EQUIPMENT_SND_TABLE: u32 = 61;
pub const ASSET_VECTORFIELD: u32 = 62;
pub const ASSET_PARTICLE_SIM_ANIMATION: u32 = 63;
pub const ASSET_STREAMING_INFO: u32 = 64;
pub const ASSET_LASER: u32 = 65;
pub const ASSET_TTF: u32 = 66;
pub const ASSET_SUIT: u32 = 67;
pub const ASSET_SUITANIMPACKAGE: u32 = 68;
pub const ASSET_SPACESHIPTARGET: u32 = 69;
pub const ASSET_RUMBLE: u32 = 70;
pub const ASSET_RUMBLE_GRAPH: u32 = 71;
pub const ASSET_ANIM_PACKAGE: u32 = 72;
pub const ASSET_SFX_PACKAGE: u32 = 73;
pub const ASSET_VFX_PACKAGE: u32 = 74;
pub const ASSET_BEHAVIOR_TREE: u32 = 75;
pub const ASSET_XANIM_PROCEDURALBONES: u32 = 77;
pub const ASSET_RETICLE: u32 = 78;
pub const ASSET_GFXLIGHTMAP: u32 = 79;

pub fn asset_type_name(ty: u32) -> &'static str {
    match ty {
        0 => "physicslibrary",
        1 => "physicssfxevent",
        2 => "physicsvfxevent",
        3 => "physicsasset",
        4 => "physicsfxpipeline",
        5 => "physicsfxshape",
        6 => "xanimparts",
        7 => "xmodelsurfs",
        8 => "xmodel",
        9 => "mayhem",
        10 => "material",
        11 => "computeshader",
        12 => "vertexshader",
        13 => "hullshader",
        14 => "domainshader",
        15 => "pixelshader",
        16 => "vertexdecl",
        17 => "techset",
        18 => "image",
        19 => "soundglobals",
        20 => "soundbank",
        21 => "soundbanktransient",
        22 => "clipmap",
        23 => "comworld",
        24 => "glassworld",
        25 => "pathdata",
        26 => "navmesh",
        27 => "mapents",
        28 => "fxworld",
        29 => "gfxworld",
        30 => "gfxworldtr",
        31 => "iesprofile",
        32 => "lightdef",
        33 => "uimap",
        34 => "animclass",
        35 => "playeranim",
        36 => "gesture",
        37 => "localize",
        38 => "attachment",
        39 => "weapon",
        40 => "vfx",
        41 => "fx",
        42 => "impactfx",
        43 => "surfacefx",
        44 => "aitype",
        45 => "mptype",
        46 => "character",
        47 => "xmodelalias",
        48 => "rawfile",
        49 => "scriptfile",
        50 => "stringtable",
        51 => "leaderboard",
        52 => "virtualleaderboard",
        53 => "structureddatadef",
        54 => "ddl",
        55 => "tracer",
        56 => "vehicle",
        57 => "addonmapents",
        58 => "netconststrings",
        59 => "luafile",
        60 => "scriptable",
        61 => "equipmentsndtable",
        62 => "vectorfield",
        63 => "particlesimanimation",
        64 => "streaminginfo",
        65 => "laser",
        66 => "ttf",
        67 => "suit",
        68 => "suitanimpackage",
        69 => "spaceshiptarget",
        70 => "rumble",
        71 => "rumblegraph",
        72 => "animpackage",
        73 => "sfxpackage",
        74 => "vfxpackage",
        75 => "behaviortree",
        76 => "xanimarchetype",
        77 => "proceduralbones",
        78 => "reticle",
        79 => "gfxlightmap",
        _ => "unknown",
    }
}

/// Exact header struct size for every IW7 `XAssetType` (from `zonetool.exe` table `0x1413611e0`).
fn asset_header_size(ty: u32) -> Option<usize> {
    Some(match ty {
        0 => 0x18,
        1 => 0x20,
        2 => 0x20,
        3 => 0x50,
        4 => 0x20,
        5 => 0x18,
        6 => 0x88,
        7 => 0x38,
        8 => 0x2e0,
        9 => 0x50,
        10 => 0x118,
        11..=15 => 0x28,
        16 => 0x8e8,
        17 => 0x38,
        18 => 0x70,
        19 => 0xd0,
        20 => 0x160,
        22 => 0x180,
        23 => 0x68,
        24 => 0x10,
        25 => 0x90,
        26 => 0x90,
        27 => 0x340,
        28 => 0xb0,
        29 => 0x11a8,
        30 => 0x50,
        32 => 0x28,
        34 => 0x58,
        35 => 0xb0,
        36 => 0xa8,
        37 => 0x10,
        38 => 0x218,
        39 => 0x138,
        40 => 0x80,
        41 => 0x40,
        42 => 0x10,
        43 => 0x10,
        48 => 0x18,
        49 => 0x28,
        50 => 0x18,
        51 => 0x38,
        52 => 0x30,
        54 => 0x10,
        55 => 0x80,
        56 => 0xa90,
        58 => 0x20,
        59 => 0x18,
        60 => 0x70,
        61 => 0x70,
        62 => 0x30,
        63 => 0x78,
        64 => 0xc0,
        65 => 0xb8,
        66 => 0x20,
        67 => 0x2c0,
        68 => 0xf08,
        69 => 0x88,
        70 => 0x28,
        71 => 0x90,
        72 => 0x40,
        73 => 0x38,
        74 => 0x10,
        75 => 0x18,
        77 => 0x50,
        78 => 0x20,
        79 => 0x20,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Addr(pub u64);

impl Addr {
    pub const NULL: Addr = Addr(0);

    pub fn new(block: usize, offset: usize) -> Self {
        Self(((block as u64) << 32) | ((offset as u32).wrapping_add(1) as u64))
    }

    pub fn is_null(self) -> bool {
        self.0 == 0
    }

    pub fn canonical(self) -> Self {
        Self(self.0 & 0x0000_000F_FFFF_FFFF)
    }

    pub fn block(self) -> usize {
        ((self.0 >> 32) & 0xF) as usize
    }

    pub fn offset(self) -> usize {
        (self.0 as u32).wrapping_sub(1) as usize
    }

    pub fn add(self, delta: usize) -> Self {
        Self::new(self.block(), self.offset().wrapping_add(delta))
    }
}

#[inline]
fn is_inline(raw: u64) -> bool {
    raw == INLINE_1 || raw == INLINE_2 || raw == INSERT
}

#[inline]
fn is_alias(raw: u64) -> bool {
    raw != 0 && !is_inline(raw)
}

#[derive(Clone, Debug)]
pub struct WalkedAsset {
    pub id: u32,
    pub index: usize,
    pub ty: u32,
    pub name: String,
    pub reference: bool,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct WalkFailure {
    pub asset_index: usize,
    pub ty: u32,
    pub offset: usize,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct WalkReport {
    pub assets_total: usize,
    pub assets_walked: usize,
    pub consumed: usize,
    pub image_len: usize,
    pub exact: bool,
    pub block_offs: [usize; BLOCK_COUNT],
    pub virtual_data_start: usize,
    pub failure: Option<WalkFailure>,
    pub assets: Vec<WalkedAsset>,
}

/// Read-only view over the 10 loaded memory blocks passed to asset hooks during [`walk_with`].
pub struct View<'a> {
    img: &'a [u8],
    shared_blobs: &'a [Vec<u8>],
    mem: &'a [Vec<u8>; BLOCK_COUNT],
    script_strings: &'a [Option<String>],
    slot_to_asset: &'a HashMap<u64, u32>,
    hdr_to_asset: &'a HashMap<u64, u32>,
    image_streams: &'a HashMap<u32, [XStreamFile; 4]>,
    inline_image_pixels: &'a HashMap<u32, (Option<usize>, usize, usize)>,
}

impl<'a> View<'a> {
    fn resolve_offset(&self, addr: Addr) -> Option<(usize, usize)> {
        if addr.is_null() {
            return None;
        }
        let b = addr.block();
        let o = addr.offset();
        Some((b, o))
    }

    pub fn bytes(&self, addr: Addr, n: usize) -> Option<&'a [u8]> {
        let (b, o) = self.resolve_offset(addr)?;
        let buf = self.mem.get(b)?;
        buf.get(o..o.checked_add(n)?)
    }

    pub fn u8(&self, addr: Addr) -> Option<u8> {
        self.bytes(addr, 1).map(|b| b[0])
    }

    pub fn u16(&self, addr: Addr) -> Option<u16> {
        let b = self.bytes(addr, 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn u32(&self, addr: Addr) -> Option<u32> {
        let b = self.bytes(addr, 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&self, addr: Addr) -> Option<i32> {
        self.u32(addr).map(|v| v as i32)
    }

    pub fn u64(&self, addr: Addr) -> Option<u64> {
        let b = self.bytes(addr, 8)?;
        Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    pub fn f32(&self, addr: Addr) -> Option<f32> {
        self.u32(addr).map(f32::from_bits)
    }

    pub fn ptr(&self, addr: Addr) -> Option<Addr> {
        self.u64(addr).map(Addr)
    }

    pub fn cstr(&self, addr: Addr) -> Option<String> {
        let (b, o) = self.resolve_offset(addr)?;
        let buf = self.mem.get(b)?;
        let rest = buf.get(o..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    pub fn script_strings(&self) -> &'a [Option<String>] {
        self.script_strings
    }

    pub fn asset_id_at_slot(&self, slot: Addr) -> Option<u32> {
        self.slot_to_asset.get(&slot.0).copied().or_else(|| {
            let target = self.ptr(slot)?;
            self.hdr_to_asset.get(&target.0).copied()
        })
    }

    pub fn asset_id_for_hdr(&self, hdr: Addr) -> Option<u32> {
        self.hdr_to_asset.get(&hdr.0).copied()
    }

    pub fn image_streams(&self, asset_id: u32) -> Option<&'a [XStreamFile; 4]> {
        self.image_streams.get(&asset_id)
    }

    pub fn inline_image_pixels(&self, asset_id: u32) -> Option<&'a [u8]> {
        let &(blob_idx, start, len) = self.inline_image_pixels.get(&asset_id)?;
        let src: &'a [u8] = match blob_idx {
            Some(i) => self.shared_blobs.get(i)?.as_slice(),
            None => self.img,
        };
        src.get(start..start.checked_add(len)?)
    }
}

pub type AssetHook<'a> = &'a mut dyn FnMut(&View<'_>, u32, Addr, u32);

struct Walker<'a, 'h> {
    main_img: &'a [u8],
    shared_blobs: &'a [Vec<u8>],
    cur_shared_blob: Option<usize>,
    img: &'a [u8],
    pos: usize,
    mem: [Vec<u8>; BLOCK_COUNT],
    off: [usize; BLOCK_COUNT],
    base: [usize; BLOCK_COUNT],
    cur: usize,
    /// Stack of `(prev_block, temp_saved_off)`.
    stack: Vec<(usize, usize)>,
    script_strings: Vec<Option<String>>,
    /// Map from `Addr.0` (0-based in block) to asset ID.
    slot_to_asset: HashMap<u64, u32>,
    hdr_to_asset: HashMap<u64, u32>,
    /// Deferred alias pointers into `BLOCK_VIRTUAL`: `(ptr_field_addr, raw_offset, deref_slot)`.
    deferred_virtual: Vec<(Addr, usize, bool)>,
    /// Streamed image descriptors from the fastfile header (`4` per streamed `GfxImage`).
    header_image_streams: &'a [XStreamFile],
    image_stream_cursor: usize,
    image_streams: HashMap<u32, [XStreamFile; 4]>,
    inline_image_pixels: HashMap<u32, (Option<usize>, usize, usize)>,
    /// Current asset ID while reading inline image pixel bytes.
    cur_asset_id: u32,
    next_asset_id: u32,
    assets: Vec<WalkedAsset>,
    top_index: usize,
    hook: Option<AssetHook<'h>>,
    known_virtual_start: Option<usize>,
    virtual_data_start: usize,
}

impl<'a, 'h> Walker<'a, 'h> {
    fn new(
        img: &'a [u8],
        shared_blobs: &'a [Vec<u8>],
        header_image_streams: &'a [XStreamFile],
        known_virtual_start: Option<usize>,
        hook: Option<AssetHook<'h>>,
    ) -> Self {
        Self {
            main_img: img,
            shared_blobs,
            cur_shared_blob: None,
            img,
            pos: 0,
            mem: std::array::from_fn(|_| Vec::new()),
            off: [0; BLOCK_COUNT],
            base: [0; BLOCK_COUNT],
            cur: BLOCK_VIRTUAL,
            stack: Vec::new(),
            script_strings: Vec::new(),
            slot_to_asset: HashMap::new(),
            hdr_to_asset: HashMap::new(),
            deferred_virtual: Vec::new(),
            header_image_streams,
            image_stream_cursor: 0,
            image_streams: HashMap::new(),
            inline_image_pixels: HashMap::new(),
            cur_asset_id: 0,
            next_asset_id: 1,
            assets: Vec::new(),
            top_index: 0,
            hook,
            known_virtual_start,
            virtual_data_start: known_virtual_start.unwrap_or(0),
        }
    }

    fn push_stream(&mut self, block: usize) {
        let saved_temp = if block == BLOCK_TEMP { self.off[BLOCK_TEMP] } else { 0 };
        self.stack.push((self.cur, saved_temp));
        self.cur = block;
    }

    fn pop_stream(&mut self) {
        if let Some((prev, saved_temp)) = self.stack.pop() {
            if self.cur == BLOCK_TEMP {
                self.off[BLOCK_TEMP] = saved_temp;
                self.mem[BLOCK_TEMP].truncate(saved_temp);
            } else if self.cur == BLOCK_TEMP_PRELOAD {
                // IW7 `pop_aligned_block = Some(BLOCK_TEMP_PRELOAD)` with `pop_alignment = 15`.
                self.align(15);
            }
            self.cur = prev;
        }
    }

    fn align(&mut self, mask: usize) {
        let b = self.cur;
        let o = ((self.off[b] + self.base[b] + mask) & !mask) - self.base[b];
        self.off[b] = o;
        if self.mem[b].len() < o {
            self.mem[b].resize(o, 0);
        }
    }

    /// Reads `n` raw bytes directly from the stream without advancing any block.
    fn read_raw(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| anyhow::anyhow!("stream offset overflow"))?;
        if end > self.img.len() {
            bail!("unexpected EOF reading {n} raw bytes at {:#x} (len {:#x})", self.pos, self.img.len());
        }
        let s = &self.img[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_bytes(&mut self, n: usize) -> Result<Addr> {
        let b = self.cur;
        let o = self.off[b];
        if b == BLOCK_RUNTIME {
            // Runtime block is zero-initialized memory: advances block offset without consuming stream bytes.
            let new_end = o
                .checked_add(n)
                .ok_or_else(|| anyhow::anyhow!("runtime block offset overflow"))?;
            if self.mem[b].len() < new_end {
                self.mem[b].resize(new_end, 0);
            } else {
                self.mem[b][o..new_end].fill(0);
            }
            self.off[b] = new_end;
            return Ok(Addr::new(b, o));
        }
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| anyhow::anyhow!("stream offset overflow"))?;
        if end > self.img.len() {
            bail!(
                "unexpected EOF reading {n} bytes into block {} at stream {:#x} (len {:#x})",
                self.cur,
                self.pos,
                self.img.len()
            );
        }
        let slice = &self.img[self.pos..end];
        self.pos = end;
        if self.mem[b].len() < o {
            self.mem[b].resize(o, 0);
        }
        if self.mem[b].len() == o {
            self.mem[b].extend_from_slice(slice);
        } else {
            let new_end = o + n;
            if self.mem[b].len() < new_end {
                self.mem[b].resize(new_end, 0);
            }
            self.mem[b][o..new_end].copy_from_slice(slice);
        }
        self.off[b] = o + n;
        Ok(Addr::new(b, o))
    }

    /// Allocates an 8-byte pointer slot in `BLOCK_VIRTUAL` (aligned to 8 bytes).
    fn insert_pointer(&mut self) -> Addr {
        self.push_stream(BLOCK_VIRTUAL);
        self.align(7);
        let o = self.off[BLOCK_VIRTUAL];
        self.off[BLOCK_VIRTUAL] = o + 8;
        if self.mem[BLOCK_VIRTUAL].len() < o + 8 {
            self.mem[BLOCK_VIRTUAL].resize(o + 8, 0);
        }
        self.pop_stream();
        Addr::new(BLOCK_VIRTUAL, o)
    }

    fn write_u64(&mut self, addr: Addr, val: u64) {
        if addr.is_null() {
            return;
        }
        let b = addr.block();
        let o = addr.offset();
        if self.mem[b].len() < o + 8 {
            self.mem[b].resize(o + 8, 0);
        }
        self.mem[b][o..o + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn u8(&self, addr: Addr) -> u8 {
        self.mem[addr.block()][addr.offset()]
    }

    fn u16(&self, addr: Addr) -> u16 {
        let o = addr.offset();
        let b = &self.mem[addr.block()];
        u16::from_le_bytes([b[o], b[o + 1]])
    }

    fn u32(&self, addr: Addr) -> u32 {
        let o = addr.offset();
        let b = &self.mem[addr.block()];
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    }

    fn i32(&self, addr: Addr) -> i32 {
        self.u32(addr) as i32
    }

    fn u64(&self, addr: Addr) -> u64 {
        let o = addr.offset();
        let b = &self.mem[addr.block()];
        u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
    }

    fn cstr(&self, addr: Addr) -> String {
        if addr.is_null() {
            return String::new();
        }
        let b = addr.block();
        if b >= BLOCK_COUNT {
            return String::new();
        }
        let o = addr.offset();
        let Some(rest) = self.mem[b].get(o..) else {
            return String::new();
        };
        let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
        String::from_utf8_lossy(&rest[..end]).into_owned()
    }

    fn resolve_alias(&mut self, field_addr: Addr, raw: u64, deref_slot: bool) -> Addr {
        let mut a = Addr(raw).canonical();
        if a.block() == BLOCK_VIRTUAL {
            if let Some(vstart) = self.known_virtual_start {
                if let Some(actual_off) = a.offset().checked_sub(vstart) {
                    a = Addr::new(BLOCK_VIRTUAL, actual_off);
                } else {
                    self.write_u64(field_addr, 0);
                    return Addr::NULL;
                }
            } else {
                self.deferred_virtual.push((field_addr, a.offset(), deref_slot));
                self.write_u64(field_addr, a.0);
                return a;
            }
        }
        let resolved = if deref_slot && a.block() < BLOCK_COUNT && a.offset() + 8 <= self.mem[a.block()].len() {
            let target = Addr(self.u64(a));
            if let Some(&aid) = self.slot_to_asset.get(&a.0).or_else(|| self.hdr_to_asset.get(&target.0)) {
                self.slot_to_asset.insert(field_addr.0, aid);
            }
            target
        } else {
            a
        };
        self.write_u64(field_addr, resolved.0);
        resolved
    }

    /// Reads a NUL-terminated C string pointer field at `field_addr`.
    fn read_string(&mut self, field_addr: Addr) -> Result<Addr> {
        let raw = self.u64(field_addr);
        if raw == 0 {
            return Ok(Addr::NULL);
        }
        if is_alias(raw) {
            return Ok(self.resolve_alias(field_addr, raw, false));
        }
        let slot = if raw == INSERT {
            Some(self.insert_pointer())
        } else {
            None
        };
        let rest = self
            .img
            .get(self.pos..)
            .ok_or_else(|| anyhow::anyhow!("EOF before string at {:#x}", self.pos))?;
        let nul = rest
            .iter()
            .position(|&c| c == 0)
            .ok_or_else(|| anyhow::anyhow!("unterminated string at {:#x}", self.pos))?;
        let addr = self.read_bytes(nul + 1)?;
        self.write_u64(field_addr, addr.0);
        if let Some(s) = slot {
            self.write_u64(s, addr.0);
        }
        Ok(addr)
    }

    /// Reads an array pointer field at `field_addr` (`count` items of `elem_size` bytes, aligned to `align_mask`).
    /// Returns `Some(base_addr)` ONLY when data was read inline (never for null or alias pointers).
    fn read_array(
        &mut self,
        field_addr: Addr,
        count: usize,
        elem_size: usize,
        align_mask: usize,
    ) -> Result<Option<Addr>> {
        let raw = self.u64(field_addr);
        if raw == 0 {
            return Ok(None);
        }
        if is_alias(raw) {
            self.resolve_alias(field_addr, raw, false);
            return Ok(None);
        }
        self.align(align_mask);
        let slot = if raw == INSERT {
            Some(self.insert_pointer())
        } else {
            None
        };
        let bytes = count
            .checked_mul(elem_size)
            .ok_or_else(|| anyhow::anyhow!("array byte size overflow ({count} * {elem_size})"))?;
        let addr = self.read_bytes(bytes)?;
        self.write_u64(field_addr, addr.0);
        if let Some(s) = slot {
            self.write_u64(s, addr.0);
        }
        Ok(Some(addr))
    }

    fn read_single(&mut self, field_addr: Addr, size: usize, align_mask: usize) -> Result<Option<Addr>> {
        self.read_array(field_addr, 1, size, align_mask)
    }

    fn read_string_array(&mut self, field_addr: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(field_addr, count, 8, 7)? {
            for i in 0..count {
                self.read_string(arr.add(i * 8))?;
            }
        }
        Ok(())
    }

    fn read_asset_pointer_array(&mut self, field_addr: Addr, count: usize, ty: u32) -> Result<()> {
        if let Some(arr) = self.read_array(field_addr, count, 8, 7)? {
            for i in 0..count {
                self.read_asset_pointer(ty, arr.add(i * 8))?;
            }
        }
        Ok(())
    }

    /// Reads an IW7 `FxCombinedDef` (16 bytes: `{ union { ParticleSystemDef*, FxEffectDef* }, u8 type }`).
    /// When `type == 1` (`+0x08`), reads `ASSET_VFX (40)`, otherwise `ASSET_FX (41)`.
    fn read_fx_combined(&mut self, addr: Addr) -> Result<()> {
        let fx_type = self.u8(addr.add(8));
        let asset_ty = if fx_type == 1 { ASSET_VFX } else { ASSET_FX };
        self.read_asset_pointer(asset_ty, addr)
    }

    fn read_asset_pointer(&mut self, ty: u32, ptr_field: Addr) -> Result<()> {
        self.push_stream(BLOCK_TEMP);
        let raw = self.u64(ptr_field);
        if raw == 0 {
            self.pop_stream();
            return Ok(());
        }
        if is_alias(raw) {
            self.resolve_alias(ptr_field, raw, true);
            self.pop_stream();
            return Ok(());
        }
        self.align(3);
        let slot = if raw == INSERT {
            Some(self.insert_pointer())
        } else {
            None
        };
        let Some(hdr_sz) = asset_header_size(ty) else {
            bail!("unsupported IW7 asset type {ty} ({})", asset_type_name(ty));
        };
        let start = self.pos;
        let hdr = self.read_bytes(hdr_sz)?;
        let asset_id = self.next_asset_id;
        self.next_asset_id += 1;
        let prev_asset_id = self.cur_asset_id;
        self.cur_asset_id = asset_id;

        self.read_asset_body(ty, hdr)?;

        self.cur_asset_id = prev_asset_id;
        let end = self.pos;

        // Extract asset name (name pointer is at +0x00 on every IW7 asset except GfxImage +0x68 and LocalizeEntry +0x08).
        let name_field_off = match ty {
            ASSET_IMAGE => 0x68,
            ASSET_LOCALIZE_ENTRY => 0x08,
            _ => 0x00,
        };
        let name_ptr = Addr(self.u64(hdr.add(name_field_off)));
        let name_raw = if !name_ptr.is_null() && name_ptr.block() < BLOCK_COUNT {
            self.cstr(name_ptr)
        } else {
            String::new()
        };
        let is_stub = name_raw.starts_with(',');
        let clean_name = name_raw.strip_prefix(',').unwrap_or(&name_raw).to_string();

        // Register 4 XStreamFile records for every non-stub streamed GfxImage (matches sub_1408ad0d8).
        if ty == ASSET_IMAGE && !is_stub && self.u8(hdr.add(0x39)) != 0 {
            if self.image_stream_cursor + 4 <= self.header_image_streams.len() {
                let s = &self.header_image_streams[self.image_stream_cursor..self.image_stream_cursor + 4];
                self.image_streams.insert(asset_id, [s[0], s[1], s[2], s[3]]);
                self.image_stream_cursor += 4;
            }
        }

        self.write_u64(ptr_field, hdr.0);
        self.slot_to_asset.insert(ptr_field.0, asset_id);
        if let Some(s) = slot {
            self.write_u64(s, hdr.0);
            self.slot_to_asset.insert(s.0, asset_id);
        }
        self.hdr_to_asset.insert(hdr.0, asset_id);

        if let Some(hook) = self.hook.as_deref_mut() {
            let view = View {
                img: self.main_img,
                shared_blobs: self.shared_blobs,
                mem: &self.mem,
                script_strings: &self.script_strings,
                slot_to_asset: &self.slot_to_asset,
                hdr_to_asset: &self.hdr_to_asset,
                image_streams: &self.image_streams,
                inline_image_pixels: &self.inline_image_pixels,
            };
            hook(&view, ty, hdr, asset_id);
        }

        self.assets.push(WalkedAsset {
            id: asset_id,
            index: self.top_index,
            ty,
            name: clean_name,
            reference: is_stub,
            start,
            end,
        });

        self.pop_stream();
        Ok(())
    }

    fn read_asset_body(&mut self, ty: u32, hdr: Addr) -> Result<()> {
        match ty {
            ASSET_PHYSICSLIBRARY => self.read_physics_library(hdr),
            ASSET_PHYSICS_SFX_EVENT => self.read_physics_sfx_event(hdr),
            ASSET_PHYSICS_VFX_EVENT => self.read_physics_vfx_event(hdr),
            ASSET_PHYSICSASSET => self.read_physics_asset(hdr),
            ASSET_PHYSICS_FX_PIPELINE => self.read_physics_fx_pipeline(hdr),
            ASSET_PHYSICS_FX_SHAPE => self.read_physics_fx_shape(hdr),
            ASSET_XANIMPARTS => self.read_xanim_parts(hdr),
            ASSET_XMODEL_SURFS => self.read_xmodel_surfs(hdr),
            ASSET_XMODEL => self.read_xmodel(hdr),
            ASSET_MAYHEM => self.read_mayhem(hdr),
            ASSET_MATERIAL => self.read_material(hdr),
            ASSET_COMPUTESHADER | ASSET_HULLSHADER | ASSET_DOMAINSHADER | ASSET_PIXELSHADER => {
                self.read_shader_temp_code(hdr)
            }
            ASSET_VERTEXSHADER => self.read_vertex_shader(hdr),
            ASSET_VERTEXDECL => self.read_vertex_decl(hdr),
            ASSET_TECHNIQUE_SET => self.read_techset(hdr),
            ASSET_IMAGE => self.read_gfx_image(hdr),
            ASSET_SOUND_GLOBALS => self.read_sound_globals(hdr),
            ASSET_SOUND_BANK => self.read_sound_bank(hdr),
            ASSET_CLIPMAP => self.read_clip_map(hdr),
            ASSET_COMWORLD => self.read_com_world(hdr),
            ASSET_GLASSWORLD => self.read_glass_world(hdr),
            ASSET_PATHDATA => self.read_path_data(hdr),
            ASSET_NAVMESH => self.read_nav_mesh(hdr),
            ASSET_MAP_ENTS => self.read_map_ents(hdr),
            ASSET_FXWORLD => self.read_fx_world(hdr),
            ASSET_GFXWORLD => self.read_gfx_world(hdr),
            ASSET_GFXWORLD_TRANSIENT_ZONE => self.read_gfx_world_tr(hdr),
            ASSET_LIGHT_DEF | ASSET_RETICLE => self.read_two_strings(hdr),
            ASSET_ANIMCLASS => self.read_anim_class(hdr),
            ASSET_PLAYERANIM => self.read_player_anim(hdr),
            ASSET_GESTURE => self.read_gesture(hdr),
            ASSET_LOCALIZE_ENTRY => self.read_two_strings(hdr),
            ASSET_ATTACHMENT => self.read_weapon_attachment(hdr),
            ASSET_WEAPON => self.read_weapon_def(hdr),
            ASSET_VFX => self.read_particle_system(hdr),
            ASSET_FX => self.read_fx_effect_def(hdr),
            ASSET_IMPACT_FX => self.read_impact_fx(hdr),
            ASSET_SURFACE_FX => self.read_surface_fx(hdr),
            ASSET_RAWFILE => self.read_rawfile(hdr),
            ASSET_SCRIPTFILE => self.read_scriptfile(hdr),
            ASSET_STRINGTABLE => self.read_string_table(hdr),
            ASSET_LEADERBOARD => self.read_leaderboard(hdr),
            ASSET_VIRTUAL_LEADERBOARD => self.read_virtual_leaderboard(hdr),
            ASSET_DDL => self.read_ddl(hdr),
            ASSET_TRACER => self.read_tracer(hdr),
            ASSET_VEHICLE => self.read_vehicle(hdr),
            ASSET_NET_CONST_STRINGS => self.read_net_const_strings(hdr),
            ASSET_LUA_FILE => self.read_lua_file(hdr),
            ASSET_SCRIPTABLE => self.read_scriptable_def(hdr),
            ASSET_EQUIPMENT_SND_TABLE => self.read_equipment_snd_table(hdr),
            ASSET_VECTORFIELD => self.read_vector_field(hdr),
            ASSET_PARTICLE_SIM_ANIMATION => self.read_particle_sim_animation(hdr),
            ASSET_STREAMING_INFO => self.read_streaming_info(hdr),
            ASSET_LASER => self.read_laser(hdr),
            ASSET_TTF => self.read_ttf(hdr),
            ASSET_SUIT => self.read_suit(hdr),
            ASSET_SUITANIMPACKAGE => self.read_suit_anim_package(hdr),
            ASSET_SPACESHIPTARGET => self.read_name_only(hdr),
            ASSET_RUMBLE => self.read_rumble(hdr),
            ASSET_RUMBLE_GRAPH => self.read_name_only(hdr),
            ASSET_ANIM_PACKAGE => self.read_weapon_anim_package(hdr),
            ASSET_SFX_PACKAGE => self.read_weapon_sfx_package(hdr),
            ASSET_VFX_PACKAGE => self.read_weapon_vfx_package(hdr),
            ASSET_BEHAVIOR_TREE => self.read_behavior_tree(hdr),
            ASSET_XANIM_PROCEDURALBONES => self.read_procedural_bones(hdr),
            ASSET_GFXLIGHTMAP => self.read_gfx_lightmap(hdr),
            _ => bail!("unhandled IW7 asset type {ty} ({})", asset_type_name(ty)),
        }
    }

    // ---- Simple / medium asset readers ------------------------------------------------------------

    fn read_name_only(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.pop_stream();
        Ok(())
    }

    fn read_two_strings(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        self.pop_stream();
        Ok(())
    }

    fn read_vertex_decl(&mut self, hdr: Addr) -> Result<()> {
        self.read_name_only(hdr)
    }

    fn read_physics_library(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let sz = self.u32(hdr.add(0x0c)) as usize;
        self.read_array(hdr.add(0x10), sz, 1, 15)?;
        self.pop_stream();
        Ok(())
    }

    fn read_physics_asset(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let sz = self.u32(hdr.add(0x08)) as usize;
        self.read_array(hdr.add(0x10), sz, 1, 15)?;
        let sfx_cnt = self.i32(hdr.add(0x20)).max(0) as usize;
        self.read_asset_pointer_array(hdr.add(0x28), sfx_cnt, ASSET_PHYSICS_SFX_EVENT)?;
        let vfx_cnt = self.i32(hdr.add(0x30)).max(0) as usize;
        self.read_asset_pointer_array(hdr.add(0x38), vfx_cnt, ASSET_PHYSICS_VFX_EVENT)?;
        self.pop_stream();
        Ok(())
    }

    fn read_physics_fx_pipeline(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.i32(hdr.add(0x10)).max(0) as usize;
        self.read_array(hdr.add(0x18), cnt, 68, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_physics_fx_shape(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.u32(hdr.add(0x08)) as usize;
        self.read_array(hdr.add(0x10), cnt, 12, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_rawfile(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let comp = self.u32(hdr.add(0x08)) as usize;
        let len = if comp != 0 { comp } else { self.u32(hdr.add(0x0c)) as usize + 1 };
        self.read_array(hdr.add(0x10), len, 1, 0)?;
        self.pop_stream();
        Ok(())
    }

    fn read_lua_file(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let len = self.i32(hdr.add(0x08)).max(0) as usize;
        self.read_array(hdr.add(0x10), len, 1, 15)?;
        self.pop_stream();
        Ok(())
    }

    fn read_ttf(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let len = self.u32(hdr.add(0x08)) as usize + 1;
        self.read_array(hdr.add(0x10), len, 1, 0)?;
        self.pop_stream();
        Ok(())
    }

    fn read_scriptfile(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.push_stream(BLOCK_SCRIPT);
        let comp_len = self.i32(hdr.add(0x08)).max(0) as usize;
        self.read_array(hdr.add(0x18), comp_len, 1, 0)?;
        let bytecode_len = self.i32(hdr.add(0x10)).max(0) as usize;
        self.read_array(hdr.add(0x20), bytecode_len, 1, 0)?;
        self.pop_stream();
        self.pop_stream();
        Ok(())
    }

    fn read_string_table(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cols = self.i32(hdr.add(0x08)).max(0) as usize;
        let rows = self.i32(hdr.add(0x0c)).max(0) as usize;
        let n = cols * rows;
        if let Some(cells) = self.read_array(hdr.add(0x10), n, 16, 7)? {
            for i in 0..n {
                self.read_string(cells.add(i * 16))?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_leaderboard(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.i32(hdr.add(0x14)).max(0) as usize;
        if let Some(cols) = self.read_array(hdr.add(0x20), cnt, 56, 7)? {
            for i in 0..cnt {
                let c = cols.add(i * 56);
                self.read_string(c)?;
                self.read_string(c.add(0x18))?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_virtual_leaderboard(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        let cnt = self.i32(hdr.add(0x20)).max(0) as usize;
        if let Some(cols) = self.read_array(hdr.add(0x18), cnt, 24, 7)? {
            for i in 0..cnt {
                self.read_string(cols.add(i * 24))?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_ddl(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(def) = self.read_single(hdr.add(0x08), 96, 7)? {
            self.read_ddl_def(def)?;
        }
        self.pop_stream();
        Ok(())
    }

    fn read_ddl_def(&mut self, mut def: Addr) -> Result<()> {
        loop {
            self.read_string(def)?;
            let struct_cnt = self.i32(def.add(0x28)).max(0) as usize;
            if let Some(structs) = self.read_array(def.add(0x20), struct_cnt, 56, 7)? {
                for i in 0..struct_cnt {
                    let s = structs.add(i * 56);
                    self.read_string(s)?;
                    let member_cnt = self.i32(s.add(0x0c)).max(0) as usize;
                    if let Some(members) = self.read_array(s.add(0x10), member_cnt, 72, 7)? {
                        for j in 0..member_cnt {
                            let m = members.add(j * 72);
                            self.read_string(m)?;
                            self.read_single(m.add(0x10), 1, 0)?;
                        }
                    }
                    let h1 = self.i32(s.add(0x20)).max(0) as usize;
                    self.read_array(s.add(0x18), h1, 8, 3)?;
                    let h2 = self.i32(s.add(0x30)).max(0) as usize;
                    self.read_array(s.add(0x28), h2, 8, 3)?;
                }
            }
            let enum_cnt = self.i32(def.add(0x38)).max(0) as usize;
            if let Some(enums) = self.read_array(def.add(0x30), enum_cnt, 40, 7)? {
                for i in 0..enum_cnt {
                    let e = enums.add(i * 40);
                    self.read_string(e)?;
                    let member_cnt = self.i32(e.add(0x08)).max(0) as usize;
                    self.read_string_array(e.add(0x10), member_cnt)?;
                    let h = self.i32(e.add(0x20)).max(0) as usize;
                    self.read_array(e.add(0x18), h, 8, 3)?;
                }
            }
            let Some(next) = self.read_single(def.add(0x40), 96, 7)? else {
                break;
            };
            def = next;
        }
        Ok(())
    }

    fn read_tracer(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0x08))?;
        self.pop_stream();
        Ok(())
    }

    fn read_net_const_strings(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.u32(hdr.add(0x14)) as usize;
        self.read_string_array(hdr.add(0x18), cnt)?;
        self.pop_stream();
        Ok(())
    }

    fn read_vector_field(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.u32(hdr.add(0x28)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x08), cnt, 80, 15)? {
            for i in 0..cnt {
                let f = arr.add(i * 80);
                let nx = self.u32(f.add(0x2c)) as usize;
                let ny = self.u32(f.add(0x30)) as usize;
                let nz = self.u32(f.add(0x34)) as usize;
                self.read_array(f, nx * ny * nz, 16, 15)?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_particle_sim_animation(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0x08))?;
        let n_p = self.u32(hdr.add(0x40)) as usize;
        self.read_array(hdr.add(0x50), n_p, 32, 31)?;
        self.read_array(hdr.add(0x58), n_p, 8, 7)?;
        self.read_array(hdr.add(0x60), n_p, 2, 1)?;
        let n_f = self.u32(hdr.add(0x18)) as usize;
        self.read_array(hdr.add(0x68), n_f, 8, 3)?;
        let n_m = self.u32(hdr.add(0x3c)) as usize;
        self.read_array(hdr.add(0x70), n_m, 16, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_laser(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0x08))?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0x10))?;
        self.read_fx_combined(hdr.add(0x30))?;
        self.read_fx_combined(hdr.add(0x40))?;
        self.pop_stream();
        Ok(())
    }

    fn read_rumble(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_RUMBLE_GRAPH, hdr.add(0x10))?;
        self.read_asset_pointer(ASSET_RUMBLE_GRAPH, hdr.add(0x18))?;
        self.pop_stream();
        Ok(())
    }

    fn read_behavior_tree(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let cnt = self.u16(hdr.add(0x08)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x10), cnt, 24, 7)? {
            for i in 0..cnt {
                self.read_string(arr.add(i * 24))?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_gfx_lightmap(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        for i in 0..3 {
            self.read_asset_pointer(ASSET_IMAGE, hdr.add(0x08 + i * 8))?;
        }
        self.pop_stream();
        Ok(())
    }

    fn read_gesture(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer_array(hdr.add(0x18), 18, ASSET_XANIMPARTS)?;
        self.pop_stream();
        Ok(())
    }

    fn read_impact_fx(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(arr) = self.read_array(hdr.add(0x08), 49, 1392, 7)? {
            for i in 0..49 {
                let e = arr.add(i * 1392);
                for j in 0..43 {
                    self.read_fx_combined(e.add(j * 16))?;
                }
                for j in 0..44 {
                    self.read_fx_combined(e.add(0x2b0 + j * 16))?;
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_surface_fx(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(arr) = self.read_array(hdr.add(0x08), 6, 1024, 7)? {
            for i in 0..6 {
                let e = arr.add(i * 1024);
                for j in 0..64 {
                    self.read_fx_combined(e.add(j * 16))?;
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_weapon_anim_package(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer_array(hdr.add(0x08), 0x104, ASSET_XANIMPARTS)?;
        self.read_single(hdr.add(0x10), 206, 3)?;
        self.read_single(hdr.add(0x38), 612, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_weapon_sfx_package(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(snds) = self.read_single(hdr.add(0x08), 496, 7)? {
            for i in 0..(496 / 8) {
                self.read_string(snds.add(i * 8))?;
            }
        }
        self.read_string(hdr.add(0x18))?;
        self.read_string(hdr.add(0x20))?;
        self.pop_stream();
        Ok(())
    }

    fn read_weapon_vfx_package(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(vfxs) = self.read_single(hdr.add(0x08), 176, 7)? {
            for i in 0..11 {
                self.read_fx_combined(vfxs.add(i * 16))?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_suit(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        for off in [0xa0, 0xa8, 0xb0, 0xb8] {
            self.read_string(hdr.add(off))?;
        }
        for off in [0x130, 0x138, 0x140, 0x148, 0x150, 0x158] {
            self.read_asset_pointer(ASSET_SUITANIMPACKAGE, hdr.add(off))?;
        }
        self.read_asset_pointer(ASSET_SCRIPTABLE, hdr.add(0x160))?;
        self.read_asset_pointer(ASSET_RUMBLE, hdr.add(0x258))?;
        self.read_string(hdr.add(0x260))?;
        self.read_string(hdr.add(0x268))?;
        self.read_asset_pointer(ASSET_RUMBLE, hdr.add(0x270))?;
        self.read_string(hdr.add(0x278))?;
        self.read_string(hdr.add(0x280))?;
        for off in [0x288, 0x290, 0x298, 0x2a0, 0x2b8] {
            self.read_asset_pointer(ASSET_RUMBLE, hdr.add(off))?;
        }
        self.pop_stream();
        Ok(())
    }

    fn read_suit_anim_package(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        // Array of 240 SuitAnimEntry? Let's verify exact loop count from 0x1408bef80!
        // `SuitAnimPackage` size = 0xf08 (3848): +0x00 name (8), +0x08..+0xf08 = 3840 bytes = 120 * 32?
        // Each slot in the loop has (+0x00 ptr, +0x08 count u32) -> 16B for anims + 16B for gestures = 32B * 120!
        let mut off = 0x08usize;
        while off < 0xf08 {
            let n_anims = self.u32(hdr.add(off + 0x08)) as usize;
            if let Some(arr) = self.read_array(hdr.add(off), n_anims, 16, 7)? {
                for i in 0..n_anims {
                    self.read_asset_pointer(ASSET_XANIMPARTS, arr.add(i * 16))?;
                }
            }
            let n_gest = self.i32(hdr.add(off + 0x18)).max(0) as usize;
            if let Some(arr) = self.read_array(hdr.add(off + 0x10), n_gest, 16, 7)? {
                for i in 0..n_gest {
                    self.read_asset_pointer(ASSET_GESTURE, arr.add(i * 16))?;
                }
            }
            off += 0x20;
        }
        self.pop_stream();
        Ok(())
    }

    fn read_procedural_bones(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n1 = self.u32(hdr.add(0x10)) as usize;
        self.read_array(hdr.add(0x08), n1, 88, 3)?;
        let n2 = self.u32(hdr.add(0x14)) as usize;
        self.read_array(hdr.add(0x18), n2, 4, 3)?;
        let n3 = self.u32(hdr.add(0x20)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x28), n3, 128, 7)? {
            for i in 0..n3 {
                let e = arr.add(i * 128);
                self.read_string(e.add(0x60))?;
                self.read_string(e.add(0x68))?;
            }
        }
        let n4 = self.u32(hdr.add(0x30)) as usize;
        self.read_array(hdr.add(0x38), n4, 12, 3)?;
        let n5 = self.u32(hdr.add(0x44)) as usize;
        self.read_array(hdr.add(0x48), n5, 32, 3)?;
        self.pop_stream();
        Ok(())
    }

    // ---- Graphics: Shaders, Techset, Image, Material ----------------------------------------------

    fn read_shader_temp_code(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        self.push_stream(BLOCK_TEMP);
        let p = hdr.add(0x18);
        let raw = self.u64(p);
        if raw != 0 {
            if is_alias(raw) {
                self.resolve_alias(p, raw, true);
            } else {
                let len = self.u32(hdr.add(0x20)) as usize;
                self.read_array(p, len, 1, 3)?;
            }
        }
        self.pop_stream();
        self.pop_stream();
        Ok(())
    }

    fn read_vertex_shader(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        let len = self.u32(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x18), len, 1, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_gfx_image(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr.add(0x68))?;
        self.push_stream(BLOCK_TEMP);
        let p = hdr.add(0x40);
        let raw = self.u64(p);
        if is_alias(raw) {
            self.resolve_alias(p, raw, true);
        } else {
            let len = self.u32(hdr.add(0x28)) as usize;
            let start = self.pos;
            if self.read_array(p, len, 1, 0)?.is_some() && len > 0 {
                self.inline_image_pixels.insert(self.cur_asset_id, (self.cur_shared_blob, start, len));
            }
        }
        self.pop_stream();
        self.pop_stream();
        Ok(())
    }

    fn read_techset(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_tech = self.u16(hdr.add(0x0c)) as usize;
        if let Some(techs) = self.read_array(hdr.add(0x30), n_tech, 8, 7)? {
            for i in 0..n_tech {
                let slot = techs.add(i * 8);
                let raw = self.u64(slot);
                if raw == 0 {
                    continue;
                }
                if is_alias(raw) {
                    self.resolve_alias(slot, raw, false);
                    continue;
                }
                self.align(7);
                let ins = if raw == INSERT {
                    Some(self.insert_pointer())
                } else {
                    None
                };
                let thdr = self.read_bytes(16)?;
                let pass_cnt = self.u16(thdr.add(0x0a)) as usize;
                let passes = self.read_bytes(pass_cnt * 0x68)?;
                self.write_u64(slot, thdr.0);
                if let Some(s) = ins {
                    self.write_u64(s, thdr.0);
                }
                for p in 0..pass_cnt {
                    self.read_material_pass(passes.add(p * 0x68))?;
                }
                self.read_string(thdr)?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_material_pass(&mut self, pass: Addr) -> Result<()> {
        self.read_asset_pointer(ASSET_VERTEXSHADER, pass)?;
        // VertexDecl at +0x08 is read inline in BLOCK_TEMP with align=7, size=0x8e8!
        let vd_field = pass.add(0x08);
        let raw = self.u64(vd_field);
        if raw != 0 {
            self.push_stream(BLOCK_TEMP);
            if is_alias(raw) {
                self.resolve_alias(vd_field, raw, true);
            } else {
                self.align(7);
                let ins = if raw == INSERT {
                    Some(self.insert_pointer())
                } else {
                    None
                };
                let vd = self.read_bytes(0x8e8)?;
                self.write_u64(vd_field, vd.0);
                self.push_stream(BLOCK_VIRTUAL);
                self.read_string(vd)?;
                self.pop_stream();
                if let Some(s) = ins {
                    self.write_u64(s, vd.0);
                }
            }
            self.pop_stream();
        }
        self.read_asset_pointer(ASSET_HULLSHADER, pass.add(0x10))?;
        self.read_asset_pointer(ASSET_DOMAINSHADER, pass.add(0x18))?;
        self.read_asset_pointer(ASSET_PIXELSHADER, pass.add(0x20))?;
        let n_args = self.u8(pass.add(0x29)) as usize
            + self.u8(pass.add(0x2a)) as usize
            + self.u8(pass.add(0x2b)) as usize;
        if let Some(args) = self.read_array(pass.add(0x60), n_args, 16, 7)? {
            for i in 0..n_args {
                let a = args.add(i * 16);
                let arg_type = self.u8(a);
                if arg_type == 4 {
                    // literalConst float[4]
                    self.read_array(a.add(0x08), 4, 4, 3)?;
                }
            }
        }
        Ok(())
    }

    fn read_material(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_TECHNIQUE_SET, hdr.add(0x38))?;
        let tex_cnt = self.u8(hdr.add(0x30)) as usize;
        if let Some(texs) = self.read_array(hdr.add(0x40), tex_cnt, 16, 7)? {
            for i in 0..tex_cnt {
                self.read_asset_pointer(ASSET_IMAGE, texs.add(i * 16 + 0x08))?;
            }
        }
        let const_cnt = self.u8(hdr.add(0x31)) as usize;
        self.read_array(hdr.add(0x48), const_cnt, 32, 15)?;
        let sb_cnt = self.u8(hdr.add(0xe8)) as usize;
        self.read_array(hdr.add(0xf0), sb_cnt, 44, 3)?;
        // constantTable / shaderState map (0x98 bytes)
        self.read_array(hdr.add(0xf8), 0x98, 1, 0)?;
        let cb_cnt = self.u8(hdr.add(0x108)) as usize;
        if let Some(cbs) = self.read_array(hdr.add(0x100), cb_cnt, 128, 15)? {
            for i in 0..cb_cnt {
                let cb = cbs.add(i * 128);
                let s0 = self.u32(cb.add(0x00)) as usize;
                let s1 = self.u32(cb.add(0x04)) as usize;
                let s2 = self.u32(cb.add(0x08)) as usize;
                let s3 = self.u32(cb.add(0x0c)) as usize;
                self.read_array(cb.add(0x20), s0, 1, 15)?;
                self.read_array(cb.add(0x28), s1, 1, 15)?;
                self.read_array(cb.add(0x30), s2, 1, 15)?;
                self.read_array(cb.add(0x38), s3, 1, 15)?;
                let o0 = self.u32(cb.add(0x10)) as usize;
                let o1 = self.u32(cb.add(0x14)) as usize;
                let o2 = self.u32(cb.add(0x18)) as usize;
                let o3 = self.u32(cb.add(0x1c)) as usize;
                self.read_array(cb.add(0x40), o0, 2, 1)?;
                self.read_array(cb.add(0x48), o1, 2, 1)?;
                self.read_array(cb.add(0x50), o2, 2, 1)?;
                self.read_array(cb.add(0x58), o3, 2, 1)?;
            }
        }
        let sub_cnt = self.u8(hdr.add(0x35)) as usize;
        self.read_string_array(hdr.add(0x110), sub_cnt)?;
        self.pop_stream();
        Ok(())
    }

    // ---- Models & Animations ----------------------------------------------------------------------

    fn read_xanim_parts(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let num_bones = self.u8(hdr.add(0x80)) as usize;
        self.read_array(hdr.add(0x08), num_bones, 4, 3)?;
        let notify_cnt = self.u8(hdr.add(0x81)) as usize;
        self.read_array(hdr.add(0x48), notify_cnt, 8, 3)?;
        let numframes = self.u16(hdr.add(0x74)) as usize;
        let idx_sz = if numframes < 0x100 { 1usize } else { 2usize };
        if let Some(dp) = self.read_single(hdr.add(0x50), 24, 7)? {
            // trans (+0x00): 8-byte header, then either 12B (size==0) or 32B + indices + frames
            if let Some(t) = self.read_array(dp, 8, 1, 7)? {
                let sz = self.u16(t) as usize;
                if sz == 0 {
                    self.read_bytes(0x0c)?;
                } else {
                    self.read_bytes(0x20)?;
                    self.read_bytes((sz + 1) * idx_sz)?;
                    let small_trans = self.u8(t.add(2));
                    let fcount = (sz + 1) * 3;
                    if small_trans != 0 {
                        self.read_array(t.add(0x20), fcount, 1, 0)?;
                    } else {
                        self.read_array(t.add(0x20), fcount * 2, 1, 3)?;
                    }
                }
            }
            // quat2 (+0x08): 8-byte header, then either 4B (size==0) or 8B + indices + frames
            if let Some(q2) = self.read_array(dp.add(0x08), 8, 1, 7)? {
                let sz = self.u16(q2) as usize;
                if sz == 0 {
                    self.read_bytes(0x04)?;
                } else {
                    self.read_bytes(0x08)?;
                    self.read_bytes((sz + 1) * idx_sz)?;
                    self.read_array(q2.add(0x08), (sz + 1) * 4, 1, 3)?;
                }
            }
            // quat (+0x10): 8-byte header, then either 8B (size==0) or 8B + indices + frames
            if let Some(q) = self.read_array(dp.add(0x10), 8, 1, 7)? {
                let sz = self.u16(q) as usize;
                if sz == 0 {
                    self.read_bytes(0x08)?;
                } else {
                    self.read_bytes(0x08)?;
                    self.read_bytes((sz + 1) * idx_sz)?;
                    self.read_array(q.add(0x08), (sz + 1) * 8, 1, 3)?;
                }
            }
        }
        let n_db = self.u16(hdr.add(0x6c)) as usize;
        self.read_array(hdr.add(0x10), n_db, 1, 0)?;
        let n_ds = self.u16(hdr.add(0x6e)) as usize;
        self.read_array(hdr.add(0x18), n_ds * 2, 1, 1)?;
        let n_di = self.u16(hdr.add(0x70)) as usize;
        self.read_array(hdr.add(0x20), n_di * 4, 1, 3)?;
        let n_rds = self.u32(hdr.add(0x58)) as usize;
        self.read_array(hdr.add(0x28), n_rds * 2, 1, 1)?;
        let n_rdb = self.u32(hdr.add(0x5c)) as usize;
        self.read_array(hdr.add(0x30), n_rdb, 1, 0)?;
        let n_rdi = self.u16(hdr.add(0x72)) as usize;
        self.read_array(hdr.add(0x38), n_rdi * 4, 1, 3)?;
        let n_idx = self.u32(hdr.add(0x60)) as usize;
        self.read_array(hdr.add(0x40), n_idx * idx_sz, 1, idx_sz - 1)?;
        self.pop_stream();
        Ok(())
    }

    fn read_xmodel_surfs(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n = self.u16(hdr.add(0x10)) as usize;
        if let Some(surfs) = self.read_array(hdr.add(0x08), n, 256, 15)? {
            for i in 0..n {
                let s = surfs.add(i * 256);
                let flags = self.u16(s);
                let vcnt = self.u16(s.add(0x02)) as usize;
                let tcnt = self.u16(s.add(0x04)) as usize;
                let rcnt = self.u8(s.add(0x06)) as usize;
                let scnt = self.u8(s.add(0x07)) as usize;
                self.read_array(s.add(0x20), vcnt * 32, 1, 15)?;
                self.read_array(s.add(0x28), tcnt, 6, 15)?;
                if let Some(rvls) = self.read_array(s.add(0x48), rcnt, 16, 7)? {
                    for r in 0..rcnt {
                        let rvl = rvls.add(r * 16);
                        if let Some(ct) = self.read_single(rvl.add(0x08), 56, 7)? {
                            let nc = self.u32(ct.add(0x18)) as usize;
                            self.read_array(ct.add(0x20), nc, 16, 15)?;
                            let lc = self.u32(ct.add(0x28)) as usize;
                            self.read_array(ct.add(0x30), lc, 2, 1)?;
                        }
                    }
                }
                let blend_sz = (self.u32(s.add(0x18)) as usize) & !1;
                self.read_array(s.add(0x50), blend_sz, 1, 3)?;
                self.read_array(s.add(0x68), vcnt * 8, 1, 3)?;
                if let Some(subdiv) = self.read_single(s.add(0x80), 56, 15)? {
                    if let Some(lvls) = self.read_array(subdiv, scnt, 232, 7)? {
                        for l in 0..scnt {
                            let lv = lvls.add(l * 232);
                            self.read_array(lv, rcnt * 16, 1, 3)?;
                            let fc = self.u32(lv.add(0x08)) as usize;
                            self.read_array(lv.add(0x50), fc * 12, 1, 3)?;
                            let rpc = self.u32(lv.add(0x0c)) as usize;
                            self.read_array(lv.add(0x58), rpc * 32, 1, 3)?;
                            self.read_array(lv.add(0x60), rpc * 4, 1, 3)?;
                            let fpbs = (self.u32(lv.add(0x1c)) as usize) & !3;
                            self.read_array(lv.add(0x68), fpbs, 1, 3)?;
                            let epc = self.u32(lv.add(0x20)) as usize;
                            self.read_array(lv.add(0x70), epc * 8, 1, 3)?;
                            let vpbs = (self.u32(lv.add(0x34)) as usize) & !3;
                            self.read_array(lv.add(0x78), vpbs, 1, 3)?;
                            let nbs = (self.u32(lv.add(0x3c)) as usize) & !3;
                            self.read_array(lv.add(0x80), nbs, 1, 3)?;
                            let tpc = self.u32(lv.add(0x40)) as usize;
                            self.read_array(lv.add(0x88), tpc * 4, 1, 3)?;
                            self.read_array(lv.add(0x90), rpc * 32, 1, 3)?;
                        }
                    }
                }
                let mut blend_sum = 0usize;
                for k in 0..8 {
                    blend_sum += self.u16(s.add(0x08 + k * 2)) as usize;
                }
                self.read_array(s.add(0x88), blend_sum * 4, 1, 3)?;
                self.read_array(s.add(0x90), vcnt * 32, 1, 1)?;
                let sh_stride = if (flags & 0x500) == 0x500 {
                    32
                } else if (flags & 0x100) != 0 {
                    8
                } else if (flags & 0x400) != 0 {
                    24
                } else {
                    0
                };
                if sh_stride > 0 {
                    self.read_array(s.add(0xc8), vcnt * sh_stride, 1, 3)?;
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_xmodel(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let num_bones = self.u8(hdr.add(0x14)) as usize;
        let num_root = self.u8(hdr.add(0x15)) as usize;
        let num_reactive = self.u8(hdr.add(0x16)) as usize;
        let num_client = self.u16(hdr.add(0x18)) as usize;
        let total_bones = num_bones + num_client;
        self.read_array(hdr.add(0x98), total_bones, 4, 3)?;
        let non_root = total_bones.saturating_sub(num_root);
        self.read_array(hdr.add(0xa0), non_root, 1, 0)?;
        self.read_array(hdr.add(0xa8), non_root, 8, 1)?;
        self.read_array(hdr.add(0xb0), non_root, 12, 3)?;
        self.read_array(hdr.add(0xb8), num_bones, 1, 0)?;
        self.read_array(hdr.add(0xc0), total_bones, 32, 15)?;
        self.read_array(hdr.add(0xc8), num_reactive, 16, 15)?;
        self.read_single(hdr.add(0xd0), 16, 15)?;
        let num_surfs = self.u16(hdr.add(0x1a)) as usize;
        self.read_asset_pointer_array(hdr.add(0xd8), num_surfs, ASSET_MATERIAL)?;
        // 6 LODs at +0xe0 (each 0x40 bytes = 64 bytes -> 0x180 bytes total; modelSurfs at +0x08!)
        for i in 0..6 {
            self.read_asset_pointer(ASSET_XMODEL_SURFS, hdr.add(0xe0 + i * 0x40 + 0x08))?;
        }
        let coll_cnt = self.u16(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x260), coll_cnt, 36, 3)?;
        self.read_array(hdr.add(0x268), total_bones, 28, 3)?;
        self.read_array(hdr.add(0x270), num_surfs, 2, 1)?;
        self.read_asset_pointer(ASSET_PHYSICSASSET, hdr.add(0x278))?;
        self.read_asset_pointer(ASSET_PHYSICS_FX_SHAPE, hdr.add(0x280))?;
        let phys_len = self.u32(hdr.add(0x48)) as usize;
        self.read_array(hdr.add(0x288), phys_len, 1, 15)?;
        let mda_cnt = self.u32(hdr.add(0x290)) as usize;
        self.read_array(hdr.add(0x298), mda_cnt, 4, 3)?;
        self.read_asset_pointer(ASSET_SCRIPTABLE, hdr.add(0x58))?;
        self.read_asset_pointer(ASSET_XANIM_PROCEDURALBONES, hdr.add(0x60))?;
        let n_inv = self.u8(hdr.add(0x70)) as usize;
        self.read_array(hdr.add(0x68), n_inv, 4, 3)?;
        let n_b1 = self.u8(hdr.add(0x2b0)) as usize;
        self.read_array(hdr.add(0x2b8), n_b1, 1, 0)?;
        let n_b2 = self.u8(hdr.add(0x2c1)) as usize;
        self.read_array(hdr.add(0x2c8), n_b2, 12, 3)?;
        let n_b3 = self.u8(hdr.add(0x2d1)) as usize;
        self.read_array(hdr.add(0x2d8), n_b3, 24, 3)?;
        self.pop_stream();
        Ok(())
    }

    // ---- Sound Globals & Sound Bank ---------------------------------------------------------------

    fn read_sound_globals(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n = |w: &Self, o: usize| w.u32(hdr.add(o)) as usize;
        self.read_array(hdr.add(0x18), n(self, 0x10), 72, 3)?;
        self.read_array(hdr.add(0x28), n(self, 0x20), 104, 3)?;
        self.read_array(hdr.add(0x38), n(self, 0x30), 88, 3)?;
        self.read_array(hdr.add(0x48), n(self, 0x40), 96, 3)?;
        self.read_array(hdr.add(0x58), n(self, 0x50), 200, 3)?;
        self.read_array(hdr.add(0x68), n(self, 0x60), 200, 3)?;
        self.read_array(hdr.add(0x78), n(self, 0x70), 200, 3)?;
        self.read_array(hdr.add(0x88), n(self, 0x80), 200, 3)?;
        self.read_array(hdr.add(0x98), n(self, 0x90), 260, 3)?;
        let n_a0 = n(self, 0xa0);
        if let Some(arr) = self.read_array(hdr.add(0xa8), n_a0, 24, 7)? {
            for i in 0..n_a0 {
                self.read_string(arr.add(i * 24))?;
            }
        }
        let n_b0 = n(self, 0xb0);
        if let Some(arr) = self.read_array(hdr.add(0xb8), n_b0, 16, 7)? {
            for i in 0..n_b0 {
                self.read_string(arr.add(i * 16))?;
            }
        }
        self.read_array(hdr.add(0xc8), n(self, 0xc0), 500, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_sound_bank(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        self.read_string(hdr.add(0x10))?;
        self.read_string(hdr.add(0x18))?;
        let alias_cnt = self.u32(hdr.add(0x20)) as usize;
        if let Some(lists) = self.read_array(hdr.add(0x28), alias_cnt, 32, 7)? {
            for i in 0..alias_cnt {
                let l = lists.add(i * 32);
                self.read_string(l)?;
                let cnt = self.i32(l.add(0x18)).max(0) as usize;
                if let Some(aliases) = self.read_array(l.add(0x10), cnt, 200, 7)? {
                    for j in 0..cnt {
                        let a = aliases.add(j * 200);
                        for off in [0x00, 0x08, 0x10, 0x18, 0x20] {
                            self.read_string(a.add(off))?;
                        }
                    }
                }
            }
        }
        self.read_array(hdr.add(0x30), alias_cnt, 4, 3)?;
        let se_cnt = self.u32(hdr.add(0x38)) as usize;
        self.read_array(hdr.add(0x40), se_cnt, 136, 3)?;
        // Embedded SndRadverb / SndBank sub-tables at +0x48 (sub_14088181c)
        self.read_sound_bank_tables(hdr.add(0x48))?;
        let m1_cnt = self.u32(hdr.add(0x140)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x148), m1_cnt, 144, 7)? {
            for i in 0..m1_cnt {
                let e = arr.add(i * 144);
                self.read_array(e.add(0x68), 128, 4, 31)?;
                self.read_array(e.add(0x70), 128, 4, 31)?;
            }
        }
        let mus_cnt = self.u32(hdr.add(0x150)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x158), mus_cnt, 80, 7)? {
            for i in 0..mus_cnt {
                let m = arr.add(i * 80);
                let sc = self.u32(m.add(0x44)) as usize;
                if let Some(states) = self.read_array(m.add(0x48), sc, 384, 7)? {
                    for j in 0..sc {
                        let st = states.add(j * 384);
                        let ac = self.u32(st.add(0x15c)) as usize;
                        self.read_array(st.add(0x160), ac, 140, 3)?;
                    }
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_sound_bank_tables(&mut self, t: Addr) -> Result<()> {
        let n0 = self.u32(t.add(0x10)) as usize;
        if let Some(arr) = self.read_array(t.add(0x08), n0, 48, 7)? {
            for i in 0..n0 {
                self.read_string(arr.add(i * 48))?;
            }
        }
        let n1 = self.u32(t.add(0x20)) as usize;
        if let Some(arr) = self.read_array(t.add(0x18), n1, 24, 7)? {
            for i in 0..n1 {
                self.read_string(arr.add(i * 24))?;
            }
        }
        let n2 = self.u32(t.add(0x30)) as usize;
        self.read_array(t.add(0x28), n2, 12, 3)?;
        let n3 = self.u32(t.add(0x40)) as usize;
        if let Some(arr) = self.read_array(t.add(0x38), n3, 40, 7)? {
            for i in 0..n3 {
                self.read_string(arr.add(i * 40 + 0x10))?;
            }
        }
        let n4 = self.u32(t.add(0x50)) as usize;
        self.read_array(t.add(0x48), n4, 24, 3)?;
        let n5 = self.u32(t.add(0x60)) as usize;
        self.read_array(t.add(0x58), n5, 16, 3)?;
        let n6 = self.u32(t.add(0x70)) as usize;
        if let Some(arr) = self.read_array(t.add(0x68), n6, 32, 7)? {
            for i in 0..n6 {
                let e = arr.add(i * 32);
                self.read_string(e)?;
                self.read_string(e.add(0x10))?;
            }
        }
        let n7 = self.u32(t.add(0x80)) as usize;
        self.read_array(t.add(0x78), n7, 40, 3)?;
        let n8 = self.u32(t.add(0x90)) as usize;
        if let Some(arr) = self.read_array(t.add(0x88), n8, 32, 7)? {
            for i in 0..n8 {
                let e = arr.add(i * 32);
                self.read_string(e)?;
                self.read_string(e.add(0x10))?;
            }
        }
        let n9 = self.u32(t.add(0xa0)) as usize;
        self.read_array(t.add(0x98), n9, 84, 3)?;
        let n10 = self.u32(t.add(0xb0)) as usize;
        self.read_array(t.add(0xa8), n10, 16, 3)?;
        let n11 = self.u32(t.add(0xc0)) as usize;
        if let Some(arr) = self.read_array(t.add(0xb8), n11, 184, 7)? {
            for i in 0..n11 {
                let e = arr.add(i * 184);
                for off in [0x18, 0x38, 0x40, 0x48, 0x50, 0x58, 0x60, 0x68, 0x70, 0x78, 0x80, 0x88, 0x90] {
                    self.read_string(e.add(off))?;
                }
            }
        }
        let n12 = self.u32(t.add(0xd0)) as usize;
        if let Some(arr) = self.read_array(t.add(0xc8), n12, 56, 7)? {
            for i in 0..n12 {
                self.read_string(arr.add(i * 56 + 0x08))?;
            }
        }
        let n13 = self.u32(t.add(0xe0)) as usize;
        self.read_array(t.add(0xd8), n13, 12, 3)?;
        let n14 = self.u32(t.add(0xf0)) as usize;
        if let Some(arr) = self.read_array(t.add(0xe8), n14, 32, 7)? {
            for i in 0..n14 {
                let e = arr.add(i * 32);
                self.read_string(e.add(0x08))?;
                self.read_string(e.add(0x10))?;
            }
        }
        Ok(())
    }

    // ---- World / Map / Streaming assets -----------------------------------------------------------

    fn read_com_world(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_lights = self.u32(hdr.add(0x14)) as usize;
        if let Some(lights) = self.read_array(hdr.add(0x18), n_lights, 144, 7)? {
            for i in 0..n_lights {
                self.read_string(lights.add(i * 144 + 0x88))?;
            }
        }
        let n_envs = self.u32(hdr.add(0x28)) as usize;
        self.read_array(hdr.add(0x30), n_envs, 10, 3)?;
        self.read_string(hdr.add(0x40))?;
        let n_strs = self.u32(hdr.add(0x48)) as usize;
        self.read_string_array(hdr.add(0x50), n_strs)?;
        self.pop_stream();
        Ok(())
    }

    fn read_glass_world(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(g) = self.read_single(hdr.add(0x08), 32, 7)? {
            let n0 = self.u32(g.add(0x08)) as usize;
            self.read_array(g, n0, 12, 3)?;
            let n1 = self.u32(g.add(0x10)) as usize;
            if let Some(arr) = self.read_array(g.add(0x18), n1, 24, 7)? {
                for i in 0..n1 {
                    let e = arr.add(i * 24);
                    self.read_string(e)?;
                    let c = self.u16(e.add(0x0c)) as usize;
                    self.read_array(e.add(0x10), c, 2, 1)?;
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_clip_info(&mut self, info: Addr) -> Result<()> {
        let cnt = self.i32(info).max(0) as usize;
        self.read_array(info.add(0x08), cnt, 20, 3)?;
        Ok(())
    }

    fn read_map_triggers(&mut self, trig: Addr) -> Result<()> {
        let n_m = self.u32(trig) as usize;
        if let Some(models) = self.read_array(trig.add(0x08), n_m, 32, 7)? {
            for i in 0..n_m {
                self.read_asset_pointer(ASSET_PHYSICSASSET, models.add(i * 32 + 0x10))?;
            }
        }
        let n_h = self.u32(trig.add(0x10)) as usize;
        self.read_array(trig.add(0x18), n_h, 32, 3)?;
        let n_s = self.u32(trig.add(0x20)) as usize;
        self.read_array(trig.add(0x28), n_s, 20, 3)?;
        let n_e = self.u32(trig.add(0x30)) as usize;
        self.read_array(trig.add(0x38), n_e, 20, 3)?;
        let n_p = self.u32(trig.add(0x40)) as usize;
        self.read_array(trig.add(0x48), n_p, 12, 3)?;
        Ok(())
    }

    fn read_clip_map(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_planes = self.i32(hdr.add(0x10)).max(0) as usize;
        self.read_array(hdr.add(0x18), n_planes, 20, 3)?;
        self.push_stream(BLOCK_TEMP);
        let pinfo = hdr.add(0x20);
        let raw = self.u64(pinfo);
        if raw != 0 {
            if is_alias(raw) {
                self.resolve_alias(pinfo, raw, true);
            } else if let Some(info) = self.read_single(pinfo, 16, 7)? {
                self.read_clip_info(info)?;
            }
        }
        self.pop_stream();
        let n_sm = self.u32(hdr.add(0x28)) as usize;
        if let Some(sms) = self.read_array(hdr.add(0x30), n_sm, 64, 7)? {
            for i in 0..n_sm {
                self.read_asset_pointer(ASSET_XMODEL, sms.add(i * 64))?;
            }
        }
        let n_bm = self.u32(hdr.add(0x38)) as usize;
        self.read_array(hdr.add(0x40), n_bm, 4, 3)?;
        let n_48 = self.u32(hdr.add(0x48)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x50), n_48, 16, 7)? {
            for i in 0..n_48 {
                let e = arr.add(i * 16);
                let c = self.u32(e) as usize;
                self.read_array(e.add(0x08), c, 4, 3)?;
            }
        }
        self.read_asset_pointer(ASSET_MAP_ENTS, hdr.add(0x58))?;
        let n_stages = self.u8(hdr.add(0x68)) as usize;
        if let Some(stages) = self.read_array(hdr.add(0x60), n_stages, 48, 7)? {
            for i in 0..n_stages {
                self.read_string(stages.add(i * 48))?;
            }
        }
        self.read_map_triggers(hdr.add(0x70))?;
        let n_phys = self.u32(hdr.add(0xf8)) as usize;
        self.read_array(hdr.add(0x100), n_phys, 1, 15)?;
        let n_108 = self.u32(hdr.add(0x108)) as usize;
        self.read_array(hdr.add(0x110), n_108, 32, 3)?;
        self.read_single(hdr.add(0x118), 8220, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_fx_world(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_def = self.u32(hdr.add(0x10)) as usize;
        if let Some(defs) = self.read_array(hdr.add(0x38), n_def, 152, 7)? {
            for i in 0..n_def {
                let d = defs.add(i * 152);
                self.read_asset_pointer(ASSET_PHYSICSASSET, d.add(0x28))?;
                self.read_asset_pointer(ASSET_MATERIAL, d.add(0x18))?;
                self.read_asset_pointer(ASSET_MATERIAL, d.add(0x20))?;
                self.read_fx_combined(d.add(0x30))?;
                self.read_fx_combined(d.add(0x40))?;
                self.read_fx_combined(d.add(0x50))?;
                self.read_fx_combined(d.add(0x60))?;
                self.read_string(d.add(0x70))?;
                self.read_string(d.add(0x78))?;
                self.read_string(d.add(0x80))?;
            }
        }
        self.push_stream(BLOCK_RUNTIME);
        let n_piece = self.u32(hdr.add(0x14)) as usize;
        self.read_array(hdr.add(0x40), n_piece, 32, 3)?;
        self.read_array(hdr.add(0x48), n_piece, 32, 3)?;
        self.read_array(hdr.add(0x50), n_piece, 40, 3)?;
        let n_2c = self.u32(hdr.add(0x2c)) as usize;
        self.read_array(hdr.add(0x58), n_2c, 4, 3)?;
        let n_18 = self.u32(hdr.add(0x18)) as usize;
        self.read_array(hdr.add(0x60), n_18, 4, 3)?;
        let n_20 = self.u32(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x68), n_18 * n_20, 4, 3)?;
        let n_70 = (self.u32(hdr.add(0x28)) as usize + 15) & !15;
        self.read_array(hdr.add(0x70), n_70, 1, 15)?;
        self.read_array(hdr.add(0x78), n_piece, 12, 3)?;
        let n_80 = (self.u32(hdr.add(0x24)) as usize + 3) & !3;
        self.read_array(hdr.add(0x80), n_80, 4, 15)?;
        self.pop_stream();
        let n_1c = self.u32(hdr.add(0x1c)) as usize;
        self.read_array(hdr.add(0x88), n_1c, 2, 1)?;
        self.read_array(hdr.add(0x90), n_1c, 56, 3)?;
        let n_34 = self.u32(hdr.add(0x34)) as usize;
        self.read_array(hdr.add(0x98), n_34, 4, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_streaming_info(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_alwaysloaded_flags(hdr.add(0x10))?;
        let n_models = self.u32(hdr.add(0x5c)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x60), n_models, 80, 7)? {
            for i in 0..n_models {
                let e = arr.add(i * 80);
                self.read_asset_pointer(ASSET_XMODEL, e)?;
                self.read_alwaysloaded_flags(e.add(0x08))?;
            }
        }
        for (c_off, p_off) in [(0x68, 0x70), (0x78, 0x80), (0x88, 0x90)] {
            let cnt = self.u32(hdr.add(c_off)) as usize;
            if let Some(arr) = self.read_array(hdr.add(p_off), cnt, 16, 7)? {
                for i in 0..cnt {
                    self.read_string(arr.add(i * 16))?;
                }
            }
        }
        let n_98 = self.u32(hdr.add(0x98)) as usize;
        self.read_string_array(hdr.add(0xa0), n_98)?;
        let n_a8 = self.u32(hdr.add(0xa8)) as usize;
        self.read_string_array(hdr.add(0xb0), n_a8)?;
        self.read_array(hdr.add(0xb8), n_a8, 4, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_alwaysloaded_flags(&mut self, f: Addr) -> Result<()> {
        let n_img = self.u32(f) as usize;
        self.read_asset_pointer_array(f.add(0x08), n_img, ASSET_IMAGE)?;
        let img_words = (n_img * 4 + 31) >> 5;
        self.read_array(f.add(0x10), img_words, 4, 3)?;
        let n_str = self.u32(f.add(0x18)) as usize;
        self.read_string_array(f.add(0x20), n_str)?;
        self.read_array(f.add(0x28), n_img.wrapping_mul(n_str).wrapping_mul(4), 4, 3)?;
        let n_mat = self.u32(f.add(0x30)) as usize;
        self.read_asset_pointer_array(f.add(0x38), n_mat, ASSET_MATERIAL)?;
        let mat_words = (n_mat * 4 + 31) >> 5;
        self.read_array(f.add(0x40), mat_words, 4, 3)?;
        Ok(())
    }

    // ---- Complex readers --------------------------------------------------------------------------

    fn read_physics_sfx_rules(&mut self, loc: Addr) -> Result<()> {
        let cnt = self.i32(loc).max(0) as usize;
        if let Some(arr) = self.read_array(loc.add(0x08), cnt, 40, 7)? {
            for i in 0..cnt {
                let r = arr.add(i * 40);
                let ty = self.u32(r);
                match ty {
                    1 => {
                        self.read_string(r.add(0x08))?;
                        self.read_string(r.add(0x10))?;
                    }
                    2 | 6 | 7 | 8 | 9 => {
                        let sub_n = self.i32(r.add(0x08)).max(0) as usize;
                        if let Some(sub) = self.read_array(r.add(0x10), sub_n, 24, 7)? {
                            for j in 0..sub_n {
                                self.read_physics_sfx_rules(sub.add(j * 24 + 0x08))?;
                            }
                        }
                    }
                    3 | 4 | 5 => {
                        let sub_n = self.i32(r.add(0x08)).max(0) as usize;
                        if let Some(sub) = self.read_array(r.add(0x10), sub_n, 40, 7)? {
                            for j in 0..sub_n {
                                self.read_physics_sfx_rules(sub.add(j * 40 + 0x18))?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn read_physics_sfx_event(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_physics_sfx_rules(hdr.add(0x10))?;
        self.pop_stream();
        Ok(())
    }

    fn read_physics_vfx_rules(&mut self, loc: Addr) -> Result<()> {
        let cnt = self.i32(loc).max(0) as usize;
        if let Some(arr) = self.read_array(loc.add(0x08), cnt, 24, 7)? {
            for i in 0..cnt {
                let r = arr.add(i * 24);
                let ty = self.u32(r);
                match ty {
                    1 => {
                        self.read_string(r.add(0x08))?;
                        self.read_string(r.add(0x10))?;
                    }
                    2..=9 => {
                        let sub_n = self.i32(r.add(0x08)).max(0) as usize;
                        if let Some(sub) = self.read_array(r.add(0x10), sub_n, 24, 7)? {
                            for j in 0..sub_n {
                                self.read_physics_vfx_rules(sub.add(j * 24 + 0x08))?;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn read_physics_vfx_event(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_physics_vfx_rules(hdr.add(0x10))?;
        self.pop_stream();
        Ok(())
    }

    fn read_mayhem(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_XMODEL, hdr.add(0x08))?;
        self.read_asset_pointer(ASSET_XMODEL, hdr.add(0x10))?;
        let n_m = self.u32(hdr.add(0x18)) as usize;
        self.read_asset_pointer_array(hdr.add(0x20), n_m, ASSET_XMODEL)?;
        let n_a = self.u32(hdr.add(0x28)) as usize;
        if let Some(anims) = self.read_array(hdr.add(0x30), n_a, 56, 7)? {
            for i in 0..n_a {
                let a = anims.add(i * 56);
                let compressed = self.u8(a.add(0x21)) != 0;
                let n08 = self.u32(a.add(0x08)) as usize;
                let n0c = self.u32(a.add(0x0c)) as usize;
                let n23 = self.u8(a.add(0x23)) as usize;
                if compressed {
                    if let Some(d) = self.read_single(a, 88, 7)? {
                        let c48 = self.u32(d.add(0x48)) as usize;
                        let c4c = self.u32(d.add(0x4c)) as usize;
                        let c50 = self.u32(d.add(0x50)) as usize;
                        let c54 = self.u32(d.add(0x54)) as usize;
                        self.read_array(d, c48.wrapping_mul(c50), 1, 63)?;
                        self.read_array(d.add(0x08), c4c.wrapping_mul(c54), 1, 63)?;
                        self.read_array(d.add(0x10), c50 / 3, 2, 1)?;
                        self.read_array(d.add(0x18), c54 / 3, 2, 1)?;
                        self.read_array(d.add(0x20), n08, 2, 1)?;
                        self.read_array(d.add(0x28), n08, 2, 1)?;
                        self.read_array(d.add(0x30), n23.wrapping_mul(n08), 24, 3)?;
                    }
                } else if let Some(d) = self.read_single(a, 48, 7)? {
                    let c28 = self.u32(d.add(0x28)) as usize;
                    let c2c = self.u32(d.add(0x2c)) as usize;
                    self.read_array(d, c28.wrapping_mul(n0c), 1, 63)?;
                    self.read_array(d.add(0x08), c2c.wrapping_mul(n0c), 1, 63)?;
                    self.read_array(d.add(0x10), n23.wrapping_mul(n08), 24, 3)?;
                }
                let n18 = self.u32(a.add(0x18)) as usize;
                self.read_array(a.add(0x28), n18, 8, 3)?;
                if compressed {
                    if let Some(e) = self.read_single(a.add(0x30), 40, 7)? {
                        let e18 = self.u32(e.add(0x18)) as usize;
                        let e1c = self.u32(e.add(0x1c)) as usize;
                        let e20 = self.u32(e.add(0x20)) as usize;
                        self.read_array(e, e20.wrapping_mul(e18), 1, 63)?;
                        self.read_array(e.add(0x08), e1c, 2, 1)?;
                        self.read_array(e.add(0x10), e18 / 3, 2, 1)?;
                    }
                } else if let Some(e) = self.read_single(a.add(0x30), 16, 7)? {
                    let e08 = self.u32(e.add(0x08)) as usize;
                    let e0c = self.u32(e.add(0x0c)) as usize;
                    self.read_array(e, n0c.wrapping_mul(e0c).wrapping_mul(e08), 1, 63)?;
                }
            }
        }
        let n38 = self.u32(hdr.add(0x38)) as usize;
        self.read_array(hdr.add(0x40), n38, 8, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_pathnode_tree(&mut self, t: Addr) -> Result<()> {
        if self.i32(t) < 0 {
            let cnt = self.i32(t.add(0x08)).max(0) as usize;
            self.read_array(t.add(0x10), cnt, 2, 1)?;
        } else {
            for k in 0..2 {
                if let Some(child) = self.read_single(t.add(0x08 + k * 8), 24, 7)? {
                    self.read_pathnode_tree(child)?;
                }
            }
        }
        Ok(())
    }

    fn read_pathnode_trees(&mut self, ptr: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(ptr, count, 24, 7)? {
            for i in 0..count {
                self.read_pathnode_tree(arr.add(i * 24))?;
            }
        }
        Ok(())
    }

    fn read_path_data(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_nodes = self.u32(hdr.add(0x08)) as usize;
        if let Some(nodes) = self.read_array(hdr.add(0x10), n_nodes, 176, 7)? {
            for i in 0..n_nodes {
                let n = nodes.add(i * 176);
                let lc = self.u16(n.add(0x44)) as usize;
                self.read_array(n.add(0x48), lc, 12, 3)?;
            }
        }
        let n1c = self.i32(hdr.add(0x1c)).max(0) as usize;
        self.read_array(hdr.add(0x20), n1c, 1, 0)?;
        let n28 = self.i32(hdr.add(0x28)).max(0) as usize;
        self.read_pathnode_trees(hdr.add(0x30), n28)?;
        let n38 = self.i32(hdr.add(0x38)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x40), n38, 16, 7)? {
            for i in 0..n38 {
                let e = arr.add(i * 16);
                let c = self.i32(e.add(0x04)).max(0) as usize;
                self.read_pathnode_trees(e.add(0x08), c)?;
            }
        }
        let n48 = self.i32(hdr.add(0x48)).max(0) as usize;
        self.read_array(hdr.add(0x50), n48, 1, 0)?;
        let n58 = self.i32(hdr.add(0x58)).max(0) as usize;
        self.read_array(hdr.add(0x60), n58, 1, 0)?;
        let n6c = self.i32(hdr.add(0x6c)).max(0) as usize;
        self.read_array(hdr.add(0x70), n6c, 1, 0)?;
        let n80 = self.i32(hdr.add(0x80)).max(0) as usize;
        self.read_array(hdr.add(0x88), n80, 1, 0)?;
        self.pop_stream();
        Ok(())
    }

    fn read_nav_mesh(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n10 = self.i32(hdr.add(0x10)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x18), n10, 104, 7)? {
            for i in 0..n10 {
                let e = arr.add(i * 104);
                let sz = self.i32(e.add(0x18)).max(0) as usize;
                self.read_array(e.add(0x58), sz, 1, 3)?;
                if self.u8(e.add(0x54)) != 0 {
                    self.read_array(e.add(0x60), sz, 1, 3)?;
                }
            }
        }
        let n20 = self.i32(hdr.add(0x20)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x28), n20, 16, 7)? {
            for i in 0..n20 {
                let e = arr.add(i * 16);
                let c = self.i32(e.add(0x08)).max(0) as usize;
                if let Some(sub) = self.read_array(e, c, 40, 7)? {
                    for j in 0..c {
                        let s = sub.add(j * 40);
                        let sc = self.i32(s.add(0x08)).max(0) as usize;
                        self.read_array(s, sc, 16, 3)?;
                    }
                }
            }
        }
        let n30 = self.i32(hdr.add(0x30)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x38), n30, 32, 7)? {
            for i in 0..n30 {
                let e = arr.add(i * 32);
                let c = self.i32(e.add(0x08)).max(0) as usize;
                self.read_array(e, c, 16, 3)?;
            }
        }
        let n40 = self.i32(hdr.add(0x40)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x48), n40, 48, 7)? {
            for i in 0..n40 {
                let e = arr.add(i * 48);
                let c = self.i32(e.add(0x08)).max(0) as usize;
                self.read_array(e, c, 16, 3)?;
            }
        }
        let n50 = self.i32(hdr.add(0x50)).max(0) as usize;
        self.read_array(hdr.add(0x58), n50, 72, 3)?;
        let n60 = self.i32(hdr.add(0x60)).max(0) as usize;
        self.read_array(hdr.add(0x68), n60, 12, 3)?;
        let n70 = self.i32(hdr.add(0x70)).max(0) as usize;
        self.read_array(hdr.add(0x78), n70, 36, 3)?;
        let n80 = self.i32(hdr.add(0x80)).max(0) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x88), n80, 16, 7)? {
            for i in 0..n80 {
                let e = arr.add(i * 16);
                let c = self.i32(e.add(0x08)).max(0) as usize;
                self.read_array(e, c, 36, 3)?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_dyn_entity_defs(&mut self, field: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(field, count, 112, 7)? {
            for i in 0..count {
                let d = arr.add(i * 112);
                self.read_asset_pointer(ASSET_XMODEL, d.add(0x40))?;
                self.read_single(d.add(0x58), 28, 3)?;
            }
        }
        Ok(())
    }

    fn read_dyn_entity_poses(&mut self, field: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(field, count, 72, 7)? {
            for i in 0..count {
                let d = arr.add(i * 72);
                let c = self.u32(d.add(0x2c)) as usize;
                self.read_array(d.add(0x30), c, 28, 3)?;
                self.read_array(d.add(0x38), c, 1, 0)?;
            }
        }
        Ok(())
    }

    fn read_scriptable_inst_part(&mut self, p: Addr) -> Result<()> {
        self.read_asset_pointer(ASSET_SCRIPTABLE, p)?;
        self.read_asset_pointer(ASSET_XMODEL, p.add(0x48))?;
        let sz = self.u32(p.add(0x58)) as usize;
        self.read_array(p.add(0x60), sz, 1, 0)?;
        Ok(())
    }

    fn read_map_ents(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let ent_len = self.i32(hdr.add(0x10)).max(0) as usize;
        self.read_array(hdr.add(0x08), ent_len, 1, 0)?;
        self.read_map_triggers(hdr.add(0x18))?;
        let n_ctrig = self.u32(hdr.add(0x68)) as usize;
        self.read_map_triggers(hdr.add(0x68))?;
        let n_b8 = self.u32(hdr.add(0xb8)) as usize;
        self.read_array(hdr.add(0xc0), n_b8, 1, 0)?;
        self.read_array(hdr.add(0xc8), n_ctrig, 2, 1)?;
        self.read_array(hdr.add(0xd0), n_ctrig, 1, 0)?;
        self.read_array(hdr.add(0xd8), n_ctrig, 12, 3)?;
        self.read_array(hdr.add(0xe0), n_ctrig, 4, 3)?;
        self.read_array(hdr.add(0xe8), n_ctrig, 2, 1)?;
        self.read_array(hdr.add(0xf0), n_ctrig, 2, 1)?;
        self.read_array(hdr.add(0xf8), n_ctrig, 2, 1)?;
        self.read_array(hdr.add(0x100), n_ctrig, 2, 1)?;
        self.read_array(hdr.add(0x108), n_ctrig, 24, 3)?;
        self.read_array(hdr.add(0x110), n_ctrig, 2, 1)?;
        if let Some(arr) = self.read_array(hdr.add(0x118), n_ctrig, 8, 7)? {
            for i in 0..n_ctrig {
                self.read_single(arr.add(i * 8), 28, 3)?;
            }
        }
        let n120 = self.u16(hdr.add(0x120)) as usize;
        self.read_array(hdr.add(0x128), n120, 28, 3)?;
        let n130 = self.u16(hdr.add(0x130)) as usize;
        self.read_array(hdr.add(0x138), n130, 40, 3)?;
        let n140 = self.u16(hdr.add(0x140)) as usize;
        if let Some(splines) = self.read_array(hdr.add(0x148), n140, 16, 7)? {
            for i in 0..n140 {
                let s = splines.add(i * 16);
                let pc = self.u16(s) as usize;
                self.read_array(s.add(0x08), pc, 168, 3)?;
            }
        }
        let n150 = self.u32(hdr.add(0x150)) as usize;
        self.read_array(hdr.add(0x158), n150, 1, 15)?;
        let n160 = self.u32(hdr.add(0x160)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x168), n160, 56, 7)? {
            for i in 0..n160 {
                let e = arr.add(i * 56);
                if let Some(info) = self.read_single(e.add(0x20), 16, 7)? {
                    self.read_clip_info(info)?;
                }
                self.read_asset_pointer(ASSET_PHYSICSASSET, e.add(0x28))?;
            }
        }
        let n170 = self.u16(hdr.add(0x170)) as usize;
        let n172 = self.u16(hdr.add(0x172)) as usize;
        self.read_dyn_entity_defs(hdr.add(0x178), n170)?;
        self.read_dyn_entity_defs(hdr.add(0x180), n172)?;
        self.read_dyn_entity_poses(hdr.add(0x188), n170)?;
        self.read_dyn_entity_poses(hdr.add(0x198), n170)?;
        self.read_dyn_entity_poses(hdr.add(0x190), n172)?;
        self.read_dyn_entity_poses(hdr.add(0x1a0), n172)?;
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(hdr.add(0x1a8), n170, 56, 3)?;
        self.read_array(hdr.add(0x1b8), n170, 56, 3)?;
        self.read_array(hdr.add(0x1b0), n172, 56, 3)?;
        self.read_array(hdr.add(0x1c0), n172, 56, 3)?;
        self.pop_stream();
        let n174 = self.u16(hdr.add(0x174)) as usize;
        self.read_array(hdr.add(0x1d8), n174, 8, 3)?;
        self.read_array(hdr.add(0x1e0), n174, 8, 3)?;
        let n1f0 = self.u32(hdr.add(0x1f0)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x1f8), n1f0, 48, 7)? {
            for i in 0..n1f0 {
                let e = arr.add(i * 48);
                let c = self.u32(e.add(0x20)) as usize;
                self.read_array(e.add(0x28), c, 8, 3)?;
            }
        }
        self.read_array(hdr.add(0x200), n1f0, 8, 3)?;
        self.read_array(hdr.add(0x208), n1f0, 8, 3)?;
        self.read_array(hdr.add(0x210), n1f0, 1, 0)?;
        self.read_array(hdr.add(0x218), n1f0, 1, 0)?;
        let n220 = self.u32(hdr.add(0x220)) as usize;
        self.read_array(hdr.add(0x228), n220, 4, 3)?;
        let n230 = self.u32(hdr.add(0x230)) as usize;
        self.read_array(hdr.add(0x238), n230, 8, 3)?;
        let n240 = self.u32(hdr.add(0x240)) as usize;
        if let Some(insts) = self.read_array(hdr.add(0x250), n240, 464, 7)? {
            for i in 0..n240 {
                let s = insts.add(i * 464);
                self.read_scriptable_inst_part(s)?;
                self.read_scriptable_inst_part(s.add(0x80))?;
                self.read_scriptable_inst_part(s.add(0x118))?;
                self.read_string(s.add(0x1c0))?;
            }
        }
        let n258 = self.i32(hdr.add(0x258)).max(0) as usize;
        self.read_array(hdr.add(0x260), n258, 4, 3)?;
        let n268 = self.i32(hdr.add(0x268)).max(0) as usize;
        self.read_array(hdr.add(0x270), n268, 4, 3)?;
        self.read_array(hdr.add(0x278), n268, 4, 3)?;
        for k in 0..2 {
            let base = hdr.add(0x2e8 + k * 0x10);
            let c = self.u32(base.add(0x04)) as usize;
            self.read_array(base.add(0x08), c, 8, 3)?;
        }
        let n310 = self.u32(hdr.add(0x310)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x318), n310, 72, 7)? {
            for i in 0..n310 {
                let e = arr.add(i * 72);
                self.read_asset_pointer(ASSET_MAYHEM, e.add(0x20))?;
                self.read_single(e.add(0x28), 28, 3)?;
            }
        }
        let n320 = self.u32(hdr.add(0x320)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x328), n320, 56, 7)? {
            for i in 0..n320 {
                let e = arr.add(i * 56);
                let c = self.u32(e.add(0x28)) as usize;
                self.read_array(e.add(0x18), c, 16, 3)?;
            }
        }
        let n330 = self.u32(hdr.add(0x330)) as usize;
        self.read_array(hdr.add(0x338), n330, 20, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_gfx_world_draw(&mut self, d: Addr) -> Result<()> {
        let n_rp = self.u32(d) as usize;
        if let Some(rps) = self.read_array(d.add(0x08), n_rp, 48, 7)? {
            for i in 0..n_rp {
                let rp = rps.add(i * 48);
                self.read_string(rp)?;
                let c = self.u32(rp.add(0x28)) as usize;
                self.read_array(rp.add(0x20), c, 4, 3)?;
            }
        }
        self.read_asset_pointer(ASSET_IMAGE, d.add(0x10))?;
        let n18 = self.u32(d.add(0x18)) as usize;
        self.read_array(d.add(0x20), n18, 20, 3)?;
        let n28 = self.u32(d.add(0x28)) as usize;
        self.read_asset_pointer_array(d.add(0x30), n28, ASSET_IMAGE)?;
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(d.add(0x38), n28, 24, 3)?;
        self.pop_stream();
        let n40 = self.u32(d.add(0x40)) as usize;
        if let Some(arr) = self.read_array(d.add(0x48), n40, 152, 7)? {
            for i in 0..n40 {
                let e = arr.add(i * 152);
                self.read_string(e)?;
                self.read_string(e.add(0x08))?;
            }
        }
        self.read_array(d.add(0x50), n_rp, 32, 63)?;
        let n74 = self.u32(d.add(0x74)) as usize;
        self.read_array(d.add(0x78), n74, 20, 3)?;
        let n80 = self.u32(d.add(0x80)) as usize;
        self.read_array(d.add(0x88), n80, 8, 3)?;
        self.read_asset_pointer(ASSET_IMAGE, d.add(0x90))?;
        let n98 = self.u32(d.add(0x98)) as usize;
        self.read_array(d.add(0xa0), n98, 388, 3)?;
        self.read_asset_pointer(ASSET_IMAGE, d.add(0xa8))?;
        self.read_asset_pointer(ASSET_IMAGE, d.add(0xb0))?;
        let nb8 = self.u32(d.add(0xb8)) as usize;
        self.read_asset_pointer_array(d.add(0xc0), nb8, ASSET_GFXLIGHTMAP)?;
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(d.add(0xc8), nb8, 24, 3)?;
        self.pop_stream();
        for i in 0..32 {
            self.read_asset_pointer(ASSET_GFXWORLD_TRANSIENT_ZONE, d.add(0xf0 + i * 8))?;
        }
        let n1f0 = self.u32(d.add(0x1f0)) as usize;
        self.read_array(d.add(0x1f8), n1f0, 2, 3)?;
        let n208 = self.u32(d.add(0x208)) as usize;
        if let Some(vols) = self.read_array(d.add(0x210), n208, 240, 7)? {
            for i in 0..n208 {
                let v = vols.add(i * 240);
                self.read_string(v)?;
                for k in 0..4 {
                    self.read_asset_pointer(ASSET_IMAGE, v.add(0x50 + k * 0x28 + 0x08))?;
                }
            }
        }
        Ok(())
    }

    fn read_gfx_world_dpvs_30(&mut self, base: Addr, count: usize, align_mask: usize) -> Result<()> {
        for i in 0..30 {
            self.read_array(base.add(i * 8), count, 4, align_mask)?;
        }
        Ok(())
    }

    fn read_gfx_world_dpvs(&mut self, hdr: Addr) -> Result<()> {
        let n_bc8 = self.u32(hdr.add(0xbc8)) as usize;
        let n_bcc = self.u32(hdr.add(0xbcc)) as usize;
        let n_bd0 = self.u32(hdr.add(0xbd0)) as usize;
        let n_bd4 = self.u32(hdr.add(0xbd4)) as usize;
        let n_bd8 = self.u32(hdr.add(0xbd8)) as usize;
        let n_bdc = self.u32(hdr.add(0xbdc)) as usize;
        self.push_stream(BLOCK_RUNTIME);
        self.read_gfx_world_dpvs_30(hdr.add(0xbe0), n_bc8, 127)?;
        self.read_gfx_world_dpvs_30(hdr.add(0xcd0), n_bcc, 127)?;
        self.read_array(hdr.add(0xdc8), n_bd0, 4, 127)?;
        self.read_array(hdr.add(0xdd0), n_bd4, 4, 127)?;
        self.read_array(hdr.add(0xdd8), n_bd8, 4, 127)?;
        self.read_array(hdr.add(0xde0), n_bdc, 4, 127)?;
        self.pop_stream();
        let n_smod = self.u32(hdr.add(0xba0)) as usize;
        self.read_array(hdr.add(0xdc0), n_smod + 1, 4, 3)?;
        self.push_stream(BLOCK_RUNTIME);
        self.read_gfx_world_dpvs_30(hdr.add(0xde8), n_bcc, 127)?;
        self.pop_stream();
        let n_ba4 = self.u32(hdr.add(0xba4)) as usize;
        self.read_array(hdr.add(0xed8), n_ba4, 4, 3)?;
        self.read_array(hdr.add(0xee0), n_smod, 36, 3)?;
        let n_surf = self.u32(hdr.add(0x1c)) as usize;
        if let Some(surfs) = self.read_array(hdr.add(0xee8), n_surf, 48, 7)? {
            for i in 0..n_surf {
                self.read_asset_pointer(ASSET_MATERIAL, surfs.add(i * 48 + 0x18))?;
            }
        }
        self.read_array(hdr.add(0xef0), n_surf, 36, 3)?;
        if let Some(smds) = self.read_array(hdr.add(0xef8), n_smod, 184, 15)? {
            for i in 0..n_smod {
                let s = smds.add(i * 184);
                self.read_asset_pointer(ASSET_XMODEL, s.add(0x38))?;
                let nc = self.u32(s.add(0x74)) as usize;
                self.read_array(s.add(0x40), nc, 20, 3)?;
            }
        }
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(hdr.add(0xf00), n_surf, 16, 7)?;
        self.read_array(hdr.add(0xf08), n_bcc, 4, 127)?;
        self.pop_stream();
        self.read_array(hdr.add(0xf10), n_smod, 2, 1)?;
        self.push_stream(BLOCK_RUNTIME);
        let n_f18 = self.u32(hdr.add(0xf18)) as usize;
        let n_f1c = self.u32(hdr.add(0xf1c)) as usize;
        self.read_array(hdr.add(0xf20), n_f18.wrapping_mul(n_f1c), 4, 127)?;
        self.read_array(hdr.add(0xf28), n_smod, 8, 15)?;
        self.pop_stream();
        Ok(())
    }

    fn read_gfx_world(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        let n_skies = self.i32(hdr.add(0x20)).max(0) as usize;
        if let Some(skies) = self.read_array(hdr.add(0x28), n_skies, 32, 7)? {
            for i in 0..n_skies {
                let s = skies.add(i * 32);
                let sc = self.i32(s).max(0) as usize;
                self.read_array(s.add(0x08), sc, 4, 3)?;
                self.read_asset_pointer(ASSET_IMAGE, s.add(0x10))?;
            }
        }
        let n_planes = self.i32(hdr.add(0x14)).max(0) as usize;
        self.read_array(hdr.add(0x80), n_planes, 20, 3)?;
        let n_nodes = self.i32(hdr.add(0x18)).max(0) as usize;
        self.read_array(hdr.add(0x88), n_nodes, 2, 1)?;
        let cell_count = self.i32(hdr.add(0x78)).max(0) as usize;
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(hdr.add(0x90), cell_count << 9, 4, 3)?;
        self.pop_stream();
        self.read_array(hdr.add(0x98), cell_count, 4, 127)?;
        if let Some(cells) = self.read_array(hdr.add(0xa0), cell_count, 40, 7)? {
            for i in 0..cell_count {
                let c = cells.add(i * 40);
                let np = self.u16(c.add(0x18)) as usize;
                if let Some(portals) = self.read_array(c.add(0x20), np, 80, 7)? {
                    for j in 0..np {
                        let p = portals.add(j * 80);
                        let nv = (self.u8(p.add(0x34)) as i8).max(0) as usize;
                        self.read_array(p.add(0x28), nv, 12, 3)?;
                    }
                }
            }
        }
        self.read_gfx_world_draw(hdr.add(0xa8))?;
        let n_2ef = self.u8(hdr.add(0x2ef)) as usize;
        self.read_array(hdr.add(0x2f0), n_2ef, 4, 3)?;
        let n_2f8 = self.u32(hdr.add(0x2f8)) as usize;
        self.read_array(hdr.add(0x300), n_2f8, 4, 3)?;
        let n_308 = self.u32(hdr.add(0x308)) as usize;
        self.read_array(hdr.add(0x310), n_308, 1, 0)?;
        let n_85c = self.i32(hdr.add(0x85c)).max(0) as usize;
        self.read_array(hdr.add(0x890), n_85c, 4, 3)?;
        let n_898 = self.i32(hdr.add(0x898)).max(0) as usize;
        self.read_array(hdr.add(0x8a0), n_898, 1, 0)?;
        let n_8a8 = self.u32(hdr.add(0x8a8)) as usize;
        self.read_array(hdr.add(0x8b0), n_8a8, 12, 3)?;
        self.read_array(hdr.add(0x8b8), (n_8a8 + 0x2000) << 6, 1, 63)?;
        let n_8d8 = self.u32(hdr.add(0x8d8)) as usize;
        self.read_array(hdr.add(0x8e0), n_8d8 << 6, 1, 63)?;
        self.read_array(hdr.add(0x900), n_8d8, 12, 3)?;
        let n_918 = self.u32(hdr.add(0x918)) as usize;
        self.read_array(hdr.add(0x920), n_918, 88, 63)?;
        let n_928 = self.u32(hdr.add(0x928)) as usize;
        self.read_array(hdr.add(0x930), n_928, 16, 63)?;
        self.read_array(hdr.add(0x948), n_928, 16, 63)?;
        let n_92c = self.u32(hdr.add(0x92c)) as usize;
        self.read_array(hdr.add(0x960), n_92c << 6, 1, 63)?;
        let n_978 = self.u32(hdr.add(0x978)) as usize;
        self.read_array(hdr.add(0x980), n_978, 4, 63)?;
        let n_vox = self.i32(hdr.add(0x9a8)).max(0) as usize;
        if let Some(vox) = self.read_array(hdr.add(0x9b0), n_vox, 112, 7)? {
            for i in 0..n_vox {
                let v = vox.add(i * 112);
                self.read_single(v.add(0x28), 64, 15)?;
                let c0 = self.i32(v.add(0x18)).max(0) as usize;
                let c1 = self.i32(v.add(0x1c)).max(0) as usize;
                let c2 = self.i32(v.add(0x20)).max(0) as usize;
                let c3 = self.i32(v.add(0x24)).max(0) as usize;
                self.read_array(v.add(0x30), c0, 12, 3)?;
                self.read_array(v.add(0x38), c1, 16, 3)?;
                self.read_array(v.add(0x40), c2, 2, 1)?;
                self.read_array(v.add(0x48), c3, 2, 3)?;
                self.push_stream(BLOCK_RUNTIME);
                self.read_array(v.add(0x50), c1 * 2, 4, 3)?;
                self.pop_stream();
            }
        }
        let n_pl = self.u32(hdr.add(0x34)) as usize;
        if let Some(fl) = self.read_array(hdr.add(0x998), n_pl, 48, 7)? {
            for i in 0..n_pl {
                let f = fl.add(i * 48);
                let c0 = self.u32(f) as usize;
                self.read_array(f.add(0x08), c0, 2, 1)?;
                let c1 = self.u32(f.add(0x10)) as usize;
                self.read_array(f.add(0x18), c1 << 5, 1, 3)?;
            }
        }
        if let Some(lvf) = self.read_array(hdr.add(0x9a0), n_pl, 48, 7)? {
            for i in 0..n_pl {
                let f = lvf.add(i * 48);
                let c0 = self.u32(f) as usize;
                self.read_array(f.add(0x08), c0, 16, 3)?;
                let c1 = self.u32(f.add(0x10)) as usize;
                self.read_array(f.add(0x18), c1, 2, 1)?;
                let c2 = self.u32(f.add(0x20)) as usize;
                self.read_array(f.add(0x28), c2, 12, 3)?;
            }
        }
        let n_hf = self.i32(hdr.add(0x9b8)).max(0) as usize;
        if let Some(hfs) = self.read_array(hdr.add(0x9c0), n_hf, 96, 7)? {
            for i in 0..n_hf {
                self.read_asset_pointer(ASSET_IMAGE, hfs.add(i * 96 + 0x58))?;
            }
        }
        let n_9e8 = self.u32(hdr.add(0x9e8)) as usize;
        self.read_array(hdr.add(0x9f0), n_9e8, 2, 1)?;
        let n_bm = self.i32(hdr.add(0x9f8)).max(0) as usize;
        self.read_array(hdr.add(0xa00), n_bm, 60, 3)?;
        let n_mm = self.i32(hdr.add(0xa24)).max(0) as usize;
        if let Some(mms) = self.read_array(hdr.add(0xa28), n_mm, 16, 7)? {
            for i in 0..n_mm {
                self.read_asset_pointer(ASSET_MATERIAL, mms.add(i * 16))?;
            }
        }
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0xa38))?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0xa40))?;
        self.read_asset_pointer(ASSET_IMAGE, hdr.add(0xae0))?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0xae8))?;
        self.push_stream(BLOCK_RUNTIME);
        let cell_words = (cell_count + 31) >> 5;
        self.read_array(hdr.add(0xaf8), cell_words * cell_count, 4, 3)?;
        self.read_array(hdr.add(0xb00), cell_words, 4, 3)?;
        let n_f40 = self.u32(hdr.add(0xf40)) as usize;
        self.read_array(hdr.add(0xb08), n_f40, 10, 3)?;
        let n_f44 = self.u32(hdr.add(0xf44)) as usize;
        self.read_array(hdr.add(0xb10), n_f44, 6, 3)?;
        let n_b18 = self.u32(hdr.add(0xb18)) as usize;
        self.read_array(hdr.add(0xb20), n_b18, 4, 3)?;
        let n_b28 = self.u32(hdr.add(0xb28)) as usize;
        self.read_array(hdr.add(0xb30), n_b28, 4, 3)?;
        let n_b3c = self.u32(hdr.add(0xb3c)) as usize;
        self.read_array(hdr.add(0xb40), n_b3c, 4, 3)?;
        let n_b48 = self.u32(hdr.add(0xb48)) as usize;
        let n_b4c = self.u32(hdr.add(0xb4c)) as usize;
        self.read_array(hdr.add(0xb50), n_b48, 4, 3)?;
        self.read_array(hdr.add(0xb58), n_b4c, 4, 3)?;
        let n_b60 = self.u32(hdr.add(0xb60)) as usize;
        let n_b64 = self.u32(hdr.add(0xb64)) as usize;
        self.read_array(hdr.add(0xb68), n_b60, 4, 3)?;
        self.read_array(hdr.add(0xb70), n_b64, 4, 3)?;
        self.pop_stream();
        if let Some(sg) = self.read_array(hdr.add(0xb78), n_pl, 24, 7)? {
            for i in 0..n_pl {
                let s = sg.add(i * 24);
                let c0 = self.u16(s) as usize;
                let c1 = self.u16(s.add(0x02)) as usize;
                self.read_array(s.add(0x08), c0, 4, 3)?;
                self.read_array(s.add(0x10), c1, 2, 1)?;
            }
        }
        if let Some(lr) = self.read_array(hdr.add(0xb80), n_pl, 16, 7)? {
            for i in 0..n_pl {
                let r = lr.add(i * 16);
                let hc = self.u32(r) as usize;
                if let Some(hulls) = self.read_array(r.add(0x08), hc, 88, 7)? {
                    for j in 0..hc {
                        let h = hulls.add(j * 88);
                        let ac = self.u32(h.add(0x48)) as usize;
                        self.read_array(h.add(0x50), ac, 20, 3)?;
                    }
                }
            }
        }
        let n_b88 = self.u16(hdr.add(0xb88)) as usize;
        self.read_array(hdr.add(0xb90), n_b88, 28, 3)?;
        let n_b8a = self.u16(hdr.add(0xb8a)) as usize;
        self.read_array(hdr.add(0xb98), n_b8a, 2, 1)?;
        self.read_gfx_world_dpvs(hdr)?;
        self.push_stream(BLOCK_RUNTIME);
        let n_f38 = self.u32(hdr.add(0xf38)) as usize;
        let n_f3c = self.u32(hdr.add(0xf3c)) as usize;
        self.read_array(hdr.add(0xf48), cell_count.wrapping_mul(n_f38), 4, 3)?;
        self.read_array(hdr.add(0xf50), cell_count.wrapping_mul(n_f3c), 4, 3)?;
        for i in 0..30 {
            self.read_array(hdr.add(0xf58 + i * 8), n_f38 << 5, 1, 15)?;
            self.read_array(hdr.add(0x1048 + i * 8), n_f3c << 5, 1, 15)?;
        }
        self.pop_stream();
        let n_113c = self.u32(hdr.add(0x113c)) as usize;
        self.read_array(hdr.add(0x1140), n_113c, 68, 3)?;
        let n_1148 = self.u32(hdr.add(0x1148)) as usize;
        self.read_array(hdr.add(0x1150), n_1148, 32, 3)?;
        let n_1158 = self.u32(hdr.add(0x1158)) as usize;
        self.read_array(hdr.add(0x1160), n_1158, 1, 15)?;
        let n_1170 = self.u32(hdr.add(0x1170)) as usize;
        self.read_array(hdr.add(0x1178), n_1170, 40, 3)?;
        let n_1180 = self.u32(hdr.add(0x1180)) as usize;
        self.read_array(hdr.add(0x1188), n_1180, 1, 15)?;
        let n_1198 = self.u32(hdr.add(0x1198)) as usize;
        self.read_array(hdr.add(0x11a0), n_1198, 1, 15)?;
        self.pop_stream();
        Ok(())
    }

    fn read_gfx_world_tr(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let vcnt = self.u32(hdr.add(0x0c)) as usize;
        self.read_array(hdr.add(0x10), vcnt, 44, 3)?;
        let vld_sz = self.u32(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x28), vld_sz, 1, 3)?;
        let cell_cnt = self.u32(hdr.add(0x38)) as usize;
        let counts = self.read_array(hdr.add(0x40), cell_cnt, 4, 3)?;
        let trees = self.read_array(hdr.add(0x48), cell_cnt, 8, 127)?;
        if let (Some(c_arr), Some(t_arr)) = (counts, trees) {
            for i in 0..cell_cnt {
                let n = self.i32(c_arr.add(i * 4)).max(0) as usize;
                let slot = t_arr.add(i * 8);
                let raw = self.u64(slot);
                if raw != 0 && !is_alias(raw) {
                    self.align(7);
                    self.push_stream(BLOCK_TEMP);
                    self.align(3);
                    self.read_bytes(4)?;
                    self.pop_stream();
                }
                if let Some(nodes) = self.read_array(slot, n, 56, 0)? {
                    for j in 0..n {
                        let nd = nodes.add(j * 56);
                        let sc = self.u16(nd.add(0x20)) as usize;
                        self.read_array(nd.add(0x28), sc, 2, 1)?;
                    }
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_anim_class_runtime_arr(&mut self, field: Addr, count: usize) -> Result<()> {
        self.push_stream(BLOCK_RUNTIME);
        self.read_array(field, count, 8, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_anim_class(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        if let Some(asm) = self.read_single(hdr.add(0x08), 24, 7)? {
            // sub_1408be0dc: states (+0x04 u16 count, +0x08 ptr -> 48B)
            let n_st = self.u16(asm.add(0x04)) as usize;
            if let Some(sts) = self.read_array(asm.add(0x08), n_st, 48, 7)? {
                for i in 0..n_st {
                    let s = sts.add(i * 48);
                    let c1 = (self.u8(s.add(0x11)) as i8).max(0) as usize;
                    self.read_array(s.add(0x18), c1, 8, 3)?;
                    self.read_anim_class_runtime_arr(s.add(0x20), c1)?;
                    let c2 = (self.u8(s.add(0x12)) as i8).max(0) as usize;
                    if let Some(sub) = self.read_array(s.add(0x28), c2, 16, 7)? {
                        for j in 0..c2 {
                            let e = sub.add(j * 16);
                            let sc = (self.u8(e.add(0x04)) as i8).max(0) as usize;
                            self.read_array(e.add(0x08), sc, 8, 3)?;
                        }
                    }
                }
            }
            // sub_1408bdf90: subtrees (+0x06 u16 count, +0x10 ptr -> 48B)
            let n_sub = self.u16(asm.add(0x06)) as usize;
            if let Some(subs) = self.read_array(asm.add(0x10), n_sub, 48, 7)? {
                for i in 0..n_sub {
                    let s = subs.add(i * 48);
                    let c = self.i32(s.add(0x08)).max(0) as usize;
                    self.read_array(s.add(0x10), c, 4, 3)?;
                    self.read_anim_class_runtime_arr(s.add(0x20), c)?;
                    self.read_anim_class_runtime_arr(s.add(0x28), c)?;
                }
            }
        }
        self.read_asset_pointer(ASSET_SCRIPTABLE, hdr.add(0x18))?;
        let n20 = self.u16(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x28), n20, 4, 3)?;
        self.read_array(hdr.add(0x30), n20, 4, 3)?;
        self.read_array(hdr.add(0x38), n20, 4, 3)?;
        let n22 = self.u16(hdr.add(0x22)) as usize;
        self.read_array(hdr.add(0x40), n22, 4, 3)?;
        if let Some(fxs) = self.read_array(hdr.add(0x48), n22, 16, 7)? {
            for i in 0..n22 {
                self.read_fx_combined(fxs.add(i * 16))?;
            }
        }
        self.read_array(hdr.add(0x50), n22, 4, 3)?;
        self.pop_stream();
        Ok(())
    }

    fn read_player_anim_sub(&mut self, field: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(field, count, 32, 7)? {
            for i in 0..count {
                let e = arr.add(i * 32);
                let c0 = self.u32(e.add(0x04)) as usize;
                let c1 = self.u32(e.add(0x08)) as usize;
                self.read_array(e.add(0x10), c0, 4, 3)?;
                self.read_array(e.add(0x18), c1, 4, 3)?;
            }
        }
        Ok(())
    }

    fn read_player_anim(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n08 = self.u32(hdr.add(0x08)) as usize;
        self.read_array(hdr.add(0x30), n08, 80, 3)?;
        self.read_player_anim_sub(hdr.add(0x38), 0x79)?;
        self.read_player_anim_sub(hdr.add(0x40), 0x37)?;
        let n0c = self.u32(hdr.add(0x0c)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x48), n0c, 24, 7)? {
            for i in 0..n0c {
                let e = arr.add(i * 24);
                let c0 = self.u32(e) as usize;
                let c1 = self.u32(e.add(0x04)) as usize;
                self.read_array(e.add(0x08), c0, 20, 3)?;
                self.read_array(e.add(0x10), c1, 6, 3)?;
            }
        }
        let n10 = self.u32(hdr.add(0x10)) as usize;
        self.read_array(hdr.add(0x50), n10, 12, 3)?;
        let n14 = self.u32(hdr.add(0x14)) as usize;
        self.read_array(hdr.add(0x58), n14, 4, 3)?;
        let n18 = self.u32(hdr.add(0x18)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x60), n18, 16, 7)? {
            for i in 0..n18 {
                let e = arr.add(i * 16);
                let c = self.u32(e) as usize;
                self.read_array(e.add(0x08), c, 2, 1)?;
            }
        }
        let n1c = self.u32(hdr.add(0x1c)) as usize;
        self.read_array(hdr.add(0x68), n1c, 16, 3)?;
        let n20 = self.u32(hdr.add(0x20)) as usize;
        self.read_array(hdr.add(0x70), n20, 4, 3)?;
        let n24 = self.u32(hdr.add(0x24)) as usize;
        self.read_array(hdr.add(0x78), n24, 48, 3)?;
        self.read_array(hdr.add(0x80), n08, 2, 1)?;
        let n28 = self.u32(hdr.add(0x28)) as usize;
        self.read_array(hdr.add(0x88), n28, 2, 1)?;
        self.read_array(hdr.add(0x90), n08, 2, 1)?;
        let n2c = self.u32(hdr.add(0x2c)) as usize;
        self.read_array(hdr.add(0x98), n2c, 2, 1)?;
        let na0 = self.u32(hdr.add(0xa0)) as usize;
        self.read_asset_pointer_array(hdr.add(0xa8), na0, ASSET_XANIMPARTS)?;
        self.pop_stream();
        Ok(())
    }

    fn read_weapon_attachment(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x08))?;
        self.read_asset_pointer(ASSET_XMODEL, hdr.add(0x30))?;
        self.read_asset_pointer(ASSET_XMODEL, hdr.add(0x38))?;
        let n_var = self.u32(hdr.add(0x50)) as usize;
        self.read_asset_pointer_array(hdr.add(0x40), n_var, ASSET_XMODEL)?;
        self.read_asset_pointer_array(hdr.add(0x48), n_var, ASSET_XMODEL)?;
        let n_wm = self.u32(hdr.add(0x68)) as usize;
        self.read_asset_pointer_array(hdr.add(0x58), n_wm, ASSET_MATERIAL)?;
        let n_vm = self.u32(hdr.add(0x6c)) as usize;
        self.read_asset_pointer_array(hdr.add(0x60), n_vm, ASSET_MATERIAL)?;
        let n_ret = self.i32(hdr.add(0x24)).max(0) as usize;
        self.read_asset_pointer_array(hdr.add(0x78), n_ret, ASSET_RETICLE)?;
        let n_aret = self.i32(hdr.add(0x28)).max(0) as usize;
        self.read_asset_pointer_array(hdr.add(0x80), n_aret, ASSET_RETICLE)?;
        self.read_single(hdr.add(0x88), 20, 3)?;
        if let Some(tr) = self.read_single(hdr.add(0x90), 16, 7)? {
            self.read_asset_pointer(ASSET_TRACER, tr)?;
        }
        self.read_single(hdr.add(0x98), 12, 3)?;
        self.read_single(hdr.add(0xa0), 20, 3)?;
        self.read_single(hdr.add(0xa8), 1, 0)?;
        self.read_single(hdr.add(0xb0), 3, 0)?;
        self.read_single(hdr.add(0xb8), 3, 0)?;
        if let Some(g) = self.read_single(hdr.add(0xc8), 56, 7)? {
            self.read_asset_pointer(ASSET_MATERIAL, g.add(0x10))?;
            self.read_asset_pointer(ASSET_MATERIAL, g.add(0x18))?;
            self.read_asset_pointer(ASSET_MATERIAL, g.add(0x20))?;
            self.read_string(g.add(0x30))?;
        }
        if let Some(l) = self.read_single(hdr.add(0xc0), 24, 7)? {
            self.read_asset_pointer(ASSET_LASER, l)?;
            self.read_asset_pointer(ASSET_LASER, l.add(0x08))?;
        }
        self.read_single(hdr.add(0xd0), 32, 3)?;
        self.read_single(hdr.add(0xd8), 32, 3)?;
        if let Some(u) = self.read_single(hdr.add(0xe0), 200, 7)? {
            self.read_asset_pointer(ASSET_MATERIAL, u)?;
        }
        self.read_single(hdr.add(0xe8), 28, 3)?;
        self.read_single(hdr.add(0xf0), 68, 3)?;
        self.read_single(hdr.add(0xf8), 24, 3)?;
        self.read_single(hdr.add(0x100), 88, 3)?;
        self.read_single(hdr.add(0x108), 88, 3)?;
        self.read_single(hdr.add(0x110), 24, 3)?;
        self.read_single(hdr.add(0x118), 24, 3)?;
        self.read_single(hdr.add(0x120), 72, 3)?;
        self.read_single(hdr.add(0x128), 20, 3)?;
        self.read_single(hdr.add(0x130), 88, 3)?;
        self.read_single(hdr.add(0x138), 56, 3)?;
        if let Some(o) = self.read_single(hdr.add(0x140), 64, 7)? {
            self.read_asset_pointer(ASSET_MATERIAL, o)?;
            self.read_asset_pointer(ASSET_MATERIAL, o.add(0x08))?;
            self.read_asset_pointer(ASSET_MATERIAL, o.add(0x10))?;
            self.read_asset_pointer(ASSET_MATERIAL, o.add(0x18))?;
        }
        self.read_single(hdr.add(0x148), 128, 3)?;
        if let Some(o) = self.read_single(hdr.add(0x150), 64, 7)? {
            for off in [0x00, 0x08, 0x10, 0x18, 0x28, 0x30] {
                self.read_asset_pointer(ASSET_MATERIAL, o.add(off))?;
            }
        }
        if let Some(d) = self.read_single(hdr.add(0x158), 16, 7)? {
            self.read_asset_pointer(ASSET_RUMBLE, d)?;
            self.read_asset_pointer(ASSET_RUMBLE, d.add(0x08))?;
        }
        if let Some(p) = self.read_single(hdr.add(0x160), 248, 7)? {
            self.read_asset_pointer(ASSET_XMODEL, p.add(0x28))?;
            self.read_fx_combined(p.add(0x38))?;
            self.read_string(p.add(0x50))?;
            self.read_fx_combined(p.add(0x58))?;
            self.read_string(p.add(0x68))?;
            self.read_fx_combined(p.add(0x80))?;
            self.read_fx_combined(p.add(0x90))?;
            self.read_fx_combined(p.add(0xa0))?;
            self.read_fx_combined(p.add(0xb8))?;
            self.read_string(p.add(0xc8))?;
        }
        if let Some(c) = self.read_single(hdr.add(0x168), 144, 7)? {
            self.read_fx_combined(c.add(0x20))?;
            for off in [0x30, 0x38, 0x40, 0x48, 0x50, 0x58, 0x60, 0x68, 0x70, 0x78] {
                self.read_string(c.add(off))?;
            }
            self.read_asset_pointer(ASSET_RUMBLE, c.add(0x88))?;
        }
        self.read_single(hdr.add(0x170), 32, 3)?;
        self.read_single(hdr.add(0x178), 20, 3)?;
        self.read_single(hdr.add(0x180), 12, 3)?;
        self.read_single(hdr.add(0x188), 8, 3)?;
        self.read_array(hdr.add(0x190), 22, 4, 3)?;
        self.read_string(hdr.add(0x200))?;
        self.read_string(hdr.add(0x208))?;
        self.read_string(hdr.add(0x210))?;
        self.pop_stream();
        Ok(())
    }

    fn read_weapon_def_inner(&mut self, w: Addr, knot_counts: [usize; 2]) -> Result<()> {
        self.read_string(w)?;
        for i in 0..14 {
            self.read_asset_pointer(ASSET_XMODEL, w.add(0x08 + i * 8))?;
        }
        let n_var = self.u32(w.add(0xa8)) as usize;
        for off in [0x78, 0x80, 0x88, 0x90, 0x98, 0xa0] {
            self.read_asset_pointer_array(w.add(off), n_var, ASSET_XMODEL)?;
        }
        for i in 0..16 {
            self.read_asset_pointer(ASSET_MATERIAL, w.add(0xb0 + i * 8))?;
        }
        for i in 0..16 {
            self.read_asset_pointer(ASSET_MATERIAL, w.add(0x130 + i * 8))?;
        }
        self.read_asset_pointer(ASSET_ANIM_PACKAGE, w.add(0x1c0))?;
        self.read_asset_pointer(ASSET_ANIM_PACKAGE, w.add(0x1c8))?;
        self.read_asset_pointer(ASSET_ANIM_PACKAGE, w.add(0x1d0))?;
        self.read_string(w.add(0x1f0))?;
        self.read_array(w.add(0x1f8), 16, 4, 3)?;
        self.read_array(w.add(0x200), 16, 4, 3)?;
        self.read_array(w.add(0x208), 16, 4, 3)?;
        if let Some(fxs) = self.read_array(w.add(0x210), 16, 16, 7)? {
            for i in 0..16 {
                self.read_fx_combined(fxs.add(i * 16))?;
            }
        }
        self.read_array(w.add(0x218), 16, 4, 3)?;
        self.read_asset_pointer(ASSET_MATERIAL, w.add(0x258))?;
        self.read_asset_pointer(ASSET_VFX_PACKAGE, w.add(0x350))?;
        self.read_asset_pointer(ASSET_SFX_PACKAGE, w.add(0x358))?;
        for off in [0x368, 0x370, 0x378] {
            self.read_asset_pointer(ASSET_MATERIAL, w.add(off))?;
        }
        for off in [0x438, 0x440, 0x448, 0x450] {
            self.read_asset_pointer(ASSET_XMODEL, w.add(off))?;
        }
        for off in [0x458, 0x460, 0x468, 0x470, 0x480] {
            self.read_asset_pointer(ASSET_MATERIAL, w.add(off))?;
        }
        self.read_string(w.add(0x498))?;
        self.read_string(w.add(0x4b0))?;
        for off in [0x520, 0x528, 0x530, 0x538] {
            self.read_asset_pointer(ASSET_MATERIAL, w.add(off))?;
        }
        self.read_asset_pointer(ASSET_XMODEL, w.add(0x6b8))?;
        self.read_fx_combined(w.add(0x6c8))?;
        self.read_fx_combined(w.add(0x6d8))?;
        self.read_array(w.add(0x700), 64, 4, 3)?;
        self.read_array(w.add(0x708), 64, 4, 3)?;
        self.read_fx_combined(w.add(0x710))?;
        self.read_fx_combined(w.add(0x720))?;
        self.read_fx_combined(w.add(0x730))?;
        self.read_fx_combined(w.add(0x758))?;
        for i in 0..2 {
            self.read_string(w.add(0x838 + i * 8))?;
            self.read_array(w.add(0x848 + i * 8), knot_counts[i], 8, 3)?;
        }
        self.read_string(w.add(0x8a8))?;
        self.read_string(w.add(0x8b0))?;
        self.read_string(w.add(0x8d8))?;
        self.read_array(w.add(0x940), 22, 4, 3)?;
        self.read_array(w.add(0x948), 22, 1, 0)?;
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0x978))?;
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0x980))?;
        self.read_asset_pointer(ASSET_TRACER, w.add(0x990))?;
        self.read_asset_pointer(ASSET_TRACER, w.add(0x998))?;
        self.read_asset_pointer(ASSET_LASER, w.add(0x9a0))?;
        self.read_asset_pointer(ASSET_LASER, w.add(0x9a8))?;
        self.read_string(w.add(0x9d8))?;
        self.read_fx_combined(w.add(0x9e0))?;
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0x9f0))?;
        self.read_string(w.add(0xa08))?;
        for i in 0..4 {
            self.read_string(w.add(0xa10 + i * 8))?;
        }
        for i in 0..4 {
            self.read_string(w.add(0xa30 + i * 8))?;
        }
        self.read_string(w.add(0xa50))?;
        self.read_string(w.add(0xa58))?;
        for off in [0xae0, 0xae8, 0xaf0, 0xaf8, 0xb00] {
            self.read_asset_pointer(ASSET_GESTURE, w.add(off))?;
        }
        self.read_fx_combined(w.add(0xb08))?;
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0xb28))?;
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0xb40))?;
        for off in [0xc88, 0xc98, 0xca8, 0xcb8] {
            self.read_asset_pointer(ASSET_GESTURE, w.add(off))?;
        }
        self.read_string(w.add(0xcc8))?;
        self.read_string(w.add(0xcd8))?;
        self.read_fx_combined(w.add(0xce8))?;
        self.read_fx_combined(w.add(0xd28))?;
        for off in [0xd38, 0xd40, 0xd48, 0xd50, 0xd58, 0xd60, 0xd68, 0xd70, 0xd78, 0xd80] {
            self.read_string(w.add(off))?;
        }
        self.read_asset_pointer(ASSET_RUMBLE, w.add(0xd90))?;
        self.read_asset_pointer(ASSET_XMODEL, w.add(0xda0))?;
        self.read_fx_combined(w.add(0xe00))?;
        for i in 0..21 {
            let e = w.add(0xe20 + i * 0x18);
            self.read_asset_pointer(ASSET_ANIM_PACKAGE, e.add(0x08))?;
            self.read_asset_pointer(ASSET_ANIM_PACKAGE, e.add(0x10))?;
        }
        for i in 0..21 {
            let e = w.add(0x1018 + i * 0x18);
            self.read_asset_pointer(ASSET_SFX_PACKAGE, e.add(0x08))?;
            self.read_asset_pointer(ASSET_SFX_PACKAGE, e.add(0x10))?;
        }
        for i in 0..21 {
            let e = w.add(0x1210 + i * 0x18);
            self.read_asset_pointer(ASSET_VFX_PACKAGE, e.add(0x08))?;
            self.read_asset_pointer(ASSET_VFX_PACKAGE, e.add(0x10))?;
        }
        Ok(())
    }

    fn read_weapon_def(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let knots = [
            self.u16(hdr.add(0xfc)) as usize,
            self.u16(hdr.add(0xfe)) as usize,
        ];
        if let Some(wd) = self.read_single(hdr.add(0x08), 5144, 7)? {
            self.read_weapon_def_inner(wd, knots)?;
        }
        self.read_string(hdr.add(0x10))?;
        self.read_string(hdr.add(0x18))?;
        self.read_array(hdr.add(0x20), 32, 4, 3)?;
        for (c_off, p_off) in [
            (0x28, 0x48),
            (0x2c, 0x50),
            (0x30, 0x58),
            (0x34, 0x60),
            (0x38, 0x68),
            (0x3c, 0x70),
        ] {
            let cnt = self.u32(hdr.add(c_off)) as usize;
            self.read_asset_pointer_array(hdr.add(p_off), cnt, ASSET_ATTACHMENT)?;
        }
        let n78 = self.u32(hdr.add(0x78)) as usize;
        self.read_array(hdr.add(0x80), n78, 4, 3)?;
        self.read_array(hdr.add(0x88), n78, 4, 3)?;
        let n90 = self.u32(hdr.add(0x90)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x98), n90, 24, 7)? {
            for i in 0..n90 {
                let e = arr.add(i * 24);
                let c = self.u32(e) as usize;
                self.read_array(e.add(0x08), c, 4, 3)?;
                self.read_array(e.add(0x10), c, 4, 3)?;
            }
        }
        let na0 = self.u32(hdr.add(0xa0)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0xa8), na0, 24, 7)? {
            for i in 0..na0 {
                let e = arr.add(i * 24);
                let c = self.u32(e) as usize;
                self.read_array(e.add(0x08), c, 4, 3)?;
                self.read_array(e.add(0x10), c, 4, 3)?;
            }
        }
        self.read_string(hdr.add(0xd8))?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0xe0))?;
        self.read_asset_pointer(ASSET_MATERIAL, hdr.add(0xe8))?;
        self.read_array(hdr.add(0x100), knots[0], 8, 3)?;
        self.read_array(hdr.add(0x108), knots[1], 8, 3)?;
        self.read_string(hdr.add(0x118))?;
        self.read_string(hdr.add(0x120))?;
        self.read_string(hdr.add(0x128))?;
        self.read_string(hdr.add(0x130))?;
        self.pop_stream();
        Ok(())
    }

    fn read_particle_curves(&mut self, base: Addr, count: usize) -> Result<()> {
        for i in 0..count {
            let c = base.add(i * 16);
            let n = self.i32(c.add(0x08)).max(0) as usize;
            self.read_array(c, n, 16, 15)?;
        }
        Ok(())
    }

    fn read_particle_assets(&mut self, ty: u16, list: Addr) -> Result<()> {
        let cnt = self.i32(list.add(0x08)).max(0) as usize;
        if let Some(arr) = self.read_array(list, cnt, 32, 7)? {
            for i in 0..cnt {
                let item = arr.add(i * 32);
                match ty {
                    2 | 20 | 48 | 49 | 50 | 51 | 52 | 53 => {
                        self.read_asset_pointer(ASSET_VFX, item)?;
                    }
                    5 => {
                        for k in 0..3 {
                            self.read_asset_pointer(ASSET_MATERIAL, item.add(k * 8))?;
                        }
                    }
                    8 | 9 => self.read_asset_pointer(ASSET_LIGHT_DEF, item)?,
                    10 => self.read_asset_pointer(ASSET_MATERIAL, item)?,
                    12 | 26 => self.read_asset_pointer(ASSET_XMODEL, item)?,
                    15 => self.read_asset_pointer(ASSET_PARTICLE_SIM_ANIMATION, item)?,
                    21 => {
                        self.read_string(item)?;
                    }
                    29 => self.read_asset_pointer(ASSET_VECTORFIELD, item)?,
                    40 => {
                        self.read_asset_pointer(ASSET_PHYSICS_FX_PIPELINE, item)?;
                        self.read_asset_pointer(ASSET_PHYSICS_FX_SHAPE, item.add(0x08))?;
                    }
                    _ => bail!("unknown IW7 ParticleModuleDef asset type {ty}"),
                }
            }
        }
        Ok(())
    }

    fn read_particle_module(&mut self, m: Addr) -> Result<()> {
        let ty = self.u16(m);
        match ty {
            2 => self.read_particle_assets(ty, m.add(0x70))?,
            4 | 34 | 35 | 38 | 39 | 43 => self.read_particle_curves(m.add(0x20), 2)?,
            5 => self.read_particle_assets(ty, m.add(0x30))?,
            6 => self.read_particle_curves(m.add(0x60), 4)?,
            8 | 15 => self.read_particle_assets(ty, m.add(0x18))?,
            9 => self.read_particle_assets(ty, m.add(0x50))?,
            10 | 12 | 20 | 21 | 29 | 40 => self.read_particle_assets(ty, m.add(0x20))?,
            22 => self.read_particle_curves(m.add(0x20), 1)?,
            26 => {
                self.read_particle_assets(ty, m.add(0x38))?;
                let c = self.u32(m.add(0x30)) as usize;
                self.read_array(m.add(0x48), c, 16, 3)?;
            }
            32 => self.read_particle_curves(m.add(0x20), 8)?,
            42 | 44 | 45 | 47 => self.read_particle_curves(m.add(0x20), 6)?,
            48 | 49 | 50 | 51 | 52 | 53 => self.read_particle_assets(ty, m.add(0x28))?,
            _ => {}
        }
        Ok(())
    }

    fn read_particle_system(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_emit = self.i32(hdr.add(0x1c)).max(0) as usize;
        if let Some(emits) = self.read_array(hdr.add(0x08), n_emit, 144, 15)? {
            for i in 0..n_emit {
                let e = emits.add(i * 144);
                let n_st = self.i32(e.add(0x08)).max(0) as usize;
                if let Some(states) = self.read_array(e, n_st, 32, 15)? {
                    for j in 0..n_st {
                        let s = states.add(j * 32);
                        if let Some(groups) = self.read_array(s, 3, 16, 15)? {
                            for g_idx in 0..3 {
                                let g = groups.add(g_idx * 16);
                                let n_mod = self.i32(g.add(0x08)).max(0) as usize;
                                if let Some(mods) = self.read_array(g, n_mod, 160, 15)? {
                                    for k in 0..n_mod {
                                        self.read_particle_module(mods.add(k * 160))?;
                                    }
                                }
                            }
                        }
                    }
                }
                let n_fade = self.i32(e.add(0x58)).max(0) as usize;
                self.read_array(e.add(0x50), n_fade, 16, 15)?;
            }
        }
        let n_in = self.i32(hdr.add(0x20)).max(0) as usize;
        self.read_array(hdr.add(0x10), n_in, 48, 15)?;
        self.pop_stream();
        Ok(())
    }

    fn read_fx_visual(&mut self, elem_type: u8, slot: Addr) -> Result<()> {
        if self.u64(slot) == 0 {
            return Ok(());
        }
        match elem_type {
            5 => self.read_asset_pointer(ASSET_PARTICLE_SIM_ANIMATION, slot)?,
            9 => self.read_asset_pointer(ASSET_XMODEL, slot)?,
            10 => {}
            11 => self.read_asset_pointer(ASSET_LIGHT_DEF, slot)?,
            12 | 14 | 15 => {
                self.read_string(slot)?;
            }
            _ => self.read_asset_pointer(ASSET_MATERIAL, slot)?,
        }
        Ok(())
    }

    fn read_fx_effect_def(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n_elems = (self.i32(hdr.add(0x14))
            + self.i32(hdr.add(0x18))
            + self.i32(hdr.add(0x1c)))
        .max(0) as usize;
        if let Some(elems) = self.read_array(hdr.add(0x38), n_elems, 304, 7)? {
            for i in 0..n_elems {
                let e = elems.add(i * 304);
                let n_vel = self.u8(e.add(0xb8)) as usize + 1;
                self.read_array(e.add(0xc0), n_vel, 96, 3)?;
                let n_vis = self.u8(e.add(0xb9)) as usize + 1;
                self.read_array(e.add(0xc8), n_vis, 72, 3)?;
                let elem_type = self.u8(e.add(0xb6));
                let vis_cnt = self.u8(e.add(0xb7)) as usize;
                if elem_type == 13 {
                    if let Some(marks) = self.read_array(e.add(0xd0), vis_cnt, 24, 7)? {
                        for j in 0..vis_cnt {
                            let m = marks.add(j * 24);
                            self.read_asset_pointer(ASSET_MATERIAL, m)?;
                            self.read_asset_pointer(ASSET_MATERIAL, m.add(0x08))?;
                            self.read_asset_pointer(ASSET_MATERIAL, m.add(0x10))?;
                        }
                    }
                } else if vis_cnt > 1 {
                    if let Some(arr) = self.read_array(e.add(0xd0), vis_cnt, 8, 7)? {
                        for j in 0..vis_cnt {
                            self.read_fx_visual(elem_type, arr.add(j * 8))?;
                        }
                    }
                } else {
                    self.read_fx_visual(elem_type, e.add(0xd0))?;
                }
                self.read_string(e.add(0xf0))?;
                self.read_string(e.add(0xf8))?;
                self.read_string(e.add(0x100))?;
                let ext = e.add(0x118);
                if self.u64(ext) != 0 {
                    match elem_type {
                        3 => {
                            if let Some(tr) = self.read_single(ext, 48, 7)? {
                                let vc = self.i32(tr.add(0x14)).max(0) as usize;
                                self.read_array(tr.add(0x18), vc, 24, 3)?;
                                let ic = self.i32(tr.add(0x20)).max(0) as usize;
                                self.read_array(tr.add(0x28), ic, 2, 1)?;
                            }
                        }
                        4 => {
                            if let Some(cl) = self.read_single(ext, 112, 7)? {
                                let c0 = (self.i32(cl.add(0x40)) + 1).max(0) as usize;
                                let c1 = (self.i32(cl.add(0x44)) + 1).max(0) as usize;
                                let c2 = (self.i32(cl.add(0x48)) + 1).max(0) as usize;
                                let c3 = (self.i32(cl.add(0x4c)) + 1).max(0) as usize;
                                self.read_array(cl.add(0x50), c0, 4, 3)?;
                                self.read_array(cl.add(0x58), c1, 4, 3)?;
                                self.read_array(cl.add(0x60), c2, 4, 3)?;
                                self.read_array(cl.add(0x68), c3, 4, 3)?;
                            }
                        }
                        8 => {
                            self.read_single(ext, 52, 3)?;
                        }
                        11 => {
                            self.read_single(ext, 24, 3)?;
                        }
                        _ => {
                            self.read_single(ext, 1, 0)?;
                        }
                    }
                }
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn read_vehicle(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_string(hdr.add(0x10))?;
        self.read_fx_combined(hdr.add(0x2e8))?;
        self.read_fx_combined(hdr.add(0x2f8))?;
        let mut off = 0x508usize;
        while off < 0x718 {
            self.read_asset_pointer(ASSET_XANIMPARTS, hdr.add(off))?;
            off += 8;
        }
        self.read_fx_combined(hdr.add(0x718))?;
        self.read_fx_combined(hdr.add(0x728))?;
        for o in [0x738, 0x740, 0x748, 0x750] {
            self.read_asset_pointer(ASSET_RUMBLE, hdr.add(o))?;
        }
        for o in [
            0x758, 0x768, 0x778, 0x790, 0x7a8, 0x7b8, 0x7c8, 0x7d0, 0x7d8, 0x7e0, 0x7e8, 0x7f0,
            0x7f8, 0x800, 0x808, 0x810, 0x818, 0x828, 0x830, 0x8e8,
        ] {
            self.read_string(hdr.add(o))?;
        }
        self.read_asset_pointer(ASSET_WEAPON, hdr.add(0x8f0))?;
        self.read_string(hdr.add(0x920))?;
        self.read_string(hdr.add(0x928))?;
        self.read_fx_combined(hdr.add(0x958))?;
        self.read_fx_combined(hdr.add(0x968))?;
        for o in [0x978, 0x980, 0x988, 0x990] {
            self.read_asset_pointer(ASSET_MATERIAL, hdr.add(o))?;
        }
        for o in [
            0x9a0, 0x9a8, 0x9b0, 0x9b8, 0x9c8, 0x9d8, 0x9e0, 0x9e8, 0x9f0, 0xa00, 0xa10, 0xa20,
            0xa30, 0xa40, 0xa50, 0xa68, 0xa80, 0xa88,
        ] {
            self.read_string(hdr.add(o))?;
        }
        self.pop_stream();
        Ok(())
    }

    fn read_scriptable_event_common(&mut self, field: Addr) -> Result<()> {
        if let Some(c) = self.read_single(field, 16, 7)? {
            self.read_string(c)?;
        }
        Ok(())
    }

    fn read_scriptable_events(&mut self, field: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(field, count, 176, 7)? {
            for i in 0..count {
                self.read_scriptable_event(arr.add(i * 176))?;
            }
        }
        Ok(())
    }

    fn read_scriptable_event_sub_c10(&mut self, p: Addr) -> Result<()> {
        self.read_string(p)?;
        let kind = self.i32(p.add(0x10));
        if kind <= 3 {
            if let Some(s) = self.read_single(p.add(0x18), 16, 7)? {
                self.read_string(s)?;
            }
            if kind == 3 {
                let c = self.u32(p.add(0x20)) as usize;
                self.read_array(p.add(0x28), c, 4, 3)?;
            }
        }
        Ok(())
    }

    fn read_scriptable_event(&mut self, ev: Addr) -> Result<()> {
        self.read_string(ev)?;
        let ty = self.i32(ev.add(0x10));
        let common = ev.add(0x18);
        match ty {
            0 | 9 | 18 => {
                self.read_scriptable_event_common(common)?;
                self.read_scriptable_event_sub_c10(ev.add(0x20))?;
            }
            1 | 15 | 20 | 21 | 22 | 26 => {
                self.read_scriptable_event_common(common)?;
            }
            2 => {
                self.read_scriptable_event_common(common)?;
                let c0 = self.u32(ev.add(0x24)) as usize;
                self.read_scriptable_events(ev.add(0x28), c0)?;
                let c1 = self.u32(ev.add(0x30)) as usize;
                self.read_scriptable_events(ev.add(0x38), c1)?;
            }
            3 | 7 | 14 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x20))?;
            }
            4 => {
                self.read_scriptable_event_common(common)?;
                self.read_asset_pointer(ASSET_XMODEL, ev.add(0x20))?;
            }
            5 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x20))?;
            }
            6 => {
                self.read_scriptable_event_common(common)?;
                self.read_asset_pointer(ASSET_XANIMPARTS, ev.add(0x20))?;
                let c = self.u32(ev.add(0x44)) as usize;
                self.read_scriptable_events(ev.add(0x48), c)?;
            }
            8 => {
                self.read_scriptable_event_common(common)?;
                let cnt = self.u32(ev.add(0x20)) as usize;
                if let Some(arr) = self.read_array(ev.add(0x28), cnt, 32, 7)? {
                    for i in 0..cnt {
                        let e = arr.add(i * 32);
                        self.read_string(e.add(0x08))?;
                        let sc = self.u32(e.add(0x14)) as usize;
                        self.read_scriptable_events(e.add(0x18), sc)?;
                    }
                }
            }
            10 => {
                self.read_scriptable_event_common(common)?;
                self.read_asset_pointer(ASSET_XMODEL, ev.add(0x28))?;
                self.read_string(ev.add(0x30))?;
            }
            11 => {
                self.read_scriptable_event_common(common)?;
                let c0 = self.u32(ev.add(0x30)) as usize;
                self.read_array(ev.add(0x28), c0, 4, 3)?;
                let c1 = self.u32(ev.add(0x40)) as usize;
                self.read_array(ev.add(0x38), c1, 4, 3)?;
                self.read_string(ev.add(0x48))?;
                self.read_asset_pointer(ASSET_VFX, ev.add(0x50))?;
            }
            12 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x28))?;
                self.read_string(ev.add(0x38))?;
                self.read_string(ev.add(0x40))?;
            }
            13 | 17 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x28))?;
            }
            16 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x28))?;
                self.read_string(ev.add(0x38))?;
                self.read_asset_pointer(ASSET_RUMBLE, ev.add(0x40))?;
            }
            19 => {
                self.read_scriptable_event_common(common)?;
                self.read_asset_pointer(ASSET_MAYHEM, ev.add(0x20))?;
            }
            23 => {
                self.read_scriptable_event_common(common)?;
                let c0 = self.u32(ev.add(0x20)) as usize;
                self.read_scriptable_events(ev.add(0x28), c0)?;
                let c1 = self.u32(ev.add(0x30)) as usize;
                self.read_scriptable_events(ev.add(0x38), c1)?;
            }
            24 => {
                self.read_scriptable_event_common(common)?;
                let c0 = self.u32(ev.add(0x28)) as usize;
                self.read_scriptable_events(ev.add(0x30), c0)?;
                let c1 = self.u32(ev.add(0x38)) as usize;
                self.read_scriptable_events(ev.add(0x40), c1)?;
            }
            25 => {
                self.read_scriptable_event_common(common)?;
                self.read_string(ev.add(0x20))?;
                self.read_asset_pointer(ASSET_XMODEL, ev.add(0x30))?;
            }
            27 => {
                self.read_scriptable_event_common(common)?;
                for off in [
                    0x28, 0x30, 0x38, 0x40, 0x48, 0x50, 0x58, 0x60, 0x68, 0x70, 0x78, 0x80, 0x88,
                    0x90, 0x98, 0xa0, 0xa8,
                ] {
                    self.read_asset_pointer(ASSET_MATERIAL, ev.add(off))?;
                }
            }
            28 => {
                self.read_scriptable_event_common(common)?;
                self.read_asset_pointer(ASSET_MATERIAL, ev.add(0x28))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn read_scriptable_state_sub(&mut self, field: Addr) -> Result<()> {
        if let Some(s) = self.read_single(field, 24, 7)? {
            self.read_string(s)?;
            let c = self.u32(s.add(0x0c)) as usize;
            self.read_scriptable_events(s.add(0x10), c)?;
        }
        Ok(())
    }

    fn read_scriptable_part(&mut self, p: Addr) -> Result<()> {
        self.read_string(p)?;
        self.read_string(p.add(0x20))?;
        let n_st = self.u32(p.add(0x2c)) as usize;
        if let Some(sts) = self.read_array(p.add(0x30), n_st, 88, 7)? {
            for i in 0..n_st {
                let st = sts.add(i * 88);
                self.read_string(st)?;
                let n_ev = self.u32(st.add(0x0c)) as usize;
                self.read_scriptable_events(st.add(0x10), n_ev)?;
                match self.u32(st.add(0x18)) {
                    0 => {
                        self.read_scriptable_state_sub(st.add(0x20))?;
                    }
                    1 => {
                        self.read_scriptable_state_sub(st.add(0x20))?;
                        self.read_string(st.add(0x48))?;
                    }
                    2 => {
                        self.read_scriptable_state_sub(st.add(0x20))?;
                        self.read_string(st.add(0x28))?;
                    }
                    _ => {}
                }
            }
        }
        let n_ch = self.u32(p.add(0x40)) as usize;
        if let Some(chs) = self.read_array(p.add(0x48), n_ch, 104, 7)? {
            for i in 0..n_ch {
                self.read_scriptable_part(chs.add(i * 104))?;
            }
        }
        let n_50 = self.u32(p.add(0x50)) as usize;
        if let Some(arr) = self.read_array(p.add(0x58), n_50, 16, 7)? {
            for i in 0..n_50 {
                self.read_string(arr.add(i * 16))?;
            }
        }
        Ok(())
    }

    fn read_scriptable_def(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        self.read_asset_pointer(ASSET_SCRIPTABLE, hdr.add(0x10))?;
        let n_parts = self.u32(hdr.add(0x18)) as usize;
        if let Some(parts) = self.read_array(hdr.add(0x20), n_parts, 104, 7)? {
            for i in 0..n_parts {
                self.read_scriptable_part(parts.add(i * 104))?;
            }
        }
        let n_models = self.u32(hdr.add(0x60)) as usize;
        self.read_asset_pointer_array(hdr.add(0x68), n_models, ASSET_XMODEL)?;
        self.pop_stream();
        Ok(())
    }

    fn read_equip_snd_3d(&mut self, field: Addr, n0: usize, n1: usize, n2: usize) -> Result<()> {
        if let Some(a0) = self.read_array(field, n0, 8, 7)? {
            for i in 0..n0 {
                if let Some(a1) = self.read_array(a0.add(i * 8), n1, 8, 7)? {
                    for j in 0..n1 {
                        self.read_array(a1.add(j * 8), n2, 12, 3)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn read_equip_snd_2d(&mut self, field: Addr, n0: usize, n2: usize) -> Result<()> {
        if let Some(a0) = self.read_array(field, n0, 8, 7)? {
            for i in 0..n0 {
                self.read_array(a0.add(i * 8), n2, 16, 7)?;
            }
        }
        Ok(())
    }

    fn read_equipment_snd_table(&mut self, hdr: Addr) -> Result<()> {
        self.push_stream(BLOCK_VIRTUAL);
        self.read_string(hdr)?;
        let n08 = self.u32(hdr.add(0x08)) as usize;
        let n0c = self.u32(hdr.add(0x0c)) as usize;
        let n10 = self.u32(hdr.add(0x10)) as usize;
        if let Some(arr) = self.read_array(hdr.add(0x18), n08, 16, 7)? {
            for i in 0..n08 {
                let e = arr.add(i * 16);
                self.read_string(e)?;
                self.read_string(e.add(0x08))?;
            }
        }
        if let Some(arr) = self.read_array(hdr.add(0x20), n0c, 16, 7)? {
            for i in 0..n0c {
                self.read_string(arr.add(i * 16))?;
            }
        }
        self.read_equip_snd_3d(hdr.add(0x28), n08, n0c, n10)?;
        self.read_equip_snd_3d(hdr.add(0x30), n08, n0c, n10)?;
        self.read_equip_snd_2d(hdr.add(0x38), n08, n10)?;
        self.read_equip_snd_2d(hdr.add(0x40), n08, n10)?;
        self.read_equip_snd_2d(hdr.add(0x48), n0c, n10)?;
        self.read_array(hdr.add(0x50), n10, 16, 7)?;
        self.read_array(hdr.add(0x58), n08, 192, 7)?;
        self.read_array(hdr.add(0x60), n08, 64, 7)?;
        self.read_array(hdr.add(0x68), n08, 896, 7)?;
        self.pop_stream();
        Ok(())
    }

    // ---- XAssetList & XGfxGlobals -----------------------------------------------------------------

    fn read_runtime_table(&mut self, field_addr: Addr, count: usize) -> Result<()> {
        self.push_stream(BLOCK_RUNTIME);
        if let Some(arr) = self.read_array(field_addr, count, 8, 7)? {
            for i in 0..count {
                self.read_single(arr.add(i * 8), 1, 0)?;
            }
        }
        self.pop_stream();
        Ok(())
    }

    fn walk_shared_blobs(&mut self) {
        if self.shared_blobs.is_empty() {
            return;
        }
        for (bi, blob) in self.shared_blobs.iter().enumerate() {
            if blob.len() < 16 {
                continue;
            }
            self.img = blob.as_slice();
            self.pos = 0;
            self.cur_shared_blob = Some(bi);
            let saved_stack = self.stack.len();
            self.push_stream(BLOCK_VIRTUAL);
            self.align(7);
            if let Ok(entry) = self.read_bytes(16) {
                let ty = self.u32(entry);
                let _ = self.read_asset_pointer(ty, entry.add(8));
            }
            self.align(15);
            while self.stack.len() > saved_stack {
                self.pop_stream();
            }
        }
        self.img = self.main_img;
        self.pos = 0;
        self.cur_shared_blob = None;
    }

    fn walk_zone(&mut self, declared_virtual_size: u64) -> WalkReport {
        // 0) Load shared external assets (`assetfile*.pak`) into the front of `BLOCK_VIRTUAL`
        //    (matches `zonetool.exe` `sub_1408ae5d2..1408ae682`).
        self.walk_shared_blobs();

        // 1) Read 40-byte XAssetList header (read_raw: does NOT advance any block!).
        let hdr_raw = match self.read_raw(40) {
            Ok(b) => b,
            Err(e) => {
                return WalkReport {
                    assets_total: 0,
                    assets_walked: 0,
                    consumed: self.pos,
                    image_len: self.img.len(),
                    exact: false,
                    block_offs: self.off,
                    virtual_data_start: self.virtual_data_start,
                    failure: Some(WalkFailure {
                        asset_index: 0,
                        ty: 0,
                        offset: self.pos,
                        reason: e.to_string(),
                    }),
                    assets: std::mem::take(&mut self.assets),
                };
            }
        };
        let ss_count = i32::from_le_bytes(hdr_raw[0..4].try_into().unwrap()).max(0) as usize;
        let ss_ptr_raw = u64::from_le_bytes(hdr_raw[8..16].try_into().unwrap());
        let asset_count = i32::from_le_bytes(hdr_raw[16..20].try_into().unwrap()).max(0) as usize;
        let assets_ptr_raw = u64::from_le_bytes(hdr_raw[24..32].try_into().unwrap());
        let globals_ptr_raw = u64::from_le_bytes(hdr_raw[32..40].try_into().unwrap());

        // Store the 40-byte header in scratch space inside BLOCK_TEMP just so `read_array` can use Addr!
        // Wait: do NOT touch BLOCK_TEMP offsets! Use a dedicated helper for top-level pointers.
        self.push_stream(BLOCK_VIRTUAL);

        let setup_res: Result<Option<Addr>> = (|| {
            // Script strings
            if is_inline(ss_ptr_raw) {
                self.align(7);
                let _ins = if ss_ptr_raw == INSERT { Some(self.insert_pointer()) } else { None };
                let arr = self.read_bytes(ss_count * 8)?;
                self.script_strings.reserve(ss_count);
                for i in 0..ss_count {
                    let s = self.read_string(arr.add(i * 8))?;
                    if s.is_null() {
                        self.script_strings.push(None);
                    } else {
                        self.script_strings.push(Some(self.cstr(s)));
                    }
                }
            }
            // XGlobals* (+0x20) -> XGfxGlobals* (104 bytes)
            if is_inline(globals_ptr_raw) {
                self.align(7);
                let _ins = if globals_ptr_raw == INSERT { Some(self.insert_pointer()) } else { None };
                let xglobals = self.read_bytes(8)?;
                if let Some(g) = self.read_single(xglobals, 104, 7)? {
                    let ds_cnt = self.u32(g.add(0x00)) as usize;
                    let bs_cnt = self.u32(g.add(0x04)) as usize;
                    self.read_array(g.add(0x08), ds_cnt, 8, 3)?;
                    self.read_array(g.add(0x10), bs_cnt, 16, 3)?;
                    self.read_runtime_table(g.add(0x18), ds_cnt)?;
                    self.read_runtime_table(g.add(0x20), bs_cnt)?;
                    let c0 = self.u32(g.add(0x28)) as usize;
                    let c1 = self.u32(g.add(0x2c)) as usize;
                    let c2 = self.u32(g.add(0x30)) as usize;
                    self.read_array(g.add(0x38), c0, 4, 3)?;
                    self.read_array(g.add(0x40), c1, 4, 3)?;
                    self.read_array(g.add(0x48), c2, 4, 3)?;
                    self.read_runtime_table(g.add(0x50), c0)?;
                    self.read_runtime_table(g.add(0x58), c1)?;
                    self.read_runtime_table(g.add(0x60), c2)?;
                }
            }
            self.pop_stream();

            self.push_stream(BLOCK_VIRTUAL);
            let assets_arr = if is_inline(assets_ptr_raw) {
                self.align(7);
                let _ins = if assets_ptr_raw == INSERT { Some(self.insert_pointer()) } else { None };
                Some(self.read_bytes(asset_count * 16)?)
            } else {
                None
            };
            Ok(assets_arr)
        })();

        let assets_arr = match setup_res {
            Ok(a) => a,
            Err(e) => {
                self.pop_stream();
                return WalkReport {
                    assets_total: asset_count,
                    assets_walked: 0,
                    consumed: self.pos,
                    image_len: self.img.len(),
                    exact: false,
                    block_offs: self.off,
                    virtual_data_start: self.virtual_data_start,
                    failure: Some(WalkFailure {
                        asset_index: 0,
                        ty: 0,
                        offset: self.pos,
                        reason: e.to_string(),
                    }),
                    assets: std::mem::take(&mut self.assets),
                };
            }
        };

        let mut walked = 0usize;
        let mut failure = None;
        if let Some(arr) = assets_arr {
            for i in 0..asset_count {
                self.top_index = i;
                let entry = arr.add(i * 16);
                let ty = self.u32(entry);
                // Matches sub_1408adbbc (0x1408ade0f): skip unused/virtual asset types.
                if matches!(ty, 31 | 33 | 44 | 45 | 46 | 47) {
                    walked += 1;
                    continue;
                }
                let before = self.pos;
                if let Err(e) = self.read_asset_pointer(ty, entry.add(0x08)) {
                    failure = Some(WalkFailure {
                        asset_index: i,
                        ty,
                        offset: before,
                        reason: e.to_string(),
                    });
                    break;
                }
                walked += 1;
            }
        }
        self.pop_stream();

        // Compute end-anchored VIRTUAL data start (`declared_block_size[8] - final_off[8]`).
        if declared_virtual_size as usize >= self.off[BLOCK_VIRTUAL] {
            self.virtual_data_start = declared_virtual_size as usize - self.off[BLOCK_VIRTUAL];
        }

        let exact = failure.is_none() && self.pos == self.img.len();
        WalkReport {
            assets_total: asset_count,
            assets_walked: walked,
            consumed: self.pos,
            image_len: self.img.len(),
            exact,
            block_offs: self.off,
            virtual_data_start: self.virtual_data_start,
            failure,
            assets: std::mem::take(&mut self.assets),
        }
    }
}

/// Walks an inflated IW7 fastfile, optionally invoking `hook` for every loaded asset.
///
/// When `hook` is `Some`, loads sibling `assetfile*.pak` shared streams (when present) into the
/// front of `BLOCK_VIRTUAL` just like the engine, and performs a fast dry pass first so all
/// end-anchored `BLOCK_VIRTUAL` alias pointers resolve live during the hooked pass.
pub fn walk_with<'h>(zone: &Zone, hook: Option<AssetHook<'h>>) -> WalkReport {
    if hook.is_some() {
        let shared = super::iw7::load_shared_streams(zone);
        let dry_vstart = {
            let mut dw = Walker::new(&zone.image, &shared, &zone.header.image_streams, None, None);
            dw.walk_zone(zone.header.block_sizes[BLOCK_VIRTUAL]).virtual_data_start
        };
        let mut w = Walker::new(
            &zone.image,
            &shared,
            &zone.header.image_streams,
            Some(dry_vstart),
            hook,
        );
        w.walk_zone(zone.header.block_sizes[BLOCK_VIRTUAL])
    } else {
        let mut w = Walker::new(&zone.image, &[], &zone.header.image_streams, None, None);
        w.walk_zone(zone.header.block_sizes[BLOCK_VIRTUAL])
    }
}

/// Walks an inflated IW7 fastfile without an asset hook.
pub fn walk(zone: &Zone) -> WalkReport {
    walk_with(zone, None)
}

/// CLI helper for `atlas --zonewalk iw7 FILE.ff...`.
pub fn command(paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        bail!("usage: atlas --zonewalk iw7 FILE.ff...");
    }
    let mut ok = 0usize;
    for p in paths {
        let z = super::iw7::open(Path::new(p))?;
        let r = walk(&z);
        if r.exact {
            ok += 1;
            let vdiff = r.block_offs[BLOCK_VIRTUAL] as i64 - z.header.block_sizes[BLOCK_VIRTUAL] as i64;
            println!(
                "{p}: EXACT {}/{} assets ({} bytes, virt_diff={vdiff:+})",
                r.assets_walked, r.assets_total, r.consumed
            );
        } else if let Some(f) = &r.failure {
            println!(
                "{p}: FAIL at asset {}/{} type {} ({}) @{:#x} ({}/{} bytes): {}",
                f.asset_index,
                r.assets_total,
                f.ty,
                asset_type_name(f.ty),
                f.offset,
                r.consumed,
                r.image_len,
                f.reason
            );
        } else {
            println!(
                "{p}: MISMATCH {}/{} assets, consumed {}/{} bytes (diff {:+})",
                r.assets_walked,
                r.assets_total,
                r.consumed,
                r.image_len,
                r.consumed as i64 - r.image_len as i64
            );
        }
    }
    println!("Summary: {ok}/{} exact", paths.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_real_iw7_code_pre_gfx() {
        let p = Path::new(r"d:\Games\iw_game_files\code_pre_gfx.ff");
        if !p.exists() {
            return;
        }
        let z = crate::zone::iw7::open(p).unwrap();
        let r = walk(&z);
        eprintln!(
            "code_pre_gfx.ff: exact={} assets={}/{} consumed={}/{} failure={:?}",
            r.exact, r.assets_walked, r.assets_total, r.consumed, r.image_len, r.failure
        );
        assert!(r.exact, "code_pre_gfx.ff failed: {:?}", r.failure);
    }

    #[test]
    fn walks_real_iw7_sample_zones_exactly() {
        let root = Path::new(r"d:\Games\iw_game_files");
        if !root.exists() {
            return;
        }
        let samples = [
            "code_pre_gfx.ff",
            "code_post_gfx.ff",
            "eng_code_pre_gfx.ff",
            "common_core_mp.ff",
            "common_mp.ff",
            "common_cp.ff",
            "mp_frontier.ff",
            "mp_breakneck.ff",
            "techsets_common_core_mp.ff",
        ];
        for name in samples {
            let p = root.join(name);
            if !p.exists() {
                continue;
            }
            let z = crate::zone::iw7::open(&p).unwrap_or_else(|e| panic!("open {name}: {e}"));
            let r = walk(&z);
            eprintln!(
                "{name}: exact={} assets={}/{} consumed={}/{} failure={:?}",
                r.exact, r.assets_walked, r.assets_total, r.consumed, r.image_len, r.failure
            );
            assert!(
                r.exact,
                "{name} did not walk exactly: assets={}/{} consumed={}/{} failure={:?}",
                r.assets_walked, r.assets_total, r.consumed, r.image_len, r.failure
            );
        }
    }

    #[test]
    fn walks_all_real_iw7_zones() {
        if std::env::var("ATLAS_TEST_ALL_IW7_WALK").is_err() {
            return;
        }
        let root = Path::new(r"d:\Games\iw_game_files");
        if !root.exists() {
            return;
        }
        fn collect_ff(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect_ff(&p, out);
                } else if p
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ff"))
                {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        collect_ff(root, &mut files);
        files.sort();
        let mut exact = 0usize;
        let mut open_err = 0usize;
        let mut fails: Vec<String> = Vec::new();
        for p in &files {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let z = match crate::zone::iw7::open(p) {
                Ok(z) => z,
                Err(e) => {
                    open_err += 1;
                    fails.push(format!("{name}: OPEN_ERR: {e}"));
                    continue;
                }
            };
            let r = walk(&z);
            if r.exact {
                exact += 1;
            } else if let Some(f) = &r.failure {
                fails.push(format!(
                    "{name}: FAIL asset {}/{} type {} ({}) @{:#x} ({}/{}): {}",
                    f.asset_index,
                    r.assets_total,
                    f.ty,
                    asset_type_name(f.ty),
                    f.offset,
                    r.consumed,
                    r.image_len,
                    f.reason
                ));
            } else {
                fails.push(format!(
                    "{name}: MISMATCH {}/{} assets consumed {}/{} (diff {:+})",
                    r.assets_walked,
                    r.assets_total,
                    r.consumed,
                    r.image_len,
                    r.consumed as i64 - r.image_len as i64
                ));
            }
        }
        eprintln!(
            "IW7 ALL ZONES: {exact}/{} exact (open_err={open_err}, fails={})",
            files.len(),
            fails.len()
        );
        for line in fails.iter().take(60) {
            eprintln!("  {line}");
        }
        assert!(fails.is_empty(), "{} IW7 zones failed", fails.len());
    }
}
