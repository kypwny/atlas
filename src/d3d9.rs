//! Native Direct3D 9 (`d3d9.dll` on Windows) and DXVK Native (`libdxvk_d3d9.so` -> Vulkan on Linux)
//! hardware game-client renderer.
//!
//! Dynamically loads `Direct3DCreate9Ex` / `Direct3DCreate9` via [`libloading`] using portable
//! `#[repr(C)]` `extern "system"` COM vtables (`stdcall`/Win64 on Windows, System V C++ vtable ABI
//! matching `dxvk-native` on Linux). Executes SM3.0 (`vs_3_0` / `ps_3_0`) shaders, native hardware
//! `GfxStateBits` alpha-test/blend/cull/depth-bias render states, baked lightmaps, multi-layer
//! terrain blending, animated water, analytical omni/spot/hero lights, and live particle FX.

#![allow(unsafe_code)]

use crate::modeltex::{MipLevel, TexImage};
use crate::render_scene::{
    D3dGlobals, D3dLineVertex, D3dSurfaceDraw, D3dVertex, PreparedD3dScene, WorldSceneExtras,
    mat4_for_hlsl_row_mul, populate_dynamic_lights,
};
use crate::viewer::{Atmosphere, Camera, Cull, Frustum, FxBatch, Shading};
use anyhow::{Context, Result, bail};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;

const D3D_SDK_VERSION: u32 = 32;
const D3DADAPTER_DEFAULT: u32 = 0;
const D3DDEVTYPE_HAL: u32 = 1;
const D3DCREATE_FPU_PRESERVE: u32 = 0x0000_0002;
const D3DCREATE_MULTITHREADED: u32 = 0x0000_0004;
const D3DCREATE_SOFTWARE_VERTEXPROCESSING: u32 = 0x0000_0020;
const D3DCREATE_HARDWARE_VERTEXPROCESSING: u32 = 0x0000_0040;
const D3DCREATE_NOWINDOWCHANGES: u32 = 0x0000_0800;

const D3DSWAPEFFECT_DISCARD: u32 = 1;
const D3DFMT_A8R8G8B8: u32 = 21;
const D3DFMT_D24S8: u32 = 75;
const D3DFMT_INDEX32: u32 = 102;
const D3DPOOL_DEFAULT: u32 = 0;
const D3DPOOL_MANAGED: u32 = 1;
const D3DPOOL_SYSTEMMEM: u32 = 2;
const D3DUSAGE_WRITEONLY: u32 = 0x0000_0008;
const D3DUSAGE_DYNAMIC: u32 = 0x0000_0200;
const D3DLOCK_READONLY: u32 = 0x0000_0010;
const D3DLOCK_DISCARD: u32 = 0x0000_2000;

const D3DCLEAR_TARGET: u32 = 0x1;
const D3DCLEAR_ZBUFFER: u32 = 0x2;
const D3DPT_LINELIST: u32 = 2;
const D3DPT_TRIANGLELIST: u32 = 4;

// D3DRENDERSTATETYPE constants
const D3DRS_ZENABLE: u32 = 7;
const D3DRS_FILLMODE: u32 = 8;
const D3DRS_ZWRITEENABLE: u32 = 14;
const D3DRS_ALPHATESTENABLE: u32 = 15;
const D3DRS_SRCBLEND: u32 = 19;
const D3DRS_DESTBLEND: u32 = 20;
const D3DRS_CULLMODE: u32 = 22;
const D3DRS_ZFUNC: u32 = 23;
const D3DRS_ALPHAREF: u32 = 24;
const D3DRS_ALPHAFUNC: u32 = 25;
const D3DRS_ALPHABLENDENABLE: u32 = 27;
const D3DRS_COLORWRITEENABLE: u32 = 168;
const D3DRS_BLENDOP: u32 = 171;
const D3DRS_SLOPESCALEDEPTHBIAS: u32 = 175;
const D3DRS_DEPTHBIAS: u32 = 195;

const D3DFILL_SOLID: u32 = 3;
const D3DCULL_NONE: u32 = 1;
const D3DCULL_CW: u32 = 2;
const D3DCULL_CCW: u32 = 3;
const D3DCMP_LESS: u32 = 2;
const D3DCMP_LESSEQUAL: u32 = 4;
const D3DCMP_GREATER: u32 = 5;
const D3DCMP_GREATEREQUAL: u32 = 7;
const D3DCMP_ALWAYS: u32 = 8;

// D3DSAMPLERSTATETYPE constants
const D3DSAMP_ADDRESSU: u32 = 1;
const D3DSAMP_ADDRESSV: u32 = 2;
const D3DSAMP_MAGFILTER: u32 = 5;
const D3DSAMP_MINFILTER: u32 = 6;
const D3DSAMP_MIPFILTER: u32 = 7;
const D3DSAMP_MAXANISOTROPY: u32 = 10;
const D3DTADDRESS_WRAP: u32 = 1;
const D3DTADDRESS_CLAMP: u32 = 3;
const D3DTEXF_LINEAR: u32 = 2;
const D3DTEXF_ANISOTROPIC: u32 = 3;

const SOFT_SPOT: &str = "\0soft_spot";

static VS_WORLD_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_vs_world.fxc");
static PS_WORLD_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_ps_world.fxc");
static VS_SKY_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_vs_sky.fxc");
static PS_SKY_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_ps_sky.fxc");
static VS_FX_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_vs_fx.fxc");
static PS_FX_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_ps_fx.fxc");
static VS_LINE_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_vs_line.fxc");
static PS_LINE_DX9: &[u8] = include_bytes!("../assets/shaders/d3d9_ps_line.fxc");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3dPresentParameters {
    back_buffer_width: u32,
    back_buffer_height: u32,
    back_buffer_format: u32,
    back_buffer_count: u32,
    multi_sample_type: u32,
    multi_sample_quality: u32,
    swap_effect: u32,
    device_window: *mut c_void,
    windowed: i32,
    enable_auto_depth_stencil: i32,
    auto_depth_stencil_format: u32,
    flags: u32,
    full_screen_refresh_rate_in_hz: u32,
    presentation_interval: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3dViewport9 {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    min_z: f32,
    max_z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct D3dLockedRect {
    pitch: i32,
    bits: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D3dVertexElement9 {
    stream: u16,
    offset: u16,
    ty: u8,
    method: u8,
    usage: u8,
    usage_index: u8,
}

const fn vtx_elem(offset: u16, ty: u8, usage: u8, usage_index: u8) -> D3dVertexElement9 {
    D3dVertexElement9 {
        stream: 0,
        offset,
        ty,
        method: 0,
        usage,
        usage_index,
    }
}

const VTX_END: D3dVertexElement9 = D3dVertexElement9 {
    stream: 0xFF,
    offset: 0,
    ty: 17, // D3DDECLTYPE_UNUSED
    method: 0,
    usage: 0,
    usage_index: 0,
};

/// Minimal COM object wrapper with a vtable pointer at offset 0.
#[repr(C)]
struct RawCom {
    vtbl: *const *const c_void,
}

struct ComPtr {
    ptr: NonNull<RawCom>,
}

impl ComPtr {
    fn from_raw(raw: *mut RawCom) -> Option<Self> {
        NonNull::new(raw).map(|ptr| Self { ptr })
    }

    fn as_ptr(&self) -> *mut RawCom {
        self.ptr.as_ptr()
    }

    /// Reads function pointer at `index` from this COM interface's vtable.
    unsafe fn slot(&self, index: usize) -> *const c_void {
        // SAFETY: Valid COM interfaces hold a non-null vtable pointer at offset 0 with `index` within interface bounds.
        unsafe { *((*self.ptr.as_ptr()).vtbl.add(index)) }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        // SAFETY: Slot 2 on every `IUnknown`-derived COM interface is `Release(this) -> ULONG`.
        unsafe {
            let release: unsafe extern "system" fn(*mut RawCom) -> u32 =
                std::mem::transmute(self.slot(2));
            release(self.ptr.as_ptr());
        }
    }
}

struct D3d9Tex {
    tex: ComPtr,
    clamp: (bool, bool),
    bytes: u64,
}

struct D3d9Scene {
    vbs: Vec<ComPtr>,
    ib: ComPtr,
    edge_ib: ComPtr,
    draws: Vec<D3dSurfaceDraw>,
    _retail_shaders: Vec<Option<(ComPtr, ComPtr)>>,
}

struct D3d9Target {
    rt: ComPtr,
    depth: ComPtr,
    sysmem: ComPtr,
    size: (u32, u32),
}

/// Native Direct3D 9 / DXVK hardware renderer.
///
/// Field order is strictly COM teardown order (Rust drops fields top-to-bottom):
/// child targets, buffers, textures, shaders, and vertex declarations drop first,
/// followed by `dev` (`IDirect3DDevice9`), `_d3d` (`IDirect3D9`), and finally `_lib`
/// (`d3d9.dll` / `libdxvk_d3d9.so`) so no `IUnknown::Release` ever touches an unmapped module.
pub struct D3d9Renderer {
    target: Option<D3d9Target>,
    scene: Option<D3d9Scene>,
    textures: HashMap<String, D3d9Tex>,
    white: D3d9Tex,
    flat_normal: D3d9Tex,
    black: D3d9Tex,
    sky_vb: ComPtr,
    vs_world: ComPtr,
    ps_world: ComPtr,
    vs_sky: ComPtr,
    ps_sky: ComPtr,
    vs_fx: ComPtr,
    ps_fx: ComPtr,
    vs_line: ComPtr,
    ps_line: ComPtr,
    decl_world: ComPtr,
    decl_sky: ComPtr,
    decl_line: ComPtr,
    dev: ComPtr,
    _d3d: ComPtr,
    _lib: libloading::Library,
    is_ex: bool,
    driver_label: &'static str,
    tex_bytes: u64,
    bgra_frame: Vec<u8>,
    start_time: std::time::Instant,
    pub last_draw_calls: usize,
    pub last_culled_draws: usize,
    pub retail_compiled_count: usize,
}

// SAFETY: The underlying `IDirect3DDevice9` is created with `D3DCREATE_MULTITHREADED` and only accessed via `&mut self` / `&self` on the UI/render owner.
unsafe impl Send for D3d9Renderer {}
// SAFETY: Shared references only read immutable scalars/buffers; mutating GPU calls require `&mut self`.
unsafe impl Sync for D3d9Renderer {}

pub(crate) fn bundled_dxvk_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.join("dxvk"));
        dirs.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            dirs.push(parent.join("dxvk"));
            if let Some(root) = parent.parent() {
                dirs.push(root.join("vendor").join("dxvk"));
                dirs.push(root.join("dxvk"));
            }
        }
    }
    dirs.push(PathBuf::from("vendor").join("dxvk"));
    dirs
}

fn candidate_d3d9_libs() -> Vec<(PathBuf, &'static str)> {
    let mut out = Vec::new();
    let prefer_native = std::env::var("ATLAS_NATIVE_D3D").is_ok_and(|v| v == "1");
    if let Some(custom) = std::env::var_os("ATLAS_DXVK_PATH").map(PathBuf::from) {
        if custom.is_file() {
            out.push((custom, "Direct3D 9 (DXVK -> Vulkan)"));
        } else if custom.is_dir() {
            for name in ["libdxvk_d3d9.so", "libdxvk_d3d9.so.0", "dxvk_d3d9.dll", "d3d9.dll"] {
                out.push((custom.join(name), "Direct3D 9 (DXVK -> Vulkan)"));
            }
        }
    }
    if !prefer_native {
        for dir in bundled_dxvk_dirs() {
            let is_dedicated_dxvk_dir = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("dxvk"));
            for name in ["libdxvk_d3d9.so", "libdxvk_d3d9.so.0", "dxvk_d3d9.dll"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    out.push((candidate, "Direct3D 9 (Bundled DXVK -> Vulkan)"));
                }
            }
            if is_dedicated_dxvk_dir {
                let dll = dir.join("d3d9.dll");
                if dll.is_file() {
                    out.push((dll, "Direct3D 9 (Bundled DXVK -> Vulkan)"));
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let force_dxvk = std::env::var("ATLAS_FORCE_DXVK").is_ok_and(|v| v == "1");
        if !force_dxvk {
            out.push((PathBuf::from("d3d9.dll"), "Direct3D 9 (Native)"));
        }
        out.push((PathBuf::from("dxvk_d3d9.dll"), "Direct3D 9 (DXVK -> Vulkan)"));
    }
    #[cfg(not(target_os = "windows"))]
    {
        for path in [
            "libdxvk_d3d9.so",
            "libdxvk_d3d9.so.0",
            "/usr/lib/libdxvk_d3d9.so",
            "/usr/lib/libdxvk_d3d9.so.0",
            "/usr/lib64/libdxvk_d3d9.so",
            "/usr/lib/x86_64-linux-gnu/libdxvk_d3d9.so",
            "/usr/lib/x86_64-linux-gnu/libdxvk_d3d9.so.0",
        ] {
            out.push((PathBuf::from(path), "Direct3D 9 (DXVK -> Vulkan)"));
        }
    }
    out
}

fn focus_hwnd() -> *mut c_void {
    #[cfg(target_os = "windows")]
    {
        // SAFETY: Dynamically queries `GetDesktopWindow` from loaded `user32.dll` for headless/offscreen D3D9 focus window.
        unsafe {
            if let Ok(u32_lib) = libloading::Library::new("user32.dll")
                && let Ok(get_desktop) =
                    u32_lib.get::<unsafe extern "system" fn() -> *mut c_void>(b"GetDesktopWindow\0")
            {
                return get_desktop();
            }
        }
        std::ptr::null_mut()
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::ptr::null_mut()
    }
}

impl D3d9Renderer {
    pub fn new() -> Result<Self> {
        let mut last_err = String::from("no Direct3D 9 or DXVK library candidates found");
        let mut loaded = None;
        for (path, label) in candidate_d3d9_libs() {
            // SAFETY: Loading native system `d3d9.dll` or `libdxvk_d3d9.so` shared library for standard D3D9 entrypoints.
            match unsafe { libloading::Library::new(&path) } {
                Ok(lib) => {
                    loaded = Some((lib, label));
                    break;
                }
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                }
            }
        }
        let Some((lib, driver_label)) = loaded else {
            bail!(
                "Direct3D 9 / DXVK runtime unavailable ({last_err}); install dxvk-native (libdxvk_d3d9.so) on Linux or use wgpu"
            );
        };

        let (d3d, dev, is_ex) = create_d3d9_device(&lib)?;

        // Vertex declarations matching `cod_client.hlsl`
        // D3DDECLTYPE: FLOAT2=1, FLOAT3=2, FLOAT4=3, UBYTE4N=8
        // D3DDECLUSAGE: POSITION=0, NORMAL=3, TEXCOORD=5, TANGENT=6, COLOR=10
        let world_elems = [
            vtx_elem(0, 2, 0, 0),   // float3 pos     : POSITION0
            vtx_elem(12, 2, 3, 0),  // float3 normal  : NORMAL0
            vtx_elem(24, 3, 6, 0),  // float4 tangent : TANGENT0
            vtx_elem(40, 1, 5, 0),  // float2 uv      : TEXCOORD0
            vtx_elem(48, 1, 5, 1),  // float2 lmap_uv : TEXCOORD1
            vtx_elem(56, 8, 10, 0), // ubyte4n color  : COLOR0
            vtx_elem(60, 8, 10, 1), // ubyte4n layer  : COLOR1
            VTX_END,
        ];
        let sky_elems = [vtx_elem(0, 1, 0, 0), VTX_END];
        let line_elems = [
            vtx_elem(0, 2, 0, 0),  // float3 pos   : POSITION0
            vtx_elem(12, 3, 10, 0), // float4 color : COLOR0
            VTX_END,
        ];

        let decl_world = dev_create_vertex_decl(&dev, &world_elems)?;
        let decl_sky = dev_create_vertex_decl(&dev, &sky_elems)?;
        let decl_line = dev_create_vertex_decl(&dev, &line_elems)?;

        let vs_world = dev_create_vs(&dev, VS_WORLD_DX9).context("D3D9 vs_world")?;
        let ps_world = dev_create_ps(&dev, PS_WORLD_DX9).context("D3D9 ps_world")?;
        let vs_sky = dev_create_vs(&dev, VS_SKY_DX9).context("D3D9 vs_sky")?;
        let ps_sky = dev_create_ps(&dev, PS_SKY_DX9).context("D3D9 ps_sky")?;
        let vs_fx = dev_create_vs(&dev, VS_FX_DX9).context("D3D9 vs_fx")?;
        let ps_fx = dev_create_ps(&dev, PS_FX_DX9).context("D3D9 ps_fx")?;
        let vs_line = dev_create_vs(&dev, VS_LINE_DX9).context("D3D9 vs_line")?;
        let ps_line = dev_create_ps(&dev, PS_LINE_DX9).context("D3D9 ps_line")?;

        let sky_quad: [[f32; 2]; 3] = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];
        let sky_vb = dev_create_vb(&dev, is_ex, bytemuck::cast_slice(&sky_quad))?;

        let white = create_solid_tex(&dev, is_ex, [255, 255, 255, 255])?;
        let flat_normal = create_solid_tex(&dev, is_ex, [128, 128, 128, 128])?;
        let black = create_solid_tex(&dev, is_ex, [0, 0, 0, 255])?;
        let soft = create_d3d9_texture(&dev, is_ex, &soft_spot_img())?;
        let tex_bytes = soft.bytes;
        let mut textures = HashMap::new();
        textures.insert(SOFT_SPOT.to_string(), soft);

        crate::log::log(format!("initialized {driver_label} hardware renderer"));

        Ok(Self {
            _lib: lib,
            _d3d: d3d,
            dev,
            is_ex,
            driver_label,
            decl_world,
            decl_sky,
            decl_line,
            vs_world,
            ps_world,
            vs_sky,
            ps_sky,
            vs_fx,
            ps_fx,
            vs_line,
            ps_line,
            sky_vb,
            white,
            flat_normal,
            black,
            textures,
            tex_bytes,
            scene: None,
            target: None,
            bgra_frame: Vec::new(),
            start_time: std::time::Instant::now(),
            last_draw_calls: 0,
            last_culled_draws: 0,
            retail_compiled_count: 0,
        })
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
        let Ok(tex) = create_d3d9_texture(&self.dev, self.is_ex, img) else {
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
            let Ok(vb) = dev_create_vb(&self.dev, self.is_ex, bytemuck::cast_slice(chunk)) else {
                return;
            };
            vbs.push(vb);
        }
        let Ok(ib) = dev_create_ib(&self.dev, self.is_ex, bytemuck::cast_slice(&prep.indices)) else {
            return;
        };
        let Ok(edge_ib) = dev_create_ib(&self.dev, self.is_ex, bytemuck::cast_slice(&prep.edges)) else {
            return;
        };
        // Validate & pre-create retail SM3.0 shader pairs on the D3D9 / DXVK device when present.
        let mut retail_compiled = 0usize;
        let mut retail_shaders = Vec::with_capacity(prep.draws.len());
        for d in &prep.draws {
            let pair = d.retail_d3d9.as_ref().and_then(|(vs_b, ps_b)| {
                let vs = dev_create_vs(&self.dev, vs_b).ok()?;
                let ps = dev_create_ps(&self.dev, ps_b).ok()?;
                retail_compiled += 1;
                Some((vs, ps))
            });
            retail_shaders.push(pair);
        }
        self.retail_compiled_count = retail_compiled;
        self.scene = Some(D3d9Scene {
            vbs,
            ib,
            edge_ib,
            draws: prep.draws.clone(),
            _retail_shaders: retail_shaders,
        });
    }

    /// Renders the scene into the offscreen D3D9 surface and returns a tightly packed `BGRA8` slice `(w * h * 4)`.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn render_bgra(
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
        let Some(tgt) = self.target.as_ref() else {
            bail!("no D3D9 render target");
        };

        let (vp_raw, eye, cam_light) = camera.matrices_for_backend(w as f32 / h as f32, fov_y);
        // D3D9 half-pixel raster offset so texel centers align 1:1 with D3D11/Vulkan/egui.
        let half_texel = Mat4::from_translation(Vec3::new(-1.0 / w as f32, 1.0 / h as f32, 0.0));
        let vp = half_texel * vp_raw;
        let inv_vp = vp_raw.inverse();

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

        let rt_ptr = tgt.rt.as_ptr();
        let ds_ptr = tgt.depth.as_ptr();
        let sys_ptr = tgt.sysmem.as_ptr();

        dev_set_render_target(&self.dev, rt_ptr)?;
        dev_set_depth_stencil(&self.dev, ds_ptr)?;
        dev_set_viewport(
            &self.dev,
            &D3dViewport9 {
                x: 0,
                y: 0,
                width: w,
                height: h,
                min_z: 0.0,
                max_z: 1.0,
            },
        )?;

        dev_begin_scene(&self.dev)?;
        let draw_res = (|| -> Result<(usize, usize)> {
            // Write all 4 channels during Clear so output alpha starts at 0xFF (opaque in egui),
            // then mask subsequent draws to RGB (`0x7`) so translucent blends never punch window holes.
            dev_set_rs(&self.dev, D3DRS_COLORWRITEENABLE, 0xF);
            let clear_argb = 0xFF00_0000
                | (u32::from(viewport_bg[0]) << 16)
                | (u32::from(viewport_bg[1]) << 8)
                | u32::from(viewport_bg[2]);
            dev_clear(&self.dev, clear_argb)?;
            dev_set_rs(&self.dev, D3DRS_COLORWRITEENABLE, 0x7);

            let mut draws_submitted = 0usize;
            let mut culled = 0usize;

            // Upload shared VS (c0..c3 view_proj, c8 light_time) and PS (c4..c42) constants.
            dev_set_vs_consts(&self.dev, 0, bytemuck::cast_slice(&globals.view_proj), 4);
            dev_set_vs_consts(&self.dev, 8, &globals.light_time, 1);
            let ps_floats: &[f32] = &bytemuck::cast_slice(std::slice::from_ref(&globals))[16..172];
            dev_set_ps_consts(&self.dev, 4, ps_floats, 39);

            // 1. Sky dome pass
            if (atmosphere.is_some() && shading == Shading::Textured) || studio_sky.is_some() {
                dev_set_rs(&self.dev, D3DRS_ZENABLE, 0);
                dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, 0);
                dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 0);
                dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 0);
                dev_set_rs(&self.dev, D3DRS_CULLMODE, D3DCULL_NONE);
                dev_set_rs(&self.dev, D3DRS_FILLMODE, D3DFILL_SOLID);
                dev_set_decl(&self.dev, &self.decl_sky);
                dev_set_vs(&self.dev, &self.vs_sky);
                dev_set_ps(&self.dev, &self.ps_sky);
                dev_set_stream(&self.dev, &self.sky_vb, 8);
                dev_draw_prim(&self.dev, D3DPT_TRIANGLELIST, 0, 1)?;
                draws_submitted += 1;
            }

            // 2. Reference Z=0 ground grid
            dev_set_rs(&self.dev, D3DRS_ZENABLE, 1);
            dev_set_rs(&self.dev, D3DRS_ZFUNC, D3DCMP_LESSEQUAL);
            if !grid_lines.is_empty() {
                draws_submitted += self.draw_unlit_primitives(grid_lines, D3DPT_LINELIST, false)?;
            }

            // 3. World & Static Model Surfaces
            let frustum = Frustum::from_view_proj(vp_raw);
            for stage in 0..5u32 {
                dev_set_sampler(&self.dev, stage, D3DSAMP_MINFILTER, D3DTEXF_ANISOTROPIC);
                dev_set_sampler(&self.dev, stage, D3DSAMP_MAGFILTER, D3DTEXF_LINEAR);
                dev_set_sampler(&self.dev, stage, D3DSAMP_MIPFILTER, D3DTEXF_LINEAR);
                dev_set_sampler(&self.dev, stage, D3DSAMP_MAXANISOTROPY, 8);
            }

            if let Some(scene) = &self.scene {
                let mut plan: Vec<(usize, u8, u8)> = Vec::with_capacity(scene.draws.len());
                for (i, d) in scene.draws.iter().enumerate() {
                    if !(visible.get(i).copied().unwrap_or(true) && d.index_count >= 3) {
                        continue;
                    }
                    if !frustum.intersects_aabb(d.bounds[0], d.bounds[1]) {
                        culled += 1;
                        continue;
                    }
                    let (pass_bucket, sort_key) = if shading == Shading::Textured {
                        crate::render_scene::retail_draw_sort_key(d.state, d.is_water)
                    } else {
                        (0, 0)
                    };
                    plan.push((i, pass_bucket, sort_key));
                }
                if shading == Shading::Textured {
                    plan.sort_by(|a, b| {
                        let da = &scene.draws[a.0];
                        let db = &scene.draws[b.0];
                        a.1.cmp(&b.1)
                            .then_with(|| a.2.cmp(&b.2))
                            .then_with(|| da.chunk.cmp(&db.chunk))
                            .then_with(|| da.textures.cmp(&db.textures))
                    });
                }

                dev_set_decl(&self.dev, &self.decl_world);
                dev_set_vs(&self.dev, &self.vs_world);
                dev_set_ps(&self.dev, &self.ps_world);
                dev_set_indices(&self.dev, &scene.ib);
                dev_set_rs(&self.dev, D3DRS_FILLMODE, D3DFILL_SOLID);

                let mut bound_chunk: Option<usize> = None;
                for (di, _, _) in &plan {
                    let d = &scene.draws[*di];
                    let Some(vb) = scene.vbs.get(d.chunk) else {
                        continue;
                    };
                    if bound_chunk != Some(d.chunk) {
                        dev_set_stream(&self.dev, vb, std::mem::size_of::<D3dVertex>() as u32);
                        bound_chunk = Some(d.chunk);
                    }
                    self.bind_surface_state_and_textures(d, shading, cull);
                    dev_draw_indexed(
                        &self.dev,
                        D3DPT_TRIANGLELIST,
                        d.base_vertex as i32,
                        d.vertex_count,
                        d.first_index,
                        d.index_count / 3,
                    )?;
                    draws_submitted += 1;
                }

                if wireframe {
                    dev_set_vs(&self.dev, &self.vs_world);
                    dev_set_ps(&self.dev, &self.ps_line);
                    dev_set_indices(&self.dev, &scene.edge_ib);
                    dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 0);
                    dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 0);
                    dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, 1);
                    dev_set_rs(&self.dev, D3DRS_DEPTHBIAS, 0);
                    dev_set_rs(&self.dev, D3DRS_SLOPESCALEDEPTHBIAS, 0);
                    for (i, d) in scene.draws.iter().enumerate() {
                        if visible.get(i).copied().unwrap_or(true)
                            && d.edge_count >= 2
                            && let Some(vb) = scene.vbs.get(d.chunk)
                        {
                            if bound_chunk != Some(d.chunk) {
                                dev_set_stream(
                                    &self.dev,
                                    vb,
                                    std::mem::size_of::<D3dVertex>() as u32,
                                );
                                bound_chunk = Some(d.chunk);
                            }
                            dev_draw_indexed(
                                &self.dev,
                                D3DPT_LINELIST,
                                d.base_vertex as i32,
                                d.vertex_count,
                                d.first_edge,
                                d.edge_count / 2,
                            )?;
                            draws_submitted += 1;
                        }
                    }
                }
            }

            // 4. Live In-Map Particle FX Batches
            if !fx_batches.is_empty() {
                draws_submitted += self.draw_fx_batches(fx_batches)?;
            }

            // 5. 3D Light Markers & Cones (ghosted through walls + depth-tested foreground)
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
                        draws_submitted +=
                            self.draw_unlit_primitives(slice, D3DPT_TRIANGLELIST, ghost)?;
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
                        draws_submitted +=
                            self.draw_unlit_primitives(slice, D3DPT_LINELIST, ghost)?;
                    }
                }
            }

            Ok((draws_submitted, culled))
        })();
        dev_end_scene(&self.dev);
        let (draws_submitted, culled) = draw_res?;
        self.last_draw_calls = draws_submitted;
        self.last_culled_draws = culled;

        readback_rt_bgra(&self.dev, rt_ptr, sys_ptr, w, h, &mut self.bgra_frame)?;
        Ok(&self.bgra_frame)
    }

    fn bind_surface_state_and_textures(
        &self,
        d: &D3dSurfaceDraw,
        shading: Shading,
        cull: Cull,
    ) {
        let state = (shading == Shading::Textured).then_some(d.state).flatten();
        // Culling: CoD geometry is clockwise-front (`D3DCULL_CCW` culls back faces; `D3DCULL_CW` culls front faces).
        let cull_mode = match cull {
            Cull::None => D3DCULL_NONE,
            Cull::Back => D3DCULL_CCW,
            Cull::Front => D3DCULL_CW,
            Cull::Material => state.map_or(D3DCULL_CCW, |st| match st.cull {
                1 => D3DCULL_NONE,
                3 => D3DCULL_CW,
                _ => D3DCULL_CCW,
            }),
        };
        dev_set_rs(&self.dev, D3DRS_CULLMODE, cull_mode);

        // Alpha test (native D3D9 hardware state matching CoD GfxStateBits!)
        let atest = state.map_or(0, |st| st.alpha_test);
        match atest {
            1 => {
                dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 1);
                dev_set_rs(&self.dev, D3DRS_ALPHAFUNC, D3DCMP_GREATER);
                dev_set_rs(&self.dev, D3DRS_ALPHAREF, 0);
            }
            2 => {
                dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 1);
                dev_set_rs(&self.dev, D3DRS_ALPHAFUNC, D3DCMP_LESS);
                dev_set_rs(&self.dev, D3DRS_ALPHAREF, 128);
            }
            3 => {
                dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 1);
                dev_set_rs(&self.dev, D3DRS_ALPHAFUNC, D3DCMP_GREATEREQUAL);
                dev_set_rs(&self.dev, D3DRS_ALPHAREF, 128);
            }
            _ => dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 0),
        }

        // Alpha blending & depth write
        if d.is_water && shading == Shading::Textured {
            dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 1);
            dev_set_rs(&self.dev, D3DRS_SRCBLEND, 5); // SRCALPHA
            dev_set_rs(&self.dev, D3DRS_DESTBLEND, 6); // INVSRCALPHA
            dev_set_rs(&self.dev, D3DRS_BLENDOP, 1); // ADD
            dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, 0);
        } else if let Some(st) = state.filter(|st| st.blended()) {
            dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 1);
            dev_set_rs(&self.dev, D3DRS_SRCBLEND, u32::from(st.src));
            dev_set_rs(&self.dev, D3DRS_DESTBLEND, u32::from(st.dst));
            dev_set_rs(&self.dev, D3DRS_BLENDOP, u32::from(st.op));
            dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, u32::from(st.depth_write));
        } else {
            dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 0);
            dev_set_rs(
                &self.dev,
                D3DRS_ZWRITEENABLE,
                u32::from(state.is_none_or(|st| st.depth_write)),
            );
        }

        // Depth test (retail GfxStateBits `depth_test` / `depth_func`)
        let z_enable = state.is_none_or(|st| st.depth_test);
        dev_set_rs(&self.dev, D3DRS_ZENABLE, u32::from(z_enable));

        // 4-level retail polygon offset (`0..=3`: decals level 1/2/3 vs opaque geometry)
        let poly_level = state.map_or(0, |st| st.polyoffset_level);
        let (dbias, sbias): (f32, f32) = match poly_level {
            1 => (-0.000_02, -1.0),
            2 => (-0.000_05, -2.0),
            3 => (-0.000_10, -4.0),
            _ => (0.0, 0.0),
        };
        dev_set_rs(&self.dev, D3DRS_DEPTHBIAS, dbias.to_bits());
        dev_set_rs(&self.dev, D3DRS_SLOPESCALEDEPTHBIAS, sbias.to_bits());

        // Bind 5 texture slots: color, normal, spec, lightmapPrimary, color2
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
        let lmap_loaded = d.textures[3].as_ref().and_then(|n| self.textures.get(n));
        let col2_loaded = d.textures[4].as_ref().and_then(|n| self.textures.get(n));

        for (stage, t) in [
            (0u32, col0),
            (1, nrm),
            (2, spc),
            (3, lmap_loaded.unwrap_or(&self.white)),
            (4, col2_loaded.unwrap_or(&self.white)),
        ] {
            dev_set_texture(&self.dev, stage, t.tex.as_ptr());
            let addr_u = if stage == 3 || t.clamp.0 {
                D3DTADDRESS_CLAMP
            } else {
                D3DTADDRESS_WRAP
            };
            let addr_v = if stage == 3 || t.clamp.1 {
                D3DTADDRESS_CLAMP
            } else {
                D3DTADDRESS_WRAP
            };
            dev_set_sampler(&self.dev, stage, D3DSAMP_ADDRESSU, addr_u);
            dev_set_sampler(&self.dev, stage, D3DSAMP_ADDRESSV, addr_v);
        }

        let pass_mode = crate::render_scene::surface_pass_mode(state, d.is_water);
        let surf_flag = if d.is_water {
            1.0
        } else if d.is_foliage {
            2.0
        } else {
            0.0
        };
        let surf_consts = [
            [
                d.env_parms[0],
                d.env_parms[1],
                d.env_parms[2],
                if lmap_loaded.is_some() { 1.0 } else { 0.0 },
            ],
            [
                f32::from(atest),
                pass_mode,
                if col2_loaded.is_some() { 1.0 } else { 0.0 },
                surf_flag,
            ],
        ];
        dev_set_vs_consts(&self.dev, 15, &surf_consts[1], 1);
        dev_set_ps_consts(&self.dev, 14, bytemuck::cast_slice(&surf_consts), 2);
    }

    fn draw_unlit_primitives(
        &self,
        verts: &[D3dLineVertex],
        prim_type: u32,
        ghost: bool,
    ) -> Result<usize> {
        let prim_count = if prim_type == D3DPT_LINELIST {
            verts.len() / 2
        } else {
            verts.len() / 3
        };
        if prim_count == 0 {
            return Ok(0);
        }
        dev_set_decl(&self.dev, &self.decl_line);
        dev_set_vs(&self.dev, &self.vs_line);
        dev_set_ps(&self.dev, &self.ps_line);
        dev_set_rs(&self.dev, D3DRS_CULLMODE, D3DCULL_NONE);
        dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 0);
        dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 1);
        dev_set_rs(&self.dev, D3DRS_SRCBLEND, 5); // SRCALPHA
        dev_set_rs(&self.dev, D3DRS_DESTBLEND, 6); // INVSRCALPHA
        dev_set_rs(&self.dev, D3DRS_BLENDOP, 1);
        dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, 0);
        dev_set_rs(
            &self.dev,
            D3DRS_ZFUNC,
            if ghost { D3DCMP_ALWAYS } else { D3DCMP_LESSEQUAL },
        );
        dev_draw_prim_up(
            &self.dev,
            prim_type,
            prim_count as u32,
            verts.as_ptr().cast::<c_void>(),
            std::mem::size_of::<D3dLineVertex>() as u32,
        )?;
        dev_set_rs(&self.dev, D3DRS_ZFUNC, D3DCMP_LESSEQUAL);
        Ok(1)
    }

    fn draw_fx_batches(&self, batches: &[FxBatch]) -> Result<usize> {
        dev_set_decl(&self.dev, &self.decl_world);
        dev_set_vs(&self.dev, &self.vs_fx);
        dev_set_ps(&self.dev, &self.ps_fx);
        dev_set_rs(&self.dev, D3DRS_CULLMODE, D3DCULL_NONE);
        dev_set_rs(&self.dev, D3DRS_ZWRITEENABLE, 0);
        dev_set_rs(&self.dev, D3DRS_DEPTHBIAS, 0);
        dev_set_rs(&self.dev, D3DRS_SLOPESCALEDEPTHBIAS, 0);

        let mut draws = 0usize;
        let mut verts: Vec<D3dVertex> = Vec::new();
        for b in batches {
            if b.vertices.len() < 3 {
                continue;
            }
            let st = b.state;
            let (src, dst, op) = st
                .filter(|s| s.blended())
                .map_or((5u32, 6u32, 1u32), |s| {
                    (u32::from(s.src), u32::from(s.dst), u32::from(s.op))
                });
            dev_set_rs(&self.dev, D3DRS_ALPHABLENDENABLE, 1);
            dev_set_rs(&self.dev, D3DRS_SRCBLEND, src);
            dev_set_rs(&self.dev, D3DRS_DESTBLEND, dst);
            dev_set_rs(&self.dev, D3DRS_BLENDOP, op);
            dev_set_rs(&self.dev, D3DRS_ALPHATESTENABLE, 0);

            let tex_name = b
                .texture
                .as_ref()
                .map(|t| t.to_ascii_lowercase())
                .filter(|t| self.textures.contains_key(t));
            let tex = tex_name
                .as_ref()
                .and_then(|k| self.textures.get(k))
                .or_else(|| self.textures.get(SOFT_SPOT))
                .unwrap_or(&self.white);
            dev_set_texture(&self.dev, 0, tex.tex.as_ptr());
            dev_set_sampler(
                &self.dev,
                0,
                D3DSAMP_ADDRESSU,
                if tex.clamp.0 { D3DTADDRESS_CLAMP } else { D3DTADDRESS_WRAP },
            );
            dev_set_sampler(
                &self.dev,
                0,
                D3DSAMP_ADDRESSV,
                if tex.clamp.1 { D3DTADDRESS_CLAMP } else { D3DTADDRESS_WRAP },
            );

            let premul = src == 2;
            let extra = [0.0f32, if premul { 1.0 } else { 0.0 }, 0.0, 0.0];
            dev_set_ps_consts(&self.dev, 15, &extra, 1);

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
            let tri_count = (verts.len() / 3) as u32;
            dev_draw_prim_up(
                &self.dev,
                D3DPT_TRIANGLELIST,
                tri_count,
                verts.as_ptr().cast::<c_void>(),
                std::mem::size_of::<D3dVertex>() as u32,
            )?;
            draws += 1;
        }
        Ok(draws)
    }

    fn ensure_target(&mut self, size: (u32, u32)) -> Result<()> {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        self.target = None;
        let rt = dev_create_rt(&self.dev, size.0, size.1)?;
        let depth = dev_create_ds(&self.dev, size.0, size.1)?;
        let sysmem = dev_create_sysmem_surface(&self.dev, size.0, size.1)?;
        self.target = Some(D3d9Target {
            rt,
            depth,
            sysmem,
            size,
        });
        Ok(())
    }
}

pub(crate) fn normalize_soft_spot_uvs(verts: &mut [D3dVertex]) {
    for quad in verts.chunks_exact_mut(6) {
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for v in quad.iter() {
            lo[0] = lo[0].min(v.uv[0]);
            lo[1] = lo[1].min(v.uv[1]);
            hi[0] = hi[0].max(v.uv[0]);
            hi[1] = hi[1].max(v.uv[1]);
        }
        for v in quad.iter_mut() {
            v.uv[0] = if hi[0] > lo[0] {
                (v.uv[0] - lo[0]) / (hi[0] - lo[0])
            } else {
                0.5
            };
            v.uv[1] = if hi[1] > lo[1] {
                (v.uv[1] - lo[1]) / (hi[1] - lo[1])
            } else {
                0.5
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_globals(
    vp: Mat4,
    inv_vp: Mat4,
    eye: Vec3,
    cam_light: Vec3,
    shading: Shading,
    features: u32,
    atmosphere: Option<Atmosphere>,
    studio_sky: Option<([f32; 3], [f32; 3])>,
    vision: &crate::vision::VisionSettings,
    game_time: f32,
) -> D3dGlobals {
    let (light_vec, sun_fog, sky_fog, fog_col) = match (atmosphere, studio_sky) {
        (Some(a), _) => {
            let d = Vec3::from(a.sun_dir);
            let l = if d.length_squared() > 1e-6 {
                d.normalize()
            } else {
                cam_light
            };
            (
                l,
                [a.sun_color[0], a.sun_color[1], a.sun_color[2], a.fog_dist.max(100.0)],
                [a.sky_color[0], a.sky_color[1], a.sky_color[2], a.fog_start.max(0.0)],
                [a.fog_color[0], a.fog_color[1], a.fog_color[2], a.fog_opacity.clamp(0.0, 0.85)],
            )
        }
        (None, Some((zenith, horizon))) => (
            cam_light,
            [0.0, 0.0, 0.0, 0.0],
            [zenith[0], zenith[1], zenith[2], 0.0],
            [horizon[0], horizon[1], horizon[2], 0.0],
        ),
        (None, None) => (cam_light, [1.0, 1.0, 1.0, 0.0], [0.0; 4], [0.0; 4]),
    };
    let (vision_film, vision_light, vision_dark) = vision.to_shader_uniforms();
    D3dGlobals {
        view_proj: mat4_for_hlsl_row_mul(vp),
        inv_view_proj: mat4_for_hlsl_row_mul(inv_vp),
        light_time: [light_vec.x, light_vec.y, light_vec.z, game_time],
        eye_mode: [eye.x, eye.y, eye.z, (shading as u32) as f32],
        sun_fog,
        sky_fog,
        fog_col,
        feat_counts: [
            if features & 1 != 0 { 1.0 } else { 0.0 },
            if features & 2 != 0 { 1.0 } else { 0.0 },
            0.0,
            0.85,
        ],
        vision_film,
        vision_light,
        vision_dark,
        ..D3dGlobals::default()
    }
}

pub(crate) fn soft_spot_img() -> TexImage {
    let n = 64u32;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let dx = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let dy = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
            let a = (1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            rgba.extend_from_slice(&[255, 255, 255, (a * a * 255.0) as u8]);
        }
    }
    TexImage {
        mips: vec![MipLevel {
            width: n,
            height: n,
            rgba,
        }],
        clamp_u: true,
        clamp_v: true,
    }
}

// ---- Low-level D3D9 / DXVK COM FFI helpers (vtable indices verified against SDK `d3d9.h`) -----------

fn create_d3d9_device(lib: &libloading::Library) -> Result<(ComPtr, ComPtr, bool)> {
    let hwnd = focus_hwnd();
    let mut pp = D3dPresentParameters {
        back_buffer_width: 16,
        back_buffer_height: 16,
        back_buffer_format: D3DFMT_A8R8G8B8,
        back_buffer_count: 1,
        swap_effect: D3DSWAPEFFECT_DISCARD,
        device_window: hwnd,
        windowed: 1,
        ..D3dPresentParameters::default()
    };
    let flags_hw = D3DCREATE_HARDWARE_VERTEXPROCESSING
        | D3DCREATE_MULTITHREADED
        | D3DCREATE_FPU_PRESERVE
        | D3DCREATE_NOWINDOWCHANGES;
    let flags_sw =
        D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_MULTITHREADED | D3DCREATE_FPU_PRESERVE;

    // Prefer `IDirect3D9Ex` (supported by both Windows Vista+ `d3d9.dll` and `dxvk-native` `libdxvk_d3d9.so`).
    // SAFETY: `Direct3DCreate9Ex` follows standard `extern "system" fn(u32, *mut *mut RawCom) -> i32`.
    if let Ok(create_ex) = unsafe {
        lib.get::<unsafe extern "system" fn(u32, *mut *mut RawCom) -> i32>(b"Direct3DCreate9Ex\0")
    } {
        let mut raw_d3d: *mut RawCom = std::ptr::null_mut();
        // SAFETY: Passing `D3D_SDK_VERSION` and valid out-pointer.
        let hr = unsafe { create_ex(D3D_SDK_VERSION, &raw mut raw_d3d) };
        if hr >= 0
            && let Some(d3d) = ComPtr::from_raw(raw_d3d)
        {
            for flags in [flags_hw, flags_sw] {
                let mut raw_dev: *mut RawCom = std::ptr::null_mut();
                // SAFETY: `IDirect3D9Ex::CreateDeviceEx` is slot 20 in `d3d9.h`.
                let hr_dev = unsafe {
                    let create_dev_ex: unsafe extern "system" fn(
                        *mut RawCom,
                        u32,
                        u32,
                        *mut c_void,
                        u32,
                        *mut D3dPresentParameters,
                        *mut c_void,
                        *mut *mut RawCom,
                    ) -> i32 = std::mem::transmute(d3d.slot(20));
                    create_dev_ex(
                        d3d.as_ptr(),
                        D3DADAPTER_DEFAULT,
                        D3DDEVTYPE_HAL,
                        hwnd,
                        flags,
                        &raw mut pp,
                        std::ptr::null_mut(),
                        &raw mut raw_dev,
                    )
                };
                if hr_dev >= 0
                    && let Some(dev) = ComPtr::from_raw(raw_dev)
                {
                    return Ok((d3d, dev, true));
                }
            }
        }
    }

    // Fallback to `Direct3DCreate9` (`IDirect3D9::CreateDevice` at slot 16).
    // SAFETY: `Direct3DCreate9` follows standard `extern "system" fn(u32) -> *mut RawCom`.
    let create9 = unsafe {
        lib.get::<unsafe extern "system" fn(u32) -> *mut RawCom>(b"Direct3DCreate9\0")
            .context("neither Direct3DCreate9Ex nor Direct3DCreate9 found")?
    };
    // SAFETY: Passing `D3D_SDK_VERSION`.
    let d3d = ComPtr::from_raw(unsafe { create9(D3D_SDK_VERSION) })
        .context("Direct3DCreate9 returned null")?;
    for flags in [flags_hw, flags_sw] {
        let mut raw_dev: *mut RawCom = std::ptr::null_mut();
        // SAFETY: `IDirect3D9::CreateDevice` is slot 16 in `d3d9.h`.
        let hr = unsafe {
            let create_dev: unsafe extern "system" fn(
                *mut RawCom,
                u32,
                u32,
                *mut c_void,
                u32,
                *mut D3dPresentParameters,
                *mut *mut RawCom,
            ) -> i32 = std::mem::transmute(d3d.slot(16));
            create_dev(
                d3d.as_ptr(),
                D3DADAPTER_DEFAULT,
                D3DDEVTYPE_HAL,
                hwnd,
                flags,
                &raw mut pp,
                &raw mut raw_dev,
            )
        };
        if hr >= 0
            && let Some(dev) = ComPtr::from_raw(raw_dev)
        {
            return Ok((d3d, dev, false));
        }
    }
    bail!("failed to create hardware IDirect3DDevice9")
}

fn create_solid_tex(dev: &ComPtr, is_ex: bool, rgba: [u8; 4]) -> Result<D3d9Tex> {
    create_d3d9_texture(
        dev,
        is_ex,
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

fn create_d3d9_texture(dev: &ComPtr, is_ex: bool, img: &TexImage) -> Result<D3d9Tex> {
    let Some(top) = img.mips.first() else {
        bail!("empty TexImage");
    };
    let levels = img.mips.len() as u32;
    // In D3D9Ex (`D3DPOOL_MANAGED` disallowed), create a `D3DPOOL_SYSTEMMEM` staging texture + `D3DPOOL_DEFAULT` GPU texture via `UpdateTexture`.
    let pool_gpu = if is_ex { D3DPOOL_DEFAULT } else { D3DPOOL_MANAGED };
    let gpu_tex = raw_create_tex(dev, top.width, top.height, levels, pool_gpu)?;
    let upload_target = if is_ex {
        Some(raw_create_tex(
            dev,
            top.width,
            top.height,
            levels,
            D3DPOOL_SYSTEMMEM,
        )?)
    } else {
        None
    };
    let lock_tex = upload_target.as_ref().unwrap_or(&gpu_tex);

    let mut total_bytes = 0u64;
    for (lvl, mip) in img.mips.iter().enumerate() {
        let mut locked = D3dLockedRect::default();
        // SAFETY: `IDirect3DTexture9::LockRect` is slot 19 in `d3d9.h`.
        let hr = unsafe {
            let lock_fn: unsafe extern "system" fn(
                *mut RawCom,
                u32,
                *mut D3dLockedRect,
                *const c_void,
                u32,
            ) -> i32 = std::mem::transmute(lock_tex.slot(19));
            lock_fn(
                lock_tex.as_ptr(),
                lvl as u32,
                &raw mut locked,
                std::ptr::null(),
                0,
            )
        };
        if hr < 0 || locked.bits.is_null() {
            bail!("D3D9 LockRect mip {lvl} failed ({hr:#x})");
        }
        let row_bytes = (mip.width as usize) * 4;
        let pitch = locked.pitch.max(0) as usize;
        for y in 0..mip.height as usize {
            let src_off = y * row_bytes;
            if let Some(src_row) = mip.rgba.get(src_off..src_off + row_bytes) {
                // SAFETY: `locked.bits` points to `mip.height` rows of `pitch` bytes (`pitch >= row_bytes`); convert RGBA -> BGRA (`D3DFMT_A8R8G8B8`).
                let dst_row =
                    unsafe { std::slice::from_raw_parts_mut(locked.bits.add(y * pitch), row_bytes) };
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
        }
        // SAFETY: `IDirect3DTexture9::UnlockRect` is slot 20 in `d3d9.h`.
        unsafe {
            let unlock_fn: unsafe extern "system" fn(*mut RawCom, u32) -> i32 =
                std::mem::transmute(lock_tex.slot(20));
            let _ = unlock_fn(lock_tex.as_ptr(), lvl as u32);
        }
        total_bytes = total_bytes.saturating_add(mip.rgba.len() as u64);
    }

    if let Some(staging) = &upload_target {
        // SAFETY: `IDirect3DDevice9::UpdateTexture` is slot 31 in `d3d9.h`.
        let hr = unsafe {
            let update_fn: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *mut RawCom) -> i32 =
                std::mem::transmute(dev.slot(31));
            update_fn(dev.as_ptr(), staging.as_ptr(), gpu_tex.as_ptr())
        };
        if hr < 0 {
            bail!("D3D9 UpdateTexture failed ({hr:#x})");
        }
    }

    Ok(D3d9Tex {
        tex: gpu_tex,
        clamp: (img.clamp_u, img.clamp_v),
        bytes: total_bytes,
    })
}

fn raw_create_tex(dev: &ComPtr, w: u32, h: u32, levels: u32, pool: u32) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateTexture` is slot 23 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            u32,
            u32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(23));
        f(
            dev.as_ptr(),
            w.max(1),
            h.max(1),
            levels.max(1),
            0,
            D3DFMT_A8R8G8B8,
            pool,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    if hr < 0 {
        bail!("D3D9 CreateTexture({w}x{h}) failed ({hr:#x})");
    }
    ComPtr::from_raw(raw).context("D3D9 CreateTexture returned null")
}

fn dev_create_vb(dev: &ComPtr, is_ex: bool, data: &[u8]) -> Result<ComPtr> {
    let len = data.len().max(16) as u32;
    let (usage, pool, lock_flags) = if is_ex {
        (
            D3DUSAGE_WRITEONLY | D3DUSAGE_DYNAMIC,
            D3DPOOL_DEFAULT,
            D3DLOCK_DISCARD,
        )
    } else {
        (D3DUSAGE_WRITEONLY, D3DPOOL_MANAGED, 0)
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateVertexBuffer` is slot 26 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(26));
        f(
            dev.as_ptr(),
            len,
            usage,
            0,
            pool,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    let vb = ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateVertexBuffer({len}) failed ({hr:#x})"))?;
    upload_buffer_lock(&vb, data, lock_flags)?;
    Ok(vb)
}

fn dev_create_ib(dev: &ComPtr, is_ex: bool, data: &[u8]) -> Result<ComPtr> {
    let len = data.len().max(4) as u32;
    let (usage, pool, lock_flags) = if is_ex {
        (
            D3DUSAGE_WRITEONLY | D3DUSAGE_DYNAMIC,
            D3DPOOL_DEFAULT,
            D3DLOCK_DISCARD,
        )
    } else {
        (D3DUSAGE_WRITEONLY, D3DPOOL_MANAGED, 0)
    };
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateIndexBuffer` is slot 27 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(27));
        f(
            dev.as_ptr(),
            len,
            usage,
            D3DFMT_INDEX32,
            pool,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    let ib = ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateIndexBuffer({len}) failed ({hr:#x})"))?;
    upload_buffer_lock(&ib, data, lock_flags)?;
    Ok(ib)
}

fn upload_buffer_lock(buf: &ComPtr, data: &[u8], flags: u32) -> Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let mut dst: *mut u8 = std::ptr::null_mut();
    // SAFETY: Slot 11 on both `IDirect3DVertexBuffer9` and `IDirect3DIndexBuffer9` is `Lock(offset, size, &ptr, flags)`.
    let hr = unsafe {
        let lock_fn: unsafe extern "system" fn(*mut RawCom, u32, u32, *mut *mut u8, u32) -> i32 =
            std::mem::transmute(buf.slot(11));
        lock_fn(buf.as_ptr(), 0, data.len() as u32, &raw mut dst, flags)
    };
    if hr < 0 || dst.is_null() {
        bail!("D3D9 buffer Lock failed ({hr:#x})");
    }
    // SAFETY: `dst` points to at least `data.len()` writable bytes mapped by Direct3D 9.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        let unlock_fn: unsafe extern "system" fn(*mut RawCom) -> i32 =
            std::mem::transmute(buf.slot(12));
        let _ = unlock_fn(buf.as_ptr());
    }
    Ok(())
}

fn dev_create_rt(dev: &ComPtr, w: u32, h: u32) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateRenderTarget` is slot 28 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            u32,
            i32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(28));
        f(
            dev.as_ptr(),
            w,
            h,
            D3DFMT_A8R8G8B8,
            0,
            0,
            0,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateRenderTarget({w}x{h}) failed ({hr:#x})"))
}

fn dev_create_ds(dev: &ComPtr, w: u32, h: u32) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateDepthStencilSurface` is slot 29 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            u32,
            i32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(29));
        f(
            dev.as_ptr(),
            w,
            h,
            D3DFMT_D24S8,
            0,
            0,
            1,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateDepthStencilSurface({w}x{h}) failed ({hr:#x})"))
}

fn dev_create_sysmem_surface(dev: &ComPtr, w: u32, h: u32) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateOffscreenPlainSurface` is slot 36 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            u32,
            u32,
            u32,
            *mut *mut RawCom,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(dev.slot(36));
        f(
            dev.as_ptr(),
            w,
            h,
            D3DFMT_A8R8G8B8,
            D3DPOOL_SYSTEMMEM,
            &raw mut raw,
            std::ptr::null_mut(),
        )
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateOffscreenPlainSurface({w}x{h}) failed ({hr:#x})"))
}

fn dev_create_vertex_decl(dev: &ComPtr, elems: &[D3dVertexElement9]) -> Result<ComPtr> {
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateVertexDeclaration` is slot 86 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            *const D3dVertexElement9,
            *mut *mut RawCom,
        ) -> i32 = std::mem::transmute(dev.slot(86));
        f(dev.as_ptr(), elems.as_ptr(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateVertexDeclaration failed ({hr:#x})"))
}

fn dev_create_vs(dev: &ComPtr, bytecode: &[u8]) -> Result<ComPtr> {
    if bytecode.len() < 4 || !bytecode.len().is_multiple_of(4) {
        bail!("invalid D3D9 VS bytecode length {}", bytecode.len());
    }
    let words: Vec<u32> = bytecode
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if words.first().copied().map(|w| w >> 16) != Some(0xFFFE) {
        bail!("not a D3D9 vertex shader token stream");
    }
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreateVertexShader` is slot 91 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *const u32, *mut *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(91));
        f(dev.as_ptr(), words.as_ptr(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreateVertexShader failed ({hr:#x})"))
}

fn dev_create_ps(dev: &ComPtr, bytecode: &[u8]) -> Result<ComPtr> {
    if bytecode.len() < 4 || !bytecode.len().is_multiple_of(4) {
        bail!("invalid D3D9 PS bytecode length {}", bytecode.len());
    }
    let words: Vec<u32> = bytecode
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if words.first().copied().map(|w| w >> 16) != Some(0xFFFF) {
        bail!("not a D3D9 pixel shader token stream");
    }
    let mut raw: *mut RawCom = std::ptr::null_mut();
    // SAFETY: `IDirect3DDevice9::CreatePixelShader` is slot 106 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *const u32, *mut *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(106));
        f(dev.as_ptr(), words.as_ptr(), &raw mut raw)
    };
    ComPtr::from_raw(raw)
        .filter(|_| hr >= 0)
        .with_context(|| format!("D3D9 CreatePixelShader failed ({hr:#x})"))
}

fn dev_set_render_target(dev: &ComPtr, rt: *mut RawCom) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::SetRenderTarget` is slot 37 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(37));
        f(dev.as_ptr(), 0, rt)
    };
    if hr < 0 {
        bail!("D3D9 SetRenderTarget failed ({hr:#x})");
    }
    Ok(())
}

fn dev_set_depth_stencil(dev: &ComPtr, ds: *mut RawCom) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::SetDepthStencilSurface` is slot 39 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(39));
        f(dev.as_ptr(), ds)
    };
    if hr < 0 {
        bail!("D3D9 SetDepthStencilSurface failed ({hr:#x})");
    }
    Ok(())
}

fn dev_set_viewport(dev: &ComPtr, vp: &D3dViewport9) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::SetViewport` is slot 47 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *const D3dViewport9) -> i32 =
            std::mem::transmute(dev.slot(47));
        f(dev.as_ptr(), vp)
    };
    if hr < 0 {
        bail!("D3D9 SetViewport failed ({hr:#x})");
    }
    Ok(())
}

fn dev_begin_scene(dev: &ComPtr) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::BeginScene` is slot 41 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom) -> i32 = std::mem::transmute(dev.slot(41));
        f(dev.as_ptr())
    };
    if hr < 0 {
        bail!("D3D9 BeginScene failed ({hr:#x})");
    }
    Ok(())
}

fn dev_end_scene(dev: &ComPtr) {
    // SAFETY: `IDirect3DDevice9::EndScene` is slot 42 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom) -> i32 = std::mem::transmute(dev.slot(42));
        let _ = f(dev.as_ptr());
    }
}

fn dev_clear(dev: &ComPtr, argb: u32) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::Clear` is slot 43 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(
            *mut RawCom,
            u32,
            *const c_void,
            u32,
            u32,
            f32,
            u32,
        ) -> i32 = std::mem::transmute(dev.slot(43));
        f(
            dev.as_ptr(),
            0,
            std::ptr::null(),
            D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER,
            argb,
            1.0,
            0,
        )
    };
    if hr < 0 {
        bail!("D3D9 Clear failed ({hr:#x})");
    }
    Ok(())
}

fn dev_set_rs(dev: &ComPtr, state: u32, val: u32) {
    // SAFETY: `IDirect3DDevice9::SetRenderState` is slot 57 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32) -> i32 =
            std::mem::transmute(dev.slot(57));
        let _ = f(dev.as_ptr(), state, val);
    }
}

fn dev_set_texture(dev: &ComPtr, stage: u32, tex: *mut RawCom) {
    // SAFETY: `IDirect3DDevice9::SetTexture` is slot 65 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(65));
        let _ = f(dev.as_ptr(), stage, tex);
    }
}

fn dev_set_sampler(dev: &ComPtr, stage: u32, ty: u32, val: u32) {
    // SAFETY: `IDirect3DDevice9::SetSamplerState` is slot 69 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, u32) -> i32 =
            std::mem::transmute(dev.slot(69));
        let _ = f(dev.as_ptr(), stage, ty, val);
    }
}

fn dev_set_decl(dev: &ComPtr, decl: &ComPtr) {
    // SAFETY: `IDirect3DDevice9::SetVertexDeclaration` is slot 87 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(87));
        let _ = f(dev.as_ptr(), decl.as_ptr());
    }
}

fn dev_set_vs(dev: &ComPtr, vs: &ComPtr) {
    // SAFETY: `IDirect3DDevice9::SetVertexShader` is slot 92 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(92));
        let _ = f(dev.as_ptr(), vs.as_ptr());
    }
}

fn dev_set_ps(dev: &ComPtr, ps: &ComPtr) {
    // SAFETY: `IDirect3DDevice9::SetPixelShader` is slot 107 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(107));
        let _ = f(dev.as_ptr(), ps.as_ptr());
    }
}

fn dev_set_vs_consts(dev: &ComPtr, start_reg: u32, floats: &[f32], vec4_count: u32) {
    // SAFETY: `IDirect3DDevice9::SetVertexShaderConstantF` is slot 94 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *const f32, u32) -> i32 =
            std::mem::transmute(dev.slot(94));
        let _ = f(dev.as_ptr(), start_reg, floats.as_ptr(), vec4_count);
    }
}

fn dev_set_ps_consts(dev: &ComPtr, start_reg: u32, floats: &[f32], vec4_count: u32) {
    // SAFETY: `IDirect3DDevice9::SetPixelShaderConstantF` is slot 109 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *const f32, u32) -> i32 =
            std::mem::transmute(dev.slot(109));
        let _ = f(dev.as_ptr(), start_reg, floats.as_ptr(), vec4_count);
    }
}

fn dev_set_stream(dev: &ComPtr, vb: &ComPtr, stride: u32) {
    // SAFETY: `IDirect3DDevice9::SetStreamSource` is slot 100 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, *mut RawCom, u32, u32) -> i32 =
            std::mem::transmute(dev.slot(100));
        let _ = f(dev.as_ptr(), 0, vb.as_ptr(), 0, stride);
    }
}

fn dev_set_indices(dev: &ComPtr, ib: &ComPtr) {
    // SAFETY: `IDirect3DDevice9::SetIndices` is slot 104 in `d3d9.h`.
    unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(104));
        let _ = f(dev.as_ptr(), ib.as_ptr());
    }
}

fn dev_draw_prim(dev: &ComPtr, prim_type: u32, start_vert: u32, prim_count: u32) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::DrawPrimitive` is slot 81 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, u32) -> i32 =
            std::mem::transmute(dev.slot(81));
        f(dev.as_ptr(), prim_type, start_vert, prim_count)
    };
    if hr < 0 {
        bail!("D3D9 DrawPrimitive failed ({hr:#x})");
    }
    Ok(())
}

fn dev_draw_indexed(
    dev: &ComPtr,
    prim_type: u32,
    base_vertex: i32,
    num_vertices: u32,
    start_index: u32,
    prim_count: u32,
) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::DrawIndexedPrimitive` is slot 82 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, i32, u32, u32, u32, u32) -> i32 =
            std::mem::transmute(dev.slot(82));
        f(
            dev.as_ptr(),
            prim_type,
            base_vertex,
            0,
            num_vertices,
            start_index,
            prim_count,
        )
    };
    if hr < 0 {
        bail!("D3D9 DrawIndexedPrimitive failed ({hr:#x})");
    }
    Ok(())
}

fn dev_draw_prim_up(
    dev: &ComPtr,
    prim_type: u32,
    prim_count: u32,
    verts: *const c_void,
    stride: u32,
) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::DrawPrimitiveUP` is slot 83 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, u32, u32, *const c_void, u32) -> i32 =
            std::mem::transmute(dev.slot(83));
        f(dev.as_ptr(), prim_type, prim_count, verts, stride)
    };
    if hr < 0 {
        bail!("D3D9 DrawPrimitiveUP failed ({hr:#x})");
    }
    Ok(())
}

fn readback_rt_bgra(
    dev: &ComPtr,
    rt: *mut RawCom,
    sysmem: *mut RawCom,
    w: u32,
    h: u32,
    out: &mut Vec<u8>,
) -> Result<()> {
    // SAFETY: `IDirect3DDevice9::GetRenderTargetData` is slot 32 in `d3d9.h`.
    let hr = unsafe {
        let f: unsafe extern "system" fn(*mut RawCom, *mut RawCom, *mut RawCom) -> i32 =
            std::mem::transmute(dev.slot(32));
        f(dev.as_ptr(), rt, sysmem)
    };
    if hr < 0 {
        bail!("D3D9 GetRenderTargetData failed ({hr:#x})");
    }
    let mut locked = D3dLockedRect::default();
    // SAFETY: `IDirect3DSurface9::LockRect` is slot 13 in `d3d9.h`.
    let hr_lock = unsafe {
        let lock_fn: unsafe extern "system" fn(
            *mut RawCom,
            *mut D3dLockedRect,
            *const c_void,
            u32,
        ) -> i32 = std::mem::transmute(*((*sysmem).vtbl.add(13)));
        lock_fn(sysmem, &raw mut locked, std::ptr::null(), D3DLOCK_READONLY)
    };
    if hr_lock < 0 || locked.bits.is_null() {
        bail!("D3D9 surface LockRect failed ({hr_lock:#x})");
    }
    let row_bytes = (w as usize) * 4;
    let total = row_bytes * (h as usize);
    out.resize(total, 0);
    let pitch = locked.pitch.max(0) as usize;
    if pitch == row_bytes {
        // SAFETY: Contiguous tightly-packed BGRA8 surface of `total` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(locked.bits, out.as_mut_ptr(), total);
        }
    } else {
        for y in 0..h as usize {
            if let Some(dst_row) = out.get_mut(y * row_bytes..(y + 1) * row_bytes) {
                // SAFETY: Row `y` starts at `y * pitch` and contains `row_bytes` readable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        locked.bits.add(y * pitch),
                        dst_row.as_mut_ptr(),
                        row_bytes,
                    );
                }
            }
        }
    }
    // SAFETY: `IDirect3DSurface9::UnlockRect` is slot 14 in `d3d9.h`.
    unsafe {
        let unlock_fn: unsafe extern "system" fn(*mut RawCom) -> i32 =
            std::mem::transmute(*((*sysmem).vtbl.add(14)));
        let _ = unlock_fn(sysmem);
    }
    Ok(())
}
