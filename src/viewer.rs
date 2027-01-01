//! Offscreen 3D renderer for models (wgpu, Vulkan by default). The scene is
//! drawn into a texture that the window shows as an image.
//!
//! Conventions: model space is the game's (right-handed, Z up). Clip space is
//! wgpu's (Y up, depth 0..1), which matches Direct3D 9. Colours are written
//! straight into a non-sRGB target, i.e. gamma space with no conversion, the
//! way Direct3D 9 renders without the sRGB write state.

use crate::model::{Model, Surface};
use crate::modelindex::{MaterialState, SurfaceTextures};
use crate::modeltex::{MipLevel, TexImage};
use bytemuck::{Pod, Zeroable};
use eframe::egui::{self, TextureId};
use eframe::egui_wgpu::{self, RenderState, wgpu};
use glam::{Mat4, Vec3, Vec4};
use eframe::egui::mutex::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVertex {
    pos: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [u8; 4],
    /// `[tint_r, tint_g, tint_b, multi_layer_blend_weight]`
    tint: [u8; 4],
    /// `[alpha_test (0..=3), pass_mode (0..=4), surf_bits (bit0=lmap, bit1=layer2, bit2=water, bit3=foliage), 0]`
    flags: [u8; 4],
    /// tangent xyz and the bitangent sign
    tangent: [f32; 4],
    /// envMapParms (Fresnel minimum, maximum, exponent) of the surface's material
    params: [f32; 4],
    /// Baked lightmap UV (`GfxWorld` `lmapCoord`, falls back to `uv`).
    lmap_uv: [f32; 2],
}

/// Map sun, sky dome, and atmospheric distance fog settings.
#[derive(Clone, Copy, Debug)]
pub struct Atmosphere {
    /// Unit vector pointing toward the sun in world space.
    pub sun_dir: [f32; 3],
    /// Linear sun diffuse RGB tint (peak ~1.0).
    pub sun_color: [f32; 3],
    /// Linear sky zenith RGB color.
    pub sky_color: [f32; 3],
    /// Linear horizon & distance fog RGB color.
    pub fog_color: [f32; 3],
    /// Distance where atmospheric fog begins.
    pub fog_start: f32,
    /// Characteristic atmospheric fog decay distance.
    pub fog_dist: f32,
    /// Maximum fog blend factor (0..1).
    pub fog_opacity: f32,
}

type Uniforms = crate::render_scene::D3dGlobals;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shading {
    Lit,
    Normals,
    UvChecker,
    UvColor,
    VertexColor,
    Surfaces,
    Textured,
    Lightmap,
    Albedo,
    Specular,
}

impl Shading {
    pub const ALL: [(Shading, &'static str); 10] = [
        (Shading::Textured, "Game Lit"),
        (Shading::Lit, "Clay"),
        (Shading::Lightmap, "Lightmap"),
        (Shading::Albedo, "Albedo"),
        (Shading::Normals, "Normals"),
        (Shading::Specular, "Specular"),
        (Shading::UvChecker, "UV Grid"),
        (Shading::UvColor, "UV Map"),
        (Shading::VertexColor, "Vertex Colors"),
        (Shading::Surfaces, "Materials"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Cull {
    /// Use each material's own setting (textured shading), back-face culling otherwise.
    Material,
    None,
    Back,
    Front,
}

impl Cull {
    pub const ALL: [(Cull, &'static str); 4] = [(Cull::Material, "Cull: material"), (Cull::None, "No culling"), (Cull::Back, "Cull back"), (Cull::Front, "Cull front")];
}

/// What kind of light a marker stands for (they are drawn differently and can be switched on and off by kind).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LightClass {
    /// The sun: an arrow from the marker's position towards the sun, ending in a disc.
    Sun,
    Omni,
    Spot,
    /// A hero-only light (lights the player and weapon models).
    Hero,
}

impl LightClass {
    pub const ALL: [LightClass; 4] = [LightClass::Sun, LightClass::Omni, LightClass::Spot, LightClass::Hero];

    pub fn bit(self) -> u8 {
        1 << self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            LightClass::Sun => "sun",
            LightClass::Omni => "omni",
            LightClass::Spot => "spot",
            LightClass::Hero => "hero",
        }
    }
}

/// A light of the map as the viewer draws it: a marker in the light's colour (a diamond; a square for hero lights), a line along
/// a spot's axis, and the sun as an arrow. All in model space.
#[derive(Clone, Debug)]
pub struct LightMarker {
    pub pos: [f32; 3],
    /// Linear colour; only its hue and relative brightness are used (the largest channel is scaled to 1).
    pub color: [f32; 3],
    /// A spot's axis, or the way from `pos` to the sun.
    pub dir: [f32; 3],
    /// Reach in model units; for the sun the length of the arrow.
    pub radius: f32,
    pub class: LightClass,
    /// Half the opening angle of a spot's cone, in radians.
    pub half_angle: f32,
}

/// Which lights are drawn.
#[derive(Clone, Copy, Debug)]
pub struct LightView {
    pub show: bool,
    /// Bit `LightClass::bit` for each kind drawn.
    pub mask: u8,
    /// A light (index into the markers) to draw with its reach (rings, and a spot's cone) and an outline.
    pub highlight: Option<usize>,
}

impl Default for LightView {
    fn default() -> Self {
        LightView { show: false, mask: 0xF, highlight: None }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LightVertex {
    pos: [f32; 3],
    color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub dist: f32,
    pub target: Vec3,
    pub radius: f32,
}

/// Standard Radiant/Blender camera orientation presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraPreset {
    Perspective,
    TopXy,
    FrontXz,
    SideYz,
}

impl CameraPreset {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Perspective, "Persp"),
        (Self::TopXy, "XY"),
        (Self::FrontXz, "XZ"),
        (Self::SideYz, "YZ"),
    ];

    pub fn apply(self, cam: &mut Camera) {
        match self {
            Self::Perspective => {
                cam.yaw = -0.7;
                cam.pitch = 0.35;
            }
            Self::TopXy => {
                cam.yaw = -std::f32::consts::FRAC_PI_2;
                cam.pitch = 1.49;
            }
            Self::FrontXz => {
                cam.yaw = -std::f32::consts::FRAC_PI_2;
                cam.pitch = 0.0;
            }
            Self::SideYz => {
                cam.yaw = 0.0;
                cam.pitch = 0.0;
            }
        }
    }
}

/// Draws a compact 3D X/Y/Z orientation triad in the bottom-right corner of a viewport.
pub fn draw_orientation_triad(
    painter: &egui::Painter,
    rect: egui::Rect,
    camera: &Camera,
    markers: &crate::theme::MarkerColors,
) {
    let (_, right, up) = camera.axes();
    let center = egui::Pos2::new(rect.right() - 40.0, rect.bottom() - 40.0);
    let len = 24.0;
    painter.circle_filled(center, 28.0, egui::Color32::from_rgba_unmultiplied(markers.viewport_bg[0], markers.viewport_bg[1], markers.viewport_bg[2], 175));
    let axes = [
        (Vec3::X, "X", egui::Color32::from_rgb(markers.gizmo_x[0], markers.gizmo_x[1], markers.gizmo_x[2])),
        (Vec3::Y, "Y", egui::Color32::from_rgb(markers.gizmo_y[0], markers.gizmo_y[1], markers.gizmo_y[2])),
        (Vec3::Z, "Z", egui::Color32::from_rgb(markers.gizmo_z[0], markers.gizmo_z[1], markers.gizmo_z[2])),
    ];
    for (axis, label, col) in axes {
        let sx = axis.dot(right) * len;
        let sy = -axis.dot(up) * len;
        let tip = egui::Pos2::new(center.x + sx, center.y + sy);
        painter.line_segment([center, tip], egui::Stroke::new(2.0, col));
        let lbl_pos = egui::Pos2::new(center.x + sx * 1.28, center.y + sy * 1.28);
        painter.text(lbl_pos, egui::Align2::CENTER_CENTER, label, egui::FontId::monospace(9.5), col);
    }
}

const FOV_Y: f32 = 50.0 * std::f32::consts::PI / 180.0;

impl Default for Camera {
    fn default() -> Self {
        Self { yaw: -0.7, pitch: 0.35, dist: 5.0, target: Vec3::ZERO, radius: 1.0 }
    }
}

impl Camera {
    pub fn fit(&mut self, lo: [f32; 3], hi: [f32; 3]) {
        let (lo, hi) = (Vec3::from(lo), Vec3::from(hi));
        self.target = (lo + hi) * 0.5;
        self.radius = ((hi - lo).length() * 0.5).max(0.01);
        self.dist = self.radius / (FOV_Y * 0.5).tan() * 1.15;
        self.yaw = -0.7;
        self.pitch = 0.35;
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.5, 1.5);
    }

    pub fn zoom(&mut self, scroll: f32) {
        self.dist = (self.dist * (-scroll * 0.0025).exp()).clamp(self.radius * 0.004, self.radius * 60.0);
    }

    pub fn axes(&self) -> (Vec3, Vec3, Vec3) {
        let (sy, cy, sp, cp) = (self.yaw.sin(), self.yaw.cos(), self.pitch.sin(), self.pitch.cos());
        let dir = Vec3::new(cp * cy, cp * sy, sp); // from target towards the eye
        let right = Vec3::Z.cross(dir).normalize_or_zero();
        let right = if right == Vec3::ZERO { Vec3::Y } else { right };
        let up = dir.cross(right).normalize();
        (dir, right, up)
    }

    pub fn pan(&mut self, dx: f32, dy: f32, viewport_h: f32) {
        let (_, right, up) = self.axes();
        let k = 2.0 * self.dist * (FOV_Y * 0.5).tan() / viewport_h.max(1.0);
        self.target += (-right * dx + up * dy) * k;
    }

    /// The eye position in world space.
    pub fn eye(&self) -> Vec3 {
        let (dir, _, _) = self.axes();
        self.target + dir * self.dist
    }

    /// Rotates the camera in place around its current eye position (first-person mouse look).
    pub fn look(&mut self, dx: f32, dy: f32, sensitivity: f32) {
        let eye = self.eye();
        self.yaw -= dx * sensitivity;
        self.pitch = (self.pitch + dy * sensitivity).clamp(-1.54, 1.54);
        let (dir, _, _) = self.axes();
        self.target = eye - dir * self.dist;
    }

    /// Translates the camera along its look direction (`forward_amt`), strafe vector (`right_amt`), and world Z (`up_amt`).
    pub fn fly(&mut self, forward_amt: f32, right_amt: f32, up_amt: f32) {
        let (dir, right, _) = self.axes();
        let forward = -dir;
        self.target += forward * forward_amt + right * right_amt + Vec3::Z * up_amt;
    }

    /// The eye position and the camera's right and up vectors in the world (for camera-facing sprites).
    pub fn eye_axes(&self) -> (Vec3, Vec3, Vec3) {
        let (dir, right, up) = self.axes();
        (self.target + dir * self.dist, right, up)
    }

    /// Where a model-space point lands in a viewport of `size` pixels (origin top left); None behind the camera.
    pub fn project(&self, p: [f32; 3], size: (u32, u32)) -> Option<[f32; 2]> {
        let (vp, _, _) = self.matrices(size.0.max(1) as f32 / size.1.max(1) as f32);
        let c = vp * Vec4::new(p[0], p[1], p[2], 1.0);
        if c.w <= 0.1 {
            return None;
        }
        let (x, y) = (c.x / c.w, c.y / c.w);
        Some([(x * 0.5 + 0.5) * size.0 as f32, (0.5 - y * 0.5) * size.1 as f32])
    }

    /// A view ray through a viewport pixel (origin top left, `size` in pixels): a point on the near plane and a unit
    /// direction into the scene.
    pub fn ray(&self, p: [f32; 2], size: (u32, u32)) -> (Vec3, Vec3) {
        let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let inv = self.matrices(w / h).0.inverse();
        let at = |z: f32| {
            let c = inv * Vec4::new(2.0 * p[0] / w - 1.0, 1.0 - 2.0 * p[1] / h, z, 1.0);
            c.truncate() / c.w
        };
        // Infinite Reversed-Z: NDC z = 1.0 is the near plane, z = 0.5 is 2*near along the ray (finite, never /0).
        let (near, mid) = (at(1.0), at(0.5));
        (near, (mid - near).normalize_or_zero())
    }

    fn matrices(&self, aspect: f32) -> (Mat4, Vec3, Vec3) {
        self.matrices_with_fov(aspect, FOV_Y)
    }

    pub(crate) fn matrices_for_backend(&self, aspect: f32, fov_y: f32) -> (Mat4, Vec3, Vec3) {
        self.matrices_with_fov(aspect, fov_y)
    }

    fn matrices_with_fov(&self, aspect: f32, fov_y: f32) -> (Mat4, Vec3, Vec3) {
        let (dir, right, up) = self.axes();
        let eye = self.target + dir * self.dist;
        let view = glam::camera::rh::view::look_at_mat4(eye, self.target, up);
        // Retail CoD uses `r_znear = 4.0` inches on maps; keep tiny near only for standalone props/weapons.
        let map_near_floor = if self.radius >= 500.0 { 3.0 } else { 0.05 };
        let near = (self.dist * 0.005)
            .min(4.0)
            .max(self.radius * 0.0005)
            .min(self.dist * 0.2)
            .max(map_near_floor);
        // Infinite Reversed-Z (near -> 1.0, infinity -> 0.0) in 32-bit float depth:
        // eliminates out-of-map Z-fighting and never far-clips distant terrain or skybox backdrops.
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(fov_y, aspect.max(0.05), near);
        // Key light from above-left of the viewer, so shapes read the same from any angle.
        let light = (dir + right * -0.5 + up * 0.8).normalize();
        (proj * view, eye, light)
    }
}

/// Six view-frustum planes extracted from a DirectX-convention (`0 <= z <= w`) `view_proj` matrix.
/// Each plane `(a, b, c, d)` satisfies `a*x + b*y + c*z + d >= 0` for points inside the frustum.
#[derive(Clone, Copy, Debug)]
pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    #[must_use]
    pub fn from_view_proj(vp: Mat4) -> Self {
        let r0 = vp.row(0);
        let r1 = vp.row(1);
        let r2 = vp.row(2);
        let r3 = vp.row(3);
        let norm = |p: Vec4| {
            let len = p.truncate().length();
            if len > 1e-6 { p / len } else { p }
        };
        Self {
            planes: [
                norm(r3 + r0), // left
                norm(r3 - r0), // right
                norm(r3 + r1), // bottom
                norm(r3 - r1), // top
                norm(r2),      // near (z >= 0)
                norm(r3 - r2), // far  (z <= w)
            ],
        }
    }

    /// Returns `true` when the axis-aligned box `[min, max]` intersects or lies inside the frustum.
    #[must_use]
    pub fn intersects_aabb(&self, min: Vec3, max: Vec3) -> bool {
        if !(min.x <= max.x && min.y <= max.y && min.z <= max.z) {
            return true;
        }
        for p in &self.planes {
            let px = if p.x >= 0.0 { max.x } else { min.x };
            let py = if p.y >= 0.0 { max.y } else { min.y };
            let pz = if p.z >= 0.0 { max.z } else { min.z };
            if p.x * px + p.y * py + p.z * pz + p.w < 0.0 {
                return false;
            }
        }
        true
    }
}

struct SurfaceDraw {
    vbuf: usize,
    /// First vertex of the surface within its vertex buffer.
    base: u32,
    textures: [Option<String>; 5],
    state: Option<MaterialState>,
    is_water: bool,
    first_index: u32,
    index_count: u32,
    first_edge: u32,
    edge_count: u32,
    /// Cached world-space AABB `[min, max]` for fast CPU view-frustum culling.
    bounds: [Vec3; 2],
}

/// A vertex of an effect quad: position, texture coordinate and colour (RGBA).
#[derive(Clone, Copy, Debug)]
pub struct FxVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

/// Effect quads of one material, drawn after the scene in the order given, depth tested but not written.
#[derive(Clone)]
pub struct FxBatch {
    /// The colour image; `None` draws a soft round spot.
    pub texture: Option<String>,
    /// Blend and alpha test; `None` is ordinary alpha blending.
    pub state: Option<MaterialState>,
    /// Triangles, three vertices each.
    pub vertices: Vec<FxVertex>,
}

/// A model an effect places: its mesh, materials and placement (the columns of `axis` are forward, left, up).
pub struct FxModel<'a> {
    pub model: &'a Model,
    pub textures: &'a [SurfaceTextures],
    pub states: &'a [Option<MaterialState>],
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
    pub scale: f32,
}

struct FxModelDraws {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// (first index, count, pipeline, texture keys)
    draws: Vec<(u32, u32, PipeKey, [Option<String>; 5])>,
}

/// Name under which the soft round spot is kept with the textures.
pub const SOFT_SPOT: &str = "*soft";

struct FxDraws {
    vertices: wgpu::Buffer,
    /// (first vertex, count, pipeline, texture key)
    draws: Vec<(u32, u32, PipeKey, [Option<String>; 5])>,
}

struct Scene {
    vertices: Vec<wgpu::Buffer>,
    /// CPU copy of each vertex buffer, so a pose can rewrite positions without rebuilding the scene.
    cpu: Vec<Vec<GpuVertex>>,
    indices: wgpu::Buffer,
    edges: wgpu::Buffer,
    draws: Vec<SurfaceDraw>,
}

struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    depth: wgpu::TextureView,
    id: Option<TextureId>,
    size: (u32, u32),
}

/// The colours the renderer takes from the theme: the viewport clear colour, the light markers' ink and outline, and
/// the palette the multi-surface tints cycle through.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderChrome {
    pub viewport_bg: [u8; 3],
    pub ink: [u8; 4],
    pub highlight: [u8; 4],
    pub surface_palette: Vec<[u8; 3]>,
}

impl Default for RenderChrome {
    fn default() -> Self {
        RenderChrome {
            viewport_bg: [23, 23, 26],
            ink: [5, 5, 8, 255],
            highlight: [255, 255, 255, 255],
            surface_palette: PALETTE.to_vec(),
        }
    }
}

impl RenderChrome {
    pub fn from_theme(theme: &crate::theme::Theme) -> Self {
        RenderChrome {
            viewport_bg: theme.markers.viewport_bg,
            ink: [theme.markers.viewport_bg[0] / 8, theme.markers.viewport_bg[1] / 8, theme.markers.viewport_bg[2] / 8, 255],
            highlight: theme.markers.light_outline,
            surface_palette: theme.markers.surface_palette.clone(),
        }
    }
}

pub struct Viewer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Option<Arc<RwLock<egui_wgpu::Renderer>>>,
    layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    textures: HashMap<String, GpuTex>,
    tex_bytes: u64,
    tex_tick: u64,
    groups: HashMap<[Option<String>; 5], wgpu::BindGroup>,
    samplers: [wgpu::Sampler; 4],
    white: GpuTex,
    flat_normal: GpuTex,
    black: GpuTex,
    features: u32,
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<PipeKey, wgpu::RenderPipeline>,
    lines: wgpu::RenderPipeline,
    /// Optional hardware `PolygonMode::Line` wireframe pipeline (when supported by the Vulkan/wgpu device).
    wire_pipe: Option<wgpu::RenderPipeline>,
    /// Light markers: filled shapes and lines, each drawn once without the depth test (faint) and once with it.
    light_pipes: [wgpu::RenderPipeline; 4],
    sky_pipe: wgpu::RenderPipeline,
    lights: Vec<LightMarker>,
    light_view: LightView,
    /// Optional map sun, sky dome, and atmospheric distance fog.
    atmosphere: Option<Atmosphere>,
    /// Optional procedural studio sky gradient `(zenith_rgb, horizon_rgb)` when `atmosphere` is `None`.
    studio_sky: Option<([f32; 3], [f32; 3])>,
    /// Active `.vision` post-processing & filmic color-grading state.
    vision: crate::vision::VisionSettings,
    /// Active graphics quality preset & LOD bias state (`Extra` by default = 1:1 in-game fidelity).
    quality: crate::render_scene::RenderQuality,
    /// Optional reference ground grid `(spacing, half_extent)` on `Z = 0`.
    grid: Option<(f32, f32)>,
    /// Cached GPU buffer for `grid` keyed by `(spacing_bits, extent_bits, cx_bits, cy_bits)`.
    grid_cache: Option<((u32, u32, u32, u32), wgpu::Buffer, u32)>,
    /// Vertical field of view in radians (defaults to 50°).
    fov_y: f32,
    /// Last render pass CPU submission time in milliseconds.
    last_render_ms: f32,
    /// Draw calls recorded in the last render pass.
    last_draw_calls: usize,
    /// Surfaces culled by view-frustum testing in the last render pass.
    last_culled_draws: usize,
    uniforms: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    target: Option<Target>,
    scene: Option<Scene>,
    fx_pipelines: HashMap<PipeKey, wgpu::RenderPipeline>,
    fx: Option<FxDraws>,
    fx_models: Option<FxModelDraws>,
    /// The theme's render colours; `set_chrome` from the UI, the built-in dark look when headless.
    chrome: RenderChrome,
    requested_backend: crate::render_scene::RenderBackend,
    active_backend: crate::render_scene::RenderBackend,
    backend_dirty: bool,
    backend_note: Option<String>,
    mirror: crate::render_scene::CpuSceneMirror,
    prepared_d3d: Option<crate::render_scene::PreparedD3dScene>,
    fx_batches_cpu: Vec<FxBatch>,
    d3d11: Option<crate::d3d11::D3d11Renderer>,
    start_time: std::time::Instant,
}

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const SHADER: &str = r#"
struct U {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light_time: vec4<f32>,
    eye_mode: vec4<f32>,
    sun_fog: vec4<f32>,
    sky_fog: vec4<f32>,
    fog_col: vec4<f32>,
    feat_counts: vec4<f32>,
    surf_params: vec4<f32>,
    surf_extra: vec4<f32>,
    dyn_pos_rad: array<vec4<f32>, 8>,
    dyn_col_spot: array<vec4<f32>, 8>,
    dyn_dir_inner: array<vec4<f32>, 8>,
    vision_film: vec4<f32>,
    vision_light: vec4<f32>,
    vision_dark: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var ntex: texture_2d<f32>;
@group(1) @binding(2) var stex: texture_2d<f32>;
@group(1) @binding(3) var ltex: texture_2d<f32>;
@group(1) @binding(4) var tex2: texture_2d<f32>;
@group(1) @binding(5) var samp: sampler;
@group(1) @binding(6) var lmap_samp: sampler;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) tint: vec4<f32>,
    @location(5) flags: vec4<u32>,
    @location(6) tangent: vec4<f32>,
    @location(7) params: vec4<f32>,
    @location(8) lmap_uv: vec2<f32>,
};
struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) tint: vec4<f32>,
    @location(4) world: vec3<f32>,
    @location(5) @interpolate(flat) flags: vec4<u32>,
    @location(6) tangent: vec4<f32>,
    @location(7) @interpolate(flat) params: vec4<f32>,
    @location(8) lmap_uv: vec2<f32>,
};

@vertex
fn vs_main(i: VIn) -> VOut {
    var o: VOut;
    var p = i.pos;
    // Live foliage wind sway when surf_bits bit 3 is set.
    if ((i.flags.z & 8u) != 0u) {
        let t = u.light_time.w;
        let phase = t * 1.85 + p.x * 0.032 + p.y * 0.027;
        let sway = (sin(phase) + 0.45 * sin(phase * 2.3 + p.z * 0.05)) * 1.65;
        p.x = p.x + sway;
        p.y = p.y + sway * 0.65;
    }
    o.clip = u.view_proj * vec4<f32>(p, 1.0);
    o.normal = i.normal;
    o.uv = i.uv;
    o.color = i.color;
    o.tint = i.tint;
    o.world = p;
    o.flags = i.flags;
    o.tangent = i.tangent;
    o.params = i.params;
    o.lmap_uv = i.lmap_uv;
    return o;
}

fn apply_vision_grade(rgb: vec3<f32>) -> vec3<f32> {
    if (u.vision_dark.w < 0.5) {
        return rgb;
    }
    let lum = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));
    let vmode = u32(u.vision_light.w + 0.5);
    if (vmode == 2u) {
        let heat = clamp(pow(clamp(lum * 1.25, 0.0, 1.0), 0.78), 0.0, 1.0);
        let cold = vec3<f32>(0.05, 0.08, 0.22);
        let mid  = vec3<f32>(0.45, 0.55, 0.72);
        let hot  = vec3<f32>(1.00, 0.98, 0.88);
        return select(mix(mid, hot, (heat - 0.5) * 2.0), mix(cold, mid, heat * 2.0), heat < 0.5);
    }
    var c = mix(rgb, vec3<f32>(lum), clamp(u.vision_film.z, 0.0, 1.0));
    let tint = mix(u.vision_dark.xyz, u.vision_light.xyz, clamp(lum, 0.0, 1.0));
    c = c * tint;
    c = (c - vec3<f32>(0.5)) * u.vision_film.y + vec3<f32>(0.5 + u.vision_film.x);
    let hi = max(lum - 0.62, 0.0);
    c = c + c * (hi * u.vision_film.w * 0.85);
    if (vmode == 1u) {
        c = vec3<f32>(1.0) - clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    } else if (vmode == 3u) {
        let nvg = clamp(dot(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(0.30, 0.59, 0.11)) * 1.35, 0.0, 1.0);
        c = vec3<f32>(nvg * 0.28, nvg, nvg * 0.34);
    }
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn unpack_cod_normal(nm: vec4<f32>) -> vec3<f32> {
    let is_bc5 = nm.a > 0.992 && (abs(nm.r - nm.g) > 0.003 || abs(nm.r - 0.5) > 0.003);
    let xy = select(vec2<f32>(nm.a, nm.g) * 2.0 - vec2<f32>(1.0), nm.rg * 2.0 - vec2<f32>(1.0), is_bc5);
    let z = sqrt(clamp(1.0 - dot(xy, xy), 0.0, 1.0));
    return vec3<f32>(xy, z);
}

@fragment
fn fs_main(i: VOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let mode = u32(u.eye_mode.w + 0.5);
    var n_geom = select(vec3<f32>(0.0, 0.0, 1.0), normalize(i.normal), length(i.normal) > 1e-5);
    if (!front) { n_geom = -n_geom; }
    let L_sun = select(vec3<f32>(0.35, -0.45, 0.82), normalize(u.light_time.xyz), length(u.light_time.xyz) > 1e-5);

    if (mode == 1u) { return vec4<f32>(n_geom * 0.5 + vec3<f32>(0.5), 1.0); }
    if (mode == 2u) {
        let cell = floor(i.uv * 16.0);
        let chk = abs((cell.x + cell.y) % 2.0);
        let c = mix(0.24, 0.82, chk);
        let d = clamp(dot(n_geom, L_sun), 0.0, 1.0) * 0.55 + 0.45;
        return vec4<f32>(vec3<f32>(c * d), 1.0);
    }
    if (mode == 3u) { return vec4<f32>(fract(i.uv.x), fract(i.uv.y), 0.25, 1.0); }
    if (mode == 4u) { return vec4<f32>(i.color.rgb, 1.0); }
    if (mode == 5u) {
        let d = clamp(dot(n_geom, L_sun), 0.0, 1.0) * 0.65 + 0.35;
        return vec4<f32>(i.tint.rgb * d, 1.0);
    }
    if (mode == 0u) {
        let ndl = clamp(dot(n_geom, L_sun), 0.0, 1.0);
        let clay = vec3<f32>(0.28 + 0.68 * ndl);
        return vec4<f32>(sqrt(clamp(clay, vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
    }

    // Mode 6+: Full CoD Game-Client Textured Shading & Diagnostic Buffer Views (1:1 parity with D3D9/D3D11)
    let has_lmap = (i.flags.z & 1u) != 0u;
    let has_layer2 = (i.flags.z & 2u) != 0u;
    let is_water = (i.flags.z & 4u) != 0u;

    var tex0 = textureSample(tex, samp, i.uv);
    let tex_b = textureSample(tex2, samp, i.uv);
    let lm_sample = textureSample(ltex, lmap_samp, i.lmap_uv);
    let sp_sample = textureSample(stex, samp, i.uv);
    let nm_sample = textureSample(ntex, samp, i.uv);

    // Direct3D 9 alpha test: greater than 0, less than 128, or greater/equal 128.
    if (i.flags.x == 1u && tex0.a <= 0.004) { discard; }
    if (i.flags.x == 2u && tex0.a >= 0.5019608) { discard; }
    if (i.flags.x == 3u && tex0.a < 0.5019608) { discard; }

    // Multi-layer `*` terrain / concrete blending using vertex blend weight in `tint.a`.
    if (has_layer2) {
        let w = clamp(i.tint.a, 0.0, 1.0);
        let lum_a = dot(tex0.rgb, vec3<f32>(0.3, 0.59, 0.11));
        let lum_b = dot(tex_b.rgb, vec3<f32>(0.3, 0.59, 0.11));
        let h_blend = clamp(w * 1.25 + (lum_b - lum_a) * 0.22 * w * (1.0 - w), 0.0, 1.0);
        tex0 = vec4<f32>(mix(tex0.rgb, tex_b.rgb, h_blend), tex0.a);
    }

    if (mode == 8u) { return vec4<f32>(clamp(tex0.rgb * i.color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0); }
    if (mode == 7u) {
        if (has_lmap) {
            return vec4<f32>(clamp(lm_sample.rgb * 1.4, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
        }
        return vec4<f32>(0.18, 0.18, 0.22, 1.0);
    }
    if (mode == 9u) { return vec4<f32>(clamp(sp_sample.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0); }

    let to_eye = u.eye_mode.xyz - i.world;
    let view_dist = length(to_eye);
    let V = select(vec3<f32>(0.0, 0.0, 1.0), to_eye / view_dist, view_dist > 1e-4);

    let is_map = u.sun_fog.w > 0.5;
    var fog_f = 0.0;
    if (is_map) {
        let fog_d = max(view_dist - u.sky_fog.w, 0.0);
        fog_f = clamp((1.0 - exp(-fog_d / max(u.sun_fog.w, 100.0))) * u.fog_col.w, 0.0, 1.0);
    }

    // Retail pass modes (flags.y): 0 = lit, 1 = lit premul, 2 = multiply decal, 3 = emissive alpha, 4 = emissive additive/premul
    let pass_mode = i.flags.y;
    if (pass_mode >= 2u) {
        let base_col = clamp(tex0.rgb * i.color.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let out_a = tex0.a * i.color.a;
        if (pass_mode == 2u) {
            return vec4<f32>(mix(base_col, vec3<f32>(1.0), fog_f), out_a);
        }
        let fog_target = select(u.fog_col.xyz, vec3<f32>(0.0), pass_mode == 4u);
        let em_lin = mix(base_col * base_col, fog_target, fog_f);
        var out_em = apply_vision_grade(sqrt(clamp(em_lin, vec3<f32>(0.0), vec3<f32>(1.0))));
        if (pass_mode == 4u) { out_em = out_em * out_a; }
        return vec4<f32>(out_em, out_a);
    }

    // Tangent basis + normal mapping (dual-wave animated ripples on water surfaces).
    var N = n_geom;
    if (is_water) {
        let t = u.light_time.w;
        let wuv1 = i.uv * 0.42 + vec2<f32>(t * 0.032, t * 0.021);
        let wuv2 = i.uv * 0.73 - vec2<f32>(t * 0.024, -t * 0.029);
        let wn1 = unpack_cod_normal(textureSample(ntex, samp, wuv1));
        let wn2 = unpack_cod_normal(textureSample(ntex, samp, wuv2));
        let wn = normalize(vec3<f32>((wn1.xy + wn2.xy) * 0.65, wn1.z * wn2.z));
        let T = i.tangent.xyz - n_geom * dot(n_geom, i.tangent.xyz);
        let tlen = length(T);
        if (tlen > 1e-4) {
            let Tn = T / tlen;
            let B = cross(n_geom, Tn) * i.tangent.w;
            N = normalize(Tn * wn.x + B * wn.y + n_geom * wn.z);
        }
    } else if (u.feat_counts.x > 0.5) {
        let tn = unpack_cod_normal(nm_sample);
        let T = i.tangent.xyz - n_geom * dot(n_geom, i.tangent.xyz);
        let tlen = length(T);
        if (tlen > 1e-4) {
            let Tn = T / tlen;
            let B = cross(n_geom, Tn) * i.tangent.w;
            N = normalize(Tn * tn.x + B * tn.y + n_geom * tn.z);
        }
    }

    let base_srgb = select(tex0.rgb * i.color.rgb, vec3<f32>(0.16, 0.29, 0.36), is_water);
    let albedo = base_srgb * base_srgb;

    var spec_col = vec3<f32>(0.04);
    var gloss = select(0.18, 0.86, is_water);
    if (is_water) {
        spec_col = vec3<f32>(0.22, 0.25, 0.28);
    } else if (u.feat_counts.y > 0.5) {
        spec_col = max(sp_sample.rgb * sp_sample.rgb, vec3<f32>(0.02));
        gloss = clamp(sp_sample.a, 0.0, 1.0);
    }
    let spec_pow = exp2(9.37752 * gloss);
    let spec_norm = min((spec_pow + 2.0) * 0.04, 12.0);

    let sun_rgb = select(vec3<f32>(0.95, 0.94, 0.92), u.sun_fog.xyz, is_map);
    let sky_rgb = select(vec3<f32>(0.18, 0.24, 0.34), u.sky_fog.xyz, is_map);
    let gnd_rgb = select(vec3<f32>(0.10, 0.10, 0.12), u.fog_col.xyz * 0.45, is_map);

    let hemi = N.z * 0.5 + 0.5;
    let hemi_amb = mix(gnd_rgb, sky_rgb * 0.65 + vec3<f32>(0.08, 0.08, 0.09), hemi);
    var ambient = hemi_amb;
    var sun_shadow = 1.0;
    if (has_lmap) {
        let lm_lin = lm_sample.rgb * lm_sample.rgb * 2.2;
        let lm_str = clamp(u.feat_counts.w, 0.0, 1.0);
        ambient = mix(hemi_amb, lm_lin + vec3<f32>(0.035, 0.035, 0.04), lm_str);
        sun_shadow = mix(1.0, lm_sample.a, lm_str);
    }

    let ndl_sun = clamp(dot(N, L_sun), 0.0, 1.0);
    let H_sun = normalize(L_sun + V);
    let ndh_sun = clamp(dot(N, H_sun), 0.0, 1.0);
    var direct_diff = sun_rgb * (ndl_sun * 1.25 * sun_shadow);
    var direct_spec = sun_rgb * (pow(max(ndh_sun, 1e-4), spec_pow) * spec_norm * ndl_sun * sun_shadow) * spec_col;

    // Dynamic & Primary Omni / Spot / Hero Lights (up to 8 nearest per frame).
    for (var li = 0u; li < 8u; li = li + 1u) {
        let inv_rad = u.dyn_pos_rad[li].w;
        if (inv_rad > 0.0) {
            let to_light = u.dyn_pos_rad[li].xyz - i.world;
            let dist = length(to_light);
            let d_norm = dist * inv_rad;
            if (d_norm < 1.0 && dist > 1e-3) {
                let L = to_light / dist;
                var atten = (1.0 - d_norm * d_norm);
                atten = atten * atten;
                let cos_outer = u.dyn_col_spot[li].w;
                if (cos_outer > -1.5) {
                    let cos_cur = dot(-L, u.dyn_dir_inner[li].xyz);
                    let cone = clamp((cos_cur - cos_outer) * u.dyn_dir_inner[li].w, 0.0, 1.0);
                    atten = atten * cone * cone;
                }
                let ndl = clamp(dot(N, L), 0.0, 1.0);
                if (ndl > 0.0 && atten > 0.0) {
                    let lcol = u.dyn_col_spot[li].xyz * atten;
                    direct_diff = direct_diff + lcol * ndl;
                    let H = normalize(L + V);
                    let ndh = clamp(dot(N, H), 0.0, 1.0);
                    direct_spec = direct_spec + lcol * (pow(max(ndh, 1e-4), spec_pow) * spec_norm * ndl) * spec_col;
                }
            }
        }
    }

    let R = reflect(-V, N);
    let ndv = clamp(dot(N, V), 0.0, 1.0);
    let default_env = !is_water && (i.params.x >= 0.99) && (i.params.y >= 0.99);
    let f_min = select(i.params.x, 0.04, default_env);
    let f_max = select(select(select(0.04 + 0.32 * gloss, 0.85, is_water), i.params.y, i.params.y > 0.001), 0.25, default_env);
    let f_exp = select(select(4.0, i.params.z, i.params.z > 0.01), 4.0, default_env);
    let fresnel = mix(f_min, f_max, pow(1.0 - ndv, f_exp));
    let env_sky = mix(u.fog_col.xyz, sky_rgb * 1.2 + sun_rgb * pow(clamp(dot(R, L_sun), 0.0, 1.0), 24.0) * 0.5, clamp(R.z * 0.5 + 0.5, 0.0, 1.0));
    let env_tint = select(spec_col, vec3<f32>(0.22, 0.25, 0.28), is_water);
    let env_refl = env_sky * fresnel * env_tint * select(clamp(gloss * 1.25 + 0.15, 0.0, 1.0), 1.0, is_water);

    var lit = albedo * (ambient + direct_diff) + direct_spec + env_refl;
    if (is_map) {
        lit = mix(lit, u.fog_col.xyz, fog_f);
    }

    lit = lit / (vec3<f32>(1.0) + lit * 0.22);
    var out_rgb = apply_vision_grade(sqrt(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0))));
    let out_a = select(tex0.a * i.color.a, 0.88, is_water);
    if (pass_mode == 1u) {
        out_rgb = out_rgb * out_a;
    }
    return vec4<f32>(out_rgb, out_a);
}

// Effects: texture times vertex colour, unlit. flags.x is the alpha test, flags.y = 1 multiplies the colour by alpha (materials
// that blend with a source factor of one: additive and premultiplied effects fade through alpha too).
@fragment
fn fs_fx(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(tex, samp, i.uv) * i.color;
    if (i.flags.x == 1u && c.a <= 0.0) { discard; }
    if (i.flags.x == 2u && c.a >= 0.5019608) { discard; }
    if (i.flags.x == 3u && c.a < 0.5019608) { discard; }
    var rgb = c.rgb;
    if (i.flags.y == 1u) { rgb = rgb * c.a; }
    return vec4<f32>(rgb, c.a);
}

@fragment
fn fs_line(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(0.02, 0.02, 0.03, 1.0);
}

struct LIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};
struct LOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_light(i: LIn) -> LOut {
    var o: LOut;
    o.clip = u.view_proj * vec4<f32>(i.pos, 1.0);
    o.color = i.color;
    return o;
}

@fragment
fn fs_light(i: LOut) -> @location(0) vec4<f32> {
    return i.color;
}

@fragment
fn fs_light_ghost(i: LOut) -> @location(0) vec4<f32> {
    return vec4<f32>(i.color.rgb, i.color.a * 0.55);
}

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) vi: u32) -> SkyOut {
    var pos = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: SkyOut;
    let p = pos[vi];
    o.clip = vec4<f32>(p, 0.99999, 1.0);
    o.ndc = p;
    return o;
}

@fragment
fn fs_sky(i: SkyOut) -> @location(0) vec4<f32> {
    let far_clip = u.inv_view_proj * vec4<f32>(i.ndc, 1.0, 1.0);
    let denom = select(far_clip.w, 1e-6, abs(far_clip.w) < 1e-6);
    let far_world = far_clip.xyz / denom;
    let rd = normalize(far_world - u.eye_mode.xyz);
    let up = clamp(rd.z, 0.0, 1.0);
    let horizon = u.fog_col.rgb;
    let zenith = u.sky_fog.rgb;
    var sky = mix(horizon, zenith, pow(up, 0.55));
    if (rd.z < 0.0) {
        sky = mix(horizon, horizon * 0.42, clamp(-rd.z * 2.5, 0.0, 1.0));
    }
    if (u.sun_fog.w > 0.5) {
        let sdot = max(dot(rd, normalize(u.light_time.xyz)), 0.0);
        sky = sky + u.sun_fog.rgb * (pow(sdot, 16.0) * 0.18 + pow(sdot, 380.0) * 1.65);
    }
    sky = sky / (vec3<f32>(1.0) + sky * 0.22);
    return vec4<f32>(apply_vision_grade(sqrt(max(sky, vec3<f32>(0.0)))), 1.0);
}
"#;

const PALETTE: [[u8; 3]; 8] =
    [[235, 110, 100], [110, 180, 235], [140, 215, 130], [235, 200, 100], [190, 140, 230], [100, 215, 200], [235, 150, 190], [170, 170, 170]];

/// Everything that selects a pipeline: the Direct3D-style blend state, cull mode, depth test/write, and 4-level polygon offset.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct PipeKey {
    /// (source factor, destination factor, operation) in the engine's numbering; None = blending off
    blend: Option<(u8, u8, u8)>,
    /// 0 none, 1 back, 2 front
    cull: u8,
    depth_test: bool,
    depth_write: bool,
    /// Retail 4-level polygon offset (`0..=3`: decals level 1/2/3 vs opaque geometry).
    polyoffset_level: u8,
}

fn blend_factor(v: u8) -> wgpu::BlendFactor {
    match v {
        1 => wgpu::BlendFactor::Zero,
        2 => wgpu::BlendFactor::One,
        3 => wgpu::BlendFactor::Src,
        4 => wgpu::BlendFactor::OneMinusSrc,
        5 => wgpu::BlendFactor::SrcAlpha,
        6 => wgpu::BlendFactor::OneMinusSrcAlpha,
        7 => wgpu::BlendFactor::DstAlpha,
        8 => wgpu::BlendFactor::OneMinusDstAlpha,
        9 => wgpu::BlendFactor::Dst,
        10 => wgpu::BlendFactor::OneMinusDst,
        _ => wgpu::BlendFactor::One,
    }
}

fn blend_operation(v: u8) -> wgpu::BlendOperation {
    match v {
        2 => wgpu::BlendOperation::Subtract,
        3 => wgpu::BlendOperation::ReverseSubtract,
        4 => wgpu::BlendOperation::Min,
        5 => wgpu::BlendOperation::Max,
        _ => wgpu::BlendOperation::Add,
    }
}

fn build_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    key: &PipeKey,
    topology: wgpu::PrimitiveTopology,
    fragment: &str,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Unorm8x4, 5 => Uint8x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x2];
    let blend = key.blend.map(|(src, dst, op)| {
        let c = wgpu::BlendComponent { src_factor: blend_factor(src), dst_factor: blend_factor(dst), operation: blend_operation(op) };
        wgpu::BlendState { color: c, alpha: c }
    });
    // 4-level retail polygon offset for decals (`1..=3`); positive bias pushes closer in Reversed-Z.
    let bias = if topology == wgpu::PrimitiveTopology::LineList {
        wgpu::DepthBiasState::default()
    } else {
        match key.polyoffset_level {
            1 => wgpu::DepthBiasState { constant: 2, slope_scale: 1.0, clamp: 0.0 },
            2 => wgpu::DepthBiasState { constant: 5, slope_scale: 2.0, clamp: 0.0 },
            3 => wgpu::DepthBiasState { constant: 10, slope_scale: 4.0, clamp: 0.0 },
            _ => wgpu::DepthBiasState::default(),
        }
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("model_pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<GpuVertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes })],
        },
        primitive: wgpu::PrimitiveState {
            topology,
            strip_index_format: None,
            // The files store triangles clockwise as seen from the front.
            front_face: wgpu::FrontFace::Cw,
            cull_mode: match key.cull {
                1 => Some(wgpu::Face::Back),
                2 => Some(wgpu::Face::Front),
                _ => None,
            },
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(key.depth_write),
            depth_compare: Some(if key.depth_test { wgpu::CompareFunction::GreaterEqual } else { wgpu::CompareFunction::Always }),
            stencil: wgpu::StencilState::default(),
            bias,
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            // Alpha is never written: the image shown in the window must stay opaque.
            targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend, write_mask: wgpu::ColorWrites::COLOR })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_light_pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, topology: wgpu::PrimitiveTopology, ghost: bool) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
    let blend = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("light_pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_light"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout { array_stride: std::mem::size_of::<LightVertex>() as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes })],
        },
        primitive: wgpu::PrimitiveState { topology, cull_mode: None, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(if ghost { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::GreaterEqual }),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(if ghost { "fs_light_ghost" } else { "fs_light" }),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: Some(wgpu::BlendState { color: blend, alpha: blend }), write_mask: wgpu::ColorWrites::COLOR })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_sky_pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky_pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some("vs_sky"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: None, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_sky"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: COLOR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::COLOR })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn push_line(lines: &mut Vec<LightVertex>, a: Vec3, b: Vec3, color: [f32; 4]) {
    lines.push(LightVertex { pos: a.to_array(), color });
    lines.push(LightVertex { pos: b.to_array(), color });
}

fn build_wireframe_pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Unorm8x4,
        5 => Uint8x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x2
    ];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("wireframe_pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Cw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Line,
            conservative: false,
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState { constant: 2, slope_scale: 1.0, clamp: 0.0 },
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_line"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::COLOR,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn build_grid_vertices(spacing: f32, extent: f32, center_xy: [f32; 2]) -> Vec<LightVertex> {
    let mut gverts = Vec::new();
    let major_step = spacing * 4.0;
    let cx = (center_xy[0] / major_step).round() * major_step;
    let cy = (center_xy[1] / major_step).round() * major_step;
    let steps = (extent / spacing).ceil().min(48.0) as i32;
    let ext = steps as f32 * spacing;
    let ix0 = (cx / spacing).round() as i32;
    let iy0 = (cy / spacing).round() as i32;
    for i in -steps..=steps {
        let gx = (ix0 + i) as f32 * spacing;
        let gy = (iy0 + i) as f32 * spacing;
        let (major_x, axis_y) = ((ix0 + i).rem_euclid(4) == 0, ix0 + i == 0);
        let (major_y, axis_x) = ((iy0 + i).rem_euclid(4) == 0, iy0 + i == 0);
        let col_x = if axis_x { [0.90, 0.30, 0.30, 0.85] } else if major_y { [0.62, 0.65, 0.72, 0.58] } else { [0.46, 0.49, 0.56, 0.32] };
        let col_y = if axis_y { [0.32, 0.86, 0.38, 0.85] } else if major_x { [0.62, 0.65, 0.72, 0.58] } else { [0.46, 0.49, 0.56, 0.32] };
        push_line(&mut gverts, Vec3::new(cx - ext, gy, 0.0), Vec3::new(cx + ext, gy, 0.0), col_x);
        push_line(&mut gverts, Vec3::new(gx, cy - ext, 0.0), Vec3::new(gx, cy + ext, 0.0), col_y);
    }
    gverts
}

/// A circle of radius `r` around `centre` in the plane spanned by the unit vectors `u` and `v`, as 32 line segments.
fn push_ring(lines: &mut Vec<LightVertex>, centre: Vec3, u: Vec3, v: Vec3, r: f32, color: [f32; 4]) {
    const N: usize = 32;
    let at = |k: usize| {
        let a = k as f32 / N as f32 * std::f32::consts::TAU;
        centre + (u * a.cos() + v * a.sin()) * r
    };
    for k in 0..N {
        push_line(lines, at(k), at(k + 1), color);
    }
}

/// The triangles and lines that draw `lights` for `camera` in a viewport of `size` pixels. Markers keep their size on screen.
fn light_geometry(lights: &[LightMarker], view: &LightView, camera: &Camera, size: (u32, u32), chrome: &RenderChrome) -> (Vec<LightVertex>, Vec<LightVertex>) {
    let (mut tris, mut lines): (Vec<LightVertex>, Vec<LightVertex>) = (Vec::new(), Vec::new());
    let (_, right, up) = camera.axes();
    let (_, eye, _) = camera.matrices(size.0.max(1) as f32 / size.1.max(1) as f32);
    let per_pixel = 2.0 * (FOV_Y * 0.5).tan() / size.1.max(1) as f32;
    let ink = chrome.ink.map(|c| c as f32 / 255.0);
    let fill = |tris: &mut Vec<LightVertex>, corners: [Vec3; 4], color: [f32; 4]| {
        for v in [corners[0], corners[1], corners[2], corners[0], corners[2], corners[3]] {
            tris.push(LightVertex { pos: v.to_array(), color });
        }
    };
    let outline = |lines: &mut Vec<LightVertex>, c: [Vec3; 4], color: [f32; 4]| {
        for k in 0..4 {
            push_line(lines, c[k], c[(k + 1) % 4], color);
        }
    };
    for (i, l) in lights.iter().enumerate() {
        if view.mask & l.class.bit() == 0 {
            continue;
        }
        let dir = Vec3::from(l.dir).normalize_or_zero();
        let m = l.color[0].max(l.color[1]).max(l.color[2]);
        let rgb = if m > 1e-4 { [l.color[0] / m, l.color[1] / m, l.color[2] / m] } else { [1.0; 3] };
        // a little white keeps dark hues readable on the dark background
        let col = [rgb[0] * 0.85 + 0.15, rgb[1] * 0.85 + 0.15, rgb[2] * 0.85 + 0.15, 1.0];
        let mut centre = Vec3::from(l.pos);
        if l.class == LightClass::Sun {
            // the arrow runs from the position towards the sun; the disc sits at its end
            let tip = centre + dir * l.radius;
            push_line(&mut lines, centre, tip, col);
            let side = dir.cross(up).normalize_or_zero();
            let back = tip - dir * (l.radius * 0.08);
            for s in [-1.0f32, 1.0] {
                push_line(&mut lines, tip, back + side * (s * l.radius * 0.04), col);
            }
            centre = tip;
            let h = 11.0 * per_pixel * (centre - eye).length();
            let corners = [centre + up * h, centre + right * h, centre - up * h, centre - right * h];
            fill(&mut tris, corners, col);
            outline(&mut lines, corners, ink);
            // rays around the disc
            for q in 0..8 {
                let a = q as f32 / 8.0 * std::f32::consts::TAU;
                let d = right * a.cos() + up * a.sin();
                push_line(&mut lines, centre + d * (h * 1.3), centre + d * (h * 1.9), col);
            }
            continue;
        }
        let reach = (l.radius / 500.0).clamp(0.0, 1.0);
        let hero = l.class == LightClass::Hero;
        let h = (if hero { 4.0 } else { 7.0 + 4.0 * reach }) * per_pixel * (centre - eye).length();
        let corners = if hero {
            let (a, b) = (right * (h * 0.8), up * (h * 0.8));
            [centre + a + b, centre + a - b, centre - a - b, centre - a + b]
        } else {
            [centre + up * h, centre + right * h, centre - up * h, centre - right * h]
        };
        fill(&mut tris, corners, col);
        outline(&mut lines, corners, ink);
        if l.class == LightClass::Spot && dir != Vec3::ZERO {
            push_line(&mut lines, centre, centre + dir * (l.radius * 0.5).clamp(30.0, 400.0), [col[0], col[1], col[2], 0.7]);
        }
        if view.highlight == Some(i) {
            // the reach: three circles through the position, and for a spot the cone out to the reach
            let ring_col = [col[0], col[1], col[2], 0.85];
            if l.radius > 0.0 {
                push_ring(&mut lines, centre, Vec3::X, Vec3::Y, l.radius, ring_col);
                push_ring(&mut lines, centre, Vec3::X, Vec3::Z, l.radius, ring_col);
                push_ring(&mut lines, centre, Vec3::Y, Vec3::Z, l.radius, ring_col);
            }
            if l.class == LightClass::Spot && dir != Vec3::ZERO && l.radius > 0.0 {
                let u = dir.cross(if dir.z.abs() < 0.9 { Vec3::Z } else { Vec3::X }).normalize();
                let v = dir.cross(u);
                let (base, r) = (centre + dir * (l.radius * l.half_angle.cos()), l.radius * l.half_angle.sin());
                push_ring(&mut lines, base, u, v, r, ring_col);
                for q in 0..4 {
                    let a = q as f32 * std::f32::consts::FRAC_PI_2;
                    push_line(&mut lines, centre, base + (u * a.cos() + v * a.sin()) * r, ring_col);
                }
            }
            // a white outline around the marker
            let o = h * 1.6;
            outline(&mut lines, [centre + up * o, centre + right * o, centre - up * o, centre - right * o], chrome.highlight.map(|c| c as f32 / 255.0));
        }
    }
    (tris, lines)
}

/// Soft VRAM budget for cached GPU textures per [`Viewer`] (`2 GiB` so 1,000+ material CoD maps stay 100% resident).
const MAX_GPU_TEX_BYTES: u64 = 2048 * 1024 * 1024;
/// Above `1536 MiB` of resident textures, cap newly uploaded `2048+` mip chains at `1024x1024` to avoid VRAM eviction.
const MIP_TRIM_THRESHOLD_BYTES: u64 = 1536 * 1024 * 1024;

/// A texture on the GPU; bind groups combining up to three of them are built per surface.
struct GpuTex {
    view: wgpu::TextureView,
    clamp: (bool, bool),
    bytes: u64,
    last_used: u64,
}

fn create_gpu_texture(device: &wgpu::Device, queue: &wgpu::Queue, img: &TexImage) -> GpuTex {
    let first = &img.mips[0];
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("model_texture_image"),
        size: wgpu::Extent3d { width: first.width, height: first.height, depth_or_array_layers: 1 },
        mip_level_count: img.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Raw bytes, no sRGB decoding: what Direct3D 9 samples unless the sRGB sampler state is on.
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = 0u64;
    for (level, m) in img.mips.iter().enumerate() {
        bytes = bytes.saturating_add(m.rgba.len() as u64);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: level as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &m.rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(m.width * 4), rows_per_image: Some(m.height) },
            wgpu::Extent3d { width: m.width, height: m.height, depth_or_array_layers: 1 },
        );
    }
    GpuTex { view: texture.create_view(&wgpu::TextureViewDescriptor::default()), clamp: (img.clamp_u, img.clamp_v), bytes, last_used: 0 }
}

/// A white spot fading to transparent at its rim: what effects without a loaded image draw.
fn soft_spot() -> TexImage {
    let n = 64u32;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = ((x as f32 + 0.5) / n as f32 * 2.0 - 1.0, (y as f32 + 0.5) / n as f32 * 2.0 - 1.0);
            let a = (1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            rgba.extend_from_slice(&[255, 255, 255, (a * a * 255.0) as u8]);
        }
    }
    TexImage { mips: vec![MipLevel { width: n, height: n, rgba }], clamp_u: true, clamp_v: true }
}

fn solid_texture(device: &wgpu::Device, queue: &wgpu::Queue, rgba: [u8; 4]) -> GpuTex {
    create_gpu_texture(device, queue, &TexImage { mips: vec![MipLevel { width: 1, height: 1, rgba: rgba.to_vec() }], clamp_u: false, clamp_v: false })
}

fn make_samplers(device: &wgpu::Device, quality: &crate::render_scene::RenderQuality) -> [wgpu::Sampler; 4] {
    let address = |clamp: bool| if clamp { wgpu::AddressMode::ClampToEdge } else { wgpu::AddressMode::Repeat };
    let lod_min_clamp = (f32::from(quality.picmip) + quality.tex_lod_bias.max(0.0)).clamp(0.0, 12.0);
    let anisotropy_clamp = u16::from(quality.anisotropy.clamp(1, 16));
    [0usize, 1, 2, 3].map(|i| {
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("model_texture_sampler"),
            address_mode_u: address(i & 1 != 0),
            address_mode_v: address(i & 2 != 0),
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            lod_min_clamp,
            anisotropy_clamp,
            ..Default::default()
        })
    })
}

/// Tint used for surface `i` in the "Surfaces" shading and the surface list.
pub fn surface_tint(i: usize) -> [u8; 3] {
    PALETTE[i % PALETTE.len()]
}

impl Viewer {
    /// For the window: shares the egui renderer's device and shows the result as an egui texture.
    pub fn new(state: &RenderState) -> Self {
        Self::build(state.device.clone(), state.queue.clone(), Some(state.renderer.clone()))
    }

    /// Without a window: its own Vulkan device (or the platform default); read frames with [`Viewer::read_back`].
    pub fn headless() -> anyhow::Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        if std::env::var_os("WGPU_BACKEND").is_none() {
            desc.backends = wgpu::Backends::VULKAN;
        }
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| anyhow::anyhow!("no suitable GPU adapter: {e}"))?;
        let mut dev_desc = wgpu::DeviceDescriptor::default();
        if adapter.features().contains(wgpu::Features::POLYGON_MODE_LINE) {
            dev_desc.required_features |= wgpu::Features::POLYGON_MODE_LINE;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&dev_desc))
            .map_err(|e| anyhow::anyhow!("cannot create a GPU device: {e}"))?;
        eprintln!("headless renderer on {:?}", adapter.get_info());
        Ok(Self::build(device, queue, None))
    }

    /// The theme's colours for this renderer. Cheap to call every frame: the palette is only cloned when it changes.
    pub fn set_chrome(&mut self, chrome: &RenderChrome) {
        if &self.chrome != chrome {
            self.chrome = chrome.clone();
        }
    }

    /// The tint of surface `i` in the current palette (for the legend the GUI draws).
    pub fn surface_tint(&self, i: usize) -> [u8; 3] {
        let palette = &self.chrome.surface_palette;
        palette[i % palette.len()]
    }

    fn build(device: wgpu::Device, queue: wgpu::Queue, renderer: Option<Arc<RwLock<egui_wgpu::Renderer>>>) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("model_shader"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model_uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let texture_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model_texture"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                texture_entry(2),
                texture_entry(3),
                texture_entry(4),
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 6, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model_pipeline_layout"),
            bind_group_layouts: &[Some(&layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let lines_key = PipeKey { blend: None, cull: 0, depth_test: true, depth_write: true, polyoffset_level: 0 };
        let lines = build_pipeline(&device, &module, &pipeline_layout, &lines_key, wgpu::PrimitiveTopology::LineList, "fs_line");
        let wire_pipe = device
            .features()
            .contains(wgpu::Features::POLYGON_MODE_LINE)
            .then(|| build_wireframe_pipeline(&device, &module, &pipeline_layout));
        let light_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("light_pipeline_layout"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let light_pipes = [(wgpu::PrimitiveTopology::TriangleList, true), (wgpu::PrimitiveTopology::LineList, true), (wgpu::PrimitiveTopology::TriangleList, false), (wgpu::PrimitiveTopology::LineList, false)]
            .map(|(topology, ghost)| build_light_pipeline(&device, &module, &light_layout, topology, ghost));
        let sky_pipe = build_sky_pipeline(&device, &module, &light_layout);
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model_uniform_buffer"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model_bind_group"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }],
        });
        let white = solid_texture(&device, &queue, [255, 255, 255, 255]);
        // Flat normal in the DXT5nm layout (x in alpha, y in green): both 0.5; black = no specular.
        let flat_normal = solid_texture(&device, &queue, [128, 128, 128, 128]);
        let black = solid_texture(&device, &queue, [0, 0, 0, 0]);
        let quality = crate::render_scene::RenderQuality::default();
        let samplers = make_samplers(&device, &quality);
        let mut textures = HashMap::new();
        let soft = create_gpu_texture(&device, &queue, &soft_spot());
        let tex_bytes = soft.bytes;
        textures.insert(SOFT_SPOT.to_string(), soft);
        let initial_backend = crate::config::env_var("RENDERER")
            .ok()
            .and_then(|s| crate::render_scene::RenderBackend::from_code(&s))
            .unwrap_or_default();
        Self { device, queue, renderer, layout, tex_layout, textures, tex_bytes, tex_tick: 0, groups: HashMap::new(), samplers, white, flat_normal, black, features: 3, module, pipeline_layout, pipelines: HashMap::new(), lines, wire_pipe, light_pipes, sky_pipe, lights: Vec::new(), light_view: LightView::default(), atmosphere: None, studio_sky: None, vision: crate::vision::VisionSettings::default(), quality, grid: None, grid_cache: None, fov_y: FOV_Y, last_render_ms: 0.0, last_draw_calls: 0, last_culled_draws: 0, uniforms, bind_group, target: None, scene: None, fx_pipelines: HashMap::new(), fx: None, fx_models: None, chrome: RenderChrome::default(), requested_backend: initial_backend, active_backend: initial_backend, backend_dirty: true, backend_note: None, mirror: crate::render_scene::CpuSceneMirror::default(), prepared_d3d: None, fx_batches_cpu: Vec::new(), d3d11: None, start_time: std::time::Instant::now() }
    }

    /// Applies graphics quality preset / LOD bias / anisotropy live on both Direct3D 11 and Vulkan.
    pub fn set_quality(&mut self, quality: crate::render_scene::RenderQuality) {
        let sampler_changed = self.quality.picmip != quality.picmip
            || (self.quality.tex_lod_bias - quality.tex_lod_bias).abs() > 1e-4
            || self.quality.anisotropy != quality.anisotropy;
        let sway_changed = self.quality.foliage_sway != quality.foliage_sway;
        self.quality = quality;
        self.features = u32::from(quality.normal_maps) | (u32::from(quality.specular_maps) << 1);
        if sampler_changed {
            self.samplers = make_samplers(&self.device, &quality);
            self.groups.clear();
        }
        if sway_changed && self.mirror.model.is_some() {
            self.rebuild_wgpu_scene();
        }
        if let Some(r) = &mut self.d3d11 {
            r.set_quality(quality);
        }
    }

    /// Sets active `.vision` post-processing / color-grading parameters.
    pub fn set_vision(&mut self, vision: crate::vision::VisionSettings) {
        self.vision = vision;
    }

    /// Sets vertical field of view in degrees (clamped to `15°..=120°`).
    pub fn set_fov_deg(&mut self, deg: f32) {
        self.fov_y = deg.clamp(15.0, 120.0).to_radians();
    }

    /// Sets an optional procedural studio sky gradient `(zenith_rgb, horizon_rgb)` for non-map viewports.
    pub fn set_studio_sky(&mut self, sky: Option<([f32; 3], [f32; 3])>) {
        self.studio_sky = sky;
    }

    /// Shows or hides a calibrated `Z = 0` reference ground grid (`spacing` units apart out to `±extent`).
    pub fn set_grid(&mut self, show: bool, spacing: f32, extent: f32) {
        self.grid = show.then_some((spacing.max(4.0), extent.max(64.0)));
    }

    /// CPU submission duration (ms) of the last [`Viewer::render`] call.
    #[must_use]
    pub fn last_render_ms(&self) -> f32 {
        self.last_render_ms
    }

    /// Draw-call count submitted during the last [`Viewer::render`] call.
    #[must_use]
    pub fn last_draw_calls(&self) -> usize {
        self.last_draw_calls
    }

    /// Surfaces culled by view-frustum testing during the last [`Viewer::render`] call.
    #[must_use]
    pub fn last_culled_draws(&self) -> usize {
        self.last_culled_draws
    }

    /// Estimated VRAM bytes occupied by uploaded textures in this [`Viewer`].
    #[must_use]
    pub fn texture_memory_bytes(&self) -> u64 {
        match self.active_backend {
            crate::render_scene::RenderBackend::D3d11 => self.d3d11.as_ref().map_or(self.tex_bytes, crate::d3d11::D3d11Renderer::texture_memory_bytes),
            crate::render_scene::RenderBackend::Wgpu => self.tex_bytes,
        }
    }

    /// Selects the preferred 3D rendering backend (`Direct3D 11` or `Vulkan`), switching live on the next frame.
    pub fn set_backend(&mut self, backend: crate::render_scene::RenderBackend) {
        if self.requested_backend != backend {
            self.requested_backend = backend;
            self.backend_dirty = true;
        }
    }

    #[must_use]
    pub const fn requested_backend(&self) -> crate::render_scene::RenderBackend {
        self.requested_backend
    }

    #[must_use]
    pub const fn active_backend(&self) -> crate::render_scene::RenderBackend {
        self.active_backend
    }

    #[must_use]
    pub fn backend_note(&self) -> Option<&str> {
        self.backend_note.as_deref()
    }

    #[must_use]
    pub fn active_driver_label(&self) -> &'static str {
        match self.active_backend {
            crate::render_scene::RenderBackend::D3d11 => "Direct3D 11",
            crate::render_scene::RenderBackend::Wgpu => "Vulkan",
        }
    }

    /// Attaches game-client world metadata (lightmap UVs, multi-layer terrain weights, analytical lights,
    /// inline embedded lightmap textures, and retail shader bytecode) to the current model.
    pub fn set_world_extras(&mut self, mut extras: crate::render_scene::WorldSceneExtras) {
        let inline = std::mem::take(&mut extras.inline_images);
        for (name, img) in &inline {
            self.upload_texture(name, img);
        }
        self.mirror.extras = extras;
        self.rebuild_d3d_scene();
        self.rebuild_wgpu_scene();
    }

    fn rebuild_d3d_scene(&mut self) {
        let need_prep = self.d3d11.is_some()
            || self.requested_backend != crate::render_scene::RenderBackend::Wgpu;
        if !need_prep {
            self.prepared_d3d = None;
            return;
        }
        self.prepared_d3d = self.mirror.model.as_ref().map(|m| {
            crate::render_scene::PreparedD3dScene::build(
                m,
                &self.mirror.surface_textures,
                &self.mirror.states,
                &self.mirror.env,
                &self.mirror.extras,
                &self.chrome.surface_palette,
            )
        });
        if let Some(r) = &mut self.d3d11 {
            r.set_scene(self.prepared_d3d.as_ref());
        }
    }

    fn upload_wgpu_texture(&mut self, key: &str, eff_img: &TexImage) {
        let mut tex = create_gpu_texture(&self.device, &self.queue, eff_img);
        self.tex_tick = self.tex_tick.wrapping_add(1);
        tex.last_used = self.tex_tick;
        let new_bytes = tex.bytes;
        if let Some(old) = self.textures.insert(key.to_string(), tex) {
            self.tex_bytes = self.tex_bytes.saturating_sub(old.bytes);
        }
        self.tex_bytes = self.tex_bytes.saturating_add(new_bytes);
        // Only invalidate bind groups that actually reference `key` (instead of wiping all bind groups).
        self.groups.retain(|k, _| !k.iter().flatten().any(|n| n == key));
        // Evict least-recently-used textures when VRAM budget is exceeded.
        if self.tex_bytes > MAX_GPU_TEX_BYTES {
            let mut evictable: Vec<(u64, String, u64)> = self
                .textures
                .iter()
                .filter(|(k, _)| k.as_str() != SOFT_SPOT && k.as_str() != key)
                .map(|(k, t)| (t.last_used, k.clone(), t.bytes))
                .collect();
            evictable.sort_by_key(|(tick, _, _)| *tick);
            for (_, k, sz) in evictable {
                if self.tex_bytes <= MAX_GPU_TEX_BYTES {
                    break;
                }
                if self.textures.remove(&k).is_some() {
                    self.tex_bytes = self.tex_bytes.saturating_sub(sz);
                    self.groups.retain(|gk, _| !gk.iter().flatten().any(|n| n == &k));
                    self.mirror.textures.remove(&k);
                }
            }
        }
    }

    fn ensure_active_backend(&mut self) {
        if !self.backend_dirty {
            return;
        }
        self.backend_dirty = false;
        self.backend_note = None;
        match self.requested_backend {
            crate::render_scene::RenderBackend::Wgpu => {
                let missing: Vec<(String, TexImage)> = self
                    .mirror
                    .textures
                    .iter()
                    .filter(|(k, _)| !self.textures.contains_key(*k))
                    .map(|(k, img)| (k.clone(), img.clone()))
                    .collect();
                for (k, img) in missing {
                    self.upload_wgpu_texture(&k, &img);
                }
                self.active_backend = crate::render_scene::RenderBackend::Wgpu;
            }
            crate::render_scene::RenderBackend::D3d11 => {
                if self.d3d11.is_none() {
                    match crate::d3d11::D3d11Renderer::new() {
                        Ok(mut r) => {
                            r.set_quality(self.quality);
                            for (k, img) in &self.mirror.textures {
                                r.upload_texture(k, img);
                            }
                            self.d3d11 = Some(r);
                            self.rebuild_d3d_scene();
                        }
                        Err(e) => {
                            let msg = format!("Direct3D 11 unavailable ({e:#}); fell back to Vulkan");
                            crate::log::log(&msg);
                            self.backend_note = Some(msg);
                            self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                            return;
                        }
                    }
                } else {
                    if let Some(r) = &mut self.d3d11 {
                        for (k, img) in &self.mirror.textures {
                            if !r.has_texture(k) {
                                r.upload_texture(k, img);
                            }
                        }
                    }
                    if self.prepared_d3d.is_none() && self.mirror.model.is_some() {
                        self.rebuild_d3d_scene();
                    }
                }
                self.active_backend = crate::render_scene::RenderBackend::D3d11;
            }
        }
    }

    /// Frees all uploaded scene textures (keeping the built-in soft spot) and clears bind groups.
    pub fn clear_textures(&mut self) {
        self.textures.retain(|k, _| k == SOFT_SPOT);
        self.tex_bytes = self.textures.values().map(|t| t.bytes).sum();
        self.groups.clear();
        self.mirror.textures.clear();
        if let Some(r) = &mut self.d3d11 {
            r.clear_textures();
        }
    }

    /// Uploads a model, replacing the previous one. Returns one entry per surface.
    pub fn set_model(&mut self, model: Option<&Model>, surface_textures: &[SurfaceTextures], states: &[Option<MaterialState>], env: &[Option<[f32; 4]>]) {
        self.mirror.model = model.cloned();
        self.mirror.surface_textures = surface_textures.to_vec();
        self.mirror.states = states.to_vec();
        self.mirror.env = env.to_vec();
        if model.is_none() {
            self.mirror.extras = Default::default();
        }
        self.rebuild_d3d_scene();
        self.rebuild_wgpu_scene();
    }

    fn rebuild_wgpu_scene(&mut self) {
        use wgpu::util::DeviceExt;
        let Some(model) = self.mirror.model.as_ref() else {
            self.scene = None;
            return;
        };
        let surface_textures = &self.mirror.surface_textures;
        let states = &self.mirror.states;
        let env = &self.mirror.env;
        let extras = &self.mirror.extras;
        let buf = |label: &str, data: &[u8], usage| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage });
        // Keep each vertex buffer well under wgpu's default 256 MiB max_buffer_size (large BO2 zombies maps exceed 6M vertices).
        const MAX_CHUNK_VERTS: usize = 2_000_000;
        let mut vertex_bufs: Vec<wgpu::Buffer> = Vec::new();
        let mut cpu: Vec<Vec<GpuVertex>> = Vec::new();
        let mut vertices: Vec<GpuVertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut edges: Vec<u32> = Vec::new();
        let mut draws = Vec::new();
        // Only build CPU edge index buffers when hardware `POLYGON_MODE_LINE` is unavailable.
        let build_edges = self.wire_pipe.is_none();
        for (si, s) in model.surfaces.iter().enumerate() {
            if !vertices.is_empty() && vertices.len() + s.vertices.len() > MAX_CHUNK_VERTS {
                vertex_bufs.push(buf("model_vertices", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST));
                cpu.push(std::mem::take(&mut vertices));
            }
            let vbuf = vertex_bufs.len();
            let base = vertices.len() as u32;
            let palette = &self.chrome.surface_palette;
            let tint = palette[si % palette.len()];
            let state = states.get(si).copied().flatten();
            let ext = extras.surfaces.get(si);
            let t = surface_textures.get(si).cloned().unwrap_or_default();
            let col0 = t.color.map(|n| n.to_ascii_lowercase());
            let nrm = t.normal.map(|n| n.to_ascii_lowercase());
            let spc = t.spec.map(|n| n.to_ascii_lowercase());
            let lmap = ext.and_then(|e| e.lightmap.as_ref()).map(|n| n.to_ascii_lowercase());
            let col2 = ext.and_then(|e| e.color2.as_ref()).map(|n| n.to_ascii_lowercase());
            let is_water = ext.is_some_and(|e| e.is_water);
            let is_foliage = ext.is_some_and(|e| e.is_foliage)
                || (!is_water
                    && col0.as_deref().is_some_and(|n| {
                        n.contains("foliage")
                            || n.contains("leaf")
                            || n.contains("leaves")
                            || n.contains("frond")
                            || n.contains("palm")
                            || n.contains("fern")
                            || n.contains("bush")
                            || n.contains("ivy")
                            || n.contains("canopy")
                    }));
            let pass_mode = crate::render_scene::surface_pass_mode(state, is_water) as u8;
            let surf_bits = u8::from(lmap.is_some())
                | (u8::from(col2.is_some()) << 1)
                | (u8::from(is_water) << 2)
                | (u8::from(is_foliage && self.quality.foliage_sway) << 3);
            let flags = [state.map_or(0, |st| st.alpha_test), pass_mode, surf_bits, 0];
            let params = env.get(si).copied().flatten().unwrap_or([0.0; 4]);
            vertices.extend(s.vertices.iter().enumerate().map(|(vi, v)| {
                let lmap_uv = ext.and_then(|e| e.lmap_uvs.get(vi).copied()).unwrap_or(v.uv);
                let layer_w = ext.and_then(|e| e.layer_weights.get(vi).copied()).unwrap_or(0);
                GpuVertex {
                    pos: v.pos,
                    normal: v.normal,
                    uv: v.uv,
                    color: v.color,
                    tint: [tint[0], tint[1], tint[2], layer_w],
                    flags,
                    tangent: [v.tangent[0], v.tangent[1], v.tangent[2], v.binormal_sign],
                    params,
                    lmap_uv,
                }
            }));
            let first_index = indices.len() as u32;
            indices.extend(s.indices.iter().map(|i| i + base));
            let first_edge = edges.len() as u32;
            if build_edges {
                let mut seen = HashSet::new();
                for t in s.indices.chunks_exact(3) {
                    for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                        if a != b && seen.insert((a.min(b), a.max(b))) {
                            edges.push(a + base);
                            edges.push(b + base);
                        }
                    }
                }
            }
            let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for v in &s.vertices {
                let p = Vec3::from(v.pos);
                bmin = bmin.min(p);
                bmax = bmax.max(p);
            }
            draws.push(SurfaceDraw {
                vbuf,
                base,
                textures: [col0, nrm, spc, lmap, col2],
                state,
                is_water,
                first_index,
                index_count: indices.len() as u32 - first_index,
                first_edge,
                edge_count: edges.len() as u32 - first_edge,
                bounds: [bmin, bmax],
            });
        }
        // Empty buffers are not allowed in some backends; pad with one zeroed element.
        if vertices.is_empty() && vertex_bufs.is_empty() {
            vertices.push(GpuVertex::zeroed());
        }
        if !vertices.is_empty() {
            vertex_bufs.push(buf("model_vertices", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST));
            cpu.push(std::mem::take(&mut vertices));
        }
        if indices.is_empty() {
            indices.push(0);
        }
        if edges.is_empty() {
            edges.push(0);
        }
        self.scene = Some(Scene {
            vertices: vertex_bufs,
            cpu,
            indices: buf("model_indices", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
            edges: buf("model_edges", bytemuck::cast_slice(&edges), wgpu::BufferUsages::INDEX),
            draws,
        });
    }

    /// Replaces the models effects place (drawn lit, with their materials, after the scene and before the effect quads).
    /// Moves the vertices of the current scene to the positions and normals of `model` (the same model, posed): the
    /// surfaces and everything else stay as `set_model` made them. Cheap enough to call every frame.
    pub fn update_pose(&mut self, model: &Model) {
        let Some(scene) = &mut self.scene else { return };
        if scene.draws.len() != model.surfaces.len() {
            return;
        }
        let mut dirty = vec![false; scene.cpu.len()];
        for (d, s) in scene.draws.iter_mut().zip(&model.surfaces) {
            let Some(chunk) = scene.cpu.get_mut(d.vbuf) else { continue };
            let base = d.base as usize;
            if base + s.vertices.len() > chunk.len() {
                continue;
            }
            let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for (g, v) in chunk[base..].iter_mut().zip(&s.vertices) {
                g.pos = v.pos;
                g.normal = v.normal;
                let p = Vec3::from(v.pos);
                bmin = bmin.min(p);
                bmax = bmax.max(p);
            }
            d.bounds = [bmin, bmax];
            dirty[d.vbuf] = true;
        }
        for (i, chunk) in scene.cpu.iter().enumerate() {
            if dirty[i] {
                self.queue.write_buffer(&scene.vertices[i], 0, bytemuck::cast_slice(chunk));
            }
        }
        if self.d3d11.is_some() || self.requested_backend != crate::render_scene::RenderBackend::Wgpu {
            self.mirror.model = Some(model.clone());
            self.rebuild_d3d_scene();
        }
    }

    /// Replaces one surface's vertices (positions and normals) after an edit, writing only that surface's range.
    /// `set_model` must have uploaded the scene with the same surface count and topology.
    pub fn update_surface(&mut self, index: usize, surface: &Surface) {
        let Some(scene) = &mut self.scene else { return };
        let Scene { cpu, vertices, draws, .. } = scene;
        let Some(d) = draws.get_mut(index) else { return };
        let (vbuf, base) = (d.vbuf, d.base as usize);
        let Some(chunk) = cpu.get_mut(vbuf) else { return };
        if base + surface.vertices.len() > chunk.len() {
            return;
        }
        let (mut bmin, mut bmax) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        for (g, v) in chunk[base..base + surface.vertices.len()].iter_mut().zip(&surface.vertices) {
            g.pos = v.pos;
            g.normal = v.normal;
            let p = Vec3::from(v.pos);
            bmin = bmin.min(p);
            bmax = bmax.max(p);
        }
        d.bounds = [bmin, bmax];
        let bytes = bytemuck::cast_slice(&chunk[base..base + surface.vertices.len()]);
        let offset = (base * std::mem::size_of::<GpuVertex>()) as u64;
        self.queue.write_buffer(&vertices[vbuf], offset, bytes);
        if let Some(m) = &mut self.mirror.model
            && let Some(dst) = m.surfaces.get_mut(index)
        {
            *dst = surface.clone();
            if self.d3d11.is_some() || self.requested_backend != crate::render_scene::RenderBackend::Wgpu {
                self.rebuild_d3d_scene();
            }
        }
    }
    pub fn set_fx_models(&mut self, models: &[FxModel<'_>]) {
        use wgpu::util::DeviceExt;
        let mut vertices: Vec<GpuVertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut draws = Vec::new();
        for m in models {
            let axis = glam::Mat3::from_cols(m.axis[0].into(), m.axis[1].into(), m.axis[2].into());
            let origin = Vec3::from(m.origin);
            for (si, s) in m.model.surfaces.iter().enumerate() {
                let state = m.states.get(si).copied().flatten();
                let flags = [state.map_or(0, |st| st.alpha_test), crate::render_scene::surface_pass_mode(state, false) as u8, 0, 0];
                let base = vertices.len() as u32;
                vertices.extend(s.vertices.iter().map(|v| {
                    let pos = origin + axis * (Vec3::from(v.pos) * m.scale);
                    let normal = (axis * Vec3::from(v.normal)).normalize_or_zero();
                    let tangent = axis * Vec3::from(v.tangent);
                    GpuVertex { pos: pos.to_array(), normal: normal.to_array(), uv: v.uv, color: v.color, tint: [255, 255, 255, 0], flags, tangent: [tangent.x, tangent.y, tangent.z, v.binormal_sign], params: [0.0; 4], lmap_uv: v.uv }
                }));
                let first = indices.len() as u32;
                indices.extend(s.indices.iter().map(|i| i + base));
                let key = PipeKey {
                    blend: state.filter(|st| st.blended()).map(|st| (st.src, st.dst, st.op)),
                    cull: state.map_or(1, |st| match st.cull {
                        1 => 0u8,
                        3 => 2,
                        _ => 1,
                    }),
                    depth_test: state.is_none_or(|st| st.depth_test),
                    depth_write: state.is_none_or(|st| st.depth_write),
                    polyoffset_level: state.map_or(0, |st| st.polyoffset_level),
                };
                let t = m.textures.get(si).cloned().unwrap_or_default();
                draws.push((first, indices.len() as u32 - first, key, [t.color.map(|n| n.to_ascii_lowercase()), t.normal.map(|n| n.to_ascii_lowercase()), t.spec.map(|n| n.to_ascii_lowercase()), None, None]));
            }
        }
        if draws.is_empty() {
            self.fx_models = None;
            return;
        }
        let buf = |label: &str, data: &[u8], usage| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage });
        self.fx_models = Some(FxModelDraws {
            vertices: buf("fx_model_vertices", bytemuck::cast_slice(&vertices), wgpu::BufferUsages::VERTEX),
            indices: buf("fx_model_indices", bytemuck::cast_slice(&indices), wgpu::BufferUsages::INDEX),
            draws,
        });
    }

    /// Replaces the effect quads drawn over the scene (an empty list removes them).
    pub fn set_fx(&mut self, batches: &[FxBatch]) {
        use wgpu::util::DeviceExt;
        if batches.is_empty() && self.fx.is_none() && self.fx_batches_cpu.is_empty() {
            return;
        }
        self.fx_batches_cpu = batches.to_vec();
        let mut vertices: Vec<GpuVertex> = Vec::new();
        let mut draws = Vec::new();
        for b in batches {
            if b.vertices.is_empty() {
                continue;
            }
            let state = b.state;
            let key = PipeKey {
                blend: Some(state.filter(|st| st.blended()).map_or((5, 6, 1), |st| (st.src, st.dst, st.op))),
                cull: 0,
                depth_test: state.is_none_or(|st| st.depth_test),
                depth_write: false,
                polyoffset_level: state.map_or(0, |st| st.polyoffset_level),
            };
            let one = key.blend.is_some_and(|(src, _, _)| src == 2);
            let flags = [state.map_or(0, |st| st.alpha_test), one as u8, 0, 0];
            // an image not loaded (yet) draws the soft spot rather than a white square
            let loaded = b.texture.as_ref().map(|t| t.to_ascii_lowercase()).filter(|t| self.textures.contains_key(t));
            let first = vertices.len() as u32;
            vertices.extend(b.vertices.iter().map(|v| GpuVertex { pos: v.pos, normal: [0.0, 0.0, 1.0], uv: v.uv, color: v.color, tint: [255; 4], flags, tangent: [1.0, 0.0, 0.0, 1.0], params: [0.0; 4], lmap_uv: v.uv }));
            if loaded.is_none() {
                // the quads' coordinates pick one cell of an atlas image: stretched over the whole spot instead, or each quad would
                // show a corner of it (a hard-edged square)
                for quad in vertices[first as usize..].chunks_mut(6) {
                    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
                    for v in quad.iter() {
                        for a in 0..2 {
                            lo[a] = lo[a].min(v.uv[a]);
                            hi[a] = hi[a].max(v.uv[a]);
                        }
                    }
                    for v in quad.iter_mut() {
                        for a in 0..2 {
                            v.uv[a] = if hi[a] > lo[a] { (v.uv[a] - lo[a]) / (hi[a] - lo[a]) } else { 0.5 };
                        }
                    }
                }
            }
            let texture = Some(loaded.unwrap_or_else(|| SOFT_SPOT.to_string()));
            draws.push((first, vertices.len() as u32 - first, key, [texture, None, None, None, None]));
        }
        if draws.is_empty() {
            self.fx = None;
            return;
        }
        let buffer = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("fx_vertices"), contents: bytemuck::cast_slice(&vertices), usage: wgpu::BufferUsages::VERTEX });
        self.fx = Some(FxDraws { vertices: buffer, draws });
    }

    /// Replaces the light markers (drawn by [`Viewer::render`] when the light view says so).
    pub fn set_lights(&mut self, lights: Vec<LightMarker>) {
        self.lights = lights;
    }

    pub fn set_light_view(&mut self, view: LightView) {
        self.light_view = view;
    }

    /// Sets map atmosphere (sun direction/color, sky dome gradient, and distance fog); `None` restores camera headlight.
    pub fn set_atmosphere(&mut self, atmosphere: Option<Atmosphere>) {
        self.atmosphere = atmosphere;
    }

    /// Sets the map sun direction, normalized color, and atmospheric fog distance (`None` restores camera headlight).
    pub fn set_sun(&mut self, sun: Option<([f32; 3], [f32; 3], f32)>) {
        self.atmosphere = sun.map(|(sun_dir, sun_color, fog_dist)| Atmosphere {
            sun_dir,
            sun_color,
            sky_color: [0.16, 0.30, 0.56],
            fog_color: [0.32, 0.42, 0.54],
            fog_start: (fog_dist * 0.15).max(400.0),
            fog_dist: fog_dist.max(1000.0),
            fog_opacity: 0.45,
        });
    }

    pub fn upload_texture(&mut self, name: &str, img: &TexImage) {
        let key = name.to_ascii_lowercase();
        let trimmed: TexImage;
        let eff_img = if self.tex_bytes >= MIP_TRIM_THRESHOLD_BYTES
            && img.mips.len() > 1
            && (img.mips[0].width > 1024 || img.mips[0].height > 1024)
        {
            let start = img
                .mips
                .iter()
                .position(|m| m.width <= 1024 && m.height <= 1024)
                .unwrap_or(img.mips.len() - 1);
            trimmed = TexImage {
                mips: img.mips[start..].to_vec(),
                clamp_u: img.clamp_u,
                clamp_v: img.clamp_v,
            };
            &trimmed
        } else {
            img
        };
        self.mirror.textures.insert(key.clone(), eff_img.clone());
        match self.active_backend {
            crate::render_scene::RenderBackend::D3d11 => {
                if let Some(r) = &mut self.d3d11 {
                    r.upload_texture(&key, eff_img);
                }
            }
            crate::render_scene::RenderBackend::Wgpu => {
                self.upload_wgpu_texture(&key, eff_img);
            }
        }
    }

    /// Turns the normal-map and specular-map contributions on or off.
    pub fn set_features(&mut self, normal: bool, spec: bool) {
        self.features = normal as u32 | (spec as u32) << 1;
    }

    /// Makes sure the bind group for this 5-texture set (`color, normal, spec, lightmapPrimary, color2`) exists.
    fn ensure_group(&mut self, key: &[Option<String>; 5]) {
        self.tex_tick = self.tex_tick.wrapping_add(1);
        let tick = self.tex_tick;
        for name in key.iter().flatten() {
            if let Some(t) = self.textures.get_mut(name) {
                t.last_used = tick;
            }
        }
        if self.groups.contains_key(key) {
            return;
        }
        let color = key[0].as_ref().and_then(|n| self.textures.get(n)).unwrap_or(&self.white);
        let normal = key[1].as_ref().and_then(|n| self.textures.get(n)).unwrap_or(&self.flat_normal);
        let spec = key[2].as_ref().and_then(|n| self.textures.get(n)).unwrap_or(&self.black);
        let lmap = key[3].as_ref().and_then(|n| self.textures.get(n)).unwrap_or(&self.white);
        let color2 = key[4].as_ref().and_then(|n| self.textures.get(n)).unwrap_or(&self.white);
        let sampler = &self.samplers[color.clamp.0 as usize | (color.clamp.1 as usize) << 1];
        let lmap_sampler = &self.samplers[3]; // ClampToEdge for baked lightmaps
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model_texture_group"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&color.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&normal.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&spec.view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&lmap.view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&color2.view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(lmap_sampler) },
            ],
        });
        self.groups.insert(key.clone(), group);
    }

    pub fn has_texture(&self, name: &str) -> bool {
        let key = name.to_ascii_lowercase();
        self.mirror.textures.contains_key(&key) || self.textures.contains_key(&key)
    }

    fn ensure_target(&mut self, size: (u32, u32)) {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        if let Some(old) = self.target.take() {
            if let (Some(r), Some(id)) = (&self.renderer, old.id) {
                r.write().free_texture(&id);
            }
        }
        let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("model_color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let depth = self
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("model_depth"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let id = self.renderer.as_ref().map(|r| r.write().register_native_texture(&self.device, &view, wgpu::FilterMode::Linear));
        self.target = Some(Target { texture, view, depth, id, size });
    }

    /// Draws the scene; returns the egui texture to show (None when headless). `visible[i]` selects surfaces.
    pub fn render(&mut self, size: (u32, u32), camera: &Camera, shading: Shading, cull: Cull, wireframe: bool, visible: &[bool]) -> Option<TextureId> {
        let render_start = std::time::Instant::now();
        let size = (size.0.clamp(16, 8192), size.1.clamp(16, 8192));
        self.ensure_active_backend();

        if self.active_backend == crate::render_scene::RenderBackend::D3d11 {
            let d3d_size = (size.0.min(4096), size.1.min(4096));
            let gverts = self.grid.map_or_else(Vec::new, |(sp, ext)| build_grid_vertices(sp, ext, [camera.target.x, camera.target.y]));
            let (ltris, llines) = if self.light_view.show && !self.lights.is_empty() {
                light_geometry(&self.lights, &self.light_view, camera, d3d_size, &self.chrome)
            } else {
                (Vec::new(), Vec::new())
            };
            let d3d11_res = self.d3d11.as_mut().map(|r| {
                let bytes = r
                    .render_rgba(
                        d3d_size,
                        camera,
                        self.fov_y,
                        shading,
                        cull,
                        wireframe,
                        visible,
                        self.features,
                        self.atmosphere,
                        self.studio_sky,
                        &self.vision,
                        self.chrome.viewport_bg,
                        &self.mirror.extras,
                        bytemuck::cast_slice(&gverts),
                        bytemuck::cast_slice(&ltris),
                        bytemuck::cast_slice(&llines),
                        &self.fx_batches_cpu,
                    )?
                    .to_vec();
                Ok::<_, anyhow::Error>((bytes, r.last_draw_calls(), r.last_culled_draws()))
            });
            match d3d11_res {
                Some(Ok((rgba, draws, culled))) => {
                    self.ensure_target(d3d_size);
                    if let Some(t) = &self.target {
                        self.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &t.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &rgba,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(d3d_size.0 * 4),
                                rows_per_image: Some(d3d_size.1),
                            },
                            wgpu::Extent3d {
                                width: d3d_size.0,
                                height: d3d_size.1,
                                depth_or_array_layers: 1,
                            },
                        );
                        self.last_render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
                        self.last_draw_calls = draws;
                        self.last_culled_draws = culled;
                        return t.id;
                    }
                }
                Some(Err(e)) => {
                    let msg = format!("D3D11 render failed ({e:#}); fell back to wgpu");
                    crate::log::log(&msg);
                    self.backend_note = Some(msg);
                    self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                }
                None => {
                    self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                }
            }
        }

        let mut draw_calls = 0usize;
        self.ensure_target(size);
        let (view_proj, eye, cam_light) = camera.matrices_with_fov(size.0 as f32 / size.1 as f32, self.fov_y);
        let inv_view_proj = view_proj.inverse();
        let mut uniforms = crate::d3d9::build_globals(
            view_proj,
            inv_view_proj,
            eye,
            cam_light,
            shading,
            self.features,
            self.atmosphere,
            self.studio_sky,
            &self.vision,
            self.start_time.elapsed().as_secs_f32(),
        );
        let active_lights = crate::render_scene::populate_dynamic_lights(
            &self.mirror.extras.analytical_lights,
            eye,
            &mut uniforms,
        );
        uniforms.feat_counts[2] = active_lights as f32;
        uniforms.feat_counts[3] = self.quality.lightmap_strength;
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        // Plan the draws: frustum-cull off-screen surfaces, then sort in retail GfxWorldDpvsStatic
        // pass order (LitOpaque -> LitTrans -> Decal -> Emissive) and batch consecutive draws.
        let frustum = Frustum::from_view_proj(view_proj);
        let mut culled_draws = 0usize;
        let mut plan: Vec<(usize, PipeKey, u8, u8)> = Vec::new();
        if let Some(scene) = &self.scene {
            for (i, d) in scene.draws.iter().enumerate() {
                if !(visible.get(i).copied().unwrap_or(true) && d.index_count > 0) {
                    continue;
                }
                if !frustum.intersects_aabb(d.bounds[0], d.bounds[1]) {
                    culled_draws += 1;
                    continue;
                }
                let state = if shading == Shading::Textured { d.state } else { None };
                let forced = match cull {
                    Cull::Material => None,
                    Cull::None => Some(0u8),
                    Cull::Back => Some(1),
                    Cull::Front => Some(2),
                };
                let material_cull = state.map_or(1, |st| match st.cull {
                    1 => 0u8,
                    3 => 2,
                    _ => 1,
                });
                let (blend, depth_write) = if d.is_water && shading == Shading::Textured {
                    (Some((5u8, 6u8, 1u8)), false)
                } else {
                    (
                        state.filter(|st| st.blended()).map(|st| (st.src, st.dst, st.op)),
                        state.is_none_or(|st| st.depth_write),
                    )
                };
                let key = PipeKey {
                    blend,
                    cull: forced.unwrap_or(material_cull),
                    depth_test: state.is_none_or(|st| st.depth_test),
                    depth_write,
                    polyoffset_level: state.map_or(0, |st| st.polyoffset_level),
                };
                let (pass_bucket, sort_key) = if shading == Shading::Textured {
                    crate::render_scene::retail_draw_sort_key(d.state, d.is_water)
                } else {
                    (0, 0)
                };
                plan.push((i, key, pass_bucket, sort_key));
            }
            if shading == Shading::Textured {
                plan.sort_by(|(ia, ka, pa, sa), (ib, kb, pb, sb)| {
                    let da = &scene.draws[*ia];
                    let db = &scene.draws[*ib];
                    pa.cmp(pb)
                        .then_with(|| sa.cmp(sb))
                        .then_with(|| {
                            (ka.blend, ka.cull, ka.depth_test, ka.depth_write, ka.polyoffset_level).cmp(&(
                                kb.blend,
                                kb.cull,
                                kb.depth_test,
                                kb.depth_write,
                                kb.polyoffset_level,
                            ))
                        })
                        .then_with(|| da.vbuf.cmp(&db.vbuf))
                        .then_with(|| da.textures.cmp(&db.textures))
                });
            }
        }
        let none_key: [Option<String>; 5] = [None, None, None, None, None];
        self.ensure_group(&none_key);
        if let Some(scene) = &self.scene {
            let keys: Vec<[Option<String>; 5]> = plan.iter().map(|(i, _, _, _)| scene.draws[*i].textures.clone()).collect();
            for k in &keys {
                self.ensure_group(k);
            }
        }
        let model_keys: Vec<(PipeKey, [Option<String>; 5])> = self.fx_models.as_ref().map_or(Vec::new(), |f| f.draws.iter().map(|d| (d.2, d.3.clone())).collect());
        for (key, tex) in &model_keys {
            self.ensure_group(tex);
            if !self.pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_main");
                self.pipelines.insert(*key, p);
            }
        }
        let fx_keys: Vec<(PipeKey, [Option<String>; 5])> = self.fx.as_ref().map_or(Vec::new(), |f| f.draws.iter().map(|d| (d.2, d.3.clone())).collect());
        for (key, tex) in &fx_keys {
            self.ensure_group(tex);
            if !self.fx_pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_fx");
                self.fx_pipelines.insert(*key, p);
            }
        }
        for (_, key, _, _) in &plan {
            if !self.pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_main");
                self.pipelines.insert(*key, p);
            }
        }
        if let Some((spacing, extent)) = self.grid {
            let major_step = spacing * 4.0;
            let cx = (camera.target.x / major_step).round() * major_step;
            let cy = (camera.target.y / major_step).round() * major_step;
            let gkey = (spacing.to_bits(), extent.to_bits(), cx.to_bits(), cy.to_bits());
            if !self.grid_cache.as_ref().is_some_and(|(k, _, _)| *k == gkey) {
                use wgpu::util::DeviceExt;
                let gverts = build_grid_vertices(spacing, extent, [cx, cy]);
                let buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("grid_vertices"),
                    contents: bytemuck::cast_slice(&gverts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                self.grid_cache = Some((gkey, buf, gverts.len() as u32));
            }
        }
        let light_bufs = if self.light_view.show && !self.lights.is_empty() {
            use wgpu::util::DeviceExt;
            let (tris, lines) = light_geometry(&self.lights, &self.light_view, camera, size, &self.chrome);
            let buf = |data: &[LightVertex]| (!data.is_empty()).then(|| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("light_vertices"), contents: bytemuck::cast_slice(data), usage: wgpu::BufferUsages::VERTEX }));
            Some((buf(&tris), tris.len() as u32, buf(&lines), lines.len() as u32))
        } else {
            None
        };
        let Some(target) = self.target.as_ref() else { return None };
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("model_encoder") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("model_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: self.chrome.viewport_bg[0] as f64 / 255.0, g: self.chrome.viewport_bg[1] as f64 / 255.0, b: self.chrome.viewport_bg[2] as f64 / 255.0, a: 1.0 }), store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if (self.atmosphere.is_some() && shading == Shading::Textured) || self.studio_sky.is_some() {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_pipeline(&self.sky_pipe);
                pass.draw(0..3, 0..1);
                draw_calls += 1;
            }
            if let Some(scene) = &self.scene {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint32);
                let mut bound_vbuf: Option<usize> = None;
                let mut bound_pipe: Option<PipeKey> = None;
                let mut bound_tex: Option<&[Option<String>; 5]> = None;
                for (i, key, _, _) in &plan {
                    let d = &scene.draws[*i];
                    if bound_vbuf != Some(d.vbuf) {
                        pass.set_vertex_buffer(0, scene.vertices[d.vbuf].slice(..));
                        bound_vbuf = Some(d.vbuf);
                    }
                    if bound_pipe != Some(*key) {
                        pass.set_pipeline(&self.pipelines[key]);
                        bound_pipe = Some(*key);
                    }
                    if bound_tex != Some(&d.textures) {
                        pass.set_bind_group(1, &self.groups[&d.textures], &[]);
                        bound_tex = Some(&d.textures);
                    }
                    pass.draw_indexed(d.first_index..d.first_index + d.index_count, 0, 0..1);
                    draw_calls += 1;
                }
                if wireframe {
                    if let Some(wp) = &self.wire_pipe {
                        pass.set_pipeline(wp);
                        pass.set_bind_group(1, &self.groups[&none_key], &[]);
                        pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint32);
                        for (i, _, _, _) in &plan {
                            let d = &scene.draws[*i];
                            if bound_vbuf != Some(d.vbuf) {
                                pass.set_vertex_buffer(0, scene.vertices[d.vbuf].slice(..));
                                bound_vbuf = Some(d.vbuf);
                            }
                            pass.draw_indexed(d.first_index..d.first_index + d.index_count, 0, 0..1);
                            draw_calls += 1;
                        }
                    } else {
                        pass.set_pipeline(&self.lines);
                        pass.set_bind_group(1, &self.groups[&none_key], &[]);
                        pass.set_index_buffer(scene.edges.slice(..), wgpu::IndexFormat::Uint32);
                        for (i, d) in scene.draws.iter().enumerate() {
                            if visible.get(i).copied().unwrap_or(true) && d.edge_count > 0 {
                                if bound_vbuf != Some(d.vbuf) {
                                    pass.set_vertex_buffer(0, scene.vertices[d.vbuf].slice(..));
                                    bound_vbuf = Some(d.vbuf);
                                }
                                pass.draw_indexed(d.first_edge..d.first_edge + d.edge_count, 0, 0..1);
                                draw_calls += 1;
                            }
                        }
                    }
                }
            }
            if self.grid.is_some()
                && let Some((_, gb, gcount)) = &self.grid_cache
            {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, gb.slice(..));
                // Faint ghost pass through terrain + crisp depth-tested pass where visible.
                pass.set_pipeline(&self.light_pipes[1]);
                pass.draw(0..*gcount, 0..1);
                pass.set_pipeline(&self.light_pipes[3]);
                pass.draw(0..*gcount, 0..1);
                draw_calls += 2;
            }
            if let Some(m) = &self.fx_models {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, m.vertices.slice(..));
                pass.set_index_buffer(m.indices.slice(..), wgpu::IndexFormat::Uint32);
                for (first, count, key, tex) in &m.draws {
                    pass.set_pipeline(&self.pipelines[key]);
                    pass.set_bind_group(1, &self.groups[tex], &[]);
                    pass.draw_indexed(*first..*first + *count, 0, 0..1);
                }
            }
            if let Some(fx) = &self.fx {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_vertex_buffer(0, fx.vertices.slice(..));
                for (first, count, key, tex) in &fx.draws {
                    pass.set_pipeline(&self.fx_pipelines[key]);
                    pass.set_bind_group(1, &self.groups[tex], &[]);
                    pass.draw(*first..*first + *count, 0..1);
                }
            }
            if let Some((tris, tri_count, lines, line_count)) = &light_bufs {
                pass.set_bind_group(0, &self.bind_group, &[]);
                // faint through the walls first, then solid where nothing is in front
                for first in [0, 2] {
                    if let Some(b) = tris {
                        pass.set_pipeline(&self.light_pipes[first]);
                        pass.set_vertex_buffer(0, b.slice(..));
                        pass.draw(0..*tri_count, 0..1);
                    }
                    if let Some(b) = lines {
                        pass.set_pipeline(&self.light_pipes[first + 1]);
                        pass.set_vertex_buffer(0, b.slice(..));
                        pass.draw(0..*line_count, 0..1);
                    }
                }
            }
        }
        self.queue.submit(Some(encoder.finish()));
        self.last_render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
        self.last_draw_calls = draw_calls;
        self.last_culled_draws = culled_draws;
        target.id
    }

    /// Reads the last rendered frame back as RGBA8 (for tests and screenshots).
    pub fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.target.as_ref()?;
        let (w, h) = t.size;
        let row = (w * 4).next_multiple_of(256);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model_readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("model_readback_encoder") });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &t.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            out.extend_from_slice(&data[(y * row) as usize..(y * row + w * 4) as usize]);
        }
        Some((w, h, out))
    }

    pub fn layout(&self) -> &wgpu::BindGroupLayout {
        &self.layout
    }
}

/// Compact 3D viewport toolbar selector for [`crate::render_scene::RenderBackend`] (`D3D9`, `D3D11`, `wgpu`).
/// Returns `true` when the user chose a different backend.
pub fn renderer_dropdown_ui(
    ui: &mut egui::Ui,
    id_salt: &str,
    selected: &mut crate::render_scene::RenderBackend,
    mut viewer: Option<&mut Viewer>,
) -> bool {
    if let Some(v) = viewer.as_deref_mut() {
        v.set_backend(*selected);
    }
    let active_note = viewer.as_deref().and_then(|v| {
        (!v.backend_dirty && v.active_backend() != *selected)
            .then(|| v.active_backend().label().to_string())
    });
    let text = active_note.unwrap_or_else(|| selected.label().to_string());
    let prev = *selected;
    let resp = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(text)
        .show_ui(ui, |ui| {
            for (b, label) in crate::render_scene::RenderBackend::ALL {
                ui.selectable_value(selected, b, label)
                    .on_hover_text(b.tooltip());
            }
        })
        .response;
    let hover = match viewer.as_deref() {
        Some(v) => match v.backend_note() {
            Some(note) => format!(
                "Active driver: {} ({note})\n{}",
                v.active_driver_label(),
                selected.tooltip()
            ),
            None => format!(
                "Active driver: {}\n{}",
                v.active_driver_label(),
                selected.tooltip()
            ),
        },
        None => selected.tooltip().to_string(),
    };
    resp.on_hover_text(hover);
    let changed = *selected != prev;
    if changed && let Some(v) = viewer {
        v.set_backend(*selected);
    }
    changed
}

/// Shows the rendered texture filling `ui`'s remaining space; returns the
/// response (for dragging) and the size in physical pixels.
pub fn viewport_rect(ui: &mut egui::Ui) -> (egui::Response, (u32, u32)) {
    let avail = ui.available_size();
    let (rect, resp) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
    let ppp = ui.ctx().pixels_per_point();
    (resp, ((rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32))
}

/// How the mouse moves the camera in the viewers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CameraStyle {
    /// Drag rotates, right or middle drag pans, wheel zooms.
    #[default]
    Default,
    /// Alt with the left button rotates, with the middle one pans, with the right one zooms.
    Maya,
    /// The middle button rotates, with Shift pans, with Ctrl zooms.
    Blender,
}

impl CameraStyle {
    pub const ALL: [(CameraStyle, &'static str); 3] = [(CameraStyle::Default, "Atlas"), (CameraStyle::Maya, "Maya"), (CameraStyle::Blender, "Blender")];

    pub fn code(self) -> &'static str {
        match self {
            CameraStyle::Default => "atlas",
            CameraStyle::Maya => "maya",
            CameraStyle::Blender => "blender",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s {
            "atlas" => CameraStyle::Default,
            "maya" => CameraStyle::Maya,
            "blender" => CameraStyle::Blender,
            _ => return None,
        })
    }

    pub fn hint(self) -> &'static str {
        match self {
            CameraStyle::Default => "drag: rotate · right-drag: pan · wheel: zoom",
            CameraStyle::Maya => "Alt+left: rotate · Alt+middle: pan · Alt+right: zoom · wheel: zoom",
            CameraStyle::Blender => "middle: rotate · Shift+middle: pan · Ctrl+middle: zoom · wheel: zoom",
        }
    }
}

/// Applies the mouse input of a viewport to the camera in the chosen style. `fine` scales every movement (1.0 for none).
pub fn camera_input(ui: &egui::Ui, resp: &egui::Response, height: f32, cam: &mut Camera, style: CameraStyle, fine: f32) {
    use egui::PointerButton::{Middle, Primary, Secondary};
    let m = ui.input(|i| i.modifiers);
    let d = resp.drag_delta() * fine;
    let (rotate, pan, zoom) = match style {
        CameraStyle::Default => (resp.dragged_by(Primary), resp.dragged_by(Secondary) || resp.dragged_by(Middle), false),
        CameraStyle::Maya => (m.alt && resp.dragged_by(Primary), m.alt && resp.dragged_by(Middle), m.alt && resp.dragged_by(Secondary)),
        CameraStyle::Blender => (resp.dragged_by(Middle) && !m.shift && !m.ctrl, resp.dragged_by(Middle) && m.shift, resp.dragged_by(Middle) && m.ctrl && !m.shift),
    };
    if rotate {
        cam.orbit(d.x, d.y);
    } else if pan {
        cam.pan(d.x, d.y, height);
    } else if zoom {
        cam.zoom((d.x - d.y) * 2.0);
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y) * fine;
        if scroll != 0.0 {
            cam.zoom(scroll);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_look_keeps_eye_fixed_and_rotates_view() {
        let mut cam = Camera { yaw: 0.0, pitch: 0.0, dist: 100.0, target: Vec3::ZERO, radius: 500.0 };
        let eye_before = cam.eye();
        let (_, right_before, _) = cam.axes();
        // Moving mouse right (dx > 0) turns forward direction toward +right.
        cam.look(100.0, 0.0, 0.005);
        assert!((cam.eye() - eye_before).length() < 1e-4, "eye moved during mouse look");
        let fwd_after = -cam.axes().0;
        assert!(fwd_after.dot(right_before) > 0.1, "dx > 0 should turn toward +right");
        // Moving mouse up (dy < 0) tilts forward direction upward (+Z).
        let z_before = fwd_after.z;
        cam.look(0.0, -100.0, 0.005);
        assert!((cam.eye() - eye_before).length() < 1e-4);
        let fwd_up = -cam.axes().0;
        assert!(fwd_up.z > z_before, "dy < 0 should pitch look direction upward");
    }

    #[test]
    fn camera_fly_translates_along_forward_right_and_world_up() {
        let mut cam = Camera { yaw: 0.0, pitch: 0.0, dist: 100.0, target: Vec3::ZERO, radius: 500.0 };
        let (dir, right, _) = cam.axes();
        let fwd = -dir;
        let eye0 = cam.eye();
        cam.fly(20.0, 10.0, 5.0);
        let delta = cam.eye() - eye0;
        let expected = fwd * 20.0 + right * 10.0 + Vec3::Z * 5.0;
        assert!((delta - expected).length() < 1e-4);
    }

    #[test]
    fn frustum_culling_accepts_inside_and_rejects_outside_and_behind() {
        let cam = Camera { yaw: 0.0, pitch: 0.0, dist: 100.0, target: Vec3::ZERO, radius: 500.0 };
        let (vp, eye, _) = cam.matrices_with_fov(16.0 / 9.0, FOV_Y);
        let frustum = Frustum::from_view_proj(vp);
        // Box around camera target is inside.
        assert!(frustum.intersects_aabb(Vec3::splat(-10.0), Vec3::splat(10.0)));
        // Box far behind camera eye is outside.
        let behind = eye + (eye - cam.target).normalize() * 500.0;
        assert!(!frustum.intersects_aabb(behind - Vec3::splat(5.0), behind + Vec3::splat(5.0)));
        // Box far off to the side is outside.
        assert!(!frustum.intersects_aabb(Vec3::new(0.0, 5000.0, 0.0), Vec3::new(10.0, 5010.0, 10.0)));
    }
}
