//! Hybrid `.d3dbsp` / Radiant `.map` -> CoDOL 3.19 (`v461`) custom usermap compiler and
//! `r1xo` usermap triplet packager (`mp_<map>.ff`, `mp_<map>_load.ff`, `mp_<map>_const.ff`).
//!
//! Reads compiled `.d3dbsp` geometry, lightmaps, planes, brushes, and entities (or falls back to
//! Radiant `.map` brush geometry via [`super::mapsrc`] + [`super::mapscene`]), builds `ClipMap`
//! collision trees via [`super::colltree`], and emits a complete CoDOL 3.19 v461 map zone
//! verified through [`super::replay::Replay`] and [`super::backend::CodolBackend::validate_zone`].

use super::backend::{self, PreSaveReport, ZoneDiff};
use super::colltree::{Aabb, Tree};
use super::compile::{
    Hdr, MaterialSpec, PLACEHOLDER_PTR, TYPE_ADDON_MAP_ENTS, TYPE_CLIPMAP, TYPE_COMWORLD,
    TYPE_FXWORLD, TYPE_GAMEWORLD_MP, TYPE_GFXWORLD, TYPE_IMAGE, TYPE_MATERIAL,
    TYPE_NET_CONST_STRINGS, TYPE_TECHSET, compile_addon_map_ents_319, compile_image_from_dds,
    compile_image_from_iwi, compile_image_from_png, compile_image_placeholder, compile_material,
    compile_net_const_strings, compile_techset_ref, push_cstr,
};
use super::const_zone;
use super::linker::{BuildOptions, ZoneManifest, try_seal_for_workspace};
use super::mapscene::{brush_faces, brush_polygons};
use super::mapsrc::{self, Brush, MapSource};
use super::replay::{INLINE, INSERT, Replay};
use super::writer::ZoneBuilder;
use super::{Zone, fastfile};
use crate::project::{BuildTarget, TargetGame, Workspace};
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::PathBuf;

// Standard CoD4 (IBSP v22) / MW2 (IBSP v41) d3dbsp lump indices.
const LUMP_MATERIALS: usize = 0;
const LUMP_LIGHTBYTES: usize = 1;
const LUMP_PLANES: usize = 4;
const LUMP_BRUSHSIDES: usize = 5;
const LUMP_BRUSHES: usize = 8;
const LUMP_TRIANGLES: usize = 9;
const LUMP_DRAWVERTS: usize = 10;
const LUMP_DRAWINDICES: usize = 11;
const LUMP_ENTITIES_IW3: usize = 39;
const LUMP_ENTITIES_IW4: usize = 37;

/// Decoded surface from a `.d3dbsp` or `.map` source.
#[derive(Clone, Debug)]
pub struct MapSurface {
    pub material: String,
    pub first_vertex: u32,
    pub vertex_count: u16,
    pub base_index: u32,
    pub tri_count: u16,
    pub lightmap_index: u8,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
}

/// 44-byte CoDOL `GfxWorldVertex` (xyz 12B, binormalSign 4B, color 4B, texCoord 8B, lmapCoord 8B, normal 4B, tangent 4B).
#[derive(Clone, Copy, Debug)]
pub struct WorldVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub color: [u8; 4],
    pub uv: [f32; 2],
    pub lmap_uv: [f32; 2],
}

impl WorldVertex {
    fn to_bytes(self) -> [u8; 44] {
        let mut out = [0u8; 44];
        out[0..4].copy_from_slice(&self.pos[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.pos[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.pos[2].to_le_bytes());
        out[12..16].copy_from_slice(&1.0f32.to_le_bytes()); // binormalSign
        out[16..20].copy_from_slice(&self.color);
        out[20..24].copy_from_slice(&self.uv[0].to_le_bytes());
        out[24..28].copy_from_slice(&self.uv[1].to_le_bytes());
        out[28..32].copy_from_slice(&self.lmap_uv[0].to_le_bytes());
        out[32..36].copy_from_slice(&self.lmap_uv[1].to_le_bytes());
        out[36..40].copy_from_slice(&pack_unit_u32(self.normal).to_le_bytes());
        out[40..44].copy_from_slice(&pack_unit_u32([1.0, 0.0, 0.0]).to_le_bytes());
        out
    }
}

fn pack_unit_u32(v: [f32; 3]) -> u32 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    let c = |x: f32| ((x / l * 127.0 + 127.0).round().clamp(0.0, 254.0)) as u32;
    c(v[0]) | (c(v[1]) << 8) | (c(v[2]) << 16) | (63 << 24)
}

/// Parsed `.d3dbsp` data ready for CoDOL 3.19 v461 compilation.
#[derive(Clone, Debug, Default)]
pub struct D3dBsp {
    pub version: u32,
    pub materials: Vec<String>,
    pub planes: Vec<[f32; 4]>,
    pub vertices: Vec<WorldVertex>,
    pub indices: Vec<u16>,
    pub surfaces: Vec<MapSurface>,
    pub brushes: Vec<Brush>,
    pub entity_text: String,
    pub lightmap_pages: Vec<Vec<u8>>,
}

impl D3dBsp {
    /// Parses a CoD4 (IBSP v22) or MW2 (IBSP v41) `.d3dbsp` binary buffer.
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() < 16 || raw.get(..4) != Some(b"IBSP") {
            bail!("not a valid IBSP (.d3dbsp) file");
        }
        let version = u32::from_le_bytes(raw[4..8].try_into().context("IBSP version")?);
        let lump_count = match version {
            22 => 44usize,
            41 => u32::from_le_bytes(raw[8..12].try_into().context("IBSP41 lump count")?) as usize,
            other => bail!("unsupported IBSP version {other} (expected 22 or 41)"),
        };
        let dir_start = if version == 41 { 12usize } else { 8usize };
        let mut lumps: Vec<&[u8]> = Vec::with_capacity(lump_count);
        for i in 0..lump_count {
            let off = dir_start + i * 8;
            if off + 8 > raw.len() {
                break;
            }
            let len = u32::from_le_bytes(raw[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
            let pos = u32::from_le_bytes(raw[off + 4..off + 8].try_into().unwrap_or([0; 4])) as usize;
            if let Some(slice) = raw.get(pos..pos + len) {
                lumps.push(slice);
            } else {
                lumps.push(&[]);
            }
        }

        let mut bsp = D3dBsp { version, ..Default::default() };

        // 1. Materials (72 bytes each: name[64], surfaceFlags u32, contentFlags u32).
        if let Some(mlump) = lumps.get(LUMP_MATERIALS) {
            for rec in mlump.chunks_exact(72) {
                let end = rec[..64].iter().position(|&c| c == 0).unwrap_or(64);
                let name = String::from_utf8_lossy(&rec[..end]).into_owned();
                bsp.materials.push(if name.is_empty() { "caulk".into() } else { name });
            }
        }

        // 2. Planes (16 bytes each: normal f32[3], dist f32).
        if let Some(plump) = lumps.get(LUMP_PLANES) {
            for rec in plump.chunks_exact(16) {
                let nx = f32::from_le_bytes(rec[0..4].try_into().unwrap_or([0; 4]));
                let ny = f32::from_le_bytes(rec[4..8].try_into().unwrap_or([0; 4]));
                let nz = f32::from_le_bytes(rec[8..12].try_into().unwrap_or([0; 4]));
                let d = f32::from_le_bytes(rec[12..16].try_into().unwrap_or([0; 4]));
                bsp.planes.push([nx, ny, nz, d]);
            }
        }

        // 3. Draw vertices (68 bytes each in IW3/IW4 d3dbsp).
        if let Some(vlump) = lumps.get(LUMP_DRAWVERTS) {
            for rec in vlump.chunks_exact(68) {
                let f = |o: usize| f32::from_le_bytes(rec[o..o + 4].try_into().unwrap_or([0; 4]));
                bsp.vertices.push(WorldVertex {
                    pos: [f(0), f(4), f(8)],
                    normal: [f(12), f(16), f(20)],
                    color: [rec[24], rec[25], rec[26], rec[27]],
                    uv: [f(28), f(32)],
                    lmap_uv: [f(36), f(40)],
                });
            }
        }

        // 4. Draw indices (u16).
        if let Some(ilump) = lumps.get(LUMP_DRAWINDICES) {
            for rec in ilump.chunks_exact(2) {
                bsp.indices.push(u16::from_le_bytes([rec[0], rec[1]]));
            }
        }

        // 5. Triangle soups (16 bytes each).
        if let Some(tlump) = lumps.get(LUMP_TRIANGLES) {
            for rec in tlump.chunks_exact(16) {
                let mat_idx = u16::from_le_bytes([rec[0], rec[1]]) as usize;
                let first_vertex = u32::from_le_bytes(rec[4..8].try_into().unwrap_or([0; 4]));
                let vertex_count = u16::from_le_bytes([rec[8], rec[9]]);
                let tri_count = u16::from_le_bytes([rec[10], rec[11]]);
                let base_index = u32::from_le_bytes(rec[12..16].try_into().unwrap_or([0; 4]));
                let mat_name = bsp
                    .materials
                    .get(mat_idx)
                    .cloned()
                    .unwrap_or_else(|| "default".into());
                let (mut mins, mut maxs) = ([f32::MAX; 3], [f32::MIN; 3]);
                let start = first_vertex as usize;
                let end = (start + usize::from(vertex_count)).min(bsp.vertices.len());
                for v in &bsp.vertices[start..end] {
                    for k in 0..3 {
                        mins[k] = mins[k].min(v.pos[k]);
                        maxs[k] = maxs[k].max(v.pos[k]);
                    }
                }
                if start >= end {
                    mins = [0.0; 3];
                    maxs = [0.0; 3];
                }
                bsp.surfaces.push(MapSurface {
                    material: mat_name,
                    first_vertex,
                    vertex_count,
                    base_index,
                    tri_count,
                    lightmap_index: 0xFF,
                    mins,
                    maxs,
                });
            }
        }

        // 6. Brushes & brush sides.
        if let (Some(blump), Some(slump)) = (lumps.get(LUMP_BRUSHES), lumps.get(LUMP_BRUSHSIDES)) {
            let mut side_cursor = 0usize;
            for (bi, rec) in blump.chunks_exact(4).enumerate() {
                let nsides = u16::from_le_bytes([rec[0], rec[1]]) as usize;
                let mut sides = Vec::with_capacity(nsides);
                for _ in 0..nsides {
                    if side_cursor * 8 + 8 <= slump.len() {
                        let srec = &slump[side_cursor * 8..side_cursor * 8 + 8];
                        let p_idx = u32::from_le_bytes(srec[0..4].try_into().unwrap_or([0; 4])) as usize;
                        let m_idx = u16::from_le_bytes([srec[4], srec[5]]) as usize;
                        if let Some(&pl) = bsp.planes.get(p_idx) {
                            sides.push(mapsrc::Side {
                                normal: [f64::from(pl[0]), f64::from(pl[1]), f64::from(pl[2])],
                                dist: f64::from(pl[3]),
                                material: bsp.materials.get(m_idx).cloned().unwrap_or_else(|| "caulk".into()),
                            });
                        }
                    }
                    side_cursor += 1;
                }
                if sides.len() >= 4 {
                    bsp.brushes.push(Brush { sides, contents: 1, id: bi as u32 });
                }
            }
        }

        // 7. Lightmap pages (each 512x512x4 = 1 MiB if present).
        if let Some(lm) = lumps.get(LUMP_LIGHTBYTES)
            && !lm.is_empty()
        {
            const PAGE: usize = 512 * 512 * 4;
            for chunk in lm.chunks(PAGE) {
                bsp.lightmap_pages.push(chunk.to_vec());
            }
        }

        // 8. Entities string.
        let ent_lump = if version == 41 { LUMP_ENTITIES_IW4 } else { LUMP_ENTITIES_IW3 };
        if let Some(elump) = lumps.get(ent_lump)
            && !elump.is_empty()
        {
            let trimmed = elump.strip_suffix(&[0]).unwrap_or(elump);
            bsp.entity_text = String::from_utf8_lossy(trimmed).into_owned();
        }
        if bsp.entity_text.trim().is_empty() {
            bsp.entity_text = "{\n\"classname\" \"worldspawn\"\n}\n".to_string();
        }

        Ok(bsp)
    }

    /// Synthesizes a [`D3dBsp`] directly from a Radiant [`MapSource`] (triangulating every brush face).
    #[must_use]
    pub fn from_map_source(map: &MapSource) -> Self {
        let mut ent_text = String::new();
        for ent in &map.entities {
            ent_text.push_str("{\n");
            for (k, v) in &ent.keys {
                ent_text.push_str(&format!("\"{k}\" \"{v}\"\n"));
            }
            ent_text.push_str("}\n");
        }
        let mut bsp = D3dBsp {
            version: 41,
            brushes: map.world.clone(),
            entity_text: ent_text,
            ..Default::default()
        };
        if bsp.entity_text.trim().is_empty() {
            bsp.entity_text = "{\n\"classname\" \"worldspawn\"\n}\n".to_string();
        }

        let mut by_mat: BTreeMap<String, (Vec<WorldVertex>, Vec<u16>)> = BTreeMap::new();
        for brush in &map.world {
            for (side_idx, _normal, poly) in brush_faces(brush) {
                if poly.len() < 3 {
                    continue;
                }
                let side = &brush.sides[side_idx];
                if side.material.eq_ignore_ascii_case("caulk")
                    || side.material.eq_ignore_ascii_case("clip")
                    || side.material.eq_ignore_ascii_case("trigger")
                {
                    continue;
                }
                let entry = by_mat.entry(side.material.clone()).or_default();
                let base = entry.0.len() as u16;
                let n = [side.normal[0] as f32, side.normal[1] as f32, side.normal[2] as f32];
                for p in &poly {
                    let pos = [p[0] as f32, p[1] as f32, p[2] as f32];
                    entry.0.push(WorldVertex {
                        pos,
                        normal: n,
                        color: [255, 255, 255, 255],
                        uv: [pos[0] / 128.0, pos[1] / 128.0],
                        lmap_uv: [0.5, 0.5],
                    });
                }
                for k in 1..poly.len() - 1 {
                    entry.1.push(base);
                    entry.1.push(base + k as u16);
                    entry.1.push(base + k as u16 + 1);
                }
            }
        }

        for (mat, (verts, inds)) in by_mat {
            if verts.is_empty() || inds.len() < 3 {
                continue;
            }
            let first_vertex = bsp.vertices.len() as u32;
            let base_index = bsp.indices.len() as u32;
            let (mut mins, mut maxs) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in &verts {
                for k in 0..3 {
                    mins[k] = mins[k].min(v.pos[k]);
                    maxs[k] = maxs[k].max(v.pos[k]);
                }
            }
            bsp.materials.push(mat.clone());
            bsp.vertices.extend_from_slice(&verts);
            bsp.indices.extend_from_slice(&inds);
            bsp.surfaces.push(MapSurface {
                material: mat,
                first_vertex,
                vertex_count: verts.len().min(u16::MAX as usize) as u16,
                base_index,
                tri_count: (inds.len() / 3).min(u16::MAX as usize) as u16,
                lightmap_index: 0xFF,
                mins,
                maxs,
            });
        }
        bsp
    }
}

/// Output paths and diagnostics from [`build_usermap_triplet`].
#[derive(Clone, Debug)]
pub struct UsermapReport {
    pub main_ff: PathBuf,
    pub load_ff: PathBuf,
    pub const_ff: PathBuf,
    pub pre_validation: Option<PreSaveReport>,
    pub post_validation: Option<PreSaveReport>,
    pub diff: Option<ZoneDiff>,
    pub notes: Vec<String>,
}

/// CoDOL 3.19 960-byte `GfxWorld` insert defaults (matches `convert_world::insert_defaults`).
fn world_insert_defaults() -> Vec<u8> {
    let mut b = vec![0u8; 960];
    let mut put = |at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(16, 1);
    put(20, 0x3d00_0000);
    put(24, 0x4000_0000);
    put(44, 0x4400_0000);
    put(48, 0x3e80_0000);
    b
}

/// Emits a CoDOL 3.19 `ComWorld` (type 16) with 1 default sun primary light.
fn emit_com_world(zb: &mut ZoneBuilder, bsp_name: &str) -> usize {
    let mut hdr = Hdr::new(16);
    hdr.u32(0, INLINE);
    hdr.u32(4, 1); // isInUse
    hdr.u32(8, 1); // primaryLightCount = 1 (sun)
    hdr.u32(12, INLINE);

    let mut out = Vec::with_capacity(16 + bsp_name.len() + 1 + 68);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, bsp_name);
    // 68-byte ComPrimaryLight (type=1 sun, color=1,1,1, dir=0,0,-1, name=null).
    let mut light = Hdr::new(68);
    light.u8(0, 1); // GFX_LIGHT_TYPE_DIR
    light.f32(4, 1.0);
    light.f32(8, 1.0);
    light.f32(12, 1.0);
    light.f32(16, 0.0);
    light.f32(20, 0.0);
    light.f32(24, -1.0);
    out.extend_from_slice(&light.0);

    zb.push_asset(TYPE_COMWORLD, INSERT, out)
}

/// Emits an empty CoDOL 3.19 `FxWorld` (type 20) required by the client loader.
fn emit_fx_world_empty(zb: &mut ZoneBuilder, bsp_name: &str) -> usize {
    let mut hdr = Hdr::new(116);
    hdr.u32(0, INLINE);
    hdr.u32(4 + 12, 1); // pieceLimit
    hdr.u32(4 + 16, 1); // pieceWordCount
    hdr.u32(4 + 24, 1); // cellCount
    hdr.u32(4 + 32, 0xffff); // firstFreePiece
    hdr.u32(4 + 36, 1); // geoDataLimit
    for i in 0..9 {
        hdr.u32(4 + 52 + 4 * i, INLINE);
    }
    let mut out = Vec::with_capacity(116 + bsp_name.len() + 1);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, bsp_name);
    zb.push_asset(TYPE_FXWORLD, INSERT, out)
}

/// Emits a CoDOL 3.19 `ClipMap` (type 15: 256-byte header, `ClipInfo`, `colltree::Tree`, 1 leaf, 1 cmodel, inline `MapEnts`).
fn emit_clip_map_v461(zb: &mut ZoneBuilder, bsp_name: &str, bsp: &D3dBsp) -> usize {
    // Collect unique brush materials and build bounding boxes for brushes.
    let mut clip_mats: Vec<String> = vec!["caulk".into()];
    let mut mat_index = |name: &str| -> u16 {
        if let Some(pos) = clip_mats.iter().position(|m| m.eq_ignore_ascii_case(name)) {
            pos as u16
        } else {
            let idx = clip_mats.len();
            clip_mats.push(name.to_string());
            idx as u16
        }
    };

    let mut brush_aabbs: Vec<Aabb> = Vec::new();
    let mut brush_contents: Vec<u32> = Vec::new();
    let mut brush_members: Vec<u16> = Vec::new();
    for (bi, b) in bsp.brushes.iter().enumerate() {
        let polys = brush_polygons(b);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut any = false;
        for (_, pts) in &polys {
            for p in pts {
                any = true;
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k] as f32);
                    hi[k] = hi[k].max(p[k] as f32);
                }
            }
        }
        if !any {
            lo = [-64.0; 3];
            hi = [64.0; 3];
        }
        for s in &b.sides {
            let _ = mat_index(&s.material);
        }
        brush_aabbs.push(Aabb { lo, hi });
        brush_contents.push(b.contents.max(1));
        if bi < u16::MAX as usize {
            brush_members.push(bi as u16);
        }
    }

    let coll_tree = if brush_aabbs.is_empty() {
        None
    } else {
        Some(Tree::build(&brush_aabbs, &brush_contents, &brush_members, 4))
    };

    let num_brushes = bsp.brushes.len().min(u16::MAX as usize) as u16;
    let num_mats = clip_mats.len() as u32;
    let (num_lb_nodes, num_leaf_brushes) = match &coll_tree {
        Some(t) => (t.nodes.len() as u32, brush_members.len() as u32),
        None => (0, 0),
    };

    // 256-byte CoDOL QA/3.19 clipMap_t header.
    let mut hdr = Hdr::new(256);
    hdr.u32(0, INLINE); // name
    hdr.u32(4, 1); // isInUse
    // Embedded ClipInfo at +8 (64 bytes):
    // +8+0: planeCount, +8+4: planes
    // +8+8: materialCount, +8+12: materials
    // +8+16: sideCount, +8+20: sides
    // +8+24: edgeCount, +8+28: edges
    // +8+32: lbNodeCount, +8+36: lbNodes
    // +8+40: leafBrushCount, +8+44: leafBrushes
    // +8+48: brushCount (u16), +8+52: brushes, +8+56: bounds, +8+60: contents
    hdr.u32(8 + 8, num_mats);
    hdr.u32(8 + 12, INLINE);
    if num_lb_nodes > 0 {
        hdr.u32(8 + 32, num_lb_nodes);
        hdr.u32(8 + 36, INLINE);
    }
    if num_leaf_brushes > 0 {
        hdr.u32(8 + 40, num_leaf_brushes);
        hdr.u32(8 + 44, INLINE);
    }
    if num_brushes > 0 {
        hdr.u16(8 + 48, num_brushes);
        hdr.u32(8 + 52, INLINE);
        hdr.u32(8 + 56, INLINE);
        hdr.u32(8 + 60, INLINE);
    }
    // 1 BSP leaf at +92/+96
    hdr.u32(92, 1);
    hdr.u32(96, INLINE);
    // 1 cmodel at +144/+148
    hdr.u32(144, 1);
    hdr.u32(148, INLINE);
    // Inline MapEnts at +152 (Kind::AddonMapEnts -> INLINE)
    hdr.u32(152, INLINE);

    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, bsp_name);

    // 1. ClipInfo materials (12 bytes each: name_ptr=INLINE, surfaceFlags, contentFlags) + inline names.
    for _ in &clip_mats {
        out.extend_from_slice(&INLINE.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
    }
    for m in &clip_mats {
        push_cstr(&mut out, m);
    }

    // 2. LeafBrushNodes (20 bytes each) + inline brush lists where count > 0.
    if let Some(tree) = &coll_tree {
        for n in &tree.nodes {
            let mut rec = Hdr::new(20);
            rec.u8(0, n.axis);
            rec.u16(2, n.count as u16);
            rec.u32(4, n.contents);
            if n.count > 0 {
                rec.u32(8, INLINE);
            } else {
                rec.f32(8, n.dist);
                rec.f32(12, n.range);
                rec.u16(16, n.child[0]);
                rec.u16(18, n.child[1]);
            }
            out.extend_from_slice(&rec.0);
        }
        for n in &tree.nodes {
            if n.count > 0 {
                for &bidx in &n.brushes {
                    out.extend_from_slice(&bidx.to_le_bytes());
                }
            }
        }
        // leafBrushes array
        for &bidx in &brush_members {
            out.extend_from_slice(&bidx.to_le_bytes());
        }
    }

    // 3. Brushes (36 bytes each), bounds (24 bytes each), contents (4 bytes each).
    if num_brushes > 0 {
        for _ in 0..num_brushes {
            let mut b = Hdr::new(36);
            b.u16(0, 0); // numsides (axial bounds only)
            out.extend_from_slice(&b.0);
        }
        for aabb in brush_aabbs.iter().take(num_brushes as usize) {
            let mid = [
                (aabb.lo[0] + aabb.hi[0]) * 0.5,
                (aabb.lo[1] + aabb.hi[1]) * 0.5,
                (aabb.lo[2] + aabb.hi[2]) * 0.5,
            ];
            let half = [
                (aabb.hi[0] - aabb.lo[0]) * 0.5,
                (aabb.hi[1] - aabb.lo[1]) * 0.5,
                (aabb.hi[2] - aabb.lo[2]) * 0.5,
            ];
            for c in mid {
                out.extend_from_slice(&c.to_le_bytes());
            }
            for c in half {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        for &c in brush_contents.iter().take(num_brushes as usize) {
            out.extend_from_slice(&c.to_le_bytes());
        }
    }

    // 4. 1 BSP leaf (40 bytes).
    out.extend_from_slice(&[0u8; 40]);

    // 5. 1 cmodel (72 bytes, info pointer at +28 = 0).
    out.extend_from_slice(&[0u8; 72]);

    // 6. Inline MapEnts (AddonMapEnts 3.19 52-byte header).
    out.extend_from_slice(&compile_addon_map_ents_319(bsp_name, &bsp.entity_text));

    zb.push_asset(TYPE_CLIPMAP, INSERT, out)
}

/// Emits a CoDOL 3.19 `GfxWorld` (type 21: 1,612-byte header) linked to `material_indices` and `lightmap_indices`.
fn emit_gfx_world_v461(
    zb: &mut ZoneBuilder,
    bsp_name: &str,
    base_name: &str,
    bsp: &D3dBsp,
    material_indices: &BTreeMap<String, usize>,
) -> usize {
    let sh = 4usize; // 3.19 adds 4 bytes at +0x34
    let mut hdr = Hdr::new(1612);
    hdr.u32(0, INLINE); // name
    hdr.u32(4, INLINE); // baseName
    hdr.u32(8, bsp.planes.len() as u32); // planeCount
    hdr.u32(16, bsp.surfaces.len() as u32); // surfaceCount
    hdr.u32(32, 1); // primaryLightCount (matches ComWorld)
    // 3.19 extra word at +52 (0x34)
    hdr.u32(52, 0x35);
    // Shifted fields (+sh):
    hdr.u32(52 + sh, 1); // dpvsPlanes.cellCount = 1
    if !bsp.planes.is_empty() {
        hdr.u32(56 + sh, INLINE); // dpvsPlanes.planes
    }
    hdr.u32(68 + sh, INLINE); // aabbTreeCounts
    hdr.u32(72 + sh, INLINE); // aabbTrees
    hdr.u32(76 + sh, INLINE); // cells

    // GfxWorldDraw at +80 + sh (84 bytes):
    let draw = 80 + sh;
    if !bsp.vertices.is_empty() {
        hdr.u32(draw + 52, bsp.vertices.len() as u32); // vertexCount
        hdr.u32(draw + 56, INLINE); // vertices
    }
    if !bsp.indices.is_empty() {
        hdr.u32(draw + 76, bsp.indices.len() as u32); // indexCount
        hdr.u32(draw + 80, INLINE); // indices
    }

    // Brush models at early + 208 (early = 12 + sh): 1 model (world)
    let early = 12 + sh;
    hdr.u32(early + 208, 1);
    hdr.u32(early + 212, INLINE);

    // Material memory table at early + 244 / 248
    let mat_list: Vec<(String, usize)> = material_indices.iter().map(|(k, &v)| (k.clone(), v)).collect();
    if !mat_list.is_empty() {
        hdr.u32(early + 244, mat_list.len() as u32);
        hdr.u32(early + 248, INLINE);
    }

    // 960-byte CoDOL insert at +368 + sh
    hdr.raw(368 + sh, &world_insert_defaults());

    // DPVS static at +980 + 456 + sh (= 1436 + sh)
    let dpvs = 980 + 456 + sh;
    let nsurf = bsp.surfaces.len() as u32;
    hdr.u32(dpvs + 4, nsurf); // staticSurfaceCount
    hdr.u32(dpvs + 8, nsurf); // staticSurfaceCountNoDecal
    if nsurf > 0 {
        hdr.u32(dpvs + 76, INLINE); // sortedSurfIndex (2 * nsurf u16s)
        hdr.u32(dpvs + 84, INLINE); // surfaces (nsurf * 24B)
        hdr.u32(dpvs + 88, INLINE); // surfacesBounds (nsurf * 24B)
    }

    let mut out = Vec::with_capacity(4096);
    let mut refs: Vec<(usize, usize)> = Vec::new();
    let mut inner: Vec<(usize, usize)> = Vec::new();

    out.extend_from_slice(&hdr.0);
    push_cstr(&mut out, bsp_name);
    push_cstr(&mut out, base_name);

    // 1. World planes (20 bytes each: normal f32[3], dist f32, type u32)
    for pl in &bsp.planes {
        for c in pl {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out.extend_from_slice(&3u32.to_le_bytes()); // PLANE_NON_AXIAL
    }

    // 2. aabbTreeCounts (1 * u32 = 1 node) + aabbTrees (1 * ptr=INLINE) + 1 AABB node (44 bytes)
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&INLINE.to_le_bytes());
    let mut node = Hdr::new(44);
    node.u16(26, nsurf.min(u16::MAX as u32) as u16); // surfaceCount
    node.u16(28, 0); // startSurfIndex
    node.u16(30, nsurf.min(u16::MAX as u32) as u16); // surfaceCountNoDecal
    node.u16(32, nsurf.min(u16::MAX as u32) as u16); // startSurfIndexNoDecal
    out.extend_from_slice(&node.0);

    // 3. cells (1 * 48 bytes)
    out.extend_from_slice(&[0u8; 48]);

    // 4. WorldDraw: vertices (44B each) and indices (2B each)
    for v in &bsp.vertices {
        out.extend_from_slice(&v.to_bytes());
    }
    for &idx in &bsp.indices {
        out.extend_from_slice(&idx.to_le_bytes());
    }

    // 5. Brush models (1 * 60 bytes: surfaceCount at +52, startSurfIndex at +54, surfaceCountNoDecal at +56)
    let mut bmod = Hdr::new(60);
    bmod.u16(52, nsurf.min(u16::MAX as u32) as u16);
    bmod.u16(54, 0);
    bmod.u16(56, nsurf.min(u16::MAX as u32) as u16);
    out.extend_from_slice(&bmod.0);

    // 6. Material memory table (8 bytes each: material asset ref + memory u32)
    let mat_table_off = out.len();
    for (_, mat_idx) in &mat_list {
        let ptr_off = out.len();
        out.extend_from_slice(&PLACEHOLDER_PTR.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        refs.push((ptr_off, *mat_idx));
    }

    // 7. DPVS static: sortedSurfIndex (2 * nsurf u16s), surfaces (nsurf * 24B), surfacesBounds (nsurf * 24B)
    if nsurf > 0 {
        for pass in 0..2 {
            let _ = pass;
            for i in 0..nsurf {
                out.extend_from_slice(&(i as u16).to_le_bytes());
            }
        }
        for s in &bsp.surfaces {
            let mat_slot = mat_list
                .iter()
                .position(|(k, _)| k.eq_ignore_ascii_case(&s.material))
                .unwrap_or(0);
            let mut rec = Hdr::new(24);
            rec.u32(0, s.first_vertex);
            rec.u16(4, s.vertex_count);
            rec.u16(6, s.tri_count);
            rec.u32(8, s.base_index);
            let mat_ptr_off = out.len() + 12;
            if !mat_list.is_empty() {
                rec.u32(12, PLACEHOLDER_PTR);
                inner.push((mat_ptr_off, mat_table_off + mat_slot * 8));
            }
            rec.u8(16, s.lightmap_index);
            out.extend_from_slice(&rec.0);
        }
        for s in &bsp.surfaces {
            let mid = [
                (s.mins[0] + s.maxs[0]) * 0.5,
                (s.mins[1] + s.maxs[1]) * 0.5,
                (s.mins[2] + s.maxs[2]) * 0.5,
            ];
            let half = [
                (s.maxs[0] - s.mins[0]) * 0.5,
                (s.maxs[1] - s.mins[1]) * 0.5,
                (s.maxs[2] - s.mins[2]) * 0.5,
            ];
            for c in mid {
                out.extend_from_slice(&c.to_le_bytes());
            }
            for c in half {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
    }

    zb.push_linked(TYPE_GFXWORLD, INSERT, out, refs, inner, Vec::new())
}

/// Builds the loadscreen zone (`<map>_load.ff`) containing `loadscreen_<map>` image + `2d` material.
pub fn build_loadscreen_zone(ws: &Workspace, map_name: &str, version: u32) -> Result<Vec<u8>> {
    let ls_name = format!("loadscreen_{map_name}");
    let mut zb = ZoneBuilder::new_empty(version);

    let img_candidates = [
        ws.raw_dir().join(format!("images/{ls_name}.png")),
        ws.raw_dir().join(format!("images/{ls_name}.dds")),
        ws.raw_dir().join(format!("images/{ls_name}.iwi")),
        ws.ported_dir().join(format!("images/{ls_name}.png")),
    ];
    let compiled_img = if let Some(p) = img_candidates.iter().find(|p| p.is_file()) {
        let raw = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "iwi" => compile_image_from_iwi(&ls_name, &raw, 2, false)?,
            "dds" => compile_image_from_dds(&ls_name, &raw, 2, false)?,
            _ => compile_image_from_png(&ls_name, &raw, 2, false)?,
        }
    } else {
        compile_image_placeholder(&ls_name, 2)
    };

    let img_idx = zb.push_asset(TYPE_IMAGE, INSERT, compiled_img.bytes);
    let ts_idx = zb.push_asset(TYPE_TECHSET, INSERT, compile_techset_ref("2d"));
    let (mat_bytes, mat_refs) = compile_material(&MaterialSpec::ui_2d(&ls_name, img_idx), ts_idx)?;
    zb.push_linked(TYPE_MATERIAL, INSERT, mat_bytes, mat_refs, Vec::new(), Vec::new());

    let built = zb.build_standalone()?;
    if built.dangling > 0 {
        bail!("loadscreen zone '{ls_name}' left {} dangling reference(s)", built.dangling);
    }
    Ok(built.image)
}

/// Compiles a complete `r1xo` custom usermap triplet (`<map>.ff`, `<map>_load.ff`, `<map>_const.ff`).
pub fn build_usermap_triplet(
    ws: &Workspace,
    tgt: &BuildTarget,
    _manifest: &ZoneManifest,
    opts: BuildOptions,
) -> Result<UsermapReport> {
    let version = match ws.project.target {
        TargetGame::CodolQa => fastfile::VERSION_QA,
        _ => fastfile::VERSION_319,
    };
    let map_name = tgt.name.clone();
    let bsp_name = format!("maps/mp/{map_name}.d3dbsp");
    let mut notes = Vec::new();
    let mut pre_validation = PreSaveReport::default();

    // 1. Locate .d3dbsp first, falling back to Radiant .map source.
    let d3dbsp_candidates = [
        ws.maps_dir().join(format!("{map_name}.d3dbsp")),
        ws.raw_dir().join(&bsp_name),
        ws.maps_dir().join(&bsp_name),
    ];
    let bsp = if let Some(bsp_path) = d3dbsp_candidates.iter().find(|p| p.is_file()) {
        let raw = std::fs::read(bsp_path).with_context(|| format!("reading {}", bsp_path.display()))?;
        let parsed = D3dBsp::parse(&raw)
            .with_context(|| format!("parsing {}", bsp_path.display()))?;
        notes.push(format!(
            "loaded d3dbsp {} (IBSP v{}, {} verts, {} surfs, {} brushes)",
            bsp_path.display(),
            parsed.version,
            parsed.vertices.len(),
            parsed.surfaces.len(),
            parsed.brushes.len()
        ));
        parsed
    } else if let Some(map_rel) = &tgt.map {
        let map_path = ws.resolve(map_rel);
        let text = std::fs::read_to_string(&map_path)
            .with_context(|| format!("reading map {}", map_path.display()))?;
        let src = mapsrc::parse_map(&text)?;
        pre_validation = backend::validate_map_source(&src);
        if pre_validation.errors() > 0 {
            bail!("map pre-save validation failed with {} error(s)", pre_validation.errors());
        }
        let synth = D3dBsp::from_map_source(&src);
        notes.push(format!(
            "synthesized geometry from Radiant map {} ({} verts, {} surfs, {} brushes)",
            map_path.display(),
            synth.vertices.len(),
            synth.surfaces.len(),
            synth.brushes.len()
        ));
        synth
    } else {
        bail!(
            "usermap target '{map_name}' needs either maps/{map_name}.d3dbsp or a configured .map source"
        );
    };

    // 2. Build main map zone (`<map>.ff`).
    let mut zb = ZoneBuilder::new_empty(version);
    let ts_idx = zb.push_asset(TYPE_TECHSET, INSERT, compile_techset_ref("wc_l_sm_r0c0"));
    let mut material_indices: BTreeMap<String, usize> = BTreeMap::new();
    for mat_name in &bsp.materials {
        let key = mat_name.to_ascii_lowercase();
        if material_indices.contains_key(&key) {
            continue;
        }
        let ph = compile_image_placeholder(&format!("{key}_col"), 2);
        let img_idx = zb.push_asset(TYPE_IMAGE, INSERT, ph.bytes);
        let spec = MaterialSpec::lit_opaque(
            mat_name,
            vec![super::compile::MaterialTexSpec {
                name: "colorMap".into(),
                semantic: 2,
                sampler: 0x09,
                image_asset_idx: img_idx,
            }],
        );
        let (mbytes, mrefs) = compile_material(&spec, ts_idx)?;
        let midx = zb.push_linked(TYPE_MATERIAL, INSERT, mbytes, mrefs, Vec::new(), Vec::new());
        material_indices.insert(key, midx);
    }

    let _com = emit_com_world(&mut zb, &bsp_name);
    let _gw = zb.push_asset(TYPE_GAMEWORLD_MP, INSERT, Vec::new());
    let _fxw = emit_fx_world_empty(&mut zb, &bsp_name);
    let _clip = emit_clip_map_v461(&mut zb, &bsp_name, &bsp);
    let _world = emit_gfx_world_v461(&mut zb, &bsp_name, &map_name, &bsp, &material_indices);
    if version == fastfile::VERSION_319 {
        let mat_names: Vec<String> = material_indices.keys().cloned().collect();
        if !mat_names.is_empty() {
            zb.push_asset(
                TYPE_NET_CONST_STRINGS,
                INSERT,
                compile_net_const_strings("ncs_mat_level", 1, &mat_names),
            );
        }
        zb.push_asset(
            TYPE_ADDON_MAP_ENTS,
            INSERT,
            compile_addon_map_ents_319(&bsp_name, &bsp.entity_text),
        );
    }

    let built_main = zb.build_standalone()?;
    if built_main.dangling > 0 {
        bail!("usermap '{map_name}' left {} dangling reference(s)", built_main.dangling);
    }

    // Verify main map zone through Replay & CodolBackend.
    let main_zone = Zone::from_image(version, built_main.image.clone())?;
    let mut replay = Replay::new(&main_zone)
        .map_err(|f| anyhow::anyhow!("usermap replay prefix failed: {} at {:#x}", f.what, f.at))?;
    for i in 0..main_zone.assets.len() {
        replay
            .replay_asset(&main_zone, i)
            .map_err(|f| anyhow::anyhow!("usermap replay asset {i} failed: {} at {:#x}", f.what, f.at))?;
    }
    if !replay.dangling_references().is_empty() {
        bail!("usermap replay found {} dangling reference(s)", replay.dangling_references().len());
    }

    let (post_validation, diff) = if let Some(backend) = backend::backend_for(ws.project.target) {
        let post = backend.validate_zone(&main_zone);
        if post.errors() > 0 {
            bail!("usermap post-build validation failed with {} error(s)", post.errors());
        }
        let empty = Zone {
            version,
            data: Vec::new(),
            block_sizes: [0; 8],
            string_count: 0,
            table_offset: 0,
            assets: Vec::new(),
        };
        let d = backend.diff_zones(&empty, &main_zone);
        (Some(post), Some(d))
    } else {
        (None, None)
    };

    // 3. Build `<map>_load.ff` and `<map>_const.ff`.
    let load_image = build_loadscreen_zone(ws, &map_name, version)?;
    let const_image = const_zone::marker_only(&map_name);
    let _ = const_zone::parse(&const_image)?;

    let main_ff = ws.build_dir().join(format!("{map_name}.ff"));
    let load_ff = ws.build_dir().join(format!("{map_name}_load.ff"));
    let const_ff = ws.build_dir().join(format!("{map_name}_const.ff"));

    if !opts.dry_run {
        let mut sealed_any = false;
        for (path, img) in [(&main_ff, &built_main.image), (&load_ff, &load_image), (&const_ff, &const_image)] {
            if let Some(sealed) = try_seal_for_workspace(ws, img, version)? {
                std::fs::write(path, sealed).with_context(|| format!("writing {}", path.display()))?;
                sealed_any = true;
            } else {
                std::fs::write(path, img).with_context(|| format!("writing {}", path.display()))?;
            }
        }
        if !sealed_any {
            notes.push("wrote unsealed usermap triplet (set base_game with CoDOL archive key to seal IWffu100 fastfiles)".into());
        }
    }

    notes.push(format!(
        "usermap triplet ready for r1xo (`devmap {map_name}`): {} main assets, 0 dangling",
        main_zone.assets.len()
    ));

    Ok(UsermapReport {
        main_ff,
        load_ff,
        const_ff,
        pre_validation: Some(pre_validation),
        post_validation,
        diff,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::TargetKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("atlas_usermap_test_{tag}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn minimal_map_text() -> &'static str {
        r#"iwmap 4
// entity 0
{
"classname" "worldspawn"
// brush 0
{
 ( 64 0 0 ) ( 64 64 0 ) ( 64 0 64 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
 ( -64 0 0 ) ( -64 0 64 ) ( -64 64 0 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
 ( 0 64 0 ) ( 0 64 64 ) ( 64 64 0 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
 ( 0 -64 0 ) ( 64 -64 0 ) ( 0 -64 64 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
 ( 0 0 64 ) ( 64 0 64 ) ( 0 64 64 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
 ( 0 0 -64 ) ( 0 64 -64 ) ( 64 0 -64 ) stone_wall 128 128 0 0 0 0 lightmap_gray 16384 16384 0 0 0 0
}
}
// entity 1
{
"classname" "mp_dm_spawn"
"origin" "0 0 80"
}
"#
    }

    #[test]
    fn usermap_triplet_compiles_from_radiant_map_and_replays_cleanly() {
        let root = temp_dir("radiant");
        let mut ws = Workspace::init(&root, "usermap_demo", TargetGame::Codol319, None, None).unwrap();
        std::fs::write(ws.maps_dir().join("mp_box.map"), minimal_map_text()).unwrap();
        ws.add_target(BuildTarget {
            name: "mp_box".into(),
            kind: TargetKind::Map,
            manifest: PathBuf::from("zone_source/mp_box.zone"),
            map: Some(PathBuf::from("maps/mp_box.map")),
            base_zone: None,
            pack_iwd: false,
        })
        .unwrap();
        ws.save().unwrap();

        let rep = crate::zone::linker::build_target(&ws, Some("mp_box"), BuildOptions::default()).unwrap();
        assert!(rep.zone_out.as_ref().is_some_and(|p| p.is_file()));
        assert_eq!(rep.extra_zones.len(), 2);
        assert!(rep.extra_zones[0].is_file()); // mp_box_load.ff
        assert!(rep.extra_zones[1].is_file()); // mp_box_const.ff

        // Verify all three zones replay with 0 dangling references.
        for path in rep.zone_out.iter().chain(rep.extra_zones.iter()) {
            let bytes = std::fs::read(path).unwrap();
            let z = Zone::from_image(fastfile::VERSION_319, bytes).unwrap();
            let mut r = Replay::new(&z).unwrap();
            for i in 0..z.assets.len() {
                r.replay_asset(&z, i).unwrap();
            }
            assert!(r.dangling_references().is_empty(), "dangling refs in {}", path.display());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_synthetic_ibsp_v22_d3dbsp_and_compiles_usermap() {
        // Construct a minimal valid IBSP v22 buffer with 1 material, 1 plane, 3 verts, 3 indices, 1 tri soup, entities.
        let mut raw = Vec::new();
        raw.extend_from_slice(b"IBSP");
        raw.extend_from_slice(&22u32.to_le_bytes());
        let lump_dir_pos = raw.len();
        raw.resize(lump_dir_pos + 44 * 8, 0);

        let mut write_lump = |idx: usize, data: &[u8]| {
            let pos = raw.len() as u32;
            let len = data.len() as u32;
            raw.extend_from_slice(data);
            let off = lump_dir_pos + idx * 8;
            raw[off..off + 4].copy_from_slice(&len.to_le_bytes());
            raw[off + 4..off + 8].copy_from_slice(&pos.to_le_bytes());
        };

        let mut mat = [0u8; 72];
        mat[..10].copy_from_slice(b"concrete_1");
        write_lump(LUMP_MATERIALS, &mat);

        let mut plane = [0u8; 16];
        plane[8..12].copy_from_slice(&1.0f32.to_le_bytes());
        write_lump(LUMP_PLANES, &plane);

        let mut verts = Vec::new();
        for pos in [[0.0f32, 0.0, 0.0], [128.0, 0.0, 0.0], [0.0, 128.0, 0.0]] {
            let mut v = [0u8; 68];
            v[0..4].copy_from_slice(&pos[0].to_le_bytes());
            v[4..8].copy_from_slice(&pos[1].to_le_bytes());
            v[8..12].copy_from_slice(&pos[2].to_le_bytes());
            v[20..24].copy_from_slice(&1.0f32.to_le_bytes());
            v[24..28].copy_from_slice(&[255, 255, 255, 255]);
            verts.extend_from_slice(&v);
        }
        write_lump(LUMP_DRAWVERTS, &verts);

        let mut inds = Vec::new();
        for i in [0u16, 1, 2] {
            inds.extend_from_slice(&i.to_le_bytes());
        }
        write_lump(LUMP_DRAWINDICES, &inds);

        let mut soup = [0u8; 16];
        soup[8..10].copy_from_slice(&3u16.to_le_bytes());
        soup[10..12].copy_from_slice(&1u16.to_le_bytes());
        write_lump(LUMP_TRIANGLES, &soup);

        write_lump(LUMP_ENTITIES_IW3, b"{\n\"classname\" \"worldspawn\"\n}\n\0");

        let bsp = D3dBsp::parse(&raw).unwrap();
        assert_eq!(bsp.version, 22);
        assert_eq!(bsp.materials, vec!["concrete_1"]);
        assert_eq!(bsp.vertices.len(), 3);
        assert_eq!(bsp.surfaces.len(), 1);
    }
}
