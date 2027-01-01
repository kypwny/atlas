//! A map's drawable geometry as a `Model` the viewer can show: the world's surfaces, grouped by material.

use super::replay::{Recorder, WorldRec};
use crate::model::{Model, Surface, Vertex, unpack_unit};
use crate::modelindex::{SEMANTIC_COLOR, SEMANTIC_NORMAL, SEMANTIC_SPECULAR, SurfaceTextures};
use std::collections::HashMap;

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

/// Builds the map as one model surface per material, with the material names in the same order. Vertices follow the world's
/// 44-byte layout (position, binormal sign, colour, texture and lightmap coordinates, packed normal and tangent); a surface's
/// triangles index its own run of vertices. A surface whose records run outside the image is skipped.
pub fn world_model(image: &[u8], w: &WorldRec) -> (Model, Vec<String>) {
    let (vat, vcount) = w.vertices;
    let (iat, icount) = w.indices;
    let mut by_material: HashMap<String, usize> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut surfaces: Vec<Surface> = Vec::new();
    let static_limit = if w.brush_models.1 > 0 && w.brush_models.0 + 60 <= image.len() {
        let count = u16_at(image, w.brush_models.0 + 52) as usize;
        let start = u16_at(image, w.brush_models.0 + 54) as usize;
        if start == 0 && count > 0 && count <= w.surfaces.len() {
            count
        } else {
            w.static_surface_count.unwrap_or(w.surfaces.len()).min(w.surfaces.len())
        }
    } else {
        w.static_surface_count.unwrap_or(w.surfaces.len()).min(w.surfaces.len())
    };
    // per source surface: a map from the world's vertex number to the material surface's own vertex number
    for (record, material) in w.surfaces.iter().take(static_limit) {
        if record + 24 > image.len() {
            continue;
        }
        let name = material.clone().unwrap_or_else(|| "unknown".into());
        if crate::modelindex::MaterialState::is_camera_hidden_material(&name, None) {
            continue;
        }
        // surfaces share banks of vertices: `first` is where the bank starts and the 16-bit indices count from it. Only the
        // vertices a surface uses are copied (the word at +8 is the bank size in stock zones and flags in CoDOL ones).
        let (first, triangles, base) = (u32_at(image, record + 4) as usize, u16_at(image, record + 10) as usize, u32_at(image, record + 12) as usize);
        if triangles == 0 || base + 3 * triangles > icount || first >= vcount {
            continue;
        }
        let indices: Vec<u32> = (0..3 * triangles).map(|k| u16_at(image, iat + 2 * (base + k)) as u32).collect();
        if indices.iter().any(|&i| first + i as usize >= vcount) {
            continue;
        }
        let slot = *by_material.entry(name.clone()).or_insert_with(|| {
            names.push(name.clone());
            surfaces.push(Surface { vertices: Vec::new(), indices: Vec::new(), rigid: Vec::new(), blend_counts: [0; 4], blend: Vec::new(), header: [0; 84] });
            surfaces.len() - 1
        });
        let s = &mut surfaces[slot];
        let mut remap: HashMap<u32, u32> = HashMap::new();
        for &i in &indices {
            let new = *remap.entry(i).or_insert_with(|| {
                let o = vat + 44 * (first + i as usize);
                s.vertices.push(Vertex {
                    pos: [f32_at(image, o), f32_at(image, o + 4), f32_at(image, o + 8)],
                    binormal_sign: f32_at(image, o + 12),
                    // CoDOL/IW4 PC GfxWorldVertex stores D3DCOLOR (`0xAARRGGBB` little-endian = BGRA).
                    color: [image[o + 18], image[o + 17], image[o + 16], image[o + 19]],
                    uv: [f32_at(image, o + 20), f32_at(image, o + 24)],
                    normal: unpack_unit(u32_at(image, o + 36)),
                    tangent: unpack_unit(u32_at(image, o + 40)),
                });
                s.vertices.len() as u32 - 1
            });
            s.indices.push(new);
        }
    }
    (Model { name: w.name.clone().unwrap_or_else(|| "map".into()), surfaces }, names)
}

/// What a light does, from the engine's light type byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightKind {
    Sun,
    Spot,
    Omni,
    /// Type 0 (an unused slot) or a value this reader does not know.
    Other,
}

impl LightKind {
    /// Modern Warfare 2 and CoDOL: 1 is directional (the sun), 2 omni (a point light: its definition is `light_point_linear`), 3 spot.
    pub fn of(ty: u8) -> LightKind {
        match ty {
            1 => LightKind::Sun,
            2 => LightKind::Omni,
            3 => LightKind::Spot,
            _ => LightKind::Other,
        }
    }

    /// Black Ops II: 1 is directional, 2 spot (with a cone and a gobo definition); 5 stands for the point lights of the hero list (no
    /// direction or cone), and the primary lights of type 5 are positional too.
    pub fn of_t6(ty: u8) -> LightKind {
        match ty {
            1 => LightKind::Sun,
            2 => LightKind::Spot,
            3..=6 => LightKind::Omni,
            _ => LightKind::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            LightKind::Sun => "sun",
            LightKind::Spot => "spot",
            LightKind::Omni => "omni",
            LightKind::Other => "other",
        }
    }
}

/// One light of a map: a primary light of the Com world (`ComPrimaryLight`) or a hero-only light of the GfxWorld (`GfxHeroLight`).
#[derive(Debug, Clone, PartialEq)]
pub struct MapLight {
    pub kind: LightKind,
    /// The engine's type byte.
    pub ty: u8,
    pub origin: [f32; 3],
    /// Linear colour; values above 1 are intensities.
    pub color: [f32; 3],
    /// Where the light points (for the sun: the direction its rays travel).
    pub direction: [f32; 3],
    /// Reach in game units (0 for the sun).
    pub radius: f32,
    pub cos_outer: f32,
    pub cos_inner: f32,
    /// Spot exponent (a byte in primary lights, an int in hero lights).
    pub exponent: i32,
    /// A hero-only light (lights only the player and weapon models) rather than a primary light.
    pub hero: bool,
    /// The light definition's name (primary lights of the CoDOL and stock zones).
    pub name: Option<String>,
}

/// The lights a map zone holds, as read while walking it.
#[derive(Debug, Clone, Default)]
pub struct MapLights {
    /// The Com world's primary lights in zone order (index 0 is an unused slot in most maps).
    pub primary: Vec<MapLight>,
    /// The GfxWorld's hero-only lights.
    pub hero: Vec<MapLight>,
    /// The GfxWorld's `sunPrimaryLightIndex`: which primary light is the sun.
    pub sun_index: Option<u32>,
}

impl MapLights {
    /// Primary lights that are used (type not 0) followed by the hero lights.
    pub fn all(&self) -> impl Iterator<Item = &MapLight> {
        self.primary.iter().filter(|l| l.kind != LightKind::Other).chain(self.hero.iter())
    }

    /// The sun: the primary light the world names, or else the first directional one.
    pub fn sun(&self) -> Option<&MapLight> {
        self.sun_index.and_then(|i| self.primary.get(i as usize)).filter(|l| l.kind == LightKind::Sun).or_else(|| self.primary.iter().find(|l| l.kind == LightKind::Sun))
    }

    pub fn is_empty(&self) -> bool {
        self.primary.is_empty() && self.hero.is_empty()
    }
}

/// The colour, normal and specular image names of every material the walk saw, by material name.
pub fn material_textures(rec: &Recorder) -> HashMap<String, SurfaceTextures> {
    let mut out = HashMap::new();
    for m in &rec.materials {
        let Some(name) = &m.name else { continue };
        // an image is named where it was loaded (inline) or through the address an earlier load registered
        let name_of = |t: &super::replay::TexRec| -> Option<String> {
            let start = if t.image_start >= 0 { Some(t.image_start as usize) } else { rec.aliases.get(&(10, t.image_ref)).copied() };
            start.and_then(|s| rec.images.get(&s).cloned().flatten())
        };
        let image = |semantic: u8| m.textures.iter().filter(|t| t.semantic == semantic).find_map(name_of);
        let color = image(SEMANTIC_COLOR).or_else(|| m.textures.iter().find_map(name_of));
        out.entry(name.clone()).or_insert(SurfaceTextures { color, normal: image(SEMANTIC_NORMAL), spec: image(SEMANTIC_SPECULAR), ..Default::default() });
    }
    out
}

/// The surface textures of a model built by `world_model`, in the order of its material names.
pub fn textures_for(names: &[String], by_material: &HashMap<String, SurfaceTextures>) -> Vec<SurfaceTextures> {
    names.iter().map(|n| by_material.get(n).cloned().unwrap_or_default()).collect()
}

/// Replays a zone image (CoDOL, with its directory) and returns the map it holds, its material names and their textures.
pub fn model_of_zone(zone: &super::Zone) -> Option<(Model, Vec<String>, Vec<SurfaceTextures>)> {
    map_of_zone(zone).map(|(m, n, t, _)| (m, n, t))
}

/// Full viewer-ready CoDOL map payload: world BSP surfaces (`0..world_surfaces`) followed by
/// placed static `XModel` instances (inline and streamed from `main/models` / `IIPS/*.ifs`),
/// decoded `MaterialState` render flags, `envMapParms`, lightmap UVs, and map lights.
pub struct CodolMapData {
    pub model: Model,
    pub names: Vec<String>,
    pub textures: Vec<SurfaceTextures>,
    pub states: Vec<Option< crate::modelindex::MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
    pub lights: MapLights,
    pub world_surfaces: usize,
    pub scene_extras: crate::render_scene::WorldSceneExtras,
}

fn env_parms_of_codol_mat(m: &super::replay::MatRec) -> Option<[f32; 4]> {
    for c in m.constants.chunks_exact(32) {
        let end = c[4..16].iter().position(|&b| b == 0).unwrap_or(12);
        if &c[4..4 + end] == b"envMapParms" {
            let f = |o: usize| f32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
            return Some([f(16), f(20), f(24), f(28)]);
        }
    }
    None
}

/// Replays a CoDOL zone and builds a complete [`CodolMapData`] including placed static `XModel`s
/// (both inline zone geometry and streamed `main/models` / `.ifs` files beneath `root`) at LOD 0.
pub fn map_data_of_zone(zone: &super::Zone, root: Option<&std::path::Path>) -> Option<CodolMapData> {
    map_data_of_zone_with_lod(zone, root, 0)
}

/// Like [`map_data_of_zone`], selecting static `XModel` LOD `static_lod` (`0..=3`, falling back to the
/// nearest populated finer LOD when a model has fewer LODs).
pub fn map_data_of_zone_with_lod(
    zone: &super::Zone,
    root: Option<&std::path::Path>,
    static_lod: usize,
) -> Option<CodolMapData> {
    use crate::modelindex::MaterialState;
    use crate::render_scene::{WorldSceneExtras, WorldSurfaceExtra};

    let mut r = super::replay::Replay::new(zone).ok()?;
    for i in 0..zone.assets.len() {
        let _ = r.replay_asset(zone, i);
    }
    let w = r.rec.world.take()?;
    let rec = &r.rec;
    let tex_by_mat = material_textures(rec);
    let mut state_by_mat: HashMap<String, Option<MaterialState>> = HashMap::new();
    let mut env_by_mat: HashMap<String, Option<[f32; 4]>> = HashMap::new();
    let mut hidden_mats: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut water_mats: std::collections::HashSet<String> = std::collections::HashSet::new();
    for m in &rec.materials {
        if let Some(n) = &m.name {
            if MaterialState::is_camera_hidden_material(n, Some(&m.header)) {
                hidden_mats.insert(n.clone());
                hidden_mats.insert(n.trim_start_matches(',').to_string());
            }
            if m.textures.iter().any(|t| t.semantic == 11) {
                water_mats.insert(n.clone());
                water_mats.insert(n.trim_start_matches(',').to_string());
            }
            state_by_mat
                .entry(n.clone())
                .or_insert_with(|| MaterialState::decode(&m.header, &m.state_bits));
            env_by_mat
                .entry(n.clone())
                .or_insert_with(|| env_parms_of_codol_mat(m));
        }
    }

    let image = &zone.data;

    // Decode CoDOL inline `GfxLightmapArray` (`*lightmap{i}_primary` sun shadow L8 + `*lightmap{i}_secondary` radiosity BGRA)
    // into combined RGBA8 textures (`rgb = secondary radiosity`, `a = primary sun visibility`).
    let mut inline_images: Vec<(String, crate::modeltex::TexImage)> = Vec::new();
    let mut has_lmap: Vec<bool> = vec![false; w.lightmaps.len()];
    for (lm_idx, &(prim_opt, sec_opt)) in w.lightmaps.iter().enumerate() {
        let prim = prim_opt.and_then(|h| rec.inline_images.get(&h).copied());
        let sec = sec_opt.and_then(|h| rec.inline_images.get(&h).copied());
        let (pw, ph) = prim.map_or((0usize, 0usize), |(w, h, _, _, _)| (w as usize, h as usize));
        let (sw, sh) = sec.map_or((0usize, 0usize), |(w, h, _, _, _)| (w as usize, h as usize));
        let out_w = pw.max(sw);
        let out_h = ph.max(sh);
        if out_w <= 1 && out_h <= 1 {
            continue;
        }
        let mut rgba = vec![0u8; out_w * out_h * 4];
        let prim_slice = prim.and_then(|(_, _, fmt, at, len)| image.get(at..at + len).map(|b| (fmt, b)));
        let sec_slice = sec.and_then(|(_, _, fmt, at, len)| image.get(at..at + len).map(|b| (fmt, b)));
        if prim_slice.is_none() && sec_slice.is_none() {
            continue;
        }
        for y in 0..out_h {
            let py = if ph > 0 { y * ph / out_h } else { 0 };
            let sy = if sh > 0 { y * sh / out_h } else { 0 };
            for x in 0..out_w {
                let rgb = if let Some((fmt, b)) = sec_slice {
                    let sx = x * sw / out_w;
                    let idx = sy * sw + sx;
                    match fmt {
                        21 | 22 => {
                            let o = idx * 4;
                            if o + 3 < b.len() { [b[o + 2], b[o + 1], b[o]] } else { [128, 128, 128] }
                        }
                        28 | 50 => {
                            let v = b.get(idx).copied().unwrap_or(128);
                            [v, v, v]
                        }
                        _ => [128, 128, 128],
                    }
                } else {
                    [128, 128, 128]
                };
                let alpha = if let Some((fmt, b)) = prim_slice {
                    let px = x * pw / out_w;
                    let idx = py * pw + px;
                    match fmt {
                        50 | 28 => b.get(idx).copied().unwrap_or(255),
                        51 => b.get(idx * 2 + 1).copied().unwrap_or(255),
                        21 | 22 => b.get(idx * 4 + 3).copied().unwrap_or(255),
                        _ => 255,
                    }
                } else {
                    255
                };
                let dst = (y * out_w + x) * 4;
                rgba[dst] = rgb[0];
                rgba[dst + 1] = rgb[1];
                rgba[dst + 2] = rgb[2];
                rgba[dst + 3] = alpha;
            }
        }
        has_lmap[lm_idx] = true;
        inline_images.push((
            format!("*codol_lmap_{lm_idx}"),
            crate::modeltex::TexImage {
                mips: vec![crate::modeltex::MipLevel {
                    width: out_w as u32,
                    height: out_h as u32,
                    rgba,
                }],
                clamp_u: true,
                clamp_v: true,
            },
        ));
    }

    // Build world BSP surfaces (`0..static_limit` = `bm[0]` / `dpvs.staticSurfaceCount`) plus entity-placed `GfxBrushModel`s (`*1..`).
    let (vat, vcount) = w.vertices;
    let (iat, icount) = w.indices;
    let mut by_world_mat: HashMap<(String, Option<usize>), usize> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut textures: Vec<SurfaceTextures> = Vec::new();
    let mut states: Vec<Option<MaterialState>> = Vec::new();
    let mut env: Vec<Option<[f32; 4]>> = Vec::new();
    let mut surfaces: Vec<Surface> = Vec::new();
    let mut surf_extras: Vec<WorldSurfaceExtra> = Vec::new();

    let mut append_bsp_surface = |record: usize,
                                  material: Option<&str>,
                                  transform: Option<([f32; 3], [[f32; 3]; 3])>| {
        if record + 24 > image.len() {
            return;
        }
        let raw_name = material.unwrap_or("unknown").to_string();
        let clean_name = raw_name.trim_start_matches(',').to_string();
        if hidden_mats.contains(&raw_name)
            || hidden_mats.contains(&clean_name)
            || MaterialState::is_camera_hidden_material(&clean_name, None)
        {
            return;
        }
        let (first, triangles, base) = (
            u32_at(image, record + 4) as usize,
            u16_at(image, record + 10) as usize,
            u32_at(image, record + 12) as usize,
        );
        if triangles == 0 || base + 3 * triangles > icount || first >= vcount {
            return;
        }
        let indices: Vec<u32> = (0..3 * triangles)
            .map(|k| u32::from(u16_at(image, iat + 2 * (base + k))))
            .collect();
        if indices.iter().any(|&i| first + i as usize >= vcount) {
            return;
        }
        let li = image[record + 20] as usize;
        let lm_opt = (li < 31 && has_lmap.get(li).copied().unwrap_or(false)).then_some(li);
        let is_water = water_mats.contains(&raw_name)
            || water_mats.contains(&clean_name)
            || MaterialState::is_water_material_name(&clean_name, true);
        let slot = *by_world_mat
            .entry((clean_name.clone(), lm_opt))
            .or_insert_with(|| {
                names.push(clean_name.clone());
                let mut st = tex_by_mat
                    .get(&raw_name)
                    .or_else(|| tex_by_mat.get(&clean_name))
                    .cloned()
                    .unwrap_or_default();
                if is_water
                    && st
                        .color
                        .as_deref()
                        .is_some_and(|c| c.contains("$white") || c.contains("_waves"))
                {
                    st.color = None;
                }
                textures.push(st);
                states.push(
                    state_by_mat
                        .get(&raw_name)
                        .or_else(|| state_by_mat.get(&clean_name))
                        .copied()
                        .flatten(),
                );
                env.push(
                    env_by_mat
                        .get(&raw_name)
                        .or_else(|| env_by_mat.get(&clean_name))
                        .copied()
                        .flatten()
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
                surf_extras.push(WorldSurfaceExtra {
                    lightmap: lm_opt.map(|i| format!("*codol_lmap_{i}")),
                    is_water,
                    ..WorldSurfaceExtra::default()
                });
                surfaces.len() - 1
            });
        let s = &mut surfaces[slot];
        let ext = &mut surf_extras[slot];
        let mut remap: HashMap<u32, u32> = HashMap::new();
        for &i in &indices {
            let new = *remap.entry(i).or_insert_with(|| {
                let o = vat + 44 * (first + i as usize);
                ext.lmap_uvs
                    .push([f32_at(image, o + 28), f32_at(image, o + 32)]);
                ext.layer_weights.push(0);
                let mut pos = [f32_at(image, o), f32_at(image, o + 4), f32_at(image, o + 8)];
                let mut normal = unpack_unit(u32_at(image, o + 36));
                let mut tangent = unpack_unit(u32_at(image, o + 40));
                if let Some((origin, a)) = transform {
                    let (p, n, t) = (pos, normal, tangent);
                    pos = std::array::from_fn(|k| origin[k] + p[0] * a[0][k] + p[1] * a[1][k] + p[2] * a[2][k]);
                    normal = std::array::from_fn(|k| n[0] * a[0][k] + n[1] * a[1][k] + n[2] * a[2][k]);
                    tangent = std::array::from_fn(|k| t[0] * a[0][k] + t[1] * a[1][k] + t[2] * a[2][k]);
                }
                s.vertices.push(Vertex {
                    pos,
                    binormal_sign: f32_at(image, o + 12),
                    // CoDOL/IW4 PC GfxWorldVertex stores D3DCOLOR (`0xAARRGGBB` little-endian = BGRA).
                    color: [image[o + 18], image[o + 17], image[o + 16], image[o + 19]],
                    uv: [f32_at(image, o + 20), f32_at(image, o + 24)],
                    normal,
                    tangent,
                });
                s.vertices.len() as u32 - 1
            });
            s.indices.push(new);
        }
    };

    let static_limit = if w.brush_models.1 > 0 && w.brush_models.0 + 60 <= image.len() {
        let count = u16_at(image, w.brush_models.0 + 52) as usize;
        let start = u16_at(image, w.brush_models.0 + 54) as usize;
        if start == 0 && count > 0 && count <= w.surfaces.len() {
            count
        } else {
            w.static_surface_count.unwrap_or(w.surfaces.len()).min(w.surfaces.len())
        }
    } else {
        w.static_surface_count.unwrap_or(w.surfaces.len()).min(w.surfaces.len())
    };
    for (record, material) in w.surfaces.iter().take(static_limit) {
        append_bsp_surface(*record, material.as_deref(), None);
    }

    // Parse `MapEnts` once for both non-gametype `GfxBrushModel` submodels (`*1..`) and placed `script_model` entities.
    let mut ent_brushes = Vec::new();
    let mut ent_models = Vec::new();
    for &(_, text_at, text_len) in &rec.map_ents {
        if let Some(raw) = image.get(text_at..text_at + text_len) {
            let trimmed = raw.split(|&b| b == 0).next().unwrap_or(raw);
            let s = String::from_utf8_lossy(trimmed);
            let (bp, ep) = super::t6_world::parse_map_entities(&s);
            ent_brushes.extend(bp);
            ent_models.extend(ep);
        }
    }
    if w.brush_models.1 > 1 {
        for bp in &ent_brushes {
            if bp.model_idx == 0 || bp.model_idx >= w.brush_models.1 {
                continue;
            }
            let bm_at = w.brush_models.0 + bp.model_idx * 60;
            if bm_at + 60 > image.len() {
                continue;
            }
            let count = u16_at(image, bm_at + 52) as usize;
            let start = u16_at(image, bm_at + 54) as usize;
            if count == 0 || start >= w.surfaces.len() {
                continue;
            }
            let end = (start + count).min(w.surfaces.len());
            for (record, material) in &w.surfaces[start..end] {
                append_bsp_surface(*record, material.as_deref(), Some((bp.origin, bp.axis)));
            }
        }
    }
    let world_surfaces = surfaces.len();

    // Instance placed static `XModel`s (`w.static_models`) and non-gametype `MapEnts` `script_model`s.
    if !w.static_models.is_empty() || !ent_models.is_empty() {
        let model_cat = root.map(|rt| {
            let providers = crate::modelsource::discover(rt);
            crate::modelsource::scan(providers)
        });
        let mut stream_lookup: HashMap<String, usize> = HashMap::new();
        if let Some(cat) = &model_cat {
            for (idx, e) in cat.entries.iter().enumerate() {
                stream_lookup.entry(e.name.to_ascii_lowercase()).or_insert(idx);
            }
        }
        let mut resolved_models: HashMap<String, Option<(Model, Vec<String>)>> = HashMap::new();
        for mrec in &rec.models {
            let Some(mname) = mrec
                .name
                .as_ref()
                .map(|n| n.trim_start_matches(',').to_ascii_lowercase())
            else {
                continue;
            };
            if resolved_models.contains_key(&mname) {
                continue;
            }
            // Pick requested LOD (0..=3), falling back to the nearest finer populated LOD when absent.
            let target_lod = static_lod.min(3);
            let mut lod_idx = 0usize;
            let mut surfs_start = None;
            for cand in (0..=target_lod).rev() {
                let n = u16::from_le_bytes([mrec.lod[cand][4], mrec.lod[cand][5]]);
                if n == 0 && cand > 0 {
                    continue;
                }
                let st = if mrec.lod_start[cand] >= 0 {
                    Some(mrec.lod_start[cand] as usize)
                } else {
                    rec.aliases.get(&(3, mrec.lod_ref[cand])).copied()
                };
                if st.is_some() {
                    lod_idx = cand;
                    surfs_start = st;
                    break;
                }
            }
            let lod_surf_index = u16::from_le_bytes([mrec.lod[lod_idx][6], mrec.lod[lod_idx][7]]) as usize;
            let mat_name_at = |surf_idx: usize| -> String {
                let slot = lod_surf_index + surf_idx;
                let st = mrec
                    .mat_start
                    .get(slot)
                    .and_then(|&s| usize::try_from(s).ok())
                    .or_else(|| {
                        mrec.mat_ref
                            .get(slot)
                            .and_then(|rf| rec.aliases.get(&(5, *rf)))
                            .copied()
                    });
                st.and_then(|s| rec.material_by_start.get(&s))
                    .and_then(|&mi| rec.materials.get(mi))
                    .and_then(|mt| mt.name.clone())
                    .unwrap_or_else(|| "unknown".to_string())
            };
            // 1. Try inline zone LOD0 geometry (`rec.surf_meshes`), preserving exact `(surface_index, Surface)` pairing
            //    so a missing/empty surface can NEVER shift subsequent surfaces onto the wrong material slot.
            let mut inline_complete = false;
            let mut mesh_pair: Option<(Model, Vec<String>)> = surfs_start
                .and_then(|st| rec.surf_meshes.get(&st))
                .and_then(|meshes| {
                    let mut msurfs = Vec::with_capacity(meshes.len());
                    let mut mmats = Vec::with_capacity(meshes.len());
                    let mut all_ok = !meshes.is_empty();
                    for (orig_k, sm) in meshes.iter().enumerate() {
                        let (Some((v, nv)), Some((t, nt))) = (sm.vertices, sm.triangles) else {
                            all_ok = false;
                            continue;
                        };
                        if let Some(sf) = crate::model::surface_from_zone(
                            image.get(sm.header..sm.header + 84)?,
                            image.get(v..v + 32 * nv)?,
                            image.get(t..t + 6 * nt)?,
                        ) {
                            msurfs.push(sf);
                            mmats.push(mat_name_at(orig_k));
                        } else {
                            all_ok = false;
                        }
                    }
                    inline_complete = all_ok;
                    (!msurfs.is_empty()).then(|| {
                        (
                            Model {
                                name: mname.clone(),
                                surfaces: msurfs,
                            },
                            mmats,
                        )
                    })
                });
            // 2. Try streamed LOD0 file from `main/models` or `IIPS/*.ifs` whenever inline geometry is absent or partial.
            if !inline_complete
                && let Some(cat) = &model_cat
            {
                let stream_file = surfs_start
                    .and_then(|st| rec.surfs.get(&st))
                    .and_then(|s| s.as_deref())
                    .map(|s| s.trim_start_matches(',').to_ascii_lowercase())
                    .unwrap_or_else(|| mname.clone());
                if let Some(&eidx) = stream_lookup
                    .get(&stream_file)
                    .or_else(|| stream_lookup.get(&mname))
                    && let Some(entry) = cat.entries.get(eidx)
                    && let Some(prov) = cat.providers.get(entry.provider)
                    && let Ok(bytes) = prov.read(&entry.key)
                    && let Ok(parsed) = Model::parse(&bytes)
                {
                    let mmats: Vec<String> = (0..parsed.surfaces.len()).map(mat_name_at).collect();
                    mesh_pair = Some((parsed, mmats));
                }
            }
            resolved_models.insert(mname, mesh_pair);
        }

        let mut by_static_mat: HashMap<String, usize> = HashMap::new();
        for (at, model_opt) in &w.static_models {
            if *at + 52 > image.len() {
                continue;
            }
            let Some(mkey) = model_opt
                .as_ref()
                .map(|n| n.trim_start_matches(',').to_ascii_lowercase())
            else {
                continue;
            };
            let Some(Some((mm, mat_names))) = resolved_models.get(&mkey) else {
                continue;
            };
            let f = |idx: usize| f32_at(image, at + 4 * idx);
            let origin = [f(0), f(1), f(2)];
            let axis = [
                [f(3), f(4), f(5)],
                [f(6), f(7), f(8)],
                [f(9), f(10), f(11)],
            ];
            let scale = f(12);
            if !scale.is_finite() || scale <= 0.001 {
                continue;
            }
            let place = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| {
                    origin[c] + scale * (p[0] * axis[0][c] + p[1] * axis[1][c] + p[2] * axis[2][c])
                })
            };
            let turn = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| p[0] * axis[0][c] + p[1] * axis[1][c] + p[2] * axis[2][c])
            };
            for (si, sf) in mm.surfaces.iter().enumerate() {
                if sf.vertices.is_empty() || sf.indices.is_empty() {
                    continue;
                }
                let raw_mat = mat_names
                    .get(si)
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                let clean_mat = raw_mat.trim_start_matches(',').to_string();
                if hidden_mats.contains(&raw_mat)
                    || hidden_mats.contains(&clean_mat)
                    || MaterialState::is_camera_hidden_material(&clean_mat, None)
                {
                    continue;
                }
                let slot = *by_static_mat.entry(clean_mat.clone()).or_insert_with(|| {
                    names.push(clean_mat.clone());
                    textures.push(
                        tex_by_mat
                            .get(&raw_mat)
                            .or_else(|| tex_by_mat.get(&clean_mat))
                            .cloned()
                            .unwrap_or_default(),
                    );
                    states.push(
                        state_by_mat
                            .get(&raw_mat)
                            .or_else(|| state_by_mat.get(&clean_mat))
                            .copied()
                            .flatten(),
                    );
                    env.push(
                        env_by_mat
                            .get(&raw_mat)
                            .or_else(|| env_by_mat.get(&clean_mat))
                            .copied()
                            .flatten(),
                    );
                    surfaces.push(Surface {
                        vertices: Vec::new(),
                        indices: Vec::new(),
                        rigid: Vec::new(),
                        blend_counts: [0; 4],
                        blend: Vec::new(),
                        header: [0; 84],
                    });
                    surf_extras.push(WorldSurfaceExtra::default());
                    surfaces.len() - 1
                });
                let dst_s = &mut surfaces[slot];
                let base_v = dst_s.vertices.len() as u32;
                dst_s.vertices.extend(sf.vertices.iter().map(|v| Vertex {
                    pos: place(v.pos),
                    normal: turn(v.normal),
                    tangent: turn(v.tangent),
                    binormal_sign: v.binormal_sign,
                    uv: v.uv,
                    color: v.color,
                }));
                dst_s.indices.extend(sf.indices.iter().map(|&idx| base_v + idx));
            }
        }
        // Also instance non-gametype `MapEnts` `script_model` entities (e.g. Doomsday Clock hands, sign counters, props).
        for ep in &ent_models {
            let mkey = ep.model_name.trim_start_matches(',').to_ascii_lowercase();
            let Some(Some((mm, mat_names))) = resolved_models.get(&mkey) else {
                continue;
            };
            let origin = ep.origin;
            let axis = ep.axis;
            let scale = ep.scale;
            let place = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| {
                    origin[c] + scale * (p[0] * axis[0][c] + p[1] * axis[1][c] + p[2] * axis[2][c])
                })
            };
            let turn = |p: [f32; 3]| -> [f32; 3] {
                std::array::from_fn(|c| p[0] * axis[0][c] + p[1] * axis[1][c] + p[2] * axis[2][c])
            };
            for (si, sf) in mm.surfaces.iter().enumerate() {
                if sf.vertices.is_empty() || sf.indices.is_empty() {
                    continue;
                }
                let raw_mat = mat_names
                    .get(si)
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                let clean_mat = raw_mat.trim_start_matches(',').to_string();
                if hidden_mats.contains(&raw_mat)
                    || hidden_mats.contains(&clean_mat)
                    || MaterialState::is_camera_hidden_material(&clean_mat, None)
                {
                    continue;
                }
                let slot = *by_static_mat.entry(clean_mat.clone()).or_insert_with(|| {
                    names.push(clean_mat.clone());
                    textures.push(
                        tex_by_mat
                            .get(&raw_mat)
                            .or_else(|| tex_by_mat.get(&clean_mat))
                            .cloned()
                            .unwrap_or_default(),
                    );
                    states.push(
                        state_by_mat
                            .get(&raw_mat)
                            .or_else(|| state_by_mat.get(&clean_mat))
                            .copied()
                            .flatten(),
                    );
                    env.push(
                        env_by_mat
                            .get(&raw_mat)
                            .or_else(|| env_by_mat.get(&clean_mat))
                            .copied()
                            .flatten(),
                    );
                    surfaces.push(Surface {
                        vertices: Vec::new(),
                        indices: Vec::new(),
                        rigid: Vec::new(),
                        blend_counts: [0; 4],
                        blend: Vec::new(),
                        header: [0; 84],
                    });
                    surf_extras.push(WorldSurfaceExtra::default());
                    surfaces.len() - 1
                });
                let dst_s = &mut surfaces[slot];
                let base_v = dst_s.vertices.len() as u32;
                dst_s.vertices.extend(sf.vertices.iter().map(|v| Vertex {
                    pos: place(v.pos),
                    normal: turn(v.normal),
                    tangent: turn(v.tangent),
                    binormal_sign: v.binormal_sign,
                    uv: v.uv,
                    color: v.color,
                }));
                dst_s.indices.extend(sf.indices.iter().map(|&idx| base_v + idx));
            }
        }
    }

    let lights = std::mem::take(&mut r.rec.lights);
    let analytical_lights: Vec<MapLight> = lights.all().cloned().collect();
    surf_extras.resize_with(surfaces.len(), WorldSurfaceExtra::default);
    Some(CodolMapData {
        model: Model {
            name: w.name.unwrap_or_else(|| "map".into()),
            surfaces,
        },
        names,
        textures,
        states,
        env,
        lights,
        world_surfaces,
        scene_extras: WorldSceneExtras {
            surfaces: surf_extras,
            analytical_lights,
            inline_images,
        },
    })
}

/// Like [`model_of_zone`], with the lights the walk met (the Com world's primary lights and the GfxWorld's hero lights).
pub fn map_of_zone(zone: &super::Zone) -> Option<(Model, Vec<String>, Vec<SurfaceTextures>, MapLights)> {
    let mut r = super::replay::Replay::new(zone).ok()?;
    for i in 0..zone.assets.len() {
        let _ = r.replay_asset(zone, i);
    }
    let w = r.rec.world.take()?;
    let (model, names) = world_model(&zone.data, &w);
    let textures = textures_for(&names, &material_textures(&r.rec));
    Some((model, names, textures, std::mem::take(&mut r.rec.lights)))
}

/// The 980 bytes a CoDOL (QA 3.3.3.3 / 3.19) GfxWorld header holds between the sun and the outdoor image, which IW4's does not
/// (offsets are from the insert's start, which is IW4 header offset 412). Decoded from the headers of QA map zones; the field
/// names describe what the values look like, not what the engine calls them.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldInsert {
    /// Two floats at +4 (256 / 0.51 in mp_afghan) and the count of records in use.
    pub lead: [f32; 2],
    pub count: u32,
    /// Up to 24 records of nine words from +24: two halves (0.5), four colour-like factors, a distance-like value (200, 150, 120, 100 ... 33, 70 ...),
    /// and two zero words. A map uses the first `count`; the rest of the table is zero.
    pub records: Vec<[f32; 9]>,
    /// Very small scales (1e-5..1e-3) at +0x394, +0x3a8 and +0x3bc (zero words between).
    pub scales: [f32; 3],
    /// +0x3c4: an RGBA colour that ends in 1.0 (the insert's last 16 bytes).
    pub colour: [f32; 4],
}

pub const INSERT_OFFSET: usize = 412;
pub const INSERT_SIZE: usize = 980;
pub const INSERT_RECORDS: usize = 24;

/// Reads the insert out of a CoDOL GfxWorld header (the asset's first 1,608 bytes).
pub fn world_insert(header: &[u8]) -> Option<WorldInsert> {
    if header.len() < INSERT_OFFSET + INSERT_SIZE {
        return None;
    }
    let w = |o: usize| u32::from_le_bytes(header[INSERT_OFFSET + o..INSERT_OFFSET + o + 4].try_into().unwrap());
    let f = |o: usize| f32::from_bits(w(o));
    let count = w(12);
    if count as usize > INSERT_RECORDS {
        return None;
    }
    let records = (0..count as usize).map(|i| std::array::from_fn(|k| f(24 + i * 36 + k * 4))).collect();
    Some(WorldInsert {
        lead: [f(4), f(8)],
        count,
        records,
        scales: [f(0x394), f(0x3a8), f(0x3bc)],
        colour: [f(0x3c4), f(0x3c8), f(0x3cc), f(0x3d0)],
    })
}
