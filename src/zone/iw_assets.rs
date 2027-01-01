//! Unified schema-walker extraction for Infinity Ward zones (`iw3` / CoD4, `iw4` / MW2, `iw5` / MW3)
//! and shared asset types (`ExtractedModel`, `ExtractedAnim`, `SoundAliasDef`, `WeaponBundle`) used across
//! IW3, IW4, IW5, T6, and CoDOL.

use super::schema_walk::{Game, View, ZoneImage, walk_with};
use crate::anim::{Animation, RawAnim, RawDelta};
use crate::export::{ExportBone, ExportMaterial, ExportModel, Part};
use crate::model::{Model, Surface, decode_vertices};
use crate::modelindex::{MaterialState, SEMANTIC_COLOR, SEMANTIC_DETAIL, SEMANTIC_NORMAL, SEMANTIC_SPECULAR, SurfaceTextures};
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

/// Canonical IW/Treyarch weapon animation slot names (`szXAnims`).
pub const WEAP_ANIM_SLOTS: &[&str] = &[
    "WEAP_ANIM_ROOT",
    "WEAP_ANIM_IDLE",
    "WEAP_ANIM_EMPTY_IDLE",
    "WEAP_ANIM_FIRE",
    "WEAP_ANIM_HOLD_FIRE",
    "WEAP_ANIM_LASTSHOT",
    "WEAP_ANIM_RECHAMBER",
    "WEAP_ANIM_MELEE",
    "WEAP_ANIM_MELEE_CHARGE",
    "WEAP_ANIM_RELOAD",
    "WEAP_ANIM_RELOAD_EMPTY",
    "WEAP_ANIM_RELOAD_START",
    "WEAP_ANIM_RELOAD_END",
    "WEAP_ANIM_RAISE",
    "WEAP_ANIM_FIRST_RAISE",
    "WEAP_ANIM_BREACH_RAISE",
    "WEAP_ANIM_DROP",
    "WEAP_ANIM_RAISE_FROM_PRONE",
    "WEAP_ANIM_DROP_TO_PRONE",
    "WEAP_ANIM_ALT_RAISE",
    "WEAP_ANIM_ALT_DROP",
    "WEAP_ANIM_QUICK_RAISE",
    "WEAP_ANIM_QUICK_DROP",
    "WEAP_ANIM_EMPTY_RAISE",
    "WEAP_ANIM_EMPTY_DROP",
    "WEAP_ANIM_SPRINT_IN",
    "WEAP_ANIM_SPRINT_LOOP",
    "WEAP_ANIM_SPRINT_OUT",
    "WEAP_ANIM_STUNNED_START",
    "WEAP_ANIM_STUNNED_LOOP",
    "WEAP_ANIM_STUNNED_END",
    "WEAP_ANIM_DETONATE",
    "WEAP_ANIM_NIGHTVISION_WEAR",
    "WEAP_ANIM_NIGHTVISION_REMOVE",
    "WEAP_ANIM_ADS_FIRE",
    "WEAP_ANIM_ADS_LASTSHOT",
    "WEAP_ANIM_ADS_RECHAMBER",
    "WEAP_ANIM_ADS_UP",
    "WEAP_ANIM_ADS_DOWN",
    "WEAP_ANIM_INSPECT",
];

pub fn weap_anim_slot_name(idx: usize) -> String {
    WEAP_ANIM_SLOTS.get(idx).map(|s| (*s).to_string()).unwrap_or_else(|| format!("WEAP_ANIM_{idx}"))
}

/// Verified Call of Duty Online 3.19 (v461) 62-slot weapon animation table (`weapAnimFiles_t`).
/// Unlike IW4/MW2 (which has 40 slots with melee at 7..8 and reload at 9..12), CoDOL 3.19 inserts
/// `HOLD_FIRE_LOOP` / `HOLD_FIRE_CANCEL` before `LASTSHOT` and expands reload/dive/inspect slots.
pub const CODOL_WEAP_ANIM_SLOTS: &[&str] = &[
    "WEAP_ANIM_ROOT",               // 0
    "WEAP_ANIM_IDLE",               // 1
    "WEAP_ANIM_EMPTY_IDLE",         // 2
    "WEAP_ANIM_FIRE",               // 3
    "WEAP_ANIM_HOLD_FIRE",          // 4
    "WEAP_ANIM_HOLD_FIRE_LOOP",     // 5
    "WEAP_ANIM_HOLD_FIRE_CANCEL",   // 6
    "WEAP_ANIM_LASTSHOT",           // 7
    "WEAP_ANIM_RECHAMBER",          // 8
    "WEAP_ANIM_MELEE",              // 9
    "WEAP_ANIM_MELEE_CHARGE",       // 10
    "WEAP_ANIM_RELOAD",             // 11
    "WEAP_ANIM_RELOAD_RIGHT",       // 12
    "WEAP_ANIM_RELOAD_EMPTY",       // 13
    "WEAP_ANIM_RELOAD_EMPTY_RIGHT", // 14
    "WEAP_ANIM_RELOAD_START",       // 15
    "WEAP_ANIM_RELOAD_END",         // 16
    "WEAP_ANIM_RAISE",              // 17
    "WEAP_ANIM_FIRST_RAISE",        // 18
    "WEAP_ANIM_BREACH_RAISE",       // 19
    "WEAP_ANIM_DROP",               // 20
    "WEAP_ANIM_ALT_RAISE",          // 21
    "WEAP_ANIM_ALT_RAISE_EMPTY",    // 22
    "WEAP_ANIM_ALT_DROP",           // 23
    "WEAP_ANIM_QUICK_RAISE",        // 24
    "WEAP_ANIM_QUICK_DROP",         // 25
    "WEAP_ANIM_EMPTY_RAISE",        // 26
    "WEAP_ANIM_EMPTY_DROP",         // 27
    "WEAP_ANIM_SPRINT_IN",          // 28
    "WEAP_ANIM_SPRINT_LOOP",        // 29
    "WEAP_ANIM_SPRINT_OUT",         // 30
    "WEAP_ANIM_EMPTY_SPRINT_IN",    // 31
    "WEAP_ANIM_EMPTY_SPRINT_LOOP",  // 32
    "WEAP_ANIM_EMPTY_SPRINT_OUT",   // 33
    "WEAP_ANIM_STUNNED_START",      // 34
    "WEAP_ANIM_STUNNED_LOOP",       // 35
    "WEAP_ANIM_STUNNED_END",        // 36
    "WEAP_ANIM_DETONATE",           // 37
    "WEAP_ANIM_NIGHTVISION_WEAR",   // 38
    "WEAP_ANIM_NIGHTVISION_REMOVE", // 39
    "WEAP_ANIM_ADS_FIRE",           // 40
    "WEAP_ANIM_ADS_LASTSHOT",       // 41
    "WEAP_ANIM_ADS_RECHAMBER",      // 42
    "WEAP_ANIM_DIVE_IN",            // 43
    "WEAP_ANIM_DIVE_LOOP",          // 44
    "WEAP_ANIM_DIVE_OUT",           // 45
    "WEAP_ANIM_EMPTY_DIVE_IN",      // 46
    "WEAP_ANIM_EMPTY_DIVE_LOOP",    // 47
    "WEAP_ANIM_EMPTY_DIVE_OUT",     // 48
    "WEAP_ANIM_49",                 // 49
    "WEAP_ANIM_50",                 // 50
    "WEAP_ANIM_51",                 // 51
    "WEAP_ANIM_INSPECT",            // 52
    "WEAP_ANIM_SPECIAL_FIRE_1",     // 53
    "WEAP_ANIM_SPECIAL_FIRE_2",     // 54
    "WEAP_ANIM_55",                 // 55
    "WEAP_ANIM_ADS_UP",             // 56
    "WEAP_ANIM_ADS_DOWN",           // 57
];

pub fn codol_weap_anim_slot_name(idx: usize) -> String {
    CODOL_WEAP_ANIM_SLOTS.get(idx).map(|s| (*s).to_string()).unwrap_or_else(|| format!("WEAP_ANIM_{idx}"))
}

#[derive(Clone, Debug, Default)]
pub struct ExtractedLod {
    pub dist: f32,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Default)]
pub struct ExtractedModel {
    pub name: String,
    pub zone: String,
    pub bones: Vec<ExportBone>,
    pub lods: Vec<ExtractedLod>,
    pub materials: Vec<ExportMaterial>,
}

impl ExtractedModel {
    pub fn to_export_model(&self, lod: usize) -> ExportModel {
        let parts = self.lods.get(lod).or_else(|| self.lods.first()).map(|l| l.parts.clone()).unwrap_or_default();
        ExportModel {
            name: self.name.clone(),
            parts,
            materials: self.materials.clone(),
            bones: self.bones.clone(),
        }
    }

    /// Converts one LOD into a GPU-viewer [`Model`] plus per-surface textures and render states.
    pub fn to_viewer_model(&self, lod: usize) -> (Model, Vec<SurfaceTextures>, Vec<Option<MaterialState>>) {
        let parts = self.lods.get(lod).or_else(|| self.lods.first()).map(|l| l.parts.as_slice()).unwrap_or(&[]);
        let mut surfaces = Vec::with_capacity(parts.len());
        let mut textures = Vec::with_capacity(parts.len());
        let mut states = Vec::with_capacity(parts.len());
        for p in parts {
            let vertices = (0..p.positions.len())
                .map(|i| crate::model::Vertex {
                    pos: p.positions[i],
                    normal: p.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]),
                    tangent: [1.0, 0.0, 0.0],
                    binormal_sign: 1.0,
                    uv: p.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                    color: p.colors.get(i).copied().unwrap_or([255, 255, 255, 255]),
                })
                .collect();
            let indices = p.faces.iter().flat_map(|f| [f[0], f[1], f[2]]).collect();
            surfaces.push(Surface {
                vertices,
                indices,
                rigid: Vec::new(),
                blend_counts: [0; 4],
                blend: Vec::new(),
                header: [0; 84],
            });
            let mat = self.materials.get(p.material);
            textures.push(mat.map(|m| m.textures.clone()).unwrap_or_default());
            states.push(mat.and_then(|m| m.state));
        }
        (Model { name: self.name.clone(), surfaces }, textures, states)
    }
}

#[derive(Clone, Debug)]
pub struct ExtractedAnim {
    pub name: String,
    pub zone: String,
    pub bone_count: usize,
    pub anim: std::result::Result<Animation, String>,
}

#[derive(Clone, Debug, Default)]
pub struct SoundAliasDef {
    pub alias_name: String,
    pub sound_file: String,
    pub is_streamed: bool,
    pub vol_min: f32,
    pub vol_max: f32,
    pub pitch_min: f32,
    pub pitch_max: f32,
    pub dist_min: f32,
    pub dist_max: f32,
    pub looping: bool,
    pub secondary_alias: Option<String>,
    pub zone: String,
}

#[derive(Clone, Debug, Default)]
pub struct WeaponSlotAnim {
    pub slot: String,
    pub anim_name: String,
}

/// A modular weapon attachment/part resolved from CoDOL 3.19 recipe tables
/// (`mp/coweapitems/<group>.csv` + `mp/coweapitemswea.csv`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeaponPartAttachment {
    pub item: String,
    pub group: String,
    pub viewmodel: String,
    pub worldmodel: String,
    pub tag: String,
    pub is_default: bool,
}

/// A CoDOL 3.19 detail-map camo / skin entry from `mp/coweapmodels/<weapon>.csv`
/// (e.g. `ak47rainbow_mp` -> camoId `170`, `weapon_detail_170`, `detailScale = [2.0, 1.0]`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponDetailCamo {
    pub camo_id: String,
    pub label: String,
    pub detail_image: String,
    pub detail_scale: [f32; 2],
    pub is_default: bool,
}

/// Compact cross-zone CoDOL 3.19 modular weapon recipe tables extracted from `common_marketplace_lite*.ff`
/// and `common_mp.ff` (`mp/coweapitemswea.csv`, `mp/coweapmodels/*.csv`, `mp/coweapitems/*.csv`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CodolWeaponRecipes {
    /// `(weapon, parent_weapon, default_items: [(group, item)])` from `mp/coweapitemswea.csv`.
    pub defaults: Vec<(String, String, Vec<(String, String)>)>,
    /// `(weapon, item, camo_id)` from `mp/coweapitems/cam.csv`.
    pub camo_items: Vec<(String, String, String)>,
    /// `(weapon, camo_id, world_or_mtl, view_or_detail, detail_scale)` from `mp/coweapmodels/*.csv`.
    pub models: Vec<(String, String, String, String, [f32; 2])>,
    /// `(group, item, weapon, camo_id, world, view, tag)` from `mp/coweapitems/<group>.csv`.
    pub items: Vec<(String, String, String, String, String, String, String)>,
}

impl CodolWeaponRecipes {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.defaults.is_empty() && self.camo_items.is_empty() && self.models.is_empty() && self.items.is_empty()
    }

    pub fn extend(&mut self, other: Self) {
        self.defaults.extend(other.defaults);
        self.camo_items.extend(other.camo_items);
        self.models.extend(other.models);
        self.items.extend(other.items);
    }
}

#[derive(Clone, Debug, Default)]
pub struct WeaponBundle {
    pub name: String,
    pub display_name: String,
    pub zone: String,
    pub game: String,
    /// Optional parent/base weapon declared in CoDOL `mp/coweapitemswea.csv` (e.g. `aa12anniversarya_mp` -> `aa12_mp`).
    pub base_weapon: Option<String>,
    pub viewmodels: Vec<String>,
    pub worldmodels: Vec<String>,
    pub hand_model: Option<String>,
    pub extra_models: Vec<(String, String)>,
    /// Modular sub-models (barrels, stocks, magazines, optics, grips) attached to parent bone tags.
    pub attachments: Vec<WeaponPartAttachment>,
    /// CoDOL 3.19 detail-map camo/skin entries (`weapon_detail_*` + `detailScale`).
    pub detail_camos: Vec<WeaponDetailCamo>,
    pub anims: Vec<WeaponSlotAnim>,
    pub hide_tags: Vec<String>,
    pub notetrack_sounds: Vec<(String, String)>,
    pub sound_aliases: Vec<(String, String)>,
    pub effects: Vec<(String, String)>,
    pub materials: Vec<(String, String)>,
    /// Raw weapon definition bytes (4,124 B for CoDOL v461, 3,624 B for QA, 1,784 B for IW4).
    pub record: Vec<u8>,
}

#[derive(Default)]
pub struct ZoneAssets {
    pub models: Vec<ExtractedModel>,
    pub anims: Vec<ExtractedAnim>,
    pub sound_aliases: Vec<SoundAliasDef>,
    pub weapons: Vec<WeaponBundle>,
    pub walk_failure: Option<String>,
}

fn push_unique(list: &mut Vec<String>, val: String) {
    let clean = val.trim_start_matches(',').to_string();
    if !clean.is_empty() && !list.contains(&clean) {
        list.push(clean);
    }
}

fn push_role_unique(list: &mut Vec<(String, String)>, role: &str, val: String) {
    let clean = val.trim_start_matches(',').to_string();
    if !clean.is_empty() && !list.iter().any(|(r, v)| r == role && v == &clean) {
        list.push((role.to_string(), clean));
    }
}

pub(crate) fn read_material_for_fx(v: &View<'_, '_>, hdr: u32, images: &HashMap<u32, String>) -> Option<ExportMaterial> {
    read_material(v, hdr, images)
}

fn read_material(v: &View<'_, '_>, hdr: u32, images: &HashMap<u32, String>) -> Option<ExportMaterial> {
    let name_ptr = v.ptr(hdr + v.member("Material", "info")?)?;
    let name = v.cstr(name_ptr)?.trim_start_matches(',').to_string();
    if name.is_empty() {
        return None;
    }
    let mut mat = ExportMaterial { name, ..Default::default() };

    if let Some(ts_off) = v.member("Material", "techniqueSet") {
        if let Some(ts_ptr) = v.ptr(hdr + ts_off).filter(|&p| p != 0) {
            if let Some(ts_name_ptr) = v.ptr(ts_ptr) {
                mat.techset = v.cstr(ts_name_ptr);
            }
        }
    }

    // Render state
    let sb_count = v.member("Material", "stateBitsCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as usize;
    let sb_table = v.member("Material", "stateBitsTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if sb_count > 0 && sb_table != 0 {
        let sb_stride = v.struct_size("GfxStateBits").unwrap_or(8);
        let sort_key = v
            .member("Material", "info")
            .and_then(|info| v.member("MaterialInfo", "sortKey").map(|sk| info + sk))
            .and_then(|o| v.u8(hdr + o))
            .unwrap_or(0);
        if let Some(entries_off) = v.member("Material", "stateBitsEntry") {
            let entries_len = v
                .member("Material", "textureCount")
                .and_then(|tc| tc.checked_sub(entries_off))
                .unwrap_or(48)
                .clamp(8, 64) as usize;
            let lit_start = if entries_len <= 36 { 7usize } else { 9usize };
            let entries_base = hdr + entries_off;
            let picked = (lit_start..entries_len)
                .chain(4..lit_start)
                .chain(0..4)
                .find_map(|slot| {
                    let idx = v.u8(entries_base + slot as u32)? as usize;
                    (idx != 255 && idx < sb_count).then_some((slot, idx))
                });
            if let Some((slot, idx)) = picked {
                let at = sb_table + idx as u32 * sb_stride;
                if let (Some(b0), Some(b1)) = (v.u32(at), v.u32(at + 4)) {
                    let norm_tech = if slot >= lit_start { 9 } else if slot >= 4 { 4 } else { slot as u8 };
                    mat.state = Some(MaterialState::from_packed_words(sort_key, b0, b1, norm_tech));
                }
            }
        }
    }

    // Constants
    let c_count = v.member("Material", "constantCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32;
    let c_table = v.member("Material", "constantTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if c_count > 0 && c_count <= 64 && c_table != 0 {
        let c_stride = v.struct_size("MaterialConstantDef").unwrap_or(32);
        let name_off = v.member("MaterialConstantDef", "name").unwrap_or(4);
        let lit_off = v.member("MaterialConstantDef", "literal").unwrap_or(16);
        for i in 0..c_count {
            let at = c_table + i * c_stride;
            if let Some(raw) = v.bytes(at + name_off, 12) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let cname = String::from_utf8_lossy(&raw[..end]).into_owned();
                if let (Some(f0), Some(f1), Some(f2), Some(f3)) = (v.f32(at + lit_off), v.f32(at + lit_off + 4), v.f32(at + lit_off + 8), v.f32(at + lit_off + 12)) {
                    mat.constants.push((cname, [f0, f1, f2, f3]));
                }
            }
        }
    }

    // Textures
    let tex_count = v.member("Material", "textureCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32;
    let tex_table = v.member("Material", "textureTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if tex_count > 0 && tex_table != 0 {
        let stride = v.struct_size("MaterialTextureDef").unwrap_or(12);
        let sem_off = v.member("MaterialTextureDef", "semantic").or_else(|| v.member("MaterialTextureDef", "m_semantic"))?;
        let u_off = v.member("MaterialTextureDef", "image").or_else(|| v.member("MaterialTextureDef", "u"))?;
        for i in 0..tex_count {
            let d = tex_table + i * stride;
            let Some(sem) = v.u8(d + sem_off) else { continue };
            let Some(id) = v.asset_id_at_slot(d + u_off) else { continue };
            let Some(img) = images.get(&id).cloned() else { continue };
            let img = img.trim_start_matches(',').to_string();
            match sem {
                SEMANTIC_COLOR => {
                    if mat.textures.color.is_none() {
                        mat.textures.color = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                SEMANTIC_DETAIL => {
                    if mat.textures.detail.is_none() {
                        mat.textures.detail = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                SEMANTIC_NORMAL => {
                    if mat.textures.normal.is_none() {
                        mat.textures.normal = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                SEMANTIC_SPECULAR => {
                    if mat.textures.spec.is_none() {
                        mat.textures.spec = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
                _ => {
                    if mat.textures.color.is_none() && (0x0C..=0x1B).contains(&sem) {
                        mat.textures.color = Some(img);
                    } else {
                        mat.textures.extra.push((sem, img));
                    }
                }
            }
        }
    }
    Some(mat)
}

fn read_xsurface(game: Game, v: &View<'_, '_>, s: u32, name: String, mat_slot: usize) -> Option<Part> {
    let vert_count = v.u16(s + v.member("XSurface", "vertCount")?)? as usize;
    let tri_count = v.u16(s + v.member("XSurface", "triCount")?)? as usize;
    let rigid_count = if game == Game::T5 {
        v.u8(s + v.member("XSurface", "vertListCount")?)? as usize
    } else {
        v.u32(s + v.member("XSurface", "vertListCount")?)? as usize
    };
    let verts_ptr = v.ptr(s + v.member("XSurface", "verts0")?)?;
    let tris_ptr = v.ptr(s + v.member("XSurface", "triIndices")?)?;
    if vert_count == 0 || tri_count == 0 || verts_ptr == 0 || tris_ptr == 0 {
        return None;
    }

    let vstride = v.struct_size("GfxPackedVertex").unwrap_or(32) as usize;
    let vbytes = v.bytes(verts_ptr, vert_count * vstride)?;
    let vertices = decode_vertices(vbytes);

    let tbytes = v.bytes(tris_ptr, tri_count * 6)?;
    let faces: Vec<[u32; 3]> = tbytes
        .chunks_exact(6)
        .map(|t| [u16::from_le_bytes([t[0], t[1]]) as u32, u16::from_le_bytes([t[2], t[3]]) as u32, u16::from_le_bytes([t[4], t[5]]) as u32])
        .filter(|t| t.iter().all(|&i| (i as usize) < vertices.len()))
        .collect();
    if faces.is_empty() {
        return None;
    }

    let mut rigid = Vec::new();
    let rigid_ptr = v.ptr(s + v.member("XSurface", "vertList")?)?;
    if rigid_count > 0 && rigid_ptr != 0 {
        let rstride = v.struct_size("XRigidVertList").unwrap_or(12) as usize;
        if let Some(rbytes) = v.bytes(rigid_ptr, rigid_count * rstride) {
            for r in rbytes.chunks_exact(rstride) {
                rigid.push(crate::model::Rigid {
                    bone_offset: u16::from_le_bytes([r[0], r[1]]),
                    vert_count: u16::from_le_bytes([r[2], r[3]]),
                    tri_offset: u16::from_le_bytes([r[4], r[5]]),
                    tri_count: u16::from_le_bytes([r[6], r[7]]),
                });
            }
        }
    }

    let mut blend_counts = [0u16; 4];
    let mut blend = Vec::new();
    let vinfo = s + v.member("XSurface", "vertInfo")?;
    for k in 0..4 {
        blend_counts[k] = v.u16(vinfo + 2 * k as u32).unwrap_or(0);
    }
    let blend_words: usize = (0..4).map(|k| blend_counts[k] as usize * (2 * k + 1)).sum();
    let blend_ptr = v.member("XSurfaceVertexInfo", "vertsBlend").and_then(|o| v.ptr(vinfo + o)).unwrap_or(0);
    if blend_words > 0 && blend_ptr != 0 {
        if let Some(bbytes) = v.bytes(blend_ptr, blend_words * 2) {
            blend = bbytes.chunks_exact(2).map(|w| u16::from_le_bytes([w[0], w[1]])).collect();
        }
    }

    let surf = Surface { vertices, indices: Vec::new(), rigid, blend_counts, blend, header: [0; 84] };
    let weights = surf.skin_weights();
    Some(Part {
        name,
        positions: surf.vertices.iter().map(|vx| vx.pos).collect(),
        normals: surf.vertices.iter().map(|vx| vx.normal).collect(),
        uvs: surf.vertices.iter().map(|vx| vx.uv).collect(),
        uvs1: Vec::new(),
        colors: surf.vertices.iter().map(|vx| vx.color).collect(),
        weights: weights.into_iter().map(|w| if w.is_empty() { vec![(0, 1.0)] } else { w }).collect(),
        faces,
        material: mat_slot,
    })
}

fn read_xmodel(game: Game, v: &View<'_, '_>, hdr: u32, zone: &str, materials: &HashMap<u32, ExportMaterial>) -> Option<ExtractedModel> {
    let m = |n: &str| v.member("XModel", n);
    let name = v.cstr(v.ptr(hdr + m("name")?)?)?;
    if name.is_empty() {
        return None;
    }
    let num_bones = v.u8(hdr + m("numBones")?)? as usize;
    let num_roots = v.u8(hdr + m("numRootBones")?)? as usize;
    let num_surfs = v.u8(hdr + m("numsurfs")?)? as usize;
    let strings = v.script_strings();

    let mut model = ExtractedModel { name: name.clone(), zone: zone.to_string(), ..Default::default() };

    let (names, parents, quats, trans, base) = (
        v.ptr(hdr + m("boneNames")?)?,
        v.ptr(hdr + m("parentList")?)?,
        v.ptr(hdr + m("quats")?)?,
        v.ptr(hdr + m("trans")?)?,
        v.ptr(hdr + m("baseMat")?)?,
    );
    if num_bones > 0 && names != 0 && base != 0 {
        for b in 0..num_bones {
            let sidx = v.u16(names + 2 * b as u32)? as usize;
            let bone_name = strings.get(sidx).cloned().unwrap_or_else(|| format!("bone_{b}"));
            let root = b < num_roots;
            let parent = if root || parents == 0 {
                -1
            } else {
                let p = b as i32 - v.u8(parents + (b - num_roots) as u32)? as i32;
                if p >= 0 && (p as usize) < num_bones { p } else { -1 }
            };
            let mat_at = base + 32 * b as u32;
            let global = (
                [v.f32(mat_at + 16)?, v.f32(mat_at + 20)?, v.f32(mat_at + 24)?],
                [v.f32(mat_at)?, v.f32(mat_at + 4)?, v.f32(mat_at + 8)?, v.f32(mat_at + 12)?],
            );
            let local = if root || quats == 0 || trans == 0 {
                ([0.0; 3], [0.0, 0.0, 0.0, 1.0])
            } else {
                let k = (b - num_roots) as u32;
                let q = |c: u32| v.u16(quats + 8 * k + 2 * c).map(|w| w as i16 as f32 / 32767.0);
                ([v.f32(trans + 12 * k)?, v.f32(trans + 12 * k + 4)?, v.f32(trans + 12 * k + 8)?], [q(0)?, q(1)?, q(2)?, q(3)?])
            };
            model.bones.push(ExportBone { name: bone_name, parent, local, global });
        }
    }

    let psz = v.ptr_size();
    let handles = v.ptr(hdr + m("materialHandles")?)?;
    for i in 0..num_surfs as u32 {
        let mat = if handles == 0 {
            ExportMaterial { name: format!("material_{i}"), ..Default::default() }
        } else {
            v.asset_id_at_slot(handles + psz * i)
                .and_then(|id| materials.get(&id).cloned())
                .unwrap_or_else(|| ExportMaterial { name: format!("material_{i}"), ..Default::default() })
        };
        model.materials.push(mat);
    }

    let num_lods = if matches!(game, Game::Iw3 | Game::T4 | Game::T5) {
        v.u16(hdr + m("numLods")?)? as usize
    } else {
        v.u8(hdr + m("numLods")?)? as usize
    }
    .min(4);

    let lod_base = hdr + m("lodInfo")?;
    let lod_stride = v.struct_size("XModelLodInfo")?;
    let lod_dist_off = v.member("XModelLodInfo", "dist")?;
    let lod_nsurf_off = v.member("XModelLodInfo", "numsurfs")?;
    let lod_sidx_off = v.member("XModelLodInfo", "surfIndex")?;
    let ssz = v.struct_size("XSurface")?;

    if matches!(game, Game::Iw3 | Game::T4 | Game::T5) {
        let surfs_ptr = v.ptr(hdr + m("surfs")?)?;
        for l in 0..num_lods {
            let r = lod_base + lod_stride * l as u32;
            let dist = v.f32(r + lod_dist_off).unwrap_or(0.0);
            let count = v.u16(r + lod_nsurf_off).unwrap_or(0) as usize;
            let first = v.u16(r + lod_sidx_off).unwrap_or(0) as usize;
            let mut parts = Vec::new();
            if surfs_ptr != 0 {
                for k in 0..count {
                    let abs = first + k;
                    if let Some(p) = read_xsurface(game, v, surfs_ptr + (abs as u32) * ssz, format!("{name}_{abs}"), abs) {
                        parts.push(p);
                    }
                }
            }
            model.lods.push(ExtractedLod { dist, parts });
        }
    } else {
        let ms_off = v.member("XModelLodInfo", "modelSurfs");
        let ms_surfs_off = v.member("XModelSurfs", "surfs");
        let direct_surfs_off = v.member("XModelLodInfo", "surfs");
        for l in 0..num_lods {
            let r = lod_base + lod_stride * l as u32;
            let dist = v.f32(r + lod_dist_off).unwrap_or(0.0);
            let count = v.u16(r + lod_nsurf_off).unwrap_or(0) as usize;
            let first = v.u16(r + lod_sidx_off).unwrap_or(0) as usize;
            let surfs_ptr = ms_off
                .and_then(|o| v.ptr(r + o))
                .filter(|&p| p != 0)
                .and_then(|ms| ms_surfs_off.and_then(|o| v.ptr(ms + o)))
                .filter(|&p| p != 0)
                .or_else(|| direct_surfs_off.and_then(|o| v.ptr(r + o)))
                .unwrap_or(0);
            let mut parts = Vec::new();
            if surfs_ptr != 0 {
                for k in 0..count {
                    let abs = first + k;
                    if let Some(p) = read_xsurface(game, v, surfs_ptr + (k as u32) * ssz, format!("{name}_{abs}"), abs) {
                        parts.push(p);
                    }
                }
            }
            model.lods.push(ExtractedLod { dist, parts });
        }
    }

    Some(model)
}

fn read_xanim(game: Game, v: &View<'_, '_>, hdr: u32, strings: &[String]) -> Option<RawAnim> {
    let m = |n: &str| v.member("XAnimParts", n);
    let u16f = |n: &str| v.u16(hdr + m(n)?);
    let name = v.cstr(v.ptr(hdr + m("name")?)?)?;
    if name.is_empty() {
        return None;
    }
    let num_frames = u16f("numframes")?;
    let looped = if matches!(game, Game::Iw3 | Game::T4 | Game::T5) {
        v.u8(hdr + m("bLoop")?)? != 0
    } else {
        (v.u8(hdr + m("flags")?)? & 1) != 0
    };
    let bc_off = m("boneCount")?;
    let bone_counts: Vec<u8> = (0..10).map(|i| v.u8(hdr + bc_off + i)).collect::<Option<_>>()?;
    let notify_count = v.u8(hdr + m("notifyCount")?)? as u32;
    let asset_type = v.u8(hdr + m("assetType")?)?;
    let framerate = v.f32(hdr + m("framerate")?)?;

    let mut header = vec![0u8; 88];
    header[14..16].copy_from_slice(&num_frames.to_le_bytes());
    header[16] = looped as u8;
    header[17..27].copy_from_slice(&bone_counts);
    header[28] = asset_type;
    header[40..44].copy_from_slice(&framerate.to_le_bytes());
    let total = bone_counts[9] as u32;

    let array = |ptr: &str, count: u32, width: u32| -> Option<Vec<u8>> {
        let p = v.ptr(hdr + m(ptr)?)?;
        if p == 0 || count == 0 {
            return Some(Vec::new());
        }
        Some(v.bytes(p, (count * width) as usize)?.to_vec())
    };
    let le16 = |b: Vec<u8>| -> Vec<i16> { b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect() };
    let width = if num_frames < 256 { 1 } else { 2 };
    let index_count = v.u32(hdr + m("indexCount")?)?;
    let idx_ptr = v.ptr(hdr + m("indices")?)?;
    let indices: Vec<u16> = if idx_ptr == 0 || index_count == 0 {
        Vec::new()
    } else {
        let b = v.bytes(idx_ptr, (index_count * width) as usize)?;
        if width == 1 {
            b.iter().map(|&x| x as u16).collect()
        } else {
            b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        }
    };

    let names_ptr = v.ptr(hdr + m("names")?)?;
    let mut bone_names = Vec::new();
    for i in 0..total {
        let s = if names_ptr == 0 { 0 } else { v.u16(names_ptr + 2 * i)? as usize };
        bone_names.push(strings.get(s).cloned().unwrap_or_default());
    }
    let mut notifies = Vec::new();
    let notify_ptr = v.ptr(hdr + m("notify")?)?;
    let n_stride = v.struct_size("XAnimNotifyInfo").unwrap_or(8);
    let n_time_off = v.member("XAnimNotifyInfo", "time").unwrap_or(4);
    if notify_ptr != 0 {
        for i in 0..notify_count {
            let at = notify_ptr + n_stride * i;
            notifies.push((strings.get(v.u16(at)? as usize).cloned().unwrap_or_default(), v.f32(at + n_time_off)?));
        }
    }

    let mut raw = RawAnim {
        name,
        header,
        bone_names,
        notifies,
        data_byte: array("dataByte", u16f("dataByteCount")? as u32, 1)?,
        data_short: le16(array("dataShort", u16f("dataShortCount")? as u32, 2)?),
        data_int: array("dataInt", u16f("dataIntCount")? as u32, 4)?.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        random_short: le16(array("randomDataShort", v.u32(hdr + m("randomDataShortCount")?)?, 2)?),
        random_byte: array("randomDataByte", u16f("randomDataByteCount")? as u32, 1)?,
        indices,
        delta: [None, None, None],
    };

    let delta_ptr = v.ptr(hdr + m("deltaPart")?)?;
    if delta_ptr != 0 {
        let dm = |n: &str| v.member("XAnimDeltaPart", n);
        let slots = [
            dm("trans").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
            dm("quat2").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
            dm("quat").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
        ];
        let index_bytes = |at: u32, n: usize| -> Option<Vec<u8>> { Some(v.bytes(at, n * width as usize)?.to_vec()) };
        for (i, &t) in slots.iter().enumerate() {
            if t == 0 {
                continue;
            }
            let header = v.bytes(t, 4)?.to_vec();
            let size = u16::from_le_bytes([header[0], header[1]]) as usize;
            let u = t + v.member(["XAnimPartTrans", "XAnimDeltaPartQuat2", "XAnimDeltaPartQuat"][i], "u")?;
            let mut d = RawDelta { header, ..Default::default() };
            if size == 0 {
                d.constant = v.bytes(u, [12, 4, 8][i])?.to_vec();
            } else {
                let count = size + 1;
                let (fstruct, foff_end) = if i == 0 {
                    ("XAnimPartTransFrames", v.member("XAnimPartTransFrames", "indices")?)
                } else {
                    ("XAnimDeltaPartQuatDataFrames", v.member("XAnimDeltaPartQuatDataFrames", "indices")?)
                };
                d.frames = v.bytes(u, foff_end as usize)?.to_vec();
                d.indices = index_bytes(u + foff_end, count)?;
                let frames_ptr = v.ptr(u + v.member(fstruct, "frames")?)?;
                if frames_ptr != 0 {
                    let small = d.header[2] != 0;
                    let stride = match i {
                        0 => if small { 3 } else { 6 },
                        1 => 4,
                        _ => 8,
                    };
                    d.data = v.bytes(frames_ptr, count * stride)?.to_vec();
                }
            }
            raw.delta[i] = Some(d);
        }
    }
    Some(raw)
}

fn read_sound_aliases(game: Game, v: &View<'_, '_>, hdr: u32, zone: &str, loaded_sounds: &HashMap<u32, String>, out: &mut Vec<SoundAliasDef>) {
    let Some(head_off) = v.member("snd_alias_list_t", "head") else { return };
    let Some(count_off) = v.member("snd_alias_list_t", "count") else { return };
    let Some(head) = v.ptr(hdr + head_off).filter(|&p| p != 0) else { return };
    let count = v.u32(hdr + count_off).unwrap_or(0).min(256);
    let stride = v.struct_size("snd_alias_t").unwrap_or(100);
    let alias_off = v.member("snd_alias_t", "aliasName").or_else(|| v.member("snd_alias_t", "name")).unwrap_or(0);
    let sec_off = v.member("snd_alias_t", "secondaryAliasName").or_else(|| v.member("snd_alias_t", "secondaryname"));
    let sf_off = v.member("snd_alias_t", "soundFile");
    let vol_min_off = v.member("snd_alias_t", "volMin");
    let vol_max_off = v.member("snd_alias_t", "volMax");
    let pitch_min_off = v.member("snd_alias_t", "pitchMin");
    let pitch_max_off = v.member("snd_alias_t", "pitchMax");
    let dist_min_off = v.member("snd_alias_t", "distMin");
    let dist_max_off = v.member("snd_alias_t", "distMax");
    let flags_off = v.member("snd_alias_t", "flags");
    let sf_u_off = v.member("SoundFile", "u").unwrap_or(4);

    let list_alias = v
        .member("snd_alias_list_t", "aliasName")
        .or_else(|| v.member("snd_alias_list_t", "name"))
        .and_then(|o| v.ptr(hdr + o))
        .and_then(|p| v.cstr(p));
    let is_t5 = game == Game::T5;
    for i in 0..count {
        let a = head + i * stride;
        let Some(alias_name) = v.ptr(a + alias_off).and_then(|p| v.cstr(p)).or_else(|| list_alias.clone()) else { continue };
        let mut sound_file = String::new();
        let mut is_streamed = false;
        if let Some(sf_rel) = sf_off {
            if let Some(sf_ptr) = v.ptr(a + sf_rel).filter(|&p| p != 0) {
                let ty = v.u8(sf_ptr).unwrap_or(0);
                if ty == 1 {
                    // LoadedSound
                    if let Some(id) = v.asset_id_at_slot(sf_ptr + sf_u_off) {
                        if let Some(n) = loaded_sounds.get(&id) {
                            sound_file = n.clone();
                        }
                    } else if let Some(ls_ptr) = v.ptr(sf_ptr + sf_u_off).filter(|&p| p != 0) {
                        sound_file = v.ptr(ls_ptr).and_then(|p| v.cstr(p)).unwrap_or_default();
                    }
                } else if ty == 2 {
                    // StreamedSound: dir, name
                    is_streamed = true;
                    let psz = v.ptr_size();
                    let dir = v.ptr(sf_ptr + sf_u_off).and_then(|p| v.cstr(p)).unwrap_or_default();
                    let name = v.ptr(sf_ptr + sf_u_off + psz).and_then(|p| v.cstr(p)).unwrap_or_default();
                    sound_file = if dir.is_empty() { name } else { format!("{}/{}", dir.trim_end_matches(['/', '\\']), name) };
                }
            }
        }
        let flags = flags_off.and_then(|o| v.u32(a + o)).unwrap_or(0);
        let (vol_min, vol_max, pitch_min, pitch_max, dist_min, dist_max) = if is_t5 {
            (
                vol_min_off.and_then(|o| v.u16(a + o)).map(|x| x as f32 / 65535.0).unwrap_or(1.0),
                vol_max_off.and_then(|o| v.u16(a + o)).map(|x| x as f32 / 65535.0).unwrap_or(1.0),
                pitch_min_off.and_then(|o| v.u16(a + o)).map(|x| x as f32 / 32768.0).unwrap_or(1.0),
                pitch_max_off.and_then(|o| v.u16(a + o)).map(|x| x as f32 / 32768.0).unwrap_or(1.0),
                dist_min_off.and_then(|o| v.u16(a + o)).map(|x| x as f32).unwrap_or(100.0),
                dist_max_off.and_then(|o| v.u16(a + o)).map(|x| x as f32).unwrap_or(1000.0),
            )
        } else {
            (
                vol_min_off.and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                vol_max_off.and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                pitch_min_off.and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                pitch_max_off.and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                dist_min_off.and_then(|o| v.f32(a + o)).unwrap_or(100.0),
                dist_max_off.and_then(|o| v.f32(a + o)).unwrap_or(1000.0),
            )
        };
        out.push(SoundAliasDef {
            alias_name,
            sound_file,
            is_streamed,
            vol_min,
            vol_max,
            pitch_min,
            pitch_max,
            dist_min,
            dist_max,
            looping: flags & 1 != 0,
            secondary_alias: sec_off.and_then(|o| v.ptr(a + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
            zone: zone.to_string(),
        });
    }
}

fn read_asset_name_at(v: &View<'_, '_>, slot: u32, names_by_id: &HashMap<u32, String>) -> Option<String> {
    if let Some(id) = v.asset_id_at_slot(slot) {
        if let Some(n) = names_by_id.get(&id) {
            return Some(n.clone());
        }
    }
    let p = v.ptr(slot).filter(|&p| p != 0)?;
    v.ptr(p).and_then(|np| v.cstr(np))
}

fn read_weapon(
    game: Game,
    v: &View<'_, '_>,
    hdr: u32,
    zone: &str,
    strings: &[String],
    models: &HashMap<u32, String>,
    materials: &HashMap<u32, String>,
    effects: &HashMap<u32, String>,
) -> Option<WeaponBundle> {
    let psz = v.ptr_size();
    let inline_weap = matches!(game, Game::Iw3 | Game::T4);
    let (comp_struct, def_hdr, name, display_name) = if inline_weap {
        let n = v.ptr(hdr + v.member("WeaponDef", "szInternalName")?).and_then(|p| v.cstr(p))?;
        let d = v.member("WeaponDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
        ("WeaponDef", hdr, n, d)
    } else if game == Game::T5 {
        let n = v.ptr(hdr + v.member("WeaponVariantDef", "szInternalName")?).and_then(|p| v.cstr(p))?;
        let d = v.member("WeaponVariantDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
        let wd = v.ptr(hdr + v.member("WeaponVariantDef", "weapDef")?).filter(|&p| p != 0)?;
        ("WeaponVariantDef", wd, n, d)
    } else {
        let n = v.ptr(hdr + v.member("WeaponCompleteDef", "szInternalName")?).and_then(|p| v.cstr(p))?;
        let d = v.member("WeaponCompleteDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
        let wd = v.ptr(hdr + v.member("WeaponCompleteDef", "weapDef")?).filter(|&p| p != 0)?;
        ("WeaponCompleteDef", wd, n, d)
    };
    if name.is_empty() {
        return None;
    }

    let mut b = WeaponBundle {
        name,
        display_name,
        zone: zone.to_string(),
        game: game.name().to_string(),
        ..Default::default()
    };
    // Capture the packed 1,784-byte IW4 weapon record (WeaponCompleteDef[116] + WeaponDef[1668])
    // matching `tools/data/weapon_fields.tsv` so WeaponStats decodes real RPM, ADS, recoil & timing.
    if game == Game::Iw4
        && let (Some(comp_sz), Some(def_sz)) = (v.struct_size("WeaponCompleteDef"), v.struct_size("WeaponDef"))
        && (comp_sz as usize) == 116
        && (def_sz as usize) == 1668
        && let (Some(cb), Some(db)) = (v.bytes(hdr, 116), v.bytes(def_hdr, 1668))
    {
        let mut rec = Vec::with_capacity(1784);
        rec.extend_from_slice(cb);
        rec.extend_from_slice(db);
        b.record = rec;
    }

    // Models on WeaponDef
    if let Some(gun_off) = v.member("WeaponDef", "gunXModel") {
        let arr = v.ptr(def_hdr + gun_off).unwrap_or(0);
        if inline_weap {
            // IW3/T4 store inline XModel*[16]
            for i in 0..16u32 {
                if let Some(mn) = read_asset_name_at(v, def_hdr + gun_off + i * psz, models) {
                    push_unique(&mut b.viewmodels, mn);
                }
            }
        } else if arr != 0 {
            for i in 0..16u32 {
                if let Some(mn) = read_asset_name_at(v, arr + i * psz, models) {
                    push_unique(&mut b.viewmodels, mn);
                }
            }
        }
    }
    if let Some(wm_off) = v.member("WeaponDef", "worldModel") {
        let arr = v.ptr(def_hdr + wm_off).unwrap_or(0);
        if inline_weap {
            for i in 0..16u32 {
                if let Some(mn) = read_asset_name_at(v, def_hdr + wm_off + i * psz, models) {
                    push_unique(&mut b.worldmodels, mn);
                }
            }
        } else if arr != 0 {
            for i in 0..16u32 {
                if let Some(mn) = read_asset_name_at(v, arr + i * psz, models) {
                    push_unique(&mut b.worldmodels, mn);
                }
            }
        }
    }
    if let Some(hm_off) = v.member("WeaponDef", "handXModel") {
        b.hand_model = read_asset_name_at(v, def_hdr + hm_off, models).map(|s| s.trim_start_matches(',').to_string());
    }
    for field in ["worldClipModel", "rocketModel", "knifeModel", "worldKnifeModel", "stowOffsetModel"] {
        if let Some(off) = v.member("WeaponDef", field) {
            if let Some(mn) = read_asset_name_at(v, def_hdr + off, models) {
                push_role_unique(&mut b.extra_models, field, mn);
            }
        }
    }

    // Animations
    let mut read_anim_array = |base_ptr: u32, count: u32, prefix: &str| {
        if base_ptr == 0 {
            return;
        }
        for i in 0..count {
            if let Some(aname) = v.ptr(base_ptr + i * psz).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                let slot = if prefix.is_empty() {
                    weap_anim_slot_name(i as usize)
                } else {
                    format!("{prefix}_{}", weap_anim_slot_name(i as usize))
                };
                if !b.anims.iter().any(|a| a.slot == slot && a.anim_name == aname) {
                    b.anims.push(WeaponSlotAnim { slot, anim_name: aname });
                }
            }
        }
    };

    if inline_weap {
        let count = if game == Game::T4 { 35 } else { 33 };
        if let Some(off) = v.member("WeaponDef", "szXAnims") {
            read_anim_array(def_hdr + off, count, "");
        }
    } else {
        let count = match game {
            Game::Iw4 => 37,
            Game::T5 => 66,
            _ => 42,
        };
        if let Some(off) = v.member(comp_struct, "szXAnims") {
            let p = v.ptr(hdr + off).unwrap_or(0);
            read_anim_array(p, count, "");
        }
        if let Some(off) = v.member("WeaponDef", "szXAnimsRightHanded") {
            let p = v.ptr(def_hdr + off).unwrap_or(0);
            read_anim_array(p, count, "R");
        }
        if let Some(off) = v.member("WeaponDef", "szXAnimsLeftHanded") {
            let p = v.ptr(def_hdr + off).unwrap_or(0);
            read_anim_array(p, count, "L");
        }
    }

    // Hide tags (u16 script strings)
    if let Some(ht_off) = v.member(comp_struct, "hideTags") {
        let arr = if inline_weap { def_hdr + ht_off } else { v.ptr(hdr + ht_off).unwrap_or(0) };
        let ht_count = if matches!(game, Game::Iw3 | Game::T4) { 8 } else { 32 };
        if arr != 0 {
            for i in 0..ht_count {
                let Some(idx) = v.u16(arr + 2 * i) else { break };
                if idx == 0 {
                    continue;
                }
                if let Some(tag) = strings.get(idx as usize).filter(|s| !s.is_empty()) {
                    push_unique(&mut b.hide_tags, tag.clone());
                }
            }
        }
    }

    // Notetrack sound map
    if let (Some(k_off), Some(v_off)) = (v.member("WeaponDef", "notetrackSoundMapKeys"), v.member("WeaponDef", "notetrackSoundMapValues")) {
        let (k_arr, v_arr) = if inline_weap {
            (def_hdr + k_off, def_hdr + v_off)
        } else {
            (v.ptr(def_hdr + k_off).unwrap_or(0), v.ptr(def_hdr + v_off).unwrap_or(0))
        };
        if k_arr != 0 && v_arr != 0 {
            let count = match game {
                Game::Iw3 => 16,
                Game::T4 | Game::T5 => 20,
                _ => 24,
            };
            for i in 0..count {
                let (Some(ki), Some(vi)) = (v.u16(k_arr + 2 * i), v.u16(v_arr + 2 * i)) else { break };
                if ki == 0 || vi == 0 {
                    continue;
                }
                if let (Some(k), Some(val)) = (strings.get(ki as usize), strings.get(vi as usize)) {
                    if !k.is_empty() && !val.is_empty() {
                        b.notetrack_sounds.push((k.clone(), val.clone()));
                    }
                }
            }
        }
    }

    // Sound alias references (fields whose names contain "Sound")
    for field in [
        "pickupSound",
        "pickupSoundPlayer",
        "ammoPickupSound",
        "ammoPickupSoundPlayer",
        "projectileSound",
        "pullbackSound",
        "pullbackSoundPlayer",
        "fireSound",
        "fireSoundPlayer",
        "fireSoundPlayerAkimbo",
        "fireLoopSound",
        "fireLoopSoundPlayer",
        "fireStopSound",
        "fireStopSoundPlayer",
        "fireLastSound",
        "fireLastSoundPlayer",
        "emptyFireSound",
        "emptyFireSoundPlayer",
        "meleeSwipeSound",
        "meleeSwipeSoundPlayer",
        "meleeHitSound",
        "meleeMissSound",
        "rechamberSound",
        "rechamberSoundPlayer",
        "reloadSound",
        "reloadSoundPlayer",
        "reloadEmptySound",
        "reloadEmptySoundPlayer",
        "reloadStartSound",
        "reloadStartSoundPlayer",
        "reloadEndSound",
        "reloadEndSoundPlayer",
        "altSwitchSound",
        "altSwitchSoundPlayer",
        "raiseSound",
        "raiseSoundPlayer",
        "firstRaiseSound",
        "firstRaiseSoundPlayer",
        "putawaySound",
        "putawaySoundPlayer",
    ] {
        if let Some(off) = v.member("WeaponDef", field) {
            // In IW3/4/5 zones, snd_alias_list_t* points to snd_alias_list_t whose +0 is aliasName ptr
            if let Some(al_ptr) = v.ptr(def_hdr + off).filter(|&p| p != 0) {
                if let Some(aname) = v.ptr(al_ptr).and_then(|p| v.cstr(p)) {
                    push_role_unique(&mut b.sound_aliases, field, aname);
                }
            }
        }
    }

    // Effects
    for field in ["viewFlashEffect", "worldFlashEffect", "viewShellEjectEffect", "worldShellEjectEffect", "viewLastShotEjectEffect", "worldLastShotEjectEffect", "projExplosionEffect", "projTrailEffect"] {
        if let Some(off) = v.member("WeaponDef", field) {
            if let Some(fx) = read_asset_name_at(v, def_hdr + off, effects) {
                push_role_unique(&mut b.effects, field, fx);
            }
        }
    }

    // Materials (HUD/reticle/icons)
    for field in ["reticleCenter", "reticleSide", "hudIcon", "pickupIcon", "ammoCounterIcon", "killIcon", "dpadIcon", "overlayMaterial", "overlayMaterialLowRes"] {
        if let Some(off) = v.member("WeaponDef", field).or_else(|| v.member(comp_struct, field)) {
            let base = if v.member("WeaponDef", field).is_some() { def_hdr } else { hdr };
            if let Some(mn) = read_asset_name_at(v, base + off, materials) {
                push_role_unique(&mut b.materials, field, mn);
            }
        }
    }

    Some(b)
}

/// Reads every `Material` asset (with its techset, render state, texture slots, and constants) from an
/// IW3, IW4, IW5, or T6 fastfile, formatted as [`crate::modelindex::Material`] for the Materials tab.
pub fn read_zone_materials(game: Game, path: &Path) -> Result<Vec<crate::modelindex::Material>> {
    let img = ZoneImage::open_shared(game, path)?;
    Ok(read_zone_materials_image(game, &img))
}

pub fn read_zone_materials_image(game: Game, zone: &ZoneImage) -> Vec<crate::modelindex::Material> {
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut out: Vec<crate::modelindex::Material> = Vec::new();
    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        if ty == "GfxImage" {
            if let Some(off) = v.member("GfxImage", "name") {
                if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                    images.insert(id, n);
                }
            }
            return;
        }
        if ty != "Material" {
            return;
        }
        let Some(exp) = read_material_full(v, hdr, &images) else { return };
        out.push(exp);
    };
    let _ = walk_with(game, zone, Some(&mut hook));
    out
}

fn read_material_full(v: &View<'_, '_>, hdr: u32, images: &HashMap<u32, String>) -> Option<crate::modelindex::Material> {
    let base = read_material(v, hdr, images)?;
    let mut textures = Vec::new();
    let tex_count = v.member("Material", "textureCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32;
    let tex_table = v.member("Material", "textureTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if tex_count > 0 && tex_count <= 64 && tex_table != 0 {
        let stride = v.struct_size("MaterialTextureDef").unwrap_or(12);
        let sem_off = v.member("MaterialTextureDef", "semantic").or_else(|| v.member("MaterialTextureDef", "m_semantic"))?;
        let img_off = v.member("MaterialTextureDef", "image").or_else(|| v.member("MaterialTextureDef", "u"))?;
        let sampler_off = v.member("MaterialTextureDef", "samplerState").unwrap_or(6);
        let hash_off = v.member("MaterialTextureDef", "nameHash").unwrap_or(0);
        for i in 0..tex_count {
            let d = tex_table + i * stride;
            let Some(semantic) = v.u8(d + sem_off) else { continue };
            let sampler = v.u8(d + sampler_off).unwrap_or(0);
            let hash = v.u32(d + hash_off).unwrap_or(0);
            let image = if semantic == 11 {
                None
            } else {
                v.asset_id_at_slot(d + img_off)
                    .and_then(|id| images.get(&id))
                    .map(|s| s.trim_start_matches(',').to_string())
                    .filter(|s| !s.is_empty())
            };
            textures.push(crate::modelindex::Texture { semantic, sampler, hash, image });
        }
    }
    Some(crate::modelindex::Material {
        name: base.name,
        textures,
        techset: base.techset,
        render: base.state,
        constants: base.constants,
    })
}

/// Controls how much work [`read_zone_mode`] performs while walking a zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMode {
    /// Decodes full models (vertices/indices/weights), animations (tracks), materials, sounds, and weapons.
    Full,
    /// Skips heavy mesh/animation/material-state decoding and bypasses `ZONE_CACHE` for fast batch metadata scans.
    MetadataOnly,
    /// Decodes only `XAnimParts` (skips images, materials, models, sounds, and weapons) and bypasses `ZONE_CACHE`.
    AnimsOnly,
    /// Decodes only `XModel`s and their materials/images (skips animations, sounds, and weapons) and bypasses `ZONE_CACHE`.
    ModelsOnly,
}

/// Reads models, animations, sound aliases, and weapons from an IW3, IW4, or IW5 fastfile.
pub fn read_zone(game: Game, path: &Path) -> Result<ZoneAssets> {
    read_zone_mode(game, path, ReadMode::Full)
}

/// Reads a zone with explicit [`ReadMode`]. Non-`Full` modes bypass `ZONE_CACHE` and skip unrelated
/// asset types so worker pools avoid allocator churn and redundant decoding.
pub fn read_zone_mode(game: Game, path: &Path, mode: ReadMode) -> Result<ZoneAssets> {
    let mut scratch = Vec::new();
    read_zone_mode_buf(game, path, mode, &mut scratch)
}

/// Like [`read_zone_mode`], reusing `raw_buf` across files in worker pools to minimize allocator churn.
pub fn read_zone_mode_buf(game: Game, path: &Path, mode: ReadMode, raw_buf: &mut Vec<u8>) -> Result<ZoneAssets> {
    let zone_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match mode {
        ReadMode::Full => {
            let image = ZoneImage::open_shared(game, path)?;
            Ok(read_zone_image_mode(game, &image, &zone_name, mode))
        }
        ReadMode::MetadataOnly | ReadMode::AnimsOnly | ReadMode::ModelsOnly => {
            let image = ZoneImage::open_uncached_buf(game, path, raw_buf)?;
            Ok(read_zone_image_mode(game, &image, &zone_name, mode))
        }
    }
}

pub fn read_zone_image(game: Game, zone: &ZoneImage, zone_name: &str) -> ZoneAssets {
    read_zone_image_mode(game, zone, zone_name, ReadMode::Full)
}

pub fn read_zone_image_mode(game: Game, zone: &ZoneImage, zone_name: &str, mode: ReadMode) -> ZoneAssets {
    let mut out = ZoneAssets::default();
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut materials: HashMap<u32, ExportMaterial> = HashMap::new();
    let mut material_names: HashMap<u32, String> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();
    let mut loaded_sounds: HashMap<u32, String> = HashMap::new();
    let mut cached_strings: Option<Vec<String>> = None;

    let want_images = matches!(mode, ReadMode::Full | ReadMode::ModelsOnly);
    let want_full_materials = matches!(mode, ReadMode::Full | ReadMode::ModelsOnly);
    let want_mat_names = mode == ReadMode::MetadataOnly;
    let want_models = matches!(mode, ReadMode::Full | ReadMode::ModelsOnly);
    let want_model_names = mode == ReadMode::MetadataOnly;
    let want_anims = matches!(mode, ReadMode::Full | ReadMode::AnimsOnly);
    let want_weapons_sounds = matches!(mode, ReadMode::Full | ReadMode::MetadataOnly);

    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        match ty {
            "GfxImage" if want_images => {
                if let Some(off) = v.member("GfxImage", "name")
                    && let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p))
                {
                    images.insert(id, n);
                }
            }
            "Material" if want_full_materials || want_mat_names => {
                if want_mat_names {
                    if let Some(info_off) = v.member("Material", "info")
                        && let Some(n) = v.ptr(hdr + info_off).and_then(|p| v.cstr(p))
                    {
                        let clean = n.trim_start_matches(',');
                        if !clean.is_empty() {
                            material_names.insert(id, clean.to_string());
                        }
                    }
                } else if let Some(m) = read_material(v, hdr, &images) {
                    material_names.insert(id, m.name.clone());
                    materials.insert(id, m);
                }
            }
            "FxEffectDef" if want_weapons_sounds => {
                if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                    effect_names.insert(id, n);
                }
            }
            "LoadedSound" if want_weapons_sounds => {
                if let Some(off) = v.member("LoadedSound", "name")
                    && let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p))
                {
                    loaded_sounds.insert(id, n);
                }
            }
            "XModel" if want_models || want_model_names => {
                if want_model_names {
                    if let Some(off) = v.member("XModel", "name")
                        && let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p))
                    {
                        model_names.insert(id, n);
                    }
                } else if let Some(m) = read_xmodel(game, v, hdr, zone_name, &materials) {
                    model_names.insert(id, m.name.clone());
                    out.models.push(m);
                }
            }
            "XAnimParts" if want_anims => {
                let strings = cached_strings.get_or_insert_with(|| v.script_strings());
                if let Some(raw) = read_xanim(game, v, hdr, strings) {
                    let bone_count = raw.bone_names.len();
                    let name = raw.name.clone();
                    let anim = raw.decode().map_err(|e| format!("{e:#}"));
                    out.anims.push(ExtractedAnim { name, zone: zone_name.to_string(), bone_count, anim });
                }
            }
            "snd_alias_list_t" if want_weapons_sounds => {
                read_sound_aliases(game, v, hdr, zone_name, &loaded_sounds, &mut out.sound_aliases);
            }
            "WeaponDef" if want_weapons_sounds && matches!(game, Game::Iw3 | Game::T4) => {
                let strings = cached_strings.get_or_insert_with(|| v.script_strings());
                if let Some(w) = read_weapon(game, v, hdr, zone_name, strings, &model_names, &material_names, &effect_names) {
                    out.weapons.push(w);
                }
            }
            "WeaponVariantDef" if want_weapons_sounds && game == Game::T5 => {
                let strings = cached_strings.get_or_insert_with(|| v.script_strings());
                if let Some(w) = read_weapon(game, v, hdr, zone_name, strings, &model_names, &material_names, &effect_names) {
                    out.weapons.push(w);
                }
            }
            "WeaponCompleteDef" if want_weapons_sounds && matches!(game, Game::Iw4 | Game::Iw5) => {
                let strings = cached_strings.get_or_insert_with(|| v.script_strings());
                if let Some(w) = read_weapon(game, v, hdr, zone_name, strings, &model_names, &material_names, &effect_names) {
                    out.weapons.push(w);
                }
            }
            _ => {}
        }
    };

    let report = walk_with(game, zone, Some(&mut hook));
    if let Some(fail) = report.failure {
        out.walk_failure = Some(format!("asset {} ({}) at {:#x}: {}", fail.asset_index, fail.ty, fail.offset, fail.reason));
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------- NX1 (Xbox 360 big-endian)

fn be_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be_i16(b: &[u8]) -> i16 {
    i16::from_be_bytes([b[0], b[1]])
}

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be_i32(b: &[u8]) -> i32 {
    i32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be_f32(b: &[u8]) -> f32 {
    f32::from_bits(be_u32(b))
}

fn read_nx1_material(v: &super::schema_walk::View<'_, '_>, hdr: u32, images: &HashMap<u32, String>) -> Option<(ExportMaterial, Vec<crate::modelindex::Texture>)> {
    let name_ptr = v.ptr(hdr + v.member("Material", "info")?)?;
    let name = v.cstr(name_ptr)?.trim_start_matches(',').to_string();
    if name.is_empty() {
        return None;
    }
    let mut mat = ExportMaterial { name, ..Default::default() };

    if let Some(ts_off) = v.member("Material", "techniqueSet") {
        if let Some(ts_ptr) = v.ptr(hdr + ts_off).filter(|&p| p != 0) {
            if let Some(ts_name_ptr) = v.ptr(ts_ptr) {
                mat.techset = v.cstr(ts_name_ptr);
            }
        }
    }

    let sb_count = v.member("Material", "stateBitsCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as usize;
    let sb_table = v.member("Material", "stateBitsTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if sb_count > 0 && sb_table != 0 {
        let sb_stride = v.struct_size("GfxStateBits").unwrap_or(12);
        let sort_key = v
            .member("Material", "info")
            .and_then(|info| v.member("MaterialInfo", "sortKey").map(|sk| info + sk))
            .and_then(|o| v.u8(hdr + o))
            .unwrap_or(0);
        if let Some(entries_off) = v.member("Material", "stateBitsEntry") {
            let entries_len = v
                .member("Material", "textureCount")
                .and_then(|tc| tc.checked_sub(entries_off))
                .unwrap_or(48)
                .clamp(8, 64) as usize;
            let lit_start = if entries_len <= 36 { 7usize } else { 9usize };
            let entries_base = hdr + entries_off;
            let picked = (lit_start..entries_len)
                .chain(4..lit_start)
                .chain(0..4)
                .find_map(|slot| {
                    let idx = v.u8(entries_base + slot as u32)? as usize;
                    (idx != 255 && idx < sb_count).then_some((slot, idx))
                });
            if let Some((slot, idx)) = picked {
                let at = sb_table + idx as u32 * sb_stride;
                if let (Some(b0), Some(b1)) = (v.u32(at), v.u32(at + 4)) {
                    let norm_tech = if slot >= lit_start { 9 } else if slot >= 4 { 4 } else { slot as u8 };
                    mat.state = Some(MaterialState::from_packed_words(sort_key, b0, b1, norm_tech));
                }
            }
        }
    }

    let c_count = v.member("Material", "constantCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32;
    let c_table = v.member("Material", "constantTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if c_count > 0 && c_count <= 64 && c_table != 0 {
        let c_stride = v.struct_size("MaterialConstantDef").unwrap_or(32);
        let name_off = v.member("MaterialConstantDef", "name").unwrap_or(4);
        let lit_off = v.member("MaterialConstantDef", "literal").unwrap_or(16);
        for i in 0..c_count {
            let at = c_table + i * c_stride;
            if let Some(raw) = v.bytes(at + name_off, 12) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let cname = String::from_utf8_lossy(&raw[..end]).into_owned();
                if let (Some(f0), Some(f1), Some(f2), Some(f3)) = (v.f32(at + lit_off), v.f32(at + lit_off + 4), v.f32(at + lit_off + 8), v.f32(at + lit_off + 12)) {
                    mat.constants.push((cname, [f0, f1, f2, f3]));
                }
            }
        }
    }

    let mut raw_textures = Vec::new();
    let tex_count = v.member("Material", "textureCount").and_then(|o| v.u8(hdr + o)).unwrap_or(0) as u32;
    let tex_table = v.member("Material", "textureTable").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
    if tex_count > 0 && tex_count <= 64 && tex_table != 0 {
        let stride = v.struct_size("MaterialTextureDef").unwrap_or(16);
        let sem_off = v.member("MaterialTextureDef", "m_semantic").or_else(|| v.member("MaterialTextureDef", "semantic"))?;
        let u_off = v.member("MaterialTextureDef", "u").unwrap_or(8);
        let sampler_off = v.member("MaterialTextureDef", "samplerState").unwrap_or(6);
        let hash_off = v.member("MaterialTextureDef", "nameHash").unwrap_or(0);
        for i in 0..tex_count {
            let d = tex_table + i * stride;
            let Some(sem) = v.u8(d + sem_off) else { continue };
            let sampler = v.u8(d + sampler_off).unwrap_or(0);
            let hash = v.u32(d + hash_off).unwrap_or(0);
            let img = if sem == 11 {
                None
            } else {
                v.asset_id_at_slot(d + u_off)
                    .and_then(|id| images.get(&id))
                    .map(|s| s.trim_start_matches(',').to_string())
                    .filter(|s| !s.is_empty())
            };
            raw_textures.push(crate::modelindex::Texture { semantic: sem, sampler, hash, image: img.clone() });
            if let Some(img) = img {
                match sem {
                    SEMANTIC_COLOR if mat.textures.color.is_none() => mat.textures.color = Some(img),
                    SEMANTIC_DETAIL if mat.textures.detail.is_none() => mat.textures.detail = Some(img),
                    SEMANTIC_NORMAL if mat.textures.normal.is_none() => mat.textures.normal = Some(img),
                    SEMANTIC_SPECULAR if mat.textures.spec.is_none() => mat.textures.spec = Some(img),
                    _ => {
                        if mat.textures.color.is_none() && (0x0C..=0x1B).contains(&sem) {
                            mat.textures.color = Some(img);
                        } else {
                            mat.textures.extra.push((sem, img));
                        }
                    }
                }
            }
        }
    }
    Some((mat, raw_textures))
}

fn read_nx1_xsurface(v: &super::schema_walk::View<'_, '_>, s: u32, name: String, mat_slot: usize) -> Option<Part> {
    use super::t6_models::{half_to_f32, unpack_unit_vec};
    let vert_count = v.u16(s + v.member("XSurface", "vertCount")?)? as usize;
    let tri_count = v.u16(s + v.member("XSurface", "triCount")?)? as usize;
    let rigid_count = v.u32(s + v.member("XSurface", "vertListCount")?)? as usize;
    let verts_ptr = v.ptr(s + v.member("XSurface", "verts0")?)?;
    let tris_ptr = v.ptr(s + v.member("XSurface", "triIndices")?)?;
    if vert_count == 0 || tri_count == 0 || verts_ptr == 0 || tris_ptr == 0 {
        return None;
    }

    let vstride = v.struct_size("GfxPackedVertex").unwrap_or(32) as usize;
    let vbytes = v.bytes(verts_ptr, vert_count * vstride)?;
    let unit = |vec: [f32; 3]| -> [f32; 3] {
        let l = (vec[0] * vec[0] + vec[1] * vec[1] + vec[2] * vec[2]).sqrt();
        if l > 1e-6 { [vec[0] / l, vec[1] / l, vec[2] / l] } else { vec }
    };
    let mut vertices = Vec::with_capacity(vert_count);
    for b in vbytes.chunks_exact(vstride) {
        let p_uv = be_u32(&b[20..24]);
        vertices.push(crate::model::Vertex {
            pos: [be_f32(&b[0..4]), be_f32(&b[4..8]), be_f32(&b[8..12])],
            binormal_sign: be_f32(&b[12..16]),
            color: [b[16], b[17], b[18], b[19]],
            uv: [half_to_f32((p_uv >> 16) as u16), half_to_f32((p_uv & 0xFFFF) as u16)],
            normal: unit(unpack_unit_vec(be_u32(&b[24..28]))),
            tangent: unit(unpack_unit_vec(be_u32(&b[28..32]))),
        });
    }

    let tbytes = v.bytes(tris_ptr, tri_count * 6)?;
    let faces: Vec<[u32; 3]> = tbytes
        .chunks_exact(6)
        .map(|t| [be_u16(&t[0..2]) as u32, be_u16(&t[2..4]) as u32, be_u16(&t[4..6]) as u32])
        .filter(|t| t.iter().all(|&i| (i as usize) < vertices.len()))
        .collect();
    if faces.is_empty() {
        return None;
    }

    let mut rigid = Vec::new();
    let rigid_ptr = v.ptr(s + v.member("XSurface", "vertList")?)?;
    if rigid_count > 0 && rigid_ptr != 0 {
        let rstride = v.struct_size("XRigidVertList").unwrap_or(12) as usize;
        if let Some(rbytes) = v.bytes(rigid_ptr, rigid_count * rstride) {
            for r in rbytes.chunks_exact(rstride) {
                rigid.push(crate::model::Rigid {
                    bone_offset: be_u16(&r[0..2]),
                    vert_count: be_u16(&r[2..4]),
                    tri_offset: be_u16(&r[4..6]),
                    tri_count: be_u16(&r[6..8]),
                });
            }
        }
    }

    let mut blend_counts = [0u16; 4];
    let mut blend = Vec::new();
    let vinfo = s + v.member("XSurface", "vertInfo")?;
    for k in 0..4 {
        blend_counts[k] = v.u16(vinfo + 2 * k as u32).unwrap_or(0);
    }
    let blend_words: usize = (0..4).map(|k| blend_counts[k] as usize * (2 * k + 1)).sum();
    let blend_ptr = v.member("XSurfaceVertexInfo", "vertsBlend").and_then(|o| v.ptr(vinfo + o)).unwrap_or(0);
    if blend_words > 0 && blend_ptr != 0 {
        if let Some(bbytes) = v.bytes(blend_ptr, blend_words * 2) {
            blend = bbytes.chunks_exact(2).map(be_u16).collect();
        }
    }

    let surf = Surface { vertices, indices: Vec::new(), rigid, blend_counts, blend, header: [0; 84] };
    let weights = surf.skin_weights();
    Some(Part {
        name,
        positions: surf.vertices.iter().map(|vx| vx.pos).collect(),
        normals: surf.vertices.iter().map(|vx| vx.normal).collect(),
        uvs: surf.vertices.iter().map(|vx| vx.uv).collect(),
        uvs1: Vec::new(),
        colors: surf.vertices.iter().map(|vx| vx.color).collect(),
        weights: weights.into_iter().map(|w| if w.is_empty() { vec![(0, 1.0)] } else { w }).collect(),
        faces,
        material: mat_slot,
    })
}

fn read_nx1_xmodel(v: &super::schema_walk::View<'_, '_>, hdr: u32, zone: &str, materials: &HashMap<u32, ExportMaterial>) -> Option<ExtractedModel> {
    let m = |n: &str| v.member("XModel", n);
    let name = v.cstr(v.ptr(hdr + m("name")?)?)?;
    if name.is_empty() {
        return None;
    }
    let num_bones = v.u8(hdr + m("numBones")?)? as usize;
    let num_roots = v.u8(hdr + m("numRootBones")?)? as usize;
    let num_surfs = v.u8(hdr + m("numsurfs")?)? as usize;
    let strings = v.script_strings();

    let mut model = ExtractedModel { name: name.clone(), zone: zone.to_string(), ..Default::default() };

    let (names, parents, quats, trans, base) = (
        v.ptr(hdr + m("boneNames")?)?,
        v.ptr(hdr + m("parentList")?)?,
        v.ptr(hdr + m("quats")?)?,
        v.ptr(hdr + m("trans")?)?,
        v.ptr(hdr + m("baseMat")?)?,
    );
    if num_bones > 0 && names != 0 && base != 0 {
        for b in 0..num_bones {
            let sidx = v.u16(names + 2 * b as u32)? as usize;
            let bone_name = strings.get(sidx).cloned().unwrap_or_else(|| format!("bone_{b}"));
            let root = b < num_roots;
            let parent = if root || parents == 0 {
                -1
            } else {
                let p = b as i32 - v.u8(parents + (b - num_roots) as u32)? as i32;
                if p >= 0 && (p as usize) < num_bones { p } else { -1 }
            };
            let mat_at = base + 32 * b as u32;
            let global = (
                [v.f32(mat_at + 16)?, v.f32(mat_at + 20)?, v.f32(mat_at + 24)?],
                [v.f32(mat_at)?, v.f32(mat_at + 4)?, v.f32(mat_at + 8)?, v.f32(mat_at + 12)?],
            );
            let local = if root || quats == 0 || trans == 0 {
                ([0.0; 3], [0.0, 0.0, 0.0, 1.0])
            } else {
                let k = (b - num_roots) as u32;
                let q = |c: u32| v.u16(quats + 8 * k + 2 * c).map(|w| w as i16 as f32 / 32767.0);
                ([v.f32(trans + 12 * k)?, v.f32(trans + 12 * k + 4)?, v.f32(trans + 12 * k + 8)?], [q(0)?, q(1)?, q(2)?, q(3)?])
            };
            model.bones.push(ExportBone { name: bone_name, parent, local, global });
        }
    }

    let handles = v.ptr(hdr + m("materialHandles")?)?;
    for i in 0..num_surfs as u32 {
        let mat = if handles == 0 {
            ExportMaterial { name: format!("material_{i}"), ..Default::default() }
        } else {
            v.asset_id_at_slot(handles + 4 * i)
                .and_then(|id| materials.get(&id).cloned())
                .unwrap_or_else(|| ExportMaterial { name: format!("material_{i}"), ..Default::default() })
        };
        model.materials.push(mat);
    }

    let num_lods = (v.u8(hdr + m("numLods")?)? as usize).min(4);
    let lod_base = hdr + m("lodInfo")?;
    let lod_stride = v.struct_size("XModelLodInfo")?;
    let lod_dist_off = v.member("XModelLodInfo", "dist")?;
    let lod_nsurf_off = v.member("XModelLodInfo", "numsurfs")?;
    let lod_sidx_off = v.member("XModelLodInfo", "surfIndex")?;
    let ms_off = v.member("XModelLodInfo", "modelSurfs");
    let ms_surfs_off = v.member("XModelSurfs", "surfs");
    let direct_surfs_off = v.member("XModelLodInfo", "surfs");
    let ssz = v.struct_size("XSurface")?;

    for l in 0..num_lods {
        let r = lod_base + lod_stride * l as u32;
        let dist = v.f32(r + lod_dist_off).unwrap_or(0.0);
        let count = v.u16(r + lod_nsurf_off).unwrap_or(0) as usize;
        let first = v.u16(r + lod_sidx_off).unwrap_or(0) as usize;
        let surfs_ptr = ms_off
            .and_then(|o| v.ptr(r + o))
            .filter(|&p| p != 0)
            .and_then(|ms| ms_surfs_off.and_then(|o| v.ptr(ms + o)))
            .filter(|&p| p != 0)
            .or_else(|| direct_surfs_off.and_then(|o| v.ptr(r + o)))
            .unwrap_or(0);
        let mut parts = Vec::new();
        if surfs_ptr != 0 {
            for k in 0..count {
                let abs = first + k;
                if let Some(p) = read_nx1_xsurface(v, surfs_ptr + (k as u32) * ssz, format!("{name}_{abs}"), abs) {
                    parts.push(p);
                }
            }
        }
        model.lods.push(ExtractedLod { dist, parts });
    }
    Some(model)
}

fn read_nx1_xanim(v: &super::schema_walk::View<'_, '_>, hdr: u32, strings: &[String]) -> Option<RawAnim> {
    let m = |n: &str| v.member("XAnimParts", n);
    let u16f = |n: &str| v.u16(hdr + m(n)?);
    let name = v.cstr(v.ptr(hdr + m("name")?)?)?;
    if name.is_empty() {
        return None;
    }
    let num_frames = u16f("numframes")?;
    let looped = (v.u8(hdr + m("flags")?)? & 1) != 0;
    let bc_off = m("boneCount")?;
    let bone_counts: Vec<u8> = (0..10).map(|i| v.u8(hdr + bc_off + i)).collect::<Option<_>>()?;
    let notify_count = v.u8(hdr + m("notifyCount")?)? as u32;
    let asset_type = v.u8(hdr + m("assetType")?)?;
    let framerate = v.f32(hdr + m("framerate")?)?;

    let mut header = vec![0u8; 88];
    header[14..16].copy_from_slice(&num_frames.to_le_bytes());
    header[16] = looped as u8;
    header[17..27].copy_from_slice(&bone_counts);
    header[28] = asset_type;
    header[40..44].copy_from_slice(&framerate.to_le_bytes());
    let total = bone_counts[9] as u32;

    let array = |ptr: &str, count: u32, width: u32| -> Option<Vec<u8>> {
        let p = v.ptr(hdr + m(ptr)?)?;
        if p == 0 || count == 0 {
            return Some(Vec::new());
        }
        Some(v.bytes(p, (count * width) as usize)?.to_vec())
    };
    let width = if num_frames < 256 { 1 } else { 2 };
    let index_count = v.u32(hdr + m("indexCount")?)?;
    let idx_ptr = v.ptr(hdr + m("indices")?)?;
    let indices: Vec<u16> = if idx_ptr == 0 || index_count == 0 {
        Vec::new()
    } else {
        let b = v.bytes(idx_ptr, (index_count * width) as usize)?;
        if width == 1 {
            b.iter().map(|&x| x as u16).collect()
        } else {
            b.chunks_exact(2).map(be_u16).collect()
        }
    };

    let names_ptr = v.ptr(hdr + m("names")?)?;
    let mut bone_names = Vec::new();
    for i in 0..total {
        let s = if names_ptr == 0 { 0 } else { v.u16(names_ptr + 2 * i)? as usize };
        bone_names.push(strings.get(s).cloned().unwrap_or_default());
    }
    let mut notifies = Vec::new();
    let notify_ptr = v.ptr(hdr + m("notify")?)?;
    let n_stride = v.struct_size("XAnimNotifyInfo").unwrap_or(8);
    let n_time_off = v.member("XAnimNotifyInfo", "time").unwrap_or(4);
    if notify_ptr != 0 {
        for i in 0..notify_count {
            let at = notify_ptr + n_stride * i;
            notifies.push((strings.get(v.u16(at)? as usize).cloned().unwrap_or_default(), v.f32(at + n_time_off)?));
        }
    }

    let mut raw = RawAnim {
        name,
        header,
        bone_names,
        notifies,
        data_byte: array("dataByte", u16f("dataByteCount")? as u32, 1)?,
        data_short: array("dataShort", u16f("dataShortCount")? as u32, 2)?.chunks_exact(2).map(be_i16).collect(),
        data_int: array("dataInt", u16f("dataIntCount")? as u32, 4)?.chunks_exact(4).map(be_i32).collect(),
        random_short: array("randomDataShort", v.u32(hdr + m("randomDataShortCount")?)?, 2)?.chunks_exact(2).map(be_i16).collect(),
        random_byte: array("randomDataByte", u16f("randomDataByteCount")? as u32, 1)?,
        indices,
        delta: [None, None, None],
    };

    // Convert big-endian delta payloads into the little-endian layout `RawAnim::decode` expects.
    let delta_ptr = v.ptr(hdr + m("deltaPart")?)?;
    if delta_ptr != 0 {
        let dm = |n: &str| v.member("XAnimDeltaPart", n);
        let slots = [
            dm("trans").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
            dm("quat2").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
            dm("quat").and_then(|o| v.ptr(delta_ptr + o)).unwrap_or(0),
        ];
        for (i, &t) in slots.iter().enumerate() {
            if t == 0 {
                continue;
            }
            let size = v.u16(t)? as usize;
            let small_byte = v.u8(t + 2).unwrap_or(0);
            let mut dheader = vec![0u8; 4];
            dheader[0..2].copy_from_slice(&(size as u16).to_le_bytes());
            dheader[2] = small_byte;
            dheader[3] = v.u8(t + 3).unwrap_or(0);
            let u = t + v.member(["XAnimPartTrans", "XAnimDeltaPartQuat2", "XAnimDeltaPartQuat"][i], "u")?;
            let mut d = RawDelta { header: dheader, ..Default::default() };
            if size == 0 {
                if i == 0 {
                    for k in 0..3u32 {
                        d.constant.extend_from_slice(&v.f32(u + 4 * k)?.to_le_bytes());
                    }
                } else {
                    let shorts = if i == 1 { 2u32 } else { 4u32 };
                    for k in 0..shorts {
                        d.constant.extend_from_slice(&(v.u16(u + 2 * k)? as i16).to_le_bytes());
                    }
                }
            } else {
                let count = size + 1;
                let (fstruct, foff_end) = if i == 0 {
                    ("XAnimPartTransFrames", v.member("XAnimPartTransFrames", "indices")?)
                } else {
                    ("XAnimDeltaPartQuatDataFrames", v.member("XAnimDeltaPartQuatDataFrames", "indices")?)
                };
                if i == 0 {
                    // 6 floats (mins[3], size[3]) + 4-byte placeholder
                    for k in 0..6u32 {
                        d.frames.extend_from_slice(&v.f32(u + 4 * k)?.to_le_bytes());
                    }
                    d.frames.resize(foff_end as usize, 0);
                } else {
                    d.frames.resize(foff_end as usize, 0);
                }
                let raw_idx = v.bytes(u + foff_end, count * width as usize)?;
                if width == 1 {
                    d.indices = raw_idx.to_vec();
                } else {
                    for ch in raw_idx.chunks_exact(2) {
                        d.indices.extend_from_slice(&be_u16(ch).to_le_bytes());
                    }
                }
                let frames_ptr = v.ptr(u + v.member(fstruct, "frames")?)?;
                if frames_ptr != 0 {
                    let small = small_byte != 0;
                    if i == 0 && small {
                        d.data = v.bytes(frames_ptr, count * 3)?.to_vec();
                    } else {
                        let shorts = match i {
                            0 => 3,
                            1 => 2,
                            _ => 4,
                        };
                        let raw_d = v.bytes(frames_ptr, count * shorts * 2)?;
                        for ch in raw_d.chunks_exact(2) {
                            d.data.extend_from_slice(&be_u16(ch).to_le_bytes());
                        }
                    }
                }
            }
            raw.delta[i] = Some(d);
        }
    }
    Some(raw)
}

fn read_nx1_weapon(
    v: &super::schema_walk::View<'_, '_>,
    hdr: u32,
    zone: &str,
    strings: &[String],
    models: &HashMap<u32, String>,
    materials: &HashMap<u32, String>,
    effects: &HashMap<u32, String>,
) -> Option<WeaponBundle> {
    let name = v.ptr(hdr + v.member("WeaponCompleteDef", "szInternalName")?).and_then(|p| v.cstr(p))?;
    if name.is_empty() {
        return None;
    }
    let display_name = v.member("WeaponCompleteDef", "szDisplayName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).unwrap_or_default();
    let def_hdr = v.ptr(hdr + v.member("WeaponCompleteDef", "weapDef")?).filter(|&p| p != 0)?;

    let read_name = |slot: u32, map: &HashMap<u32, String>| -> Option<String> {
        if let Some(id) = v.asset_id_at_slot(slot) {
            if let Some(n) = map.get(&id) {
                return Some(n.clone());
            }
        }
        let p = v.ptr(slot).filter(|&p| p != 0)?;
        v.ptr(p).and_then(|np| v.cstr(np))
    };

    let mut b = WeaponBundle {
        name,
        display_name,
        zone: zone.to_string(),
        game: "nx1".to_string(),
        ..Default::default()
    };
    if let Some(off) = v.member("WeaponDef", "gunXModel") {
        if let Some(arr) = v.ptr(def_hdr + off).filter(|&p| p != 0) {
            for i in 0..16u32 {
                if let Some(mn) = read_name(arr + 4 * i, models) {
                    push_unique(&mut b.viewmodels, mn);
                }
            }
        }
    }
    if let Some(off) = v.member("WeaponDef", "worldModel") {
        if let Some(arr) = v.ptr(def_hdr + off).filter(|&p| p != 0) {
            for i in 0..16u32 {
                if let Some(mn) = read_name(arr + 4 * i, models) {
                    push_unique(&mut b.worldmodels, mn);
                }
            }
        }
    }
    if let Some(off) = v.member("WeaponDef", "handXModel") {
        b.hand_model = read_name(def_hdr + off, models).map(|s| s.trim_start_matches(',').to_string());
    }
    if let Some(off) = v.member("WeaponCompleteDef", "szXAnims") {
        if let Some(arr) = v.ptr(hdr + off).filter(|&p| p != 0) {
            for i in 0..42u32 {
                if let Some(aname) = v.ptr(arr + 4 * i).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) {
                    b.anims.push(WeaponSlotAnim { slot: weap_anim_slot_name(i as usize), anim_name: aname });
                }
            }
        }
    }
    if let Some(ht_off) = v.member("WeaponCompleteDef", "hideTags") {
        if let Some(arr) = v.ptr(hdr + ht_off).filter(|&p| p != 0) {
            for i in 0..32u32 {
                let Some(idx) = v.u16(arr + 2 * i) else { break };
                if idx != 0 {
                    if let Some(tag) = strings.get(idx as usize).filter(|s| !s.is_empty()) {
                        push_unique(&mut b.hide_tags, tag.clone());
                    }
                }
            }
        }
    }
    for field in ["viewFlashEffect", "worldFlashEffect", "viewShellEjectEffect", "worldShellEjectEffect", "projExplosionEffect"] {
        if let Some(off) = v.member("WeaponDef", field) {
            if let Some(fx) = read_name(def_hdr + off, effects) {
                push_role_unique(&mut b.effects, field, fx);
            }
        }
    }
    for field in ["reticleCenter", "reticleSide", "hudIcon", "pickupIcon", "ammoCounterIcon", "killIcon", "dpadIcon"] {
        if let Some(off) = v.member("WeaponDef", field).or_else(|| v.member("WeaponCompleteDef", field)) {
            let base = if v.member("WeaponDef", field).is_some() { def_hdr } else { hdr };
            if let Some(mn) = read_name(base + off, materials) {
                push_role_unique(&mut b.materials, field, mn);
            }
        }
    }
    Some(b)
}

/// Reads models, animations, sound aliases, and weapons from a Future Warfare (NX1, Xbox 360) fastfile.
pub fn read_nx1_zone(path: &Path) -> Result<ZoneAssets> {
    let raw = std::fs::read(path)?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = super::schema_walk::ZoneImage::open(super::schema_walk::Game::Nx1, &stem, &raw)?;

    let mut out = ZoneAssets::default();
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut materials: HashMap<u32, ExportMaterial> = HashMap::new();
    let mut material_names: HashMap<u32, String> = HashMap::new();
    let mut model_names: HashMap<u32, String> = HashMap::new();
    let mut effect_names: HashMap<u32, String> = HashMap::new();
    let mut loaded_sounds: HashMap<u32, String> = HashMap::new();

    let mut hook = |v: &super::schema_walk::View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        match ty {
            "GfxImage" => {
                if let Some(off) = v.member("GfxImage", "name") {
                    if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                        images.insert(id, n);
                    }
                }
            }
            "Material" => {
                if let Some((m, _)) = read_nx1_material(v, hdr, &images) {
                    material_names.insert(id, m.name.clone());
                    materials.insert(id, m);
                }
            }
            "FxEffectDef" => {
                if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                    effect_names.insert(id, n);
                }
            }
            "LoadedSound" => {
                if let Some(off) = v.member("LoadedSound", "p_name") {
                    if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                        loaded_sounds.insert(id, n);
                    }
                }
            }
            "XModel" => {
                if let Some(m) = read_nx1_xmodel(v, hdr, &zone_name, &materials) {
                    model_names.insert(id, m.name.clone());
                    out.models.push(m);
                }
            }
            "XAnimParts" => {
                let strings = v.script_strings();
                if let Some(raw_anim) = read_nx1_xanim(v, hdr, &strings) {
                    let bone_count = raw_anim.bone_names.len();
                    let name = raw_anim.name.clone();
                    let anim = raw_anim.decode().map_err(|e| format!("{e:#}"));
                    out.anims.push(ExtractedAnim { name, zone: zone_name.clone(), bone_count, anim });
                }
            }
            "SndAliasList" => {
                if let (Some(head), Some(cnt)) = (
                    v.member("SndAliasList", "p_head").and_then(|o| v.ptr(hdr + o)).filter(|&p| p != 0),
                    v.member("SndAliasList", "count").and_then(|o| v.u32(hdr + o)),
                ) {
                    let stride = v.struct_size("SndAlias").unwrap_or(116);
                    let list_name = v.member("SndAliasList", "p_aliasName").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p));
                    for i in 0..cnt.min(256) {
                        let a = head + i * stride;
                        let Some(alias_name) = v.member("SndAlias", "p_aliasName").and_then(|o| v.ptr(a + o)).and_then(|p| v.cstr(p)).or_else(|| list_name.clone()) else { continue };
                        let mut sound_file = String::new();
                        let mut is_streamed = false;
                        if let Some(sf) = v.member("SndAlias", "p_soundFile").and_then(|o| v.ptr(a + o)).filter(|&p| p != 0) {
                            let ty = v.u8(sf).unwrap_or(0);
                            if ty == 1 {
                                if let Some(sid) = v.asset_id_at_slot(sf + 4) {
                                    if let Some(n) = loaded_sounds.get(&sid) {
                                        sound_file = n.clone();
                                    }
                                }
                            } else if ty == 2 {
                                is_streamed = true;
                            }
                        }
                        out.sound_aliases.push(SoundAliasDef {
                            alias_name,
                            sound_file,
                            is_streamed,
                            vol_min: v.member("SndAlias", "volMin").and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                            vol_max: v.member("SndAlias", "volMax").and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                            pitch_min: v.member("SndAlias", "pitchMin").and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                            pitch_max: v.member("SndAlias", "pitchMax").and_then(|o| v.f32(a + o)).unwrap_or(1.0),
                            dist_min: v.member("SndAlias", "distMin").and_then(|o| v.f32(a + o)).unwrap_or(100.0),
                            dist_max: v.member("SndAlias", "distMax").and_then(|o| v.f32(a + o)).unwrap_or(1000.0),
                            looping: v.member("SndAlias", "flags").and_then(|o| v.u32(a + o)).unwrap_or(0) & 1 != 0,
                            secondary_alias: v.member("SndAlias", "p_secondaryAliasName").and_then(|o| v.ptr(a + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
                            zone: zone_name.clone(),
                        });
                    }
                }
            }
            "WeaponCompleteDef" => {
                let strings = v.script_strings();
                if let Some(w) = read_nx1_weapon(v, hdr, &zone_name, &strings, &model_names, &material_names, &effect_names) {
                    out.weapons.push(w);
                }
            }
            _ => {}
        }
    };
    let report = super::schema_walk::walk_with(super::schema_walk::Game::Nx1, &zone, Some(&mut hook));
    if let Some(fail) = report.failure {
        out.walk_failure = Some(format!("asset {} ({}) at {:#x}: {}", fail.asset_index, fail.ty, fail.offset, fail.reason));
    }
    Ok(out)
}

/// Reads every `Material` of an NX1 zone for the Materials tab.
pub fn read_nx1_materials(path: &Path) -> Result<Vec<crate::modelindex::Material>> {
    let raw = std::fs::read(path)?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = super::schema_walk::ZoneImage::open(super::schema_walk::Game::Nx1, &stem, &raw)?;
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut out = Vec::new();
    let mut hook = |v: &super::schema_walk::View<'_, '_>, ty: &str, hdr: u32, id: u32| {
        if ty == "GfxImage" {
            if let Some(off) = v.member("GfxImage", "name") {
                if let Some(n) = v.ptr(hdr + off).and_then(|p| v.cstr(p)) {
                    images.insert(id, n);
                }
            }
        } else if ty == "Material" {
            if let Some((m, textures)) = read_nx1_material(v, hdr, &images) {
                out.push(crate::modelindex::Material {
                    name: m.name,
                    textures,
                    techset: m.techset,
                    render: m.state,
                    constants: m.constants,
                });
            }
        }
    };
    let _ = super::schema_walk::walk_with(super::schema_walk::Game::Nx1, &zone, Some(&mut hook));
    Ok(out)
}

/// Reads every loaded XMA2/PCM sound from an NX1 fastfile.
pub fn read_nx1_sounds(path: &Path) -> Result<Vec<crate::sound::Sound>> {
    let raw = std::fs::read(path)?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zname = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = super::schema_walk::ZoneImage::open(super::schema_walk::Game::Nx1, &stem, &raw)?;
    let mut out = Vec::new();
    let mut hook = |v: &super::schema_walk::View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        if ty != "LoadedSound" {
            return;
        }
        let Some(name) = v.member("LoadedSound", "p_name").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()) else {
            return;
        };
        let sound_base = hdr + v.member("LoadedSound", "sound").unwrap_or(4);
        let data_ptr = v.ptr(sound_base).unwrap_or(0);
        let data_len = v.u32(sound_base + 4).unwrap_or(0) as usize;
        if data_ptr == 0 || data_len == 0 || data_len > 64 * 1024 * 1024 {
            return;
        }
        let Some(data) = v.bytes(data_ptr, data_len).map(|b| b.to_vec()) else { return };
        let fmt_base = sound_base + 8;
        let raw_tag = v.u16(fmt_base).unwrap_or(0x0166);
        let format = if raw_tag == 0x0166 || raw_tag == 0x0165 { crate::sab::CODEC_XMA } else { raw_tag };
        let channels = v.u16(fmt_base + 2).unwrap_or(1).max(1);
        let rate = v.u32(fmt_base + 4).unwrap_or(44100).max(8000);
        let block_align = v.u16(fmt_base + 12).unwrap_or(0);
        let bits = v.u16(fmt_base + 14).unwrap_or(16);
        out.push(crate::sound::Sound {
            name,
            zone: zname.clone(),
            format,
            channels,
            rate,
            bits,
            block_align,
            data,
        });
    };
    let _ = super::schema_walk::walk_with(super::schema_walk::Game::Nx1, &zone, Some(&mut hook));
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------- Inline GfxImage extraction

/// An inline (non-streamed) `GfxImage` extracted from a zone and wrapped in a valid IWI v8 byte buffer
/// so `source::Catalog`, the Images tab, and exporters decode it identically to loose `.iwi` files.
#[derive(Clone, Debug)]
pub struct InlineZoneImage {
    pub name: String,
    pub iwi_bytes: Vec<u8>,
}

fn build_iwi_v8_single_mip(fmt: crate::iwi::Format, width: u16, height: u16, depth: u16, is_cube: bool, mip0: &[u8]) -> Vec<u8> {
    // IWI v8 32-byte header: magic "IWi\x08", u32 flags (bit 1 = no mipmaps, bit 16 = cubemap),
    // u8 format, u8 pad, u16 w, u16 h, u16 depth, 4x u32 file_size_for_picmip.
    let flags: u32 = 2 | if is_cube { 1 << 16 } else { 0 };
    let total = (32 + mip0.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"IWi\x08");
    out.extend_from_slice(&flags.to_le_bytes());
    out.push(fmt.code());
    out.push(0);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&depth.max(1).to_le_bytes());
    for _ in 0..4 {
        out.extend_from_slice(&total.to_le_bytes());
    }
    out.extend_from_slice(mip0);
    out
}

fn mip0_byte_size(fmt: crate::iwi::Format, w: usize, h: usize) -> Option<usize> {
    use crate::iwi::Format;
    match fmt {
        Format::Dxt1 => Some(w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * 8),
        Format::Dxt3 | Format::Dxt5 | Format::Dxn => Some(w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * 16),
        Format::Bgra => Some(w * h * 4),
        Format::Bgr => Some(w * h * 3),
        Format::LumAlpha => Some(w * h * 2),
        Format::Lum | Format::Alpha | Format::R8 => Some(w * h),
        _ => None,
    }
}

fn d3d_or_dxgi_to_iwi(game: Game, format: u32) -> Option<crate::iwi::Format> {
    use crate::iwi::Format;
    if game == Game::T6 {
        match format {
            70 | 71 | 72 => Some(Format::Dxt1),
            73 | 74 | 75 => Some(Format::Dxt3),
            76 | 77 | 78 => Some(Format::Dxt5),
            82 | 83 | 84 => Some(Format::Dxn),
            87 | 88 | 91 => Some(Format::Bgra),
            61 | 65 => Some(Format::Alpha),
            _ => None,
        }
    } else {
        match format {
            0x3154_5844 => Some(Format::Dxt1), // DXT1
            0x3354_5844 => Some(Format::Dxt3), // DXT3
            0x3554_5844 => Some(Format::Dxt5), // DXT5
            0x3249_5441 => Some(Format::Dxn),  // ATI2 / DXN
            21 | 22 => Some(Format::Bgra),     // A8R8G8B8 / X8R8G8B8
            20 => Some(Format::Bgr),           // R8G8B8
            51 => Some(Format::LumAlpha),      // A8L8
            50 => Some(Format::Lum),           // L8
            28 => Some(Format::Alpha),         // A8
            _ => None,
        }
    }
}

/// Reads inline (embedded `GfxImageLoadDef`) images from an IW3, IW4, IW5, or T6 fastfile.
pub fn read_inline_images(game: Game, path: &Path) -> Result<Vec<InlineZoneImage>> {
    let zone = ZoneImage::open_shared(game, path)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut hook = |v: &View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        if ty != "GfxImage" {
            return;
        }
        let Some(name) = v.member("GfxImage", "name").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)) else {
            return;
        };
        let clean = name.trim_start_matches(['*', ',']).to_ascii_lowercase();
        if clean.is_empty() || seen.contains(&clean) {
            return;
        }
        let load_def = v.member("GfxImage", "texture").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
        if load_def == 0 {
            return;
        }
        let (Some(fmt_off), Some(res_off), Some(data_off)) = (
            v.member("GfxImageLoadDef", "format"),
            v.member("GfxImageLoadDef", "resourceSize"),
            v.member("GfxImageLoadDef", "data"),
        ) else {
            return;
        };
        let res_size = v.u32(load_def + res_off).unwrap_or(0) as usize;
        if res_size == 0 || res_size > 64 * 1024 * 1024 {
            return;
        }
        let fmt_code = v.u32(load_def + fmt_off).unwrap_or(0);
        let Some(fmt) = d3d_or_dxgi_to_iwi(game, fmt_code) else {
            return;
        };
        let w = v.member("GfxImage", "width").and_then(|o| v.u16(hdr + o)).unwrap_or(0);
        let h = v.member("GfxImage", "height").and_then(|o| v.u16(hdr + o)).unwrap_or(0);
        let depth = v.member("GfxImage", "depth").and_then(|o| v.u16(hdr + o)).unwrap_or(1);
        let map_type = v.member("GfxImage", "mapType").and_then(|o| v.u8(hdr + o)).unwrap_or(3);
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return;
        }
        let is_cube = map_type == 5;
        let faces = if is_cube { 6usize } else { 1usize };
        let Some(mip0_face) = mip0_byte_size(fmt, w as usize, h as usize) else {
            return;
        };
        let need = mip0_face * faces;
        if res_size < need {
            return;
        }
        let Some(raw) = v.bytes(load_def + data_off, res_size) else {
            return;
        };
        let iwi_bytes = build_iwi_v8_single_mip(fmt, w, h, depth, is_cube, &raw[..need]);
        seen.insert(clean.clone());
        out.push(InlineZoneImage { name: clean, iwi_bytes });
    };
    let _ = walk_with(game, &zone, Some(&mut hook));
    Ok(out)
}

/// Reads inline Xbox 360 tiled images from an NX1 fastfile, deswizzling them into standard IWI v8 buffers.
pub fn read_nx1_inline_images(path: &Path) -> Result<Vec<InlineZoneImage>> {
    use crate::iwi::Format;
    let raw = std::fs::read(path)?;
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let zone = super::schema_walk::ZoneImage::open(super::schema_walk::Game::Nx1, &stem, &raw)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut hook = |v: &super::schema_walk::View<'_, '_>, ty: &str, hdr: u32, _id: u32| {
        if ty != "GfxImage" {
            return;
        }
        let Some(name) = v.member("GfxImage", "name").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)) else {
            return;
        };
        let clean = name.trim_start_matches(['*', ',']).to_ascii_lowercase();
        if clean.is_empty() || seen.contains(&clean) {
            return;
        }
        let pixels = v.member("GfxImage", "pixels").and_then(|o| v.ptr(hdr + o)).unwrap_or(0);
        if pixels == 0 {
            return;
        }
        let w = v.member("GfxImage", "width").and_then(|o| v.u16(hdr + o)).unwrap_or(0);
        let h = v.member("GfxImage", "height").and_then(|o| v.u16(hdr + o)).unwrap_or(0);
        let depth = v.member("GfxImage", "depth").and_then(|o| v.u16(hdr + o)).unwrap_or(1);
        let map_type = v.member("GfxImage", "mapType").and_then(|o| v.u8(hdr + o)).unwrap_or(3);
        let gpu_fmt = v.member("GfxImage", "format").and_then(|o| v.u32(hdr + o)).unwrap_or(0) & 0x3F;
        if w == 0 || h == 0 || w > 4096 || h > 4096 || map_type == 5 {
            return;
        }
        let (fmt, cols, rows, elem_bytes, swap16) = match gpu_fmt {
            0x12 => (Format::Dxt1, (w as usize).div_ceil(4).max(1), (h as usize).div_ceil(4).max(1), 8usize, true),
            0x13 => (Format::Dxt3, (w as usize).div_ceil(4).max(1), (h as usize).div_ceil(4).max(1), 16usize, true),
            0x14 => (Format::Dxt5, (w as usize).div_ceil(4).max(1), (h as usize).div_ceil(4).max(1), 16usize, true),
            0x31 => (Format::Dxn, (w as usize).div_ceil(4).max(1), (h as usize).div_ceil(4).max(1), 16usize, true),
            0x06 => (Format::Bgra, w as usize, h as usize, 4usize, false),
            0x02 => (Format::Lum, w as usize, h as usize, 1usize, false),
            _ => return,
        };
        let aligned_w = (cols + 31) & !31;
        let aligned_h = (rows + 31) & !31;
        let tiled_bytes = aligned_w * aligned_h * elem_bytes;
        let Some(src) = v.bytes(pixels, tiled_bytes).or_else(|| v.bytes(pixels, cols * rows * elem_bytes)) else {
            return;
        };
        let mut linear = crate::swizzle::deswizzle_x360(src, cols, rows, elem_bytes);
        if swap16 {
            for ch in linear.chunks_exact_mut(2) {
                ch.swap(0, 1);
            }
        } else if fmt == Format::Bgra {
            // X360 ARGB8 -> BGRA8
            for px in linear.chunks_exact_mut(4) {
                let [a, r, g, b] = [px[0], px[1], px[2], px[3]];
                px.copy_from_slice(&[b, g, r, a]);
            }
        }
        let iwi_bytes = build_iwi_v8_single_mip(fmt, w, h, depth, false, &linear);
        seen.insert(clean.clone());
        out.push(InlineZoneImage { name: clean, iwi_bytes });
    };
    let _ = super::schema_walk::walk_with(super::schema_walk::Game::Nx1, &zone, Some(&mut hook));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_iw3_and_iw4_zones_extract_weapons_models_and_anims_when_present() {
        for (game, p, loc_p) in [
            (Game::Iw3, r"d:\Games\cod4_game_files\zone\english\common_mp.ff", r"d:\Games\cod4_game_files\zone\english\localized_common_mp.ff"),
            (Game::Iw4, r"d:\Games\mw2_game_files\zone\english\common_mp.ff", r"d:\Games\mw2_game_files\zone\english\localized_common_mp.ff"),
        ] {
            let path = Path::new(p);
            if path.is_file() {
                let assets = read_zone(game, path).expect(p);
                assert!(assets.walk_failure.is_none(), "{p}: {:?}", assets.walk_failure);
                assert!(!assets.models.is_empty(), "{p}: no models");
                assert!(!assets.anims.is_empty(), "{p}: no anims");
                assert!(!assets.weapons.is_empty(), "{p}: no weapons");
            }
            let lpath = Path::new(loc_p);
            if lpath.is_file() {
                let lassets = read_zone(game, lpath).expect(loc_p);
                assert!(lassets.walk_failure.is_none(), "{loc_p}: {:?}", lassets.walk_failure);
                assert!(!lassets.sound_aliases.is_empty(), "{loc_p}: no sound aliases");
            }
            if path.is_file() {
                let mats = read_zone_materials(game, path).expect(p);
                assert!(!mats.is_empty(), "{p}: no materials");
                assert!(mats.iter().any(|m| m.textures.iter().any(|t| t.image.is_some())), "{p}: no resolved material textures");
            }
        }
    }

    #[test]
    fn real_iw3_and_iw4_inline_images_decode_as_valid_iwi() {
        for (game, p) in [
            (Game::Iw3, r"d:\Games\cod4_game_files\zone\english\code_post_gfx_mp.ff"),
            (Game::Iw4, r"d:\Games\mw2_game_files\zone\english\code_post_gfx_mp.ff"),
        ] {
            let path = Path::new(p);
            if !path.is_file() {
                continue;
            }
            let imgs = read_inline_images(game, path).expect(p);
            for img in imgs.iter().take(16) {
                let h = crate::iwi::Header::parse(&img.iwi_bytes).expect(&img.name);
                let lvl = crate::iwi::decode_level(&img.iwi_bytes, &h, 0).expect(&img.name);
                assert_eq!(lvl.width, h.width);
                assert_eq!(lvl.height, h.height);
            }
        }
    }

    #[test]
    fn metadata_only_matches_full_weapons_and_skips_heavy_decoding() {
        let path = Path::new(r"d:\Games\mw2_game_files\zone\english\mp_rust.ff");
        if !path.is_file() {
            return;
        }
        let img = ZoneImage::open_uncached(Game::Iw4, path).unwrap();
        let full = read_zone_image_mode(Game::Iw4, &img, "mp_rust.ff", ReadMode::Full);
        let meta = read_zone_image_mode(Game::Iw4, &img, "mp_rust.ff", ReadMode::MetadataOnly);
        assert!(meta.models.is_empty());
        assert!(meta.anims.is_empty());
        assert_eq!(meta.weapons.len(), full.weapons.len());
        assert_eq!(meta.sound_aliases.len(), full.sound_aliases.len());
        if let Some(w) = meta.weapons.first() {
            assert_eq!(w.record.len(), crate::weapon_def::WeaponLayout::SIZE_IW4);
        }

        let anims_only = read_zone_image_mode(Game::Iw4, &img, "mp_rust.ff", ReadMode::AnimsOnly);
        assert!(anims_only.models.is_empty());
        assert!(anims_only.weapons.is_empty());
        assert!(anims_only.sound_aliases.is_empty());
        assert_eq!(anims_only.anims.len(), full.anims.len());

        let models_only = read_zone_image_mode(Game::Iw4, &img, "mp_rust.ff", ReadMode::ModelsOnly);
        assert!(models_only.anims.is_empty());
        assert!(models_only.weapons.is_empty());
        assert!(models_only.sound_aliases.is_empty());
        assert_eq!(models_only.models.len(), full.models.len());
    }
}
