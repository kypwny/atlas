//! The map geometry of Infinity Ward zones (Call of Duty 4, Modern Warfare 3 and the
//! Future Warfare NX1 development build) as a [`Model`] the map view can show: one surface per
//! material, like [`world`](super::world) does for the CoDOL and stock Modern Warfare 2 worlds and
//! [`t6_world`](super::t6_world) for Black Ops II.
//!
//! All four layouts keep the same 44-byte world vertex (position, binormal sign, colour, texture
//! and lightmap coordinates, packed normal and tangent) and the same surface records
//! (`srfTriangles_t`: first vertex, triangle count, base index into the 16-bit index array, with
//! the indices counting vertices from the surface's first vertex). The offsets differ per game, so
//! everything is looked up in the schema instead of being hard-coded, the way
//! [`t6_world`](super::t6_world) does it for Black Ops II.

use super::schema_walk as nx1_walk;
use super::schema_walk::{self, Game, View as SchemaView, ZoneImage};
use super::t6_models::{half_to_f32, unpack_unit_vec};
use super::t6_world::{T6BrushPlacement, T6EntityPlacement, parse_map_entities, quat_to_axis};
use super::world::{LightKind, MapLight, MapLights};
use crate::model::{Model, Surface, Vertex, unpack_unit};
use crate::modelindex::{MaterialState, SurfaceTextures};
use std::collections::HashMap;

/// Full decoded IW3/IW4/IW5/NX1/IW6/IW7 map payload: world BSP + brush submodels first (`0..world_surfaces`),
/// followed by placed static models, `DynEntityDef`s, and `MapEnts` named `XModel` entities.
pub struct IwMapData {
    pub model: Model,
    pub names: Vec<String>,
    pub textures: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
    pub lights: MapLights,
    pub world_surfaces: usize,
    pub scene_extras: crate::render_scene::WorldSceneExtras,
}

/// What the walker's memory looks like: the two walkers (little-endian `schema_walk` for the PC
/// zones, big-endian `nx1_walk` for the Xbox 360 NX1 zones) expose the same reads.
trait Wv {
    fn u8(&self, addr: u32) -> Option<u8>;
    fn u16(&self, addr: u32) -> Option<u16>;
    fn u32(&self, addr: u32) -> Option<u32>;
    fn f32(&self, addr: u32) -> Option<f32>;
    fn ptr(&self, addr: u32) -> Option<u32>;
    fn bytes(&self, addr: u32, n: usize) -> Option<&[u8]>;
    fn cstr(&self, addr: u32) -> Option<String>;
    fn member(&self, structure: &str, member: &str) -> Option<u32>;
    fn struct_size(&self, structure: &str) -> Option<u32>;
    fn asset_id_at_slot(&self, slot: u32) -> Option<u32>;
    fn ptr_size(&self) -> u32;
}

impl Wv for SchemaView<'_, '_> {
    fn u8(&self, a: u32) -> Option<u8> {
        self.u8(a)
    }
    fn u16(&self, a: u32) -> Option<u16> {
        self.u16(a)
    }
    fn u32(&self, a: u32) -> Option<u32> {
        self.u32(a)
    }
    fn f32(&self, a: u32) -> Option<f32> {
        self.f32(a)
    }
    fn ptr(&self, a: u32) -> Option<u32> {
        self.ptr(a)
    }
    fn bytes(&self, a: u32, n: usize) -> Option<&[u8]> {
        self.bytes(a, n)
    }
    fn cstr(&self, a: u32) -> Option<String> {
        self.cstr(a)
    }
    fn member(&self, s: &str, m: &str) -> Option<u32> {
        self.member(s, m)
    }
    fn struct_size(&self, s: &str) -> Option<u32> {
        self.struct_size(s)
    }
    fn asset_id_at_slot(&self, s: u32) -> Option<u32> {
        self.asset_id_at_slot(s)
    }
    fn ptr_size(&self) -> u32 {
        self.ptr_size()
    }
}

const VERTEX_BYTES: usize = 44;

struct PendingMat {
    name: String,
    /// (semantic, image asset id) per texture row.
    defs: Vec<(u8, u32)>,
    /// True when the material binds a `semantic == 11` (`TS_WATER_MAP` / `water_t`) slot.
    has_water_tex: bool,
    /// True when the material only populates depth/shadowmap techniques (`0..4`) with zero camera techniques.
    camera_hidden: bool,
    state: Option<MaterialState>,
    env_parms: Option<[f32; 4]>,
}

struct PendingSurf {
    first: usize,
    tri_count: usize,
    base: usize,
    mat_id: Option<u32>,
}

struct IwBrushModel {
    start_surf: usize,
    surf_count: usize,
}

struct IwStaticSurface {
    vertices: Vec<Vertex>,
    triangles: Vec<[u16; 3]>,
    mat_id: Option<u32>,
}

#[derive(Clone)]
struct IwStaticModel {
    name: String,
    surfaces: Vec<std::sync::Arc<IwStaticSurface>>,
}

struct IwStaticInst {
    model_id: u32,
    origin: [f32; 3],
    axis: [[f32; 3]; 3],
    scale: f32,
}

#[derive(Default)]
struct Collector {
    be: bool,
    images: HashMap<u32, String>,
    materials: HashMap<u32, PendingMat>,
    xmodels: HashMap<u32, IwStaticModel>,
    destructibles: HashMap<String, (Option<u32>, Option<u32>)>,
    world_name: Option<String>,
    vertex_data: Vec<u8>,
    vcount: usize,
    indices: Vec<u16>,
    surfaces: Vec<PendingSurf>,
    static_surface_count: usize,
    brush_models: Vec<IwBrushModel>,
    brush_placements: Vec<T6BrushPlacement>,
    entity_placements: Vec<T6EntityPlacement>,
    instances: Vec<IwStaticInst>,
    lights: MapLights,
    world_seen: bool,
    com_seen: bool,
}

fn decode_u16(be: bool, b: &[u8]) -> u16 {
    if be {
        u16::from_be_bytes([b[0], b[1]])
    } else {
        u16::from_le_bytes([b[0], b[1]])
    }
}

fn decode_f32(be: bool, b: &[u8]) -> f32 {
    let w = if be {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    };
    f32::from_bits(w)
}

fn decode_u32(be: bool, b: &[u8]) -> u32 {
    if be {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
}

fn vertex_at(raw: &[u8], be: bool) -> Vertex {
    let f = |o: usize| decode_f32(be, &raw[o..o + 4]);
    // PC (little-endian D3D9) stores D3DCOLOR (`0xAARRGGBB` -> BGRA); Xbox 360 (big-endian) stores ARGB/RGBA.
    let color = if be {
        [raw[16], raw[17], raw[18], raw[19]]
    } else {
        [raw[18], raw[17], raw[16], raw[19]]
    };
    Vertex {
        pos: [f(0), f(4), f(8)],
        binormal_sign: f(12),
        color,
        uv: [f(20), f(24)],
        normal: unpack_unit(decode_u32(be, &raw[36..40])),
        tangent: unpack_unit(decode_u32(be, &raw[40..44])),
    }
}

fn image_name_of(v: &dyn Wv, hdr: u32) -> Option<String> {
    let off = v.member("GfxImage", "name")?;
    v.cstr(v.ptr(hdr + off)?)
}

fn infer_stub_material_state(name: &str, techset: Option<&str>) -> Option<MaterialState> {
    let nl = name.trim_start_matches(',').to_ascii_lowercase();
    let ts = techset.unwrap_or("").trim_start_matches(',').to_ascii_lowercase();
    let two_sided = nl.contains("foliage")
        || nl.contains("leaf")
        || nl.contains("leaves")
        || nl.contains("palm")
        || nl.contains("tree")
        || nl.contains("bush")
        || nl.contains("grass")
        || nl.contains("weed")
        || nl.contains("fern")
        || nl.contains("vine")
        || nl.contains("fence")
        || nl.contains("chainlink")
        || nl.contains("wire")
        || nl.contains("netting")
        || nl.contains("grate");
    if ts.contains("_t0") || (!ts.contains("_r0") && !ts.contains("_b0") && nl.contains("foliage")) {
        return Some(MaterialState {
            alpha_test: 3, // GE128 cutout
            cull: if two_sided { 1 } else { 2 },
            ..MaterialState::default()
        });
    }
    if ts.contains("_b0") {
        return Some(MaterialState {
            src: 5,
            dst: 6,
            op: 1,
            cull: if two_sided { 1 } else { 2 },
            depth_write: false,
            ..MaterialState::default()
        });
    }
    None
}

fn collect_material(v: &dyn Wv, hdr: u32) -> Option<PendingMat> {
    let info = v.member("Material", "info")?;
    let name = v.cstr(v.ptr(hdr + info)?)?;
    let techset = v
        .member("Material", "techniqueSet")
        .and_then(|o| v.ptr(hdr + o))
        .filter(|&p| p != 0)
        .and_then(|ts_ptr| v.ptr(ts_ptr))
        .and_then(|np| v.cstr(np));

    // Decode retail `GfxStateBits` (`alpha_test`, blend, cull, depth, decal polygon offset) and detect shadow-only materials.
    let mut state: Option<MaterialState> = None;
    let mut camera_hidden = MaterialState::is_camera_hidden_material(&name, None);
    let sb_count = v
        .member("Material", "stateBitsCount")
        .and_then(|o| v.u8(hdr + o))
        .unwrap_or(0) as usize;
    let sb_table = v
        .member("Material", "stateBitsTable")
        .and_then(|o| v.ptr(hdr + o))
        .unwrap_or(0);
    if sb_count > 0 && sb_table != 0 {
        let sb_stride = v.struct_size("GfxStateBits").unwrap_or(8);
        let sort_key = v
            .member("MaterialInfo", "sortKey")
            .and_then(|sk| v.u8(hdr + info + sk))
            .unwrap_or(0);
        if let Some(entries_off) = v.member("Material", "stateBitsEntry") {
            let entries_len = v
                .member("Material", "textureCount")
                .and_then(|tc| tc.checked_sub(entries_off))
                .unwrap_or(48)
                .clamp(8, 64) as usize;
            let lit_start = if entries_len <= 36 { 7usize } else { 9usize };
            let entries_base = hdr + entries_off;
            let any_camera_slot = (4..entries_len).any(|slot| {
                v.u8(entries_base + slot as u32)
                    .is_some_and(|idx| idx != 255 && (idx as usize) < sb_count)
            });
            if !any_camera_slot {
                camera_hidden = true;
            } else {
                let picked = (lit_start..entries_len)
                    .chain(4..lit_start)
                    .find_map(|slot| {
                        let idx = v.u8(entries_base + slot as u32)? as usize;
                        (idx != 255 && idx < sb_count).then_some((slot, idx))
                    });
                if let Some((slot, idx)) = picked {
                    let at = sb_table + idx as u32 * sb_stride;
                    if let (Some(b0), Some(b1)) = (v.u32(at), v.u32(at + 4)) {
                        let norm_tech = if slot >= lit_start { 9 } else { 4 };
                        state = Some(MaterialState::from_packed_words(sort_key, b0, b1, norm_tech));
                    }
                }
            }
        }
    }
    if state.is_none() && !camera_hidden {
        state = infer_stub_material_state(&name, techset.as_deref());
    }

    // Decode `envMapParms` from `constantTable` (`MaterialConstantDef`).
    let mut env_parms: Option<[f32; 4]> = None;
    let c_count = v
        .member("Material", "constantCount")
        .and_then(|o| v.u8(hdr + o))
        .unwrap_or(0) as u32;
    let c_table = v
        .member("Material", "constantTable")
        .and_then(|o| v.ptr(hdr + o))
        .unwrap_or(0);
    if c_count > 0 && c_count <= 64 && c_table != 0 {
        let c_stride = v.struct_size("MaterialConstantDef").unwrap_or(32);
        let name_off = v.member("MaterialConstantDef", "name").unwrap_or(4);
        let lit_off = v.member("MaterialConstantDef", "literal").unwrap_or(16);
        for i in 0..c_count {
            let at = c_table + i * c_stride;
            if let Some(raw) = v.bytes(at + name_off, 12) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                if &raw[..end] == b"envMapParms"
                    && let (Some(f0), Some(f1), Some(f2), Some(f3)) = (
                        v.f32(at + lit_off),
                        v.f32(at + lit_off + 4),
                        v.f32(at + lit_off + 8),
                        v.f32(at + lit_off + 12),
                    )
                {
                    env_parms = Some([f0, f1, f2, f3]);
                    break;
                }
            }
        }
    }

    let (Some(tc), Some(tt)) = (
        v.member("Material", "textureCount"),
        v.member("Material", "textureTable"),
    ) else {
        return Some(PendingMat {
            name,
            defs: Vec::new(),
            has_water_tex: false,
            camera_hidden,
            state,
            env_parms,
        });
    };
    let count = v.u8(hdr + tc).unwrap_or(0) as u32;
    let table = v.ptr(hdr + tt).unwrap_or(0);
    if table == 0 || count > 64 {
        return Some(PendingMat {
            name,
            defs: Vec::new(),
            has_water_tex: false,
            camera_hidden,
            state,
            env_parms,
        });
    }
    let stride = v.struct_size("MaterialTextureDef")?;
    // NX1 names the semantic `m_semantic`.
    let sem = v
        .member("MaterialTextureDef", "semantic")
        .or_else(|| v.member("MaterialTextureDef", "m_semantic"))?;
    // the image lives in the `u` (or `image`) field (`+8` in IW3/4/5/NX1, `+12` in T4/T5).
    let u_off = v
        .member("MaterialTextureDef", "image")
        .or_else(|| v.member("MaterialTextureDef", "u"))
        .unwrap_or(8);
    let mut defs = Vec::new();
    let mut has_water_tex = false;
    for i in 0..count {
        let row = table + i * stride;
        let semantic = v.u8(row + sem)?;
        // semantic 11 is water (`TS_WATER_MAP` -> `water_t`, not a `GfxImage`).
        if semantic == 11 {
            has_water_tex = true;
            continue;
        }
        if let Some(id) = v.asset_id_at_slot(row + u_off) {
            defs.push((semantic, id));
        }
    }
    Some(PendingMat {
        name,
        defs,
        has_water_tex,
        camera_hidden,
        state,
        env_parms,
    })
}

fn collect_xmodel(v: &dyn Wv, hdr: u32, be: bool) -> Option<IwStaticModel> {
    let m = |n: &str| v.member("XModel", n);
    let name = v.cstr(v.ptr(hdr + m("name")?)?)?;
    if name.is_empty() || name.starts_with(',') {
        return None;
    }
    let num_surfs = v.u8(hdr + m("numsurfs")?)? as usize;
    if num_surfs == 0 {
        return None;
    }
    let psz = v.ptr_size();
    let handles = v.ptr(hdr + m("materialHandles")?)?;
    let mut mat_ids = Vec::with_capacity(num_surfs);
    for i in 0..num_surfs as u32 {
        mat_ids.push(if handles == 0 { None } else { v.asset_id_at_slot(handles + psz * i) });
    }
    let lod_base = hdr + m("lodInfo")?;
    let lod_nsurf_off = v.member("XModelLodInfo", "numsurfs")?;
    let lod_sidx_off = v.member("XModelLodInfo", "surfIndex")?;
    let count = v.u16(lod_base + lod_nsurf_off)? as usize;
    let first = v.u16(lod_base + lod_sidx_off)? as usize;
    if count == 0 {
        return None;
    }
    let ssz = v.struct_size("XSurface")?;
    let is_iw3 = v.member("XModelLodInfo", "modelSurfs").is_none() && v.member("XModel", "surfs").is_some();
    let surfs_ptr = if is_iw3 {
        let base = v.ptr(hdr + m("surfs")?)?;
        if base == 0 { 0 } else { base + (first as u32) * ssz }
    } else if let Some(ms) = v.member("XModelLodInfo", "modelSurfs").and_then(|o| v.ptr(lod_base + o)).filter(|&p| p != 0) {
        v.member("XModelSurfs", "surfs").and_then(|o| v.ptr(ms + o)).unwrap_or(0)
    } else {
        v.member("XModelLodInfo", "surfs").and_then(|o| v.ptr(lod_base + o)).unwrap_or(0)
    };
    if surfs_ptr == 0 {
        return None;
    }
    let (vc_off, tc_off, vp_off, tp_off) = (
        v.member("XSurface", "vertCount")?,
        v.member("XSurface", "triCount")?,
        v.member("XSurface", "verts0")?,
        v.member("XSurface", "triIndices")?,
    );
    let vstride = v.struct_size("GfxPackedVertex").unwrap_or(32) as usize;
    if vstride < 32 {
        return None;
    }
    let unit = |vec: [f32; 3]| -> [f32; 3] {
        let l = (vec[0] * vec[0] + vec[1] * vec[1] + vec[2] * vec[2]).sqrt();
        if l > 1e-6 { [vec[0] / l, vec[1] / l, vec[2] / l] } else { vec }
    };
    let mut surfaces = Vec::new();
    for k in 0..count {
        let s = surfs_ptr + (k as u32) * ssz;
        let vc = v.u16(s + vc_off).unwrap_or(0) as usize;
        let tc = v.u16(s + tc_off).unwrap_or(0) as usize;
        let vp = v.ptr(s + vp_off).unwrap_or(0);
        let tp = v.ptr(s + tp_off).unwrap_or(0);
        if vc == 0 || tc == 0 || vp == 0 || tp == 0 {
            continue;
        }
        let Some(vb) = v.bytes(vp, vc * vstride) else { continue };
        let Some(tb) = v.bytes(tp, tc * 6) else { continue };
        let mut vertices = Vec::with_capacity(vc);
        let mut valid = true;
        for b in vb.chunks_exact(vstride) {
            let pos = [decode_f32(be, &b[0..4]), decode_f32(be, &b[4..8]), decode_f32(be, &b[8..12])];
            if !pos.iter().all(|c| c.is_finite() && c.abs() < 1e6) {
                valid = false;
                break;
            }
            let p_uv = decode_u32(be, &b[20..24]);
            let (u_bits, v_bits) = if be { ((p_uv >> 16) as u16, (p_uv & 0xFFFF) as u16) } else { ((p_uv & 0xFFFF) as u16, (p_uv >> 16) as u16) };
            vertices.push(Vertex {
                pos,
                binormal_sign: decode_f32(be, &b[12..16]),
                color: [b[16], b[17], b[18], b[19]],
                uv: [half_to_f32(u_bits), half_to_f32(v_bits)],
                normal: unit(unpack_unit_vec(decode_u32(be, &b[24..28]))),
                tangent: unit(unpack_unit_vec(decode_u32(be, &b[28..32]))),
            });
        }
        if !valid {
            continue;
        }
        let triangles: Vec<[u16; 3]> = tb
            .chunks_exact(6)
            .map(|t| [decode_u16(be, &t[0..2]), decode_u16(be, &t[2..4]), decode_u16(be, &t[4..6])])
            .filter(|t| t.iter().all(|&i| (i as usize) < vc))
            .collect();
        if triangles.is_empty() {
            continue;
        }
        surfaces.push(std::sync::Arc::new(IwStaticSurface {
            vertices,
            triangles,
            mat_id: mat_ids.get(first + k).copied().flatten(),
        }));
    }
    if surfaces.is_empty() {
        return None;
    }
    Some(IwStaticModel { name, surfaces })
}

fn collect_map_ents(v: &dyn Wv, hdr: u32, c: &mut Collector) {
    let Some(off) = v.member("MapEnts", "entityString") else { return };
    let Some(ptr) = v.ptr(hdr + off).filter(|&p| p != 0) else { return };
    let Some(s) = v.cstr(ptr) else { return };
    let (brushes, entities) = parse_map_entities(&s);
    c.brush_placements.extend(brushes);
    c.entity_placements.extend(entities);
}

fn collect_dyn_ents(v: &dyn Wv, hdr: u32, c: &mut Collector) {
    let (Some(cnt_off), Some(list_off), Some(stride), Some(ty_off), Some(pose_off), Some(q_off), Some(o_off), Some(xm_off), Some(bm_off)) = (
        v.member("clipMap_t", "dynEntCount"),
        v.member("clipMap_t", "dynEntDefList"),
        v.struct_size("DynEntityDef"),
        v.member("DynEntityDef", "type"),
        v.member("DynEntityDef", "pose"),
        v.member("GfxPlacement", "quat"),
        v.member("GfxPlacement", "origin"),
        v.member("DynEntityDef", "xModel"),
        v.member("DynEntityDef", "brushModel"),
    ) else {
        return;
    };
    let psz = v.ptr_size();
    for list_idx in 0..2u32 {
        let cnt = v.u16(hdr + cnt_off + 2 * list_idx).unwrap_or(0) as u32;
        let ptr = v.ptr(hdr + list_off + psz * list_idx).unwrap_or(0);
        if ptr == 0 || cnt == 0 || cnt > 4096 {
            continue;
        }
        for i in 0..cnt {
            let at = ptr + i * stride;
            if v.u32(at + ty_off).unwrap_or(0) == 0 {
                continue;
            }
            let (Some(q0), Some(q1), Some(q2), Some(q3)) = (
                v.f32(at + pose_off + q_off),
                v.f32(at + pose_off + q_off + 4),
                v.f32(at + pose_off + q_off + 8),
                v.f32(at + pose_off + q_off + 12),
            ) else {
                continue;
            };
            let (Some(ox), Some(oy), Some(oz)) = (
                v.f32(at + pose_off + o_off),
                v.f32(at + pose_off + o_off + 4),
                v.f32(at + pose_off + o_off + 8),
            ) else {
                continue;
            };
            let origin = [ox, oy, oz];
            if !origin.iter().all(|c| c.is_finite() && c.abs() < 1e6) {
                continue;
            }
            let axis = quat_to_axis([q0, q1, q2, q3]);
            if let Some(model_id) = v.asset_id_at_slot(at + xm_off) {
                c.instances.push(IwStaticInst { model_id, origin, axis, scale: 1.0 });
            } else if let Some(bm) = v.u16(at + bm_off).filter(|&b| b > 0) {
                c.brush_placements.push(T6BrushPlacement { model_idx: bm as usize, origin, axis });
            }
        }
    }
}

/// The vertex/index banks of the `GfxWorld` whose header is at `hdr`. IW3 keeps the draw fields
/// directly in `GfxWorld`; the other layouts nest them in `GfxWorldDraw` at `draw`.
fn collect_world(v: &dyn Wv, hdr: u32, c: &mut Collector) {
    let draw = match v.member("GfxWorld", "draw") {
        Some(o) => hdr + o,
        // IW3: vertexCount / vd / indexCount / indices are members of GfxWorld itself.
        None => hdr,
    };
    let block = if v.member("GfxWorld", "draw").is_some() {
        "GfxWorldDraw"
    } else {
        "GfxWorld"
    };
    let (vc, vd, ic, ix) = match (
        v.member(block, "vertexCount"),
        v.member(block, "vd"),
        v.member(block, "indexCount"),
        v.member(block, "indices"),
    ) {
        (Some(a), Some(b), Some(d), Some(e)) => (a, b, d, e),
        _ => return,
    };
    let vcount = v.u32(draw + vc).unwrap_or(0) as usize;
    // `vd` is an inline `GfxWorldVertexData` whose `vertices` member points at the bank.
    let verts = v
        .member("GfxWorldVertexData", "vertices")
        .and_then(|o| v.ptr(draw + vd + o))
        .unwrap_or(0);
    let icount = v.u32(draw + ic).unwrap_or(0) as usize;
    let iptr = v.ptr(draw + ix).unwrap_or(0);
    if verts == 0
        || iptr == 0
        || vcount == 0
        || vcount > 4_000_000
        || icount == 0
        || icount > 30_000_000
    {
        return;
    }
    let (Some(vb), Some(ib)) = (
        v.bytes(verts, vcount * VERTEX_BYTES),
        v.bytes(iptr, icount * 2),
    ) else {
        return;
    };
    // Only iterate the static world BSP surfaces (`dpvs.staticSurfaceCount`); trailing surfaces belong to
    // entity-placed `GfxBrushModel` submodels stored around `(0, 0, 0)`.
    let dpvs = match v.member("GfxWorld", "dpvs") {
        Some(b) => hdr + b,
        None => return,
    };
    let static_sc = v
        .member("GfxWorldDpvsStatic", "staticSurfaceCount")
        .and_then(|o| v.u32(dpvs + o))
        .unwrap_or(0);
    let total_sc = v
        .member("GfxWorld", "surfaceCount")
        .and_then(|o| v.u32(hdr + o))
        .unwrap_or(static_sc)
        .max(static_sc);
    let surfaces = v
        .member("GfxWorldDpvsStatic", "surfaces")
        .and_then(|o| v.ptr(dpvs + o))
        .unwrap_or(0);
    if surfaces == 0 || total_sc == 0 || total_sc > 1_000_000 {
        return;
    }
    let (ssize, tris, mat) = match (
        v.struct_size("GfxSurface"),
        v.member("GfxSurface", "tris"),
        v.member("GfxSurface", "material"),
    ) {
        (Some(a), Some(b), Some(d)) => (a, b, d),
        _ => return,
    };
    let (first, tri, base) = match (
        v.member("srfTriangles_t", "firstVertex"),
        v.member("srfTriangles_t", "triCount"),
        v.member("srfTriangles_t", "baseIndex"),
    ) {
        (Some(a), Some(b), Some(d)) => (a, b, d),
        _ => return,
    };
    let mut out = Vec::with_capacity(total_sc as usize);
    for i in 0..total_sc {
        let s = surfaces + i * ssize;
        let (Some(f), Some(t), Some(b)) = (
            v.u32(s + tris + first),
            v.u16(s + tris + tri),
            v.u32(s + tris + base),
        ) else {
            out.push(PendingSurf { first: 0, tri_count: 0, base: 0, mat_id: None });
            continue;
        };
        out.push(PendingSurf {
            first: f as usize,
            tri_count: t as usize,
            base: b as usize,
            mat_id: v.asset_id_at_slot(s + mat),
        });
    }
    if out.is_empty() {
        return;
    }
    c.world_name = v
        .member("GfxWorld", "name")
        .and_then(|o| v.ptr(hdr + o))
        .and_then(|p| v.cstr(p));
    c.vertex_data = vb.to_vec();
    c.vcount = vcount;
    c.indices = ib.chunks_exact(2).map(|w| decode_u16(c.be, w)).collect();
    c.static_surface_count = if static_sc > 0 { (static_sc as usize).min(out.len()) } else { out.len() };
    c.surfaces = out;

    if let (Some(mc), Some(mptr), Some(msz), Some(bsc), Some(bsi)) = (
        v.member("GfxWorld", "modelCount").and_then(|o| v.u32(hdr + o)),
        v.member("GfxWorld", "models").and_then(|o| v.ptr(hdr + o)),
        v.struct_size("GfxBrushModel"),
        v.member("GfxBrushModel", "surfaceCount"),
        v.member("GfxBrushModel", "startSurfIndex"),
    ) {
        if mptr != 0 && msz > 0 && mc <= 8192 {
            let is_u16 = bsi.abs_diff(bsc) == 2;
            for i in 0..mc {
                let at = mptr + i * msz;
                let (surf_count, start_surf) = if is_u16 {
                    (v.u16(at + bsc).unwrap_or(0) as usize, v.u16(at + bsi).unwrap_or(0) as usize)
                } else {
                    (v.u32(at + bsc).unwrap_or(0) as usize, v.u32(at + bsi).unwrap_or(0) as usize)
                };
                c.brush_models.push(IwBrushModel { start_surf, surf_count });
            }
        }
    }

    if let (Some(smodel_cnt), Some(smodel_ptr), Some(inst_sz), Some(place_off), Some(mod_off), Some(po), Some(pa), Some(ps)) = (
        v.member("GfxWorldDpvsStatic", "smodelCount").and_then(|o| v.u32(dpvs + o)),
        v.member("GfxWorldDpvsStatic", "smodelDrawInsts").and_then(|o| v.ptr(dpvs + o)),
        v.struct_size("GfxStaticModelDrawInst"),
        v.member("GfxStaticModelDrawInst", "placement"),
        v.member("GfxStaticModelDrawInst", "model"),
        v.member("GfxPackedPlacement", "origin"),
        v.member("GfxPackedPlacement", "axis"),
        v.member("GfxPackedPlacement", "scale"),
    ) {
        if smodel_ptr != 0 && smodel_cnt > 0 && smodel_cnt <= 100_000 {
            for i in 0..smodel_cnt {
                let at = smodel_ptr + i * inst_sz;
                let Some(scale) = v.f32(at + place_off + ps) else { continue };
                if !scale.is_finite() || !(0.001..=100.0).contains(&scale) {
                    continue;
                }
                let (Some(ox), Some(oy), Some(oz)) = (
                    v.f32(at + place_off + po),
                    v.f32(at + place_off + po + 4),
                    v.f32(at + place_off + po + 8),
                ) else {
                    continue;
                };
                let origin = [ox, oy, oz];
                if !origin.iter().all(|c| c.is_finite() && c.abs() < 1e6) {
                    continue;
                }
                let mut axis = [[0.0f32; 3]; 3];
                let mut ok = true;
                for r in 0..3u32 {
                    for col in 0..3u32 {
                        if let Some(val) = v.f32(at + place_off + pa + 12 * r + 4 * col) {
                            if !val.is_finite() || val.abs() > 10.0 {
                                ok = false;
                            }
                            axis[r as usize][col as usize] = val;
                        } else {
                            ok = false;
                        }
                    }
                }
                if !ok {
                    continue;
                }
                if let Some(model_id) = v.asset_id_at_slot(at + mod_off) {
                    c.instances.push(IwStaticInst { model_id, origin, axis, scale });
                }
            }
        }
    }
    // the sun's light index is named per game.
    c.lights.sun_index = ["sunPrimaryLightIndex", "lastSunPrimaryLightIndex"]
        .into_iter()
        .find_map(|n| v.member("GfxWorld", n).and_then(|o| v.u32(hdr + o)));
    // hero-only lights, when the layout has them (IW4, IW5, NX1; IW3 has none).
    if let (Some(cn), Some(cp)) = (
        v.member("GfxWorld", "heroOnlyLightCount"),
        v.member("GfxWorld", "heroOnlyLights"),
    ) {
        let (count, ptr) = (v.u32(hdr + cn).unwrap_or(0), v.ptr(hdr + cp).unwrap_or(0));
        if ptr != 0
            && count < 4096
            && let Some(size) = v.struct_size("GfxHeroOnlyLight")
        {
            let m = |n: &str| v.member("GfxHeroOnlyLight", n);
            for i in 0..count {
                let at = ptr + i * size;
                let vec3 = |n: &str| -> Option<[f32; 3]> {
                    let o = at + m(n)?;
                    Some([v.f32(o)?, v.f32(o + 4)?, v.f32(o + 8)?])
                };
                let (Some(ty), Some(color), Some(dir), Some(origin)) = (
                    m("type").and_then(|o| v.u8(at + o)),
                    vec3("color"),
                    vec3("dir"),
                    vec3("origin"),
                ) else {
                    break;
                };
                let num = |n: &str| m(n).and_then(|o| v.f32(at + o)).unwrap_or(0.0);
                c.lights.hero.push(MapLight {
                    kind: LightKind::of(ty),
                    ty,
                    origin,
                    color,
                    direction: dir,
                    radius: num("radius"),
                    cos_outer: num("cosHalfFovOuter"),
                    cos_inner: num("cosHalfFovInner"),
                    exponent: m("exponent").and_then(|o| v.u32(at + o)).unwrap_or(0) as i32,
                    hero: true,
                    name: None,
                });
            }
        }
    }
    c.world_seen = true;
}

fn collect_com_lights(v: &dyn Wv, hdr: u32, c: &mut Collector) {
    let (Some(cn), Some(cp)) = (
        v.member("ComWorld", "primaryLightCount"),
        v.member("ComWorld", "primaryLights"),
    ) else {
        return;
    };
    let (count, ptr) = (v.u32(hdr + cn).unwrap_or(0), v.ptr(hdr + cp).unwrap_or(0));
    if ptr == 0 || count > 4096 {
        return;
    }
    let Some(size) = v.struct_size("ComPrimaryLight") else {
        return;
    };
    let m = |n: &str| v.member("ComPrimaryLight", n);
    for i in 0..count {
        let at = ptr + i * size;
        let vec3 = |n: &str| -> Option<[f32; 3]> {
            let o = at + m(n)?;
            Some([v.f32(o)?, v.f32(o + 4)?, v.f32(o + 8)?])
        };
        let (Some(ty), Some(color), Some(dir), Some(origin)) = (
            m("type").and_then(|o| v.u8(at + o)),
            vec3("color"),
            vec3("dir"),
            vec3("origin"),
        ) else {
            break;
        };
        let num = |n: &str| m(n).and_then(|o| v.f32(at + o)).unwrap_or(0.0);
        let exp = m("exponent")
            .and_then(|o| {
                v.u8(at + o)
                    .map(|e| e as i32)
                    .or_else(|| v.u32(at + o).map(|e| e as i32))
            })
            .unwrap_or(0);
        let name = m("defName")
            .and_then(|o| v.ptr(at + o))
            .and_then(|p| v.cstr(p));
        c.lights.primary.push(MapLight {
            kind: LightKind::of(ty),
            ty,
            origin,
            color,
            direction: dir,
            radius: num("radius"),
            cos_outer: num("cosHalfFovOuter"),
            cos_inner: num("cosHalfFovInner"),
            exponent: exp,
            hero: false,
            name,
        });
    }
    c.com_seen = true;
}

fn finish_data(c: Collector) -> Option<IwMapData> {
    if !c.world_seen || c.vertex_data.is_empty() || c.indices.is_empty() {
        return None;
    }
    struct ResolvedIwMat {
        name: String,
        tex: SurfaceTextures,
        has_water_tex: bool,
        camera_hidden: bool,
        state: Option<MaterialState>,
        env_parms: Option<[f32; 4]>,
    }
    // resolve the materials now that every image name is known (asset order is not relied on).
    let mut mats: HashMap<u32, ResolvedIwMat> = HashMap::new();
    for (id, p) in &c.materials {
        let img = |sem: u8| {
            p.defs
                .iter()
                .filter(|d| d.0 == sem)
                .find_map(|d| c.images.get(&d.1).cloned())
        };
        let color = img(2).or_else(|| p.defs.iter().find_map(|d| c.images.get(&d.1).cloned()));
        mats.insert(
            *id,
            ResolvedIwMat {
                name: p.name.clone(),
                tex: SurfaceTextures {
                    color,
                    normal: img(5),
                    spec: img(8),
                    ..Default::default()
                },
                has_water_tex: p.has_water_tex,
                camera_hidden: p.camera_hidden,
                state: p.state,
                env_parms: p.env_parms,
            },
        );
    }
    let mut by_material: HashMap<String, usize> = HashMap::new();
    let (mut names, mut textures, mut surfaces): (Vec<String>, Vec<SurfaceTextures>, Vec<Surface>) =
        Default::default();
    let mut states: Vec<Option<MaterialState>> = Vec::new();
    let mut env: Vec<Option<[f32; 4]>> = Vec::new();
    let mut surf_extras: Vec<crate::render_scene::WorldSurfaceExtra> = Vec::new();

    let mut append_world_surf = |s: &PendingSurf, transform: Option<([f32; 3], [[f32; 3]; 3])>| {
        let n = 3 * s.tri_count;
        if n == 0 || s.base + n > c.indices.len() {
            return;
        }
        let ix = &c.indices[s.base..s.base + n];
        if ix.iter().any(|&i| s.first + i as usize >= c.vcount) {
            return;
        }
        if ix.iter().any(|&i| {
            let o = (s.first + i as usize) * VERTEX_BYTES;
            !vertex_at(&c.vertex_data[o..o + VERTEX_BYTES], c.be).pos.iter().all(|v| v.is_finite() && v.abs() < 1e6)
        }) {
            return;
        }
        let rmat = s.mat_id.and_then(|id| mats.get(&id));
        if rmat.is_some_and(|m| m.camera_hidden) {
            return;
        }
        let raw_name = rmat.map_or("unknown", |m| m.name.as_str());
        if MaterialState::is_camera_hidden_material(raw_name, None) {
            return;
        }
        let clean_name = raw_name.trim_start_matches(',').to_string();
        let is_water = rmat.is_some_and(|m| m.has_water_tex)
            || MaterialState::is_water_material_name(&clean_name, true);
        let slot = *by_material.entry(clean_name.clone()).or_insert_with(|| {
            names.push(clean_name.clone());
            let mut st = rmat.map(|m| m.tex.clone()).unwrap_or_default();
            if is_water
                && st
                    .color
                    .as_deref()
                    .is_some_and(|col| col.contains("$white") || col.contains("_waves"))
            {
                st.color = None;
            }
            textures.push(st);
            states.push(rmat.and_then(|m| m.state));
            env.push(
                rmat.and_then(|m| m.env_parms)
                    .or_else(|| is_water.then_some([0.12, 0.78, 2.5, 1.0])),
            );
            surfaces.push(Surface {
                vertices: Vec::new(),
                indices: Vec::new(),
                rigid: Vec::new(),
                blend_counts: [0; 4],
                blend: Vec::new(),
                header: [0; 84],
            });
            surf_extras.push(crate::render_scene::WorldSurfaceExtra {
                is_water,
                ..crate::render_scene::WorldSurfaceExtra::default()
            });
            surfaces.len() - 1
        });
        let out = &mut surfaces[slot];
        let ext = &mut surf_extras[slot];
        let mut remap: HashMap<u16, u32> = HashMap::new();
        for &i in ix {
            let new = *remap.entry(i).or_insert_with(|| {
                let o = (s.first + i as usize) * VERTEX_BYTES;
                let raw = &c.vertex_data[o..o + VERTEX_BYTES];
                ext.lmap_uvs
                    .push([decode_f32(c.be, &raw[28..32]), decode_f32(c.be, &raw[32..36])]);
                ext.layer_weights.push(0);
                let mut vx = vertex_at(raw, c.be);
                if let Some((origin, a)) = transform {
                    let p = vx.pos;
                    let n = vx.normal;
                    let t = vx.tangent;
                    vx.pos = std::array::from_fn(|k| origin[k] + p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k]);
                    vx.normal = std::array::from_fn(|k| n[0] * a[0][k] + n[1] * a[1][k] + n[2] * a[2][k]);
                    vx.tangent = std::array::from_fn(|k| t[0] * a[0][k] + t[1] * a[1][k] + t[2] * a[2][k]);
                }
                out.vertices.push(vx);
                out.vertices.len() as u32 - 1
            });
            out.indices.push(new);
        }
    };

    let static_end = c.static_surface_count.min(c.surfaces.len());
    for s in &c.surfaces[..static_end] {
        append_world_surf(s, None);
    }
    for bp in &c.brush_placements {
        let Some(bm) = c.brush_models.get(bp.model_idx) else { continue };
        if bm.surf_count == 0 {
            continue;
        }
        let start = bm.start_surf;
        let end = (start + bm.surf_count).min(c.surfaces.len());
        let Some(slice) = c.surfaces.get(start..end) else { continue };
        for s in slice {
            append_world_surf(s, Some((bp.origin, bp.axis)));
        }
    }
    let world_surfaces = surfaces.len();

    // Place GfxStaticModelDrawInsts, DynEntityDef xModels, and MapEnts named XModel entities.
    let mut by_name: HashMap<String, u32> = HashMap::new();
    for (&id, m) in &c.xmodels {
        by_name.entry(m.name.trim_start_matches(',').to_ascii_lowercase()).or_insert(id);
    }
    let mut all_insts: Vec<IwStaticInst> = c.instances;
    for ep in c.entity_placements {
        let clean = ep.model_name.trim_start_matches(',').to_ascii_lowercase();
        let model_id = (!clean.is_empty()).then(|| by_name.get(&clean).copied()).flatten().or_else(|| {
            ep.destructible_def
                .as_deref()
                .and_then(|d| c.destructibles.get(&d.to_ascii_lowercase()))
                .and_then(|&(pristine, model)| [pristine, model].into_iter().flatten().find(|id| c.xmodels.contains_key(id)))
        });
        let Some(model_id) = model_id else { continue };
        let mname = c.xmodels.get(&model_id).map(|m| m.name.trim_start_matches(',').to_ascii_lowercase()).unwrap_or_default();
        let dup = all_insts.iter().any(|inst| {
            let d2 = (0..3).map(|k| (inst.origin[k] - ep.origin[k]).powi(2)).sum::<f32>();
            d2 < 1.0 && c.xmodels.get(&inst.model_id).is_some_and(|m| m.name.trim_start_matches(',').to_ascii_lowercase() == mname)
        });
        if !dup {
            all_insts.push(IwStaticInst { model_id, origin: ep.origin, axis: ep.axis, scale: ep.scale });
        }
    }

    let mut by_static_mat: HashMap<String, usize> = HashMap::new();
    for inst in &all_insts {
        let Some(m) = c.xmodels.get(&inst.model_id) else { continue };
        let a = inst.axis;
        let place = |p: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|k| inst.origin[k] + inst.scale * (p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k]))
        };
        let turn = |p: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|k| p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k])
        };
        for s in &m.surfaces {
            let rmat = s.mat_id.and_then(|id| mats.get(&id));
            if rmat.is_some_and(|rm| rm.camera_hidden) {
                continue;
            }
            let raw_name = rmat.map_or("unknown", |rm| rm.name.as_str());
            if MaterialState::is_camera_hidden_material(raw_name, None) {
                continue;
            }
            let clean_name = raw_name.trim_start_matches(',').to_string();
            let slot = *by_static_mat.entry(clean_name.clone()).or_insert_with(|| {
                names.push(clean_name);
                textures.push(rmat.map(|rm| rm.tex.clone()).unwrap_or_default());
                states.push(rmat.and_then(|rm| rm.state));
                env.push(rmat.and_then(|rm| rm.env_parms));
                surfaces.push(Surface {
                    vertices: Vec::new(),
                    indices: Vec::new(),
                    rigid: Vec::new(),
                    blend_counts: [0; 4],
                    blend: Vec::new(),
                    header: [0; 84],
                });
                surf_extras.push(crate::render_scene::WorldSurfaceExtra::default());
                surfaces.len() - 1
            });
            let out = &mut surfaces[slot];
            let base = out.vertices.len() as u32;
            out.vertices.extend(s.vertices.iter().map(|v| Vertex {
                pos: place(v.pos),
                normal: turn(v.normal),
                tangent: turn(v.tangent),
                binormal_sign: v.binormal_sign,
                uv: v.uv,
                color: v.color,
            }));
            out.indices.extend(s.triangles.iter().flat_map(|t| t.map(|i| base + i as u32)));
        }
    }

    if surfaces.is_empty() {
        return None;
    }
    surf_extras.resize_with(surfaces.len(), crate::render_scene::WorldSurfaceExtra::default);
    let analytical_lights: Vec<MapLight> = c.lights.all().cloned().collect();
    Some(IwMapData {
        model: Model {
            name: c.world_name.unwrap_or_else(|| "map".into()),
            surfaces,
        },
        names,
        textures,
        states,
        env,
        lights: c.lights,
        world_surfaces,
        scene_extras: crate::render_scene::WorldSceneExtras {
            surfaces: surf_extras,
            analytical_lights,
            inline_images: Vec::new(),
        },
    })
}

fn map_of_schema(game: Game, zone: &ZoneImage) -> Option<IwMapData> {
    let mut c = Collector::default();
    let mut hook = |v: &SchemaView<'_, '_>, ty: &str, hdr: u32, id: u32| {
        let v = v as &dyn Wv;
        match ty {
            "GfxImage" => {
                if let Some(n) = image_name_of(v, hdr) {
                    c.images.insert(id, n);
                }
            }
            "Material" => {
                if let Some(p) = collect_material(v, hdr) {
                    c.materials.insert(id, p);
                }
            }
            "XModel" => {
                if let Some(m) = collect_xmodel(v, hdr, false) {
                    c.xmodels.insert(id, m);
                }
            }
            "MapEnts" => collect_map_ents(v, hdr, &mut c),
            "clipMap_t" => collect_dyn_ents(v, hdr, &mut c),
            "GfxWorld" => {
                if !c.world_seen {
                    collect_world(v, hdr, &mut c);
                }
            }
            "ComWorld" if !c.com_seen => {
                collect_com_lights(v, hdr, &mut c);
            }
            _ => {}
        }
    };
    schema_walk::walk_with(game, zone, Some(&mut hook));
    finish_data(c)
}

fn map_of_nx1(zone: &super::schema_walk::ZoneImage) -> Option<IwMapData> {
    let mut c = Collector {
        be: true,
        ..Collector::default()
    };
    let mut hook = |v: &SchemaView<'_, '_>, ty: &str, hdr: u32, id: u32| {
        let v = v as &dyn Wv;
        match ty {
            "GfxImage" => {
                if let Some(n) = image_name_of(v, hdr) {
                    c.images.insert(id, n);
                }
            }
            "Material" => {
                if let Some(p) = collect_material(v, hdr) {
                    c.materials.insert(id, p);
                }
            }
            "XModel" => {
                if let Some(m) = collect_xmodel(v, hdr, true) {
                    c.xmodels.insert(id, m);
                }
            }
            "MapEnts" => collect_map_ents(v, hdr, &mut c),
            "clipMap_t" => collect_dyn_ents(v, hdr, &mut c),
            "GfxWorld" => {
                if !c.world_seen {
                    collect_world(v, hdr, &mut c);
                }
            }
            "ComWorld" if !c.com_seen => {
                collect_com_lights(v, hdr, &mut c);
            }
            _ => {}
        }
    };
    nx1_walk::walk_with(nx1_walk::Game::Nx1, zone, Some(&mut hook));
    finish_data(c)
}

/// Opens a Call of Duty 4 (`game` [`Game::Iw3`]), Modern Warfare 2 ([`Game::Iw4`]) or Modern Warfare 3 ([`Game::Iw5`])
/// fastfile and returns its full [`IwMapData`] (world + brush submodels + static/entity models).
pub fn map_data_of_iw_file(game: Game, path: &std::path::Path) -> anyhow::Result<Option<IwMapData>> {
    let zone = ZoneImage::open_shared(game, path)?;
    let mut data = map_of_schema(game, &zone);
    if let Some(d) = data.as_mut() {
        d.scene_extras.inline_images = super::t6_world::decode_inline_zone_tex_images(game, path);
    }
    Ok(data)
}

/// Opens a Call of Duty 4 (`game` [`Game::Iw3`]) or Modern Warfare 3 ([`Game::Iw5`]) fastfile and
/// returns its map with the material names, their textures and the lights.
pub fn map_of_iw_file(
    game: Game,
    path: &std::path::Path,
) -> anyhow::Result<Option<(Model, Vec<String>, Vec<SurfaceTextures>, MapLights)>> {
    Ok(map_data_of_iw_file(game, path)?.map(|d| (d.model, d.names, d.textures, d.lights)))
}

/// Opens a Future Warfare (NX1, Xbox 360 development build) fastfile and returns its full [`IwMapData`].
pub fn map_data_of_nx1_file(path: &std::path::Path) -> anyhow::Result<Option<IwMapData>> {
    use anyhow::Context;
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = super::schema_walk::ZoneImage::open(super::schema_walk::Game::Nx1, &name, &bytes)
        .with_context(|| format!("opening {}", path.display()))?;
    Ok(map_of_nx1(&zone))
}

/// Opens a Future Warfare (NX1, Xbox 360 development build) fastfile and returns its map.
pub fn map_of_nx1_file(
    path: &std::path::Path,
) -> anyhow::Result<Option<(Model, Vec<String>, Vec<SurfaceTextures>, MapLights)>> {
    Ok(map_data_of_nx1_file(path)?.map(|d| (d.model, d.names, d.textures, d.lights)))
}
