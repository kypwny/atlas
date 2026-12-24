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
/// - [`Self::D3d9`]: Native Direct3D 9 (`d3d9.dll` on Windows, `libdxvk_d3d9.so` -> Vulkan via DXVK on Linux).
/// - [`Self::D3d11`]: Native Direct3D 11 (`d3d11.dll` on Windows, `libdxvk_d3d11.so` -> Vulkan via DXVK on Linux).
/// - [`Self::Wgpu`]: Cross-platform `wgpu` preview renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderBackend {
    #[default]
    D3d9,
    D3d11,
    Wgpu,
}

impl RenderBackend {
    pub const ALL: [(Self, &'static str); 3] = [
        (
            Self::D3d9,
            if cfg!(target_os = "windows") {
                "Direct3D 9 (Game)"
            } else {
                "Direct3D 9 (DXVK)"
            },
        ),
        (
            Self::D3d11,
            if cfg!(target_os = "windows") {
                "Direct3D 11 (BO2+)"
            } else {
                "Direct3D 11 (DXVK)"
            },
        ),
        (Self::Wgpu, "wgpu (Preview)"),
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::D3d9 => "d3d9",
            Self::D3d11 => "d3d11",
            Self::Wgpu => "wgpu",
        }
    }

    #[must_use]
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "d3d9" | "dx9" | "direct3d9" | "dxvk" => Some(Self::D3d9),
            "d3d11" | "dx11" | "direct3d11" => Some(Self::D3d11),
            "wgpu" | "vulkan" | "preview" => Some(Self::Wgpu),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::D3d9 => {
                if cfg!(target_os = "windows") {
                    "Direct3D 9 (Game)"
                } else {
                    "Direct3D 9 (DXVK)"
                }
            }
            Self::D3d11 => {
                if cfg!(target_os = "windows") {
                    "Direct3D 11 (BO2+)"
                } else {
                    "Direct3D 11 (DXVK)"
                }
            }
            Self::Wgpu => "wgpu (Preview)",
        }
    }

    #[must_use]
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::D3d9 => {
                "Native Direct3D 9 SM3.0 game-client pipeline (d3d9.dll on Windows; translated to Vulkan via DXVK libdxvk_d3d9.so on Linux)"
            }
            Self::D3d11 => {
                "Native Direct3D 11 SM4/SM5 game-client pipeline for BO2/Ghosts/IW7 (d3d11.dll on Windows; translated to Vulkan via DXVK libdxvk_d3d11.so on Linux)"
            }
            Self::Wgpu => "Lightweight cross-platform wgpu preview renderer",
        }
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

/// Shared float4 constant block (`40 * 16 = 640` bytes, `c0..c39` in D3D9 and `cbuffer Globals : b0` in D3D11).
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
                is_water: ext.is_some_and(|e| e.is_water),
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
