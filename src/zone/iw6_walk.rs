//! 64-bit zone stream walker for Call of Duty: Ghosts (`iw6`, fastfile version 565).
//!
//! Follows the game's 7-block memory model (`TEMP`, `PHYSICAL`, `RUNTIME`, `VIRTUAL`, `LARGE`,
//! `CALLBACK`, `SCRIPT`) and 64-bit pointer encoding:
//! - `0`: null
//! - `0xFDFD_FDFF_FFFF_FFFF`: inline (data follows immediately in the stream)
//! - `0xFDFD_FDFF_FFFF_FFFE`: inline + insert a reusable 8-byte slot in `XFILE_BLOCK_VIRTUAL`
//! - anything else: offset pointer / alias `(block << 32) | (offset + 1)` with `block = (v >> 32) & 0xF`
//!   and `offset = (v & 0xFFFF_FFFF) - 1`.

use super::iw6::{StreamRecord, Zone};
use anyhow::{Result, bail};
use std::collections::HashMap;

pub const INLINE: u64 = 0xFDFD_FDFF_FFFF_FFFF;
pub const INSERT: u64 = 0xFDFD_FDFF_FFFF_FFFE;

pub const BLOCK_TEMP: usize = 0;
pub const BLOCK_PHYSICAL: usize = 1;
pub const BLOCK_RUNTIME: usize = 2;
pub const BLOCK_VIRTUAL: usize = 3;
pub const BLOCK_LARGE: usize = 4;
pub const BLOCK_CALLBACK: usize = 5;
pub const BLOCK_SCRIPT: usize = 6;

// IW6 XAssetType IDs (63 asset types)
pub const ASSET_PHYSPRESET: u32 = 0;
pub const ASSET_PHYSCOLLMAP: u32 = 1;
pub const ASSET_XANIMPARTS: u32 = 2;
pub const ASSET_XMODELSURFS: u32 = 3;
pub const ASSET_XMODEL: u32 = 4;
pub const ASSET_MATERIAL: u32 = 5;
pub const ASSET_COMPUTESHADER: u32 = 6;
pub const ASSET_VERTEXSHADER: u32 = 7;
pub const ASSET_HULLSHADER: u32 = 8;
pub const ASSET_DOMAINSHADER: u32 = 9;
pub const ASSET_PIXELSHADER: u32 = 10;
pub const ASSET_VERTEXDECL: u32 = 11;
pub const ASSET_TECHNIQUE_SET: u32 = 12;
pub const ASSET_IMAGE: u32 = 13;
pub const ASSET_SOUND: u32 = 14;
pub const ASSET_SOUND_CURVE: u32 = 15;
pub const ASSET_LPF_CURVE: u32 = 16;
pub const ASSET_REVERB_CURVE: u32 = 17;
pub const ASSET_LOADED_SOUND: u32 = 18;
pub const ASSET_CLIPMAP: u32 = 19;
pub const ASSET_COMWORLD: u32 = 20;
pub const ASSET_GLASSWORLD: u32 = 21;
pub const ASSET_PATHDATA: u32 = 22;
pub const ASSET_VEHICLE_TRACK: u32 = 23;
pub const ASSET_MAP_ENTS: u32 = 24;
pub const ASSET_FXWORLD: u32 = 25;
pub const ASSET_GFXWORLD: u32 = 26;
pub const ASSET_LIGHT_DEF: u32 = 27;
pub const ASSET_UI_MAP: u32 = 28;
pub const ASSET_FONT: u32 = 29;
pub const ASSET_MENULIST: u32 = 30;
pub const ASSET_MENU: u32 = 31;
pub const ASSET_ANIMCLASS: u32 = 32;
pub const ASSET_LOCALIZE_ENTRY: u32 = 33;
pub const ASSET_ATTACHMENT: u32 = 34;
pub const ASSET_WEAPON: u32 = 35;
pub const ASSET_SNDDRIVER_GLOBALS: u32 = 36;
pub const ASSET_FX: u32 = 37;
pub const ASSET_IMPACT_FX: u32 = 38;
pub const ASSET_SURFACE_FX: u32 = 39;
pub const ASSET_RAWFILE: u32 = 44;
pub const ASSET_SCRIPTFILE: u32 = 45;
pub const ASSET_STRINGTABLE: u32 = 46;
pub const ASSET_LEADERBOARD: u32 = 47;
pub const ASSET_STRUCTURED_DATA_DEF: u32 = 48;
pub const ASSET_TRACER: u32 = 49;
pub const ASSET_VEHICLE: u32 = 50;
pub const ASSET_ADDON_MAP_ENTS: u32 = 51;
pub const ASSET_NET_CONST_STRINGS: u32 = 52;
pub const ASSET_REVERB_PRESET: u32 = 53;
pub const ASSET_LUA_FILE: u32 = 54;
pub const ASSET_SCRIPTABLE: u32 = 55;
pub const ASSET_COLORIZATION: u32 = 56;
pub const ASSET_COLORIZATIONSET: u32 = 57;
pub const ASSET_TONEMAPPING: u32 = 58;
pub const ASSET_EQUIPMENT_SND_TABLE: u32 = 59;
pub const ASSET_VECTORFIELD: u32 = 60;
pub const ASSET_DOPPLER_PRESET: u32 = 61;
pub const ASSET_PARTICLE_SIM_ANIMATION: u32 = 62;

pub fn asset_type_name(ty: u32) -> &'static str {
    match ty {
        0 => "physpreset",
        1 => "physcollmap",
        2 => "xanimparts",
        3 => "xmodelsurfs",
        4 => "xmodel",
        5 => "material",
        6 => "computeshader",
        7 => "vertexshader",
        8 => "hullshader",
        9 => "domainshader",
        10 => "pixelshader",
        11 => "vertexdecl",
        12 => "techset",
        13 => "image",
        14 => "sound",
        15 => "soundcurve",
        16 => "lpfcurve",
        17 => "reverbcurve",
        18 => "loadedsound",
        19 => "clipmap",
        20 => "comworld",
        21 => "glassworld",
        22 => "pathdata",
        23 => "vehicletrack",
        24 => "mapents",
        25 => "fxworld",
        26 => "gfxworld",
        27 => "lightdef",
        28 => "uimap",
        29 => "font",
        30 => "menulist",
        31 => "menu",
        32 => "animclass",
        33 => "localize",
        34 => "attachment",
        35 => "weapon",
        36 => "snddriverglobals",
        37 => "fx",
        38 => "impactfx",
        39 => "surfacefx",
        40 => "aitype",
        41 => "mptype",
        42 => "character",
        43 => "xmodelalias",
        44 => "rawfile",
        45 => "scriptfile",
        46 => "stringtable",
        47 => "leaderboard",
        48 => "structureddatadef",
        49 => "tracer",
        50 => "vehicle",
        51 => "addonmapents",
        52 => "netconststrings",
        53 => "reverbpreset",
        54 => "luafile",
        55 => "scriptable",
        56 => "colorization",
        57 => "colorizationset",
        58 => "tonemapping",
        59 => "equipmentsndtable",
        60 => "vectorfield",
        61 => "dopplerpreset",
        62 => "particlesimanimation",
        _ => "unknown",
    }
}

/// Packed 64-bit block address matching IW6's native offset-pointer representation:
/// `((block as u64) << 32) | (offset as u64 + 1)`. Zero is null.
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

    /// Strips IW6's upper 28-bit `0xfdfdfdf0` pointer tag so raw alias pointers match `Addr::new`.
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
    pub failure: Option<WalkFailure>,
    pub assets: Vec<WalkedAsset>,
}

/// Read-only view over the 7 loaded memory blocks passed to asset hooks during [`walk_with`].
pub struct View<'a> {
    img: &'a [u8],
    mem: &'a [Vec<u8>; 7],
    script_strings: &'a [Option<String>],
    slot_to_asset: &'a HashMap<u64, u32>,
    image_streams: &'a HashMap<u32, [StreamRecord; 4]>,
    loaded_sound_data: &'a HashMap<u32, (usize, usize)>,
}

impl<'a> View<'a> {
    pub fn bytes(&self, addr: Addr, n: usize) -> Option<&'a [u8]> {
        if addr.is_null() {
            return None;
        }
        let b = self.mem.get(addr.block())?;
        let o = addr.offset();
        b.get(o..o.checked_add(n)?)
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
        if addr.is_null() {
            return None;
        }
        let b = self.mem.get(addr.block())?;
        let rest = b.get(addr.offset()..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    pub fn script_strings(&self) -> &'a [Option<String>] {
        self.script_strings
    }

    pub fn asset_id_at_slot(&self, slot: Addr) -> Option<u32> {
        self.slot_to_asset.get(&slot.0).copied()
    }

    pub fn image_streams(&self, asset_id: u32) -> Option<&'a [StreamRecord; 4]> {
        self.image_streams.get(&asset_id)
    }

    pub fn loaded_sound_bytes(&self, asset_id: u32) -> Option<&'a [u8]> {
        let &(start, len) = self.loaded_sound_data.get(&asset_id)?;
        self.img.get(start..start.checked_add(len)?)
    }
}

pub type AssetHook<'a> = &'a mut dyn FnMut(&View<'_>, u32, Addr, u32);

struct Walker<'a> {
    img: &'a [u8],
    pos: usize,
    mem: [Vec<u8>; 7],
    off: [usize; 7],
    cur: usize,
    /// Stack of `(prev_block, temp_saved_off)`.
    stack: Vec<(usize, usize)>,
    script_strings: Vec<Option<String>>,
    /// Map from packed pointer-slot `Addr.0` to loaded asset ID.
    slot_to_asset: HashMap<u64, u32>,
    /// Map from loaded asset header `Addr.0` to asset ID (for resolving alias slots).
    hdr_to_asset: HashMap<u64, u32>,
    /// Map from `GfxImage` asset ID to its 4 `XStreamFile` records from the `.ff` header.
    image_streams: HashMap<u32, [StreamRecord; 4]>,
    /// Map from `LoadedSound` asset ID to `(start, len)` in `img` (since `data` is loaded into `BLOCK_TEMP`).
    loaded_sound_data: HashMap<u32, (usize, usize)>,
    /// Map from `ScriptableDef` asset ID to `(eventConstantsSize, partCount, eventStreamSize)` (since header lives in `BLOCK_TEMP`).
    scriptable_info: HashMap<u32, (usize, usize, usize)>,
    pak_streams: &'a [StreamRecord],
    pak_cursor: usize,
    next_asset_id: u32,
    depth: usize,
    hook: Option<AssetHook<'a>>,
}

impl<'a> Walker<'a> {
    fn new(zone: &'a Zone, stream_start: usize, hook: Option<AssetHook<'a>>) -> Self {
        let mut mem: [Vec<u8>; 7] = Default::default();
        for i in 0..7 {
            let cap = (zone.block_sizes[i] as usize).min(256 << 20);
            mem[i] = Vec::with_capacity(cap);
        }
        Self {
            img: &zone.image,
            pos: stream_start,
            mem,
            off: [0; 7],
            cur: BLOCK_VIRTUAL,
            stack: Vec::new(),
            script_strings: zone.script_strings(),
            slot_to_asset: HashMap::new(),
            hdr_to_asset: HashMap::new(),
            image_streams: HashMap::new(),
            loaded_sound_data: HashMap::new(),
            scriptable_info: HashMap::new(),
            pak_streams: &zone.streams,
            pak_cursor: 0,
            next_asset_id: 1,
            depth: 0,
            hook,
        }
    }

    fn push(&mut self, block: usize) {
        let saved_temp = self.off[BLOCK_TEMP];
        self.stack.push((self.cur, saved_temp));
        self.cur = block;
    }

    fn pop(&mut self) -> Result<()> {
        let Some((prev, saved_temp)) = self.stack.pop() else {
            bail!("block stack underflow");
        };
        if self.cur == BLOCK_TEMP {
            self.off[BLOCK_TEMP] = saved_temp;
        }
        self.cur = prev;
        Ok(())
    }

    fn ensure_len(&mut self, block: usize, needed: usize) {
        if self.mem[block].len() < needed {
            self.mem[block].resize(needed, 0);
        }
    }

    fn align(&mut self, mask: usize) -> Addr {
        let b = self.cur;
        let aligned = (self.off[b] + mask) & !mask;
        self.off[b] = aligned;
        self.ensure_len(b, aligned);
        Addr::new(b, aligned)
    }

    /// Reads `n` bytes from the zone stream into the current block (or zero-fills if `BLOCK_RUNTIME`).
    fn read_bytes(&mut self, n: usize) -> Result<Addr> {
        let b = self.cur;
        let start = self.off[b];
        let end = start.checked_add(n).ok_or_else(|| anyhow::anyhow!("block offset overflow"))?;
        self.ensure_len(b, end);
        if b == BLOCK_RUNTIME {
            self.mem[b][start..end].fill(0);
        } else {
            let src_end = self.pos.checked_add(n).ok_or_else(|| anyhow::anyhow!("stream offset overflow"))?;
            if src_end > self.img.len() {
                bail!("stream underrun reading {n} bytes at {:#x} (len {:#x})", self.pos, self.img.len());
            }
            self.mem[b][start..end].copy_from_slice(&self.img[self.pos..src_end]);
            self.pos = src_end;
        }
        self.off[b] = end;
        Ok(Addr::new(b, start))
    }

    /// Allocates an 8-byte reusable pointer slot in `BLOCK_VIRTUAL` (consumes 0 stream bytes).
    fn insert_pointer(&mut self) -> Result<Addr> {
        self.push(BLOCK_VIRTUAL);
        let slot = self.align(7);
        let end = slot.offset() + 8;
        self.ensure_len(BLOCK_VIRTUAL, end);
        self.off[BLOCK_VIRTUAL] = end;
        self.pop()?;
        Ok(slot)
    }

    fn rd_u8(&self, addr: Addr) -> Result<u8> {
        let blk = self.mem.get(addr.block()).ok_or_else(|| anyhow::anyhow!("bad block {} at {addr:?}", addr.block()))?;
        blk.get(addr.offset())
            .copied()
            .ok_or_else(|| anyhow::anyhow!("oob u8 at {addr:?}"))
    }

    fn rd_u16(&self, addr: Addr) -> Result<u16> {
        let o = addr.offset();
        let blk = self.mem.get(addr.block()).ok_or_else(|| anyhow::anyhow!("bad block {} at {addr:?}", addr.block()))?;
        let b = blk.get(o..o + 2).ok_or_else(|| anyhow::anyhow!("oob u16 at {addr:?}"))?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn rd_u32(&self, addr: Addr) -> Result<u32> {
        let o = addr.offset();
        let blk = self.mem.get(addr.block()).ok_or_else(|| anyhow::anyhow!("bad block {} at {addr:?}", addr.block()))?;
        let b = blk.get(o..o + 4).ok_or_else(|| anyhow::anyhow!("oob u32 at {addr:?}"))?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn rd_u64(&self, addr: Addr) -> Result<u64> {
        let o = addr.offset();
        let blk = self.mem.get(addr.block()).ok_or_else(|| anyhow::anyhow!("bad block {} at {addr:?}", addr.block()))?;
        let b = blk.get(o..o + 8).ok_or_else(|| anyhow::anyhow!("oob u64 at {addr:?}"))?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn wr_u64(&mut self, addr: Addr, val: u64) -> Result<()> {
        let o = addr.offset();
        let blk = self.mem.get_mut(addr.block()).ok_or_else(|| anyhow::anyhow!("bad block {} at {addr:?}", addr.block()))?;
        let dst = blk.get_mut(o..o + 8).ok_or_else(|| anyhow::anyhow!("oob write u64 at {addr:?}"))?;
        dst.copy_from_slice(&val.to_le_bytes());
        Ok(())
    }

    fn rd_cstr(&self, addr: Addr) -> Option<String> {
        if addr.is_null() {
            return None;
        }
        let b = self.mem.get(addr.block())?;
        let rest = b.get(addr.offset()..)?;
        let end = rest.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn is_inline(v: u64) -> bool {
        v == INLINE || v == INSERT
    }

    /// Reads a NUL-terminated string from the stream into the current block and patches `slot`.
    fn read_string(&mut self, slot: Addr) -> Result<Option<Addr>> {
        let raw = self.rd_u64(slot)?;
        if raw == 0 {
            return Ok(None);
        }
        if !Self::is_inline(raw) {
            // Offset pointer to an already-loaded string
            let target = Addr(raw).canonical();
            self.wr_u64(slot, target.0)?;
            return Ok(Some(target));
        }
        let insert_slot = if raw == INSERT { Some(self.insert_pointer()?) } else { None };
        let Some(len) = self.img.get(self.pos..).and_then(|s| s.iter().position(|&c| c == 0)) else {
            bail!("unterminated string at stream {:#x}", self.pos);
        };
        let addr = self.read_bytes(len + 1)?;
        self.wr_u64(slot, addr.0)?;
        if let Some(ins) = insert_slot {
            self.wr_u64(ins, addr.0)?;
        }
        Ok(Some(addr))
    }

    /// Reads an inline array of `count` elements of `elem_size` bytes with `align_mask` into the current block.
    /// Returns `Some(addr)` ONLY when the pointer was inline (requiring nested fields to be loaded).
    fn read_array(&mut self, slot: Addr, elem_size: usize, count: usize, align_mask: usize) -> Result<Option<Addr>> {
        let raw = self.rd_u64(slot)?;
        if raw == 0 {
            return Ok(None);
        }
        if !Self::is_inline(raw) {
            self.wr_u64(slot, Addr(raw).canonical().0)?;
            return Ok(None);
        }
        self.align(align_mask);
        let insert_slot = if raw == INSERT { Some(self.insert_pointer()?) } else { None };
        let bytes = elem_size.checked_mul(count).ok_or_else(|| anyhow::anyhow!("array size overflow"))?;
        let addr = if bytes > 0 {
            self.read_bytes(bytes)?
        } else {
            Addr::new(self.cur, self.off[self.cur])
        };
        self.wr_u64(slot, addr.0)?;
        if let Some(ins) = insert_slot {
            self.wr_u64(ins, addr.0)?;
        }
        Ok(Some(addr))
    }

    /// Reads an asset pointer at `slot` of asset type `ty`. Handles `0`, inline (`-1`), insert (`-2`),
    /// and alias offset pointers to earlier insert slots.
    fn read_asset_ptr(&mut self, ty: u32, slot: Addr) -> Result<Option<u32>> {
        if self.depth > 64 {
            bail!("asset recursion depth exceeded");
        }
        self.push(BLOCK_TEMP);
        let raw = self.rd_u64(slot)?;
        if raw == 0 {
            self.pop()?;
            return Ok(None);
        }
        if !Self::is_inline(raw) {
            // Alias offset pointer: points to an 8-byte slot in BLOCK_INSERT holding the asset header Addr.
            // Strip IW6's upper 0xfdfdfdf0 tag so the key matches `Addr::new(block, offset)`.
            let alias_slot = Addr(raw).canonical();
            let target = self.rd_u64(alias_slot).unwrap_or(0);
            self.wr_u64(slot, target)?;
            if let Some(&aid) = self.slot_to_asset.get(&alias_slot.0).or_else(|| self.hdr_to_asset.get(&target)) {
                self.slot_to_asset.insert(slot.0, aid);
                self.pop()?;
                return Ok(Some(aid));
            }
            self.pop()?;
            return Ok(None);
        }

        self.align(3);
        let insert_slot = if raw == INSERT { Some(self.insert_pointer()?) } else { None };
        let hdr_size = asset_header_size(ty).ok_or_else(|| anyhow::anyhow!("unsupported IW6 asset type {ty} ({})", asset_type_name(ty)))?;
        let hdr = self.read_bytes(hdr_size)?;
        self.wr_u64(slot, hdr.0)?;
        let id = self.next_asset_id;
        self.next_asset_id += 1;
        self.slot_to_asset.insert(slot.0, id);
        self.hdr_to_asset.insert(hdr.0, id);
        if let Some(ins) = insert_slot {
            self.wr_u64(ins, hdr.0)?;
            self.slot_to_asset.insert(ins.0, id);
        }

        self.depth += 1;
        let res = self.load_asset_body(ty, hdr, id);
        self.depth -= 1;
        res?;

        if let Some(hook) = self.hook.as_deref_mut() {
            let view = View {
                img: self.img,
                mem: &self.mem,
                script_strings: &self.script_strings,
                slot_to_asset: &self.slot_to_asset,
                image_streams: &self.image_streams,
                loaded_sound_data: &self.loaded_sound_data,
            };
            hook(&view, ty, hdr, id);
        }

        self.pop()?;
        Ok(Some(id))
    }

    fn load_asset_body(&mut self, ty: u32, hdr: Addr, id: u32) -> Result<()> {
        match ty {
            ASSET_LOCALIZE_ENTRY => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // value (+0x00)
                self.read_string(hdr.add(8))?; // name (+0x08)
                self.pop()?;
            }
            ASSET_RAWFILE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let comp = self.rd_u32(hdr.add(8))? as usize;
                let raw_len = self.rd_u32(hdr.add(12))? as usize;
                let buf_len = if comp > 0 { comp } else { raw_len + 1 };
                self.read_array(hdr.add(16), 1, buf_len, 0)?;
                self.pop()?;
            }
            ASSET_SCRIPTFILE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let comp = self.rd_u32(hdr.add(8))? as usize;
                let bc_len = self.rd_u32(hdr.add(16))? as usize;
                self.push(BLOCK_SCRIPT);
                self.read_array(hdr.add(24), 1, comp, 0)?;
                self.read_array(hdr.add(32), 1, bc_len, 0)?;
                self.pop()?;
                self.pop()?;
            }
            ASSET_LUA_FILE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let len = self.rd_u32(hdr.add(8))? as usize;
                self.read_array(hdr.add(16), 1, len, 15)?;
                self.pop()?;
            }
            ASSET_STRINGTABLE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let cols = self.rd_u32(hdr.add(8))? as usize;
                let rows = self.rd_u32(hdr.add(12))? as usize;
                let total = cols.saturating_mul(rows);
                if let Some(arr) = self.read_array(hdr.add(16), 16, total, 7)? {
                    for i in 0..total {
                        self.read_string(arr.add(i * 16))?;
                    }
                }
                self.pop()?;
            }
            ASSET_NET_CONST_STRINGS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let count = self.rd_u32(hdr.add(16))? as usize;
                if let Some(arr) = self.read_array(hdr.add(24), 8, count, 7)? {
                    for i in 0..count {
                        self.read_string(arr.add(i * 8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_COMPUTESHADER | ASSET_HULLSHADER | ASSET_DOMAINSHADER => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let sz = self.rd_u32(hdr.add(0x18))? as usize;
                self.read_array(hdr.add(0x10), 1, sz, 3)?;
                self.pop()?;
            }
            ASSET_VERTEXSHADER | ASSET_PIXELSHADER => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let sz = self.rd_u32(hdr.add(0x18))? as usize;
                self.read_array(hdr.add(0x10), 1, sz, 3)?;
                self.pop()?;
            }
            ASSET_VERTEXDECL => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                self.pop()?;
            }
            ASSET_TECHNIQUE_SET => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                for i in 0..412usize {
                    self.read_technique(hdr.add(0x10 + i * 8))?;
                }
                self.pop()?;
            }
            ASSET_IMAGE => {
                self.push(BLOCK_VIRTUAL);
                let name_addr = self.read_string(hdr.add(0x60))?;
                let is_temp = name_addr.and_then(|a| self.rd_cstr(a)).is_some_and(|n| n.starts_with(','));
                self.push(BLOCK_TEMP);
                let semantic = self.rd_u8(hdr.add(0x1d))?;
                let data_len = if semantic == 0x0b { 1 } else { self.rd_u32(hdr.add(0x24))? as usize };
                self.read_array(hdr.add(0x38), 1, data_len, 3)?;
                self.pop()?;
                self.pop()?;
                let streamed = self.rd_u8(hdr.add(0x35))?;
                if !is_temp && streamed != 0 && self.pak_cursor + 4 <= self.pak_streams.len() {
                    let s = &self.pak_streams[self.pak_cursor..self.pak_cursor + 4];
                    self.image_streams.insert(id, [s[0], s[1], s[2], s[3]]);
                    self.pak_cursor += 4;
                }
            }
            ASSET_MATERIAL => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // info.name (+0x00)
                self.read_asset_ptr(ASSET_TECHNIQUE_SET, hdr.add(0x1d0))?;
                let tex_count = self.rd_u8(hdr.add(0x1c4))? as usize;
                let const_count = self.rd_u8(hdr.add(0x1c5))? as usize;
                let sb_count = self.rd_u8(hdr.add(0x1c6))? as usize;
                let layer_count = self.rd_u8(hdr.add(0x1ca))? as usize;
                let cb_count = self.rd_u8(hdr.add(0x398))? as usize;

                if let Some(tt) = self.read_array(hdr.add(0x1d8), 16, tex_count, 3)? {
                    for i in 0..tex_count {
                        let row = tt.add(i * 16);
                        let semantic = self.rd_u8(row.add(7))?;
                        if semantic == 11 {
                            // water_t (104 bytes? check when encountered)
                            if let Some(w) = self.read_array(row.add(8), 0x48, 1, 3)? {
                                self.read_asset_ptr(ASSET_IMAGE, w.add(0x40))?;
                            }
                        } else {
                            self.read_asset_ptr(ASSET_IMAGE, row.add(8))?;
                        }
                    }
                }
                self.read_array(hdr.add(0x1e0), 32, const_count, 15)?;
                self.read_array(hdr.add(0x1e8), 28, sb_count, 3)?;
                if let Some(cbs) = self.read_array(hdr.add(0x390), 128, cb_count, 3)? {
                    for i in 0..cb_count {
                        let cb = cbs.add(i * 128);
                        let vs_sz = self.rd_u32(cb)? as usize;
                        let hs_sz = self.rd_u32(cb.add(4))? as usize;
                        let ds_sz = self.rd_u32(cb.add(8))? as usize;
                        let ps_sz = self.rd_u32(cb.add(12))? as usize;
                        let vs_off = self.rd_u32(cb.add(16))? as usize;
                        let hs_off = self.rd_u32(cb.add(20))? as usize;
                        let ds_off = self.rd_u32(cb.add(24))? as usize;
                        let ps_off = self.rd_u32(cb.add(28))? as usize;
                        self.read_array(cb.add(0x20), 1, vs_sz, 15)?;
                        self.read_array(cb.add(0x28), 1, hs_sz, 15)?;
                        self.read_array(cb.add(0x30), 1, ds_sz, 15)?;
                        self.read_array(cb.add(0x38), 1, ps_sz, 15)?;
                        self.read_array(cb.add(0x40), 2, vs_off, 1)?;
                        self.read_array(cb.add(0x48), 2, hs_off, 1)?;
                        self.read_array(cb.add(0x50), 2, ds_off, 1)?;
                        self.read_array(cb.add(0x58), 2, ps_off, 1)?;
                    }
                }
                if let Some(sm) = self.read_array(hdr.add(0x3a0), 8, layer_count, 7)? {
                    for i in 0..layer_count {
                        self.read_string(sm.add(i * 8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_LIGHT_DEF => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_asset_ptr(ASSET_IMAGE, hdr.add(0x08))?; // attenuation.image
                self.read_asset_ptr(ASSET_IMAGE, hdr.add(0x18))?; // cucoloris.image
                self.pop()?;
            }
            ASSET_FX => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let n = (self.rd_u32(hdr.add(0x14))? as i32
                    + self.rd_u32(hdr.add(0x18))? as i32
                    + self.rd_u32(hdr.add(0x1c))? as i32)
                    .max(0) as usize;
                if let Some(elems) = self.read_array(hdr.add(0x38), 0x138, n, 3)? {
                    for i in 0..n {
                        self.read_fx_elem_def(elems.add(i * 0x138))?;
                    }
                }
                self.pop()?;
            }
            ASSET_PHYSPRESET => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                self.read_string(hdr.add(0x20))?; // sndAliasPrefix (+0x20)
                self.pop()?;
            }
            ASSET_PHYSCOLLMAP => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let count = self.rd_u32(hdr.add(0x08))? as usize;
                if let Some(geoms) = self.read_array(hdr.add(0x10), 0x48, count, 3)? {
                    for i in 0..count {
                        let g = geoms.add(i * 0x48);
                        if let Some(bw) = self.read_array(g, 0x58, 1, 3)? {
                            let numsides = self.rd_u16(bw.add(0x18))? as usize;
                            if let Some(sides) = self.read_array(bw.add(0x20), 0x10, numsides, 3)? {
                                for s in 0..numsides {
                                    self.read_array(sides.add(s * 0x10), 0x14, 1, 3)?;
                                }
                            }
                            let total_edges = self.rd_u32(bw.add(0x48))? as usize;
                            self.read_array(bw.add(0x28), 1, total_edges, 0)?;
                            self.read_array(bw.add(0x50), 0x14, numsides, 3)?;
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_XMODELSURFS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let n = self.rd_u16(hdr.add(0x10))? as usize;
                if let Some(surfs) = self.read_array(hdr.add(0x08), 0xe8, n, 3)? {
                    for i in 0..n {
                        self.read_xsurface(surfs.add(i * 0xe8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_XMODEL => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let num_bones = self.rd_u8(hdr.add(0x08))? as usize;
                let num_root = self.rd_u8(hdr.add(0x09))? as usize;
                let num_surfs = self.rd_u8(hdr.add(0x0a))? as usize;
                let num_rmp = self.rd_u8(hdr.add(0x0b))? as usize;
                let nb = num_bones.saturating_sub(num_root);
                self.read_array(hdr.add(0x30), 4, num_bones, 3)?; // boneNames
                self.read_array(hdr.add(0x38), 1, nb, 0)?; // parentList
                self.read_array(hdr.add(0x40), 8, nb, 1)?; // tagAngles
                self.read_array(hdr.add(0x48), 12, nb, 3)?; // tagPositions
                self.read_array(hdr.add(0x50), 1, num_bones, 0)?; // partClassification
                self.read_array(hdr.add(0x58), 32, num_bones, 3)?; // baseMat
                self.read_array(hdr.add(0x60), 16, num_rmp, 15)?; // reactiveMotionParts
                if let Some(mats) = self.read_array(hdr.add(0x68), 8, num_surfs, 7)? {
                    for i in 0..num_surfs {
                        self.read_asset_ptr(ASSET_MATERIAL, mats.add(i * 8))?;
                    }
                }
                for l in 0..6 {
                    self.read_asset_ptr(ASSET_XMODELSURFS, hdr.add(0x70 + l * 0x40 + 0x08))?;
                }
                let num_coll = self.rd_u32(hdr.add(0x1f4))? as i32;
                if num_coll > 0 {
                    self.read_array(hdr.add(0x1f8), 36, num_coll as usize, 3)?;
                }
                self.read_array(hdr.add(0x208), 28, num_bones, 3)?; // boneInfo
                self.read_array(hdr.add(0x230), 2, num_surfs, 1)?; // invHighMipRadius
                self.read_asset_ptr(ASSET_PHYSPRESET, hdr.add(0x240))?;
                self.read_asset_ptr(ASSET_PHYSCOLLMAP, hdr.add(0x248))?;
                self.pop()?;
            }
            ASSET_XANIMPARTS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let num_bones = self.rd_u8(hdr.add(0x1e))? as usize;
                let notify_count = self.rd_u8(hdr.add(0x1f))? as usize;
                let num_frames = self.rd_u16(hdr.add(0x12))? as usize;
                let idx_size = if num_frames < 256 { 1usize } else { 2usize };
                self.read_array(hdr.add(0x38), 4, num_bones, 3)?; // names
                self.read_array(hdr.add(0x78), 8, notify_count, 3)?; // notify
                if let Some(dp) = self.read_array(hdr.add(0x80), 24, 1, 3)? {
                    if let Some(tr) = self.read_array(dp, 1, 8, 3)? {
                        let sz = self.rd_u16(tr)? as usize;
                        let small = self.rd_u8(tr.add(2))?;
                        if sz == 0 {
                            self.read_bytes(12)?;
                        } else {
                            self.read_bytes(32)?;
                            self.read_bytes((sz + 1) * idx_size)?;
                            let (cnt, al) = if small != 0 {
                                ((sz + 1) * 3, 0)
                            } else {
                                ((sz + 1) * 6, 3)
                            };
                            self.read_array(tr.add(0x20), 1, cnt, al)?;
                        }
                    }
                    if let Some(q2) = self.read_array(dp.add(8), 1, 8, 3)? {
                        let sz = self.rd_u16(q2)? as usize;
                        if sz == 0 {
                            self.read_bytes(4)?;
                        } else {
                            self.read_bytes(8)?;
                            self.read_bytes((sz + 1) * idx_size)?;
                            self.read_array(q2.add(8), 1, (sz + 1) * 4, 3)?;
                        }
                    }
                    if let Some(q) = self.read_array(dp.add(16), 1, 8, 3)? {
                        let sz = self.rd_u16(q)? as usize;
                        if sz == 0 {
                            self.read_bytes(8)?;
                        } else {
                            self.read_bytes(8)?;
                            self.read_bytes((sz + 1) * idx_size)?;
                            self.read_array(q.add(8), 1, (sz + 1) * 8, 3)?;
                        }
                    }
                }
                let db_cnt = self.rd_u16(hdr.add(0x08))? as usize;
                let ds_cnt = self.rd_u16(hdr.add(0x0a))? as usize;
                let di_cnt = self.rd_u16(hdr.add(0x0c))? as usize;
                let rdb_cnt = self.rd_u16(hdr.add(0x0e))? as usize;
                let rdi_cnt = self.rd_u16(hdr.add(0x10))? as usize;
                let rds_cnt = self.rd_u32(hdr.add(0x24))? as usize;
                let idx_cnt = self.rd_u32(hdr.add(0x28))? as usize;
                self.read_array(hdr.add(0x40), 1, db_cnt, 0)?;
                self.read_array(hdr.add(0x48), 2, ds_cnt, 1)?;
                self.read_array(hdr.add(0x50), 4, di_cnt, 3)?;
                self.read_array(hdr.add(0x58), 2, rds_cnt, 1)?;
                self.read_array(hdr.add(0x60), 1, rdb_cnt, 0)?;
                self.read_array(hdr.add(0x68), 4, rdi_cnt, 3)?;
                self.read_array(hdr.add(0x70), idx_size, idx_cnt, idx_size - 1)?;
                self.pop()?;
            }
            ASSET_SOUND_CURVE | ASSET_LPF_CURVE | ASSET_REVERB_CURVE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr.add(0x08))?; // filename
                self.pop()?;
            }
            ASSET_REVERB_PRESET | ASSET_DOPPLER_PRESET => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.pop()?;
            }
            ASSET_SNDDRIVER_GLOBALS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_array(hdr.add(0x10), 56, 26, 3)?; // reverbSettings[26]
                self.pop()?;
            }
            ASSET_LOADED_SOUND => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name (+0x00)
                let loaded_size = (self.rd_u32(hdr.add(0x30))? as i32).max(0) as usize;
                self.push(BLOCK_TEMP);
                let data_raw = self.rd_u64(hdr.add(0x08))?;
                if data_raw != 0 && Self::is_inline(data_raw) {
                    let stream_start = self.pos;
                    if self.read_array(hdr.add(0x08), 1, loaded_size, 0)?.is_some() {
                        self.loaded_sound_data.insert(id, (stream_start, loaded_size));
                    }
                } else if data_raw != 0 {
                    // Alias pointer in stream
                    self.read_array(hdr.add(0x08), 1, loaded_size, 0)?;
                }
                self.pop()?;
                let seek_size = (self.rd_u32(hdr.add(0x34))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x10), 1, seek_size, 0)?; // seekTable
                self.pop()?;
            }
            ASSET_SOUND => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // aliasName (+0x00)
                let count = self.rd_u32(hdr.add(0x10))? as usize;
                if let Some(aliases) = self.read_array(hdr.add(0x08), 0xc8, count, 3)? {
                    for i in 0..count {
                        self.read_sound_alias(aliases.add(i * 0xc8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_FONT => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // fontName
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x10))?;
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x18))?;
                let glyph_count = (self.rd_u32(hdr.add(0x0c))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x20), 24, glyph_count, 3)?;
                self.pop()?;
            }
            ASSET_TRACER => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x08))?;
                self.pop()?;
            }
            ASSET_IMPACT_FX => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                if let Some(tbl) = self.read_array(hdr.add(0x08), 0x130, 15, 3)? {
                    for i in 0..15 {
                        let e = tbl.add(i * 0x130);
                        // nonflesh[31] (+0x00..+0xf8) + flesh[7] (+0xf8..+0x130) = 38 FxEffectDef*
                        for j in 0..38 {
                            self.read_asset_ptr(ASSET_FX, e.add(j * 8))?;
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_SURFACE_FX => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                if let Some(tbl) = self.read_array(hdr.add(0x08), 0xf8, 6, 3)? {
                    for i in 0..6 {
                        let e = tbl.add(i * 0xf8);
                        for j in 0..31 {
                            self.read_asset_ptr(ASSET_FX, e.add(j * 8))?;
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_PARTICLE_SIM_ANIMATION => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x08))?;
                let pdata_cnt = self.rd_u32(hdr.add(0x40))? as usize;
                let frame_cnt = self.rd_u32(hdr.add(0x18))? as usize;
                let color_cnt = self.rd_u32(hdr.add(0x3c))? as usize;
                self.read_array(hdr.add(0x48), 32, pdata_cnt, 31)?;
                self.read_array(hdr.add(0x50), 8, frame_cnt, 3)?;
                self.read_array(hdr.add(0x58), 16, color_cnt, 3)?;
                self.pop()?;
            }
            ASSET_COLORIZATION => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr.add(0x28))?; // name
                self.pop()?;
            }
            ASSET_COLORIZATIONSET => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                for off in [0x30, 0x38, 0x40, 0x48, 0x50] {
                    self.read_asset_ptr(ASSET_COLORIZATION, hdr.add(off))?;
                }
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x58))?;
                self.pop()?;
            }
            ASSET_TONEMAPPING => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr.add(0x68))?; // name
                self.pop()?;
            }
            ASSET_VECTORFIELD => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let nx = self.rd_u32(hdr.add(0x34))? as usize;
                let ny = self.rd_u32(hdr.add(0x38))? as usize;
                let nz = self.rd_u32(hdr.add(0x3c))? as usize;
                let total = nx.saturating_mul(ny).saturating_mul(nz);
                self.read_array(hdr.add(0x08), 16, total, 3)?;
                self.pop()?;
            }
            ASSET_LEADERBOARD => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let col_cnt = (self.rd_u32(hdr.add(0x0c))? as i32).max(0) as usize;
                if let Some(cols) = self.read_array(hdr.add(0x18), 0x38, col_cnt, 3)? {
                    for i in 0..col_cnt {
                        let c = cols.add(i * 0x38);
                        self.read_string(c)?; // name
                        self.read_string(c.add(0x18))?; // statName
                    }
                }
                self.pop()?;
            }
            ASSET_STRUCTURED_DATA_DEF => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let def_cnt = self.rd_u32(hdr.add(0x08))? as usize;
                if let Some(defs) = self.read_array(hdr.add(0x10), 0x58, def_cnt, 3)? {
                    for i in 0..def_cnt {
                        let d = defs.add(i * 0x58);
                        let enum_cnt = (self.rd_u32(d.add(0x08))? as i32).max(0) as usize;
                        if let Some(enums) = self.read_array(d.add(0x10), 16, enum_cnt, 3)? {
                            for e in 0..enum_cnt {
                                let en = enums.add(e * 16);
                                let ec = (self.rd_u32(en)? as i32).max(0) as usize;
                                self.read_array(en.add(8), 8, ec, 3)?;
                            }
                        }
                        let struct_cnt = (self.rd_u32(d.add(0x18))? as i32).max(0) as usize;
                        if let Some(structs) = self.read_array(d.add(0x20), 24, struct_cnt, 3)? {
                            for s in 0..struct_cnt {
                                let st = structs.add(s * 24);
                                let pc = (self.rd_u32(st)? as i32).max(0) as usize;
                                self.read_array(st.add(8), 20, pc, 3)?;
                            }
                        }
                        let idx_cnt = (self.rd_u32(d.add(0x28))? as i32).max(0) as usize;
                        self.read_array(d.add(0x30), 16, idx_cnt, 3)?;
                        let ea_cnt = (self.rd_u32(d.add(0x38))? as i32).max(0) as usize;
                        self.read_array(d.add(0x40), 16, ea_cnt, 3)?;
                    }
                }
                self.pop()?;
            }
            ASSET_ANIMCLASS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // className
                if let Some(sm) = self.read_array(hdr.add(0x08), 24, 1, 3)? {
                    let state_cnt = self.rd_u16(sm.add(0x04))? as usize;
                    if let Some(states) = self.read_array(sm.add(0x08), 40, state_cnt, 3)? {
                        for i in 0..state_cnt {
                            let st = states.add(i * 40);
                            let entry_cnt = self.rd_u8(st.add(0x0d))? as usize;
                            self.read_array(st.add(0x10), 112, 1, 3)?; // aimSet
                            self.read_array(st.add(0x18), 8, entry_cnt, 3)?; // animEntries
                            self.push(BLOCK_RUNTIME);
                            self.read_array(st.add(0x20), 8, entry_cnt, 3)?; // animIndices
                            self.pop()?;
                        }
                    }
                    let aim_cnt = self.rd_u16(sm.add(0x06))? as usize;
                    self.read_array(sm.add(0x10), 112, aim_cnt, 3)?;
                }
                self.read_asset_ptr(ASSET_SCRIPTABLE, hdr.add(0x18))?;
                let snd_cnt = self.rd_u16(hdr.add(0x20))? as usize;
                let fx_cnt = self.rd_u16(hdr.add(0x22))? as usize;
                self.read_array(hdr.add(0x28), 4, snd_cnt, 3)?;
                self.read_array(hdr.add(0x30), 4, snd_cnt, 3)?;
                self.read_array(hdr.add(0x38), 4, snd_cnt, 3)?;
                self.read_array(hdr.add(0x40), 4, fx_cnt, 3)?;
                if let Some(fxs) = self.read_array(hdr.add(0x48), 8, fx_cnt, 7)? {
                    for i in 0..fx_cnt {
                        self.read_asset_ptr(ASSET_FX, fxs.add(i * 8))?;
                    }
                }
                self.read_array(hdr.add(0x50), 4, fx_cnt, 3)?;
                self.pop()?;
            }
            ASSET_SCRIPTABLE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_asset_ptr(ASSET_XMODEL, hdr.add(0x08))?; // baseModel
                self.read_string(hdr.add(0x10))?; // baseCollisionBrush
                self.read_string(hdr.add(0x18))?; // destroyedCollisionBrush
                let part_cnt = self.rd_u8(hdr.add(0x35))? as usize;
                let ev_stream_sz = self.rd_u8(hdr.add(0x39))? as usize;
                let ev_const_sz = self.rd_u8(hdr.add(0x3a))? as usize;
                self.scriptable_info.insert(id, (ev_const_sz, part_cnt, ev_stream_sz));
                if let Some(parts) = self.read_array(hdr.add(0x20), 16, part_cnt, 3)? {
                    for p in 0..part_cnt {
                        let part = parts.add(p * 16);
                        let state_cnt = self.rd_u8(part.add(0x0c))? as usize;
                        if let Some(states) = self.read_array(part, 24, state_cnt, 3)? {
                            for s in 0..state_cnt {
                                let st = states.add(s * 24);
                                let ev_cnt = self.rd_u8(st.add(0x10))? as usize;
                                if let Some(evs) = self.read_array(st.add(0x08), 40, ev_cnt, 3)? {
                                    for e in 0..ev_cnt {
                                        let ev = evs.add(e * 40);
                                        let ty = self.rd_u32(ev)?;
                                        let data = ev.add(8);
                                        match ty {
                                            0 | 6 => {
                                                self.read_asset_ptr(ASSET_XMODEL, data)?;
                                            }
                                            1 => {
                                                self.read_asset_ptr(ASSET_FX, data)?;
                                            }
                                            2 => {
                                                self.read_snd_alias_list_name(data)?;
                                            }
                                            3 | 9 => {
                                                self.read_string(data)?;
                                            }
                                            7 => {
                                                self.read_string(data.add(0x10))?;
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let nt_cnt = self.rd_u8(hdr.add(0x38))? as usize;
                if let Some(nts) = self.read_array(hdr.add(0x28), 24, nt_cnt, 3)? {
                    for i in 0..nt_cnt {
                        let nt = nts.add(i * 24);
                        let ty = self.rd_u32(nt.add(4))?;
                        let data = nt.add(8);
                        match ty {
                            0 => {
                                self.read_asset_ptr(ASSET_FX, data)?;
                            }
                            1 => {
                                self.read_snd_alias_list_name(data)?;
                            }
                            _ => {}
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_MENULIST => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let cnt = (self.rd_u32(hdr.add(0x08))? as i32).max(0) as usize;
                if let Some(menus) = self.read_array(hdr.add(0x10), 8, cnt, 7)? {
                    for i in 0..cnt {
                        self.read_asset_ptr(ASSET_MENU, menus.add(i * 8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_MENU => {
                self.push(BLOCK_VIRTUAL);
                if let Some(data) = self.read_array(hdr, 0x120, 1, 3)? {
                    self.read_menu_expr_supporting_data(data.add(0x110))?;
                    self.read_menu_event_handler_set(data.add(0x18))?;
                    self.read_menu_event_handler_set(data.add(0x28))?;
                    self.read_menu_event_handler_set(data.add(0x20))?;
                    self.read_menu_event_handler_set(data.add(0x30))?;
                    self.read_menu_event_handler_set(data.add(0x38))?;
                    self.read_menu_key_handler(data.add(0x40))?;
                    self.read_menu_statement(data.add(0x48))?;
                    self.read_string(data.add(0x50))?;
                    self.read_string(data.add(0x58))?;
                    for off in [0x70usize, 0x78, 0x80, 0x88, 0x90, 0x98, 0xa0] {
                        self.read_menu_statement(data.add(off))?;
                    }
                }
                // windowDef_t at +0x08
                self.read_string(hdr.add(0x08))?; // window.name
                self.read_string(hdr.add(0x38))?; // window.group
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0xb0))?; // window.background
                let item_cnt = (self.rd_u32(hdr.add(0xb8))? as i32).max(0) as usize;
                if let Some(items) = self.read_array(hdr.add(0xc0), 8, item_cnt, 7)? {
                    for i in 0..item_cnt {
                        self.read_menu_item(items.add(i * 8))?;
                    }
                }
                self.pop()?;
            }
            ASSET_ATTACHMENT => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // szInternalName
                self.read_string(hdr.add(0x08))?; // szDisplayName
                if let Some(arr) = self.read_array(hdr.add(0x20), 8, 64, 7)? {
                    for i in 0..64 {
                        self.read_asset_ptr(ASSET_XMODEL, arr.add(i * 8))?;
                    }
                }
                if let Some(arr) = self.read_array(hdr.add(0x28), 8, 64, 7)? {
                    for i in 0..64 {
                        self.read_asset_ptr(ASSET_XMODEL, arr.add(i * 8))?;
                    }
                }
                if let Some(arr) = self.read_array(hdr.add(0x30), 8, 16, 7)? {
                    for i in 0..16 {
                        self.read_asset_ptr(ASSET_XMODEL, arr.add(i * 8))?;
                    }
                }
                if let Some(ag) = self.read_array(hdr.add(0x38), 32, 1, 3)? {
                    self.read_asset_ptr(ASSET_TRACER, ag.add(0x10))?;
                }
                self.read_array(hdr.add(0x40), 9, 1, 3)?; // sight
                self.read_array(hdr.add(0x48), 2, 1, 1)?; // reload
                self.read_array(hdr.add(0x50), 3, 1, 0)?; // addOns
                if let Some(g) = self.read_array(hdr.add(0x58), 40, 1, 3)? {
                    self.read_asset_ptr(ASSET_MATERIAL, g.add(0x08))?;
                    self.read_asset_ptr(ASSET_MATERIAL, g.add(0x10))?;
                }
                self.read_array(hdr.add(0x60), 12, 1, 3)?; // aimAssist
                self.read_array(hdr.add(0x68), 24, 1, 3)?; // ammunition
                self.read_array(hdr.add(0x70), 28, 1, 3)?; // damage
                self.read_array(hdr.add(0x78), 76, 1, 3)?; // locationDamage
                self.read_array(hdr.add(0x80), 24, 1, 3)?; // idleSettings
                self.read_array(hdr.add(0x88), 64, 1, 3)?; // adsSettings
                self.read_array(hdr.add(0x90), 64, 1, 3)?; // adsSettingsMain
                self.read_array(hdr.add(0x98), 24, 1, 3)?; // scopeDriftSettings
                self.read_array(hdr.add(0xa0), 24, 1, 3)?; // scopeDriftSettingsMain
                self.read_array(hdr.add(0xa8), 48, 1, 3)?; // hipSpread
                self.read_array(hdr.add(0xb0), 88, 1, 3)?; // gunKick
                self.read_array(hdr.add(0xb8), 48, 1, 3)?; // viewKick
                if let Some(ov) = self.read_array(hdr.add(0xc0), 64, 1, 3)? {
                    for off in [0x00usize, 0x08, 0x10, 0x18] {
                        self.read_asset_ptr(ASSET_MATERIAL, ov.add(off))?;
                    }
                }
                if let Some(ui) = self.read_array(hdr.add(0xc8), 32, 1, 3)? {
                    self.read_asset_ptr(ASSET_MATERIAL, ui)?;
                    self.read_asset_ptr(ASSET_MATERIAL, ui.add(0x08))?;
                }
                if let Some(rb) = self.read_array(hdr.add(0xd0), 16, 1, 3)? {
                    self.read_string(rb)?;
                    self.read_string(rb.add(0x08))?;
                }
                if let Some(pr) = self.read_array(hdr.add(0xd8), 144, 1, 3)? {
                    self.read_asset_ptr(ASSET_XMODEL, pr.add(0x28))?;
                    self.read_asset_ptr(ASSET_FX, pr.add(0x38))?;
                    self.read_snd_alias_list_name(pr.add(0x48))?;
                    self.read_asset_ptr(ASSET_FX, pr.add(0x50))?;
                    self.read_snd_alias_list_name(pr.add(0x58))?;
                    self.read_asset_ptr(ASSET_FX, pr.add(0x70))?;
                    self.read_asset_ptr(ASSET_FX, pr.add(0x80))?;
                    self.read_snd_alias_list_name(pr.add(0x88))?;
                }
                self.pop()?;
            }
            ASSET_WEAPON => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // szInternalName
                if let Some(wd) = self.read_array(hdr.add(0x08), 0xa98, 1, 3)? {
                    self.read_weapon_def(hdr, wd)?;
                }
                self.read_string(hdr.add(0x10))?; // szDisplayName
                self.read_array(hdr.add(0x18), 4, 32, 3)?; // hideTags
                if let Some(sc) = self.read_array(hdr.add(0x20), 8, 6, 7)? {
                    for i in 0..6 {
                        self.read_asset_ptr(ASSET_ATTACHMENT, sc.add(i * 8))?;
                    }
                }
                if let Some(ub) = self.read_array(hdr.add(0x28), 8, 3, 7)? {
                    for i in 0..3 {
                        self.read_asset_ptr(ASSET_ATTACHMENT, ub.add(i * 8))?;
                    }
                }
                if let Some(ot) = self.read_array(hdr.add(0x30), 8, 8, 7)? {
                    for i in 0..8 {
                        self.read_asset_ptr(ASSET_ATTACHMENT, ot.add(i * 8))?;
                    }
                }
                if let Some(an) = self.read_array(hdr.add(0x38), 8, 124, 7)? {
                    for i in 0..124 {
                        self.read_asset_ptr(ASSET_XANIMPARTS, an.add(i * 8))?;
                    }
                }
                // Overrides
                let n_ao = self.rd_u32(hdr.add(0x40))? as usize;
                if let Some(ao) = self.read_array(hdr.add(0x48), 40, n_ao, 3)? {
                    for i in 0..n_ao {
                        let e = ao.add(i * 40);
                        self.read_asset_ptr(ASSET_XANIMPARTS, e.add(0x08))?;
                        self.read_asset_ptr(ASSET_XANIMPARTS, e.add(0x10))?;
                    }
                }
                let n_so = self.rd_u32(hdr.add(0x50))? as usize;
                if let Some(so) = self.read_array(hdr.add(0x58), 32, n_so, 3)? {
                    for i in 0..n_so {
                        let e = so.add(i * 32);
                        self.read_snd_alias_list_name(e.add(0x08))?;
                        self.read_snd_alias_list_name(e.add(0x10))?;
                    }
                }
                let n_fo = self.rd_u32(hdr.add(0x60))? as usize;
                if let Some(fo) = self.read_array(hdr.add(0x68), 32, n_fo, 3)? {
                    for i in 0..n_fo {
                        let e = fo.add(i * 32);
                        self.read_asset_ptr(ASSET_FX, e.add(0x08))?;
                        self.read_asset_ptr(ASSET_FX, e.add(0x10))?;
                    }
                }
                let n_ro = self.rd_u32(hdr.add(0x70))? as usize;
                self.read_array(hdr.add(0x78), 16, n_ro, 3)?;
                let n_no = self.rd_u32(hdr.add(0x80))? as usize;
                if let Some(no) = self.read_array(hdr.add(0x88), 24, n_no, 3)? {
                    for i in 0..n_no {
                        let e = no.add(i * 24);
                        self.read_array(e.add(0x08), 4, 24, 3)?;
                        self.read_array(e.add(0x10), 4, 24, 3)?;
                    }
                }
                self.read_string(hdr.add(0xc0))?; // szAltWeaponName
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0xd8))?; // killIcon
                self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0xe0))?; // dpadIcon
                let k0 = self.rd_u16(hdr.add(0x104))? as usize;
                let k1 = self.rd_u16(hdr.add(0x106))? as usize;
                self.read_array(hdr.add(0x108), 8, k0, 3)?;
                self.read_array(hdr.add(0x110), 8, k1, 3)?;
                self.read_string(hdr.add(0x120))?; // szAdsrBaseSetting
                self.pop()?;
            }
            ASSET_VEHICLE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_string(hdr.add(0x10))?; // useHintString
                self.read_string(hdr.add(0xc0))?;
                self.read_asset_ptr(ASSET_PHYSPRESET, hdr.add(0xc8))?;
                self.read_string(hdr.add(0xd0))?;
                self.read_asset_ptr(ASSET_FX, hdr.add(0x220))?;
                self.read_asset_ptr(ASSET_FX, hdr.add(0x228))?;
                self.read_string(hdr.add(0x360))?;
                self.read_asset_ptr(ASSET_WEAPON, hdr.add(0x368))?;
                self.read_snd_alias_list_name(hdr.add(0x398))?;
                self.read_snd_alias_list_name(hdr.add(0x3a0))?;
                self.read_asset_ptr(ASSET_FX, hdr.add(0x3d0))?;
                self.read_asset_ptr(ASSET_FX, hdr.add(0x3d8))?;
                for off in [0x3e0usize, 0x3e8, 0x3f0, 0x3f8] {
                    self.read_asset_ptr(ASSET_MATERIAL, hdr.add(off))?;
                }
                for off in [
                    0x408usize, 0x410, 0x418, 0x420, 0x430, 0x438, 0x440, 0x448, 0x458, 0x460,
                    0x468, 0x478, 0x480, 0x488, 0x490, 0x4a0, 0x4b0, 0x4c0, 0x4d0, 0x4e0,
                ] {
                    self.read_snd_alias_list_name(hdr.add(off))?;
                }
                self.read_string(hdr.add(0x4f0))?;
                for i in 0..31 {
                    self.read_snd_alias_list_name(hdr.add(0x4f8 + i * 8))?;
                }
                self.read_string(hdr.add(0x600))?;
                self.pop()?;
            }
            ASSET_MAP_ENTS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let num_chars = (self.rd_u32(hdr.add(0x10))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x08), 1, num_chars, 0)?; // entityString
                self.read_map_triggers(hdr.add(0x18))?; // trigger
                self.read_map_triggers(hdr.add(0x48))?; // clientTrigger.trigger
                let ct_nodes = self.rd_u16(hdr.add(0x78))? as usize;
                self.read_array(hdr.add(0x80), 28, ct_nodes, 3)?; // clientTriggerAabbTree
                let trig_str_len = self.rd_u32(hdr.add(0x88))? as usize;
                self.read_array(hdr.add(0x90), 1, trig_str_len, 0)?; // triggerString
                let ct_cnt = self.rd_u32(hdr.add(0x48))? as usize; // clientTrigger.trigger.count
                self.read_array(hdr.add(0x98), 2, ct_cnt, 1)?; // visionSetTriggers
                self.read_array(hdr.add(0xa0), 1, ct_cnt, 1)?; // triggerType (align 1!)
                self.read_array(hdr.add(0xa8), 12, ct_cnt, 3)?; // origins
                self.read_array(hdr.add(0xb0), 4, ct_cnt, 3)?; // scriptDelay
                self.read_array(hdr.add(0xb8), 2, ct_cnt, 1)?; // audioTriggers
                self.read_array(hdr.add(0xc0), 2, ct_cnt, 1)?; // blendLookup
                self.read_array(hdr.add(0xc8), 2, ct_cnt, 1)?; // npcTriggers
                let blend_cnt = self.rd_u16(hdr.add(0xd0))? as usize;
                self.read_array(hdr.add(0xd8), 28, blend_cnt, 3)?; // blendNodes
                let spawn_cnt = self.rd_u16(hdr.add(0xe0))? as usize;
                self.read_array(hdr.add(0xe8), 40, spawn_cnt, 3)?; // spawns
                let spline_cnt = self.rd_u16(hdr.add(0xf0))? as usize;
                if let Some(splines) = self.read_array(hdr.add(0xf8), 16, spline_cnt, 3)? {
                    for s in 0..spline_cnt {
                        let sp = splines.add(s * 16);
                        let pt_cnt = self.rd_u16(sp)? as usize;
                        if let Some(pts) = self.read_array(sp.add(8), 72, pt_cnt, 3)? {
                            for p in 0..pt_cnt {
                                let pt = pts.add(p * 72);
                                self.read_array(pt.add(0x08), 1, 64, 0)?; // splineNodeLabel[64]
                                self.read_array(pt.add(0x38), 12, 4, 3)?; // positionCubic[4]
                                self.read_array(pt.add(0x40), 12, 3, 3)?; // tangentQuadratic[3]
                            }
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_ADDON_MAP_ENTS => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let num_chars = (self.rd_u32(hdr.add(0x10))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x08), 1, num_chars, 0)?; // entityString
                self.read_map_triggers(hdr.add(0x18))?; // trigger
                if let Some(ci) = self.read_array(hdr.add(0x48), 128, 1, 3)? {
                    self.read_clip_info(ci)?;
                }
                let sub_cnt = self.rd_u32(hdr.add(0x50))? as usize;
                if let Some(cmodels) = self.read_array(hdr.add(0x58), 80, sub_cnt, 3)? {
                    for i in 0..sub_cnt {
                        if let Some(ci) = self.read_array(cmodels.add(i * 80 + 0x20), 128, 1, 3)? {
                            self.read_clip_info(ci)?;
                        }
                    }
                }
                self.read_array(hdr.add(0x60), 60, sub_cnt, 3)?; // models
                self.pop()?;
            }
            ASSET_COMWORLD => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let pl_cnt = self.rd_u32(hdr.add(0x0c))? as usize;
                if let Some(pls) = self.read_array(hdr.add(0x10), 120, pl_cnt, 3)? {
                    for i in 0..pl_cnt {
                        self.read_string(pls.add(i * 120 + 0x70))?; // defName
                    }
                }
                let env_cnt = self.rd_u32(hdr.add(0x18))? as usize;
                self.read_array(hdr.add(0x20), 10, env_cnt, 3)?; // primaryLightEnvs
                self.pop()?;
            }
            ASSET_GLASSWORLD => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                if let Some(gd) = self.read_array(hdr.add(0x08), 144, 1, 3)? {
                    let pc = self.rd_u32(gd.add(0x08))? as usize;
                    self.read_array(gd, 12, pc, 3)?; // glassPieces
                    let nc = self.rd_u32(gd.add(0x10))? as usize;
                    if let Some(names) = self.read_array(gd.add(0x18), 24, nc, 3)? {
                        for i in 0..nc {
                            let gn = names.add(i * 24);
                            self.read_string(gn)?; // nameStr
                            let ic = self.rd_u16(gn.add(0x0c))? as usize;
                            self.read_array(gn.add(0x10), 2, ic, 1)?; // pieceIndices
                        }
                    }
                }
                self.pop()?;
            }
            ASSET_FXWORLD => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let gs = hdr.add(0x08);
                let def_cnt = self.rd_u32(gs.add(0x08))? as usize;
                if let Some(defs) = self.read_array(gs.add(0x30), 120, def_cnt, 3)? {
                    for i in 0..def_cnt {
                        let d = defs.add(i * 120);
                        self.read_asset_ptr(ASSET_PHYSPRESET, d.add(0x28))?;
                        self.read_asset_ptr(ASSET_MATERIAL, d.add(0x18))?;
                        self.read_asset_ptr(ASSET_MATERIAL, d.add(0x20))?;
                        self.read_asset_ptr(ASSET_FX, d.add(0x30))?;
                        self.read_asset_ptr(ASSET_FX, d.add(0x38))?;
                        self.read_asset_ptr(ASSET_FX, d.add(0x40))?;
                        self.read_asset_ptr(ASSET_FX, d.add(0x48))?;
                        self.read_snd_alias_list_name(d.add(0x50))?;
                        self.read_snd_alias_list_name(d.add(0x58))?;
                        self.read_snd_alias_list_name(d.add(0x60))?;
                    }
                }
                let piece_limit = self.rd_u32(hdr.add(0x14))? as usize;
                let piece_words = self.rd_u32(hdr.add(0x18))? as usize;
                let init_pieces = self.rd_u32(hdr.add(0x1c))? as usize;
                let geo_limit = self.rd_u32(hdr.add(0x2c))? as usize;
                let init_geo = self.rd_u32(hdr.add(0x34))? as usize;
                self.push(BLOCK_RUNTIME);
                self.read_array(hdr.add(0x40), 32, piece_limit, 3)?;
                self.read_array(hdr.add(0x48), 32, piece_limit, 3)?;
                self.read_array(hdr.add(0x50), 48, piece_limit, 3)?;
                self.read_array(hdr.add(0x58), 4, geo_limit, 3)?;
                self.read_array(hdr.add(0x60), 4, piece_words, 3)?;
                self.read_array(hdr.add(0x68), 4, piece_words * 3, 3)?;
                self.read_array(hdr.add(0x70), 1, (piece_limit * 16) & !15, 15)?;
                self.read_array(hdr.add(0x78), 12, piece_limit, 3)?;
                self.read_array(hdr.add(0x80), 4, piece_limit & !3, 15)?;
                self.pop()?;
                self.read_array(hdr.add(0x88), 2, init_pieces, 1)?; // initPiecePlaces? (+0x88)
                self.read_array(hdr.add(0x90), 56, init_pieces, 3)?; // initPieceStates
                self.read_array(hdr.add(0x98), 4, init_geo, 3)?; // initGeoData
                self.pop()?;
            }
            ASSET_VEHICLE_TRACK => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let seg_cnt = self.rd_u32(hdr.add(0x10))? as usize;
                if let Some(segs) = self.read_array(hdr.add(0x08), 72, seg_cnt, 3)? {
                    for i in 0..seg_cnt {
                        self.read_vehicle_track_segment(segs.add(i * 72))?;
                    }
                }
                self.pop()?;
            }
            ASSET_PATHDATA => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                let node_cnt = self.rd_u32(hdr.add(0x08))? as usize;
                if let Some(nodes) = self.read_array(hdr.add(0x10), 176, node_cnt, 3)? {
                    for i in 0..node_cnt {
                        let n = nodes.add(i * 176);
                        let link_cnt = self.rd_u16(n.add(0x44))? as usize;
                        self.read_array(n.add(0x48), 12, link_cnt, 3)?; // Links
                    }
                }
                let vis_bytes = (self.rd_u32(hdr.add(0x1c))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x20), 1, vis_bytes, 0)?;
                let tree_cnt = (self.rd_u32(hdr.add(0x28))? as i32).max(0) as usize;
                self.read_pathnode_trees(hdr.add(0x30), tree_cnt)?;
                let grp_cnt = (self.rd_u32(hdr.add(0x38))? as i32).max(0) as usize;
                if let Some(grps) = self.read_array(hdr.add(0x40), 16, grp_cnt, 3)? {
                    for i in 0..grp_cnt {
                        let g = grps.add(i * 16);
                        let tc = (self.rd_u32(g.add(4))? as i32).max(0) as usize;
                        self.read_pathnode_trees(g.add(8), tc)?;
                    }
                }
                let exp_bytes = (self.rd_u32(hdr.add(0x48))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x50), 1, exp_bytes, 0)?;
                let np_bytes = (self.rd_u32(hdr.add(0x58))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x60), 1, np_bytes, 0)?;
                let z_bytes = (self.rd_u32(hdr.add(0x6c))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x70), 1, z_bytes, 0)?;
                let ds_bytes = (self.rd_u32(hdr.add(0x78))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x80), 1, ds_bytes, 0)?;
                self.pop()?;
            }
            ASSET_CLIPMAP => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // name
                self.read_clip_info(hdr.add(0x10))?; // embedded info
                self.push(BLOCK_TEMP);
                if let Some(ci) = self.read_array(hdr.add(0x90), 128, 1, 3)? {
                    self.read_clip_info(ci)?;
                }
                self.pop()?;
                let sm_cnt = self.rd_u32(hdr.add(0x98))? as usize;
                if let Some(sms) = self.read_array(hdr.add(0xa0), 80, sm_cnt, 3)? {
                    for i in 0..sm_cnt {
                        self.read_asset_ptr(ASSET_XMODEL, sms.add(i * 80))?;
                    }
                }
                let node_cnt = self.rd_u32(hdr.add(0xa8))? as usize;
                if let Some(nodes) = self.read_array(hdr.add(0xb0), 16, node_cnt, 3)? {
                    for i in 0..node_cnt {
                        self.read_array(nodes.add(i * 16), 20, 1, 3)?; // plane
                    }
                }
                let leaf_cnt = self.rd_u32(hdr.add(0xb8))? as usize;
                self.read_array(hdr.add(0xc0), 40, leaf_cnt, 3)?;
                let vert_cnt = self.rd_u32(hdr.add(0xc8))? as usize;
                self.read_array(hdr.add(0xd0), 12, vert_cnt, 3)?;
                let tri_cnt = (self.rd_u32(hdr.add(0xd8))? as i32).max(0) as usize;
                self.read_array(hdr.add(0xe0), 2, tri_cnt * 3, 1)?;
                let walk_bytes = ((((tri_cnt * 3 + 31) as isize) >> 3) & !3).max(0) as usize;
                self.read_array(hdr.add(0xe8), 1, walk_bytes, 0)?;
                let border_cnt = (self.rd_u32(hdr.add(0xf0))? as i32).max(0) as usize;
                self.read_array(hdr.add(0xf8), 28, border_cnt, 3)?;
                let part_cnt = (self.rd_u32(hdr.add(0x100))? as i32).max(0) as usize;
                if let Some(parts) = self.read_array(hdr.add(0x108), 16, part_cnt, 3)? {
                    for i in 0..part_cnt {
                        let p = parts.add(i * 16);
                        let bc = self.rd_u8(p.add(1))? as usize;
                        self.read_array(p.add(8), 28, bc, 3)?;
                    }
                }
                let aabb_cnt = (self.rd_u32(hdr.add(0x110))? as i32).max(0) as usize;
                self.read_array(hdr.add(0x118), 32, aabb_cnt, 15)?;
                let sub_cnt = self.rd_u32(hdr.add(0x120))? as usize;
                if let Some(cmodels) = self.read_array(hdr.add(0x128), 80, sub_cnt, 3)? {
                    for i in 0..sub_cnt {
                        self.push(BLOCK_TEMP);
                        if let Some(ci) = self.read_array(cmodels.add(i * 80 + 0x20), 128, 1, 3)? {
                            self.read_clip_info(ci)?;
                        }
                        self.pop()?;
                    }
                }
                let smn_cnt = self.rd_u16(hdr.add(0x178))? as usize;
                self.read_array(hdr.add(0x180), 28, smn_cnt, 3)?;
                self.read_asset_ptr(ASSET_MAP_ENTS, hdr.add(0x130))?;
                let stage_cnt = self.rd_u8(hdr.add(0x140))? as usize;
                if let Some(stages) = self.read_array(hdr.add(0x138), 24, stage_cnt, 3)? {
                    for i in 0..stage_cnt {
                        self.read_string(stages.add(i * 24))?;
                    }
                }
                self.read_map_triggers(hdr.add(0x148))?;
                for t in 0..2usize {
                    let dc = self.rd_u16(hdr.add(0x188 + t * 2))? as usize;
                    if let Some(defs) = self.read_array(hdr.add(0x190 + t * 8), 120, dc, 3)? {
                        for i in 0..dc {
                            let d = defs.add(i * 120);
                            self.read_asset_ptr(ASSET_XMODEL, d.add(0x20))?;
                            self.read_asset_ptr(ASSET_FX, d.add(0x30))?;
                            self.read_asset_ptr(ASSET_PHYSPRESET, d.add(0x38))?;
                            self.read_array(d.add(0x40), 44, 1, 3)?; // hinge
                            self.read_array(d.add(0x48), 28, 1, 3)?; // linkTo
                        }
                    }
                }
                self.push(BLOCK_RUNTIME);
                for t in 0..2usize {
                    let dc = self.rd_u16(hdr.add(0x188 + t * 2))? as usize;
                    self.read_array(hdr.add(0x1a0 + t * 8), 32, dc, 3)?;
                }
                for t in 0..2usize {
                    let dc = self.rd_u16(hdr.add(0x188 + t * 2))? as usize;
                    self.read_array(hdr.add(0x1b0 + t * 8), 40, dc, 3)?;
                }
                for t in 0..2usize {
                    let dc = self.rd_u16(hdr.add(0x188 + t * 2))? as usize;
                    self.read_array(hdr.add(0x1c0 + t * 8), 20, dc, 3)?;
                }
                self.pop()?;
                let anchor_cnt = self.rd_u32(hdr.add(0x1d0))? as usize;
                self.read_array(hdr.add(0x1d8), 4, anchor_cnt, 3)?;
                let inst_cnt = self.rd_u32(hdr.add(0x1e4))? as usize;
                if let Some(insts) = self.read_array(hdr.add(0x1f0), 120, inst_cnt, 3)? {
                    for i in 0..inst_cnt {
                        let ins = insts.add(i * 120);
                        let def_id = self.read_asset_ptr(ASSET_SCRIPTABLE, ins)?;
                        let (ev_const_sz, part_cnt, ev_stream_sz) = def_id
                            .and_then(|did| self.scriptable_info.get(&did).copied())
                            .unwrap_or((0, 0, 0));
                        self.read_array(ins.add(0x08), 1, ev_const_sz, 0)?;
                        self.push(BLOCK_RUNTIME);
                        self.read_asset_ptr(ASSET_XMODEL, ins.add(0x38))?;
                        self.read_array(ins.add(0x40), 4, part_cnt, 3)?;
                        self.read_array(ins.add(0x48), 1, ev_stream_sz, 0)?;
                        self.pop()?;
                    }
                }
                let anim_cnt = self.rd_u32(hdr.add(0x1f8))? as usize;
                if let Some(anims) = self.read_array(hdr.add(0x200), 16, anim_cnt, 3)? {
                    for i in 0..anim_cnt {
                        self.read_string(anims.add(i * 16))?;
                    }
                }
                self.pop()?;
            }
            ASSET_GFXWORLD => {
                self.read_gfx_world(hdr)?;
            }
            ASSET_EQUIPMENT_SND_TABLE => {
                self.push(BLOCK_VIRTUAL);
                self.read_string(hdr)?; // szName
                let num_cloth = self.rd_u32(hdr.add(0x08))? as usize;
                let num_rattle = self.rd_u32(hdr.add(0x0c))? as usize;
                let num_move = self.rd_u32(hdr.add(0x10))? as usize;
                if let Some(ct) = self.read_array(hdr.add(0x18), 8, num_cloth, 3)? {
                    for i in 0..num_cloth {
                        self.read_string(ct.add(i * 8))?;
                    }
                }
                if let Some(rt) = self.read_array(hdr.add(0x20), 16, num_rattle, 3)? {
                    for i in 0..num_rattle {
                        self.read_string(rt.add(i * 16))?;
                    }
                }
                for off in [0x28usize, 0x30] {
                    if let Some(a) = self.read_array(hdr.add(off), 8, num_cloth, 3)? {
                        for c in 0..num_cloth {
                            if let Some(b) = self.read_array(a.add(c * 8), 8, num_rattle, 3)? {
                                for r in 0..num_rattle {
                                    self.read_array(b.add(r * 8), 12, num_move, 3)?;
                                }
                            }
                        }
                    }
                }
                self.read_equip_sound_set_move_types(hdr.add(0x38), num_cloth, num_move)?;
                self.read_equip_sound_set_move_types(hdr.add(0x40), num_rattle, num_move)?;
                self.read_equip_sound_sets(hdr.add(0x48), num_move)?;
                if let Some(m) = self.read_array(hdr.add(0x50), 224, num_cloth, 3)? {
                    for c in 0..num_cloth {
                        let row = m.add(c * 224);
                        for j in 0..14 {
                            self.read_snd_alias_list_name(row.add(j * 16))?;
                            self.read_snd_alias_list_name(row.add(j * 16 + 8))?;
                        }
                    }
                }
                self.pop()?;
            }
            _ => {
                bail!("IW6 loader for asset type {ty} ({}) not yet implemented", asset_type_name(ty));
            }
        }
        Ok(())
    }

    fn read_technique(&mut self, slot: Addr) -> Result<()> {
        let raw = self.rd_u64(slot)?;
        if raw == 0 {
            return Ok(());
        }
        if !Self::is_inline(raw) {
            self.wr_u64(slot, Addr(raw).canonical().0)?;
            return Ok(());
        }
        self.align(3);
        let insert_slot = if raw == INSERT { Some(self.insert_pointer()?) } else { None };
        // MaterialTechniqueHeader = 16 bytes (+0x00 name, +0x08 flags, +0x0a passCount)
        let tech = self.read_bytes(16)?;
        let pass_count = self.rd_u16(tech.add(0x0a))? as usize;
        if pass_count > 0 {
            self.read_bytes(pass_count * 0x48)?;
        }
        self.wr_u64(slot, tech.0)?;
        if let Some(ins) = insert_slot {
            self.wr_u64(ins, tech.0)?;
        }
        for p in 0..pass_count {
            let pass = tech.add(16 + p * 0x48);
            self.read_asset_ptr(ASSET_VERTEXSHADER, pass)?;
            self.read_asset_ptr(ASSET_VERTEXDECL, pass.add(0x08))?;
            self.read_asset_ptr(ASSET_HULLSHADER, pass.add(0x10))?;
            self.read_asset_ptr(ASSET_DOMAINSHADER, pass.add(0x18))?;
            self.read_asset_ptr(ASSET_PIXELSHADER, pass.add(0x20))?;
            let arg_count = self.rd_u8(pass.add(0x29))? as usize
                + self.rd_u8(pass.add(0x2a))? as usize
                + self.rd_u8(pass.add(0x2b))? as usize;
            if let Some(args) = self.read_array(pass.add(0x40), 16, arg_count, 3)? {
                for a in 0..arg_count {
                    let arg = args.add(a * 16);
                    if self.rd_u8(arg)? == 4 {
                        self.read_array(arg.add(8), 4, 4, 3)?;
                    }
                }
            }
        }
        self.read_string(tech)?; // hdr.name
        Ok(())
    }

    fn read_fx_elem_def(&mut self, e: Addr) -> Result<()> {
        let elem_type = self.rd_u8(e.add(0xb4))?;
        let vis_count = self.rd_u8(e.add(0xb6))? as usize;
        let vel_n = self.rd_u8(e.add(0xb7))? as usize + 1;
        let vis_n = self.rd_u8(e.add(0xb8))? as usize + 1;
        self.read_array(e.add(0xc0), 0x60, vel_n, 3)?; // velSamples (96 B)
        self.read_array(e.add(0xc8), 0x50, vis_n, 3)?; // visSamples (80 B)

        // Visuals (+0xd0)
        if elem_type == 15 {
            if let Some(marks) = self.read_array(e.add(0xd0), 24, vis_count, 3)? {
                for i in 0..vis_count {
                    for m in 0..3 {
                        self.read_asset_ptr(ASSET_MATERIAL, marks.add(i * 24 + m * 8))?;
                    }
                }
            }
        } else if vis_count > 1 {
            if let Some(arr) = self.read_array(e.add(0xd0), 8, vis_count, 3)? {
                for i in 0..vis_count {
                    self.read_fx_visual(elem_type, arr.add(i * 8))?;
                }
            }
        } else {
            self.read_fx_visual(elem_type, e.add(0xd0))?;
        }

        // Effect references (+0xf0, +0xf8, +0x100)
        self.read_string(e.add(0xf0))?;
        self.read_string(e.add(0xf8))?;
        self.read_string(e.add(0x100))?;

        // Extended def (+0x118)
        let ext = e.add(0x118);
        if self.rd_u64(ext)? != 0 {
            match elem_type {
                3 => {
                    if let Some(tr) = self.read_array(ext, 48, 1, 3)? {
                        let vc = self.rd_u32(tr.add(0x14))? as usize;
                        let ic = self.rd_u32(tr.add(0x20))? as usize;
                        self.read_array(tr.add(0x18), 24, vc, 3)?;
                        self.read_array(tr.add(0x28), 2, ic, 1)?;
                    }
                }
                4 => {
                    if let Some(fl) = self.read_array(ext, 112, 1, 3)? {
                        let ix = self.rd_u32(fl.add(0x40))? as usize + 1;
                        let iy = self.rd_u32(fl.add(0x44))? as usize + 1;
                        let ci = self.rd_u32(fl.add(0x48))? as usize + 1;
                        let cs = self.rd_u32(fl.add(0x4c))? as usize + 1;
                        self.read_array(fl.add(0x50), 4, ix, 3)?;
                        self.read_array(fl.add(0x58), 4, iy, 3)?;
                        self.read_array(fl.add(0x60), 4, ci, 3)?;
                        self.read_array(fl.add(0x68), 4, cs, 3)?;
                    }
                }
                10 => {
                    self.read_array(ext, 52, 1, 3)?;
                }
                13 => {
                    self.read_array(ext, 24, 1, 3)?;
                }
                _ => {
                    self.read_array(ext, 1, 1, 0)?;
                }
            }
        }
        Ok(())
    }

    fn read_fx_visual(&mut self, elem_type: u8, slot: Addr) -> Result<()> {
        if self.rd_u64(slot)? == 0 {
            return Ok(());
        }
        match elem_type {
            5 => {
                self.read_asset_ptr(ASSET_PARTICLE_SIM_ANIMATION, slot)?;
            }
            11 => {
                self.read_asset_ptr(ASSET_XMODEL, slot)?;
            }
            12 => {}
            13 => {
                self.read_asset_ptr(ASSET_LIGHT_DEF, slot)?;
            }
            14 | 16 | 17 => {
                self.read_string(slot)?;
            }
            _ => {
                self.read_asset_ptr(ASSET_MATERIAL, slot)?;
            }
        }
        Ok(())
    }

    fn read_xsurface(&mut self, s: Addr) -> Result<()> {
        let vert_count = self.rd_u16(s.add(0x02))? as usize;
        let tri_count = self.rd_u16(s.add(0x04))? as usize;
        let rigid_count = self.rd_u8(s.add(0x06))? as usize;
        let subdiv_count = self.rd_u8(s.add(0x07))? as usize;

        self.read_array(s.add(0x18), 32, vert_count, 15)?; // verts0
        self.read_array(s.add(0x20), 6, tri_count, 15)?; // triIndices
        if let Some(rigids) = self.read_array(s.add(0x40), 16, rigid_count, 3)? {
            for i in 0..rigid_count {
                let r = rigids.add(i * 16);
                if let Some(ct) = self.read_array(r.add(8), 56, 1, 3)? {
                    let node_cnt = self.rd_u32(ct.add(0x18))? as usize;
                    self.read_array(ct.add(0x20), 16, node_cnt, 15)?;
                    let leaf_cnt = self.rd_u32(ct.add(0x28))? as usize;
                    self.read_array(ct.add(0x30), 2, leaf_cnt, 1)?;
                }
            }
        }
        let mut b = [0i32; 8];
        for i in 0..8 {
            b[i] = self.rd_u16(s.add(0x08 + i * 2))? as i16 as i32;
        }
        let blend_u16s = (b[0]
            + b[1] * 3
            + b[2] * 5
            + b[3] * 7
            + b[4] * 9
            + b[5] * 11
            + b[6] * 13
            + b[7] * 15)
            .max(0) as usize;
        self.read_array(s.add(0x48), 2, blend_u16s, 1)?; // blendVerts
        self.read_array(s.add(0x50), 32, vert_count, 0)?; // blendVertsTable
        self.read_array(s.add(0x68), 8, vert_count, 3)?; // lmapUnwrap

        if let Some(subdiv) = self.read_array(s.add(0x80), 56, 1, 3)? {
            if let Some(levels) = self.read_array(subdiv, 232, subdiv_count, 3)? {
                for l in 0..subdiv_count {
                    let lvl = levels.add(l * 232);
                    self.read_array(lvl, 16, rigid_count, 3)?; // rigidVertLists
                    let face_cnt = self.rd_u32(lvl.add(0x08))? as usize;
                    let reg_cnt = self.rd_u32(lvl.add(0x0c))? as usize;
                    let fp_sz = (self.rd_u32(lvl.add(0x1c))? & !3) as usize;
                    let ep_cnt = self.rd_u32(lvl.add(0x20))? as usize;
                    let vp_sz = (self.rd_u32(lvl.add(0x34))? & !3) as usize;
                    let nm_sz = (self.rd_u32(lvl.add(0x3c))? & !3) as usize;
                    let tp_cnt = self.rd_u32(lvl.add(0x40))? as usize;
                    self.read_array(lvl.add(0x50), 12, face_cnt, 1)?;
                    self.read_array(lvl.add(0x58), 32, reg_cnt, 1)?;
                    self.read_array(lvl.add(0x60), 4, reg_cnt, 3)?;
                    self.read_array(lvl.add(0x68), 1, fp_sz, 3)?;
                    self.read_array(lvl.add(0x70), 8, ep_cnt, 3)?;
                    self.read_array(lvl.add(0x78), 1, vp_sz, 3)?;
                    self.read_array(lvl.add(0x80), 1, nm_sz, 3)?;
                    self.read_array(lvl.add(0x88), 4, tp_cnt, 3)?;
                    self.read_array(lvl.add(0x90), 32, reg_cnt, 3)?;
                }
            }
        }
        let blend_sum: i32 = b.iter().sum();
        self.read_array(s.add(0x88), 4, blend_sum.max(0) as usize, 3)?; // tensionData
        self.read_array(s.add(0x90), 32, vert_count, 1)?; // tensionAccumTable
        Ok(())
    }

    fn read_sound_alias(&mut self, a: Addr) -> Result<()> {
        self.read_string(a)?; // aliasName
        self.read_string(a.add(0x08))?; // subtitle
        self.read_string(a.add(0x10))?; // secondaryAliasName
        self.read_string(a.add(0x18))?; // chainAliasName
        self.read_string(a.add(0x20))?; // mixerGroup
        if let Some(sf) = self.read_array(a.add(0x28), 56, 1, 3)? {
            let ty = self.rd_u8(sf)?;
            match ty {
                1 => {
                    self.read_asset_ptr(ASSET_LOADED_SOUND, sf.add(0x08))?;
                }
                2 => {
                    self.read_stream_file_name(sf.add(0x08))?;
                }
                3 => {
                    self.read_asset_ptr(ASSET_LOADED_SOUND, sf.add(0x20))?;
                    self.read_stream_file_name(sf.add(0x08))?;
                }
                _ => {}
            }
        }
        self.read_asset_ptr(ASSET_SOUND_CURVE, a.add(0x78))?;
        self.read_asset_ptr(ASSET_LPF_CURVE, a.add(0x80))?;
        self.read_asset_ptr(ASSET_REVERB_CURVE, a.add(0x88))?;
        if let Some(sm) = self.read_array(a.add(0xa0), 416, 1, 3)? {
            self.read_string(sm.add(0x08))?;
        }
        self.read_array(a.add(0xb0), 32, 1, 3)?; // context
        self.read_asset_ptr(ASSET_DOPPLER_PRESET, a.add(0xc0))?;
        Ok(())
    }

    fn read_stream_file_name(&mut self, sfn: Addr) -> Result<()> {
        let file_index = self.rd_u16(sfn.add(2))?;
        if file_index == 0 {
            self.read_string(sfn.add(8))?; // dir
            self.read_string(sfn.add(16))?; // name
        }
        Ok(())
    }

    fn read_snd_alias_list_name(&mut self, slot: Addr) -> Result<()> {
        if let Some(p) = self.read_array(slot, 8, 1, 7)? {
            self.read_string(p)?;
        }
        Ok(())
    }

    fn read_equip_sound_set_move_types(&mut self, slot: Addr, outer: usize, num_move: usize) -> Result<()> {
        if let Some(arr) = self.read_array(slot, 8, outer, 3)? {
            for i in 0..outer {
                self.read_equip_sound_sets(arr.add(i * 8), num_move)?;
            }
        }
        Ok(())
    }

    fn read_equip_sound_sets(&mut self, slot: Addr, count: usize) -> Result<()> {
        if let Some(arr) = self.read_array(slot, 16, count, 3)? {
            for i in 0..count {
                let e = arr.add(i * 16);
                self.read_snd_alias_list_name(e)?;
                self.read_snd_alias_list_name(e.add(8))?;
            }
        }
        Ok(())
    }

    fn read_menu_item(&mut self, slot: Addr) -> Result<()> {
        let Some(it) = self.read_array(slot, 0x1f8, 1, 3)? else {
            return Ok(());
        };
        self.read_string(it)?; // window.name
        self.read_string(it.add(0x30))?; // window.group
        self.read_asset_ptr(ASSET_MATERIAL, it.add(0xa8))?; // window.background
        self.read_string(it.add(0xf0))?; // text
        for off in [0x108usize, 0x110, 0x118, 0x120, 0x128, 0x130, 0x138, 0x140, 0x148] {
            self.read_menu_event_handler_set(it.add(off))?;
        }
        self.read_string(it.add(0x150))?; // dvar
        self.read_string(it.add(0x158))?; // dvarTest
        self.read_menu_key_handler(it.add(0x160))?;
        self.read_string(it.add(0x168))?; // enableDvar
        self.read_string(it.add(0x170))?; // localVar
        self.read_asset_ptr(ASSET_SOUND, it.add(0x180))?; // focusSound
        let it_type = self.rd_u32(it.add(0xc4))? as i32;
        self.read_menu_item_def_data(it.add(0x190), it_type)?;
        let fe_cnt = (self.rd_u32(it.add(0x198))? as i32).max(0) as usize;
        if let Some(fes) = self.read_array(it.add(0x1a0), 16, fe_cnt, 3)? {
            for i in 0..fe_cnt {
                self.read_menu_statement(fes.add(i * 16 + 8))?;
            }
        }
        for off in [0x1a8usize, 0x1b0, 0x1b8, 0x1c0, 0x1f0] {
            self.read_menu_statement(it.add(off))?;
        }
        Ok(())
    }

    fn read_menu_item_def_data(&mut self, slot: Addr, ty: i32) -> Result<()> {
        match ty {
            6 => {
                if let Some(lb) = self.read_array(slot, 472, 1, 3)? {
                    self.read_menu_event_handler_set(lb.add(0x1a0))?;
                    self.read_asset_ptr(ASSET_MATERIAL, lb.add(0x1c8))?;
                    self.read_menu_statement(lb.add(0x1d0))?;
                }
            }
            0 | 4 | 9 | 10 | 11 | 14 | 16 | 17 | 18 | 22 | 23 => {
                self.read_array(slot, 32, 1, 3)?;
            }
            12 => {
                if let Some(md) = self.read_array(slot, 648, 1, 3)? {
                    for i in 0..32 {
                        self.read_string(md.add(i * 8))?;
                    }
                    for i in 0..32 {
                        self.read_string(md.add(0x100 + i * 8))?;
                    }
                }
            }
            13 => {
                self.read_string(slot)?;
            }
            20 => {
                self.read_array(slot, 12, 1, 3)?;
            }
            21 => {
                self.read_array(slot, 4, 1, 3)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn read_menu_event_handler_set(&mut self, slot: Addr) -> Result<()> {
        let Some(set) = self.read_array(slot, 16, 1, 3)? else {
            return Ok(());
        };
        let cnt = (self.rd_u32(set)? as i32).max(0) as usize;
        if let Some(ptrs) = self.read_array(set.add(8), 8, cnt, 7)? {
            for i in 0..cnt {
                if let Some(h) = self.read_array(ptrs.add(i * 8), 16, 1, 3)? {
                    match self.rd_u8(h.add(8))? {
                        0 => {
                            self.read_string(h)?;
                        }
                        1 => {
                            if let Some(cs) = self.read_array(h, 16, 1, 3)? {
                                self.read_menu_statement(cs.add(8))?;
                                self.read_menu_event_handler_set(cs)?;
                            }
                        }
                        2 => {
                            self.read_menu_event_handler_set(h)?;
                        }
                        3 | 4 | 5 | 6 => {
                            if let Some(lv) = self.read_array(h, 16, 1, 3)? {
                                self.read_string(lv)?;
                                self.read_menu_statement(lv.add(8))?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    fn read_menu_key_handler(&mut self, mut slot: Addr) -> Result<()> {
        while let Some(kh) = self.read_array(slot, 24, 1, 3)? {
            self.read_menu_event_handler_set(kh.add(8))?;
            slot = kh.add(16);
        }
        Ok(())
    }

    fn read_menu_statement(&mut self, slot: Addr) -> Result<()> {
        let Some(st) = self.read_array(slot, 112, 1, 3)? else {
            return Ok(());
        };
        let cnt = (self.rd_u32(st)? as i32).max(0) as usize;
        if let Some(entries) = self.read_array(st.add(8), 16, cnt, 3)? {
            for i in 0..cnt {
                let e = entries.add(i * 16);
                if self.rd_u32(e.add(0x0c))? != 0 {
                    match self.rd_u32(e.add(0x08))? {
                        2 => {
                            self.read_string(e)?;
                        }
                        3 => {
                            self.read_menu_statement(e)?;
                        }
                        _ => {}
                    }
                }
            }
        }
        self.read_menu_expr_supporting_data(st.add(0x10))?;
        Ok(())
    }

    fn read_menu_expr_supporting_data(&mut self, slot: Addr) -> Result<()> {
        let Some(sd) = self.read_array(slot, 48, 1, 3)? else {
            return Ok(());
        };
        let fn_cnt = (self.rd_u32(sd)? as i32).max(0) as usize;
        if let Some(fns) = self.read_array(sd.add(8), 8, fn_cnt, 7)? {
            for i in 0..fn_cnt {
                self.read_menu_statement(fns.add(i * 8))?;
            }
        }
        let dv_cnt = (self.rd_u32(sd.add(0x10))? as i32).max(0) as usize;
        if let Some(dvs) = self.read_array(sd.add(0x18), 8, dv_cnt, 7)? {
            for i in 0..dv_cnt {
                if let Some(d) = self.read_array(dvs.add(i * 8), 16, 1, 3)? {
                    self.read_string(d.add(8))?;
                }
            }
        }
        let str_cnt = (self.rd_u32(sd.add(0x20))? as i32).max(0) as usize;
        if let Some(strs) = self.read_array(sd.add(0x28), 8, str_cnt, 7)? {
            for i in 0..str_cnt {
                self.read_string(strs.add(i * 8))?;
            }
        }
        Ok(())
    }

    fn read_weapon_def(&mut self, comp: Addr, wd: Addr) -> Result<()> {
        self.read_string(wd)?; // szOverlayName
        if let Some(arr) = self.read_array(wd.add(0x08), 8, 64, 7)? {
            for i in 0..64 {
                self.read_asset_ptr(ASSET_XMODEL, arr.add(i * 8))?;
            }
        }
        self.read_asset_ptr(ASSET_XMODEL, wd.add(0x10))?; // handXModel
        self.read_asset_ptr(ASSET_XMODEL, wd.add(0x18))?; // camoWorldModel
        self.read_asset_ptr(ASSET_XMODEL, wd.add(0x20))?; // camoViewModel
        self.read_asset_ptr(ASSET_MATERIAL, wd.add(0x28))?;
        self.read_asset_ptr(ASSET_MATERIAL, wd.add(0x30))?;
        if let Some(arr) = self.read_array(wd.add(0x38), 8, 63, 7)? {
            for i in 0..63 {
                self.read_asset_ptr(ASSET_MATERIAL, arr.add(i * 8))?;
            }
        }
        if let Some(arr) = self.read_array(wd.add(0x40), 8, 124, 7)? {
            for i in 0..124 {
                self.read_asset_ptr(ASSET_XANIMPARTS, arr.add(i * 8))?;
            }
        }
        if let Some(arr) = self.read_array(wd.add(0x48), 8, 124, 7)? {
            for i in 0..124 {
                self.read_asset_ptr(ASSET_XANIMPARTS, arr.add(i * 8))?;
            }
        }
        self.read_string(wd.add(0x50))?; // szModeName
        self.read_array(wd.add(0x58), 4, 24, 3)?; // notetrackSoundMapKeys
        self.read_array(wd.add(0x60), 4, 24, 3)?; // notetrackSoundMapValues
        self.read_array(wd.add(0x68), 4, 16, 3)?; // notetrackRumbleMapKeys
        self.read_array(wd.add(0x70), 4, 16, 3)?; // notetrackRumbleMapValues
        self.read_array(wd.add(0x78), 4, 16, 3)?; // notetrackFXMapKeys
        if let Some(arr) = self.read_array(wd.add(0x80), 8, 16, 7)? {
            for i in 0..16 {
                self.read_asset_ptr(ASSET_FX, arr.add(i * 8))?;
            }
        }
        self.read_array(wd.add(0x88), 4, 16, 3)?; // notetrackFXMapTagValues
        self.read_asset_ptr(ASSET_FX, wd.add(0xb8))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0xc0))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0xc8))?;
        for i in 0..48 {
            self.read_snd_alias_list_name(wd.add(0xd0 + i * 8))?;
        }
        for off in [0x250usize, 0x258] {
            if let Some(arr) = self.read_array(wd.add(off), 8, 31, 7)? {
                for i in 0..31 {
                    self.read_snd_alias_list_name(arr.add(i * 8))?;
                }
            }
        }
        for off in [0x260usize, 0x268, 0x270, 0x278, 0x280] {
            self.read_asset_ptr(ASSET_FX, wd.add(off))?;
        }
        self.read_asset_ptr(ASSET_MATERIAL, wd.add(0x288))?;
        self.read_asset_ptr(ASSET_MATERIAL, wd.add(0x290))?;
        if let Some(arr) = self.read_array(wd.add(0x348), 8, 64, 7)? {
            for i in 0..64 {
                self.read_asset_ptr(ASSET_XMODEL, arr.add(i * 8))?;
            }
        }
        for off in [0x350usize, 0x358, 0x360, 0x368] {
            self.read_asset_ptr(ASSET_XMODEL, wd.add(off))?;
        }
        for off in [0x370usize, 0x380, 0x390] {
            self.read_asset_ptr(ASSET_MATERIAL, wd.add(off))?;
        }
        self.read_string(wd.add(0x3a8))?;
        self.read_string(wd.add(0x3b8))?;
        self.read_string(wd.add(0x3d0))?;
        for off in [0x5b0usize, 0x5b8, 0x5c0, 0x5c8] {
            self.read_asset_ptr(ASSET_MATERIAL, wd.add(off))?;
        }
        self.read_asset_ptr(ASSET_PHYSCOLLMAP, wd.add(0x698))?;
        self.read_string(wd.add(0x710))?;
        self.read_asset_ptr(ASSET_XMODEL, wd.add(0x718))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x728))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x730))?;
        self.read_snd_alias_list_name(wd.add(0x738))?;
        self.read_snd_alias_list_name(wd.add(0x740))?;
        self.read_array(wd.add(0x760), 4, 31, 3)?;
        self.read_array(wd.add(0x768), 4, 31, 3)?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x770))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x778))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x798))?;
        self.read_snd_alias_list_name(wd.add(0x7a0))?;
        for i in 0..2 {
            self.read_string(wd.add(0x858 + i * 8))?;
            let kc = self.rd_u16(comp.add(0x104 + i * 2))? as usize;
            self.read_array(wd.add(0x868 + i * 8), 8, kc, 3)?;
        }
        self.read_string(wd.add(0x8c8))?;
        self.read_string(wd.add(0x8d0))?;
        self.read_string(wd.add(0x8f8))?;
        self.read_array(wd.add(0x928), 4, 22, 3)?;
        self.read_string(wd.add(0x930))?;
        self.read_string(wd.add(0x938))?;
        self.read_asset_ptr(ASSET_TRACER, wd.add(0x940))?;
        self.read_snd_alias_list_name(wd.add(0x970))?;
        self.read_asset_ptr(ASSET_FX, wd.add(0x978))?;
        self.read_string(wd.add(0x980))?;
        self.read_snd_alias_list_name(wd.add(0x998))?;
        for i in 0..4 {
            self.read_snd_alias_list_name(wd.add(0x9a0 + i * 8))?;
        }
        for i in 0..4 {
            self.read_snd_alias_list_name(wd.add(0x9c0 + i * 8))?;
        }
        self.read_snd_alias_list_name(wd.add(0x9e0))?;
        self.read_snd_alias_list_name(wd.add(0x9e8))?;
        self.read_asset_ptr(ASSET_XMODEL, wd.add(0xa90))?;
        Ok(())
    }

    fn read_map_triggers(&mut self, tr: Addr) -> Result<()> {
        let model_cnt = self.rd_u32(tr)? as usize;
        self.read_array(tr.add(0x08), 8, model_cnt, 3)?;
        let hull_cnt = self.rd_u32(tr.add(0x10))? as usize;
        self.read_array(tr.add(0x18), 32, hull_cnt, 3)?;
        let slab_cnt = self.rd_u32(tr.add(0x20))? as usize;
        self.read_array(tr.add(0x28), 20, slab_cnt, 3)?;
        Ok(())
    }

    fn read_clip_info(&mut self, ci: Addr) -> Result<()> {
        let plane_cnt = (self.rd_u32(ci)? as i32).max(0) as usize;
        self.read_array(ci.add(0x08), 20, plane_cnt, 3)?;
        let mat_cnt = self.rd_u32(ci.add(0x10))? as usize;
        if let Some(mats) = self.read_array(ci.add(0x18), 16, mat_cnt, 3)? {
            for i in 0..mat_cnt {
                self.read_string(mats.add(i * 16))?;
            }
        }
        let side_cnt = self.rd_u32(ci.add(0x20))? as usize;
        if let Some(sides) = self.read_array(ci.add(0x28), 16, side_cnt, 3)? {
            for i in 0..side_cnt {
                self.read_array(sides.add(i * 16), 20, 1, 3)?; // plane
            }
        }
        let edge_cnt = self.rd_u32(ci.add(0x30))? as usize;
        self.read_array(ci.add(0x38), 1, edge_cnt, 0)?;
        let lbn_cnt = self.rd_u32(ci.add(0x40))? as usize;
        if let Some(lbns) = self.read_array(ci.add(0x48), 24, lbn_cnt, 3)? {
            for i in 0..lbn_cnt {
                let n = lbns.add(i * 24);
                let lbc = self.rd_u16(n.add(2))? as i16;
                if lbc > 0 {
                    self.read_array(n.add(8), 2, lbc as usize, 1)?;
                }
            }
        }
        let lb_cnt = self.rd_u32(ci.add(0x50))? as usize;
        self.read_array(ci.add(0x58), 2, lb_cnt, 1)?;
        let brush_cnt = self.rd_u16(ci.add(0x60))? as usize;
        if let Some(brushes) = self.read_array(ci.add(0x68), 48, brush_cnt, 127)? {
            for i in 0..brush_cnt {
                let b = brushes.add(i * 48);
                if let Some(side) = self.read_array(b.add(8), 16, 1, 3)? {
                    self.read_array(side, 20, 1, 3)?;
                }
                self.read_array(b.add(16), 1, 1, 0)?; // baseAdjacentSide
            }
        }
        self.read_array(ci.add(0x70), 24, brush_cnt, 127)?; // brushBounds
        self.read_array(ci.add(0x78), 4, brush_cnt, 3)?; // brushContents
        Ok(())
    }

    fn read_vehicle_track_segment(&mut self, seg: Addr) -> Result<()> {
        self.read_string(seg)?; // targetName
        let sec_cnt = self.rd_u32(seg.add(0x10))? as usize;
        if let Some(secs) = self.read_array(seg.add(0x08), 72, sec_cnt, 3)? {
            for i in 0..sec_cnt {
                let s = secs.add(i * 72);
                let obs_cnt = self.rd_u32(s.add(0x40))? as usize;
                self.read_array(s.add(0x38), 12, obs_cnt, 3)?;
            }
        }
        let next_cnt = self.rd_u32(seg.add(0x20))? as usize;
        self.read_vehicle_track_branches(seg.add(0x18), next_cnt)?;
        let prev_cnt = self.rd_u32(seg.add(0x30))? as usize;
        self.read_vehicle_track_branches(seg.add(0x28), prev_cnt)?;
        Ok(())
    }

    fn read_vehicle_track_branches(&mut self, slot: Addr, count: usize) -> Result<()> {
        if let Some(ptrs) = self.read_array(slot, 8, count, 7)? {
            for i in 0..count {
                if let Some(seg) = self.read_array(ptrs.add(i * 8), 72, 1, 3)? {
                    self.read_vehicle_track_segment(seg)?;
                }
            }
        }
        Ok(())
    }

    fn read_pathnode_trees(&mut self, slot: Addr, count: usize) -> Result<()> {
        if let Some(trees) = self.read_array(slot, 24, count, 3)? {
            for i in 0..count {
                self.read_pathnode_tree(trees.add(i * 24))?;
            }
        }
        Ok(())
    }

    fn read_pathnode_tree(&mut self, tree: Addr) -> Result<()> {
        let axis = self.rd_u32(tree)? as i32;
        if axis < 0 {
            let cnt = (self.rd_u32(tree.add(8))? as i32).max(0) as usize;
            self.read_array(tree.add(16), 2, cnt, 1)?;
        } else {
            for c in 0..2usize {
                if let Some(ch) = self.read_array(tree.add(8 + c * 8), 24, 1, 3)? {
                    self.read_pathnode_tree(ch)?;
                }
            }
        }
        Ok(())
    }

    fn read_gfx_world(&mut self, hdr: Addr) -> Result<()> {
        self.push(BLOCK_VIRTUAL);
        self.read_string(hdr)?; // name
        self.read_string(hdr.add(0x08))?; // baseName

        let sky_cnt = (self.rd_u32(hdr.add(0x20))? as i32).max(0) as usize;
        if let Some(skies) = self.read_array(hdr.add(0x28), 32, sky_cnt, 3)? {
            for i in 0..sky_cnt {
                let sk = skies.add(i * 32);
                let sc = (self.rd_u32(sk)? as i32).max(0) as usize;
                self.read_array(sk.add(0x08), 4, sc, 3)?;
                self.read_asset_ptr(ASSET_IMAGE, sk.add(0x10))?;
            }
        }

        let plane_cnt = (self.rd_u32(hdr.add(0x14))? as i32).max(0) as usize;
        let node_cnt = (self.rd_u32(hdr.add(0x18))? as i32).max(0) as usize;
        let surf_cnt = self.rd_u32(hdr.add(0x1c))? as usize;
        let cell_cnt = (self.rd_u32(hdr.add(0x50))? as i32).max(0) as usize;
        self.read_array(hdr.add(0x58), 20, plane_cnt, 3)?; // dpvsPlanes.planes
        self.read_array(hdr.add(0x60), 2, node_cnt, 1)?; // dpvsPlanes.nodes
        self.push(BLOCK_RUNTIME);
        self.read_array(hdr.add(0x68), 4, cell_cnt << 9, 3)?; // sceneEntCellBits
        self.pop()?;

        let tree_counts = self.read_array(hdr.add(0x70), 4, cell_cnt, 3)?;
        if let Some(trees) = self.read_array(hdr.add(0x78), 8, cell_cnt, 127)? {
            if let Some(tc_addr) = tree_counts {
                for c in 0..cell_cnt {
                    let cnt = (self.rd_u32(tc_addr.add(c * 4))? as i32).max(0) as usize;
                    if let Some(nodes) = self.read_array(trees.add(c * 8), 56, cnt, 3)? {
                        for n in 0..cnt {
                            let nd = nodes.add(n * 56);
                            let sm_idx_cnt = self.rd_u16(nd.add(0x20))? as usize;
                            self.read_array(nd.add(0x28), 2, sm_idx_cnt, 1)?;
                        }
                    }
                }
            }
        }

        if let Some(cells) = self.read_array(hdr.add(0x80), 72, cell_cnt, 3)? {
            for c in 0..cell_cnt {
                let cell = cells.add(c * 72);
                let p_cnt = (self.rd_u32(cell.add(0x18))? as i32).max(0) as usize;
                if let Some(portals) = self.read_array(cell.add(0x20), 80, p_cnt, 3)? {
                    for p in 0..p_cnt {
                        let po = portals.add(p * 80);
                        let v_cnt = self.rd_u8(po.add(0x34))? as usize;
                        self.read_array(po.add(0x28), 12, v_cnt, 3)?;
                    }
                }
                let rp_cnt = self.rd_u8(cell.add(0x28))? as usize;
                self.read_array(cell.add(0x30), 1, rp_cnt, 0)?;
                let rpr_cnt = self.rd_u8(cell.add(0x38))? as usize;
                self.read_array(cell.add(0x40), 1, rpr_cnt, 0)?;
            }
        }

        // GfxWorldDraw at +0x88
        let draw = hdr.add(0x88);
        let rp_cnt = self.rd_u32(draw)? as usize;
        if let Some(rps) = self.read_array(draw.add(0x08), 8, rp_cnt, 7)? {
            for i in 0..rp_cnt {
                self.read_asset_ptr(ASSET_IMAGE, rps.add(i * 8))?;
            }
        }
        if let Some(orgs) = self.read_array(draw.add(0x10), 32, rp_cnt, 3)? {
            for i in 0..rp_cnt {
                let o = orgs.add(i * 32);
                let vc = self.rd_u32(o.add(0x18))? as usize;
                self.read_array(o.add(0x10), 96, vc, 3)?;
            }
        }
        self.push(BLOCK_RUNTIME);
        self.read_array(draw.add(0x18), 24, rp_cnt, 3)?;
        self.pop()?;
        let rpr_cnt = self.rd_u32(draw.add(0x20))? as usize;
        self.read_array(draw.add(0x28), 12, rpr_cnt, 3)?;
        self.read_array(draw.add(0x30), 1, rpr_cnt, 0)?;
        let lm_cnt = (self.rd_u32(draw.add(0x38))? as i32).max(0) as usize;
        if let Some(lms) = self.read_array(draw.add(0x40), 16, lm_cnt, 3)? {
            for i in 0..lm_cnt {
                self.read_asset_ptr(ASSET_IMAGE, lms.add(i * 16))?;
                self.read_asset_ptr(ASSET_IMAGE, lms.add(i * 16 + 8))?;
            }
        }
        self.push(BLOCK_RUNTIME);
        self.read_array(draw.add(0x48), 24, lm_cnt, 3)?;
        self.read_array(draw.add(0x50), 24, lm_cnt, 3)?;
        self.pop()?;
        self.read_asset_ptr(ASSET_IMAGE, draw.add(0x58))?;
        self.read_asset_ptr(ASSET_IMAGE, draw.add(0x60))?;
        let vtx_cnt = self.rd_u32(draw.add(0x6c))? as usize;
        self.read_array(draw.add(0x70), 44, vtx_cnt, 3)?;
        let vld_sz = self.rd_u32(draw.add(0x80))? as usize;
        self.read_array(draw.add(0x88), 1, vld_sz, 0)?;
        let idx_cnt = self.rd_u32(draw.add(0x98))? as usize;
        self.read_array(draw.add(0xa0), 2, idx_cnt, 1)?;

        // GfxLightGrid at +0x138
        let row_axis = (self.rd_u32(hdr.add(0x14c))? as usize).min(2);
        let max_v = self.rd_u16(hdr.add(0x146 + row_axis * 2))? as i32;
        let min_v = self.rd_u16(hdr.add(0x140 + row_axis * 2))? as i32;
        let row_cnt = (max_v - min_v + 1).max(0) as usize;
        self.read_array(hdr.add(0x158), 2, row_cnt, 1)?;
        let raw_row_sz = self.rd_u32(hdr.add(0x160))? as usize;
        self.read_array(hdr.add(0x168), 1, raw_row_sz, 0)?;
        let lg_entry_cnt = self.rd_u32(hdr.add(0x170))? as usize;
        self.read_array(hdr.add(0x178), 8, lg_entry_cnt, 3)?;
        let lg_color_cnt = self.rd_u32(hdr.add(0x180))? as usize;
        self.read_array(hdr.add(0x188), 168, lg_color_cnt, 3)?;
        let lg_stage_cnt = self.rd_u8(hdr.add(0x19f))? as usize;
        self.read_array(hdr.add(0x1a0), 4, lg_stage_cnt, 3)?;
        let lg_pal_cnt = self.rd_u32(hdr.add(0x1a8))? as usize;
        self.read_array(hdr.add(0x1b0), 4, lg_pal_cnt, 3)?;
        let lg_bs_sz = self.rd_u32(hdr.add(0x1b8))? as usize;
        self.read_array(hdr.add(0x1c0), 1, lg_bs_sz, 0)?;
        let lg_node_cnt = (self.rd_u32(hdr.add(0x70c))? as i32).max(0) as usize;
        self.read_array(hdr.add(0x740), 4, lg_node_cnt, 3)?;
        let lg_leaf_sz = (self.rd_u32(hdr.add(0x748))? as i32).max(0) as usize;
        self.read_array(hdr.add(0x750), 1, lg_leaf_sz, 0)?;

        let model_cnt = (self.rd_u32(hdr.add(0x758))? as i32).max(0) as usize;
        self.read_array(hdr.add(0x760), 60, model_cnt, 3)?;
        let mm_cnt = (self.rd_u32(hdr.add(0x784))? as i32).max(0) as usize;
        if let Some(mms) = self.read_array(hdr.add(0x788), 16, mm_cnt, 3)? {
            for i in 0..mm_cnt {
                self.read_asset_ptr(ASSET_MATERIAL, mms.add(i * 16))?;
            }
        }
        self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x798))?; // sun.spriteMaterial
        self.read_asset_ptr(ASSET_MATERIAL, hdr.add(0x7a0))?; // sun.flareMaterial
        self.read_asset_ptr(ASSET_IMAGE, hdr.add(0x840))?; // outdoorImage

        let pl_cnt = self.rd_u32(hdr.add(0x34))? as usize;
        let last_sun = self.rd_u32(hdr.add(0x30))? as usize;
        let non_sun = pl_cnt.saturating_sub(last_sun + 1);
        let cell_words = (cell_cnt + 31) >> 5;
        let dyn_m = self.rd_u32(hdr.add(0x9c0))? as usize;
        let dyn_b = self.rd_u32(hdr.add(0x9c4))? as usize;
        self.push(BLOCK_RUNTIME);
        self.read_array(hdr.add(0x848), 4, cell_cnt * cell_words, 3)?;
        self.read_array(hdr.add(0x850), 4, cell_words, 3)?;
        self.read_array(hdr.add(0x858), 6, dyn_m, 3)?;
        self.read_array(hdr.add(0x860), 4, dyn_b, 3)?;
        self.read_array(hdr.add(0x868), 4, non_sun << 13, 3)?;
        self.read_array(hdr.add(0x870), 4, non_sun * dyn_m, 3)?;
        self.read_array(hdr.add(0x878), 4, non_sun * dyn_b, 3)?;
        self.read_array(hdr.add(0x880), 2, dyn_m, 1)?;
        self.pop()?;

        for off in [0x888usize, 0x890] {
            if let Some(sgs) = self.read_array(hdr.add(off), 24, pl_cnt, 3)? {
                for i in 0..pl_cnt {
                    let sg = sgs.add(i * 24);
                    let sc = self.rd_u16(sg)? as usize;
                    let smc = self.rd_u16(sg.add(2))? as usize;
                    self.read_array(sg.add(8), 4, sc, 3)?;
                    self.read_array(sg.add(16), 2, smc, 1)?;
                }
            }
        }
        if let Some(lrs) = self.read_array(hdr.add(0x898), 16, pl_cnt, 3)? {
            for i in 0..pl_cnt {
                let lr = lrs.add(i * 16);
                let hc = self.rd_u32(lr)? as usize;
                if let Some(hulls) = self.read_array(lr.add(8), 88, hc, 3)? {
                    for h in 0..hc {
                        let hu = hulls.add(h * 88);
                        let ac = self.rd_u32(hu.add(0x48))? as usize;
                        self.read_array(hu.add(0x50), 20, ac, 3)?;
                    }
                }
            }
        }

        // GfxWorldDpvsStatic at +0x8a0
        let sm_cnt = self.rd_u32(hdr.add(0x8a0))? as usize;
        let static_surf_cnt = self.rd_u32(hdr.add(0x8a4))? as usize;
        let sm_vis_cnt = self.rd_u32(hdr.add(0x8d0))? as usize;
        let surf_vis_cnt = self.rd_u32(hdr.add(0x8d4))? as usize;
        self.push(BLOCK_RUNTIME);
        for i in 0..3 {
            self.read_array(hdr.add(0x8d8 + i * 8), 4, sm_vis_cnt, 127)?;
        }
        for i in 0..3 {
            self.read_array(hdr.add(0x8f0 + i * 8), 4, surf_vis_cnt, 127)?;
        }
        for i in 0..3 {
            self.read_array(hdr.add(0x908 + i * 8), 4, sm_vis_cnt + 1, 127)?;
        }
        for i in 0..3 {
            self.read_array(hdr.add(0x920 + i * 8), 4, surf_vis_cnt, 127)?;
        }
        self.pop()?;
        self.read_array(hdr.add(0x938), 4, sm_cnt + 1, 3)?; // lodData (VIRTUAL!)
        self.push(BLOCK_RUNTIME);
        for i in 0..3 {
            self.read_array(hdr.add(0x940 + i * 8), 4, surf_vis_cnt, 127)?;
        }
        self.pop()?;
        self.read_array(hdr.add(0x958), 4, static_surf_cnt, 3)?; // sortedSurfIndex
        self.read_array(hdr.add(0x960), 36, sm_cnt, 3)?; // smodelInsts
        if let Some(surfs) = self.read_array(hdr.add(0x968), 40, surf_cnt, 3)? {
            for i in 0..surf_cnt {
                self.read_asset_ptr(ASSET_MATERIAL, surfs.add(i * 40 + 0x18))?;
            }
        }
        self.read_array(hdr.add(0x970), 36, surf_cnt, 3)?; // surfacesBounds
        if let Some(sms) = self.read_array(hdr.add(0x978), 176, sm_cnt, 3)? {
            for i in 0..sm_cnt {
                let sm = sms.add(i * 176);
                self.read_asset_ptr(ASSET_XMODEL, sm.add(0x38))?;
                let nl = self.rd_u32(sm.add(0x84))? as usize;
                self.read_array(sm.add(0x50), 20, nl, 3)?;
            }
        }
        self.push(BLOCK_RUNTIME);
        self.read_array(hdr.add(0x980), 16, surf_cnt, 7)?;
        self.read_array(hdr.add(0x988), 4, surf_vis_cnt, 127)?;
        let sun_opt_cnt = self.rd_u32(hdr.add(0x990))? as usize;
        let sun_vis_cnt = self.rd_u32(hdr.add(0x994))? as usize;
        self.read_array(hdr.add(0x998), 4, sun_opt_cnt * sun_vis_cnt, 127)?;
        for off in [0x9a0usize, 0x9a8] {
            if let Some(arr) = self.read_array(hdr.add(off), 8, sm_cnt, 7)? {
                for i in 0..sm_cnt {
                    self.read_array(arr.add(i * 8), 1, 1, 0)?;
                }
            }
        }
        self.pop()?;

        // GfxWorldDpvsDynamic at +0x9b8 (all RUNTIME)
        self.push(BLOCK_RUNTIME);
        for t in 0..2usize {
            let wc = self.rd_u32(hdr.add(0x9b8 + t * 4))? as usize;
            self.read_array(hdr.add(0x9c8 + t * 8), 4, wc * cell_cnt, 3)?;
        }
        for t in 0..2usize {
            let wc = self.rd_u32(hdr.add(0x9b8 + t * 4))? as usize;
            for i in 0..3 {
                self.read_array(hdr.add(0x9d8 + (t * 3 + i) * 8), 1, wc << 5, 15)?;
            }
        }
        self.pop()?;

        let hero_cnt = self.rd_u32(hdr.add(0xa0c))? as usize;
        self.read_array(hdr.add(0xa10), 68, hero_cnt, 3)?;
        let umbra_sz = self.rd_u32(hdr.add(0xa1c))? as usize;
        self.read_array(hdr.add(0xa20), 1, umbra_sz, 15)?;
        self.pop()?;
        Ok(())
    }
}

fn asset_header_size(ty: u32) -> Option<usize> {
    Some(match ty {
        ASSET_PHYSPRESET => 0x58,
        ASSET_PHYSCOLLMAP => 0x58,
        ASSET_XANIMPARTS => 0x88,
        ASSET_XMODELSURFS => 0x38,
        ASSET_XMODEL => 0x258,
        ASSET_MATERIAL => 0x3a8,
        ASSET_COMPUTESHADER => 0x20,
        ASSET_VERTEXSHADER => 0x28,
        ASSET_HULLSHADER => 0x20,
        ASSET_DOMAINSHADER => 0x20,
        ASSET_PIXELSHADER => 0x28,
        ASSET_VERTEXDECL => 0x838,
        ASSET_TECHNIQUE_SET => 0xcf0,
        ASSET_IMAGE => 0x68,
        ASSET_SOUND => 0x18,
        ASSET_SOUND_CURVE | ASSET_LPF_CURVE | ASSET_REVERB_CURVE => 0x98,
        ASSET_LOADED_SOUND => 0x38,
        ASSET_CLIPMAP => 0x280,
        ASSET_COMWORLD => 0x28,
        ASSET_GLASSWORLD => 0x10,
        ASSET_PATHDATA => 0x88,
        ASSET_VEHICLE_TRACK => 0x18,
        ASSET_MAP_ENTS => 0x100,
        ASSET_FXWORLD => 0xb0,
        ASSET_GFXWORLD => 0xa30,
        ASSET_LIGHT_DEF => 0x30,
        ASSET_FONT => 0x28,
        ASSET_MENULIST => 0x18,
        ASSET_MENU => 0xc8,
        ASSET_ANIMCLASS => 0x58,
        ASSET_LOCALIZE_ENTRY => 0x10,
        ASSET_ATTACHMENT => 0x118,
        ASSET_WEAPON => 0x128,
        ASSET_SNDDRIVER_GLOBALS => 0x18,
        ASSET_FX => 0x40,
        ASSET_IMPACT_FX => 0x10,
        ASSET_SURFACE_FX => 0x10,
        ASSET_RAWFILE => 0x18,
        ASSET_SCRIPTFILE => 0x28,
        ASSET_STRINGTABLE => 0x18,
        ASSET_LEADERBOARD => 0x28,
        ASSET_STRUCTURED_DATA_DEF => 0x18,
        ASSET_TRACER => 0x78,
        ASSET_VEHICLE => 0x610,
        ASSET_ADDON_MAP_ENTS => 0x68,
        ASSET_NET_CONST_STRINGS => 0x20,
        ASSET_REVERB_PRESET => 0x48,
        ASSET_LUA_FILE => 0x18,
        ASSET_SCRIPTABLE => 0x40,
        ASSET_COLORIZATION => 0x30,
        ASSET_COLORIZATIONSET => 0x68,
        ASSET_TONEMAPPING => 0x70,
        ASSET_EQUIPMENT_SND_TABLE => 0x58,
        ASSET_VECTORFIELD => 0x50,
        ASSET_DOPPLER_PRESET => 0x20,
        ASSET_PARTICLE_SIM_ANIMATION => 0x60,
        _ => return None,
    })
}

fn asset_name_offset(ty: u32) -> usize {
    match ty {
        ASSET_IMAGE => 0x60,
        ASSET_LOCALIZE_ENTRY | ASSET_SOUND_CURVE | ASSET_LPF_CURVE | ASSET_REVERB_CURVE | ASSET_MENU => 0x08,
        ASSET_COLORIZATION => 0x28,
        ASSET_TONEMAPPING => 0x68,
        _ => 0x00,
    }
}

/// Walks an opened IW6 Ghosts zone, invoking `hook` for every loaded asset (including nested dependencies).
pub fn walk_with<'a>(zone: &'a Zone, hook: Option<AssetHook<'a>>) -> WalkReport {
    if zone.image.len() < 0x70 {
        return WalkReport {
            assets_total: zone.asset_count,
            assets_walked: 0,
            consumed: 0,
            image_len: zone.image.len(),
            exact: false,
            failure: Some(WalkFailure {
                asset_index: 0,
                ty: 0,
                offset: 0,
                reason: "zone image shorter than XAssetList header".to_string(),
            }),
            assets: Vec::new(),
        };
    }

    let mut w = Walker::new(zone, 0x48, hook);

    // Load XAssetList (+0x48..+0x70) and its BLOCK_VIRTUAL allocations (script strings, XGlobals,
    // and XAsset[assetCount]) so BLOCK_VIRTUAL offsets match the engine byte-for-byte.
    let init_res: Result<(usize, Option<Addr>)> = (|| {
        w.push(BLOCK_TEMP);
        let list = w.read_bytes(0x28)?;
        w.push(BLOCK_VIRTUAL);
        let str_cnt = w.rd_u32(list)? as usize;
        if let Some(strs) = w.read_array(list.add(0x08), 8, str_cnt, 7)? {
            for i in 0..str_cnt {
                w.read_string(strs.add(i * 8))?;
            }
        }
        if let Some(xg) = w.read_array(list.add(0x20), 8, 1, 7)? {
            if let Some(gfx) = w.read_array(xg, 0x68, 1, 7)? {
                let ds_cnt = w.rd_u32(gfx)? as usize;
                let bs_cnt = w.rd_u32(gfx.add(0x04))? as usize;
                w.read_array(gfx.add(0x08), 8, ds_cnt, 7)?;
                w.read_array(gfx.add(0x10), 4, bs_cnt, 3)?;
                let pp_cnt = w.rd_u32(gfx.add(0x28))? as usize;
                let po_cnt = w.rd_u32(gfx.add(0x2c))? as usize;
                let st_cnt = w.rd_u32(gfx.add(0x30))? as usize;
                w.read_array(gfx.add(0x38), 4, pp_cnt, 3)?;
                w.read_array(gfx.add(0x40), 4, po_cnt, 3)?;
                w.read_array(gfx.add(0x48), 4, st_cnt, 3)?;
            }
        }
        let asset_cnt = w.rd_u32(list.add(0x10))? as usize;
        let assets_addr = w.read_array(list.add(0x18), 16, asset_cnt, 7)?;
        Ok((asset_cnt, assets_addr))
    })();

    let (asset_cnt, assets_addr) = match init_res {
        Ok(v) => v,
        Err(e) => {
            return WalkReport {
                assets_total: zone.asset_count,
                assets_walked: 0,
                consumed: w.pos,
                image_len: zone.image.len(),
                exact: false,
                failure: Some(WalkFailure {
                    asset_index: 0,
                    ty: 0,
                    offset: w.pos,
                    reason: format!("XAssetList init failed: {e:#}"),
                }),
                assets: Vec::new(),
            };
        }
    };

    let mut assets = Vec::with_capacity(asset_cnt);
    let mut failure = None;

    if let Some(arr) = assets_addr {
        for index in 0..asset_cnt {
            let start = w.pos;
            let entry = arr.add(index * 16);
            let kind = w.rd_u32(entry).unwrap_or(0);
            let slot = entry.add(8);
            let raw_ptr = w.rd_u64(slot).unwrap_or(0);

            match w.read_asset_ptr(kind, slot) {
                Ok(aid) => {
                    let hdr = w.rd_u64(slot).ok().map(Addr).unwrap_or(Addr::NULL);
                    let name = if !hdr.is_null() {
                        let noff = asset_name_offset(kind);
                        w.rd_u64(hdr.add(noff)).ok().map(Addr).and_then(|p| w.rd_cstr(p)).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    assets.push(WalkedAsset {
                        id: aid.unwrap_or(0),
                        index,
                        ty: kind,
                        name,
                        reference: !Walker::is_inline(raw_ptr),
                        start,
                        end: w.pos,
                    });
                }
                Err(e) => {
                    failure = Some(WalkFailure {
                        asset_index: index,
                        ty: kind,
                        offset: w.pos,
                        reason: format!("{e:#}"),
                    });
                    break;
                }
            }
        }
    }
    let _ = w.pop();
    let _ = w.pop();

    let exact = failure.is_none() && w.pos == zone.image.len();
    WalkReport {
        assets_total: asset_cnt,
        assets_walked: assets.len(),
        consumed: w.pos,
        image_len: zone.image.len(),
        exact,
        failure,
        assets,
    }
}

pub fn walk(zone: &Zone) -> WalkReport {
    walk_with(zone, None)
}

/// CLI handler for `atlas --zonewalk iw6 FILE|FOLDER [-v]`.
pub fn command(args: &[String]) -> Result<()> {
    let verbose = args.iter().any(|a| a == "-v" || a == "--verbose");
    let target = args.iter().find(|a| !a.starts_with('-')).ok_or_else(|| anyhow::anyhow!("usage: atlas --zonewalk iw6 FILE|FOLDER [-v]"))?;
    let path = std::path::Path::new(target);
    let mut files = Vec::new();
    if path.is_file() {
        files.push(path.to_path_buf());
    } else if path.is_dir() {
        fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect(&p, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                    out.push(p);
                }
            }
        }
        collect(path, &mut files);
        files.sort();
    } else {
        bail!("not found: {}", path.display());
    }
    let (mut ok, mut fail) = (0usize, 0usize);
    for p in &files {
        match super::iw6::open(p) {
            Ok(z) => {
                let rep = walk(&z);
                let tag = if rep.exact {
                    ok += 1;
                    "OK"
                } else {
                    fail += 1;
                    "FAIL"
                };
                if verbose || !rep.exact || files.len() == 1 {
                    println!(
                        "[{tag}] {}: {}/{} assets, {}/{} bytes{}",
                        p.display(),
                        rep.assets_walked,
                        rep.assets_total,
                        rep.consumed,
                        rep.image_len,
                        rep.failure.as_ref().map(|f| format!(" ({}#{}: {})", asset_type_name(f.ty), f.asset_index, f.reason)).unwrap_or_default()
                    );
                }
            }
            Err(e) => {
                fail += 1;
                println!("[ERR] {}: {e:#}", p.display());
            }
        }
    }
    println!("IW6 walk summary: {ok}/{} exact ({fail} failed)", files.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn walks_real_iw6_batch1_zones_exactly() {
        for rel in [
            r"d:\Games\ghosts_game_files\zone\ui_install.ff",
            r"d:\Games\ghosts_game_files\zone\english\eng_patch_flood.ff",
            r"d:\Games\ghosts_game_files\zone\code_nvidia.ff",
            r"d:\Games\ghosts_game_files\zone\code_nvidia_mp.ff",
            r"d:\Games\ghosts_game_files\zone\code_post_gfx_mp.ff",
            r"d:\Games\ghosts_game_files\zone\english\eng_common_mp.ff",
            r"d:\Games\ghosts_game_files\zone\common_mp.ff",
            r"d:\Games\ghosts_game_files\zone\common_core_mp.ff",
            r"d:\Games\ghosts_game_files\zone\mp_prisonbreak.ff",
        ] {
            let p = Path::new(rel);
            if !p.is_file() {
                continue;
            }
            let z = super::super::iw6::open(p).expect(rel);
            let mut images_seen = 0usize;
            let mut streamed_images = 0usize;
            let mut hook = |_v: &View<'_>, ty: u32, _hdr: Addr, id: u32| {
                if ty == ASSET_IMAGE {
                    images_seen += 1;
                    if _v.image_streams(id).is_some() {
                        streamed_images += 1;
                    }
                }
            };
            let rep = walk_with(&z, Some(&mut hook));
            assert!(
                rep.failure.is_none(),
                "{rel}: failed at {:?} (walked {}/{}, pos {:#x}/{:#x})",
                rep.failure,
                rep.assets_walked,
                rep.assets_total,
                rep.consumed,
                rep.image_len
            );
            assert_eq!(rep.consumed, rep.image_len, "{rel}: consumed {:#x} != image_len {:#x}", rep.consumed, rep.image_len);
            assert!(rep.exact, "{rel}: not exact");
            eprintln!(
                "IW6 exact walk OK: {rel} ({} assets, {} bytes, {} images / {} streamed)",
                rep.assets_walked, rep.consumed, images_seen, streamed_images
            );
        }
    }

    #[test]
    fn walks_all_real_iw6_zones() {
        if std::env::var("ATLAS_TEST_ALL_IW6_WALK").is_err() {
            return;
        }
        let root = Path::new(r"d:\Games\ghosts_game_files");
        if !root.is_dir() {
            return;
        }
        let mut files = Vec::new();
        fn collect(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    collect(&p, out);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                    out.push(p);
                }
            }
        }
        collect(root, &mut files);
        files.sort();
        let mut ok = 0usize;
        let mut failed = Vec::new();
        for p in &files {
            match super::super::iw6::open(p) {
                Ok(z) => {
                    let rep = walk(&z);
                    if rep.exact {
                        ok += 1;
                    } else {
                        failed.push((
                            p.strip_prefix(root).unwrap_or(p).display().to_string(),
                            format!(
                                "walked {}/{} pos {:#x}/{:#x} fail={:?}",
                                rep.assets_walked, rep.assets_total, rep.consumed, rep.image_len, rep.failure
                            ),
                        ));
                    }
                }
                Err(e) => {
                    failed.push((
                        p.strip_prefix(root).unwrap_or(p).display().to_string(),
                        format!("open err: {e:#}"),
                    ));
                }
            }
        }
        eprintln!("IW6 sweep: {ok}/{} exact, {} failed", files.len(), failed.len());
        for (path, err) in failed.iter().take(40) {
            eprintln!("  FAIL {path}: {err}");
        }
        assert!(failed.is_empty(), "{} IW6 zones failed to walk exactly", failed.len());
    }
}
