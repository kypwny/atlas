//! Shared multi-renderer backend selection, dual-UV / multi-layer world surface metadata,
//! CPU scene mirror (for zero-reload live renderer switching), and dynamic CoD light culling.

use crate::model::{Model, Surface};
use crate::modelindex::{MaterialState, SurfaceTextures};
use crate::modeltex::TexImage;
use crate::zone::world::{LightKind, MapLight};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use std::collections::HashMap;

/// Selectable 3D viewport rendering backend.
///
/// - [`Self::D3d11`]: Direct3D 11 hardware renderer.
/// - [`Self::Wgpu`]: Vulkan hardware renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderBackend {
    #[default]
    D3d11,
    Wgpu,
}

impl RenderBackend {
    pub const ALL: [(Self, &'static str); 2] = [
        (Self::D3d11, "Direct3D 11"),
        (Self::Wgpu, "Vulkan"),
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::D3d11 => "d3d11",
            Self::Wgpu => "vulkan",
        }
    }

    #[must_use]
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "d3d11" | "dx11" | "direct3d11" | "direct3d" | "d3d9" | "dx9" | "direct3d9" | "dxvk" => {
                Some(Self::D3d11)
            }
            "wgpu" | "vulkan" | "preview" => Some(Self::Wgpu),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::D3d11 => "Direct3D 11",
            Self::Wgpu => "Vulkan",
        }
    }

    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::D3d11 => "Direct3D 11 hardware renderer",
            Self::Wgpu => "Vulkan hardware renderer",
        }
    }
}

/// Retail Call of Duty graphics quality presets (`Extra` = default 1:1 in-game max fidelity).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QualityPreset {
    #[default]
    Extra,
    High,
    Normal,
    Low,
    Custom,
}

impl QualityPreset {
    pub const SELECTABLE: [(Self, &'static str); 4] = [
        (Self::Extra, "Quality: Extra (In-Game)"),
        (Self::High, "Quality: High"),
        (Self::Normal, "Quality: Normal"),
        (Self::Low, "Quality: Low"),
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Extra => "Quality: Extra",
            Self::High => "Quality: High",
            Self::Normal => "Quality: Normal",
            Self::Low => "Quality: Low",
            Self::Custom => "Quality: Custom",
        }
    }

    #[must_use]
    pub const fn settings(self) -> RenderQuality {
        match self {
            Self::Extra | Self::Custom => RenderQuality {
                preset: Self::Extra,
                picmip: 0,
                tex_lod_bias: 0.0,
                anisotropy: 16,
                model_lod: 0,
                normal_maps: true,
                specular_maps: true,
                foliage_sway: true,
                live_fx: true,
                lightmap_strength: 1.0,
            },
            Self::High => RenderQuality {
                preset: Self::High,
                picmip: 0,
                tex_lod_bias: 0.0,
                anisotropy: 8,
                model_lod: 0,
                normal_maps: true,
                specular_maps: true,
                foliage_sway: true,
                live_fx: true,
                lightmap_strength: 1.0,
            },
            Self::Normal => RenderQuality {
                preset: Self::Normal,
                picmip: 1,
                tex_lod_bias: 0.5,
                anisotropy: 4,
                model_lod: 1,
                normal_maps: true,
                specular_maps: true,
                foliage_sway: true,
                live_fx: true,
                lightmap_strength: 1.0,
            },
            Self::Low => RenderQuality {
                preset: Self::Low,
                picmip: 2,
                tex_lod_bias: 1.5,
                anisotropy: 1,
                model_lod: 2,
                normal_maps: false,
                specular_maps: false,
                foliage_sway: false,
                live_fx: false,
                lightmap_strength: 1.0,
            },
        }
    }
}

/// Live graphics quality & LOD bias state shared across Direct3D 11 and Vulkan.
/// Defaults to [`QualityPreset::Extra`] (full-res mip 0, 16x anisotropy, 0.0 LOD bias, LOD 0 models).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderQuality {
    pub preset: QualityPreset,
    /// Texture mip floor (`r_picmip`: `0` = full-res, `1` = half-res, `2` = quarter-res, `3` = eighth-res).
    pub picmip: u8,
    /// Sampler mip LOD bias (`r_texFilterMipBias`, `-1.0..=3.0`).
    pub tex_lod_bias: f32,
    /// Maximum anisotropic filtering taps (`r_texFilterAnisoMax`: `1`, `2`, `4`, `8`, `16`).
    pub anisotropy: u8,
    /// Static XModel LOD bias (`r_lodBiasRigid`: `0` = LOD0 full detail .. `3` = lowest LOD).
    pub model_lod: u8,
    pub normal_maps: bool,
    pub specular_maps: bool,
    pub foliage_sway: bool,
    pub live_fx: bool,
    /// Baked lightmap influence (`0.0..=1.5`, default `1.0`).
    pub lightmap_strength: f32,
}

impl Default for RenderQuality {
    fn default() -> Self {
        QualityPreset::Extra.settings()
    }
}

/// Shared retail pass-order key `(pass_bucket, sort_key)` for `GfxWorldDpvsStatic` draw ordering:
/// `0 = LitOpaque`, `1 = LitTrans` (including water), `2 = Decal`, `3 = Emissive`.
#[must_use]
pub fn retail_draw_sort_key(state: Option<MaterialState>, is_water: bool) -> (u8, u8) {
    if is_water {
        let sk = match state {
            Some(st) => st.sort_key,
            None => 0,
        };
        return (1, sk);
    }
    match state {
        Some(st) => (st.pass_kind() as u8, st.sort_key),
        None => (0, 0),
    }
}

/// Shared shader pass-mode encoding for `u_surf_extra.y` across D3D9, D3D11, and native Vulkan/wgpu:
/// - `0.0`: lit standard
/// - `1.0`: lit premultiplied
/// - `2.0`: multiply decal (unlit, fogged toward white `1.0`)
/// - `3.0`: emissive / unlit alpha-blended (unlit, fogged toward `fog_col`)
/// - `4.0`: emissive / unlit additive or premultiplied (unlit, fogged toward `0.0`)
#[must_use]
pub fn surface_pass_mode(state: Option<MaterialState>, is_water: bool) -> f32 {
    if is_water {
        return 0.0;
    }
    let Some(st) = state else {
        return 0.0;
    };
    if st.is_multiply() {
        return 2.0;
    }
    if matches!(st.pass_kind(), crate::modelindex::SurfacePassKind::Emissive) {
        if st.is_additive() || st.premultiplied() {
            return 4.0;
        }
        return 3.0;
    }
    if st.premultiplied() {
        1.0
    } else {
        0.0
    }
}

/// Optional game-client surface metadata preserved from `GfxWorld` & `Material` records:
/// baked lightmap UVs and primary lightmap name, multi-layer `*` terrain blend weights & layer-2
/// albedo texture, animated water surface flag, and raw retail compiled shader bytecode.
#[derive(Clone, Debug, Default)]
pub struct WorldSurfaceExtra {
    /// Per-vertex baked lightmap UV coordinates (`lmapCoord`), parallel to `Surface::vertices`.
    pub lmap_uvs: Vec<[f32; 2]>,
    /// Per-vertex multi-layer blend weight (`0..=255`), parallel to `Surface::vertices`.
    pub layer_weights: Vec<u8>,
    /// Lowercase name of the surface's primary baked lightmap texture (`GfxLightmapArray::primary`).
    pub lightmap: Option<String>,
    /// Lowercase name of the second albedo texture for multi-layer (`*`) terrain/concrete materials.
    pub color2: Option<String>,
    /// True when this surface is an animated water/ocean/river material.
    pub is_water: bool,
    /// True when this surface is wind-swayed foliage (leaves, palms, grass, bushes).
    pub is_foliage: bool,
    /// Optional retail compiled D3D9 SM3.0 `(vs_bytes, ps_bytes)` bytecode from the fastfile.
    pub retail_d3d9: Option<(Vec<u8>, Vec<u8>)>,
    /// Optional retail compiled D3D11 `DXBC` `(vs_bytes, ps_bytes)` bytecode from the fastfile.
    pub retail_d3d11: Option<(Vec<u8>, Vec<u8>)>,
}

/// Whole-map game-client lighting & inline texture payload accompanying a [`Model`].
#[derive(Clone, Debug, Default)]
pub struct WorldSceneExtras {
    /// Parallel to `Model::surfaces`: per-surface lightmap UVs, layer-2 textures, and shader data.
    pub surfaces: Vec<WorldSurfaceExtra>,
    /// Analytical map lights (`ComPrimaryLight` omni/spot + `GfxHeroLight`) evaluated on the GPU.
    pub analytical_lights: Vec<MapLight>,
    /// Embedded inline `GfxImage`s from the map fastfile (baked lightmaps, reflection probes, sky).
    pub inline_images: Vec<(String, TexImage)>,
}

/// 56-byte GPU vertex shared identically between Direct3D 9 (`D3DDECLTYPE_UBYTE4N`) and Direct3D 11.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct D3dVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    pub lmap_uv: [f32; 2],
    pub color: [u8; 4],
    /// `[multi_layer_blend_weight, surface_tint_r, surface_tint_g, surface_tint_b]`.
    pub layer: [u8; 4],
}

/// 28-byte unlit 3D line/triangle vertex (`pos: float3`, `color: float4`) for grids and light gizmos.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct D3dLineVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

/// Shared float4 constant block (`43 * 16 = 688` bytes, `c0..c42` in D3D9 and `cbuffer Globals : b0` in D3D11).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct D3dGlobals {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub light_time: [f32; 4],
    pub eye_mode: [f32; 4],
    pub sun_fog: [f32; 4],
    pub sky_fog: [f32; 4],
    pub fog_col: [f32; 4],
    pub feat_counts: [f32; 4],
    pub surf_params: [f32; 4],
    pub surf_extra: [f32; 4],
    pub dyn_pos_rad: [[f32; 4]; 8],
    pub dyn_col_spot: [[f32; 4]; 8],
    pub dyn_dir_inner: [[f32; 4]; 8],
    /// `[brightness, contrast, desaturation, glow_boost]` from `.vision`.
    pub vision_film: [f32; 4],
    /// `[light_tint_r, light_tint_g, light_tint_b, special_mode (0=normal,1=invert,2=thermal,3=nvg)]`.
    pub vision_light: [f32; 4],
    /// `[dark_tint_r, dark_tint_g, dark_tint_b, vision_enable (0/1)]`.
    pub vision_dark: [f32; 4],
}

impl Default for D3dGlobals {
    fn default() -> Self {
        Self::zeroed()
    }
}

/// Prepared draw call inside [`PreparedD3dScene`].
#[derive(Clone, Debug)]
pub struct D3dSurfaceDraw {
    pub chunk: usize,
    pub base_vertex: u32,
    pub vertex_count: u32,
    pub first_index: u32,
    pub index_count: u32,
    pub first_edge: u32,
    pub edge_count: u32,
    pub textures: [Option<String>; 5],
    pub state: Option<MaterialState>,
    pub env_parms: [f32; 4],
    pub is_water: bool,
    pub is_foliage: bool,
    pub bounds: [Vec3; 2],
    pub center: Vec3,
    pub retail_d3d9: Option<(Vec<u8>, Vec<u8>)>,
    pub retail_d3d11: Option<(Vec<u8>, Vec<u8>)>,
}

/// Chunked CPU-prepared D3D9/D3D11 geometry (capped per VB chunk so 16-bit/32-bit offsets stay well within limits).
#[derive(Clone, Debug, Default)]
pub struct PreparedD3dScene {
    pub chunks: Vec<Vec<D3dVertex>>,
    pub indices: Vec<u32>,
    pub edges: Vec<u32>,
    pub draws: Vec<D3dSurfaceDraw>,
}

/// Mirrors the uploaded CPU scene and textures so switching between `D3D9`, `D3D11`, and `wgpu` in
/// the viewport dropdown happens live on the next frame without re-reading any fastfile.
#[derive(Default)]
pub struct CpuSceneMirror {
    pub model: Option<Model>,
    pub surface_textures: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
    pub extras: WorldSceneExtras,
    pub textures: HashMap<String, TexImage>,
}

impl PreparedD3dScene {
    #[must_use]
    pub fn build(
        model: &Model,
        surface_textures: &[SurfaceTextures],
        states: &[Option<MaterialState>],
        env: &[Option<[f32; 4]>],
        extras: &WorldSceneExtras,
        palette: &[[u8; 3]],
    ) -> Self {
        const MAX_CHUNK_VERTS: usize = 1_000_000;
        let mut chunks: Vec<Vec<D3dVertex>> = Vec::new();
        let mut cur_verts: Vec<D3dVertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut edges: Vec<u32> = Vec::new();
        let mut draws = Vec::with_capacity(model.surfaces.len());
        let total_tris: usize = model.surfaces.iter().map(|s| s.indices.len() / 3).sum();
        let build_edges = total_tris <= 250_000;
        let fallback_pal = [[140u8, 170, 210]];
        let pal = if palette.is_empty() {
            &fallback_pal[..]
        } else {
            palette
        };

        for (si, surf) in model.surfaces.iter().enumerate() {
            if !cur_verts.is_empty() && cur_verts.len() + surf.vertices.len() > MAX_CHUNK_VERTS {
                chunks.push(std::mem::take(&mut cur_verts));
            }
            let chunk = chunks.len();
            let base_vertex = cur_verts.len() as u32;
            let tint = pal.get(si % pal.len()).copied().unwrap_or([140, 170, 210]);
            let ext = extras.surfaces.get(si);

            let (bmin, bmax) = append_surface_verts(&mut cur_verts, surf, ext, tint);
            let first_index = indices.len() as u32;
            indices.extend(surf.indices.iter().copied());
            let index_count = indices.len() as u32 - first_index;

            let first_edge = edges.len() as u32;
            if build_edges {
                append_surface_edges(&mut edges, &surf.indices);
            }
            let edge_count = edges.len() as u32 - first_edge;

            let stex = surface_textures.get(si).cloned().unwrap_or_default();
            let lmap = ext.and_then(|e| e.lightmap.as_ref()).map(|s| s.to_ascii_lowercase());
            let col2 = ext.and_then(|e| e.color2.as_ref()).map(|s| s.to_ascii_lowercase());
            let textures = [
                stex.color.map(|s| s.to_ascii_lowercase()),
                stex.normal.map(|s| s.to_ascii_lowercase()),
                stex.spec.map(|s| s.to_ascii_lowercase()),
                lmap,
                col2,
            ];
            let center = if bmin.is_finite() && bmax.is_finite() {
                (bmin + bmax) * 0.5
            } else {
                Vec3::ZERO
            };
            let is_water = ext.is_some_and(|e| e.is_water);
            let is_foliage = ext.is_some_and(|e| e.is_foliage)
                || (!is_water
                    && textures[0].as_deref().is_some_and(is_foliage_texture_name));
            draws.push(D3dSurfaceDraw {
                chunk,
                base_vertex,
                vertex_count: surf.vertices.len() as u32,
                first_index,
                index_count,
                first_edge,
                edge_count,
                textures,
                state: states.get(si).copied().flatten(),
                env_parms: env.get(si).copied().flatten().unwrap_or([0.0; 4]),
                is_water,
                is_foliage,
                bounds: [bmin, bmax],
                center,
                retail_d3d9: ext.and_then(|e| e.retail_d3d9.clone()),
                retail_d3d11: ext.and_then(|e| e.retail_d3d11.clone()),
            });
        }
        if cur_verts.is_empty() && chunks.is_empty() {
            cur_verts.push(D3dVertex::zeroed());
        }
        if !cur_verts.is_empty() {
            chunks.push(cur_verts);
        }
        if indices.is_empty() {
            indices.push(0);
        }
        if edges.is_empty() {
            edges.push(0);
        }
        Self {
            chunks,
            indices,
            edges,
            draws,
        }
    }
}

fn append_surface_verts(
    dst: &mut Vec<D3dVertex>,
    surf: &Surface,
    ext: Option<&WorldSurfaceExtra>,
    tint: [u8; 3],
) -> (Vec3, Vec3) {
    let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for (vi, v) in surf.vertices.iter().enumerate() {
        let p = Vec3::from(v.pos);
        bmin = bmin.min(p);
        bmax = bmax.max(p);
        let lmap_uv = ext
            .and_then(|e| e.lmap_uvs.get(vi).copied())
            .unwrap_or(v.uv);
        let weight = ext
            .and_then(|e| e.layer_weights.get(vi).copied())
            .unwrap_or(0);
        dst.push(D3dVertex {
            pos: v.pos,
            normal: v.normal,
            tangent: [v.tangent[0], v.tangent[1], v.tangent[2], v.binormal_sign],
            uv: v.uv,
            lmap_uv,
            color: v.color,
            layer: [weight, tint[0], tint[1], tint[2]],
        });
    }
    (bmin, bmax)
}

fn append_surface_edges(edges: &mut Vec<u32>, indices: &[u32]) {
    let mut seen = std::collections::HashSet::new();
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [tri[0], tri[1], tri[2]];
        for (u, v) in [(a, b), (b, c), (c, a)] {
            if u != v && seen.insert((u.min(v), u.max(v))) {
                edges.push(u);
                edges.push(v);
            }
        }
    }
}

/// Selects up to 8 analytical omni/spot/hero lights with the strongest reach around `focus`
/// and writes them into `globals.dyn_pos_rad`, `dyn_col_spot`, and `dyn_dir_inner`.
pub fn populate_dynamic_lights(lights: &[MapLight], focus: Vec3, globals: &mut D3dGlobals) -> usize {
    globals.dyn_pos_rad = [[0.0; 4]; 8];
    globals.dyn_col_spot = [[0.0; 4]; 8];
    globals.dyn_dir_inner = [[0.0; 4]; 8];
    if lights.is_empty() {
        return 0;
    }
    let mut scored: Vec<(f32, &MapLight)> = lights
        .iter()
        .filter(|l| matches!(l.kind, LightKind::Omni | LightKind::Spot) && l.radius > 8.0)
        .filter_map(|l| {
            let pos = Vec3::from(l.origin);
            let dist = (pos - focus).length();
            let peak = l.color[0].max(l.color[1]).max(l.color[2]);
            if peak <= 1e-4 || !peak.is_finite() || !dist.is_finite() {
                return None;
            }
            // Score higher when `focus` sits inside or near the light's radius.
            let ratio = dist / l.radius.max(16.0);
            if ratio > 4.5 {
                return None;
            }
            let score = peak.min(4.0) / (0.35 + ratio * ratio);
            Some((score, l))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut count = 0usize;
    for (_, l) in scored.into_iter().take(8) {
        let Some(pr) = globals.dyn_pos_rad.get_mut(count) else { break };
        *pr = [l.origin[0], l.origin[1], l.origin[2], 1.0 / l.radius.max(16.0)];
        // Calibrate pre-exposure HDR primary/hero light intensity so lamps illuminate naturally without whiteout.
        let peak = l.color[0].max(l.color[1]).max(l.color[2]);
        let scale = if peak > 2.4 { 2.4 / peak } else { 1.0 };
        let is_spot = l.kind == LightKind::Spot && l.cos_outer > -0.99 && l.cos_outer < 0.9995;
        let cos_outer = if is_spot { l.cos_outer } else { -2.0 };
        if let Some(cs) = globals.dyn_col_spot.get_mut(count) {
            *cs = [
                (l.color[0].max(0.0)) * scale,
                (l.color[1].max(0.0)) * scale,
                (l.color[2].max(0.0)) * scale,
                cos_outer,
            ];
        }
        let dir = Vec3::from(l.direction).normalize_or_zero();
        let inv_cone = 1.0 / (l.cos_inner - l.cos_outer).abs().max(0.01);
        if let Some(di) = globals.dyn_dir_inner.get_mut(count) {
            *di = [dir.x, dir.y, dir.z, inv_cone];
        }
        count += 1;
    }
    count
}

/// Converts a column-major [`glam::Mat4`] to the row-vector `mul(float4(pos, 1), M)` layout expected by HLSL `row_major`.
#[must_use]
pub fn mat4_for_hlsl_row_mul(m: Mat4) -> [[f32; 4]; 4] {
    // In glam, `to_cols_array_2d()[c][r]` stores column `c`. When HLSL declares `row_major float4x4 M`,
    // `c0` is row 0 of `M`, and `mul(v, M)` computes `v.x * row0 + v.y * row1 + v.z * row2 + v.w * row3`.
    // For that to equal `M_glam * v` (`col0 * v.x + col1 * v.y + ...`), HLSL `row_i` must equal glam `col_i`!
    m.to_cols_array_2d()
}

fn is_foliage_texture_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("foliage")
        || n.contains("leaf")
        || n.contains("leaves")
        || n.contains("frond")
        || n.contains("palm")
        || n.contains("fern")
        || n.contains("bush")
        || n.contains("ivy")
        || n.contains("canopy")
}
