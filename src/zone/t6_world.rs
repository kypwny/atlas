//! The geometry of a Black Ops II map (`GfxWorld`) as a [`Model`] the map view can show: one surface per material, like
//! `world::world_model` does for the CoDOL and stock MW2 worlds.
//!
//! Layout (from the OpenAssetTools Black Ops II headers and checked against `mp_nuketown_2020`): `GfxWorld::draw` holds the
//! vertex bytes (`vd0`, `vertexDataSize0`), the 16-bit indices and their count. Each `GfxSurface` has a run of triangles
//! (`baseIndex`, `triCount`), a byte offset into the vertex bytes (`vertexDataOffset0`) and a material. The 16-bit indices count
//! vertices from that offset; the vertex count and first-vertex words of the record are not reliable. A vertex is 36 bytes: the
//! position (3 floats), the binormal sign, an RGBA colour, the texture coordinates (two 16-bit floats, U low), the packed
//! normal and tangent (see `t6_models::unpack_unit_vec`) and the lightmap coordinates (two 16-bit values, not used here).
//! Of 300,840 indices in `mp_nuketown_2020`, every one lands on a vertex inside its surface's bounding box this way.

use super::schema_walk::{Game, View, WalkReport, ZoneImage};
use super::t6_models::{T6Material, T6Model, half_to_f32, unpack_unit_vec};
use super::world::{LightKind, MapLight, MapLights};
use crate::model::{Model, Surface, Vertex};
use crate::modelindex::{MaterialState, SurfaceTextures};
use std::collections::HashMap;

/// Sun, sky, and fog settings decoded from `GfxWorld::sunParse` (`initWorldSun` + `initWorldFog`).
#[derive(Clone, Copy, Debug)]
pub struct T6Atmosphere {
    pub sun_color: [f32; 3],
    pub ambient_color: [f32; 3],
    pub sky_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_start: f32,
    pub fog_half_dist: f32,
    pub fog_opacity: f32,
}

impl T6Atmosphere {
    /// Converts BO2's pre-exposure HDR `GfxWorld::sunParse` values into calibrated display-linear viewer atmosphere.
    pub fn to_viewer(&self, sun_dir: [f32; 3], fallback_sun: [f32; 3], extent: f32) -> crate::viewer::Atmosphere {
        let norm = |c: [f32; 3], fb: [f32; 3]| -> [f32; 3] {
            let p = c[0].max(c[1]).max(c[2]);
            if p > 1e-4 && c.iter().all(|x| x.is_finite()) { [c[0].max(0.0) / p, c[1].max(0.0) / p, c[2].max(0.0) / p] } else { fb }
        };
        let sun_color = norm(self.sun_color, norm(fallback_sun, [1.0, 0.96, 0.90]));
        // GfxWorldFog::fogColor is pre-exposure HDR (often 1.5..4.5). Map bright HDR fog down into a
        // natural display-linear range (peak <= 0.36 -> ~0.60 sRGB) so distant vistas haze softly without washing out the foreground.
        let fog_peak = self.fog_color[0].max(self.fog_color[1]).max(self.fog_color[2]);
        let fog_color = if fog_peak > 0.02 && self.fog_color.iter().all(|x| x.is_finite()) {
            let sc = if fog_peak > 0.36 { 0.36 / fog_peak } else { 1.0 };
            [self.fog_color[0].max(0.0) * sc, self.fog_color[1].max(0.0) * sc, self.fog_color[2].max(0.0) * sc]
        } else {
            [0.24, 0.30, 0.38]
        };
        // Most BO2 maps leave GfxWorldSun::skyColor at zero and drive the sky from the skybox + fog hue;
        // synthesize a harmonious zenith sky color from the map's real fog hue when skyColor is empty.
        let sky_peak = self.sky_color[0].max(self.sky_color[1]).max(self.sky_color[2]);
        let sky_color = if sky_peak > 0.02 && self.sky_color.iter().all(|x| x.is_finite()) {
            let sc = if sky_peak > 0.45 { 0.45 / sky_peak } else { 1.0 };
            [self.sky_color[0].max(0.0) * sc, self.sky_color[1].max(0.0) * sc, self.sky_color[2].max(0.0) * sc]
        } else {
            // Keep dusty/warm desert maps warm (e.g. zm_buried) and maritime/city maps crisp blue.
            let blue_bias = if fog_color[2] >= fog_color[0] * 0.9 { [0.10, 0.22, 0.44] } else { [fog_color[0] * 0.72, fog_color[1] * 0.78, fog_color[2] * 1.15] };
            [
                fog_color[0] * 0.45 + blue_bias[0] * 0.55,
                fog_color[1] * 0.45 + blue_bias[1] * 0.55,
                fog_color[2] * 0.45 + blue_bias[2] * 0.55,
            ]
        };
        let min_start = (extent * 0.25).clamp(400.0, 2500.0);
        let fog_start = self.fog_start.max(min_start);
        let fog_dist = self.fog_half_dist.max((extent * 1.35).max(5000.0)).min(45000.0);
        let fog_opacity = self.fog_opacity.clamp(0.18, 0.42);
        crate::viewer::Atmosphere { sun_dir, sun_color, sky_color, fog_color, fog_start, fog_dist, fog_opacity }
    }
}

/// Full decoded Black Ops II map payload ready for the 3D viewer: world geometry first,
/// followed by placed static models, with per-surface material render states, envMapParms,
/// IPAK image hashes (lowercase image name -> `u32` IPAK key), atmosphere, map lights, and
/// game-client world surface extras (lightmap UVs, multi-layer blend weights, inline lightmaps).
pub struct T6MapData {
    pub model: Model,
    pub names: Vec<String>,
    pub textures: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
    pub image_hashes: HashMap<String, u32>,
    pub lights: MapLights,
    pub atmosphere: Option<T6Atmosphere>,
    pub skybox_name: Option<String>,
    /// Number of leading surfaces in `model.surfaces` belonging to the world BSP (the rest are static models).
    pub world_surfaces: usize,
    pub scene_extras: crate::render_scene::WorldSceneExtras,
}

const VERTEX_BYTES: usize = 36;

#[derive(Clone, Debug, Default)]
pub struct T6WorldSurface {
    /// Byte offset of the surface's vertices in `T6World::vertex_data`.
    pub vertex_offset: u32,
    /// First index and triangle count in `T6World::indices`.
    pub base_index: u32,
    pub tri_count: u16,
    pub lightmap_index: u8,
    pub material: Option<T6Material>,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
}

/// A static model placed in the map (`GfxStaticModelDrawInst`): a model and where it stands. A model-space point `p` is at
/// `origin + scale * (p.x * axis[0] + p.y * axis[1] + p.z * axis[2])` in the world.
#[derive(Clone, Debug, Default)]
pub struct T6StaticInstance {
    /// Index into [`T6World::models`].
    pub model: usize,
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
    pub scale: f32,
    /// The walker's id of the model asset until it is resolved to `model`.
    pub(crate) id: u32,
}

/// One `GfxBrushModel` slice into `T6World::surfaces` (`models[0]` is the static world BSP; `models[1..]` are
/// entity-placed brush submodels stored in local model space around `(0, 0, 0)`).
#[derive(Clone, Copy, Debug, Default)]
pub struct T6BrushModel {
    pub start_surf: u32,
    pub surf_count: u32,
}

/// An entity placement for a `GfxBrushModel` (`"model" "*N"` or a `DynEntityDef` brushModel).
#[derive(Clone, Copy, Debug, Default)]
pub struct T6BrushPlacement {
    pub model_idx: usize,
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
}

/// A named `XModel` or `DestructibleDef` entity placement parsed from `MapEnts::entityString`.
#[derive(Clone, Debug, Default)]
pub struct T6EntityPlacement {
    pub model_name: String,
    pub destructible_def: Option<String>,
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
    pub scale: f32,
}

#[derive(Clone, Debug, Default)]
pub struct T6World {
    pub name: String,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub vertex_data: Vec<u8>,
    pub indices: Vec<u16>,
    pub surfaces: Vec<T6WorldSurface>,
    /// Number of leading surfaces in `surfaces` belonging to the static world BSP (`dpvs.staticSurfaceCount`).
    /// Surfaces beyond this belong to `GfxBrushModel` submodels and are stored in local `(0, 0, 0)` space.
    pub static_surface_count: usize,
    /// `GfxWorld::models` brush submodel ranges.
    pub brush_models: Vec<T6BrushModel>,
    /// Entity placements for `brush_models[1..]` decoded from `MapEnts::entityString` and `DynEntityDef`.
    pub brush_placements: Vec<T6BrushPlacement>,
    /// The models the static instances use (only when they were asked for).
    pub models: Vec<T6Model>,
    pub instances: Vec<T6StaticInstance>,
    /// Entity/stub placements whose model was not present in the map zone and may live in a companion zone.
    pub missing_models: Vec<T6EntityPlacement>,
    /// Instances whose model could not be found in the zone (a stub that names a model another zone holds).
    pub static_missing: usize,
    /// Atmosphere settings decoded from `GfxWorld::sunParse`.
    pub atmosphere: Option<T6Atmosphere>,
    /// Name of `GfxWorld::skyBoxModel` when set.
    pub skybox_name: Option<String>,
    /// Primary lightmap image names (`GfxWorldDraw::lightmaps[i].primary`).
    pub lightmaps: Vec<Option<String>>,
}

/// Converts a `[x, y, z, w]` quaternion (as stored in `GfxPlacement`) into an orthonormal 3x3 axis matrix.
pub(crate) fn quat_to_axis(q: [f32; 4]) -> [[f32; 3]; 3] {
    if !q.iter().all(|v| v.is_finite()) {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len_sq < 1e-12 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let quat = glam::Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize();
    [(quat * glam::Vec3::X).to_array(), (quat * glam::Vec3::Y).to_array(), (quat * glam::Vec3::Z).to_array()]
}

pub(crate) fn angles_to_axis_f32(angles: [f32; 3]) -> [[f32; 3]; 3] {
    let a64 = super::mapsrc::angles_to_axis(&[angles[0] as f64, angles[1] as f64, angles[2] as f64]);
    std::array::from_fn(|r| std::array::from_fn(|c| a64[r][c] as f32))
}

/// Parses `MapEnts::entityString` for placed brush submodels (`"model" "*N"`) and named `XModel` / `DestructibleDef` entities.
pub(crate) fn parse_map_entities(entity_string: &str) -> (Vec<T6BrushPlacement>, Vec<T6EntityPlacement>) {
    let parse_vec3 = |s: &str| -> [f32; 3] {
        let mut it = s.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
        [it.next().unwrap_or(0.0), it.next().unwrap_or(0.0), it.next().unwrap_or(0.0)]
    };
    let mut brushes = Vec::new();
    let mut entities = Vec::new();
    for block in entity_string.split('}') {
        let Some(start) = block.find('{') else { continue };
        let mut model = "";
        let mut destructible_def = "";
        let mut origin = [0.0f32; 3];
        let mut angles = [0.0f32; 3];
        let mut scale = 1.0f32;
        let mut classname = "";
        let mut targetname = "";
        let mut gameobject = "";
        for raw in block[start + 1..].lines() {
            let line = raw.trim();
            if !line.starts_with('"') {
                continue;
            }
            let mut parts = line.split('"');
            let _ = parts.next();
            let Some(k) = parts.next() else { continue };
            let _ = parts.next();
            let Some(val) = parts.next() else { continue };
            match k {
                "model" => model = val,
                "destructibledef" => destructible_def = val,
                "origin" => origin = parse_vec3(val),
                "angles" => angles = parse_vec3(val),
                "modelscale" => {
                    if let Ok(s) = val.trim().parse::<f32>() {
                        if s.is_finite() && (0.01..=50.0).contains(&s) {
                            scale = s;
                        }
                    }
                }
                "classname" => classname = val,
                "targetname" => targetname = val,
                "script_gameobjectname" => gameobject = val,
                _ => {}
            }
        }
        let cl = classname.to_ascii_lowercase();
        let tn = targetname.to_ascii_lowercase();
        if let Some(n) = model.strip_prefix('*').and_then(|s| s.parse::<usize>().ok()) {
            let is_hidden_prop = tn.contains("nuked_bomb")
                || tn.contains("exploder")
                || tn.contains("destroyed")
                || tn.contains("damaged");
            if n > 0
                && gameobject.trim().is_empty()
                && !is_hidden_prop
                && !cl.starts_with("trigger_")
                && !cl.starts_with("occlusion_")
                && !cl.starts_with("heli_")
                && !tn.contains("_clip")
            {
                brushes.push(T6BrushPlacement { model_idx: n, origin, axis: angles_to_axis_f32(angles) });
            }
            continue;
        }
        if !gameobject.trim().is_empty() {
            continue;
        }
        let clean_model = model.trim_start_matches(',').trim();
        let clean_dest = destructible_def.trim();
        if clean_model.is_empty() && clean_dest.is_empty() {
            continue;
        }
        if cl.starts_with("trigger_")
            || cl.starts_with("occlusion_")
            || cl.starts_with("heli_")
            || cl.starts_with("volume_")
            || cl.starts_with("info_")
            || cl.starts_with("actor_")
            || cl.starts_with("node_")
            || cl.starts_with("path_")
            || cl.starts_with("reflection_probe")
            || cl == "light"
            || cl == "worldspawn"
            || cl == "script_origin"
            || cl == "script_struct"
            || cl.starts_with("mp_")
        {
            continue;
        }
        let ml = clean_model.to_ascii_lowercase();
        if ml.contains("collision") || ml.contains("clip") || ml.contains("trigger") || ml == "fx_origin" || ml == "tag_origin" {
            continue;
        }
        entities.push(T6EntityPlacement {
            model_name: clean_model.to_string(),
            destructible_def: (!clean_dest.is_empty()).then(|| clean_dest.to_string()),
            origin,
            axis: angles_to_axis_f32(angles),
            scale,
        });
    }
    (brushes, entities)
}

fn read_atmosphere(v: &View<'_, '_>, hdr: u32) -> Option<T6Atmosphere> {
    let parse = hdr + v.member("GfxWorld", "sunParse")?;
    let sun = parse + v.member("SunLightParseParams", "initWorldSun")?;
    let fog = parse + v.member("SunLightParseParams", "initWorldFog")?;
    let vec3 = |base: u32, s: &str, f: &str| -> Option<[f32; 3]> {
        let o = base + v.member(s, f)?;
        let c = [v.f32(o)?, v.f32(o + 4)?, v.f32(o + 8)?];
        c.iter().all(|x| x.is_finite()).then_some(c)
    };
    let sun_color = vec3(sun, "GfxWorldSun", "sunCd").unwrap_or([1.0, 0.96, 0.90]);
    let ambient_color = vec3(sun, "GfxWorldSun", "ambientColor").unwrap_or([0.22, 0.24, 0.28]);
    let sky_color = vec3(sun, "GfxWorldSun", "skyColor").unwrap_or([0.45, 0.62, 0.85]);
    let fog_color = vec3(fog, "GfxWorldFog", "fogColor").unwrap_or([0.55, 0.65, 0.78]);
    let fog_start = v.member("GfxWorldFog", "baseDist").and_then(|o| v.f32(fog + o)).filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(1500.0);
    let fog_half_dist = v.member("GfxWorldFog", "halfDist").and_then(|o| v.f32(fog + o)).filter(|x| x.is_finite() && *x > 10.0).unwrap_or(12000.0);
    let fog_opacity = v.member("GfxWorldFog", "fogOpacity").and_then(|o| v.f32(fog + o)).filter(|x| x.is_finite()).unwrap_or(0.55).clamp(0.0, 1.0);
    Some(T6Atmosphere { sun_color, ambient_color, sky_color, fog_color, fog_start, fog_half_dist, fog_opacity })
}

/// Decodes the `GfxWorld` whose header is at `hdr` (called from the walker's hook).
pub(crate) fn read_world(v: &View<'_, '_>, hdr: u32, materials: &HashMap<u32, T6Material>, want_static: bool) -> Option<T6World> {
    let m = |s: &str, n: &str| v.member(s, n);
    let draw = hdr + m("GfxWorld", "draw")?;
    let size0 = v.u32(draw + m("GfxWorldDraw", "vertexDataSize0")?)? as usize;
    let vd0 = v.ptr(draw + m("GfxWorldDraw", "vd0")?)?;
    let index_count = v.u32(draw + m("GfxWorldDraw", "indexCount")?)? as usize;
    let indices_ptr = v.ptr(draw + m("GfxWorldDraw", "indices")?)?;
    if vd0 == 0 || indices_ptr == 0 {
        return None;
    }
    let mut w = T6World {
        name: v.cstr(v.ptr(hdr + m("GfxWorld", "name")?)?).unwrap_or_default(),
        atmosphere: read_atmosphere(v, hdr),
        skybox_name: m("GfxWorld", "skyBoxModel").and_then(|o| v.ptr(hdr + o)).and_then(|p| v.cstr(p)).filter(|s| !s.is_empty()),
        ..Default::default()
    };
    let (mn, mx) = (hdr + m("GfxWorld", "mins")?, hdr + m("GfxWorld", "maxs")?);
    for k in 0..3u32 {
        w.mins[k as usize] = v.f32(mn + 4 * k)?;
        w.maxs[k as usize] = v.f32(mx + 4 * k)?;
    }
    w.vertex_data = v.bytes(vd0, size0)?.to_vec();
    w.indices = v.bytes(indices_ptr, index_count * 2)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    if let (Some(lmc_off), Some(lms_off), Some(lm_stride), Some(pri_off), Some(img_name_off)) = (
        m("GfxWorldDraw", "lightmapCount"),
        m("GfxWorldDraw", "lightmaps"),
        v.struct_size("GfxLightmapArray"),
        m("GfxLightmapArray", "primary"),
        m("GfxImage", "name"),
    ) {
        let lmc = v.u32(draw + lmc_off).unwrap_or(0).min(256);
        let lms = v.ptr(draw + lms_off).unwrap_or(0);
        if lms != 0 && lm_stride > 0 {
            for i in 0..lmc {
                let p_img = v.ptr(lms + i * lm_stride + pri_off).unwrap_or(0);
                let lname = (p_img != 0)
                    .then(|| v.ptr(p_img + img_name_off).and_then(|p| v.cstr(p)))
                    .flatten()
                    .map(|n| n.trim_start_matches(['*', ',']).to_ascii_lowercase())
                    .filter(|n| !n.is_empty());
                w.lightmaps.push(lname);
            }
        }
    }
    let count = v.u32(hdr + m("GfxWorld", "surfaceCount")?)?;
    let dpvs = hdr + m("GfxWorld", "dpvs")?;
    let static_sc = m("GfxWorldDpvsStatic", "staticSurfaceCount").and_then(|o| v.u32(dpvs + o)).unwrap_or(count);
    w.static_surface_count = static_sc.min(count) as usize;
    if let (Some(mc), Some(mptr), Some(msz), Some(bsc), Some(bsi)) = (
        m("GfxWorld", "modelCount").and_then(|o| v.u32(hdr + o)),
        m("GfxWorld", "models").and_then(|o| v.ptr(hdr + o)),
        v.struct_size("GfxBrushModel"),
        m("GfxBrushModel", "surfaceCount"),
        m("GfxBrushModel", "startSurfIndex"),
    ) {
        if mptr != 0 && msz > 0 && mc <= 8192 {
            for i in 0..mc {
                let at = mptr + i * msz;
                let surf_count = v.u32(at + bsc).unwrap_or(0);
                let start_surf = v.u32(at + bsi).unwrap_or(0);
                w.brush_models.push(T6BrushModel { start_surf, surf_count });
            }
        }
    }
    if want_static {
        let n = v.u32(dpvs + m("GfxWorldDpvsStatic", "smodelCount")?)?;
        let insts = v.ptr(dpvs + m("GfxWorldDpvsStatic", "smodelDrawInsts")?)?;
        if insts != 0 {
            let size = v.struct_size("GfxStaticModelDrawInst")?;
            let (place, model) = (m("GfxStaticModelDrawInst", "placement")?, m("GfxStaticModelDrawInst", "model")?);
            let (po, pa, ps) = (m("GfxPackedPlacement", "origin")?, m("GfxPackedPlacement", "axis")?, m("GfxPackedPlacement", "scale")?);
            for i in 0..n {
                let at = insts + i * size;
                let f = |o: u32| v.f32(o);
                let mut inst = T6StaticInstance { scale: f(at + place + ps)?, ..Default::default() };
                for k in 0..3u32 {
                    inst.origin[k as usize] = f(at + place + po + 4 * k)?;
                    for j in 0..3u32 {
                        inst.axis[k as usize][j as usize] = f(at + place + pa + 12 * k + 4 * j)?;
                    }
                }
                match v.asset_id_at_slot(at + model) {
                    Some(id) => {
                        inst.id = id;
                        w.instances.push(inst);
                    }
                    None => w.static_missing += 1,
                }
            }
        }
    }
    let surfaces = v.ptr(dpvs + m("GfxWorldDpvsStatic", "surfaces")?)?;
    if surfaces == 0 {
        return Some(w);
    }
    let size = v.struct_size("GfxSurface")?;
    let (tris, material, bounds) = (m("GfxSurface", "tris")?, m("GfxSurface", "material")?, m("GfxSurface", "bounds")?);
    let lm_idx_off = m("GfxSurface", "lightmapIndex");
    let (vo0, tri_count, base) = (m("srfTriangles_t", "vertexDataOffset0")?, m("srfTriangles_t", "triCount")?, m("srfTriangles_t", "baseIndex")?);
    for i in 0..count {
        let s = surfaces + i * size;
        let mut surf = T6WorldSurface {
            vertex_offset: v.u32(s + tris + vo0)?,
            base_index: v.u32(s + tris + base)?,
            tri_count: v.u16(s + tris + tri_count)?,
            lightmap_index: lm_idx_off.and_then(|o| v.u8(s + o)).unwrap_or(31),
            material: v.asset_id_at_slot(s + material).and_then(|id| materials.get(&id)).cloned(),
            ..Default::default()
        };
        for k in 0..3u32 {
            surf.mins[k as usize] = v.f32(s + bounds + 4 * k)?;
            surf.maxs[k as usize] = v.f32(s + bounds + 12 + 4 * k)?;
        }
        w.surfaces.push(surf);
    }
    Some(w)
}

fn light_at(v: &View<'_, '_>, at: u32, primary: bool, name: Option<String>) -> Option<MapLight> {
    // ComPrimaryLight (196 bytes) and GfxHeroLight (56 bytes) start alike: type, three bytes, colour, direction, origin, radius, cosHalfFovOuter
    // and cosHalfFovInner (at 44, 48 in the primary light, 40, 44, 48 in the hero light)
    let sname = if primary { "ComPrimaryLight" } else { "GfxHeroLight" };
    let m = |n: &str| v.member(sname, n);
    let vec3 = |n: &str| -> Option<[f32; 3]> { let o = at + m(n)?; Some([v.f32(o)?, v.f32(o + 4)?, v.f32(o + 8)?]) };
    let ty = v.u8(at + m("type")?)?;
    Some(MapLight {
        kind: LightKind::of_t6(ty),
        ty,
        color: vec3("color")?,
        direction: vec3("dir")?,
        origin: vec3("origin")?,
        radius: v.f32(at + m("radius")?)?,
        cos_outer: v.f32(at + m("cosHalfFovOuter")?)?,
        cos_inner: v.f32(at + m("cosHalfFovInner")?)?,
        exponent: if primary { v.u8(at + m("exponent")?)? as i32 } else { v.u32(at + m("exponent")?)? as i32 },
        hero: !primary,
        name,
    })
}

/// Reads the primary lights of the `ComWorld` whose header is at `hdr` (called from the walker's hook).
pub(crate) fn read_com_lights(v: &View<'_, '_>, hdr: u32, out: &mut MapLights) {
    let Some(count) = v.member("ComWorld", "primaryLightCount").and_then(|o| v.u32(hdr + o)) else { return };
    let Some(ptr) = v.member("ComWorld", "primaryLights").and_then(|o| v.ptr(hdr + o)) else { return };
    let Some(size) = v.struct_size("ComPrimaryLight") else { return };
    if ptr == 0 || count > 4096 {
        return;
    }
    let def = v.member("ComPrimaryLight", "defName");
    for i in 0..count {
        let at = ptr + i * size;
        let name = def.and_then(|o| v.ptr(at + o)).and_then(|p| v.cstr(p));
        match light_at(v, at, true, name) {
            Some(l) => out.primary.push(l),
            None => break,
        }
    }
}

/// Reads the hero-only lights and the sun's light index of the `GfxWorld` whose header is at `hdr`.
pub(crate) fn read_hero_lights(v: &View<'_, '_>, hdr: u32, out: &mut MapLights) {
    out.sun_index = v.member("GfxWorld", "sunPrimaryLightIndex").and_then(|o| v.u32(hdr + o));
    let Some(count) = v.member("GfxWorld", "heroLightCount").and_then(|o| v.u32(hdr + o)) else { return };
    let Some(ptr) = v.member("GfxWorld", "heroLights").and_then(|o| v.ptr(hdr + o)) else { return };
    let Some(size) = v.struct_size("GfxHeroLight") else { return };
    if ptr == 0 || count > 4096 {
        return;
    }
    for i in 0..count {
        match light_at(v, ptr + i * size, false, None) {
            Some(l) => out.hero.push(l),
            None => break,
        }
    }
}

fn vertex_lmap_uv(b: &[u8]) -> [f32; 2] {
    let lm = u32::from_le_bytes([b[32], b[33], b[34], b[35]]);
    [
        half_to_f32((lm & 0xFFFF) as u16),
        half_to_f32((lm >> 16) as u16),
    ]
}

fn multi_layer_or_foliage(mat_lc: &str, mdl_lc: &str, tech_lc: &str) -> bool {
    mat_lc.starts_with('*')
        || [
            "foliage", "sway", "tree", "palm", "frond", "leaf", "leaves", "bush", "shrub",
            "fern", "vine", "ivy", "plant", "grass", "weed", "hedge", "canopy",
        ]
        .iter()
        .any(|kw| tech_lc.contains(kw) || mat_lc.contains(kw) || mdl_lc.contains(kw))
}

fn second_color_layer(mat: Option<&T6Material>) -> Option<String> {
    let m = mat?;
    let primary = m.color.as_deref().unwrap_or("");
    m.textures
        .iter()
        .filter(|(sem, _)| *sem == 2 || (0xC..=0x1B).contains(sem))
        .map(|(_, img)| img)
        .find(|img| !img.eq_ignore_ascii_case(primary))
        .cloned()
}

fn vertex(b: &[u8]) -> Vertex {
    let f = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let tc = u(20);
    let unit = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if l > 1e-6 { [v[0] / l, v[1] / l, v[2] / l] } else { v }
    };
    Vertex {
        pos: [f(0), f(4), f(8)],
        binormal_sign: f(12),
        color: [b[16], b[17], b[18], b[19]],
        uv: [half_to_f32((tc & 0xFFFF) as u16), half_to_f32((tc >> 16) as u16)],
        normal: unit(unpack_unit_vec(u(24))),
        tangent: unit(unpack_unit_vec(u(28))),
    }
}

impl T6World {
    /// Points the instances at the models decoded from the zone (`ids` maps the walker's asset ids to indices of `decoded`);
    /// only the models the instances use are kept, and an instance whose model is missing or a stub is dropped and counted.
    pub(crate) fn resolve_static_models(&mut self, ids: &HashMap<u32, usize>, decoded: &[T6Model]) {
        let mut local: HashMap<usize, usize> = HashMap::new();
        let mut kept = Vec::new();
        for mut inst in std::mem::take(&mut self.instances) {
            let Some(&idx) = ids.get(&inst.id) else {
                self.static_missing += 1;
                continue;
            };
            let m = &decoded[idx];
            if m.lods.is_empty() || m.surfaces.is_empty() {
                let clean = m.name.trim_start_matches(',').trim().to_string();
                if !clean.is_empty() {
                    self.missing_models.push(T6EntityPlacement {
                        model_name: clean,
                        destructible_def: None,
                        origin: inst.origin,
                        axis: inst.axis,
                        scale: inst.scale,
                    });
                } else {
                    self.static_missing += 1;
                }
                continue;
            }
            inst.model = match local.get(&idx) {
                Some(&l) => l,
                None => {
                    self.models.push(m.clone());
                    local.insert(idx, self.models.len() - 1);
                    self.models.len() - 1
                }
            };
            kept.push(inst);
        }
        self.instances = kept;
    }

    /// Resolves `MapEnts` named `XModel` / `DestructibleDef` placements against the decoded zone models.
    /// Any placement whose model is not present (or is a stub) is moved to `self.missing_models` for companion-zone lookup.
    pub(crate) fn resolve_entity_placements(
        &mut self,
        entity_placements: Vec<T6EntityPlacement>,
        ids: &HashMap<u32, usize>,
        decoded: &[T6Model],
        destructible_models: &HashMap<String, (Option<u32>, Option<u32>)>,
    ) {
        if entity_placements.is_empty() {
            return;
        }
        let mut by_name: HashMap<String, usize> = HashMap::new();
        for (i, m) in decoded.iter().enumerate() {
            if m.lods.is_empty() || m.surfaces.is_empty() {
                continue;
            }
            let key = m.name.trim_start_matches(',').to_ascii_lowercase();
            if !key.is_empty() {
                by_name.entry(key).or_insert(i);
            }
        }
        let mut local: HashMap<usize, usize> = HashMap::new();
        for (i, m) in self.models.iter().enumerate() {
            let key = m.name.trim_start_matches(',').to_ascii_lowercase();
            if let Some(&dec_idx) = by_name.get(&key) {
                local.entry(dec_idx).or_insert(i);
            }
        }
        for ep in entity_placements {
            let clean_name = ep.model_name.trim_start_matches(',').to_ascii_lowercase();
            let mut resolved_dec: Option<usize> = (!clean_name.is_empty()).then(|| by_name.get(&clean_name).copied()).flatten();
            if resolved_dec.is_none() {
                if let Some(dname) = &ep.destructible_def {
                    if let Some(&(pristine, model)) = destructible_models.get(&dname.to_ascii_lowercase()) {
                        for id_opt in [pristine, model] {
                            if let Some(id) = id_opt {
                                if let Some(&dec_idx) = ids.get(&id) {
                                    let m = &decoded[dec_idx];
                                    if !m.lods.is_empty() && !m.surfaces.is_empty() {
                                        resolved_dec = Some(dec_idx);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let Some(dec_idx) = resolved_dec else {
                if !clean_name.is_empty() {
                    self.missing_models.push(ep);
                }
                continue;
            };
            // Deduplicate if DynEntityDef already placed the exact same model at the same origin.
            let mname = decoded[dec_idx].name.trim_start_matches(',').to_ascii_lowercase();
            let dup = self.instances.iter().any(|inst| {
                let d2 = (0..3).map(|c| (inst.origin[c] - ep.origin[c]).powi(2)).sum::<f32>();
                d2 < 1.0 && self.models.get(inst.model).is_some_and(|m| m.name.trim_start_matches(',').to_ascii_lowercase() == mname)
            });
            if dup {
                continue;
            }
            let local_idx = match local.get(&dec_idx) {
                Some(&l) => l,
                None => {
                    self.models.push(decoded[dec_idx].clone());
                    let idx = self.models.len() - 1;
                    local.insert(dec_idx, idx);
                    idx
                }
            };
            self.instances.push(T6StaticInstance {
                model: local_idx,
                origin: ep.origin,
                axis: ep.axis,
                scale: ep.scale,
                id: 0,
            });
        }
    }

    /// Resolves any remaining `missing_models` from companion fastfiles in `dir` (`patch_mp.ff`, `common_mp.ff`, etc.).
    pub(crate) fn resolve_companion_models(&mut self, dir: &std::path::Path, current_zone: &std::path::Path) {
        use std::collections::HashSet;
        if self.missing_models.is_empty() {
            return;
        }
        let mut wanted: HashSet<String> = self
            .missing_models
            .iter()
            .filter_map(|e| {
                let k = e.model_name.trim_start_matches(',').to_ascii_lowercase();
                (!k.is_empty()).then_some(k)
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let mut local: HashMap<String, usize> = HashMap::new();
        for (i, m) in self.models.iter().enumerate() {
            local.entry(m.name.trim_start_matches(',').to_ascii_lowercase()).or_insert(i);
        }
        for cname in ["patch_mp.ff", "common_mp.ff", "patch_zm.ff", "common_zm.ff", "common.ff"] {
            if wanted.is_empty() {
                break;
            }
            let cpath = dir.join(cname);
            if !cpath.is_file() || cpath == current_zone {
                continue;
            }
            let Ok(zone) = ZoneImage::open_shared(Game::T6, &cpath) else { continue };
            let found = super::t6_models::read_named_models(&zone, &wanted);
            for m in found {
                if m.lods.is_empty() || m.surfaces.is_empty() {
                    continue;
                }
                let key = m.name.trim_start_matches(',').to_ascii_lowercase();
                if wanted.remove(&key) && !local.contains_key(&key) {
                    self.models.push(m);
                    local.insert(key, self.models.len() - 1);
                }
            }
        }
        let remaining = std::mem::take(&mut self.missing_models);
        for ep in remaining {
            let key = ep.model_name.trim_start_matches(',').to_ascii_lowercase();
            if let Some(&local_idx) = local.get(&key) {
                self.instances.push(T6StaticInstance {
                    model: local_idx,
                    origin: ep.origin,
                    axis: ep.axis,
                    scale: ep.scale,
                    id: 0,
                });
            } else {
                self.static_missing += 1;
            }
        }
    }

    /// One model surface per material (names in the same order, textures alongside), each holding only the vertices its
    /// triangles use. A surface whose indices run outside the vertex bytes is skipped.
    pub fn to_model(&self) -> (Model, Vec<String>, Vec<SurfaceTextures>) {
        self.to_model_with(false)
    }

    /// Like [`to_model`](Self::to_model); with `with_static` the placed static models (LOD 0, instance transforms applied)
    /// are added to the surfaces of their materials. A model with no geometry (a stub) adds nothing.
    pub fn to_model_with(&self, with_static: bool) -> (Model, Vec<String>, Vec<SurfaceTextures>) {
        let mut by_material: HashMap<String, usize> = HashMap::new();
        let (mut names, mut textures, mut surfaces): (Vec<String>, Vec<SurfaceTextures>, Vec<Surface>) = Default::default();
        let world_slice = &self.surfaces[..self.static_surface_count.min(self.surfaces.len())];
        for s in world_slice {
            let (base, n) = (s.base_index as usize, 3 * s.tri_count as usize);
            let Some(ix) = self.indices.get(base..base + n) else { continue };
            if n == 0 || ix.iter().any(|&i| s.vertex_offset as usize + (i as usize + 1) * VERTEX_BYTES > self.vertex_data.len()) {
                continue;
            }
            let name = s.material.as_ref().map(|m| m.name.trim_start_matches(',').to_string()).unwrap_or_else(|| "unknown".into());
            let slot = *by_material.entry(name.clone()).or_insert_with(|| {
                names.push(name.clone());
                textures.push(s.material.as_ref().map(|m| SurfaceTextures { color: m.color.clone(), normal: m.normal.clone(), spec: m.spec.clone(), ..Default::default() }).unwrap_or_default());
                surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
                surfaces.len() - 1
            });
            let out = &mut surfaces[slot];
            let multi_layer = name.starts_with('*');
            let mut remap: HashMap<u16, u32> = HashMap::new();
            for &i in ix {
                let new = *remap.entry(i).or_insert_with(|| {
                    let o = s.vertex_offset as usize + i as usize * VERTEX_BYTES;
                    let mut vx = vertex(&self.vertex_data[o..o + VERTEX_BYTES]);
                    if multi_layer {
                        vx.color = [255, 255, 255, 255];
                    }
                    out.vertices.push(vx);
                    out.vertices.len() as u32 - 1
                });
                out.indices.push(new);
            }
        }
        if with_static {
            for inst in &self.instances {
                let Some(m) = self.models.get(inst.model) else { continue };
                let Some(lod) = m.lods.first() else { continue };
                let a = inst.axis;
                let place = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|c| inst.origin[c] + inst.scale * (p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c])) };
                let turn = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|c| p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c]) };
                for (k, s) in m.lod_surfaces(0).iter().enumerate() {
                    if s.vertices.is_empty() || s.triangles.is_empty() {
                        continue;
                    }
                    let mat = m.materials.get(lod.surf_index as usize + k).and_then(|x| x.as_ref());
                    let name = mat.map(|x| x.name.trim_start_matches(',').to_string()).unwrap_or_else(|| "unknown".into());
                    let slot = *by_material.entry(name.clone()).or_insert_with(|| {
                        names.push(name.clone());
                        textures.push(mat.map(|x| SurfaceTextures { color: x.color.clone(), normal: x.normal.clone(), spec: x.spec.clone(), ..Default::default() }).unwrap_or_default());
                        surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
                        surfaces.len() - 1
                    });
                    let out = &mut surfaces[slot];
                    let base = out.vertices.len() as u32;
                    out.vertices.extend(s.vertices.iter().map(|v| Vertex { pos: place(v.pos), normal: turn(v.normal), tangent: turn(v.tangent), binormal_sign: v.binormal_sign, uv: v.uv, color: v.color }));
                    out.indices.extend(s.triangles.iter().flat_map(|t| t.map(|i| base + i as u32)));
                }
            }
        }
        (Model { name: if self.name.is_empty() { "map".into() } else { self.name.clone() }, surfaces }, names, textures)
    }

    /// Builds a full viewer-ready [`T6MapData`] with separate world and static-model surface ranges,
    /// per-material render states (`alpha_test`, `blend`, `cull`, `polygon_offset`), `envMapParms`,
    /// and the `image_name -> ipak_hash` map needed to load streamed textures from `zone/all/*.ipak`.
    pub fn to_map_data(&self, with_static: bool, static_lod: usize, lights: MapLights) -> T6MapData {
        use crate::render_scene::{WorldSceneExtras, WorldSurfaceExtra};
        let mut by_world_mat: HashMap<(String, u8), usize> = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        let mut textures: Vec<SurfaceTextures> = Vec::new();
        let mut states: Vec<Option<MaterialState>> = Vec::new();
        let mut env: Vec<Option<[f32; 4]>> = Vec::new();
        let mut surfaces: Vec<Surface> = Vec::new();
        let mut surf_extras: Vec<WorldSurfaceExtra> = Vec::new();
        let mut image_hashes: HashMap<String, u32> = HashMap::new();

        let mut record_hashes = |mat: Option<&T6Material>| {
            if let Some(m) = mat {
                for (img_name, &h) in &m.image_hashes {
                    if h != 0 {
                        let k = img_name.trim_start_matches(',').to_ascii_lowercase();
                        image_hashes.entry(k).or_insert(h);
                    }
                }
            }
        };

        let tint_for = |name: &str, mat: Option<&T6Material>, is_world: bool| -> ([f32; 3], bool) {
            // World water shaders (e.g. wpc/bri_water_river, wpc/water_ocean_mp_carrier) pack wave-height/foam
            // channels or $white masks into their colour slot instead of a literal RGB albedo.
            let is_water_mask = crate::modelindex::MaterialState::is_water_material_name(name, is_world)
                && mat.is_none_or(|m| {
                    m.color.as_deref().is_none_or(|c| {
                        let cl = c.to_ascii_lowercase();
                        cl.starts_with("~$white") || cl.starts_with("$white") || cl.contains("_waves") || cl.contains("_flow") || cl.contains("reveal")
                    })
                });
            if is_water_mask {
                return ([0.10, 0.19, 0.26], true);
            }
            if let Some(t) = mat.and_then(|m| m.color_tint) {
                let max = t[0].max(t[1]).max(t[2]);
                if max > 0.01 && t.iter().all(|x| x.is_finite()) {
                    return ([t[0].clamp(0.0, 1.0), t[1].clamp(0.0, 1.0), t[2].clamp(0.0, 1.0)], false);
                }
            }
            ([1.0, 1.0, 1.0], false)
        };
        let apply_tint = |c: [u8; 4], tint: [f32; 3]| -> [u8; 4] {
            [
                (c[0] as f32 * tint[0]).round().clamp(0.0, 255.0) as u8,
                (c[1] as f32 * tint[1]).round().clamp(0.0, 255.0) as u8,
                (c[2] as f32 * tint[2]).round().clamp(0.0, 255.0) as u8,
                c[3],
            ]
        };

        let world_slice = &self.surfaces[..self.static_surface_count.min(self.surfaces.len())];
        for s in world_slice {
            let (base, n) = (s.base_index as usize, 3 * s.tri_count as usize);
            let Some(ix) = self.indices.get(base..base + n) else { continue };
            if n == 0 || ix.iter().any(|&i| s.vertex_offset as usize + (i as usize + 1) * VERTEX_BYTES > self.vertex_data.len()) {
                continue;
            }
            record_hashes(s.material.as_ref());
            let name = s.material.as_ref().map(|m| m.name.trim_start_matches(',').to_string()).unwrap_or_else(|| "unknown".into());
            // BO2 multi-layer materials (`*1n_128(base:layer2)`) pack layer blend weights into vertex RGBA;
            // keep `color` neutral for preview shaders while storing the real layer weight + second layer texture in `surf_extras`.
            let multi_layer = name.starts_with('*');
            let col2 = multi_layer.then(|| second_color_layer(s.material.as_ref())).flatten();
            let lmap_name = self.lightmaps.get(s.lightmap_index as usize).cloned().flatten();
            let (tint, is_water) = tint_for(&name, s.material.as_ref(), true);
            let slot = *by_world_mat.entry((name.clone(), s.lightmap_index)).or_insert_with(|| {
                names.push(name.clone());
                let mut stex = s.material.as_ref().map(|m| SurfaceTextures { color: m.color.clone(), normal: m.normal.clone(), spec: m.spec.clone(), ..Default::default() }).unwrap_or_default();
                if is_water {
                    stex.color = None;
                }
                textures.push(stex);
                states.push(s.material.as_ref().and_then(|m| m.state));
                let ep = s.material.as_ref().and_then(|m| m.env_map_parms).or_else(|| is_water.then_some([0.12, 0.78, 2.5, 1.0]));
                env.push(ep);
                surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
                surf_extras.push(WorldSurfaceExtra {
                    lightmap: lmap_name,
                    color2: col2,
                    is_water,
                    ..WorldSurfaceExtra::default()
                });
                surfaces.len() - 1
            });
            let out = &mut surfaces[slot];
            let ext = &mut surf_extras[slot];
            let mut remap: HashMap<u16, u32> = HashMap::new();
            for &i in ix {
                let new = *remap.entry(i).or_insert_with(|| {
                    let o = s.vertex_offset as usize + i as usize * VERTEX_BYTES;
                    let raw_v = &self.vertex_data[o..o + VERTEX_BYTES];
                    let mut vx = vertex(raw_v);
                    let weight = if multi_layer { 255u8.saturating_sub(vx.color[3]) } else { 0 };
                    if multi_layer {
                        vx.color = [255, 255, 255, 255];
                    }
                    vx.color = apply_tint(vx.color, tint);
                    ext.lmap_uvs.push(vertex_lmap_uv(raw_v));
                    ext.layer_weights.push(weight);
                    out.vertices.push(vx);
                    out.vertices.len() as u32 - 1
                });
                out.indices.push(new);
            }
        }
        // Place entity-referenced GfxBrushModels (`*1..`) at their real MapEnts (origin, angles) instead of `(0, 0, 0)`.
        for bp in &self.brush_placements {
            let Some(bm) = self.brush_models.get(bp.model_idx) else { continue };
            if bm.surf_count == 0 {
                continue;
            }
            let start = bm.start_surf as usize;
            let end = (start + bm.surf_count as usize).min(self.surfaces.len());
            let Some(slice) = self.surfaces.get(start..end) else { continue };
            let a = bp.axis;
            let place = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| bp.origin[c] + p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c])
            };
            let turn = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c])
            };
            for s in slice {
                let (base, n) = (s.base_index as usize, 3 * s.tri_count as usize);
                let Some(ix) = self.indices.get(base..base + n) else { continue };
                if n == 0 || ix.iter().any(|&i| s.vertex_offset as usize + (i as usize + 1) * VERTEX_BYTES > self.vertex_data.len()) {
                    continue;
                }
                record_hashes(s.material.as_ref());
                let name = s.material.as_ref().map(|m| m.name.trim_start_matches(',').to_string()).unwrap_or_else(|| "unknown".into());
                let multi_layer = name.starts_with('*');
                let col2 = multi_layer.then(|| second_color_layer(s.material.as_ref())).flatten();
                let lmap_name = self.lightmaps.get(s.lightmap_index as usize).cloned().flatten();
                let (tint, is_water) = tint_for(&name, s.material.as_ref(), true);
                let slot = *by_world_mat.entry((name.clone(), s.lightmap_index)).or_insert_with(|| {
                    names.push(name.clone());
                    let mut stex = s.material.as_ref().map(|m| SurfaceTextures { color: m.color.clone(), normal: m.normal.clone(), spec: m.spec.clone(), ..Default::default() }).unwrap_or_default();
                    if is_water {
                        stex.color = None;
                    }
                    textures.push(stex);
                    states.push(s.material.as_ref().and_then(|m| m.state));
                    let ep = s.material.as_ref().and_then(|m| m.env_map_parms).or_else(|| is_water.then_some([0.12, 0.78, 2.5, 1.0]));
                    env.push(ep);
                    surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
                    surf_extras.push(WorldSurfaceExtra {
                        lightmap: lmap_name,
                        color2: col2,
                        is_water,
                        ..WorldSurfaceExtra::default()
                    });
                    surfaces.len() - 1
                });
                let out = &mut surfaces[slot];
                let ext = &mut surf_extras[slot];
                let mut remap: HashMap<u16, u32> = HashMap::new();
                for &i in ix {
                    let new = *remap.entry(i).or_insert_with(|| {
                        let o = s.vertex_offset as usize + i as usize * VERTEX_BYTES;
                        let raw_v = &self.vertex_data[o..o + VERTEX_BYTES];
                        let mut vx = vertex(raw_v);
                        let weight = if multi_layer { 255u8.saturating_sub(vx.color[3]) } else { 0 };
                        vx.pos = place(vx.pos);
                        vx.normal = turn(vx.normal);
                        vx.tangent = turn(vx.tangent);
                        if multi_layer {
                            vx.color = [255, 255, 255, 255];
                        }
                        vx.color = apply_tint(vx.color, tint);
                        ext.lmap_uvs.push(vertex_lmap_uv(raw_v));
                        ext.layer_weights.push(weight);
                        out.vertices.push(vx);
                        out.vertices.len() as u32 - 1
                    });
                    out.indices.push(new);
                }
            }
        }
        let world_surfaces = surfaces.len();

        if with_static {
            let mut by_static_mat: HashMap<String, usize> = HashMap::new();
            for inst in &self.instances {
                let Some(m) = self.models.get(inst.model) else { continue };
                if m.lods.is_empty() {
                    continue;
                }
                let lod_idx = static_lod.min(m.lods.len() - 1);
                let lod = &m.lods[lod_idx];
                let a = inst.axis;
                let place = |p: [f32; 3]| -> [f32; 3] {
                    std::array::from_fn(|c| inst.origin[c] + inst.scale * (p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c]))
                };
                let turn = |p: [f32; 3]| -> [f32; 3] {
                    std::array::from_fn(|c| p[0] * a[0][c] + p[1] * a[1][c] + p[2] * a[2][c])
                };
                for (k, s) in m.lod_surfaces(lod_idx).iter().enumerate() {
                    if s.vertices.is_empty() || s.triangles.is_empty() {
                        continue;
                    }
                    let mat = m.materials.get(lod.surf_index as usize + k).and_then(|x| x.as_ref());
                    record_hashes(mat);
                    let name = mat.map(|x| x.name.trim_start_matches(',').to_string()).unwrap_or_else(|| "unknown".into());
                    let lower_mat = name.to_ascii_lowercase();
                    let lower_mdl = m.name.to_ascii_lowercase();
                    let tech_lc = mat
                        .and_then(|x| x.techset.as_deref())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    // BO2 wind-sway foliage XModels store 3D branch/frond sway phase & stiffness in vertex RGB
                    // rather than albedo vertex tint; strip non-tint RGB weights so palm fronds/trees render true green.
                    let wind_weights_in_vcol = multi_layer_or_foliage(&lower_mat, &lower_mdl, &tech_lc);
                    let (tint, is_water) = tint_for(&name, mat, false);
                    let slot = *by_static_mat.entry(name.clone()).or_insert_with(|| {
                        names.push(name.clone());
                        textures.push(mat.map(|x| SurfaceTextures { color: x.color.clone(), normal: x.normal.clone(), spec: x.spec.clone(), ..Default::default() }).unwrap_or_default());
                        states.push(mat.and_then(|x| x.state));
                        let ep = mat.and_then(|x| x.env_map_parms).or_else(|| is_water.then_some([0.12, 0.78, 2.5, 1.0]));
                        env.push(ep);
                        surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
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
                        color: apply_tint(if wind_weights_in_vcol { [255, 255, 255, v.color[3]] } else { v.color }, tint),
                    }));
                    out.indices.extend(s.triangles.iter().flat_map(|t| t.map(|i| base + i as u32)));
                }
            }
        }

        surf_extras.resize_with(surfaces.len(), WorldSurfaceExtra::default);
        let analytical_lights: Vec<MapLight> = lights.all().cloned().collect();
        T6MapData {
            model: Model { name: if self.name.is_empty() { "map".into() } else { self.name.clone() }, surfaces },
            names,
            textures,
            states,
            env,
            image_hashes,
            lights,
            atmosphere: self.atmosphere,
            skybox_name: self.skybox_name.clone(),
            world_surfaces,
            scene_extras: WorldSceneExtras {
                surfaces: surf_extras,
                analytical_lights,
                inline_images: Vec::new(),
            },
        }
    }
}

/// Decodes inline `GfxImageLoadDef` textures (such as baked map `*lightmap*_primary` atlases) into [`crate::modeltex::TexImage`].
pub fn decode_inline_zone_tex_images(
    game: super::schema_walk::Game,
    path: &std::path::Path,
) -> Vec<(String, crate::modeltex::TexImage)> {
    let Ok(inlines) = super::iw_assets::read_inline_images(game, path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in inlines {
        let Ok(hdr) = crate::iwi::Header::parse(&item.iwi_bytes) else {
            continue;
        };
        if hdr.map_type() != crate::iwi::MapType::Tex2D {
            continue;
        }
        let Ok(levels) = crate::iwi::decode_all_levels(&item.iwi_bytes, &hdr) else {
            continue;
        };
        let mips: Vec<crate::modeltex::MipLevel> = levels
            .into_iter()
            .filter_map(|decoded| {
                decoded.faces.into_iter().next().map(|rgba| crate::modeltex::MipLevel {
                    width: decoded.width,
                    height: decoded.height,
                    rgba,
                })
            })
            .collect();
        if !mips.is_empty() {
            out.push((
                item.name,
                crate::modeltex::TexImage {
                    mips,
                    clamp_u: (hdr.flags & 0x10) != 0,
                    clamp_v: (hdr.flags & 0x20) != 0,
                },
            ));
        }
    }
    out
}

/// Opens a Black Ops II fastfile and returns the full viewer [`T6MapData`] (world + placed static models,
/// material render states, IPAK image hashes, embedded lightmaps, and lights) along with the walk report.
pub fn map_data_of_t6_file(path: &std::path::Path, with_static: bool, static_lod: usize) -> anyhow::Result<(Option<T6MapData>, WalkReport)> {
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    let (mut models, report) = super::t6_models::read_zone_with(&zone, false, true, with_static);
    let lights = models.lights;
    if with_static {
        if let (Some(w), Some(dir)) = (models.world.as_mut(), path.parent()) {
            w.resolve_companion_models(dir, path);
        }
    }
    let mut map_data = models.world.map(|w| w.to_map_data(with_static, static_lod, lights));
    if let Some(d) = map_data.as_mut() {
        d.scene_extras.inline_images = decode_inline_zone_tex_images(Game::T6, path);
    }
    Ok((map_data, report))
}

/// Walks a Black Ops II zone and returns the map it holds, with its material names and their textures; `None` when the zone has
/// no `GfxWorld`.
pub fn model_of_t6_zone(zone: &ZoneImage) -> Option<(Model, Vec<String>, Vec<SurfaceTextures>)> {
    model_of_t6_zone_with(zone, false)
}

/// [`model_of_t6_zone`] with the map's placed static models added when `with_static` is set.
pub fn model_of_t6_zone_with(zone: &ZoneImage, with_static: bool) -> Option<(Model, Vec<String>, Vec<SurfaceTextures>)> {
    let (models, _) = super::t6_models::read_zone_with(zone, false, true, with_static);
    models.world.map(|w| w.to_model_with(with_static))
}

/// [`model_of_t6_zone_with`] and the map's lights.
pub fn map_of_t6_zone(zone: &ZoneImage, with_static: bool) -> Option<(Model, Vec<String>, Vec<SurfaceTextures>, MapLights)> {
    let (models, _) = super::t6_models::read_zone_with(zone, false, true, with_static);
    let lights = models.lights;
    models.world.map(|w| {
        let (m, n, t) = w.to_model_with(with_static);
        (m, n, t, lights)
    })
}

/// Opens a Black Ops II fastfile and returns its map and lights (see [`map_of_t6_zone`]) with the walk's report.
pub fn map_of_t6_file(path: &std::path::Path, with_static: bool) -> anyhow::Result<(Option<(Model, Vec<String>, Vec<SurfaceTextures>, MapLights)>, WalkReport)> {
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    let (models, report) = super::t6_models::read_zone_with(&zone, false, true, with_static);
    let lights = models.lights;
    Ok((
        models.world.map(|w| {
            let (m, n, t) = w.to_model_with(with_static);
            (m, n, t, lights)
        }),
        report,
    ))
}

/// Opens a Black Ops II fastfile and returns its map (see [`model_of_t6_zone`]) with the walk's report.
pub fn model_of_t6_file(path: &std::path::Path) -> anyhow::Result<(Option<(Model, Vec<String>, Vec<SurfaceTextures>)>, WalkReport)> {
    model_of_t6_file_with(path, false)
}

/// [`model_of_t6_file`] with the map's placed static models added when `with_static` is set.
pub fn model_of_t6_file_with(path: &std::path::Path, with_static: bool) -> anyhow::Result<(Option<(Model, Vec<String>, Vec<SurfaceTextures>)>, WalkReport)> {
    let zone = ZoneImage::open_shared(Game::T6, path)?;
    let (models, report) = super::t6_models::read_zone_with(&zone, false, true, with_static);
    Ok((models.world.map(|w| w.to_model_with(with_static)), report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quat_to_axis_identity_and_90_yaw() {
        let id = quat_to_axis([0.0, 0.0, 0.0, 1.0]);
        assert!((id[0][0] - 1.0).abs() < 1e-5 && id[1][1] > 0.999 && id[2][2] > 0.999);
        let q = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array();
        let rot = quat_to_axis(q);
        assert!(rot[0][0].abs() < 1e-5 && (rot[0][1] - 1.0).abs() < 1e-5);
        assert!((rot[1][0] + 1.0).abs() < 1e-5 && rot[1][1].abs() < 1e-5);
    }

    #[test]
    fn parse_map_entities_splits_brushes_and_named_models() {
        let ents = r#"
{
"classname" "worldspawn"
}
{
"classname" "script_brushmodel"
"model" "*3"
"origin" "10 20 30"
"angles" "0 90 0"
}
{
"classname" "script_model"
"model" "veh_t6_nuketown_2020_car01_whole"
"origin" "-100 200 10"
"angles" "0 180 0"
"modelscale" "1.25"
}
{
"classname" "script_model"
"destructibledef" "veh_nuketown_2020_destructible_car_02"
"origin" "300 -400 0"
}
{
"classname" "script_model"
"model" "p6_bomb_case"
"script_gameobjectname" "sd"
"origin" "0 0 0"
}
{
"classname" "trigger_multiple"
"model" "*4"
}
"#;
        let (brushes, named) = parse_map_entities(ents);
        assert_eq!(brushes.len(), 1);
        assert_eq!(brushes[0].model_idx, 3);
        assert_eq!(brushes[0].origin, [10.0, 20.0, 30.0]);
        assert_eq!(named.len(), 2);
        assert_eq!(named[0].model_name, "veh_t6_nuketown_2020_car01_whole");
        assert!((named[0].scale - 1.25).abs() < 1e-6);
        assert_eq!(named[1].destructible_def.as_deref(), Some("veh_nuketown_2020_destructible_car_02"));
    }
}
