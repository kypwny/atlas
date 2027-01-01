//! Map geometry (`GfxWorld`, `GfxWorldTransientZone`, `GfxBrushModel`, `GfxStaticModelDrawInst`,
//! `MapEnts`, `ComWorld`) for Call of Duty: Infinite Warfare (`iw7`, v1619) producing [`IwMapData`]
//! for the Atlas map viewer.

use super::iw_world::IwMapData;
use super::iw7;
use super::iw7_assets::{read_iw7_material, read_iw7_xmodel, read_iw7_xmodelsurfs};
use super::iw7_walk::{
    self, ASSET_COMWORLD, ASSET_GFXWORLD, ASSET_GFXWORLD_TRANSIENT_ZONE, ASSET_IMAGE,
    ASSET_MAP_ENTS, ASSET_MATERIAL, ASSET_TECHNIQUE_SET, ASSET_XMODEL, ASSET_XMODEL_SURFS, Addr,
    View,
};
use super::t6_world::{T6BrushPlacement, T6EntityPlacement, parse_map_entities};
use super::world::{LightKind, MapLight, MapLights};
use crate::export::{ExportMaterial, Part};
use crate::model::{Model, Surface, Vertex, unpack_unit};
use crate::modelindex::SurfaceTextures;
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

const VERTEX_BYTES: usize = 44;

struct PendingSurf {
    first: usize,
    tri_count: usize,
    base: usize,
    transient_zone: usize,
    mat_id: Option<u32>,
}

struct BrushRange {
    start_surf: usize,
    surf_count: usize,
}

struct StaticInst {
    model_id: u32,
    origin: [f32; 3],
    axis: [[f32; 3]; 3],
    scale: f32,
}

fn world_vertex_at(b: &[u8]) -> Vertex {
    let f = |o: usize| f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    Vertex {
        pos: [f(0), f(4), f(8)],
        binormal_sign: f(12),
        color: [b[16], b[17], b[18], b[19]],
        uv: [f(20), f(24)],
        normal: unpack_unit(u32_at(36)),
        tangent: unpack_unit(u32_at(40)),
    }
}

/// Loads `GfxWorld`, brush submodels, static model instances, `MapEnts` entities, and `ComWorld` lights
/// from a Call of Duty: Infinite Warfare (`iw7`, v1619) fastfile.
///
/// Automatically pre-loads the sibling `techsets_<map>.ff` fastfile when present so map materials
/// (which IW7 stores in `techsets_<map>.ff` and references as `,stub`s in `<map>.ff`) resolve their
/// diffuse/normal/specular textures.
pub fn map_data_of_iw7_file(path: &Path) -> Result<Option<IwMapData>> {
    let preloaded_mats = super::iw7_assets::preload_techset_materials(path);
    let zone = iw7::open(path)?;
    Ok(map_data_of_iw7_zone_with_mats(&zone, preloaded_mats))
}

pub fn map_data_of_iw7_zone(zone: &iw7::Zone) -> Option<IwMapData> {
    map_data_of_iw7_zone_with_mats(zone, HashMap::new())
}

fn map_data_of_iw7_zone_with_mats(
    zone: &iw7::Zone,
    mut export_mats_by_name: HashMap<String, ExportMaterial>,
) -> Option<IwMapData> {
    let mut images: HashMap<u32, String> = HashMap::new();
    let mut techsets: HashMap<u32, String> = HashMap::new();
    let mut export_mats: HashMap<u32, ExportMaterial> = HashMap::new();
    let mut mats_by_id: HashMap<u32, (String, SurfaceTextures)> = HashMap::new();
    let mut xmodelsurfs: HashMap<u32, Vec<Part>> = HashMap::new();
    let mut xmodelsurfs_by_name: HashMap<String, Vec<Part>> = HashMap::new();
    let mut xmodels: HashMap<u32, crate::zone::iw_assets::ExtractedModel> = HashMap::new();
    let mut xmodels_by_name: HashMap<String, crate::zone::iw_assets::ExtractedModel> = HashMap::new();
    let mut brush_placements: Vec<T6BrushPlacement> = Vec::new();
    let mut entity_placements: Vec<T6EntityPlacement> = Vec::new();
    let mut lights = MapLights::default();

    // Per-transient-zone world vertex buffers (`transientZoneIndex -> (vcount, raw_bytes)`).
    let mut transient_by_id: HashMap<u32, (usize, usize, Vec<u8>)> = HashMap::new();
    let mut transient_verts: HashMap<usize, (usize, Vec<u8>)> = HashMap::new();

    let mut world_name: Option<String> = None;
    let mut indices: Vec<u16> = Vec::new();
    let mut pending_surfs: Vec<PendingSurf> = Vec::new();
    let mut static_surface_count = 0usize;
    let mut brush_models: Vec<BrushRange> = Vec::new();
    let mut instances: Vec<StaticInst> = Vec::new();
    let mut world_seen = false;
    let mut com_seen = false;

    let mut hook = |v: &View<'_>, ty: u32, hdr: Addr, id: u32| match ty {
        ASSET_IMAGE => {
            if let Some(n) = v.ptr(hdr.add(0x68)).and_then(|p| v.cstr(p)) {
                images.insert(id, n);
            }
        }
        ASSET_TECHNIQUE_SET => {
            if let Some(n) = v.ptr(hdr).and_then(|p| v.cstr(p)) {
                techsets.insert(id, n);
            }
        }
        ASSET_MATERIAL => {
            if let Some((m, _)) = read_iw7_material(v, hdr, &images, &techsets) {
                let key = m.name.to_ascii_lowercase();
                let is_stub = v.ptr(hdr).and_then(|p| v.cstr(p)).is_some_and(|s| s.starts_with(','));
                let resolved = if is_stub {
                    export_mats_by_name.get(&key).cloned().unwrap_or(m)
                } else {
                    if m.textures.color.is_some() || !export_mats_by_name.contains_key(&key) {
                        export_mats_by_name.insert(key, m.clone());
                    }
                    m
                };
                mats_by_id.insert(id, (resolved.name.clone(), resolved.textures.clone()));
                export_mats.insert(id, resolved);
            }
        }
        ASSET_XMODEL_SURFS => {
            let parts = read_iw7_xmodelsurfs(v, hdr);
            let raw_name = v.ptr(hdr).and_then(|p| v.cstr(p)).unwrap_or_default();
            let key = raw_name.trim_start_matches(',').to_ascii_lowercase();
            let resolved = if parts.is_empty() && !key.is_empty() {
                xmodelsurfs_by_name.get(&key).cloned().unwrap_or(parts)
            } else {
                if !parts.is_empty() && !key.is_empty() {
                    xmodelsurfs_by_name.insert(key, parts.clone());
                }
                parts
            };
            xmodelsurfs.insert(id, resolved);
        }
        ASSET_XMODEL => {
            let raw_name = v.ptr(hdr).and_then(|p| v.cstr(p)).unwrap_or_default();
            let key = raw_name.trim_start_matches(',').to_ascii_lowercase();
            if raw_name.starts_with(',') {
                if let Some(existing) = xmodels_by_name.get(&key).cloned() {
                    xmodels.insert(id, existing);
                }
            } else if let Some(m) = read_iw7_xmodel(v, hdr, "", &export_mats, &xmodelsurfs) {
                if m.lods.iter().any(|l| !l.parts.is_empty()) || !xmodels_by_name.contains_key(&key) {
                    xmodels_by_name.insert(key, m.clone());
                }
                xmodels.insert(id, m);
            }
        }
        ASSET_GFXWORLD_TRANSIENT_ZONE => {
            let tz_idx = v.u32(hdr.add(0x08)).unwrap_or(0) as usize;
            let vc = v.u32(hdr.add(0x0c)).unwrap_or(0) as usize;
            let vp = v.ptr(hdr.add(0x10)).unwrap_or(Addr::NULL);
            if vc > 0 && !vp.is_null() {
                if let Some(vb) = v.bytes(vp, vc * VERTEX_BYTES) {
                    let bytes = vb.to_vec();
                    transient_verts.entry(tz_idx).or_insert((vc, bytes.clone()));
                    transient_by_id.insert(id, (tz_idx, vc, bytes));
                }
            }
        }
        ASSET_MAP_ENTS => {
            let num_chars = v.i32(hdr.add(0x10)).unwrap_or(0).max(0) as usize;
            if num_chars > 0 {
                if let Some(ptr) = v.ptr(hdr.add(0x08)).filter(|p| !p.is_null()) {
                    if let Some(raw) = v.bytes(ptr, num_chars) {
                        let text = String::from_utf8_lossy(raw);
                        let (bp, ep) = parse_map_entities(&text);
                        brush_placements.extend(bp);
                        entity_placements.extend(ep);
                    }
                }
            }
        }
        ASSET_COMWORLD if !com_seen => {
            com_seen = true;
            // ComWorld: +0x14 primaryLightCount, +0x18 primaryLights (stride 144 / 0x90)
            let count = v.u32(hdr.add(0x14)).unwrap_or(0) as usize;
            let ptr = v.ptr(hdr.add(0x18)).unwrap_or(Addr::NULL);
            if count > 0 && !ptr.is_null() {
                for i in 0..count {
                    let l = ptr.add(i * 0x90);
                    let raw_ty = v.u8(l).unwrap_or(0);
                    let kind = LightKind::of(raw_ty);
                    let exponent = v.u8(l.add(0x04)).unwrap_or(0) as i32;
                    let color = [
                        v.f32(l.add(0x18)).unwrap_or(1.0),
                        v.f32(l.add(0x1c)).unwrap_or(1.0),
                        v.f32(l.add(0x20)).unwrap_or(1.0),
                    ];
                    let dir = [
                        v.f32(l.add(0x24)).unwrap_or(0.0),
                        v.f32(l.add(0x28)).unwrap_or(0.0),
                        v.f32(l.add(0x2c)).unwrap_or(-1.0),
                    ];
                    let origin = [
                        v.f32(l.add(0x3c)).unwrap_or(0.0),
                        v.f32(l.add(0x40)).unwrap_or(0.0),
                        v.f32(l.add(0x44)).unwrap_or(0.0),
                    ];
                    let radius = v.f32(l.add(0x48)).unwrap_or(0.0);
                    let cos_outer = v.f32(l.add(0x64)).unwrap_or(0.0);
                    let cos_inner = v.f32(l.add(0x68)).unwrap_or(0.0);
                    let name = v.ptr(l.add(0x88)).and_then(|p| v.cstr(p));
                    lights.primary.push(MapLight {
                        kind,
                        ty: raw_ty,
                        origin,
                        direction: dir,
                        color,
                        radius,
                        cos_outer,
                        cos_inner,
                        exponent,
                        hero: false,
                        name,
                    });
                }
            }
        }
        ASSET_GFXWORLD if !world_seen => {
            world_seen = true;
            world_name = v.ptr(hdr).and_then(|p| v.cstr(p));
            let surf_count = v.u32(hdr.add(0x1c)).unwrap_or(0) as usize;
            let draw = hdr.add(0xa8);

            // Bind transientZones[0..transientZoneCount] at draw+0xf0 so index slot matches surface.transientZone.
            let tz_cnt = (v.u32(draw.add(0xe8)).unwrap_or(0) as usize).min(32);
            for slot in 0..tz_cnt {
                if let Some(tid) = v.asset_id_at_slot(draw.add(0xf0 + slot * 8)) {
                    if let Some((_, vc, bytes)) = transient_by_id.get(&tid) {
                        transient_verts.insert(slot, (*vc, bytes.clone()));
                    }
                }
            }

            let ic = v.u32(draw.add(0x1f0)).unwrap_or(0) as usize;
            let ip = v.ptr(draw.add(0x1f8)).unwrap_or(Addr::NULL);
            if ic > 0 && !ip.is_null() {
                if let Some(ib) = v.bytes(ip, ic * 2) {
                    indices = ib.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                }
            }

            // GfxBrushModels (+0x9f8 count, +0xa00 ptr, stride 60: +0x34 startSurfIndex, +0x38 surfaceCount)
            let bm_cnt = v.i32(hdr.add(0x9f8)).unwrap_or(0).max(0) as usize;
            let bm_ptr = v.ptr(hdr.add(0xa00)).unwrap_or(Addr::NULL);
            if bm_cnt > 0 && !bm_ptr.is_null() {
                for i in 0..bm_cnt {
                    let bm = bm_ptr.add(i * 60);
                    brush_models.push(BrushRange {
                        start_surf: v.u32(bm.add(0x34)).unwrap_or(0) as usize,
                        surf_count: v.u16(bm.add(0x38)).unwrap_or(0) as usize,
                    });
                }
            }

            // GfxWorldDpvsStatic at +0xba0
            let dpvs = hdr.add(0xba0);
            let sm_cnt = v.u32(dpvs).unwrap_or(0) as usize;
            static_surface_count = v.u32(dpvs.add(0x04)).unwrap_or(surf_count as u32) as usize;
            let surfs_ptr = v.ptr(dpvs.add(0x348)).unwrap_or(Addr::NULL);
            if surf_count > 0 && !surfs_ptr.is_null() {
                for i in 0..surf_count {
                    let s = surfs_ptr.add(i * 48);
                    let first = v.u32(s.add(0x04)).unwrap_or(0) as usize;
                    let tri_count = v.u16(s.add(0x0e)).unwrap_or(0) as usize;
                    let base = v.u32(s.add(0x10)).unwrap_or(0) as usize;
                    let mat_id = v.asset_id_at_slot(s.add(0x18));
                    let transient_zone = v.u8(s.add(0x28)).unwrap_or(0) as usize;
                    pending_surfs.push(PendingSurf {
                        first,
                        tri_count,
                        base,
                        transient_zone,
                        mat_id,
                    });
                }
            }

            // GfxStaticModelDrawInst at dpvs+0x358 (stride 184 / 0xb8: +0x00 origin, +0x0c axis, +0x30 scale, +0x38 model*)
            let sms_ptr = v.ptr(dpvs.add(0x358)).unwrap_or(Addr::NULL);
            if sm_cnt > 0 && !sms_ptr.is_null() {
                for i in 0..sm_cnt {
                    let sm = sms_ptr.add(i * 0xb8);
                    let Some(model_id) = v.asset_id_at_slot(sm.add(0x38)) else { continue };
                    let origin = [
                        v.f32(sm).unwrap_or(0.0),
                        v.f32(sm.add(4)).unwrap_or(0.0),
                        v.f32(sm.add(8)).unwrap_or(0.0),
                    ];
                    let axis = [
                        [v.f32(sm.add(12)).unwrap_or(1.0), v.f32(sm.add(16)).unwrap_or(0.0), v.f32(sm.add(20)).unwrap_or(0.0)],
                        [v.f32(sm.add(24)).unwrap_or(0.0), v.f32(sm.add(28)).unwrap_or(1.0), v.f32(sm.add(32)).unwrap_or(0.0)],
                        [v.f32(sm.add(36)).unwrap_or(0.0), v.f32(sm.add(40)).unwrap_or(0.0), v.f32(sm.add(44)).unwrap_or(1.0)],
                    ];
                    let scale = v.f32(sm.add(0x30)).unwrap_or(1.0);
                    if origin.iter().all(|x| x.is_finite()) && scale.is_finite() && scale > 0.0 {
                        instances.push(StaticInst { model_id, origin, axis, scale });
                    }
                }
            }
        }
        _ => {}
    };
    let _ = iw7_walk::walk_with(zone, Some(&mut hook));

    if !world_seen || transient_verts.is_empty() || indices.is_empty() {
        return None;
    }

    let mut by_material: HashMap<String, usize> = HashMap::new();
    let (mut names, mut textures, mut surfaces): (Vec<String>, Vec<SurfaceTextures>, Vec<Surface>) = Default::default();
    let mut states: Vec<Option<crate::modelindex::MaterialState>> = Vec::new();
    let mut env: Vec<Option<[f32; 4]>> = Vec::new();

    let env_of = |em: &ExportMaterial| -> Option<[f32; 4]> {
        em.constants
            .iter()
            .find(|(k, _)| k == "envMapParms")
            .map(|(_, v)| *v)
    };

    let mut append_world_surf = |s: &PendingSurf, transform: Option<([f32; 3], [[f32; 3]; 3])>| {
        let Some((vcount, vertex_data)) = transient_verts
            .get(&s.transient_zone)
            .or_else(|| transient_verts.get(&0))
        else {
            return;
        };
        let n = 3 * s.tri_count;
        if n == 0 || s.base + n > indices.len() {
            return;
        }
        let ix = &indices[s.base..s.base + n];
        if ix.iter().any(|&i| s.first + i as usize >= *vcount) {
            return;
        }
        let (name, tex) = s
            .mat_id
            .and_then(|id| mats_by_id.get(&id).cloned())
            .unwrap_or_else(|| ("unknown".into(), SurfaceTextures::default()));
        if crate::modelindex::MaterialState::is_camera_hidden_material(&name, None) {
            return;
        }
        let em = s.mat_id.and_then(|id| export_mats.get(&id));
        let slot = *by_material.entry(name.clone()).or_insert_with(|| {
            names.push(name.clone());
            textures.push(tex.clone());
            states.push(em.and_then(|m| m.state));
            env.push(em.and_then(env_of));
            surfaces.push(Surface {
                vertices: Vec::new(),
                indices: Vec::new(),
                rigid: Vec::new(),
                blend_counts: [0; 4],
                blend: Vec::new(),
                header: [0; 84],
            });
            surfaces.len() - 1
        });
        let out = &mut surfaces[slot];
        let mut remap: HashMap<u16, u32> = HashMap::new();
        for &i in ix {
            let new = *remap.entry(i).or_insert_with(|| {
                let o = (s.first + i as usize) * VERTEX_BYTES;
                let mut vx = world_vertex_at(&vertex_data[o..o + VERTEX_BYTES]);
                if let Some((origin, a)) = transform {
                    let p = vx.pos;
                    let nr = vx.normal;
                    let t = vx.tangent;
                    vx.pos = std::array::from_fn(|k| origin[k] + p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k]);
                    vx.normal = std::array::from_fn(|k| nr[0] * a[0][k] + nr[1] * a[1][k] + nr[2] * a[2][k]);
                    vx.tangent = std::array::from_fn(|k| t[0] * a[0][k] + t[1] * a[1][k] + t[2] * a[2][k]);
                }
                out.vertices.push(vx);
                out.vertices.len() as u32 - 1
            });
            out.indices.push(new);
        }
    };

    let static_end = static_surface_count.min(pending_surfs.len());
    for s in &pending_surfs[..static_end] {
        append_world_surf(s, None);
    }
    for bp in &brush_placements {
        let Some(bm) = brush_models.get(bp.model_idx) else { continue };
        if bm.surf_count == 0 {
            continue;
        }
        let end = (bm.start_surf + bm.surf_count).min(pending_surfs.len());
        if let Some(slice) = pending_surfs.get(bm.start_surf..end) {
            for s in slice {
                append_world_surf(s, Some((bp.origin, bp.axis)));
            }
        }
    }
    let world_surfaces = surfaces.len();

    // Place GfxStaticModelDrawInsts and MapEnts named XModel entities.
    let mut by_name: HashMap<String, u32> = HashMap::new();
    for (&id, m) in &xmodels {
        by_name.entry(m.name.trim_start_matches(',').to_ascii_lowercase()).or_insert(id);
    }
    for ep in entity_placements {
        let clean = ep.model_name.trim_start_matches(',').to_ascii_lowercase();
        let Some(&model_id) = by_name.get(&clean) else { continue };
        let dup = instances.iter().any(|inst| {
            let d2 = (0..3).map(|k| (inst.origin[k] - ep.origin[k]).powi(2)).sum::<f32>();
            d2 < 1.0 && inst.model_id == model_id
        });
        if !dup {
            instances.push(StaticInst { model_id, origin: ep.origin, axis: ep.axis, scale: ep.scale });
        }
    }

    let mut by_static_mat: HashMap<String, usize> = HashMap::new();
    for inst in &instances {
        let Some(m) = xmodels.get(&inst.model_id) else { continue };
        let Some(lod0) = m.lods.first() else { continue };
        let a = inst.axis;
        let place = |p: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|k| inst.origin[k] + inst.scale * (p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k]))
        };
        let turn = |p: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|k| p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k])
        };
        for part in &lod0.parts {
            let em = m.materials.get(part.material);
            let (mname, tex) = em
                .map(|x| (x.name.clone(), x.textures.clone()))
                .unwrap_or_else(|| ("unknown".into(), SurfaceTextures::default()));
            let clean = mname.trim_start_matches(',').to_string();
            if crate::modelindex::MaterialState::is_camera_hidden_material(&clean, None) {
                continue;
            }
            let slot = *by_static_mat.entry(clean.clone()).or_insert_with(|| {
                names.push(clean);
                textures.push(tex);
                states.push(em.and_then(|x| x.state));
                env.push(em.and_then(env_of));
                surfaces.push(Surface {
                    vertices: Vec::new(),
                    indices: Vec::new(),
                    rigid: Vec::new(),
                    blend_counts: [0; 4],
                    blend: Vec::new(),
                    header: [0; 84],
                });
                surfaces.len() - 1
            });
            let out = &mut surfaces[slot];
            let base = out.vertices.len() as u32;
            for i in 0..part.positions.len() {
                out.vertices.push(Vertex {
                    pos: place(part.positions[i]),
                    normal: turn(*part.normals.get(i).unwrap_or(&[0.0, 0.0, 1.0])),
                    tangent: [1.0, 0.0, 0.0],
                    binormal_sign: 1.0,
                    uv: *part.uvs.get(i).unwrap_or(&[0.0, 0.0]),
                    color: *part.colors.get(i).unwrap_or(&[255, 255, 255, 255]),
                });
            }
            out.indices.extend(part.faces.iter().flat_map(|f| [base + f[0], base + f[1], base + f[2]]));
        }
    }

    if surfaces.is_empty() {
        return None;
    }
    let analytical_lights = lights.all().cloned().collect();
    Some(IwMapData {
        model: Model {
            name: world_name.unwrap_or_else(|| "map".into()),
            surfaces,
        },
        names,
        textures,
        states,
        env,
        lights,
        world_surfaces,
        scene_extras: crate::render_scene::WorldSceneExtras {
            surfaces: Vec::new(),
            analytical_lights,
            inline_images: Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_iw7_map_mp_frontier() {
        let p = Path::new(r"d:\Games\iw_game_files\mp_frontier.ff");
        if !p.is_file() {
            return;
        }
        let d = map_data_of_iw7_file(p).expect("open").expect("world");
        let tris: usize = d.model.surfaces.iter().map(|s| s.indices.len() / 3).sum();
        let with_tex = d.textures.iter().filter(|t| t.color.is_some()).count();
        eprintln!(
            "IW7 mp_frontier.ff map OK: {} materials ({} world, {} static, {} w/ color tex), {} triangles, {} lights",
            d.names.len(),
            d.world_surfaces,
            d.names.len().saturating_sub(d.world_surfaces),
            with_tex,
            tris,
            d.lights.primary.len()
        );
        assert!(d.world_surfaces > 20, "expected >20 world surfaces");
        assert!(tris > 50_000, "expected >50k triangles");
        assert!(with_tex > 10, "expected materials with color textures");
        assert!(!d.lights.primary.is_empty(), "expected ComWorld primary lights");
    }
}
