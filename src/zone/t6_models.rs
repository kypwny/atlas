//! Black Ops II models read out of a zone with the schema walker: the decoded `XModel` (bones, LODs, surfaces), its
//! `XSurface` geometry (vertices, triangles, skin influences) and the materials the surfaces use.
//!
//! The walker (`schema_walk`) loads a zone with the loader's own rules and hands each asset to a hook as soon as it is
//! loaded; this file is that hook for `XModel`, `Material` and `GfxImage`, reading the structures through the schema's member
//! offsets. The layouts follow OpenAssetTools' Black Ops II headers (`XModel`, `XSurface`, `GfxPackedVertex`,
//! `DObjAnimMat`), the vertex decoding its `Pack` and T6 `Common` code (GPL-3.0, <https://github.com/Laupetin/OpenAssetTools>);
//! this is an independent implementation.
//!
//! Vertex format (32 bytes, `GfxPackedVertex`): position as three floats, the binormal sign, an RGBA colour, the texture
//! coordinates as two 16-bit floats (U in the low half, V in the high half), and the normal and tangent as 10:10:10 packed
//! vectors (each component a float whose top mantissa bits are stored, see [`unpack_unit_vec`]).
//!
//! Skinning: a surface's vertices come in two groups, in this order: first the rigid runs (`XRigidVertList`, each bound
//! entirely to one bone), then the vertices with 1, 2, 3 and 4 influences (`XSurfaceVertexInfo::vertCount`), whose words in
//! `vertsBlend` are the main bone, then (bone, weight) pairs for the others; the main bone takes the weight left over.
//! Bones are byte offsets into the 64-byte-per-bone skeleton matrix array, so the bone index is `offset / 64`; weights are
//! `u16 / 65535`.

use super::schema_walk::{Game, View, WalkReport, ZoneImage, walk_with};
use crate::modelindex::MaterialState;
use anyhow::Result;
use std::collections::HashMap;

/// One material as the models use it: its name and the images it samples.
#[derive(Clone, Debug, Default)]
pub struct T6Material {
    pub name: String,
    /// (texture semantic, image name) of every texture of the material.
    pub textures: Vec<(u8, String)>,
    pub color: Option<String>,
    pub normal: Option<String>,
    pub spec: Option<String>,
    pub detail: Option<String>,
    pub gloss: Option<String>,
    pub emissive: Option<String>,
    pub camo: Option<String>,
    pub extra: Vec<(u8, String)>,
    pub techset: Option<String>,
    /// The archive (IPAK) key of each image by its name: the image's `hash` member.
    pub image_hashes: HashMap<String, u32>,
    /// Blend, alpha-test, cull and depth state decoded from `stateBitsTable`.
    pub state: Option<MaterialState>,
    /// `envMapParms` constant (`[fresnel_min, fresnel_max, fresnel_exp, ?]`) when present.
    pub env_map_parms: Option<[f32; 4]>,
    /// `colorTint` / `Tint` constant (`[r, g, b, a]`) when present.
    pub color_tint: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct T6Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 3],
    pub binormal_sign: f32,
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

/// A run of vertices bound to one bone (`XRigidVertList`).
#[derive(Clone, Copy, Debug, Default)]
pub struct T6Rigid {
    pub bone_offset: u16,
    pub vert_count: u16,
    pub tri_offset: u16,
    pub tri_count: u16,
}

#[derive(Clone, Debug, Default)]
pub struct T6Surface {
    pub flags: u16,
    pub tile_mode: i8,
    pub base_vert_index: u16,
    pub vertices: Vec<T6Vertex>,
    /// Triangles as stored (indices into this surface's vertices).
    pub triangles: Vec<[u16; 3]>,
    pub rigid: Vec<T6Rigid>,
    /// Vertices with 1, 2, 3 and 4 influences.
    pub blend_counts: [u16; 4],
    /// The raw blend words.
    pub blend: Vec<u16>,
}

impl T6Surface {
    /// Bone influences of each vertex as (bone, weight), weights summing to 1; empty for a vertex nothing binds.
    pub fn skin_weights(&self) -> Vec<Vec<(u32, f32)>> {
        let mut out: Vec<Vec<(u32, f32)>> = Vec::with_capacity(self.vertices.len());
        for r in &self.rigid {
            for _ in 0..r.vert_count {
                out.push(vec![((r.bone_offset / 64) as u32, 1.0)]);
            }
        }
        let mut w = 0usize;
        for extra in 0..4usize {
            for _ in 0..self.blend_counts[extra] {
                let word = |k: usize| self.blend.get(w + k).copied().unwrap_or(0);
                let main = (word(0) / 64) as u32;
                let mut list = Vec::with_capacity(extra + 1);
                let mut left = 1.0f32;
                for k in 0..extra {
                    let (bone, weight) = ((word(1 + 2 * k) / 64) as u32, word(2 + 2 * k) as f32 / 65535.0);
                    list.push((bone, weight));
                    left -= weight;
                }
                list.insert(0, (main, left.max(0.0)));
                out.push(list);
                w += 2 * extra + 1;
            }
        }
        out.resize(self.vertices.len(), Vec::new());
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct T6Bone {
    pub name: String,
    /// -1 for a root bone.
    pub parent: i32,
    /// Position and rotation (x, y, z, w) relative to the parent.
    pub local: ([f32; 3], [f32; 4]),
    /// The same in model space (`DObjAnimMat`).
    pub global: ([f32; 3], [f32; 4]),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct T6Lod {
    pub dist: f32,
    /// First surface of the LOD in [`T6Model::surfaces`] (also the index of its first material handle) and their count.
    pub surf_index: u16,
    pub num_surfs: u16,
}

#[derive(Clone, Debug, Default)]
pub struct T6Model {
    pub name: String,
    pub num_root_bones: u8,
    pub bones: Vec<T6Bone>,
    pub lods: Vec<T6Lod>,
    /// Every surface of every LOD.
    pub surfaces: Vec<T6Surface>,
    /// The material of each surface (same indexing as `surfaces`); `None` when the link could not be followed.
    pub materials: Vec<Option<T6Material>>,
    pub radius: f32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub flags: u32,
}

impl T6Model {
    /// Surfaces of a LOD with their indices.
    pub fn lod_surfaces(&self, lod: usize) -> &[T6Surface] {
        match self.lods.get(lod) {
            Some(l) => self.surfaces.get(l.surf_index as usize..(l.surf_index as usize + l.num_surfs as usize).min(self.surfaces.len())).unwrap_or(&[]),
            None => &[],
        }
    }

    pub fn lod_triangle_count(&self, lod: usize) -> usize {
        self.lod_surfaces(lod).iter().map(|s| s.triangles.len()).sum()
    }
}

/// What reading a zone's models gives.
#[derive(Debug, Default)]
pub struct T6Models {
    pub models: Vec<T6Model>,
    pub materials: usize,
    /// The map's geometry, when asked for and the zone has a `GfxWorld` (see `t6_world`).
    pub world: Option<super::t6_world::T6World>,
    /// The map's lights (the Com world's primary lights, the GfxWorld's hero lights), when the world was asked for.
    pub lights: super::world::MapLights,
}

/// A 16-bit float as the game stores texture coordinates.
pub fn half_to_f32(half: u16) -> f32 {
    if half == 0 {
        return 0.0;
    }
    let h = half as u32;
    let bits = ((h << 16) & 0x8000_0000) | (((((h << 14) & 0x0FFF_C000).wrapping_sub(!(h << 14) & 0x1000_0000)) ^ 0x8000_0000) >> 1);
    f32::from_bits(bits)
}

/// A 10:10:10 packed unit vector (normals, tangents): each 10-bit field is a signed offset to the mantissa of a float near 3.0.
pub fn unpack_unit_vec(v: u32) -> [f32; 3] {
    let c = |shift: u32| {
        let x = (v >> shift) & 0x3FF;
        let bits = x.wrapping_sub(2 * (x & 0x200)).wrapping_add(0x4040_0000);
        (f32::from_bits(bits) - 3.0) * 8208.0312
    };
    [c(0), c(10), c(20)]
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-6 { [v[0] / l, v[1] / l, v[2] / l] } else { v }
}

/// Member offsets the decoding needs, looked up once in the schema.
struct Offsets {
    xmodel: [u32; 22],
    surf: [u32; 12],
    mat: [u32; 8],
}

const XM: [&str; 22] = [
    "name", "numBones", "numRootBones", "numsurfs", "boneNames", "parentList", "quats", "trans", "baseMat", "surfs", "materialHandles", "lodInfo", "numLods", "radius", "mins", "maxs", "flags", "partClassification", "collLod", "boneInfo", "himipInvSqRadii", "memUsage",
];
const XS: [&str; 12] = ["tileMode", "vertListCount", "flags", "vertCount", "triCount", "baseVertIndex", "triIndices", "vertInfo", "verts0", "vertList", "partBits", "vb0"];
const MT: [&str; 8] = ["info", "textureCount", "textureTable", "stateBitsCount", "constantCount", "stateBitsEntry", "stateBitsTable", "constantTable"];

impl Offsets {
    fn new(v: &View<'_, '_>) -> Option<Offsets> {
        let get = |s: &str, names: &[&str]| -> Option<Vec<u32>> { names.iter().map(|n| v.member(s, n)).collect() };
        let a = get("XModel", &XM)?;
        let b = get("XSurface", &XS)?;
        let c = get("Material", &MT)?;
        Some(Offsets { xmodel: a.try_into().ok()?, surf: b.try_into().ok()?, mat: c.try_into().ok()? })
    }
}

/// Reads the models of a zone (all of them, with every LOD).
pub fn read_models(zone: &ZoneImage) -> (T6Models, WalkReport) {
    read_zone(zone, true, false)
}

/// Reads the models and/or the map geometry of a zone.
pub fn read_zone(zone: &ZoneImage, want_models: bool, want_world: bool) -> (T6Models, WalkReport) {
    read_zone_with(zone, want_models, want_world, false)
}

/// Like [`read_zone`]; with `want_static` the map's placed static models, `MapEnts` entity models,
/// `DestructibleDef`s, and `DynEntityDef`s are decoded too and kept in `T6World::models` and `T6World::instances`.
pub fn read_zone_with(zone: &ZoneImage, want_models: bool, want_world: bool, want_static: bool) -> (T6Models, WalkReport) {
    let want_world = want_world || want_static;
    let decode_models = want_models || want_static;
    let mut model_ids: HashMap<u32, usize> = HashMap::new();
    let mut decoded: Vec<T6Model> = Vec::new();
    let mut materials: HashMap<u32, T6Material> = HashMap::new();
    let mut images: HashMap<u32, (String, u32)> = HashMap::new();
    let mut out = T6Models::default();
    let mut offs: Option<Offsets> = None;
    let mut brush_placements: Vec<super::t6_world::T6BrushPlacement> = Vec::new();
    let mut entity_placements: Vec<super::t6_world::T6EntityPlacement> = Vec::new();
    let mut dyn_instances: Vec<super::t6_world::T6StaticInstance> = Vec::new();
    let mut dyn_brushes: Vec<super::t6_world::T6BrushPlacement> = Vec::new();
    let mut destructible_models: HashMap<String, (Option<u32>, Option<u32>)> = HashMap::new();
    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        if !matches!(ty, "XModel" | "Material" | "GfxImage")
            && !(want_world && matches!(ty, "GfxWorld" | "ComWorld" | "MapEnts"))
            && !(want_static && matches!(ty, "DestructibleDef" | "clipMap_t"))
        {
            return;
        }
        if ty == "MapEnts" {
            if let Some(p) = v.member("MapEnts", "entityString").and_then(|o| v.ptr(hdr + o)) {
                if let Some(s) = v.cstr(p) {
                    (brush_placements, entity_placements) = super::t6_world::parse_map_entities(&s);
                }
            }
            return;
        }
        if ty == "DestructibleDef" {
            if let Some(name) = v.member("DestructibleDef", "name").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)) {
                let pristine = v.member("DestructibleDef", "pristineModel").and_then(|o| v.asset_id_at_slot(hdr + o));
                let model = v.member("DestructibleDef", "model").and_then(|o| v.asset_id_at_slot(hdr + o));
                destructible_models.insert(name.to_ascii_lowercase(), (pristine, model));
            }
            return;
        }
        if ty == "clipMap_t" {
            if let (Some(cnt_off), Some(list_off), Some(stride), Some(ty_off), Some(pose_off), Some(q_off), Some(o_off), Some(xm_off), Some(bm_off)) = (
                v.member("clipMap_t", "dynEntCount"),
                v.member("clipMap_t", "dynEntDefList"),
                v.struct_size("DynEntityDef"),
                v.member("DynEntityDef", "type"),
                v.member("DynEntityDef", "pose"),
                v.member("GfxPlacement", "quat"),
                v.member("GfxPlacement", "origin"),
                v.member("DynEntityDef", "xModel"),
                v.member("DynEntityDef", "brushModel"),
            ) {
                for list_idx in 0..2u32 {
                    let cnt = v.u16(hdr + cnt_off + 2 * list_idx).unwrap_or(0) as u32;
                    let ptr = v.ptr(hdr + list_off + 4 * list_idx).unwrap_or(0);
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
                        let axis = super::t6_world::quat_to_axis([q0, q1, q2, q3]);
                        let origin = [ox, oy, oz];
                        if let Some(xid) = v.asset_id_at_slot(at + xm_off) {
                            dyn_instances.push(super::t6_world::T6StaticInstance {
                                model: 0,
                                origin,
                                axis,
                                scale: 1.0,
                                id: xid,
                            });
                        } else if let Some(bm) = v.u16(at + bm_off).filter(|&b| b > 0) {
                            dyn_brushes.push(super::t6_world::T6BrushPlacement {
                                model_idx: bm as usize,
                                origin,
                                axis,
                            });
                        }
                    }
                }
            }
            return;
        }
        if ty == "ComWorld" {
            super::t6_world::read_com_lights(v, hdr, &mut out.lights);
            return;
        }
        if ty == "GfxImage" {
            if let Some(off) = v.member("GfxImage", "name") {
                if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                    let hash = v.member("GfxImage", "hash").and_then(|o| v.u32(hdr + o)).unwrap_or(0);
                    images.insert(id, (n, hash));
                }
            }
            return;
        }
        if offs.is_none() {
            offs = Offsets::new(v);
        }
        let Some(o) = offs.as_ref() else { return };
        if ty == "XModel" && !decode_models {
            return;
        }
        if ty == "Material" {
            if let Some(m) = read_material(v, o, hdr, &images) {
                materials.insert(id, m);
            }
        } else if ty == "GfxWorld" {
            if out.world.is_none() {
                out.world = super::t6_world::read_world(v, hdr, &materials, want_static);
                super::t6_world::read_hero_lights(v, hdr, &mut out.lights);
            }
        } else if decode_models {
            if let Some(m) = read_model(v, o, hdr, &materials) {
                model_ids.insert(id, decoded.len());
                decoded.push(m);
            }
        }
    };
    let report = walk_with(Game::T6, zone, Some(&mut hook));
    out.materials = materials.len();
    if let Some(w) = out.world.as_mut() {
        w.instances.extend(dyn_instances);
        w.resolve_static_models(&model_ids, &decoded);
        brush_placements.extend(dyn_brushes);
        w.brush_placements = brush_placements;
        if want_static {
            w.resolve_entity_placements(entity_placements, &model_ids, &decoded, &destructible_models);
        }
    }
    if want_models {
        out.models = decoded;
    }
    (out, report)
}

/// Decodes only the `XModel` assets whose lowercase name (without leading `,`) is in `wanted`.
pub(crate) fn read_named_models(zone: &ZoneImage, wanted: &std::collections::HashSet<String>) -> Vec<T6Model> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut materials: HashMap<u32, T6Material> = HashMap::new();
    let mut images: HashMap<u32, (String, u32)> = HashMap::new();
    let mut offs: Option<Offsets> = None;
    let mut found = Vec::new();
    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        match ty {
            "GfxImage" => {
                if let Some(off) = v.member("GfxImage", "name") {
                    if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                        let hash = v.member("GfxImage", "hash").and_then(|o| v.u32(hdr + o)).unwrap_or(0);
                        images.insert(id, (n, hash));
                    }
                }
            }
            "Material" => {
                if offs.is_none() {
                    offs = Offsets::new(v);
                }
                if let Some(o) = offs.as_ref() {
                    if let Some(m) = read_material(v, o, hdr, &images) {
                        materials.insert(id, m);
                    }
                }
            }
            "XModel" => {
                if offs.is_none() {
                    offs = Offsets::new(v);
                }
                let Some(o) = offs.as_ref() else { return };
                let Some(name) = v.ptr(hdr + o.xmodel[0]).and_then(|p| v.cstr(p)) else { return };
                if name.starts_with(',') {
                    return;
                }
                if wanted.contains(&name.to_ascii_lowercase()) {
                    if let Some(m) = read_model(v, o, hdr, &materials) {
                        found.push(m);
                    }
                }
            }
            _ => {}
        }
    };
    let _ = walk_with(Game::T6, zone, Some(&mut hook));
    found
}

/// Opens a Black Ops II fastfile and reads its models.
pub fn read_models_file(path: &std::path::Path) -> Result<(T6Models, WalkReport)> {
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    Ok(read_models(&zone))
}

fn read_material(v: &View<'_, '_>, o: &Offsets, hdr: u32, images: &HashMap<u32, (String, u32)>) -> Option<T6Material> {
    // MaterialInfo starts with the name (+0), sortKey at +9
    let name = v.cstr(v.ptr(hdr + o.mat[0])?)?;
    let count = v.u8(hdr + o.mat[1])? as u32;
    let table = v.ptr(hdr + o.mat[2])?;
    let mut m = T6Material { name, ..Default::default() };

    // Decode T6 GfxStateBitsLoadBitsStructured for the lit (slots 4/5/6), unlit (2) or emissive (3) technique.
    let sb_count = v.u8(hdr + o.mat[3]).unwrap_or(0) as usize;
    let sb_table = v.ptr(hdr + o.mat[6]).unwrap_or(0);
    if sb_count > 0 && sb_table != 0 {
        let sb_stride = v.struct_size("GfxStateBits").unwrap_or(20);
        let sort_key = v.u8(hdr + o.mat[0] + v.member("MaterialInfo", "sortKey").unwrap_or(9)).unwrap_or(0);
        let entries_base = hdr + o.mat[5];
        let picked = [4usize, 5, 6, 2, 3]
            .into_iter()
            .chain(0..36)
            .find_map(|slot| {
                let idx = v.u8(entries_base + slot as u32)? as usize;
                (idx != 255 && idx < sb_count).then_some((slot, idx))
            });
        if let Some((slot, idx)) = picked {
            let at = sb_table + idx as u32 * sb_stride;
            if let (Some(b0), Some(b1)) = (v.u32(at), v.u32(at + 4)) {
                let alpha_test = if (b0 >> 11) & 1 != 0 {
                    0
                } else if (b0 >> 12) & 1 != 0 {
                    3
                } else {
                    1
                };
                m.state = Some(MaterialState {
                    sort_key,
                    src: (b0 & 15) as u8,
                    dst: ((b0 >> 4) & 15) as u8,
                    op: ((b0 >> 8) & 7) as u8,
                    alpha_test,
                    cull: ((b0 >> 14) & 3) as u8,
                    depth_write: (b1 & 1) != 0,
                    polygon_offset: ((b1 >> 4) & 3) != 0,
                    technique: slot as u8,
                });
            }
        }
    }

    // Decode useful MaterialConstantDef literals (colorTint, envMapParms, ReflectionAmount).
    let c_count = v.u8(hdr + o.mat[4]).unwrap_or(0) as u32;
    let c_table = v.ptr(hdr + o.mat[7]).unwrap_or(0);
    if c_count > 0 && c_count <= 64 && c_table != 0 {
        let c_stride = v.struct_size("MaterialConstantDef").unwrap_or(32);
        let name_off = v.member("MaterialConstantDef", "name").unwrap_or(4);
        let lit_off = v.member("MaterialConstantDef", "literal").unwrap_or(16);
        for i in 0..c_count {
            let at = c_table + i * c_stride;
            if let Some(raw) = v.bytes(at + name_off, 12) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let cname = &raw[..end];
                let read_vec4 = || -> Option<[f32; 4]> {
                    Some([v.f32(at + lit_off)?, v.f32(at + lit_off + 4)?, v.f32(at + lit_off + 8)?, v.f32(at + lit_off + 12)?])
                };
                if cname == b"envMapParms" {
                    m.env_map_parms = read_vec4();
                } else if cname == b"colorTint" || cname == b"Tint" {
                    if m.color_tint.is_none() {
                        m.color_tint = read_vec4();
                    }
                } else if (cname == b"ReflectionAm" || cname == b"Reflection_A") && m.env_map_parms.is_none() {
                    if let Some(val) = read_vec4() {
                        let r = val[0].clamp(0.02, 0.9);
                        m.env_map_parms = Some([r * 0.2, r, 3.0, 1.0]);
                    }
                }
            }
        }
    }

    if table == 0 {
        return Some(m);
    }
    // MaterialTextureDef: nameHash, nameStart, nameEnd, samplerState (2), semantic, isMatureContent, pad, image
    let stride = v.struct_size("MaterialTextureDef").unwrap_or(16);
    let (n_start, n_end, sem, img) = (v.member("MaterialTextureDef", "nameStart")?, v.member("MaterialTextureDef", "nameEnd")?, v.member("MaterialTextureDef", "semantic")?, v.member("MaterialTextureDef", "image")?);
    let mut defs: Vec<(u8, u8, u8, String)> = Vec::new();
    for i in 0..count {
        let d = table + i * stride;
        let Some(id) = v.asset_id_at_slot(d + img) else { continue };
        let Some((image, hash)) = images.get(&id) else { continue };
        m.image_hashes.insert(image.clone(), *hash);
        defs.push((v.u8(d + sem)?, v.u8(d + n_start)?.to_ascii_lowercase(), v.u8(d + n_end)?.to_ascii_lowercase(), image.clone()));
    }
    // the same choice OpenAssetTools makes between several candidates
    let pick = |want: &dyn Fn(u8) -> bool, prefer: &[(u8, u8)]| -> Option<String> {
        let c: Vec<&(u8, u8, u8, String)> = defs.iter().filter(|d| want(d.0)).collect();
        if c.len() <= 1 {
            return c.first().map(|d| d.3.clone());
        }
        for &(a, b) in prefer {
            if let Some(d) = c.iter().find(|d| d.1 == a && d.2 == b) {
                return Some(d.3.clone());
            }
        }
        Some(c[0].3.clone())
    };
    m.color = pick(&|s| s == 2 || (0xC..=0x1B).contains(&s), &[(b'c', b'p'), (b'r', b'k'), (b'd', b'p')]);
    m.normal = pick(&|s| s == 5, &[(b'n', b'p')]);
    m.spec = pick(&|s| s == 8, &[(b's', b'p')]);
    m.detail = pick(&|s| s == 3, &[(b'd', b'p')]);
    m.gloss = pick(&|s| s == 6, &[(b'g', b'p')]);
    m.emissive = pick(&|s| s == 7, &[(b'e', b'p')]);
    m.camo = pick(&|s| s == 0x20 || s == 0x21, &[]);
    if let Some(ts_off) = v.member("Material", "techniqueSet") {
        if let Some(ts_ptr) = v.ptr(hdr + ts_off).filter(|&p| p != 0) {
            m.techset = v.ptr(ts_ptr).and_then(|p| v.cstr(p));
        }
    }
    m.extra = defs
        .iter()
        .filter(|d| !matches!(d.0, 2 | 3 | 5 | 6 | 7 | 8 | 0x20 | 0x21) && !(0xC..=0x1B).contains(&d.0))
        .map(|d| (d.0, d.3.clone()))
        .collect();
    m.textures = defs.into_iter().map(|d| (d.0, d.3)).collect();
    Some(m)
}

/// Converts a [`T6Model`] into the unified [`super::iw_assets::ExtractedModel`].
pub fn to_extracted_model(m: &T6Model, zone: &str) -> super::iw_assets::ExtractedModel {
    use super::iw_assets::{ExtractedLod, ExtractedModel};
    use crate::export::{ExportBone, ExportMaterial, Part};
    let mut out = ExtractedModel {
        name: m.name.clone(),
        zone: zone.to_string(),
        bones: m.bones.iter().map(|b| ExportBone { name: b.name.clone(), parent: b.parent, local: b.local, global: b.global }).collect(),
        ..Default::default()
    };
    let mut mat_map: HashMap<String, usize> = HashMap::new();
    for (lod_idx, l) in m.lods.iter().enumerate() {
        let mut parts = Vec::new();
        for (k, s) in m.lod_surfaces(lod_idx).iter().enumerate() {
            if s.vertices.is_empty() || s.triangles.is_empty() {
                continue;
            }
            let abs = l.surf_index as usize + k;
            let mat = m.materials.get(abs).and_then(|x| x.as_ref());
            let mname = mat.map(|x| x.name.trim_start_matches(',').to_string()).unwrap_or_else(|| format!("material_{abs}"));
            let slot = *mat_map.entry(mname.clone()).or_insert_with(|| {
                let em = match mat {
                    Some(x) => ExportMaterial {
                        name: mname.clone(),
                        textures: crate::modelindex::SurfaceTextures {
                            color: x.color.clone(),
                            normal: x.normal.clone(),
                            spec: x.spec.clone(),
                            detail: x.detail.clone(),
                            gloss: x.gloss.clone(),
                            emissive: x.emissive.clone(),
                            camo: x.camo.clone(),
                            extra: x.extra.clone(),
                            ..Default::default()
                        },
                        state: x.state,
                        techset: x.techset.clone(),
                        constants: Vec::new(),
                    },
                    None => ExportMaterial { name: mname.clone(), ..Default::default() },
                };
                out.materials.push(em);
                out.materials.len() - 1
            });
            let nverts = s.vertices.len() as u32;
            let weights = s.skin_weights();
            parts.push(Part {
                name: format!("{}_{k}", m.name),
                positions: s.vertices.iter().map(|vx| vx.pos).collect(),
                normals: s.vertices.iter().map(|vx| vx.normal).collect(),
                uvs: s.vertices.iter().map(|vx| vx.uv).collect(),
                uvs1: Vec::new(),
                colors: s.vertices.iter().map(|vx| vx.color).collect(),
                weights: weights.into_iter().map(|w| if w.is_empty() { vec![(0, 1.0)] } else { w }).collect(),
                faces: s.triangles.iter().map(|t| [t[0] as u32, t[1] as u32, t[2] as u32]).filter(|t| t.iter().all(|&i| i < nverts)).collect(),
                material: slot,
            });
        }
        out.lods.push(ExtractedLod { dist: l.dist, parts });
    }
    out
}

/// Extracts Black Ops II weapons (`WeaponVariantDef` + `WeaponDef`) from a zone file into [`super::iw_assets::WeaponBundle`].
pub fn read_weapons(path: &std::path::Path) -> Result<Vec<super::iw_assets::WeaponBundle>> {
    use super::iw_assets::{WeaponBundle, WeaponSlotAnim, weap_anim_slot_name};
    let zone_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    let mut weapons = Vec::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut material_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();

    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        match ty {
            "XModel" => {
                if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                    model_names.insert(id, n);
                }
            }
            "Material" => {
                if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                    material_names.insert(id, n);
                }
            }
            "FxEffectDef" => {
                if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                    effect_names.insert(id, n);
                }
            }
            "WeaponVariantDef" => {
                let Some(name) = v.member("WeaponVariantDef", "szInternalName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)) else {
                    return;
                };
                if name.is_empty() {
                    return;
                }
                let display_name = v
                    .member("WeaponVariantDef", "szDisplayName")
                    .and_then(|o| v.ptr(hdr + o))
                    .and_then(|p| v.cstr(p))
                    .unwrap_or_default();
                let mut b = WeaponBundle {
                    name,
                    display_name,
                    zone: zone_name.clone(),
                    game: "t6".to_string(),
                    ..Default::default()
                };
                let strings = v.script_strings();
                let read_model_slot = |slot: u32| -> Option<String> {
                    if let Some(aid) = v.asset_id_at_slot(slot) {
                        if let Some(n) = model_names.get(&aid) {
                            return Some(n.trim_start_matches(',').to_string());
                        }
                    }
                    v.ptr(slot).filter(|&p| p != 0).and_then(|p| v.ptr(p)).and_then(|np| v.cstr(np)).map(|s| s.trim_start_matches(',').to_string())
                };
                if let Some(arr) = v.member("WeaponVariantDef", "szXAnims").and_then(|o| v.ptr(hdr + o)).filter(|&p| p != 0) {
                    for i in 0..88u32 {
                        if let Some(aname) = v.ptr(arr + 4 * i).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                            b.anims.push(WeaponSlotAnim { slot: weap_anim_slot_name(i as usize), anim_name: aname });
                        }
                    }
                }
                if let Some(arr) = v.member("WeaponVariantDef", "hideTags").and_then(|o| v.ptr(hdr + o)).filter(|&p| p != 0) {
                    for i in 0..32u32 {
                        let Some(idx) = v.u16(arr + 2 * i) else { break };
                        if idx != 0 {
                            if let Some(t) = strings.get(idx as usize).filter(|s| !s.is_empty()) {
                                if !b.hide_tags.contains(t) {
                                    b.hide_tags.push(t.clone());
                                }
                            }
                        }
                    }
                }
                for (field, role) in [("attachViewModel", "attachViewModel"), ("attachWorldModel", "attachWorldModel")] {
                    if let Some(arr) = v.member("WeaponVariantDef", field).and_then(|o| v.ptr(hdr + o)).filter(|&p| p != 0) {
                        for i in 0..8u32 {
                            if let Some(mn) = read_model_slot(arr + 4 * i) {
                                if !mn.is_empty() && !b.extra_models.iter().any(|(_, m)| m == &mn) {
                                    b.extra_models.push((role.to_string(), mn));
                                }
                            }
                        }
                    }
                }
                if let Some(wd) = v.member("WeaponVariantDef", "weapDef").and_then(|o| v.ptr(hdr + o)).filter(|&p| p != 0) {
                    if let Some(arr) = v.member("WeaponDef", "gunXModel").and_then(|o| v.ptr(wd + o)).filter(|&p| p != 0) {
                        for i in 0..16u32 {
                            if let Some(mn) = read_model_slot(arr + 4 * i) {
                                if !mn.is_empty() && !b.viewmodels.contains(&mn) {
                                    b.viewmodels.push(mn);
                                }
                            }
                        }
                    }
                    if let Some(arr) = v.member("WeaponDef", "worldModel").and_then(|o| v.ptr(wd + o)).filter(|&p| p != 0) {
                        for i in 0..16u32 {
                            if let Some(mn) = read_model_slot(arr + 4 * i) {
                                if !mn.is_empty() && !b.worldmodels.contains(&mn) {
                                    b.worldmodels.push(mn);
                                }
                            }
                        }
                    }
                    if let Some(hm_off) = v.member("WeaponDef", "handXModel") {
                        b.hand_model = read_model_slot(wd + hm_off).filter(|s| !s.is_empty());
                    }
                    if let (Some(k_off), Some(v_off)) = (v.member("WeaponDef", "notetrackSoundMapKeys"), v.member("WeaponDef", "notetrackSoundMapValues")) {
                        let k_arr = v.ptr(wd + k_off).unwrap_or(0);
                        let v_arr = v.ptr(wd + v_off).unwrap_or(0);
                        if k_arr != 0 && v_arr != 0 {
                            for i in 0..24u32 {
                                let (Some(ki), Some(vi)) = (v.u16(k_arr + 2 * i), v.u16(v_arr + 2 * i)) else { break };
                                if ki != 0 && vi != 0 {
                                    if let (Some(k), Some(val)) = (strings.get(ki as usize), strings.get(vi as usize)) {
                                        if !k.is_empty() && !val.is_empty() {
                                            b.notetrack_sounds.push((k.clone(), val.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for field in ["fireSound", "fireSoundPlayer", "reloadSound", "reloadSoundPlayer", "reloadEmptySound", "reloadEmptySoundPlayer", "raiseSound", "firstRaiseSound", "putawaySound"] {
                        if let Some(off) = v.member("WeaponDef", field) {
                            if let Some(s) = v.ptr(wd + off).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                                b.sound_aliases.push((field.to_string(), s));
                            }
                        }
                    }
                    for field in ["viewFlashEffect", "worldFlashEffect", "viewShellEjectEffect", "worldShellEjectEffect"] {
                        if let Some(off) = v.member("WeaponDef", field) {
                            if let Some(aid) = v.asset_id_at_slot(wd + off) {
                                if let Some(fx) = effect_names.get(&aid) {
                                    b.effects.push((field.to_string(), fx.clone()));
                                }
                            }
                        }
                    }
                }
                weapons.push(b);
            }
            _ => {}
        }
    };
    let _ = walk_with(Game::T6, &zone, Some(&mut hook));
    Ok(weapons)
}

/// Collects every `GfxImage` `(hash -> name)` mapping across Black Ops II (`.ff`) zones under `root`,
/// serving unchanged zones directly from on-disk [`crate::zone_cache::T6ImageNameCache`] and walking
/// uncached zones in parallel with cooperative cancellation and live progress reporting.
pub fn collect_image_names(root: &std::path::Path) -> HashMap<u32, String> {
    collect_image_names_cancellable(root, None, None)
}

/// Cancellable, progress-reporting, disk-cached implementation of [`collect_image_names`].
pub fn collect_image_names_cancellable(
    root: &std::path::Path,
    progress: Option<&crate::source::Progress>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> HashMap<u32, String> {
    use crate::ifs_cache::fingerprint;
    use crate::zone::fastfile::{self, Family};
    use crate::zone_cache::{T6ImageNameCache, cache_file, zone_key};
    use std::sync::atomic::Ordering;

    let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    if is_cancelled() {
        return HashMap::new();
    }

    let cpath = cache_file("zone-t6img", root);
    let prev = cpath.as_deref().map(T6ImageNameCache::load).unwrap_or_default();

    // Localized BO2 sub-zones (`en_*`, `ja_*`, etc.) hold string tables and audio banks, never GfxImage hashes.
    let skip_localized = |p: &std::path::Path| -> bool {
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { return false };
        let lower = stem.to_ascii_lowercase();
        const LOCALE_PFX: &[&str] = &[
            "en_", "ja_", "fr_", "de_", "es_", "it_", "ru_", "pl_", "pt_", "ko_", "zh_",
        ];
        LOCALE_PFX.iter().any(|pfx| lower.starts_with(pfx))
    };

    let candidates: Vec<std::path::PathBuf> = crate::zone::export::survey_files_loose(root)
        .into_iter()
        .filter(|p| !skip_localized(p))
        .filter(|p| {
            fastfile::peek(p).is_ok_and(|pk| {
                !pk.big_endian && pk.family == Family::Treyarch && pk.version == fastfile::VERSION_BO2
            })
        })
        .collect();

    if let Some(prog) = progress {
        prog.total.fetch_add(candidates.len(), Ordering::Relaxed);
    }

    let mut next_cache = T6ImageNameCache::default();
    let mut out: HashMap<u32, String> = HashMap::new();
    let mut to_walk: Vec<(std::path::PathBuf, String, Option<crate::ifs_cache::Fingerprint>)> = Vec::new();

    for path in candidates {
        if is_cancelled() {
            return HashMap::new();
        }
        let zkey = zone_key(root, &path);
        let fp = fingerprint(&path);
        if let Some(fp_val) = fp
            && let Some((cached_fp, items)) = prev.zones.get(&zkey)
            && *cached_fp == fp_val
        {
            for (h, n) in items {
                out.entry(*h).or_insert_with(|| n.clone());
            }
            next_cache.zones.insert(zkey, (fp_val, items.clone()));
            if let Some(prog) = progress {
                prog.done.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            to_walk.push((path, zkey, fp));
        }
    }

    if !to_walk.is_empty() && !is_cancelled() {
        let threads = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(4)
            .clamp(2, 8);
        let chunk_sz = to_walk.len().div_ceil(threads).max(1);
        let walked: Vec<Vec<(String, Option<crate::ifs_cache::Fingerprint>, Vec<(u32, String)>)>> =
            std::thread::scope(|s| {
                let handles: Vec<_> = to_walk
                    .chunks(chunk_sz)
                    .map(|chunk| {
                        s.spawn(move || {
                            let mut raw_buf = Vec::new();
                            let mut local = Vec::with_capacity(chunk.len());
                            for (path, zkey, fp) in chunk {
                                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                                    break;
                                }
                                let mut pairs: Vec<(u32, String)> = Vec::new();
                                if let Ok(zone) = ZoneImage::open_uncached_buf(Game::T6, path, &mut raw_buf) {
                                    let mut seen_local = std::collections::HashSet::new();
                                    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
                                        if ty != "GfxImage" {
                                            return;
                                        }
                                        let (Some(noff), Some(hoff)) =
                                            (v.member("GfxImage", "name"), v.member("GfxImage", "hash"))
                                        else {
                                            return;
                                        };
                                        let Some(hash) = v.u32(hdr + hoff).filter(|&h| h != 0) else {
                                            return;
                                        };
                                        let Some(name) = v.ptr(hdr + noff).and_then(|p| v.cstr(p)) else {
                                            return;
                                        };
                                        let clean = name.trim_start_matches(',').to_ascii_lowercase();
                                        if !clean.is_empty() && seen_local.insert(hash) {
                                            pairs.push((hash, clean));
                                        }
                                    };
                                    let _ = walk_with(Game::T6, &zone, Some(&mut hook));
                                }
                                if let Some(prog) = progress {
                                    prog.done.fetch_add(1, Ordering::Relaxed);
                                }
                                local.push((zkey.clone(), *fp, pairs));
                            }
                            local
                        })
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });

        let mut dirty = false;
        for (zkey, fp, pairs) in walked.into_iter().flatten() {
            for (h, n) in &pairs {
                out.entry(*h).or_insert_with(|| n.clone());
            }
            if let Some(fp_val) = fp {
                next_cache.zones.insert(zkey, (fp_val, pairs));
                dirty = true;
            }
        }
        if dirty && !is_cancelled() && let Some(cp) = cpath.as_deref() {
            let _ = next_cache.save(cp);
        }
    }

    out
}

/// Reads both Black Ops II `WeaponVariantDef` bundles and `SndBank` sound aliases from `path` in a
/// single `ZoneImage::open_uncached` + `walk_with` pass (halving T6 weapon-porter scan work).
pub fn read_weapons_and_sounds(
    path: &std::path::Path,
) -> Result<(
    Vec<crate::zone::iw_assets::WeaponBundle>,
    Vec<crate::zone::iw_assets::SoundAliasDef>,
)> {
    let zone = ZoneImage::open_uncached(Game::T6, path)?;
    let zname = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut anim_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();
    let mut weapons: Vec<crate::zone::iw_assets::WeaponBundle> = Vec::new();
    let mut aliases: Vec<crate::zone::iw_assets::SoundAliasDef> = Vec::new();

    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| match ty {
        "XModel" => {
            if let Some(name) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                model_names.insert(id, name.trim_start_matches(',').to_string());
            }
        }
        "XAnimParts" => {
            if let Some(noff) = v.member("XAnimParts", "name")
                && let Some(name) = v.ptr(hdr + noff).and_then(|p| v.cstr(p))
            {
                anim_names.insert(id, name.trim_start_matches(',').to_string());
            }
        }
        "FxEffectDef" => {
            if let Some(noff) = v.member("FxEffectDef", "name")
                && let Some(name) = v.ptr(hdr + noff).and_then(|p| v.cstr(p))
            {
                effect_names.insert(id, name.trim_start_matches(',').to_string());
            }
        }
        "WeaponVariantDef" => {
            let Some(noff) = v.member("WeaponVariantDef", "szInternalName") else { return };
            let Some(name) = v.ptr(hdr + noff).and_then(|p| v.cstr(p)) else { return };
            let name = name.trim_start_matches(',').to_string();
            if name.is_empty() {
                return;
            }
            let display_name = v
                .member("WeaponVariantDef", "szDisplayName")
                .and_then(|off| v.ptr(hdr + off))
                .and_then(|p| v.cstr(p))
                .unwrap_or_default();
            let wd = v
                .member("WeaponVariantDef", "weapDef")
                .and_then(|off| v.ptr(hdr + off))
                .unwrap_or(0);
            let record = v
                .struct_size("WeaponDef")
                .filter(|_| wd != 0)
                .and_then(|sz| v.bytes(wd, sz as usize))
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            let mut b = crate::zone::iw_assets::WeaponBundle {
                name,
                display_name,
                zone: zname.clone(),
                game: "t6".into(),
                record,
                ..Default::default()
            };
            if let Some(aoff) = v.member("WeaponVariantDef", "szXAnims")
                && let Some(arr) = v.ptr(hdr + aoff)
                && arr != 0
            {
                for slot in 0..88u32 {
                    if let Some(p) = v.ptr(arr + 4 * slot)
                        && let Some(an) = v
                            .cstr(p)
                            .map(|s| s.trim_start_matches(',').to_string())
                            .filter(|s| !s.is_empty())
                        && !b.anims.iter().any(|x| x.anim_name == an)
                    {
                        b.anims.push(crate::zone::iw_assets::WeaponSlotAnim {
                            slot: crate::zone::iw_assets::weap_anim_slot_name(slot as usize),
                            anim_name: an,
                        });
                    } else if let Some(aid) = v.asset_id_at_slot(arr + 4 * slot)
                        && let Some(an) = anim_names.get(&aid)
                        && !an.is_empty()
                        && !b.anims.iter().any(|x| x.anim_name == *an)
                    {
                        b.anims.push(crate::zone::iw_assets::WeaponSlotAnim {
                            slot: crate::zone::iw_assets::weap_anim_slot_name(slot as usize),
                            anim_name: an.clone(),
                        });
                    }
                }
            }
            if let Some(hoff) = v.member("WeaponVariantDef", "hideTags")
                && let Some(arr) = v.ptr(hdr + hoff)
                && arr != 0
            {
                let strings = v.script_strings();
                for i in 0..32u32 {
                    if let Some(idx) = v.u16(arr + 2 * i)
                        && idx != 0
                        && let Some(tag) = strings.get(idx as usize).filter(|s| !s.is_empty())
                    {
                        b.hide_tags.push(tag.clone());
                    }
                }
            }
            if wd != 0 {
                let push_models = |arr_ptr: u32, count: u32, out: &mut Vec<String>| {
                    if arr_ptr == 0 {
                        return;
                    }
                    for i in 0..count {
                        if let Some(mid) = v.asset_id_at_slot(arr_ptr + 4 * i)
                            && let Some(mn) = model_names.get(&mid)
                            && !mn.is_empty()
                            && !out.contains(mn)
                        {
                            out.push(mn.clone());
                        }
                    }
                };
                if let Some(goff) = v.member("WeaponDef", "gunXModel")
                    && let Some(arr) = v.ptr(wd + goff)
                {
                    push_models(arr, 16, &mut b.viewmodels);
                }
                if let Some(woff) = v.member("WeaponDef", "worldModel")
                    && let Some(arr) = v.ptr(wd + woff)
                {
                    push_models(arr, 16, &mut b.worldmodels);
                }
                if let Some(hoff) = v.member("WeaponDef", "handXModel")
                    && let Some(mid) = v.asset_id_at_slot(wd + hoff)
                    && let Some(mn) = model_names.get(&mid)
                {
                    b.hand_model = Some(mn.clone());
                }
                for (field, label) in [
                    ("worldClipModel", "world_clip"),
                    ("rocketModel", "rocket"),
                    ("knifeModel", "knife"),
                    ("worldKnifeModel", "world_knife"),
                ] {
                    if let Some(off) = v.member("WeaponDef", field)
                        && let Some(mid) = v.asset_id_at_slot(wd + off)
                        && let Some(mn) = model_names.get(&mid)
                        && !mn.is_empty()
                    {
                        b.extra_models.push((label.to_string(), mn.clone()));
                    }
                }
                if let (Some(koff), Some(moff)) = (
                    v.member("WeaponDef", "notetrackSoundMapKeys"),
                    v.member("WeaponDef", "notetrackSoundMapValues"),
                ) {
                    let strings = v.script_strings();
                    let k_arr = v.ptr(wd + koff).unwrap_or(0);
                    let v_arr = v.ptr(wd + moff).unwrap_or(0);
                    if k_arr != 0 && v_arr != 0 {
                        for i in 0..24u32 {
                            let (Some(ki), Some(vi)) = (v.u16(k_arr + 2 * i), v.u16(v_arr + 2 * i))
                            else {
                                break;
                            };
                            if ki != 0
                                && vi != 0
                                && let (Some(k), Some(val)) =
                                    (strings.get(ki as usize), strings.get(vi as usize))
                                && !k.is_empty()
                                && !val.is_empty()
                            {
                                b.notetrack_sounds.push((k.clone(), val.clone()));
                            }
                        }
                    }
                }
                for field in [
                    "fireSound",
                    "fireSoundPlayer",
                    "reloadSound",
                    "reloadSoundPlayer",
                    "reloadEmptySound",
                    "reloadEmptySoundPlayer",
                    "raiseSound",
                    "firstRaiseSound",
                    "putawaySound",
                ] {
                    if let Some(off) = v.member("WeaponDef", field)
                        && let Some(s) = v
                            .ptr(wd + off)
                            .and_then(|p| v.cstr(p))
                            .filter(|s| !s.is_empty())
                    {
                        b.sound_aliases.push((field.to_string(), s));
                    }
                }
                for field in [
                    "viewFlashEffect",
                    "worldFlashEffect",
                    "viewShellEjectEffect",
                    "worldShellEjectEffect",
                ] {
                    if let Some(off) = v.member("WeaponDef", field)
                        && let Some(aid) = v.asset_id_at_slot(wd + off)
                        && let Some(fx) = effect_names.get(&aid)
                    {
                        b.effects.push((field.to_string(), fx.clone()));
                    }
                }
            }
            weapons.push(b);
        }
        "SndBank" => {
            let (Some(ac_off), Some(al_off), Some(list_sz), Some(alias_sz)) = (
                v.member("SndBank", "aliasCount"),
                v.member("SndBank", "alias"),
                v.struct_size("SndAliasList"),
                v.struct_size("SndAlias"),
            ) else {
                return;
            };
            let list_count = v.u32(hdr + ac_off).unwrap_or(0).min(100_000);
            let list_ptr = v.ptr(hdr + al_off).unwrap_or(0);
            if list_count == 0 || list_ptr == 0 {
                return;
            }
            let l_name_off = v.member("SndAliasList", "name").unwrap_or(0);
            let l_head_off = v.member("SndAliasList", "head").unwrap_or(8);
            let l_cnt_off = v.member("SndAliasList", "count").unwrap_or(12);
            let a_name_off = v.member("SndAlias", "name").unwrap_or(0);
            let a_sec_off = v.member("SndAlias", "secondaryName").unwrap_or(12);
            let a_aid_off = v.member("SndAlias", "assetId").unwrap_or(16);
            let a_file_off = v.member("SndAlias", "assetFileName").unwrap_or(20);
            let a_flags_off = v.member("SndAlias", "flags").unwrap_or(24);
            let a_vmin_off = v.member("SndAlias", "volMin").unwrap_or(60);
            let a_vmax_off = v.member("SndAlias", "volMax").unwrap_or(62);
            let a_pmin_off = v.member("SndAlias", "pitchMin").unwrap_or(64);
            let a_pmax_off = v.member("SndAlias", "pitchMax").unwrap_or(66);
            let a_dmin_off = v.member("SndAlias", "distMin").unwrap_or(68);
            let a_dmax_off = v.member("SndAlias", "distMax").unwrap_or(70);
            for i in 0..list_count {
                let l = list_ptr + i * list_sz;
                let list_name = v.ptr(l + l_name_off).and_then(|p| v.cstr(p)).unwrap_or_default();
                let head = v.ptr(l + l_head_off).unwrap_or(0);
                let cnt = v.u32(l + l_cnt_off).unwrap_or(0).min(64);
                if head == 0 {
                    continue;
                }
                for k in 0..cnt {
                    let a = head + k * alias_sz;
                    let alias_name = v
                        .ptr(a + a_name_off)
                        .and_then(|p| v.cstr(p))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| list_name.clone());
                    if alias_name.is_empty() {
                        continue;
                    }
                    let file_name = v.ptr(a + a_file_off).and_then(|p| v.cstr(p)).unwrap_or_default();
                    let asset_id = v.u32(a + a_aid_off).unwrap_or(0);
                    let flags = v.u32(a + a_flags_off).unwrap_or(0);
                    let to_unit = |w: u16| f32::from(w) / 65535.0;
                    aliases.push(crate::zone::iw_assets::SoundAliasDef {
                        alias_name,
                        sound_file: if !file_name.is_empty() {
                            file_name
                        } else if asset_id != 0 {
                            format!("stream_{asset_id:08x}")
                        } else {
                            String::new()
                        },
                        is_streamed: (flags & 0x2) != 0,
                        vol_min: v.u16(a + a_vmin_off).map(to_unit).unwrap_or(1.0),
                        vol_max: v.u16(a + a_vmax_off).map(to_unit).unwrap_or(1.0),
                        pitch_min: v
                            .u16(a + a_pmin_off)
                            .map(|w| f32::from(w) / 32768.0)
                            .unwrap_or(1.0),
                        pitch_max: v
                            .u16(a + a_pmax_off)
                            .map(|w| f32::from(w) / 32768.0)
                            .unwrap_or(1.0),
                        dist_min: v.u16(a + a_dmin_off).map(f32::from).unwrap_or(100.0),
                        dist_max: v.u16(a + a_dmax_off).map(f32::from).unwrap_or(1000.0),
                        looping: (flags & 1) != 0,
                        secondary_alias: v
                            .ptr(a + a_sec_off)
                            .and_then(|p| v.cstr(p))
                            .filter(|s| !s.is_empty()),
                        zone: zname.clone(),
                    });
                }
            }
        }
        _ => {}
    };
    let _ = walk_with(Game::T6, &zone, Some(&mut hook));
    Ok((weapons, aliases))
}

/// Reads Black Ops II `SndBank` assets from a single zone, returning:
/// - `asset_id -> human name` (preferring `assetFileName`, then alias name) for `.sabs` bank naming
/// - [`crate::zone::iw_assets::SoundAliasDef`] rows for the Weapon Porter / sound alias catalog.
pub fn read_sound_bank_info(path: &std::path::Path) -> Result<(HashMap<u32, String>, Vec<crate::zone::iw_assets::SoundAliasDef>)> {
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut by_id: HashMap<u32, String> = HashMap::new();
    let mut aliases: Vec<crate::zone::iw_assets::SoundAliasDef> = Vec::new();
    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        if ty != "SndBank" {
            return;
        }
        let (Some(ac_off), Some(al_off), Some(list_sz), Some(alias_sz)) = (
            v.member("SndBank", "aliasCount"),
            v.member("SndBank", "alias"),
            v.struct_size("SndAliasList"),
            v.struct_size("SndAlias"),
        ) else {
            return;
        };
        let list_count = v.u32(hdr + ac_off).unwrap_or(0).min(100_000);
        let list_ptr = v.ptr(hdr + al_off).unwrap_or(0);
        if list_count == 0 || list_ptr == 0 {
            return;
        }
        let l_name_off = v.member("SndAliasList", "name").unwrap_or(0);
        let l_head_off = v.member("SndAliasList", "head").unwrap_or(8);
        let l_cnt_off = v.member("SndAliasList", "count").unwrap_or(12);
        let a_name_off = v.member("SndAlias", "name").unwrap_or(0);
        let a_id_off = v.member("SndAlias", "id").unwrap_or(4);
        let a_sec_off = v.member("SndAlias", "secondaryName").unwrap_or(12);
        let a_aid_off = v.member("SndAlias", "assetId").unwrap_or(16);
        let a_file_off = v.member("SndAlias", "assetFileName").unwrap_or(20);
        let a_flags_off = v.member("SndAlias", "flags").unwrap_or(24);
        let a_vmin_off = v.member("SndAlias", "volMin").unwrap_or(60);
        let a_vmax_off = v.member("SndAlias", "volMax").unwrap_or(62);
        let a_pmin_off = v.member("SndAlias", "pitchMin").unwrap_or(64);
        let a_pmax_off = v.member("SndAlias", "pitchMax").unwrap_or(66);
        let a_dmin_off = v.member("SndAlias", "distMin").unwrap_or(68);
        let a_dmax_off = v.member("SndAlias", "distMax").unwrap_or(70);

        for i in 0..list_count {
            let l = list_ptr + i * list_sz;
            let list_name = v.ptr(l + l_name_off).and_then(|p| v.cstr(p)).unwrap_or_default();
            let head = v.ptr(l + l_head_off).unwrap_or(0);
            let cnt = v.u32(l + l_cnt_off).unwrap_or(0).min(64);
            if head == 0 {
                continue;
            }
            for k in 0..cnt {
                let a = head + k * alias_sz;
                let alias_name = v.ptr(a + a_name_off).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()).unwrap_or_else(|| list_name.clone());
                let file_name = v.ptr(a + a_file_off).and_then(|p| v.cstr(p)).unwrap_or_default();
                let asset_id = v.u32(a + a_aid_off).unwrap_or(0);
                let alias_id = v.u32(a + a_id_off).unwrap_or(0);
                let best_label = if !file_name.is_empty() {
                    file_name.clone()
                } else {
                    alias_name.clone()
                };
                if asset_id != 0 && !best_label.is_empty() {
                    by_id.entry(asset_id).or_insert_with(|| best_label.clone());
                }
                if alias_id != 0 && !alias_name.is_empty() {
                    by_id.entry(alias_id).or_insert_with(|| alias_name.clone());
                }
                if !alias_name.is_empty() {
                    let flags = v.u32(a + a_flags_off).unwrap_or(0);
                    let to_unit = |w: u16| w as f32 / 65535.0;
                    aliases.push(crate::zone::iw_assets::SoundAliasDef {
                        alias_name,
                        sound_file: if !file_name.is_empty() { file_name } else if asset_id != 0 { format!("stream_{asset_id:08x}") } else { String::new() },
                        is_streamed: (flags & 0x2) != 0,
                        vol_min: v.u16(a + a_vmin_off).map(to_unit).unwrap_or(1.0),
                        vol_max: v.u16(a + a_vmax_off).map(to_unit).unwrap_or(1.0),
                        pitch_min: v.u16(a + a_pmin_off).map(|w| w as f32 / 32768.0).unwrap_or(1.0),
                        pitch_max: v.u16(a + a_pmax_off).map(|w| w as f32 / 32768.0).unwrap_or(1.0),
                        dist_min: v.u16(a + a_dmin_off).map(f32::from).unwrap_or(100.0),
                        dist_max: v.u16(a + a_dmax_off).map(f32::from).unwrap_or(1000.0),
                        looping: (flags & 1) != 0,
                        secondary_alias: v.ptr(a + a_sec_off).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
                        zone: zname.clone(),
                    });
                }
            }
        }
    };
    let _ = walk_with(Game::T6, &zone, Some(&mut hook));
    Ok((by_id, aliases))
}

/// Collects `assetId -> name` mappings from every Black Ops II `SndBank` asset under `root`.
pub fn collect_sound_bank_names(root: &std::path::Path) -> HashMap<u32, String> {
    use crate::zone::fastfile::{self, Family};
    let mut out = HashMap::new();
    for path in crate::zone::export::survey_files(root) {
        let Ok(p) = fastfile::peek(&path) else { continue };
        if p.big_endian || p.family != Family::Treyarch || p.version != fastfile::VERSION_BO2 {
            continue;
        }
        if let Ok((map, _)) = read_sound_bank_info(&path) {
            for (k, v) in map {
                out.entry(k).or_insert(v);
            }
        }
    }
    out
}

fn read_model(v: &View<'_, '_>, o: &Offsets, hdr: u32, materials: &HashMap<u32, T6Material>) -> Option<T6Model> {
    let x = |i: usize| hdr + o.xmodel[i];
    let name = v.cstr(v.ptr(x(0))?)?;
    let (num_bones, num_roots, num_surfs) = (v.u8(x(1))? as usize, v.u8(x(2))? as usize, v.u8(x(3))? as usize);
    let strings = v.script_strings();
    let mut model = T6Model { name, num_root_bones: num_roots as u8, ..Default::default() };
    model.radius = v.f32(x(13))?;
    model.mins = [v.f32(x(14))?, v.f32(x(14) + 4)?, v.f32(x(14) + 8)?];
    model.maxs = [v.f32(x(15))?, v.f32(x(15) + 4)?, v.f32(x(15) + 8)?];
    model.flags = v.u32(x(16))?;

    // skeleton
    let (names, parents, quats, trans, base) = (v.ptr(x(4))?, v.ptr(x(5))?, v.ptr(x(6))?, v.ptr(x(7))?, v.ptr(x(8))?);
    if num_bones > 0 && names != 0 && base != 0 {
        for b in 0..num_bones {
            let sidx = v.u16(names + 2 * b as u32)? as usize;
            let bone_name = strings.get(sidx).cloned().unwrap_or_else(|| "INVALID_BONE_NAME".to_string());
            let root = b < num_roots;
            let parent = if root || parents == 0 {
                -1
            } else {
                let p = b as i32 - v.u8(parents + (b - num_roots) as u32)? as i32;
                if p >= 0 && (p as usize) < num_bones { p } else { -1 }
            };
            let m = base + 32 * b as u32;
            let global = ([v.f32(m + 16)?, v.f32(m + 20)?, v.f32(m + 24)?], [v.f32(m)?, v.f32(m + 4)?, v.f32(m + 8)?, v.f32(m + 12)?]);
            let local = if root || quats == 0 || trans == 0 {
                ([0.0; 3], [0.0, 0.0, 0.0, 1.0])
            } else {
                let k = (b - num_roots) as u32;
                let q = |c: u32| v.u16(quats + 8 * k + 2 * c).map(|w| w as i16 as f32 / 32767.0);
                ([v.f32(trans + 12 * k)?, v.f32(trans + 12 * k + 4)?, v.f32(trans + 12 * k + 8)?], [q(0)?, q(1)?, q(2)?, q(3)?])
            };
            model.bones.push(T6Bone { name: bone_name, parent, local, global });
        }
    }

    // LODs: four records of dist, numsurfs, surfIndex, partBits[5]
    let num_lods = (v.u16(x(12))? as usize).min(4);
    let lod_base = x(11);
    for l in 0..num_lods {
        let r = lod_base + 28 * l as u32;
        model.lods.push(T6Lod { dist: v.f32(r)?, num_surfs: v.u16(r + 4)?, surf_index: v.u16(r + 6)? });
    }

    // surfaces and the materials they use
    let surfs = v.ptr(x(9))?;
    let handles = v.ptr(x(10))?;
    let ssz = v.struct_size("XSurface")?;
    for i in 0..num_surfs as u32 {
        model.materials.push(if handles == 0 { None } else { v.asset_id_at_slot(handles + 4 * i).and_then(|id| materials.get(&id)).cloned() });
        if surfs == 0 {
            continue;
        }
        model.surfaces.push(read_surface(v, o, surfs + i * ssz)?);
    }
    Some(model)
}

fn read_surface(v: &View<'_, '_>, o: &Offsets, s: u32) -> Option<T6Surface> {
    let f = |i: usize| s + o.surf[i];
    let mut out = T6Surface { tile_mode: v.u8(f(0))? as i8, flags: v.u16(f(2))?, base_vert_index: v.u16(f(5))?, ..Default::default() };
    let (rigid_count, vert_count, tri_count) = (v.u8(f(1))? as usize, v.u16(f(3))? as usize, v.u16(f(4))? as usize);
    // XSurfaceVertexInfo: vertCount[4] (i16), vertsBlend, tensionData
    let info = f(7);
    for k in 0..4 {
        out.blend_counts[k] = v.u16(info + 2 * k as u32)?;
    }
    let blend_words: usize = (0..4).map(|k| out.blend_counts[k] as usize * (2 * k + 1)).sum();
    let blend_ptr = v.ptr(info + v.member("XSurfaceVertexInfo", "vertsBlend")?)?;
    if blend_words > 0 && blend_ptr != 0 {
        out.blend = v.bytes(blend_ptr, blend_words * 2)?.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
    }
    let verts = v.ptr(f(8))?;
    if vert_count > 0 && verts != 0 {
        let stride = v.struct_size("GfxPackedVertex")? as usize;
        let bytes = v.bytes(verts, vert_count * stride)?;
        for b in bytes.chunks_exact(stride) {
            let fl = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
            let u = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
            let tc = u(20);
            out.vertices.push(T6Vertex {
                pos: [fl(0), fl(4), fl(8)],
                binormal_sign: fl(12),
                color: b[16..20].try_into().unwrap(),
                uv: [half_to_f32((tc & 0xFFFF) as u16), half_to_f32((tc >> 16) as u16)],
                normal: normalized(unpack_unit_vec(u(24))),
                tangent: normalized(unpack_unit_vec(u(28))),
            });
        }
    }
    let tris = v.ptr(f(6))?;
    if tri_count > 0 && tris != 0 {
        out.triangles = v.bytes(tris, tri_count * 6)?.chunks_exact(6).map(|t| [u16::from_le_bytes([t[0], t[1]]), u16::from_le_bytes([t[2], t[3]]), u16::from_le_bytes([t[4], t[5]])]).collect();
    }
    let list = v.ptr(f(9))?;
    if rigid_count > 0 && list != 0 {
        let stride = v.struct_size("XRigidVertList")? as usize;
        out.rigid = v
            .bytes(list, rigid_count * stride)?
            .chunks_exact(stride)
            .map(|r| T6Rigid { bone_offset: u16::from_le_bytes([r[0], r[1]]), vert_count: u16::from_le_bytes([r[2], r[3]]), tri_offset: u16::from_le_bytes([r[4], r[5]]), tri_count: u16::from_le_bytes([r[6], r[7]]) })
            .collect();
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_match_ieee_for_ordinary_numbers() {
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0xC000), -2.0);
        assert_eq!(half_to_f32(0x3800), 0.5);
        assert_eq!(half_to_f32(0), 0.0);
    }

    #[test]
    fn packed_unit_vectors_decode_to_unit_length() {
        // the packer's inverse: (v - -24624.0939334638) * 0.0001218318939208984 as a float, low ten bits
        let pack = |v: [f32; 3]| {
            let p = |c: f32| (((c + 24624.0939334638) * 0.000_121_831_89f32).to_bits()) & 0x3FF;
            p(v[0]) | p(v[1]) << 10 | p(v[2]) << 20
        };
        for v in [[0.0f32, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.577, 0.577, -0.577]] {
            let d = unpack_unit_vec(pack(v));
            for k in 0..3 {
                assert!((d[k] - v[k]).abs() < 0.01, "{v:?} -> {d:?}");
            }
        }
    }
}
