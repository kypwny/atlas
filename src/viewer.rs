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
    tint: [u8; 4],
    /// [alpha test mode (0 none, 1 >0, 2 <128, 3 >=128), premultiplied alpha, 0, 0]
    flags: [u8; 4],
    /// tangent xyz and the bitangent sign
    tangent: [f32; 4],
    /// envMapParms (Fresnel minimum, maximum, exponent) of the surface's material
    params: [f32; 4],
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

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    light: [f32; 4],
    eye: [f32; 4],
    /// Map sun linear RGB (`xyz`) and atmospheric fog decay distance (`w`, 0 = headlight / non-map mode).
    sun_color: [f32; 4],
    /// Linear sky zenith RGB (`xyz`) and fog start distance (`w`).
    sky_color: [f32; 4],
    /// Linear horizon/fog RGB (`xyz`) and maximum fog opacity (`w`).
    fog_color: [f32; 4],
    mode: u32,
    /// bit 0: use the normal map, bit 1: use the specular map
    features: u32,
    _pad: [u32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shading {
    Lit,
    Normals,
    UvChecker,
    UvColor,
    VertexColor,
    Surfaces,
    Textured,
}

impl Shading {
    pub const ALL: [(Shading, &'static str); 7] = [
        (Shading::Textured, "Textured"),
        (Shading::Lit, "Lit"),
        (Shading::Normals, "Normals"),
        (Shading::UvChecker, "UV checker"),
        (Shading::UvColor, "UV colours"),
        (Shading::VertexColor, "Vertex colour"),
        (Shading::Surfaces, "Surfaces"),
    ];

    fn code(self) -> u32 {
        self as u32
    }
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

    fn axes(&self) -> (Vec3, Vec3, Vec3) {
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
        if c.w <= 1e-6 {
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
        let (near, far) = (at(0.0), at(1.0));
        (near, (far - near).normalize_or_zero())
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
        let near = (self.dist * 0.005).min(4.0).max(self.radius * 0.0005).min(self.dist * 0.2).max(0.05);
        let far = (self.dist + self.radius * 16.0).max(self.dist * 8.0);
        // DirectX-style clip space (depth 0..1, Y up): the convention Direct3D 9 uses.
        let proj = glam::camera::rh::proj::directx::perspective(fov_y, aspect, near, far);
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
    textures: [Option<String>; 3],
    state: Option<MaterialState>,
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
    draws: Vec<(u32, u32, PipeKey, [Option<String>; 3])>,
}

/// Name under which the soft round spot is kept with the textures.
pub const SOFT_SPOT: &str = "*soft";

struct FxDraws {
    vertices: wgpu::Buffer,
    /// (first vertex, count, pipeline, texture key)
    draws: Vec<(u32, u32, PipeKey, [Option<String>; 3])>,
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
    groups: HashMap<[Option<String>; 3], wgpu::BindGroup>,
    samplers: [wgpu::Sampler; 4],
    white: GpuTex,
    flat_normal: GpuTex,
    black: GpuTex,
    features: u32,
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    pipelines: HashMap<PipeKey, wgpu::RenderPipeline>,
    lines: wgpu::RenderPipeline,
    /// Light markers: filled shapes and lines, each drawn once without the depth test (faint) and once with it.
    light_pipes: [wgpu::RenderPipeline; 4],
    sky_pipe: wgpu::RenderPipeline,
    lights: Vec<LightMarker>,
    light_view: LightView,
    /// Optional map sun, sky dome, and atmospheric distance fog.
    atmosphere: Option<Atmosphere>,
    /// Optional procedural studio sky gradient `(zenith_rgb, horizon_rgb)` when `atmosphere` is `None`.
    studio_sky: Option<([f32; 3], [f32; 3])>,
    /// Optional reference ground grid `(spacing, half_extent)` on `Z = 0`.
    grid: Option<(f32, f32)>,
    /// Cached GPU buffer for `grid` so enabling the grid never recreates a buffer every frame.
    grid_cache: Option<((u32, u32), wgpu::Buffer, u32)>,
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
    d3d9: Option<crate::d3d9::D3d9Renderer>,
    d3d11: Option<crate::d3d11::D3d11Renderer>,
    bgra_target: Option<Target>,
}

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const SHADER: &str = r#"
struct U {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light: vec4<f32>,
    eye: vec4<f32>,
    sun_color: vec4<f32>,
    sky_color: vec4<f32>,
    fog_color: vec4<f32>,
    mode: u32,
    features: u32,
    pad1: u32,
    pad2: u32,
};
@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var ntex: texture_2d<f32>;
@group(1) @binding(2) var stex: texture_2d<f32>;
@group(1) @binding(3) var samp: sampler;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) tint: vec4<f32>,
    @location(5) flags: vec4<u32>,
    @location(6) tangent: vec4<f32>,
    @location(7) params: vec4<f32>,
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
};

@vertex
fn vs_main(i: VIn) -> VOut {
    var o: VOut;
    o.clip = u.view_proj * vec4<f32>(i.pos, 1.0);
    o.normal = i.normal;
    o.uv = i.uv;
    o.color = i.color;
    o.tint = i.tint;
    o.world = i.pos;
    o.flags = i.flags;
    o.tangent = i.tangent;
    o.params = i.params;
    return o;
}

@fragment
fn fs_main(i: VOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var n = normalize(i.normal);
    if (!front) { n = -n; }
    let view = normalize(u.eye.xyz - i.world);
    let lambert = max(dot(n, normalize(u.light.xyz)), 0.0);
    let rim = pow(1.0 - max(dot(n, view), 0.0), 3.0);
    let light = 0.22 + 0.68 * lambert + 0.10 * rim;
    var rgb = vec3<f32>(0.74, 0.76, 0.80) * light;
    var alpha = 1.0;
    switch u.mode {
        case 1u: { rgb = n * 0.5 + vec3<f32>(0.5); }
        case 2u: {
            let c = floor(i.uv * 8.0);
            let k = abs((c.x + c.y) % 2.0);
            rgb = mix(vec3<f32>(0.22), vec3<f32>(0.85), k) * (0.5 + 0.5 * light);
        }
        case 3u: { rgb = vec3<f32>(fract(i.uv), 0.2); }
        case 4u: { rgb = i.color.rgb * light; }
        case 5u: { rgb = i.tint.rgb * light; }
        case 6u: {
            let c = textureSample(tex, samp, i.uv);
            // Direct3D 9 alpha test: greater than 0, less than 128 or greater or equal 128 (of 255).
            if (i.flags.x == 1u && c.a <= 0.0) { discard; }
            if (i.flags.x == 2u && c.a >= 0.5019608) { discard; }
            if (i.flags.x == 3u && c.a < 0.5019608) { discard; }
            // Normal map: support both BC5/DXN (BO2: X in R, Y in G, B=0, A=1) and DXT5nm (IW4/CoDOL: X in A, Y in G).
            var nn = n;
            if ((u.features & 1u) != 0u && length(i.tangent.xyz) > 0.01) {
                let nm = textureSample(ntex, samp, i.uv);
                let t_vec = normalize(i.tangent.xyz);
                let bn = cross(normalize(i.normal), t_vec) * i.tangent.w;
                if (nm.b < 0.02 && nm.a > 0.99) {
                    let xy = nm.rg * 2.0 - vec2<f32>(1.0);
                    let nz = sqrt(max(1.0 - dot(xy, xy), 0.0));
                    nn = normalize(xy.x * t_vec + xy.y * bn + nz * n);
                } else {
                    let slope = vec2<f32>(nm.a * 4.08 - 2.08, nm.g * 4.06452 - 2.06452);
                    nn = normalize(n + slope.x * t_vec + slope.y * bn);
                }
            }
            // Colour and specular maps are stored with gamma 2.0; the shader squares them (linear light).
            let base = c.rgb * i.color.rgb;
            let albedo = base * base;
            let l_dir = normalize(u.light.xyz);
            let v_dir = normalize(i.world - u.eye.xyz);
            let ndl = clamp(dot(nn, l_dir), 0.0, 1.0);
            var lit: vec3<f32>;
            if (u.sun_color.w > 0.0) {
                // Map mode: sky/ground hemisphere ambient + real map sun + gentle bounce fill.
                let ground_amb = vec3<f32>(0.14, 0.13, 0.12);
                let sky_amb = mix(vec3<f32>(0.24, 0.28, 0.34), u.sky_color.rgb * 0.55 + vec3<f32>(0.12), 0.7);
                let hemi = mix(ground_amb, sky_amb, nn.z * 0.5 + 0.5);
                let bounce = clamp(dot(nn, -l_dir), 0.0, 1.0) * 0.10;
                lit = albedo * (hemi + u.sun_color.rgb * (0.98 * ndl) + vec3<f32>(bounce));
            } else {
                lit = albedo * (0.30 + 0.85 * ndl);
            }
            if ((u.features & 2u) != 0u) {
                // Specular map: colour in rgb, gloss in alpha; cosine power 2^(9.37752 * gloss).
                let sp = textureSample(stex, samp, i.uv);
                let spec_color = sp.rgb * sp.rgb;
                let power = exp2(9.37752 * sp.a);
                let refl = v_dir - 2.0 * dot(nn, v_dir) * nn;
                let lobe = clamp(exp((dot(refl, l_dir) - 0.99925) * (power + 7.0)), 0.0, 1.0);
                let has_env = (i.params.x + i.params.y) > 0.0001;
                let p_min = select(0.04, i.params.x, has_env);
                let p_max = select(0.35, i.params.y, has_env);
                let p_exp = select(3.0, max(i.params.z, 0.5), has_env);
                let fresnel = mix(p_min, p_max, pow(clamp(dot(v_dir, nn) + 1.0, 0.0, 1.0), p_exp));
                let sky_k = mix(0.08, 0.55, clamp(refl.z * 0.5 + 0.5, 0.0, 1.0));
                let sky_tint = select(vec3<f32>(sky_k), mix(u.fog_color.rgb, u.sky_color.rgb, clamp(refl.z, 0.0, 1.0)) * (0.5 + sky_k), u.sun_color.w > 0.0);
                let sun_tint = select(vec3<f32>(1.0), u.sun_color.rgb, u.sun_color.w > 0.0);
                // Water/reflective surfaces without a dedicated spec map still pick up sky Fresnel reflections.
                let eff_spec = select(spec_color, max(spec_color, vec3<f32>(0.35)), has_env && i.params.y > 0.6);
                lit = lit + eff_spec * fresnel * (sun_tint * lobe * 1.2 + sky_tint * (1.0 - 0.5 * sp.a) * 0.55);
            }
            if (u.sun_color.w > 0.0) {
                let dist = length(i.world - u.eye.xyz);
                let d = max(dist - u.sky_color.w, 0.0);
                let fog = (1.0 - exp(-d / u.sun_color.w)) * u.fog_color.w;
                // Additive surfaces (dst == One) must attenuate toward black in fog, never toward fog_color.
                let fog_target = select(u.fog_color.rgb, vec3<f32>(0.0), i.flags.w != 0u);
                lit = mix(lit, fog_target, fog);
                // Soft filmic shoulder keeps bright sunlit architecture from clipping to chalky white.
                lit = lit / (vec3<f32>(1.0) + lit * 0.22);
            }
            rgb = sqrt(max(lit, vec3<f32>(0.0, 0.0, 0.0)));
            let eff_alpha = select(c.a, c.a * i.color.a, i.flags.z != 0u);
            // Lit transparent materials expect premultiplied colour (blend one / inverse source alpha).
            if (i.flags.y == 1u) { rgb = rgb * eff_alpha; }
            alpha = eff_alpha;
        }
        default: {}
    }
    return vec4<f32>(rgb, alpha);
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
    let rd = normalize(far_world - u.eye.xyz);
    let up = clamp(rd.z, 0.0, 1.0);
    let horizon = u.fog_color.rgb;
    let zenith = u.sky_color.rgb;
    var sky = mix(horizon, zenith, pow(up, 0.55));
    if (rd.z < 0.0) {
        sky = mix(horizon, horizon * 0.45, clamp(-rd.z * 3.0, 0.0, 1.0));
    }
    let sdot = max(dot(rd, normalize(u.light.xyz)), 0.0);
    sky = sky + u.sun_color.rgb * (pow(sdot, 14.0) * 0.25 + pow(sdot, 220.0) * 1.1);
    sky = sky / (vec3<f32>(1.0) + sky * 0.22);
    return vec4<f32>(sqrt(max(sky, vec3<f32>(0.0))), 1.0);
}
"#;

const PALETTE: [[u8; 3]; 8] =
    [[235, 110, 100], [110, 180, 235], [140, 215, 130], [235, 200, 100], [190, 140, 230], [100, 215, 200], [235, 150, 190], [170, 170, 170]];

/// Everything that selects a pipeline: the Direct3D-style blend state, cull mode and depth state.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct PipeKey {
    /// (source factor, destination factor, operation) in the engine's numbering; None = blending off
    blend: Option<(u8, u8, u8)>,
    /// 0 none, 1 back, 2 front
    cull: u8,
    depth_write: bool,
    offset: bool,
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
    let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Unorm8x4, 4 => Unorm8x4, 5 => Uint8x4, 6 => Float32x4, 7 => Float32x4];
    let blend = key.blend.map(|(src, dst, op)| {
        let c = wgpu::BlendComponent { src_factor: blend_factor(src), dst_factor: blend_factor(dst), operation: blend_operation(op) };
        wgpu::BlendState { color: c, alpha: c }
    });
    // Opaque geometry is pushed back a little so the wireframe overlay wins; decals (polygon offset) are pulled forward.
    let bias = if topology == wgpu::PrimitiveTopology::LineList {
        wgpu::DepthBiasState::default()
    } else if key.offset {
        wgpu::DepthBiasState { constant: -2, slope_scale: -1.0, clamp: 0.0 }
    } else {
        wgpu::DepthBiasState { constant: 2, slope_scale: 1.0, clamp: 0.0 }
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
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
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
            depth_compare: Some(if ghost { wgpu::CompareFunction::Always } else { wgpu::CompareFunction::LessEqual }),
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

fn build_grid_vertices(spacing: f32, extent: f32) -> Vec<LightVertex> {
    let mut gverts = Vec::new();
    let steps = (extent / spacing).ceil().min(48.0) as i32;
    let ext = steps as f32 * spacing;
    for i in -steps..=steps {
        let c = i as f32 * spacing;
        let (major, axis_x, axis_y) = (i % 4 == 0, i == 0, i == 0);
        let col_x = if axis_x { [0.85, 0.28, 0.28, 0.72] } else if major { [0.52, 0.54, 0.60, 0.42] } else { [0.38, 0.40, 0.46, 0.22] };
        let col_y = if axis_y { [0.30, 0.82, 0.36, 0.72] } else if major { [0.52, 0.54, 0.60, 0.42] } else { [0.38, 0.40, 0.46, 0.22] };
        push_line(&mut gverts, Vec3::new(-ext, c, 0.0), Vec3::new(ext, c, 0.0), col_x);
        push_line(&mut gverts, Vec3::new(c, -ext, 0.0), Vec3::new(c, ext, 0.0), col_y);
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
/// Above `640 MiB` of resident textures, cap newly uploaded `2048+` mip chains at `1024x1024` (4x smaller, zero eviction).
const MIP_TRIM_THRESHOLD_BYTES: u64 = 640 * 1024 * 1024;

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

fn make_samplers(device: &wgpu::Device) -> [wgpu::Sampler; 4] {
    let address = |clamp: bool| if clamp { wgpu::AddressMode::ClampToEdge } else { wgpu::AddressMode::Repeat };
    [0usize, 1, 2, 3].map(|i| {
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("model_texture_sampler"),
            address_mode_u: address(i & 1 != 0),
            address_mode_v: address(i & 2 != 0),
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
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
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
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
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model_pipeline_layout"),
            bind_group_layouts: &[Some(&layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let lines_key = PipeKey { blend: None, cull: 0, depth_write: true, offset: false };
        let lines = build_pipeline(&device, &module, &pipeline_layout, &lines_key, wgpu::PrimitiveTopology::LineList, "fs_line");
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
        let samplers = make_samplers(&device);
        let mut textures = HashMap::new();
        let soft = create_gpu_texture(&device, &queue, &soft_spot());
        let tex_bytes = soft.bytes;
        textures.insert(SOFT_SPOT.to_string(), soft);
        let initial_backend = crate::config::env_var("RENDERER")
            .ok()
            .and_then(|s| crate::render_scene::RenderBackend::from_code(&s))
            .unwrap_or_default();
        Self { device, queue, renderer, layout, tex_layout, textures, tex_bytes, tex_tick: 0, groups: HashMap::new(), samplers, white, flat_normal, black, features: 3, module, pipeline_layout, pipelines: HashMap::new(), lines, light_pipes, sky_pipe, lights: Vec::new(), light_view: LightView::default(), atmosphere: None, studio_sky: None, grid: None, grid_cache: None, fov_y: FOV_Y, last_render_ms: 0.0, last_draw_calls: 0, last_culled_draws: 0, uniforms, bind_group, target: None, scene: None, fx_pipelines: HashMap::new(), fx: None, fx_models: None, chrome: RenderChrome::default(), requested_backend: initial_backend, active_backend: initial_backend, backend_dirty: true, backend_note: None, mirror: crate::render_scene::CpuSceneMirror::default(), prepared_d3d: None, fx_batches_cpu: Vec::new(), d3d9: None, d3d11: None, bgra_target: None }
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
            crate::render_scene::RenderBackend::D3d9 => self.d3d9.as_ref().map_or(self.tex_bytes, crate::d3d9::D3d9Renderer::texture_memory_bytes),
            crate::render_scene::RenderBackend::D3d11 => self.d3d11.as_ref().map_or(self.tex_bytes, crate::d3d11::D3d11Renderer::texture_memory_bytes),
            crate::render_scene::RenderBackend::Wgpu => self.tex_bytes,
        }
    }

    /// Selects the preferred 3D rendering backend (`D3D9`, `D3D11`, or `wgpu`), switching live on the next frame.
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
            crate::render_scene::RenderBackend::D3d9 => self.d3d9.as_ref().map_or("Direct3D 9", crate::d3d9::D3d9Renderer::driver_label),
            crate::render_scene::RenderBackend::D3d11 => self.d3d11.as_ref().map_or("Direct3D 11", crate::d3d11::D3d11Renderer::driver_label),
            crate::render_scene::RenderBackend::Wgpu => "wgpu",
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
    }

    fn rebuild_d3d_scene(&mut self) {
        let need_prep = self.d3d9.is_some()
            || self.d3d11.is_some()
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
        if let Some(r) = &mut self.d3d9 {
            r.set_scene(self.prepared_d3d.as_ref());
        }
        if let Some(r) = &mut self.d3d11 {
            r.set_scene(self.prepared_d3d.as_ref());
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
                self.active_backend = crate::render_scene::RenderBackend::Wgpu;
            }
            crate::render_scene::RenderBackend::D3d9 => {
                if self.d3d9.is_none() {
                    match crate::d3d9::D3d9Renderer::new() {
                        Ok(mut r) => {
                            for (k, img) in &self.mirror.textures {
                                r.upload_texture(k, img);
                            }
                            self.d3d9 = Some(r);
                            self.rebuild_d3d_scene();
                        }
                        Err(e) => {
                            let msg = format!("D3D9 unavailable ({e:#}); fell back to wgpu");
                            crate::log::log(&msg);
                            self.backend_note = Some(msg);
                            self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                            return;
                        }
                    }
                } else if self.prepared_d3d.is_none() && self.mirror.model.is_some() {
                    self.rebuild_d3d_scene();
                }
                self.active_backend = crate::render_scene::RenderBackend::D3d9;
            }
            crate::render_scene::RenderBackend::D3d11 => {
                if self.d3d11.is_none() {
                    match crate::d3d11::D3d11Renderer::new() {
                        Ok(mut r) => {
                            for (k, img) in &self.mirror.textures {
                                r.upload_texture(k, img);
                            }
                            self.d3d11 = Some(r);
                            self.rebuild_d3d_scene();
                        }
                        Err(e) => {
                            let msg = format!("D3D11 unavailable ({e:#}); fell back to wgpu");
                            crate::log::log(&msg);
                            self.backend_note = Some(msg);
                            self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                            return;
                        }
                    }
                } else if self.prepared_d3d.is_none() && self.mirror.model.is_some() {
                    self.rebuild_d3d_scene();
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
        if let Some(r) = &mut self.d3d9 {
            r.clear_textures();
        }
        if let Some(r) = &mut self.d3d11 {
            r.clear_textures();
        }
    }

    /// Uploads a model, replacing the previous one. Returns one entry per surface.
    pub fn set_model(&mut self, model: Option<&Model>, surface_textures: &[SurfaceTextures], states: &[Option<MaterialState>], env: &[Option<[f32; 4]>]) {
        use wgpu::util::DeviceExt;
        self.mirror.model = model.cloned();
        self.mirror.surface_textures = surface_textures.to_vec();
        self.mirror.states = states.to_vec();
        self.mirror.env = env.to_vec();
        if model.is_none() {
            self.mirror.extras = Default::default();
        }
        self.rebuild_d3d_scene();
        let Some(model) = model else {
            self.scene = None;
            return;
        };
        let buf = |label: &str, data: &[u8], usage| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: data, usage });
        // Keep each vertex buffer well under wgpu's default 256 MiB max_buffer_size (large BO2 zombies maps exceed 6M vertices).
        const MAX_CHUNK_VERTS: usize = 2_000_000;
        let mut vertex_bufs: Vec<wgpu::Buffer> = Vec::new();
        let mut cpu: Vec<Vec<GpuVertex>> = Vec::new();
        let mut vertices: Vec<GpuVertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut edges: Vec<u32> = Vec::new();
        let mut draws = Vec::new();
        let total_tris: usize = model.surfaces.iter().map(|s| s.indices.len() / 3).sum();
        let build_edges = total_tris <= 250_000;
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
            let flags = state.map_or([0u8; 4], |st| [st.alpha_test, st.premultiplied() as u8, st.blended() as u8, (st.blended() && st.dst == 2) as u8]);
            let params = env.get(si).copied().flatten().unwrap_or([0.0; 4]);
            vertices.extend(s.vertices.iter().map(|v| GpuVertex { pos: v.pos, normal: v.normal, uv: v.uv, color: v.color, tint: [tint[0], tint[1], tint[2], 255], flags, tangent: [v.tangent[0], v.tangent[1], v.tangent[2], v.binormal_sign], params }));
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
                textures: {
                    let t = surface_textures.get(si).cloned().unwrap_or_default();
                    [t.color, t.normal, t.spec].map(|n| n.map(|n| n.to_ascii_lowercase()))
                },
                state,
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
        if self.d3d9.is_some() || self.d3d11.is_some() || self.requested_backend != crate::render_scene::RenderBackend::Wgpu {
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
            if self.d3d9.is_some() || self.d3d11.is_some() || self.requested_backend != crate::render_scene::RenderBackend::Wgpu {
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
                let flags = state.map_or([0u8; 4], |st| [st.alpha_test, st.premultiplied() as u8, 0, 0]);
                let base = vertices.len() as u32;
                vertices.extend(s.vertices.iter().map(|v| {
                    let pos = origin + axis * (Vec3::from(v.pos) * m.scale);
                    let normal = (axis * Vec3::from(v.normal)).normalize_or_zero();
                    let tangent = axis * Vec3::from(v.tangent);
                    GpuVertex { pos: pos.to_array(), normal: normal.to_array(), uv: v.uv, color: v.color, tint: [255; 4], flags, tangent: [tangent.x, tangent.y, tangent.z, v.binormal_sign], params: [0.0; 4] }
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
                    depth_write: state.is_none_or(|st| st.depth_write),
                    offset: state.is_some_and(|st| st.polygon_offset),
                };
                let t = m.textures.get(si).cloned().unwrap_or_default();
                draws.push((first, indices.len() as u32 - first, key, [t.color, t.normal, t.spec].map(|n| n.map(|n| n.to_ascii_lowercase()))));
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
                depth_write: false,
                offset: state.is_some_and(|st| st.polygon_offset),
            };
            let one = key.blend.is_some_and(|(src, _, _)| src == 2);
            let flags = [state.map_or(0, |st| st.alpha_test), one as u8, 0, 0];
            // an image not loaded (yet) draws the soft spot rather than a white square
            let loaded = b.texture.as_ref().map(|t| t.to_ascii_lowercase()).filter(|t| self.textures.contains_key(t));
            let first = vertices.len() as u32;
            vertices.extend(b.vertices.iter().map(|v| GpuVertex { pos: v.pos, normal: [0.0, 0.0, 1.0], uv: v.uv, color: v.color, tint: [255; 4], flags, tangent: [1.0, 0.0, 0.0, 1.0], params: [0.0; 4] }));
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
            draws.push((first, vertices.len() as u32 - first, key, [texture, None, None]));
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
        if let Some(r) = &mut self.d3d9 {
            r.upload_texture(&key, eff_img);
        }
        if let Some(r) = &mut self.d3d11 {
            r.upload_texture(&key, eff_img);
        }
        let mut tex = create_gpu_texture(&self.device, &self.queue, eff_img);
        self.tex_tick = self.tex_tick.wrapping_add(1);
        tex.last_used = self.tex_tick;
        let new_bytes = tex.bytes;
        if let Some(old) = self.textures.insert(key.clone(), tex) {
            self.tex_bytes = self.tex_bytes.saturating_sub(old.bytes);
        }
        self.tex_bytes = self.tex_bytes.saturating_add(new_bytes);
        // Only invalidate bind groups that actually reference `key` (instead of wiping all bind groups).
        self.groups.retain(|k, _| !k.iter().flatten().any(|n| n == &key));
        // Evict least-recently-used textures when VRAM budget is exceeded.
        if self.tex_bytes > MAX_GPU_TEX_BYTES {
            let mut evictable: Vec<(u64, String, u64)> = self
                .textures
                .iter()
                .filter(|(k, _)| k.as_str() != SOFT_SPOT && k.as_str() != key.as_str())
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

    /// Turns the normal-map and specular-map contributions on or off.
    pub fn set_features(&mut self, normal: bool, spec: bool) {
        self.features = normal as u32 | (spec as u32) << 1;
    }

    /// Makes sure the bind group for this combination of colour / normal / specular maps exists.
    fn ensure_group(&mut self, key: &[Option<String>; 3]) {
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
        let sampler = &self.samplers[color.clamp.0 as usize | (color.clamp.1 as usize) << 1];
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model_texture_group"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&color.view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&normal.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&spec.view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        });
        self.groups.insert(key.clone(), group);
    }

    pub fn has_texture(&self, name: &str) -> bool {
        self.textures.contains_key(&name.to_ascii_lowercase())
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

    fn ensure_bgra_target(&mut self, size: (u32, u32)) {
        if self.bgra_target.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        if let Some(old) = self.bgra_target.take()
            && let (Some(r), Some(id)) = (&self.renderer, old.id)
        {
            r.write().free_texture(&id);
        }
        let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("d3d9_bgra_color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let depth = self
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("d3d9_dummy_depth"),
                size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        let id = self.renderer.as_ref().map(|r| r.write().register_native_texture(&self.device, &view, wgpu::FilterMode::Linear));
        self.bgra_target = Some(Target { texture, view, depth, id, size });
    }

    /// Draws the scene; returns the egui texture to show (None when headless). `visible[i]` selects surfaces.
    pub fn render(&mut self, size: (u32, u32), camera: &Camera, shading: Shading, cull: Cull, wireframe: bool, visible: &[bool]) -> Option<TextureId> {
        let render_start = std::time::Instant::now();
        let size = (size.0.clamp(16, 8192), size.1.clamp(16, 8192));
        self.ensure_active_backend();

        if self.active_backend == crate::render_scene::RenderBackend::D3d9 {
            let d3d_size = (size.0.min(4096), size.1.min(4096));
            let gverts = self.grid.map_or_else(Vec::new, |(sp, ext)| build_grid_vertices(sp, ext));
            let (ltris, llines) = if self.light_view.show && !self.lights.is_empty() {
                light_geometry(&self.lights, &self.light_view, camera, d3d_size, &self.chrome)
            } else {
                (Vec::new(), Vec::new())
            };
            let d3d9_res = self.d3d9.as_mut().map(|r| {
                let bytes = r
                    .render_bgra(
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
            match d3d9_res {
                Some(Ok((bgra, draws, culled))) => {
                    self.ensure_bgra_target(d3d_size);
                    if let Some(t) = &self.bgra_target {
                        self.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &t.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &bgra,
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
                    let msg = format!("D3D9 render failed ({e:#}); fell back to wgpu");
                    crate::log::log(&msg);
                    self.backend_note = Some(msg);
                    self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                }
                None => {
                    self.active_backend = crate::render_scene::RenderBackend::Wgpu;
                }
            }
        } else if self.active_backend == crate::render_scene::RenderBackend::D3d11 {
            let d3d_size = (size.0.min(4096), size.1.min(4096));
            let gverts = self.grid.map_or_else(Vec::new, |(sp, ext)| build_grid_vertices(sp, ext));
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
        let (light_vec, sun_color, sky_color, fog_color) = match (self.atmosphere, self.studio_sky) {
            (Some(a), _) => {
                let d = Vec3::from(a.sun_dir);
                let l = if d.length_squared() > 1e-6 { d.normalize() } else { cam_light };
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
        let uniforms = Uniforms {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: inv_view_proj.to_cols_array_2d(),
            light: light_vec.extend(0.0).to_array(),
            eye: eye.extend(1.0).to_array(),
            sun_color,
            sky_color,
            fog_color,
            mode: shading.code(),
            features: self.features,
            _pad: [0; 2],
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
        // Plan the draws: frustum-cull off-screen surfaces, then sort opaque before blended and batch
        // consecutive draws by (pipeline, vertex buffer, textures) to minimize Vulkan state binds.
        let frustum = Frustum::from_view_proj(view_proj);
        let mut culled_draws = 0usize;
        let mut plan: Vec<(usize, PipeKey)> = Vec::new();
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
                let key = PipeKey {
                    blend: state.filter(|st| st.blended()).map(|st| (st.src, st.dst, st.op)),
                    cull: forced.unwrap_or(material_cull),
                    depth_write: state.is_none_or(|st| st.depth_write),
                    offset: state.is_some_and(|st| st.polygon_offset),
                };
                plan.push((i, key));
            }
            if shading == Shading::Textured {
                // Opaque and alpha-cutout surfaces first, then blended in sort-key order; within each
                // bucket, group by pipeline, vertex buffer, and texture set to minimize bind switches.
                plan.sort_by(|(ia, ka), (ib, kb)| {
                    let da = &scene.draws[*ia];
                    let db = &scene.draws[*ib];
                    let sk_a = da.state.map_or(0, |st| st.sort_key);
                    let sk_b = db.state.map_or(0, |st| st.sort_key);
                    ka.blend
                        .is_some()
                        .cmp(&kb.blend.is_some())
                        .then_with(|| sk_a.cmp(&sk_b))
                        .then_with(|| (ka.blend, ka.cull, ka.depth_write, ka.offset).cmp(&(kb.blend, kb.cull, kb.depth_write, kb.offset)))
                        .then_with(|| da.vbuf.cmp(&db.vbuf))
                        .then_with(|| da.textures.cmp(&db.textures))
                });
            }
        }
        let none_key: [Option<String>; 3] = [None, None, None];
        self.ensure_group(&none_key);
        if let Some(scene) = &self.scene {
            let keys: Vec<[Option<String>; 3]> = plan.iter().map(|(i, _)| scene.draws[*i].textures.clone()).collect();
            for k in &keys {
                self.ensure_group(k);
            }
        }
        let model_keys: Vec<(PipeKey, [Option<String>; 3])> = self.fx_models.as_ref().map_or(Vec::new(), |f| f.draws.iter().map(|d| (d.2, d.3.clone())).collect());
        for (key, tex) in &model_keys {
            self.ensure_group(tex);
            if !self.pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_main");
                self.pipelines.insert(*key, p);
            }
        }
        let fx_keys: Vec<(PipeKey, [Option<String>; 3])> = self.fx.as_ref().map_or(Vec::new(), |f| f.draws.iter().map(|d| (d.2, d.3.clone())).collect());
        for (key, tex) in &fx_keys {
            self.ensure_group(tex);
            if !self.fx_pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_fx");
                self.fx_pipelines.insert(*key, p);
            }
        }
        for (_, key) in &plan {
            if !self.pipelines.contains_key(key) {
                let p = build_pipeline(&self.device, &self.module, &self.pipeline_layout, key, wgpu::PrimitiveTopology::TriangleList, "fs_main");
                self.pipelines.insert(*key, p);
            }
        }
        if let Some((spacing, extent)) = self.grid {
            let gkey = (spacing.to_bits(), extent.to_bits());
            if !self.grid_cache.as_ref().is_some_and(|(k, _, _)| *k == gkey) {
                use wgpu::util::DeviceExt;
                let gverts = build_grid_vertices(spacing, extent);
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
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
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
            if self.grid.is_some()
                && let Some((_, gb, gcount)) = &self.grid_cache
            {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_pipeline(&self.light_pipes[3]);
                pass.set_vertex_buffer(0, gb.slice(..));
                pass.draw(0..*gcount, 0..1);
                draw_calls += 1;
            }
            if let Some(scene) = &self.scene {
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_index_buffer(scene.indices.slice(..), wgpu::IndexFormat::Uint32);
                let mut bound_vbuf: Option<usize> = None;
                let mut bound_pipe: Option<PipeKey> = None;
                let mut bound_tex: Option<&[Option<String>; 3]> = None;
                for (i, key) in &plan {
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
                        }
                    }
                }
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
        let is_bgra = self.active_backend == crate::render_scene::RenderBackend::D3d9;
        let t = if is_bgra { self.bgra_target.as_ref()? } else { self.target.as_ref()? };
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
        if is_bgra {
            for px in out.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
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
        (!v.backend_dirty && v.active_backend() != *selected).then(|| {
            format!(
                "{} -> {}",
                selected.code().to_uppercase(),
                v.active_backend().code().to_uppercase()
            )
        })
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
