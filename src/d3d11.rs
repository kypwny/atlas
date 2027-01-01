//! Native Direct3D 11 (`d3d11.dll` on Windows) and DXVK Native (`libdxvk_d3d11.so` -> Vulkan on Linux)
//! hardware game-client renderer for Black Ops II (`T6`), Ghosts (`IW6`), and Infinite Warfare (`IW7`),
//! plus full cross-generation map/model rendering.
//!
//! Dynamically loads `D3D11CreateDevice` via [`libloading`] using portable `#[repr(C)]` `extern "system"`
//! COM vtables (`stdcall`/Win64 on Windows, System V C++ vtable ABI matching `dxvk-native` on Linux).

#![allow(unsafe_code)]

use crate::d3d9::{build_globals, normalize_soft_spot_uvs, soft_spot_img};
use crate::modeltex::{MipLevel, TexImage};
use crate::render_scene::{
    D3dLineVertex, D3dSurfaceDraw, D3dVertex, PreparedD3dScene, WorldSceneExtras,
    populate_dynamic_lights,
};
use crate::viewer::{Atmosphere, Camera, Cull, Frustum, FxBatch, Shading};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;

const D3D11_SDK_VERSION: u32 = 7;
const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D_FEATURE_LEVEL_11_0: u32 = 0xb000;
const D3D_FEATURE_LEVEL_10_1: u32 = 0xa100;
const D3D_FEATURE_LEVEL_10_0: u32 = 0xa000;

const DXGI_FORMAT_R32G32B32A32_FLOAT: u32 = 2;
const DXGI_FORMAT_R32G32B32_FLOAT: u32 = 6;
const DXGI_FORMAT_R32G32_FLOAT: u32 = 16;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_D32_FLOAT: u32 = 40;
const DXGI_FORMAT_R32_UINT: u32 = 42;

const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_USAGE_IMMUTABLE: u32 = 1;
const D3D11_USAGE_DYNAMIC: u32 = 2;
const D3D11_USAGE_STAGING: u32 = 3;

const D3D11_BIND_VERTEX_BUFFER: u32 = 0x1;
const D3D11_BIND_INDEX_BUFFER: u32 = 0x2;
const D3D11_BIND_CONSTANT_BUFFER: u32 = 0x4;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
const D3D11_BIND_DEPTH_STENCIL: u32 = 0x40;

const D3D11_CPU_ACCESS_WRITE: u32 = 0x10000;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_MAP_READ: u32 = 1;
const D3D11_MAP_WRITE_DISCARD: u32 = 4;

const D3D11_PRIMITIVE_TOPOLOGY_LINELIST: u32 = 2;
const D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST: u32 = 4;

const D3D11_FILL_WIREFRAME: u32 = 2;
const D3D11_FILL_SOLID: u32 = 3;
const D3D11_CULL_NONE: u32 = 1;
const D3D11_CULL_FRONT: u32 = 2;
const D3D11_CULL_BACK: u32 = 3;

const D3D11_COMPARISON_GREATER_EQUAL: u32 = 7;
const D3D11_COMPARISON_ALWAYS: u32 = 8;

const D3D11_FILTER_MIN_MAG_MIP_LINEAR: u32 = 0x15;
const D3D11_FILTER_ANISOTROPIC: u32 = 0x55;
const D3D11_TEXTURE_ADDRESS_WRAP: u32 = 1;
const D3D11_TEXTURE_ADDRESS_CLAMP: u32 = 3;

const SOFT_SPOT: &str = "\0soft_spot";

static VS_WORLD_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_vs_world.fxc");
static PS_WORLD_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_ps_world.fxc");
static VS_SKY_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_vs_sky.fxc");
static PS_SKY_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_ps_sky.fxc");
static VS_FX_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_vs_fx.fxc");
static PS_FX_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_ps_fx.fxc");
static VS_LINE_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_vs_line.fxc");
static PS_LINE_DX11: &[u8] = include_bytes!("../assets/shaders/d3d11_ps_line.fxc");

#[repr(C)]
struct RawCom {
    vtbl: *const *const c_void,
}

struct ComPtr {
    ptr: NonNull<RawCom>,
}

impl Clone for ComPtr {
    fn clone(&self) -> Self {
        // SAFETY: Slot 1 on every `IUnknown`-derived COM interface is `AddRef(this) -> ULONG`.
        unsafe {
            let add_ref: unsafe extern "system" fn(*mut RawCom) -> u32 =
                std::mem::transmute(self.slot(1));
            add_ref(self.ptr.as_ptr());
        }
        Self { ptr: self.ptr }
    }
}

impl ComPtr {
    fn from_raw(raw: *mut RawCom) -> Option<Self> {
        NonNull::new(raw).map(|ptr| Self { ptr })
    }

    fn as_ptr(&self) -> *mut RawCom {
        self.ptr.as_ptr()
    }

    unsafe fn slot(&self, index: usize) -> *const c_void {
        // SAFETY: Valid COM interfaces hold a vtable pointer at offset 0 with `index` within bounds.
        unsafe { *((*self.ptr.as_ptr()).vtbl.add(index)) }
    }
}

impl Clone for RawCom {
    fn clone(&self) -> Self {
        Self { vtbl: self.vtbl }
    }
}

// Implement proper AddRef on Clone and Release on Drop.
impl Drop for ComPtr {
    fn drop(&mut self) {
        // SAFETY: Slot 2 on `IUnknown` is `Release`.
        unsafe {
            let release: unsafe extern "system" fn(*mut RawCom) -> u32 =
                std::mem::transmute(self.slot(2));
            release(self.ptr.as_ptr());
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11BufferDesc {
    byte_width: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
    structure_byte_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11SubresourceData {
    sys_mem: *const c_void,
    sys_mem_pitch: u32,
    sys_mem_slice_pitch: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11Texture2dDesc {
    width: u32,
    height: u32,
    mip_levels: u32,
    array_size: u32,
    format: u32,
    sample_count: u32,
    sample_quality: u32,
    usage: u32,
    bind_flags: u32,
    cpu_access_flags: u32,
    misc_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11MappedSubresource {
    data: *mut u8,
    row_pitch: u32,
    depth_pitch: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11InputElementDesc {
    semantic_name: *const u8,
    semantic_index: u32,
    format: u32,
    input_slot: u32,
    aligned_byte_offset: u32,
    input_slot_class: u32,
    instance_data_step_rate: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11Viewport {
    top_left_x: f32,
    top_left_y: f32,
    width: f32,
    height: f32,
    min_depth: f32,
    max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11RasterizerDesc {
    fill_mode: u32,
    cull_mode: u32,
    front_counter_clockwise: i32,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_clip_enable: i32,
    scissor_enable: i32,
    multisample_enable: i32,
    antialiased_line_enable: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11DepthStencilOpDesc {
    stencil_fail_op: u32,
    stencil_depth_fail_op: u32,
    stencil_pass_op: u32,
    stencil_func: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11DepthStencilDesc {
    depth_enable: i32,
    depth_write_mask: u32,
    depth_func: u32,
    stencil_enable: i32,
    stencil_read_mask: u8,
    stencil_write_mask: u8,
    front_face: D3d11DepthStencilOpDesc,
    back_face: D3d11DepthStencilOpDesc,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3d11RenderTargetBlendDesc {
    blend_enable: i32,
    src_blend: u32,
    dest_blend: u32,
    blend_op: u32,
    src_blend_alpha: u32,
    dest_blend_alpha: u32,
    blend_op_alpha: u32,
    render_target_write_mask: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11BlendDesc {
    alpha_to_coverage_enable: i32,
    independent_blend_enable: i32,
    render_target: [D3d11RenderTargetBlendDesc; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3d11SamplerDesc {
    filter: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison_func: u32,
    border_color: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

struct D3d11Tex {
    srv: ComPtr,
    clamp: (bool, bool),
    bytes: u64,
}

struct D3d11Scene {
    vbs: Vec<ComPtr>,
    ib: ComPtr,
    draws: Vec<D3dSurfaceDraw>,
    _retail_shaders: Vec<Option<(ComPtr, ComPtr)>>,
}

struct D3d11Target {
    rt_tex: ComPtr,
    rtv: ComPtr,
    dsv: ComPtr,
    staging: ComPtr,
    size: (u32, u32),
}

/// Native Direct3D 11 / DXVK hardware renderer.
///
/// Field order is strictly COM teardown order (Rust drops fields top-to-bottom):
/// child views, buffers, textures, state caches, shaders, and layouts drop first,
/// followed by `ctx` (`ID3D11DeviceContext`), `dev` (`ID3D11Device`), and finally `_lib`
/// (`d3d11.dll` / `libdxvk_d3d11.so`) so no `IUnknown::Release` ever touches an unmapped module.
pub struct D3d11Renderer {
    target: Option<D3d11Target>,
    scene: Option<D3d11Scene>,
    dyn_vb: Option<(ComPtr, usize)>,
    textures: HashMap<String, D3d11Tex>,
    white: D3d11Tex,
    flat_normal: D3d11Tex,
    black: D3d11Tex,
    rs_cache: HashMap<(u32, u32, u8), ComPtr>,
    bs_cache: HashMap<(bool, u8, u8, u8), ComPtr>,
    ds_sky: ComPtr,
    ds_opaque: ComPtr,
    ds_no_write: ComPtr,
    ds_always: ComPtr,
    samplers: [ComPtr; 4],
    sky_vb: ComPtr,
    cb_globals: ComPtr,
    vs_world: ComPtr,
    ps_world: ComPtr,
    vs_sky: ComPtr,
    ps_sky: ComPtr,
    vs_fx: ComPtr,
    ps_fx: ComPtr,
    vs_line: ComPtr,
    ps_line: ComPtr,
    layout_world: ComPtr,
    layout_sky: ComPtr,
    layout_line: ComPtr,
    ctx: ComPtr,
    dev: ComPtr,
    _lib: libloading::Library,
    _dxgi_lib: Option<libloading::Library>,
    driver_label: &'static str,
    tex_bytes: u64,
    rgba_frame: Vec<u8>,
    quality: crate::render_scene::RenderQuality,
    start_time: std::time::Instant,
    pub last_draw_calls: usize,
    pub last_culled_draws: usize,
    pub retail_compiled_count: usize,
}

// SAFETY: `ID3D11Device` is thread-safe and `ID3D11DeviceContext` is accessed exclusively through `&mut self`.
unsafe impl Send for D3d11Renderer {}
// SAFETY: Shared references read immutable fields only; rendering and uploads require `&mut self`.
unsafe impl Sync for D3d11Renderer {}

fn candidate_d3d11_libs() -> Vec<(PathBuf, &'static str)> {
    let mut out = Vec::new();
    let prefer_native = std::env::var("ATLAS_NATIVE_D3D").is_ok_and(|v| v == "1");
    if let Some(custom) = std::env::var_os("ATLAS_DXVK_PATH").map(PathBuf::from) {
        if custom.is_file() {
            out.push((custom, "Direct3D 11"));
        } else if custom.is_dir() {
            for name in ["libdxvk_d3d11.so", "libdxvk_d3d11.so.0", "dxvk_d3d11.dll", "d3d11.dll"] {
                out.push((custom.join(name), "Direct3D 11"));
            }
        }
    }
    if !prefer_native {
        for dir in crate::d3d9::bundled_dxvk_dirs() {
            let is_dedicated_dxvk_dir = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("dxvk"));
            for name in ["libdxvk_d3d11.so", "libdxvk_d3d11.so.0", "dxvk_d3d11.dll"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    out.push((candidate, "Direct3D 11"));
                }
            }
            if is_dedicated_dxvk_dir {
                let dll = dir.join("d3d11.dll");
                if dll.is_file() {
                    out.push((dll, "Direct3D 11"));
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let force_dxvk = std::env::var("ATLAS_FORCE_DXVK").is_ok_and(|v| v == "1");
        if !force_dxvk {
            out.push((PathBuf::from("d3d11.dll"), "Direct3D 11"));
        }
        out.push((PathBuf::from("dxvk_d3d11.dll"), "Direct3D 11"));
    }
    #[cfg(not(target_os = "windows"))]
    {
        for path in [
            "libdxvk_d3d11.so",
            "libdxvk_d3d11.so.0",
            "/usr/lib/libdxvk_d3d11.so",
            "/usr/lib/libdxvk_d3d11.so.0",
            "/usr/lib64/libdxvk_d3d11.so",
            "/usr/lib/x86_64-linux-gnu/libdxvk_d3d11.so",
            "/usr/lib/x86_64-linux-gnu/libdxvk_d3d11.so.0",
        ] {
            out.push((PathBuf::from(path), "Direct3D 11"));
        }
    }
    out
}

impl D3d11Renderer {
    pub fn new() -> Result<Self> {
        let mut last_err = String::from("no Direct3D 11 or DXVK library candidates found");
        let mut loaded = None;
        for (path, label) in candidate_d3d11_libs() {
            let sibling_dxgi = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.join("dxgi.dll"))
                .filter(|p| p.is_file());
            // SAFETY: Preloading sibling DXVK `dxgi.dll` (when present in a dedicated `dxvk/` bundle folder)
            // ensures DXVK's `d3d11.dll` binds to DXVK DXGI rather than `System32\dxgi.dll`.
            let dxgi_guard = sibling_dxgi.and_then(|dxgi| unsafe { libloading::Library::new(dxgi).ok() });
            // SAFETY: Loading native `d3d11.dll` or `libdxvk_d3d11.so` shared library.
            match unsafe { libloading::Library::new(&path) } {
                Ok(lib) => {
                    loaded = Some((lib, dxgi_guard, label));
                    break;
                }
                Err(e) => last_err = format!("{}: {e}", path.display()),
            }
        }
        let Some((lib, dxgi_lib, driver_label)) = loaded else {
            bail!(
                "Direct3D 11 / DXVK runtime unavailable ({last_err}); place DXVK in dxvk/ or use wgpu"
            );
        };

        let (dev, ctx) = create_d3d11_device(&lib)?;
        let cb_globals = dev11_create_cb(&dev, std::mem::size_of::<crate::render_scene::D3dGlobals>() as u32)?;

        let world_ied = [
            ied(b"POSITION\0", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0),
            ied(b"NORMAL\0", 0, DXGI_FORMAT_R32G32B32_FLOAT, 12),
            ied(b"TANGENT\0", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 24),
            ied(b"TEXCOORD\0", 0, DXGI_FORMAT_R32G32_FLOAT, 40),
            ied(b"TEXCOORD\0", 1, DXGI_FORMAT_R32G32_FLOAT, 48),
            ied(b"COLOR\0", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 56),
            ied(b"COLOR\0", 1, DXGI_FORMAT_R8G8B8A8_UNORM, 60),
        ];
        let sky_ied = [ied(b"POSITION\0", 0, DXGI_FORMAT_R32G32_FLOAT, 0)];
        let line_ied = [
            ied(b"POSITION\0", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0),
            ied(b"COLOR\0", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 12),
        ];

        let layout_world = dev11_create_layout(&dev, &world_ied, VS_WORLD_DX11)?;
        let layout_sky = dev11_create_layout(&dev, &sky_ied, VS_SKY_DX11)?;
        let layout_line = dev11_create_layout(&dev, &line_ied, VS_LINE_DX11)?;

        let vs_world = dev11_create_vs(&dev, VS_WORLD_DX11)?;
        let ps_world = dev11_create_ps(&dev, PS_WORLD_DX11)?;
        let vs_sky = dev11_create_vs(&dev, VS_SKY_DX11)?;
        let ps_sky = dev11_create_ps(&dev, PS_SKY_DX11)?;
        let vs_fx = dev11_create_vs(&dev, VS_FX_DX11)?;
        let ps_fx = dev11_create_ps(&dev, PS_FX_DX11)?;
        let vs_line = dev11_create_vs(&dev, VS_LINE_DX11)?;
        let ps_line = dev11_create_ps(&dev, PS_LINE_DX11)?;

        let sky_quad: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];
        let sky_vb = dev11_create_immutable_buf(
            &dev,
            D3D11_BIND_VERTEX_BUFFER,
            bytemuck::cast_slice(&sky_quad),
        )?;

        let quality = crate::render_scene::RenderQuality::default();
        let samplers = [
            dev11_create_sampler(&dev, false, false, quality.picmip, quality.tex_lod_bias, u32::from(quality.anisotropy))?,
            dev11_create_sampler(&dev, true, false, quality.picmip, quality.tex_lod_bias, u32::from(quality.anisotropy))?,
            dev11_create_sampler(&dev, false, true, quality.picmip, quality.tex_lod_bias, u32::from(quality.anisotropy))?,
            dev11_create_sampler(&dev, true, true, quality.picmip, quality.tex_lod_bias, u32::from(quality.anisotropy))?,
        ];
        let ds_sky = dev11_create_ds_state(&dev, false, false, D3D11_COMPARISON_ALWAYS)?;
        let ds_opaque = dev11_create_ds_state(&dev, true, true, D3D11_COMPARISON_GREATER_EQUAL)?;
        let ds_no_write = dev11_create_ds_state(&dev, true, false, D3D11_COMPARISON_GREATER_EQUAL)?;
        let ds_always = dev11_create_ds_state(&dev, true, false, D3D11_COMPARISON_ALWAYS)?;

        let white = create_solid_tex11(&dev, [255, 255, 255, 255])?;
        let flat_normal = create_solid_tex11(&dev, [128, 128, 128, 128])?;
        let black = create_solid_tex11(&dev, [0, 0, 0, 255])?;
        let soft = create_d3d11_texture(&dev, &soft_spot_img())?;
        let tex_bytes = soft.bytes;
        let mut textures = HashMap::new();
        textures.insert(SOFT_SPOT.to_string(), soft);

        crate::log::log(format!("initialized {driver_label} hardware renderer"));

        Ok(Self {
            _lib: lib,
            _dxgi_lib: dxgi_lib,
            dev,
            ctx,
            driver_label,
            cb_globals,
            layout_world,
            layout_sky,
            layout_line,
            vs_world,
            ps_world,
            vs_sky,
            ps_sky,
            vs_fx,
            ps_fx,
            vs_line,
            ps_line,
            sky_vb,
            dyn_vb: None,
            samplers,
            ds_sky,
            ds_opaque,
            ds_no_write,
            ds_always,
            rs_cache: HashMap::new(),
            bs_cache: HashMap::new(),
            white,
            flat_normal,
            black,
            textures,
            tex_bytes,
            scene: None,
            target: None,
            rgba_frame: Vec::new(),
            quality,
            start_time: std::time::Instant::now(),
            last_draw_calls: 0,
            last_culled_draws: 0,
            retail_compiled_count: 0,
        })
    }

    pub fn set_quality(&mut self, quality: crate::render_scene::RenderQuality) {
        let sampler_changed = self.quality.picmip != quality.picmip
            || (self.quality.tex_lod_bias - quality.tex_lod_bias).abs() > 1e-4
            || self.quality.anisotropy != quality.anisotropy;
        self.quality = quality;
        if sampler_changed {
            let p = quality.picmip;
            let b = quality.tex_lod_bias;
            let a = u32::from(quality.anisotropy);
            if let (Ok(s0), Ok(s1), Ok(s2), Ok(s3)) = (
                dev11_create_sampler(&self.dev, false, false, p, b, a),
                dev11_create_sampler(&self.dev, true, false, p, b, a),
                dev11_create_sampler(&self.dev, false, true, p, b, a),
                dev11_create_sampler(&self.dev, true, true, p, b, a),
            ) {
                self.samplers = [s0, s1, s2, s3];
            }
        }
    }

    #[must_use]
    pub const fn driver_label(&self) -> &'static str {
        self.driver_label
    }

    #[must_use]
    pub const fn last_draw_calls(&self) -> usize {
        self.last_draw_calls
    }

    #[must_use]
    pub const fn last_culled_draws(&self) -> usize {
        self.last_culled_draws
    }

    #[must_use]
    pub const fn retail_compiled_count(&self) -> usize {
        self.retail_compiled_count
    }

    #[must_use]
    pub const fn texture_memory_bytes(&self) -> u64 {
        self.tex_bytes
    }

    pub fn has_texture(&self, name: &str) -> bool {
        self.textures.contains_key(&name.to_ascii_lowercase())
    }

    pub fn clear_textures(&mut self) {
        self.textures.retain(|k, _| k == SOFT_SPOT);
        self.tex_bytes = self.textures.values().map(|t| t.bytes).sum();
    }

    pub fn upload_texture(&mut self, name: &str, img: &TexImage) {
        let key = name.to_ascii_lowercase();
        let Ok(tex) = create_d3d11_texture(&self.dev, img) else {
            return;
        };
        let new_bytes = tex.bytes;
        if let Some(old) = self.textures.insert(key, tex) {
            self.tex_bytes = self.tex_bytes.saturating_sub(old.bytes);
        }
        self.tex_bytes = self.tex_bytes.saturating_add(new_bytes);
    }

    pub fn set_scene(&mut self, prepared: Option<&PreparedD3dScene>) {
        let Some(prep) = prepared else {
            self.scene = None;
            self.retail_compiled_count = 0;
            return;
        };
        let mut vbs = Vec::with_capacity(prep.chunks.len());
        for chunk in &prep.chunks {
            let Ok(vb) = dev11_create_immutable_buf(
                &self.dev,
                D3D11_BIND_VERTEX_BUFFER,
                bytemuck::cast_slice(chunk),
            ) else {
                return;
            };
            vbs.push(vb);
        }
        let Ok(ib) = dev11_create_immutable_buf(
            &self.dev,
            D3D11_BIND_INDEX_BUFFER,
            bytemuck::cast_slice(&prep.indices),
        ) else {
            return;
        };

        // Pre-compile any retail DXBC (`vs_4_0`/`ps_4_0`/`vs_5_0`/`ps_5_0`) shaders directly on the D3D11/DXVK device.
        let mut retail_compiled = 0usize;
        let mut retail_shaders = Vec::with_capacity(prep.draws.len());
        for d in &prep.draws {
            let pair = d.retail_d3d11.as_ref().and_then(|(vs_b, ps_b)| {
                let vs = dev11_create_vs(&self.dev, vs_b).ok()?;
                let ps = dev11_create_ps(&self.dev, ps_b).ok()?;
                retail_compiled += 1;
                Some((vs, ps))
            });
            retail_shaders.push(pair);
        }
        self.retail_compiled_count = retail_compiled;
        self.scene = Some(D3d11Scene {
            vbs,
            ib,
            draws: prep.draws.clone(),
            _retail_shaders: retail_shaders,
        });
    }

    /// Renders the scene into the offscreen D3D11 `RGBA8` target and returns tightly packed `RGBA8` bytes `(w * h * 4)`.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn render_rgba(
        &mut self,
        size: (u32, u32),
        camera: &Camera,
        fov_y: f32,
        shading: Shading,
        cull: Cull,
        wireframe: bool,
        visible: &[bool],
        features: u32,
        atmosphere: Option<Atmosphere>,
        studio_sky: Option<([f32; 3], [f32; 3])>,
        vision: &crate::vision::VisionSettings,
        viewport_bg: [u8; 3],
        extras: &WorldSceneExtras,
        grid_lines: &[D3dLineVertex],
        light_tris: &[D3dLineVertex],
        light_lines: &[D3dLineVertex],
        fx_batches: &[FxBatch],
    ) -> Result<&[u8]> {
        let w = size.0.clamp(16, 4096);
        let h = size.1.clamp(16, 4096);
        self.ensure_target((w, h))?;
        let (rt_tex_ptr, rtv_ptr, dsv_ptr, staging_ptr) = {
            let Some(tgt) = self.target.as_ref() else {
                bail!("no D3D11 render target");
            };
            (
                tgt.rt_tex.as_ptr(),
                tgt.rtv.as_ptr(),
                tgt.dsv.as_ptr(),
                tgt.staging.as_ptr(),
            )
        };

        let (vp, eye, cam_light) = camera.matrices_for_backend(w as f32 / h as f32, fov_y);
        let inv_vp = vp.inverse();
        let mut globals = build_globals(
            vp,
            inv_vp,
            eye,
            cam_light,
            shading,
            features,
            atmosphere,
            studio_sky,
            vision,
            self.start_time.elapsed().as_secs_f32(),
        );
        let active_lights = populate_dynamic_lights(&extras.analytical_lights, eye, &mut globals);
        globals.feat_counts[2] = active_lights as f32;
        globals.feat_counts[3] = self.quality.lightmap_strength;
        ctx11_update_cb(&self.ctx, &self.cb_globals, bytemuck::bytes_of(&globals))?;

        ctx11_set_rt(&self.ctx, rtv_ptr, dsv_ptr);
        ctx11_set_viewport(&self.ctx, w as f32, h as f32);
        let clear_rgba = [
            f32::from(viewport_bg[0]) / 255.0,
            f32::from(viewport_bg[1]) / 255.0,
            f32::from(viewport_bg[2]) / 255.0,
            1.0,
        ];
        ctx11_clear(&self.ctx, rtv_ptr, dsv_ptr, &clear_rgba);
        ctx11_bind_cb(&self.ctx, &self.cb_globals);

        let mut draws_submitted = 0usize;
        let mut culled = 0usize;

        // 1. Sky dome pass
        if (atmosphere.is_some() && shading == Shading::Textured) || studio_sky.is_some() {
            let rs = self.get_rs(D3D11_FILL_SOLID, D3D11_CULL_NONE, 0)?;
            let bs = self.get_bs(false, 2, 1, 1)?;
            ctx11_set_rs(&self.ctx, rs);
            ctx11_set_bs(&self.ctx, bs);
            ctx11_set_ds(&self.ctx, self.ds_sky.as_ptr());
            ctx11_set_layout(&self.ctx, &self.layout_sky);
            ctx11_set_vs(&self.ctx, &self.vs_sky);
            ctx11_set_ps(&self.ctx, &self.ps_sky);
            ctx11_set_topology(&self.ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx11_set_vb(&self.ctx, &self.sky_vb, 8);
            ctx11_draw(&self.ctx, 3, 0);
            draws_submitted += 1;
        }

        // 2. World & Static Model Surfaces
        let frustum = Frustum::from_view_proj(vp);
        // Bind clamp sampler at s1 for lightmaps
        ctx11_set_sampler(&self.ctx, 1, self.samplers[3].as_ptr());

        // Clone draw descriptors cleanly if needed or index without holding `&self.scene` across `&mut self` state-cache lookups.
        if self.scene.is_some() {
            let plan = {
                let Some(scene) = self.scene.as_ref() else {
                    bail!("missing scene");
                };
                let mut p: Vec<(usize, u8, u8)> = Vec::with_capacity(scene.draws.len());
                for (i, d) in scene.draws.iter().enumerate() {
                    if !(visible.get(i).copied().unwrap_or(true) && d.index_count >= 3) {
                        continue;
                    }
                    if !frustum.intersects_aabb(d.bounds[0], d.bounds[1]) {
                        culled += 1;
                        continue;
                    }
                    let (pass_bucket, sk) = if shading == Shading::Textured {
                        crate::render_scene::retail_draw_sort_key(d.state, d.is_water)
                    } else {
                        (0, 0)
                    };
                    p.push((i, pass_bucket, sk));
                }
                if shading == Shading::Textured {
                    p.sort_by(|a, b| {
                        let da = &scene.draws[a.0];
                        let db = &scene.draws[b.0];
                        a.1.cmp(&b.1)
                            .then_with(|| a.2.cmp(&b.2))
                            .then_with(|| da.chunk.cmp(&db.chunk))
                            .then_with(|| da.textures.cmp(&db.textures))
                    });
                }
                p
            };

            ctx11_set_layout(&self.ctx, &self.layout_world);
            ctx11_set_vs(&self.ctx, &self.vs_world);
            ctx11_set_ps(&self.ctx, &self.ps_world);
            ctx11_set_topology(&self.ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            if let Some(scene) = self.scene.as_ref() {
                ctx11_set_ib(&self.ctx, &scene.ib);
            }

            let mut bound_chunk: Option<usize> = None;
            for (di, _, _) in &plan {
                let draw_copy = self
                    .scene
                    .as_ref()
                    .and_then(|s| s.draws.get(*di).cloned());
                let Some(d) = draw_copy else {
                    continue;
                };
                let state = (shading == Shading::Textured).then_some(d.state).flatten();
                let cull_mode = match cull {
                    Cull::None => D3D11_CULL_NONE,
                    Cull::Back => D3D11_CULL_BACK,
                    Cull::Front => D3D11_CULL_FRONT,
                    Cull::Material => state.map_or(D3D11_CULL_BACK, |st| match st.cull {
                        1 => D3D11_CULL_NONE,
                        3 => D3D11_CULL_FRONT,
                        _ => D3D11_CULL_BACK,
                    }),
                };
                let rs = self.get_rs(
                    D3D11_FILL_SOLID,
                    cull_mode,
                    state.map_or(0, |st| st.polyoffset_level),
                )?;
                ctx11_set_rs(&self.ctx, rs);

                let (bs, zwrite) = if d.is_water && shading == Shading::Textured {
                    (self.get_bs(true, 5, 6, 1)?, false)
                } else if let Some(st) = state.filter(|st| st.blended()) {
                    (self.get_bs(true, st.src, st.dst, st.op)?, st.depth_write)
                } else {
                    (
                        self.get_bs(false, 2, 1, 1)?,
                        state.is_none_or(|st| st.depth_write),
                    )
                };
                ctx11_set_bs(&self.ctx, bs);
                let ds_ptr = if state.is_some_and(|st| !st.depth_test) {
                    self.ds_always.as_ptr()
                } else if zwrite {
                    self.ds_opaque.as_ptr()
                } else {
                    self.ds_no_write.as_ptr()
                };
                ctx11_set_ds(&self.ctx, ds_ptr);

                if bound_chunk != Some(d.chunk)
                    && let Some(vb) = self.scene.as_ref().and_then(|s| s.vbs.get(d.chunk))
                {
                    ctx11_set_vb(&self.ctx, vb, std::mem::size_of::<D3dVertex>() as u32);
                    bound_chunk = Some(d.chunk);
                }

                let col0 = d.textures[0]
                    .as_ref()
                    .and_then(|n| self.textures.get(n))
                    .unwrap_or(&self.white);
                let nrm = d.textures[1]
                    .as_ref()
                    .and_then(|n| self.textures.get(n))
                    .unwrap_or(&self.flat_normal);
                let spc = d.textures[2]
                    .as_ref()
                    .and_then(|n| self.textures.get(n))
                    .unwrap_or(&self.black);
                let lmap = d.textures[3].as_ref().and_then(|n| self.textures.get(n));
                let col2 = d.textures[4].as_ref().and_then(|n| self.textures.get(n));

                let samp_idx = usize::from(col0.clamp.0) | (usize::from(col0.clamp.1) << 1);
                ctx11_set_sampler(&self.ctx, 0, self.samplers[samp_idx].as_ptr());
                let srvs = [
                    col0.srv.as_ptr(),
                    nrm.srv.as_ptr(),
                    spc.srv.as_ptr(),
                    lmap.unwrap_or(&self.white).srv.as_ptr(),
                    col2.unwrap_or(&self.white).srv.as_ptr(),
                ];
                ctx11_set_srvs(&self.ctx, &srvs);

                let atest = state.map_or(0, |st| st.alpha_test);
                let pass_mode = crate::render_scene::surface_pass_mode(state, d.is_water);
                globals.surf_params = [
                    d.env_parms[0],
                    d.env_parms[1],
                    d.env_parms[2],
                    if lmap.is_some() { 1.0 } else { 0.0 },
                ];
                globals.surf_extra = [
                    f32::from(atest),
                    pass_mode,
                    if col2.is_some() { 1.0 } else { 0.0 },
                    if d.is_water {
                        1.0
                    } else if d.is_foliage && self.quality.foliage_sway {
                        2.0
                    } else {
                        0.0
                    },
                ];
                ctx11_update_cb(&self.ctx, &self.cb_globals, bytemuck::bytes_of(&globals))?;
                ctx11_draw_indexed(&self.ctx, d.index_count, d.first_index, d.base_vertex as i32);
                draws_submitted += 1;
            }

            if wireframe {
                // Hardware wireframe overlay using `D3D11_FILL_WIREFRAME` + slight depth bias so it
                // works cleanly on maps of any triangle count without an extra edge index buffer.
                let rs = self.get_rs(D3D11_FILL_WIREFRAME, D3D11_CULL_NONE, 1)?;
                let bs = self.get_bs(false, 2, 1, 1)?;
                ctx11_set_rs(&self.ctx, rs);
                ctx11_set_bs(&self.ctx, bs);
                ctx11_set_ds(&self.ctx, self.ds_no_write.as_ptr());
                ctx11_set_layout(&self.ctx, &self.layout_world);
                ctx11_set_vs(&self.ctx, &self.vs_world);
                ctx11_set_ps(&self.ctx, &self.ps_world);
                ctx11_set_topology(&self.ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                let srvs = [
                    self.black.srv.as_ptr(),
                    self.flat_normal.srv.as_ptr(),
                    self.black.srv.as_ptr(),
                    self.white.srv.as_ptr(),
                    self.white.srv.as_ptr(),
                ];
                ctx11_set_srvs(&self.ctx, &srvs);
                let saved_mode = globals.eye_mode[3];
                globals.eye_mode[3] = 8.0; // Albedo mode with black texture = crisp dark wireframe
                globals.surf_extra = [0.0, 0.0, 0.0, 0.0];
                globals.surf_params[3] = 0.0;
                ctx11_update_cb(&self.ctx, &self.cb_globals, bytemuck::bytes_of(&globals))?;
                globals.eye_mode[3] = saved_mode;
                if let Some(scene) = self.scene.as_ref() {
                    ctx11_set_ib(&self.ctx, &scene.ib);
                    for (di, _, _) in &plan {
                        if let Some(d) = scene.draws.get(*di)
                            && d.index_count >= 3
                            && let Some(vb) = scene.vbs.get(d.chunk)
                        {
                            if bound_chunk != Some(d.chunk) {
                                ctx11_set_vb(
                                    &self.ctx,
                                    vb,
                                    std::mem::size_of::<D3dVertex>() as u32,
                                );
                                bound_chunk = Some(d.chunk);
                            }
                            ctx11_draw_indexed(
                                &self.ctx,
                                d.index_count,
                                d.first_index,
                                d.base_vertex as i32,
                            );
                            draws_submitted += 1;
                        }
                    }
                }
            }
        }

        // 3. Reference ground grid (drawn after world geometry: subtle ghost pass + crisp depth-tested pass)
        if !grid_lines.is_empty() {
            let ghost_grid: Vec<D3dLineVertex> = grid_lines
                .iter()
                .map(|v| D3dLineVertex {
                    pos: v.pos,
                    color: [v.color[0], v.color[1], v.color[2], v.color[3] * 0.28],
                })
                .collect();
            draws_submitted += self.draw_unlit11(
                &ghost_grid,
                D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
                true,
                &globals,
            )?;
            draws_submitted += self.draw_unlit11(
                grid_lines,
                D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
                false,
                &globals,
            )?;
        }

        // 4. Live In-Map Particle FX Batches
        if !fx_batches.is_empty() {
            draws_submitted += self.draw_fx11(fx_batches, &mut globals)?;
        }

        // 5. 3D Light Markers
        if !light_tris.is_empty() || !light_lines.is_empty() {
            for ghost in [true, false] {
                if !light_tris.is_empty() {
                    let faded: Vec<D3dLineVertex>;
                    let slice = if ghost {
                        faded = light_tris
                            .iter()
                            .map(|v| D3dLineVertex {
                                pos: v.pos,
                                color: [v.color[0], v.color[1], v.color[2], v.color[3] * 0.22],
                            })
                            .collect();
                        &faded
                    } else {
                        light_tris
                    };
                    draws_submitted += self.draw_unlit11(
                        slice,
                        D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                        ghost,
                        &globals,
                    )?;
                }
                if !light_lines.is_empty() {
                    let faded: Vec<D3dLineVertex>;
                    let slice = if ghost {
                        faded = light_lines
                            .iter()
                            .map(|v| D3dLineVertex {
                                pos: v.pos,
                                color: [v.color[0], v.color[1], v.color[2], v.color[3] * 0.22],
                            })
                            .collect();
                        &faded
                    } else {
                        light_lines
                    };
                    draws_submitted += self.draw_unlit11(
                        slice,
                        D3D11_PRIMITIVE_TOPOLOGY_LINELIST,
                        ghost,
                        &globals,
                    )?;
                }
            }
        }

        self.last_draw_calls = draws_submitted;
        self.last_culled_draws = culled;

        readback_rt_rgba(&self.ctx, rt_tex_ptr, staging_ptr, w, h, &mut self.rgba_frame)?;
        Ok(&self.rgba_frame)
    }

    fn upload_dyn_vb(&mut self, bytes: &[u8]) -> Result<*mut RawCom> {
        let need = bytes.len().max(64);
        let recreate = self.dyn_vb.as_ref().is_none_or(|(_, cap)| *cap < need);
        if recreate {
            let cap = need.next_power_of_two().max(65_536);
            let desc = D3d11BufferDesc {
                byte_width: cap as u32,
                usage: D3D11_USAGE_DYNAMIC,
                bind_flags: D3D11_BIND_VERTEX_BUFFER,
                cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
                ..D3d11BufferDesc::default()
            };
            let mut raw: *mut RawCom = std::ptr::null_mut();
            // SAFETY: `ID3D11Device::CreateBuffer` is slot 3 in `d3d11.h`.
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    *mut RawCom,
                    *const D3d11BufferDesc,
                    *const D3d11SubresourceData,
                    *mut *mut RawCom,
                ) -> i32 = std::mem::transmute(self.dev.slot(3));
                f(self.dev.as_ptr(), &raw const desc, std::ptr::null(), &raw mut raw)
            };
            let buf = ComPtr::from_raw(raw)
                .filter(|_| hr >= 0)
                .with_context(|| format!("D3D11 CreateBuffer dynamic({cap}) failed ({hr:#x})"))?;
            self.dyn_vb = Some((buf, cap));
        }
        let Some((buf, _)) = self.dyn_vb.as_ref() else {
            bail!("missing dynamic VB");
        };
        ctx11_update_cb(&self.ctx, buf, bytes)?;
        Ok(buf.as_ptr())
    }

    fn draw_unlit11(
        &mut self,
        verts: &[D3dLineVertex],
        topology: u32,
        ghost: bool,
        globals: &crate::render_scene::D3dGlobals,
    ) -> Result<usize> {
        if verts.is_empty() {
            return Ok(0);
        }
        let vb_ptr = self.upload_dyn_vb(bytemuck::cast_slice(verts))?;
        let rs = self.get_rs(D3D11_FILL_SOLID, D3D11_CULL_NONE, 0)?;
        let bs = self.get_bs(true, 5, 6, 1)?;
        ctx11_update_cb(&self.ctx, &self.cb_globals, bytemuck::bytes_of(globals))?;
        ctx11_set_rs(&self.ctx, rs);
        ctx11_set_bs(&self.ctx, bs);
        ctx11_set_ds(
            &self.ctx,
            if ghost {
                self.ds_always.as_ptr()
            } else {
                self.ds_no_write.as_ptr()
            },
        );
        ctx11_set_layout(&self.ctx, &self.layout_line);
        ctx11_set_vs(&self.ctx, &self.vs_line);
        ctx11_set_ps(&self.ctx, &self.ps_line);
        ctx11_set_topology(&self.ctx, topology);
        ctx11_set_vb_raw(&self.ctx, vb_ptr, std::mem::size_of::<D3dLineVertex>() as u32);
        ctx11_draw(&self.ctx, verts.len() as u32, 0);
        Ok(1)
    }

    fn draw_fx11(
        &mut self,
        batches: &[FxBatch],
        globals: &mut crate::render_scene::D3dGlobals,
    ) -> Result<usize> {
        let rs = self.get_rs(D3D11_FILL_SOLID, D3D11_CULL_NONE, 0)?;
        ctx11_set_rs(&self.ctx, rs);
        ctx11_set_ds(&self.ctx, self.ds_no_write.as_ptr());
        ctx11_set_layout(&self.ctx, &self.layout_world);
        ctx11_set_vs(&self.ctx, &self.vs_fx);
        ctx11_set_ps(&self.ctx, &self.ps_fx);
        ctx11_set_topology(&self.ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

        let mut draws = 0usize;
        let mut verts: Vec<D3dVertex> = Vec::new();
        for b in batches {
            if b.vertices.len() < 3 {
                continue;
            }
            let st = b.state;
            let (src, dst, op) = st
                .filter(|s| s.blended())
                .map_or((5u8, 6u8, 1u8), |s| (s.src, s.dst, s.op));
            let bs = self.get_bs(true, src, dst, op)?;
            ctx11_set_bs(&self.ctx, bs);

            let tex_name = b
                .texture
                .as_ref()
                .map(|t| t.to_ascii_lowercase())
                .filter(|t| self.textures.contains_key(t));
            let (srv_ptr, clamp) = {
                let tex = tex_name
                    .as_ref()
                    .and_then(|k| self.textures.get(k))
                    .or_else(|| self.textures.get(SOFT_SPOT))
                    .unwrap_or(&self.white);
                (tex.srv.as_ptr(), tex.clamp)
            };
            let samp_idx = usize::from(clamp.0) | (usize::from(clamp.1) << 1);
            ctx11_set_sampler(&self.ctx, 0, self.samplers[samp_idx].as_ptr());
            ctx11_set_srvs(&self.ctx, &[srv_ptr]);

            globals.surf_extra = [0.0, if src == 2 { 1.0 } else { 0.0 }, 0.0, 0.0];
            ctx11_update_cb(&self.ctx, &self.cb_globals, bytemuck::bytes_of(globals))?;

            verts.clear();
            verts.extend(b.vertices.iter().map(|v| D3dVertex {
                pos: v.pos,
                normal: [0.0, 0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv: v.uv,
                lmap_uv: v.uv,
                color: v.color,
                layer: [0, 255, 255, 255],
            }));
            if tex_name.is_none() {
                normalize_soft_spot_uvs(&mut verts);
            }
            let vb_ptr = self.upload_dyn_vb(bytemuck::cast_slice(&verts))?;
            ctx11_set_vb_raw(&self.ctx, vb_ptr, std::mem::size_of::<D3dVertex>() as u32);
            ctx11_draw(&self.ctx, verts.len() as u32, 0);
            draws += 1;
        }
        Ok(draws)
    }

    fn get_rs(&mut self, fill: u32, cull: u32, polyoffset_level: u8) -> Result<*mut RawCom> {
        let key = (fill, cull, polyoffset_level);
        if let Some(s) = self.rs_cache.get(&key) {
            return Ok(s.as_ptr());
        }
        // Positive depth bias pushes decals & wireframe closer to the camera in Reversed-Z.
        let (bias, slope) = match polyoffset_level {
            1 => (2, 1.0f32),
            2 => (5, 2.0f32),
            3 => (10, 4.0f32),
            _ => (0, 0.0f32),
        };
        let desc = D3d11RasterizerDesc {
            fill_mode: fill,
            cull_mode: cull,
            front_counter_clockwise: 0, // Clockwise = front face in CoD fastfiles!
            depth_bias: bias,
            depth_bias_clamp: 0.0,
            slope_scaled_depth_bias: slope,
            depth_clip_enable: 1,
            scissor_enable: 0,
            multisample_enable: 0,
            antialiased_line_enable: 0,
        };
        let mut raw: *mut RawCom = std::ptr::null_mut();
        // SAFETY: `ID3D11Device::CreateRasterizerState` is slot 22 in `d3d11.h`.
        let hr = unsafe {
            let f: unsafe extern "system" fn(
                *mut RawCom,
                *const D3d11RasterizerDesc,
                *mut *mut RawCom,
            ) -> i32 = std::mem::transmute(self.dev.slot(22));
            f(self.dev.as_ptr(), &raw const desc, &raw mut raw)
        };
        let st = ComPtr::from_raw(raw)
            .filter(|_| hr >= 0)
            .with_context(|| format!("D3D11 CreateRasterizerState failed ({hr:#x})"))?;
        let ptr = st.as_ptr();
        self.rs_cache.insert(key, st);
        Ok(ptr)
    }

    fn get_bs(&mut self, enable: bool, src: u8, dst: u8, op: u8) -> Result<*mut RawCom> {
        let key = (enable, src, dst, op);
        if let Some(s) = self.bs_cache.get(&key) {
            return Ok(s.as_ptr());
        }
        // D3D11_BLEND numbers match D3D9_BLEND (`1..=10`), except DESTCOLOR=9, INVDESTCOLOR=10 map identically!
        let mut rt0 = D3d11RenderTargetBlendDesc {
            blend_enable: i32::from(enable),
            src_blend: u32::from(src.clamp(1, 10)),
            dest_blend: u32::from(dst.clamp(1, 10)),
            blend_op: u32::from(op.clamp(1, 5)),
            src_blend_alpha: 2,
            dest_blend_alpha: 1,
            blend_op_alpha: 1,
            render_target_write_mask: 0x7, // RGB only so output viewport alpha remains 1.0!
        };
        if !enable {
            rt0.src_blend = 2;
            rt0.dest_blend = 1;
            rt0.blend_op = 1;
        }
        let mut rts = [D3d11RenderTargetBlendDesc::default(); 8];
        rts[0] = rt0;
        let desc = D3d11BlendDesc {
            alpha_to_coverage_enable: 0,
            independent_blend_enable: 0,
            render_target: rts,
        };
        let mut raw: *mut RawCom = std::ptr::null_mut();
        // SAFETY: `ID3D11Device::CreateBlendState` is slot 20 in `d3d11.h`.
        let hr = unsafe {
            let f: unsafe extern "system" fn(
                *mut RawCom,
                *const D3d11BlendDesc,
                *mut *mut RawCom,
            ) -> i32 = std::mem::transmute(self.dev.slot(20));
            f(self.dev.as_ptr(), &raw const desc, &raw mut raw)
        };
        let st = ComPtr::from_raw(raw)
            .filter(|_| hr >= 0)
            .with_context(|| format!("D3D11 CreateBlendState failed ({hr:#x})"))?;
        let ptr = st.as_ptr();
        self.bs_cache.insert(key, st);
        Ok(ptr)
    }

    fn ensure_target(&mut self, size: (u32, u32)) -> Result<()> {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        self.target = None;
        let rt_desc = D3d11Texture2dDesc {
            width: size.0,
            height: size.1,
            mip_levels: 1,
            array_size: 1,
            format: DXGI_FORMAT_R8G8B8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage: D3D11_USAGE_DEFAULT,
            bind_flags: D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let rt_tex = dev11_create_tex2d(&self.dev, &rt_desc, std::ptr::null())?;
        let rtv = dev11_create_rtv(&self.dev, &rt_tex)?;

        let ds_desc = D3d11Texture2dDesc {
            format: DXGI_FORMAT_D32_FLOAT,
            bind_flags: D3D11_BIND_DEPTH_STENCIL,
            ..rt_desc
        };
        let ds_tex = dev11_create_tex2d(&self.dev, &ds_desc, std::ptr::null())?;
        let dsv = dev11_create_dsv(&self.dev, &ds_tex)?;

        let st_desc = D3d11Texture2dDesc {
            usage: D3D11_USAGE_STAGING,
            bind_flags: 0,
            cpu_access_flags: D3D11_CPU_ACCESS_READ,
            ..rt_desc
        };
        let staging = dev11_create_tex2d(&self.dev, &st_desc, std::ptr::null())?;
        self.target = Some(D3d11Target {
            rt_tex,
            rtv,
            dsv,
            staging,
            size,
        });
        Ok(())
    }
}

const fn ied(
    semantic: &'static [u8],
    index: u32,
    format: u32,
    offset: u32,
) -> D3d11InputElementDesc {
    D3d11InputElementDesc {
        semantic_name: semantic.as_ptr(),
        semantic_index: index,
        format,
        input_slot: 0,
        aligned_byte_offset: offset,
        input_slot_class: 0,
        instance_data_step_rate: 0,
    }
}

// ---- Low-level D3D11 / DXVK COM FFI helpers (vtable indices verified against SDK `d3d11.h`) ----------

fn create_d3d11_device(lib: &libloading::Library) -> Result<(ComPtr, ComPtr)> {
    // SAFETY: `D3D11CreateDevice` follows the standard Direct3D 11 C entrypoint signature.
    let create_fn = unsafe {
        lib.get::<unsafe extern "system" fn(
            *mut c_void,
            u32,
            *mut c_void,
            u32,
            *const u32,
            u32,
            u32,
            *mut *mut RawCom,
            *mut u32,
            *mut *mut RawCom,
        ) -> i32>(b"D3D11CreateDevice\0")
            .context("D3D11CreateDevice symbol not found")?
    };
    let levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut raw_dev: *mut RawCom = std::ptr::null_mut();
        let mut raw_ctx: *mut RawCom = std::ptr::null_mut();
        let mut chosen = 0u32;
        // SAFETY: Passing valid feature-level array and out-pointers.
        let hr = unsafe {
            create_fn(
                std::ptr::null_mut(),
                driver,
                std::ptr::null_mut(),
                0,
                levels.as_ptr(),
                levels.len() as u32,
                D3D11_SDK_VERSION,
                &raw mut raw_dev,
                &raw mut chosen,
                &raw mut raw_ctx,
            )
        };
        if hr >= 0
            && let (Some(dev), Some(ctx)) = (ComPtr::from_raw(raw_dev), ComPtr::from_raw(raw_ctx))
        {
            return Ok((dev, ctx));
        }
    }
    bail!("D3D11CreateDevice failed")
}

fn dev11_create_cb(dev: &ComPtr, byte_width: u32) -> Result<ComPtr> {
    let desc = D3d11BufferDesc {
        byte_width: byte_width.next_multiple_of(16),
        usage: D3D11_USAGE_DYNAMIC,
        bind_flags: D3D11_BIND_CONSTANT_BUFFER,
        cpu_access_flags: D3D11_CPU_ACCESS_WRITE,
        ..D3d11BufferDesc::default()
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateBuffer` is slot 3 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11BufferDesc,
            *const D3d11SubresourceData,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(3));
        f(dev.as_ptr(), &raw const desc, std::ptr::null(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateBuffer(cb) failed ({hr:#x})"))
}

fn dev11_create_immutable_buf(dev: &ComPtr, bind_flags: u32, data: &[u8]) -> Result<ComPtr> {
    let padded;
    let slice = if data.is_empty() {
        padded = [0u8; 16];
        &padded[..]
    } else {
        data
    };
    let desc = D3d11BufferDesc {
        byte_width: slice.len() as u32,
        usage: D3D11_USAGE_IMMUTABLE,
        bind_flags,
        ..D3d11BufferDesc::default()
    };
    let init = D3d11SubresourceData {
        sys_mem: slice.as_ptr().cast::<c_void>(),
        sys_mem_pitch: 0,
        sys_mem_slice_pitch: 0,
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateBuffer` is slot 3 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11BufferDesc,
            *const D3d11SubresourceData,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(3));
        f(dev.as_ptr(), &raw const desc, &raw const init, &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateBuffer failed ({hr:#x})"))
}

fn dev11_create_tex2d(
    dev: &ComPtr,
    desc: &D3d11Texture2dDesc,
    init: *const D3d11SubresourceData,
) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateTexture2D` is slot 5 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11Texture2dDesc,
            *const D3d11SubresourceData,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(5));
        f(dev.as_ptr(), desc, init, &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateTexture2D failed ({hr:#x})"))
}

fn dev11_create_srv(dev: &ComPtr, tex: &ComPtr) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateShaderResourceView` is slot 7 in `d3d11.h` (null desc = full mip chain).
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *mut RawCom,
            *const c_void,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(7));
        f(dev.as_ptr(), tex.as_ptr(), std::ptr::null(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateShaderResourceView failed ({hr:#x})"))
}

fn dev11_create_rtv(dev: &ComPtr, tex: &ComPtr) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateRenderTargetView` is slot 9 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *mut RawCom,
            *const c_void,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(9));
        f(dev.as_ptr(), tex.as_ptr(), std::ptr::null(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateRenderTargetView failed ({hr:#x})"))
}

fn dev11_create_dsv(dev: &ComPtr, tex: &ComPtr) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateDepthStencilView` is slot 10 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *mut RawCom,
            *const c_void,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(10));
        f(dev.as_ptr(), tex.as_ptr(), std::ptr::null(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateDepthStencilView failed ({hr:#x})"))
}

fn dev11_create_layout(
    dev: &ComPtr,
    elems: &[D3d11InputElementDesc],
    vs_bc: &[u8],
) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateInputLayout` is slot 11 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11InputElementDesc,
            u32,
            *const c_void,
            usize,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(11));
        f(
            dev.as_ptr(),
            elems.as_ptr(),
            elems.len() as u32,
            vs_bc.as_ptr().cast::<c_void>(),
            vs_bc.len(),
            &raw mut raw,
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateInputLayout failed ({hr:#x})"))
}

fn dev11_create_vs(dev: &ComPtr, bc: &[u8]) -> Result<ComPtr> {
    if bc.len() < 32 || &bc[..4] != b"DXBC" {
        bail!("not a DXBC vertex shader container");
    }
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateVertexShader` is slot 12 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(12));
        f(
            dev.as_ptr(),
            bc.as_ptr().cast::<c_void>(),
            bc.len(),
            std::ptr::null_mut(),
            &raw mut raw,
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateVertexShader failed ({hr:#x})"))
}

fn dev11_create_ps(dev: &ComPtr, bc: &[u8]) -> Result<ComPtr> {
    if bc.len() < 32 || &bc[..4] != b"DXBC" {
        bail!("not a DXBC pixel shader container");
    }
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreatePixelShader` is slot 15 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(15));
        f(
            dev.as_ptr(),
            bc.as_ptr().cast::<c_void>(),
            bc.len(),
            std::ptr::null_mut(),
            &raw mut raw,
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreatePixelShader failed ({hr:#x})"))
}

fn dev11_create_ds_state(
    dev: &ComPtr,
    depth_enable: bool,
    depth_write: bool,
    depth_func: u32,
) -> Result<ComPtr> {
    let op = D3d11DepthStencilOpDesc {
        stencil_fail_op: 1,
        stencil_depth_fail_op: 1,
        stencil_pass_op: 1,
        stencil_func: D3D11_COMPARISON_ALWAYS,
    };
    let desc = D3d11DepthStencilDesc {
        depth_enable: i32::from(depth_enable),
        depth_write_mask: u32::from(depth_write),
        depth_func,
        stencil_enable: 0,
        stencil_read_mask: 0xFF,
        stencil_write_mask: 0xFF,
        front_face: op,
        back_face: op,
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateDepthStencilState` is slot 21 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11DepthStencilDesc,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(21));
        f(dev.as_ptr(), &raw const desc, &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateDepthStencilState failed ({hr:#x})"))
}

fn dev11_create_sampler(
    dev: &ComPtr,
    clamp_u: bool,
    clamp_v: bool,
    picmip: u8,
    mip_lod_bias: f32,
    max_anisotropy: u32,
) -> Result<ComPtr> {
    let aniso = max_anisotropy.clamp(1, 16);
    let desc = D3d11SamplerDesc {
        filter: if aniso > 1 {
            D3D11_FILTER_ANISOTROPIC
        } else {
            D3D11_FILTER_MIN_MAG_MIP_LINEAR
        },
        address_u: if clamp_u {
            D3D11_TEXTURE_ADDRESS_CLAMP
        } else {
            D3D11_TEXTURE_ADDRESS_WRAP
        },
        address_v: if clamp_v {
            D3D11_TEXTURE_ADDRESS_CLAMP
        } else {
            D3D11_TEXTURE_ADDRESS_WRAP
        },
        address_w: D3D11_TEXTURE_ADDRESS_WRAP,
        mip_lod_bias: mip_lod_bias.clamp(-2.0, 4.0),
        max_anisotropy: aniso,
        comparison_func: D3D11_COMPARISON_ALWAYS,
        border_color: [0.0; 4],
        min_lod: f32::from(picmip.min(6)),
        max_lod: 3.402_823_5e38,
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `ID3D11Device::CreateSamplerState` is slot 23 in `d3d11.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3d11SamplerDesc,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(23));
        f(dev.as_ptr(), &raw const desc, &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D11 CreateSamplerState failed ({hr:#x})"))
}

fn create_solid_tex11(dev: &ComPtr, rgba: [u8; 4]) -> Result<D3d11Tex> {
    create_d3d11_texture(
        dev,
        &TexImage {
            mips: vec![MipLevel {
                width: 1,
                height: 1,
                rgba: rgba.to_vec(),
            }],
            clamp_u: false,
            clamp_v: false,
        },
    )
}

fn create_d3d11_texture(dev: &ComPtr, img: &TexImage) -> Result<D3d11Tex> {
    let Some(top) = img.mips.first() else {
        bail!("empty TexImage");
    };
    let mut subs = Vec::with_capacity(img.mips.len());
    let mut bytes = 0u64;
    for m in &img.mips {
        bytes = bytes.saturating_add(m.rgba.len() as u64);
        subs.push(D3d11SubresourceData {
            sys_mem: m.rgba.as_ptr().cast::<c_void>(),
            sys_mem_pitch: m.width * 4,
            sys_mem_slice_pitch: 0,
        });
    }
    let desc = D3d11Texture2dDesc {
        width: top.width.max(1),
        height: top.height.max(1),
        mip_levels: img.mips.len() as u32,
        array_size: 1,
        format: DXGI_FORMAT_R8G8B8A8_UNORM,
        sample_count: 1,
        sample_quality: 0,
        usage: D3D11_USAGE_IMMUTABLE,
        bind_flags: D3D11_BIND_SHADER_RESOURCE,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let tex = dev11_create_tex2d(dev, &desc, subs.as_ptr())?;
    let srv = dev11_create_srv(dev, &tex)?;
    Ok(D3d11Tex {
        srv,
        clamp: (img.clamp_u, img.clamp_v),
        bytes,
    })
}

fn ctx11_update_cb(ctx: &ComPtr, buf: &ComPtr, data: &[u8]) -> Result<()> {
    let mut mapped = D3d11MappedSubresource::default();
    // SAFETY: `ID3D11DeviceContext::Map` is slot 14 in `d3d11.h`.
    let hr = unsafe {
        let map_fn: unsafe extern "system" fn(
            *mut RawCom,
            *mut RawCom,
            u32,
            u32,
            u32,
            *mut D3d11MappedSubresource,
        ) -> i32 = std::mem::transmute(ctx.slot(14));
        map_fn(
            ctx.as_ptr(),
            buf.as_ptr(),
            0,
            D3D11_MAP_WRITE_DISCARD,
            0,
            &raw mut mapped,
        )
    };
    if hr < 0 || mapped.data.is_null() {
        bail!("D3D11 Map(WRITE_DISCARD) failed ({hr:#x})");
    }
    // SAFETY: `mapped.data` holds at least `data.len()` writable bytes; `Unmap` is slot 15.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.data, data.len());
        let unmap_fn: unsafe extern "system" fn(*mut RawCom, *mut RawCom, u32) =
            std::mem::transmute(ctx.slot(15));
        unmap_fn(ctx.as_ptr(), buf.as_ptr(), 0);
    }
    Ok(())
}

fn ctx11_bind_cb(ctx: &ComPtr, cb: &ComPtr) {
    let ptr = cb.as_ptr();
    // SAFETY: `VSSetConstantBuffers` is slot 7, `PSSetConstantBuffers` is slot 16 in `d3d11.h`.
    unsafe {
        let vs_cb: unsafe extern "system" fn(*mut RawCom, u32, u32, *const *mut RawCom) =
            std::mem::transmute(ctx.slot(7));
        let ps_cb: unsafe extern "system" fn(*mut RawCom, u32, u32, *const *mut RawCom) =
            std::mem::transmute(ctx.slot(16));
        vs_cb(ctx.as_ptr(), 0, 1, &raw const ptr);
        ps_cb(ctx.as_ptr(), 0, 1, &raw const ptr);
    }
}

fn ctx11_set_rt(ctx: &ComPtr, rtv: *mut RawCom, dsv: *mut RawCom) {
    // SAFETY: `OMSetRenderTargets` is slot 33 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *const *mut RawCom, *mut RawCom) =
            std::mem::transmute(ctx.slot(33));
        f(ctx.as_ptr(), 1, &raw const rtv, dsv);
    }
}

fn ctx11_set_viewport(ctx: &ComPtr, w: f32, h: f32) {
    let vp = D3d11Viewport {
        top_left_x: 0.0,
        top_left_y: 0.0,
        width: w,
        height: h,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    // SAFETY: `RSSetViewports` is slot 44 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *const D3d11Viewport) =
            std::mem::transmute(ctx.slot(44));
        f(ctx.as_ptr(), 1, &raw const vp);
    }
}

fn ctx11_clear(ctx: &ComPtr, rtv: *mut RawCom, dsv: *mut RawCom, rgba: &[f32; 4]) {
    // SAFETY: `ClearRenderTargetView` is slot 50; `ClearDepthStencilView` is slot 53 in `d3d11.h`.
    unsafe {
        let clear_rt: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *const f32) =
            std::mem::transmute(ctx.slot(50));
        let clear_ds: unsafe extern "system" fn(*mut RawCom, *mut RawCom, u32, f32, u8) =
            std::mem::transmute(ctx.slot(53));
        clear_rt(ctx.as_ptr(), rtv, rgba.as_ptr());
        clear_ds(ctx.as_ptr(), dsv, 0x1, 0.0, 0);
    }
}

fn ctx11_set_layout(ctx: &ComPtr, layout: &ComPtr) {
    // SAFETY: `IASetInputLayout` is slot 17 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) =
            std::mem::transmute(ctx.slot(17));
        f(ctx.as_ptr(), layout.as_ptr());
    }
}

fn ctx11_set_topology(ctx: &ComPtr, topo: u32) {
    // SAFETY: `IASetPrimitiveTopology` is slot 24 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32) = std::mem::transmute(ctx.slot(24));
        f(ctx.as_ptr(), topo);
    }
}

fn ctx11_set_vb(ctx: &ComPtr, vb: &ComPtr, stride: u32) {
    ctx11_set_vb_raw(ctx, vb.as_ptr(), stride);
}

fn ctx11_set_vb_raw(ctx: &ComPtr, vb: *mut RawCom, stride: u32) {
    let offset = 0u32;
    // SAFETY: `IASetVertexBuffers` is slot 18 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            *const *mut RawCom,
            *const u32,
            *const u32,
        ) = std::mem::transmute(ctx.slot(18));
        f(ctx.as_ptr(), 0, 1, &raw const vb, &raw const stride, &raw const offset);
    }
}

fn ctx11_set_ib(ctx: &ComPtr, ib: &ComPtr) {
    // SAFETY: `IASetIndexBuffer` is slot 19 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, u32, u32) =
            std::mem::transmute(ctx.slot(19));
        f(ctx.as_ptr(), ib.as_ptr(), DXGI_FORMAT_R32_UINT, 0);
    }
}

fn ctx11_set_vs(ctx: &ComPtr, vs: &ComPtr) {
    // SAFETY: `VSSetShader` is slot 11 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *const c_void, u32) =
            std::mem::transmute(ctx.slot(11));
        f(ctx.as_ptr(), vs.as_ptr(), std::ptr::null(), 0);
    }
}

fn ctx11_set_ps(ctx: &ComPtr, ps: &ComPtr) {
    // SAFETY: `PSSetShader` is slot 9 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *const c_void, u32) =
            std::mem::transmute(ctx.slot(9));
        f(ctx.as_ptr(), ps.as_ptr(), std::ptr::null(), 0);
    }
}

fn ctx11_set_srvs(ctx: &ComPtr, srvs: &[*mut RawCom]) {
    // SAFETY: `PSSetShaderResources` is slot 8 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, *const *mut RawCom) =
            std::mem::transmute(ctx.slot(8));
        f(ctx.as_ptr(), 0, srvs.len() as u32, srvs.as_ptr());
    }
}

fn ctx11_set_sampler(ctx: &ComPtr, slot: u32, samp: *mut RawCom) {
    // SAFETY: `PSSetSamplers` is slot 10 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, *const *mut RawCom) =
            std::mem::transmute(ctx.slot(10));
        f(ctx.as_ptr(), slot, 1, &raw const samp);
    }
}

fn ctx11_set_rs(ctx: &ComPtr, rs: *mut RawCom) {
    // SAFETY: `RSSetState` is slot 43 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) =
            std::mem::transmute(ctx.slot(43));
        f(ctx.as_ptr(), rs);
    }
}

fn ctx11_set_bs(ctx: &ComPtr, bs: *mut RawCom) {
    let factor = [1.0f32; 4];
    // SAFETY: `OMSetBlendState` is slot 35 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *const f32, u32) =
            std::mem::transmute(ctx.slot(35));
        f(ctx.as_ptr(), bs, factor.as_ptr(), 0xFFFF_FFFF);
    }
}

fn ctx11_set_ds(ctx: &ComPtr, ds: *mut RawCom) {
    // SAFETY: `OMSetDepthStencilState` is slot 36 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, u32) =
            std::mem::transmute(ctx.slot(36));
        f(ctx.as_ptr(), ds, 0);
    }
}

fn ctx11_draw(ctx: &ComPtr, vertex_count: u32, start_vertex: u32) {
    // SAFETY: `Draw` is slot 13 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32) =
            std::mem::transmute(ctx.slot(13));
        f(ctx.as_ptr(), vertex_count, start_vertex);
    }
}

fn ctx11_draw_indexed(ctx: &ComPtr, index_count: u32, start_index: u32, base_vertex: i32) {
    // SAFETY: `DrawIndexed` is slot 12 in `d3d11.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, i32) =
            std::mem::transmute(ctx.slot(12));
        f(ctx.as_ptr(), index_count, start_index, base_vertex);
    }
}

fn readback_rt_rgba(
    ctx: &ComPtr,
    rt_tex: *mut RawCom,
    staging: *mut RawCom,
    w: u32,
    h: u32,
    out: &mut Vec<u8>,
) -> Result<()> {
    // SAFETY: `CopyResource` is slot 47 in `d3d11.h`.
    unsafe {
        let copy_fn: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *mut RawCom) =
            std::mem::transmute(ctx.slot(47));
        copy_fn(ctx.as_ptr(), staging, rt_tex);
    }
    let mut mapped = D3d11MappedSubresource::default();
    // SAFETY: `Map` is slot 14 in `d3d11.h`.
    let hr = unsafe {
        let map_fn: unsafe extern "system" fn(
            *mut RawCom,
            *mut RawCom,
            u32,
            u32,
            u32,
            *mut D3d11MappedSubresource,
        ) -> i32 = std::mem::transmute(ctx.slot(14));
        map_fn(ctx.as_ptr(), staging, 0, D3D11_MAP_READ, 0, &raw mut mapped)
    };
    if hr < 0 || mapped.data.is_null() {
        bail!("D3D11 staging Map(READ) failed ({hr:#x})");
    }
    let row_bytes = (w as usize) * 4;
    let total = row_bytes * (h as usize);
    out.resize(total, 0);
    let pitch = mapped.row_pitch as usize;
    if pitch == row_bytes {
        // SAFETY: Contiguous tightly-packed RGBA8 staging buffer of `total` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(mapped.data, out.as_mut_ptr(), total);
        }
    } else {
        for y in 0..h as usize {
            if let Some(dst_row) = out.get_mut(y * row_bytes..(y + 1) * row_bytes) {
                // SAFETY: Row `y` starts at `y * pitch` and contains `row_bytes` readable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        mapped.data.add(y * pitch),
                        dst_row.as_mut_ptr(),
                        row_bytes,
                    );
                }
            }
        }
    }
    // SAFETY: `Unmap` is slot 15 in `d3d11.h`.
    unsafe {
        let unmap_fn: unsafe extern "system" fn(*mut RawCom, *mut RawCom, u32) =
            std::mem::transmute(ctx.slot(15));
        unmap_fn(ctx.as_ptr(), staging, 0);
    }
    Ok(())
}
