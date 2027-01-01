//! The map view: the world geometry of a zone (CoD4, WaW, Modern Warfare 2, Black Ops, Modern Warfare 3,
//! Call of Duty Online, Black Ops II, NX1, Ghosts and Infinite Warfare) in the 3D viewer, a surface per material.

use super::App;
use crate::export::t6::ImageStore as T6ImageStore;
use crate::log;
use crate::model::Model;
use crate::modelindex::{MaterialState, SurfaceTextures};
use crate::modeltex::{self, TexImage};
use crate::viewer::{self, Atmosphere, Camera, Cull, LightClass, LightMarker, LightView, Shading, Viewer};
use crate::zone::t6_world::T6Atmosphere;
use crate::zone::mapscene::{self, Object};
use crate::zone::mapedit::MapEdit;
use crate::zone::world::{LightKind, MapLights};
use crate::zone::{Zone, export as zexport, fastfile, stock, world};
use anyhow::{Context, Result};
use eframe::egui::{self, Color32, Pos2, Rect};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

pub(super) struct MapLoaded {
    model: Model,
    names: Vec<String>,
    textures: Vec<SurfaceTextures>,
    states: Vec<Option<MaterialState>>,
    env: Vec<Option<[f32; 4]>>,
    image_hashes: HashMap<String, u32>,
    ipak_store: Option<Arc<T6ImageStore>>,
    iw6_store: Option<Arc<crate::zone::iw6_assets::Iw6ImageProvider>>,
    iw7_store: Option<Arc<crate::zone::iw7_assets::Iw7ImageProvider>>,
    lights: MapLights,
    t6_atmosphere: Option<T6Atmosphere>,
    /// Leading world BSP surfaces (anything from `world_surfaces..names.len()` is a placed static model).
    world_surfaces: usize,
    scene_extras: crate::render_scene::WorldSceneExtras,
    map_fx: Option<crate::map_fx::MapFxRuntime>,
    map_vision: Option<crate::vision::VisionSettings>,
}

impl MapLoaded {
    fn simple((model, names, textures, lights): (Model, Vec<String>, Vec<SurfaceTextures>, MapLights)) -> Self {
        let world_surfaces = names.len();
        Self { model, names, textures, states: Vec::new(), env: Vec::new(), image_hashes: HashMap::new(), ipak_store: None, iw6_store: None, iw7_store: None, lights, t6_atmosphere: None, world_surfaces, scene_extras: Default::default(), map_fx: None, map_vision: None }
    }

    fn from_iw(d: crate::zone::iw_world::IwMapData) -> Self {
        Self { model: d.model, names: d.names, textures: d.textures, states: d.states, env: d.env, image_hashes: HashMap::new(), ipak_store: None, iw6_store: None, iw7_store: None, lights: d.lights, t6_atmosphere: None, world_surfaces: d.world_surfaces, scene_extras: d.scene_extras, map_fx: None, map_vision: None }
    }

    fn from_codol(d: crate::zone::world::CodolMapData) -> Self {
        Self { model: d.model, names: d.names, textures: d.textures, states: d.states, env: d.env, image_hashes: HashMap::new(), ipak_store: None, iw6_store: None, iw7_store: None, lights: d.lights, t6_atmosphere: None, world_surfaces: d.world_surfaces, scene_extras: d.scene_extras, map_fx: None, map_vision: None }
    }
}

/// Interactive camera control mode for the map viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CameraMode {
    #[default]
    Orbit,
    Fly,
    Walk,
}

impl CameraMode {
    pub(super) const ALL: [(Self, &'static str); 3] = [
        (Self::Orbit, "Camera: Orbit"),
        (Self::Fly, "Camera: Fly"),
        (Self::Walk, "Camera: Walk"),
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Orbit => "Camera: Orbit",
            Self::Fly => "Camera: Fly",
            Self::Walk => "Camera: Walk",
        }
    }
}

/// Gametype spawn & objective entity overlay filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GametypeFilter {
    #[default]
    Off,
    All,
    Tdm,
    Ffa,
    Sd,
    Dom,
    Hq,
    Ctf,
    Zombies,
}

impl GametypeFilter {
    pub(super) const ALL: [(Self, &'static str); 9] = [
        (Self::Off, "Spawns: Off"),
        (Self::All, "Spawns: All"),
        (Self::Tdm, "Spawns: TDM"),
        (Self::Ffa, "Spawns: FFA"),
        (Self::Sd, "Spawns: S&D"),
        (Self::Dom, "Spawns: Dom"),
        (Self::Hq, "Spawns: HQ"),
        (Self::Ctf, "Spawns: CTF"),
        (Self::Zombies, "Spawns: Zombies"),
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Off => "Spawns: Off",
            Self::All => "Spawns: All",
            Self::Tdm => "Spawns: TDM",
            Self::Ffa => "Spawns: FFA",
            Self::Sd => "Spawns: S&D",
            Self::Dom => "Spawns: Dom",
            Self::Hq => "Spawns: HQ",
            Self::Ctf => "Spawns: CTF",
            Self::Zombies => "Spawns: Zombies",
        }
    }

    pub(super) fn matches_classname(self, classname: &str) -> bool {
        let c = classname.to_ascii_lowercase();
        match self {
            Self::Off => false,
            Self::All => c.contains("spawn") || c.contains("flag") || c.contains("bomb") || c.contains("dom") || c.contains("hq") || c.contains("hardpoint"),
            Self::Tdm => c.contains("mp_tdm_spawn"),
            Self::Ffa => c.contains("mp_dm_spawn"),
            Self::Sd => c.contains("mp_sd_spawn") || c.contains("bombzone") || c.contains("sd_"),
            Self::Dom => c.contains("mp_dom_spawn") || c.contains("dom_flag") || c.contains("flag_primary"),
            Self::Hq => c.contains("mp_hq") || c.contains("koth") || c.contains("hardpoint"),
            Self::Ctf => c.contains("mp_ctf") || c.contains("ctf_"),
            Self::Zombies => c.contains("zombie") || c.contains("zm_") || c.contains("info_player_start"),
        }
    }
}

/// Collision & clip overlay mode in the map viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ClipOverlay {
    #[default]
    Off,
    All,
    PlayerClip,
    BulletClip,
    Mantle,
    Triggers,
}

impl ClipOverlay {
    pub(super) const ALL: [(Self, &'static str); 6] = [
        (Self::Off, "Clip: Off"),
        (Self::All, "Clip: All"),
        (Self::PlayerClip, "Clip: Player"),
        (Self::BulletClip, "Clip: Bullet"),
        (Self::Mantle, "Clip: Mantle"),
        (Self::Triggers, "Clip: Triggers"),
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Off => "Clip: Off",
            Self::All => "Clip: All",
            Self::PlayerClip => "Clip: Player",
            Self::BulletClip => "Clip: Bullet",
            Self::Mantle => "Clip: Mantle",
            Self::Triggers => "Clip: Triggers",
        }
    }
}

pub(super) type MapResult = Result<MapLoaded, String>;
/// What the reading thread sends back: the map, and the editable map source + prebuilt editor layers when the zone has them.
pub(super) type MapMessage = (
    MapResult,
    Option<MapEdit>,
    Option<mapscene::Layer>,
    Vec<mapscene::Layer>,
);

/// Non-rendered utility/editor materials hidden by default so they do not obscure the map.
fn is_utility_material(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("sky")
        || n.contains("shadow")
        || n.contains("caulk")
        || n.contains("nodraw")
        || n.contains("occluder")
        || n.contains("portal")
        || n.contains("clip")
        || n.contains("trigger")
        || n.contains("collision")
        || n.contains("hint")
        || n.contains("mantle")
        || n.contains("volume")
}

enum Tex {
    Loading,
    Done,
}

/// Computes per-part `[min, max]` AABBs once when building an editor layer so [`MapView::pick`]
/// prunes >99% of parts in `O(parts)` slab tests before touching triangles.
fn compute_part_bounds(surface: &crate::model::Surface, parts: &[mapscene::Part]) -> Vec<([f32; 3], [f32; 3])> {
    parts
        .iter()
        .map(|p| {
            let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            if let Some(slice) = surface.vertices.get(p.vertices.clone()) {
                for v in slice {
                    for a in 0..3 {
                        lo[a] = lo[a].min(v.pos[a]);
                        hi[a] = hi[a].max(v.pos[a]);
                    }
                }
            }
            (lo, hi)
        })
        .collect()
}

/// Fast ray-vs-AABB slab intersection returning entry distance `t >= 0.0` (or `0.0` if origin is inside).
fn ray_aabb(o: [f32; 3], inv_d: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> Option<f32> {
    if !(lo[0] <= hi[0] && lo[1] <= hi[1] && lo[2] <= hi[2]) {
        return None;
    }
    let (mut tmin, mut tmax) = (0.0f32, f32::INFINITY);
    for a in 0..3 {
        let t0 = (lo[a] - o[a]) * inv_d[a];
        let t1 = (hi[a] - o[a]) * inv_d[a];
        let (near, far) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
        tmin = tmin.max(near);
        tmax = tmax.min(far);
        if tmax < tmin {
            return None;
        }
    }
    Some(tmin)
}

/// One editor layer appended to the world model, with the object every run of it belongs to.
pub(super) struct LayerInfo {
    pub(super) name: &'static str,
    /// Surface index in the displayed model.
    pub(super) surface: usize,
    pub(super) triangles: usize,
    parts: Vec<mapscene::Part>,
    /// Precomputed world-space AABBs parallel to `parts` for accelerated picking.
    part_bounds: Vec<([f32; 3], [f32; 3])>,
}

/// What a gizmo drag does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformMode {
    Move,
    Rotate,
    Scale,
}

impl TransformMode {
    pub(super) const ALL: [(TransformMode, &'static str); 3] = [(TransformMode::Move, "Move"), (TransformMode::Rotate, "Rotate"), (TransformMode::Scale, "Scale")];
}

/// A gizmo drag in progress: the object, the world axis, the placement at the start and the screen vector one gizmo length
/// along that axis.
#[derive(Clone, Copy)]
struct DragState {
    object: Object,
    axis: usize,
    mode: TransformMode,
    origin: [f64; 3],
    axis0: [[f64; 3]; 3],
    scale0: f64,
    screen: egui::Vec2,
    world_len: f64,
}

/// One gizmo axis on screen: its end, the screen vector of one full gizmo length, and that length in world units.
#[derive(Clone, Copy)]
struct AxisHandle {
    end: Pos2,
    screen: egui::Vec2,
    len: f64,
}

/// What the inspector asks the view to do.
pub(super) enum InspectorAction {
    Undo,
    Redo,
    Validate,
    Plan,
    Save,
    ExportMap,
    Duplicate,
    Delete,
    AddEntityPreset(String),
    AddBoxBrush { size: [f64; 3], material: String },
    HollowBrush { thickness: f64 },
    ClipBrush { axis: usize, positive: bool },
    SubtractBrush,
    SetBrushMaterial(String),
    SetBrushContents(u32),
    ScatterHere,
    SetKey(usize, usize, String),
    RemoveKey(usize, usize),
    AddKey(String, String),
    DropToGround,
}

/// `ATLAS_SELECTION=static:N`, `entity:N` or `brush:MODEL:INDEX`: preselect an object for screenshots.
fn selection_from_spec(spec: &str, source: Option<&crate::zone::mapsrc::MapSource>) -> Option<Object> {
    let source = source?;
    let parts: Vec<&str> = spec.split(':').collect();
    let index = |v: &str| v.parse::<usize>().ok();
    match parts.as_slice() {
        ["static", i] => index(i).filter(|i| *i < source.models.len()).map(Object::Static),
        ["entity", i] => index(i).filter(|i| *i < source.entities.len()).map(Object::Entity),
        ["brush", model, brush] => {
            let (model, brush) = (index(model)?, index(brush)?);
            let ok = if model == 0 { brush < source.world.len() } else { source.submodels.iter().any(|(id, b)| *id == model as u32 && brush < b.len()) };
            ok.then_some(Object::Brush { model: model as u32, brush })
        }
        _ => None,
    }
}

/// Three decimals, the precision a `.map` keeps.
fn fmt3v(v: [f64; 3]) -> String {
    format!("{:.3} {:.3} {:.3}", v[0], v[1], v[2])
}

fn ray_triangle(o: [f32; 3], d: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> Option<f32> {
    let sub = |x: [f32; 3], y: [f32; 3]| [x[0] - y[0], x[1] - y[1], x[2] - y[2]];
    let cross = |x: [f32; 3], y: [f32; 3]| [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let dot = |x: [f32; 3], y: [f32; 3]| x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv = 1.0 / det;
    let t0 = sub(o, a);
    let u = dot(t0, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(t0, e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot(e2, q) * inv;
    (t > 1e-4).then_some(t)
}

fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// The drag in pixels along the handle's screen direction (negative when dragged the other way).
fn gizmo_screen_amount(screen: egui::Vec2, drag: egui::Vec2) -> f64 {
    let length = screen.length();
    if length < 1e-3 {
        return 0.0;
    }
    (drag.dot(screen) / length) as f64
}

/// Rotates `rows` (the axis of a model) around world axis `axis` by `angle` radians.
fn rotate_rows(axis: usize, angle: f64, rows: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut e = [0.0; 3];
    e[axis] = 1.0;
    let (s, c) = angle.sin_cos();
    let cross = |v: [f64; 3]| [e[1] * v[2] - e[2] * v[1], e[2] * v[0] - e[0] * v[2], e[0] * v[1] - e[1] * v[0]];
    let dot = |v: [f64; 3]| e[0] * v[0] + e[1] * v[1] + e[2] * v[2];
    std::array::from_fn(|r| {
        let v = rows[r];
        let k = cross(v);
        let d = dot(v);
        std::array::from_fn(|i| v[i] * c + k[i] * s + e[i] * d * (1.0 - c))
    })
}

/// The world distance a gizmo drag means: the drag projected on the axis's screen direction, rounded to `grid` when positive.
fn gizmo_amount(screen: egui::Vec2, world_len: f64, drag: egui::Vec2, grid: f64) -> f64 {
    let length = screen.length();
    if length < 1e-3 {
        return 0.0;
    }
    let mut amount = (drag.dot(screen) / (length * length)) as f64 * world_len;
    if grid > 0.0 {
        amount = (amount / grid).round() * grid;
    }
    amount
}

/// The gizmo axis nearest the pointer within 10 pixels.
fn axis_hit(start: Pos2, axes: &[Option<AxisHandle>; 3], p: Pos2) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for (axis, handle) in axes.iter().enumerate() {
        let Some(handle) = handle else { continue };
        let d = segment_distance(p, start, handle.end);
        if d < 10.0 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, axis));
        }
    }
    best.map(|(_, axis)| axis)
}

pub(super) struct MapView {
    pub(super) active: bool,
    title: String,
    viewer: Option<Viewer>,
    /// The theme's marker colours (set by the app when the theme changes).
    pub(super) chrome: crate::theme::MarkerColors,
    /// The theme's UI colours, for the inspector and overlay.
    pub(super) colors: crate::theme::ThemeColors,
    /// The theme's icon glyphs.
    pub(super) icons: crate::theme::IconMap,
    camera: Camera,
    model: Option<Arc<Model>>,
    names: Vec<String>,
    uploaded: bool,
    shading: Shading,
    cull: Cull,
    wire: bool,
    pub(super) visible: Vec<bool>,
    /// The map's lights, as the viewer draws them (the sun's marker sits at the middle of the play area), what is drawn, and the
    /// light under the pointer or pinned by `ATLAS_VIEW=light=N`.
    lights: MapLights,
    markers: Vec<LightMarker>,
    show_lights: bool,
    light_mask: u8,
    light_pin: Option<usize>,
    light_hover: Option<usize>,
    marker_info: Vec<String>,
    /// `ATLAS_VIEW` options, applied once the map is there (for screenshots).
    pending_view: Option<String>,
    surface_tex: Vec<SurfaceTextures>,
    surface_states: Vec<Option<MaterialState>>,
    surface_env: Vec<Option<[f32; 4]>>,
    image_hashes: Arc<HashMap<String, u32>>,
    ipak_store: Option<Arc<T6ImageStore>>,
    iw6_store: Option<Arc<crate::zone::iw6_assets::Iw6ImageProvider>>,
    iw7_store: Option<Arc<crate::zone::iw7_assets::Iw7ImageProvider>>,
    world_surfaces: usize,
    static_end: usize,
    show_static: bool,
    use_sun: bool,
    use_normal: bool,
    use_spec: bool,
    atmosphere: Option<Atmosphere>,
    tex_state: std::collections::HashMap<String, Tex>,
    tex_ok: usize,
    tex_rx: Option<Receiver<(String, Result<TexImage, String>)>>,
    tex_tx: Option<std::sync::mpsc::Sender<(String, Result<TexImage, String>)>>,
    pub(super) rx: Option<Receiver<MapMessage>>,
    /// The editable source of a CoDOL map (collision brushes, static models, entities) and its undo history, when the zone
    /// has one. Kept across the view's lifetime so picking and the gizmo can address its objects.
    pub(super) doc: Option<MapEdit>,
    /// The editor layers appended after the world's surfaces, with the object of each run.
    pub(super) layers: Vec<LayerInfo>,
    /// How many surfaces of `model` are the zone's world, before the editor layers.
    base_surfaces: usize,
    /// The terrain collision layer, kept to rebuild the preview after an edit.
    terrain: Option<mapscene::Layer>,
    /// Cached Rapier collision world built lazily from `doc.source().world`.
    collision_cache: Option<Arc<crate::physics::CollisionWorld>>,
    /// Cached entity target <-> targetname wiring graph (rebuilt only on entity edits).
    wiring_cache: Option<crate::zone::spatial::TargetWiring>,
    /// Cached AI pathnode navigation graph (rebuilt only on entity edits).
    nav_cache: Option<crate::zone::spatial::NavGraph>,
    /// Last map-loading error shown inline in the viewport and as an error toast.
    last_error: Option<String>,
    /// The selected editable object, the one under the pointer, and the gizmo drag in progress.
    pub(super) selection: Option<Object>,
    hover_object: Option<Object>,
    drag: Option<DragState>,
    /// What the gizmo does (move, rotate or scale).
    pub(super) mode: TransformMode,
    /// Snap step for gizmo drags in world units; 0 turns snapping off.
    pub(super) grid: f64,
    /// Inspector state: the entity key being edited, its value, and a key/value to add.
    pub(super) key_choice: Option<usize>,
    pub(super) value_buf: String,
    pub(super) new_key: String,
    pub(super) new_value: String,
    /// What the last edit or save did.
    pub(super) message: Option<String>,
    /// Pre-save integrity report produced by Check or before Save.
    pub(super) validation: Option<crate::zone::backend::PreSaveReport>,
    /// Dedicated Map Editor panel state (outliner, layers, plan preview).
    pub(super) editor: super::mapeditor::EditorState,
    cursor_locked: bool,
    cursor_grab_applied: bool,
    skip_next_mouse_delta: bool,
    fly_speed: f32,
    /// Show the calibrated `Z = 0` Vulkan reference grid overlay.
    show_grid: bool,
    scene_extras: crate::render_scene::WorldSceneExtras,
    map_fx: Option<crate::map_fx::MapFxRuntime>,
    show_fx: bool,
    map_vision: Option<crate::vision::VisionSettings>,
    vision_preset: crate::vision::VisionPreset,
    quality: crate::render_scene::RenderQuality,
    source_path: Option<PathBuf>,
    camera_mode: CameraMode,
    player: crate::pmove::PlayerState,
    gametype_filter: GametypeFilter,
    clip_overlay: ClipOverlay,
}

impl MapView {
    pub(super) fn validation_counts(&self) -> Option<(usize, usize)> {
        self.validation.as_ref().map(|v| (v.errors(), v.warnings()))
    }

    pub(super) fn validation_rows(&self) -> Vec<(bool, String, String)> {
        let Some(v) = &self.validation else {
            return Vec::new();
        };
        v.issues
            .iter()
            .map(|i| {
                (
                    i.severity == crate::zone::backend::IssueSeverity::Error,
                    i.area.clone(),
                    i.message.clone(),
                )
            })
            .collect()
    }

    pub(super) fn plan_summary(&self) -> Option<&str> {
        self.editor.plan_summary.as_deref()
    }

    /// Options as `ATLAS_VIEW` gives them (`key=value,...`), for screenshots: `lights=1`, `types=sun+omni+spot+hero` (the kinds drawn),
    /// `light=N` (pins the N-th marker: its reach is drawn), `wire=1`, `shading=normals|lit|...`, `yaw=` and `pitch=` in degrees, and
    /// `zoom=` (a factor on the camera distance).
    fn apply_options(&mut self, spec: &str) {
        for kv in spec.split(',') {
            let Some((k, v)) = kv.split_once('=') else { continue };
            match k {
                "lights" => self.show_lights = v != "0",
                "types" => self.light_mask = LightClass::ALL.iter().filter(|c| v.split('+').any(|t| t == c.name())).fold(0, |m, c| m | c.bit()),
                "light" => self.light_pin = v.parse().ok(),
                "wire" => self.wire = v == "1",
                "layers" => {
                    // `layers=brush+static` switches the editor layers whose name contains one of the words on ("all", "none")
                    for info in &self.layers {
                        if let Some(on) = self.visible.get_mut(info.surface) {
                            *on = v == "all" || (v != "none" && v.split('+').any(|t| info.name.contains(t)));
                        }
                    }
                }
                "shading" => self.shading = Shading::ALL.iter().find(|(_, n)| n.to_ascii_lowercase().replace(' ', "") == v).map_or(self.shading, |x| x.0),
                "yaw" => self.camera.yaw = v.parse::<f32>().unwrap_or(0.0).to_radians(),
                "pitch" => self.camera.pitch = v.parse::<f32>().unwrap_or(0.0).to_radians(),
                "zoom" => self.camera.dist *= v.parse::<f32>().unwrap_or(1.0),
                _ => {}
            }
        }
    }

    /// Adds `deg` degrees to the camera yaw (used by `ATLAS_SHOT_ORBIT_STEP`).
    pub fn orbit_yaw_by(&mut self, deg: f32) {
        self.camera.yaw += deg.to_radians();
    }

    /// Whether the map or its textures are still being read (the screenshot hook waits for this).
    pub(super) fn is_busy(&self) -> bool {
        self.rx.is_some() || self.tex_state.values().any(|s| matches!(s, Tex::Loading))
    }

    pub(super) fn set_cursor_locked(&mut self, ctx: &egui::Context, locked: bool) {
        self.cursor_locked = locked;
        if locked != self.cursor_grab_applied {
            let grab = if locked { egui::CursorGrab::Locked } else { egui::CursorGrab::None };
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!locked));
            self.cursor_grab_applied = locked;
            if locked {
                self.skip_next_mouse_delta = true;
            }
        }
    }

    /// Rebuilds the editor layers with the new colours (a live recolour while a map is open).
    pub(super) fn refresh_colors(&mut self, theme: &crate::theme::Theme) {
        self.set_theme(theme);
        if self.doc.is_some() {
            self.rebuild_layers();
        }
    }

    /// The theme's colours; the viewer takes its render chrome from the same theme.
    pub(super) fn set_theme(&mut self, theme: &crate::theme::Theme) {
        self.chrome = theme.markers.clone();
        self.colors = theme.colors.clone();
        self.icons = theme.icons.clone();
    }

    pub(super) fn release_cursor_lock(&mut self, ctx: &egui::Context) {
        self.set_cursor_locked(ctx, false);
    }

    /// The editable object at a viewport pixel (origin top left, `size` in pixels), from the editor layers only.
    /// Uses per-part AABB slab pruning before testing triangles inside each hit part.
    fn pick(&self, pixel: [f32; 2], size: (u32, u32)) -> Option<Object> {
        let model = self.model.as_ref()?;
        let (origin, dir) = self.camera.ray(pixel, size);
        let (o, d) = (origin.to_array(), dir.to_array());
        let inv_d = [
            if d[0].abs() > 1e-8 { 1.0 / d[0] } else { f32::INFINITY },
            if d[1].abs() > 1e-8 { 1.0 / d[1] } else { f32::INFINITY },
            if d[2].abs() > 1e-8 { 1.0 / d[2] } else { f32::INFINITY },
        ];
        let mut best: Option<(f32, Object)> = None;
        for info in &self.layers {
            if info.parts.is_empty() || !self.visible.get(info.surface).copied().unwrap_or(true) {
                continue;
            }
            let Some(surface) = model.surfaces.get(info.surface) else { continue };
            for (pi, part) in info.parts.iter().enumerate() {
                if let Some(&(lo, hi)) = info.part_bounds.get(pi) {
                    let Some(t_box) = ray_aabb(o, inv_d, lo, hi) else { continue };
                    if best.as_ref().is_some_and(|(bt, _)| t_box >= *bt) {
                        continue;
                    }
                }
                for tri in part.triangles.clone() {
                    let base = tri * 3;
                    let Some(ix) = surface.indices.get(base..base + 3) else { continue };
                    let at = |k: u32| surface.vertices[k as usize].pos;
                    let Some(t) = ray_triangle(o, d, at(ix[0]), at(ix[1]), at(ix[2])) else { continue };
                    if best.as_ref().is_none_or(|(bt, _)| t < *bt) {
                        best = Some((t, part.object));
                    }
                }
            }
        }
        best.map(|(_, object)| object)
    }

    /// The gizmo of the selection: its screen origin and one handle per world axis.
    fn gizmo(&self, rect: Rect, size: (u32, u32)) -> Option<(Object, Pos2, [Option<AxisHandle>; 3])> {
        let object = self.selection?;
        let origin = mapscene::object_origin(self.doc.as_ref()?.source(), object, &self.chrome)?;
        let length = (self.camera.dist as f64 * 0.12).max(4.0);
        let project = |p: [f64; 3]| {
            let q = self.camera.project([p[0] as f32, p[1] as f32, p[2] as f32], size)?;
            Some(Pos2::new(rect.min.x + q[0], rect.min.y + q[1]))
        };
        let start = project(origin)?;
        let mut axes = [None, None, None];
        for (axis, handle) in axes.iter_mut().enumerate() {
            let mut end = origin;
            end[axis] += length;
            if let Some(end) = project(end) {
                *handle = Some(AxisHandle { end, screen: end - start, len: length });
            }
        }
        Some((object, start, axes))
    }

    /// Writes one entity's moved marker into the displayed surface, updating only that surface's vertex range.
    fn preview_entity(&mut self, index: usize) {
        let (surface, layer_name) = {
            let Some(doc) = self.doc.as_ref() else { return };
            let Some(entity) = doc.source().entities.get(index) else { return };
            let Some(surface) = mapscene::entity_marker_surface(entity, &self.chrome) else { return };
            (surface, mapscene::entity_group(entity))
        };
        let (layer_idx, part_idx, surface_index, range) = {
            let Some((li, info)) = self.layers.iter().enumerate().find(|(_, l)| l.name == layer_name) else { return };
            let Some((pi, part)) = info.parts.iter().enumerate().find(|(_, p)| p.object == Object::Entity(index)) else { return };
            (li, pi, info.surface, part.vertices.clone())
        };
        if range.len() != surface.vertices.len() {
            return;
        }
        let Some(model) = self.model.as_mut() else { return };
        let model = std::sync::Arc::make_mut(model);
        let Some(target) = model.surfaces.get_mut(surface_index) else { return };
        target.vertices[range].clone_from_slice(&surface.vertices);
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for v in &surface.vertices {
            for a in 0..3 {
                lo[a] = lo[a].min(v.pos[a]);
                hi[a] = hi[a].max(v.pos[a]);
            }
        }
        if let Some(b) = self.layers[layer_idx].part_bounds.get_mut(part_idx) {
            *b = (lo, hi);
        }
        if let Some(viewer) = &mut self.viewer {
            viewer.update_surface(surface_index, target);
        }
    }

    /// Writes one static model's moved marker into the displayed surface, updating only that surface's vertex range.
    pub(super) fn preview_static(&mut self, index: usize) {
        let boxed = {
            let Some(doc) = self.doc.as_ref() else { return };
            let Some(model) = doc.source().models.get(index) else { return };
            mapscene::static_box_surface(model, &self.chrome)
        };
        let (layer_idx, part_idx, surface_index, range) = {
            let Some((li, info)) = self.layers.iter().enumerate().find(|(_, l)| l.name == "static models") else { return };
            let Some((pi, part)) = info.parts.iter().enumerate().find(|(_, p)| p.object == Object::Static(index)) else { return };
            (li, pi, info.surface, part.vertices.clone())
        };
        if range.len() != boxed.vertices.len() {
            return;
        }
        let Some(model) = self.model.as_mut() else { return };
        let model = std::sync::Arc::make_mut(model);
        let Some(surface) = model.surfaces.get_mut(surface_index) else { return };
        surface.vertices[range].clone_from_slice(&boxed.vertices);
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for v in &boxed.vertices {
            for a in 0..3 {
                lo[a] = lo[a].min(v.pos[a]);
                hi[a] = hi[a].max(v.pos[a]);
            }
        }
        if let Some(b) = self.layers[layer_idx].part_bounds.get_mut(part_idx) {
            *b = (lo, hi);
        }
        if let Some(viewer) = &mut self.viewer {
            viewer.update_surface(surface_index, surface);
        }
    }

    /// Returns the cached Rapier collision world, building it lazily from `ClipMap` brushes (CoDOL)
    /// or world BSP triangles (all other CoD titles) so 1:1 Walk Mode works everywhere.
    pub(super) fn ensure_collision(&mut self) -> Option<Arc<crate::physics::CollisionWorld>> {
        if let Some(world) = &self.collision_cache {
            return Some(Arc::clone(world));
        }
        if let Some(doc) = self.doc.as_ref() {
            let world = Arc::new(doc.collision_world());
            if !world.is_empty() {
                self.collision_cache = Some(Arc::clone(&world));
                return Some(world);
            }
        }
        let model = self.model.as_ref()?;
        let limit = if self.world_surfaces > 0 { self.world_surfaces } else { model.surfaces.len() };
        let mut verts: Vec<glam::Vec3> = Vec::new();
        let mut tris: Vec<[u32; 3]> = Vec::new();
        for (i, s) in model.surfaces.iter().take(limit).enumerate() {
            if !self.visible.get(i).copied().unwrap_or(true) {
                continue;
            }
            let base = verts.len() as u32;
            verts.extend(s.vertices.iter().map(|v| glam::Vec3::from(v.pos)));
            for t in s.indices.chunks_exact(3) {
                tris.push([base + t[0], base + t[1], base + t[2]]);
            }
        }
        let world = Arc::new(crate::physics::CollisionWorld::from_triangles(&verts, &tris));
        self.collision_cache = Some(Arc::clone(&world));
        Some(world)
    }

    /// Invalidates the cached Rapier collision world and entity spatial graphs after structural edits.
    pub(super) fn invalidate_collision(&mut self) {
        self.collision_cache = None;
        self.wiring_cache = None;
        self.nav_cache = None;
    }

    /// Returns the active `.vision` text (for Live Link push or export).
    pub(super) fn active_vision_text(&self) -> String {
        crate::vision::VisionSettings::for_preset(self.vision_preset, self.map_vision.as_ref()).to_vision_text()
    }

    /// Returns `(yaw_deg, pitch_deg)` for Live Link camera sync.
    pub(super) fn camera_yaw_pitch_deg(&self) -> (f32, f32) {
        (self.camera.yaw.to_degrees(), self.camera.pitch.to_degrees())
    }

    /// Rebuilds the editor layers appended to the world after a structural edit or an undo: the surface count changed, so the
    /// scene is uploaded again on the next frame.
    pub(super) fn rebuild_layers(&mut self) {
        self.invalidate_collision();
        let Some(doc) = self.doc.as_ref() else { return };
        let mut fresh = mapscene::layers(doc.source(), &self.chrome);
        if let Some(terrain) = &self.terrain {
            fresh.push(terrain.clone());
        }
        let base = self.base_surfaces;
        let Some(model) = self.model.as_mut() else { return };
        let model = std::sync::Arc::make_mut(model);
        model.surfaces.truncate(base);
        self.names.truncate(base);
        self.visible.truncate(base);
        self.layers.clear();
        for layer in fresh {
            let triangles = layer.surface.indices.len() / 3;
            if triangles == 0 {
                continue;
            }
            let on = false;
            let part_bounds = compute_part_bounds(&layer.surface, &layer.parts);
            self.layers.push(LayerInfo { name: layer.name, surface: model.surfaces.len(), triangles, parts: layer.parts, part_bounds });
            self.names.push(format!("[{}]", layer.name));
            self.visible.push(on);
            model.surfaces.push(layer.surface);
        }
        self.uploaded = false;
        if let (Some(selection), Some(doc)) = (self.selection, self.doc.as_ref()) {
            let alive = match selection {
                Object::Static(i) => i < doc.source().models.len(),
                Object::Entity(i) => i < doc.source().entities.len(),
                Object::Brush { model: 0, brush } => brush < doc.source().world.len(),
                Object::Brush { model, brush } => doc.source().submodels.iter().any(|(id, b)| *id == model && brush < b.len()),
            };
            if !alive {
                self.selection = None;
                self.key_choice = None;
            }
        }
    }

    /// Moves the selected object to `origin` in the working source. Static models update their marker live; entities and
    /// brushes are rebuilt when the drag ends.
    pub(super) fn apply_origin(&mut self, object: Object, origin: [f64; 3]) {
        let Some(doc) = self.doc.as_mut() else { return };
        match object {
            Object::Static(index) => {
                if let Some(model) = doc.source_mut().models.get_mut(index) {
                    model.origin = origin;
                }
                self.preview_static(index);
            }
            Object::Entity(index) => {
                let Some(entity) = doc.source_mut().entities.get_mut(index) else { return };
                let text = fmt3v(origin);
                match entity.keys.iter_mut().find(|(k, _)| k == "origin") {
                    Some((_, value)) => *value = text,
                    None => entity.keys.push(("origin".to_string(), text)),
                }
                self.wiring_cache = None;
                self.nav_cache = None;
                self.preview_entity(index);
            }
            Object::Brush { .. } => {}
        }
    }

    /// Turns a static model around a world axis through its origin.
    fn apply_rotation(&mut self, object: Object, axis: usize, angle: f64, rows: [[f64; 3]; 3]) {
        let Some(Object::Static(index)) = matches!(object, Object::Static(_)).then_some(object) else { return };
        let Some(doc) = self.doc.as_mut() else { return };
        let Some(model) = doc.source_mut().models.get_mut(index) else { return };
        let turned = rotate_rows(axis, angle, rows);
        model.axis = turned;
        model.angles = crate::zone::mapsrc::axis_to_angles(&turned);
        self.preview_static(index);
    }

    /// Scales a static model uniformly.
    pub(super) fn apply_scale(&mut self, object: Object, scale: f64) {
        let Some(Object::Static(index)) = matches!(object, Object::Static(_)).then_some(object) else { return };
        let Some(doc) = self.doc.as_mut() else { return };
        let Some(model) = doc.source_mut().models.get_mut(index) else { return };
        model.scale = scale.clamp(0.01, 1000.0);
        self.preview_static(index);
    }

    /// Current camera eye position in world coordinates.
    pub(super) fn camera_pos(&self) -> glam::Vec3 {
        self.camera.eye()
    }

    /// Frames the camera around `object`'s bounds when available.
    pub(super) fn focus_object(&mut self, object: Object) {
        let Some(doc) = self.doc.as_ref() else { return };
        if let Some((lo, hi)) = mapscene::object_bounds(doc.source(), object, &self.chrome) {
            let lo3 = [lo[0] as f32, lo[1] as f32, lo[2] as f32];
            let hi3 = [hi[0] as f32, hi[1] as f32, hi[2] as f32];
            self.camera.fit(lo3, hi3);
        }
    }

    /// The inspector's rows for an object: a title, display rows, and an entity's key names.
    pub(super) fn selection_rows(&self, object: Object) -> Option<(String, Vec<(String, String)>, Vec<String>)> {
        let source = self.doc.as_ref()?.source();
        Some(match object {
            Object::Static(index) => {
                let model = source.models.get(index)?;
                let angles = crate::zone::mapsrc::axis_to_angles(&model.axis);
                (
                    format!("Static model {index}"),
                    vec![
                        ("name".to_string(), model.name.clone()),
                        ("origin".to_string(), fmt3v(model.origin)),
                        ("angles".to_string(), format!("{:.1} {:.1} {:.1}", angles[0], angles[1], angles[2])),
                        ("scale".to_string(), format!("{:.3}", model.scale)),
                    ],
                    Vec::new(),
                )
            }
            Object::Entity(index) => {
                let entity = source.entities.get(index)?;
                let keys = entity.keys.iter().map(|(k, _)| k.clone()).collect();
                let rows = entity.keys.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                (format!("Entity {index}: {}", entity.get("classname").unwrap_or("?")), rows, keys)
            }
            Object::Brush { model, brush } => {
                let b = if model == 0 {
                    source.world.get(brush)?
                } else {
                    source.submodels.iter().find(|(id, _)| *id == model)?.1.get(brush)?
                };
                let materials: std::collections::BTreeSet<&str> = b.sides.iter().map(|s| s.material.as_str()).collect();
                (
                    format!("Brush (model {model}, brush {brush})"),
                    vec![
                        ("sides".to_string(), b.sides.len().to_string()),
                        ("contents".to_string(), format!("0x{:x}", b.contents)),
                        ("materials".to_string(), materials.into_iter().take(8).collect::<Vec<_>>().join(", ")),
                    ],
                    Vec::new(),
                )
            }
        })
    }

    /// Runs an inspector action: undo/redo, save, and the structure edits (all undoable except save).
    fn apply_action(&mut self, action: InspectorAction) {
        if !matches!(action, InspectorAction::Validate | InspectorAction::Plan | InspectorAction::ExportMap) {
            self.editor.plan_summary = None;
        }
        match action {
            InspectorAction::Undo => {
                if let Some(doc) = self.doc.as_mut() {
                    if doc.undo() {
                        self.message = Some("undo".to_string());
                    }
                }
                self.rebuild_layers();
            }
            InspectorAction::Redo => {
                if let Some(doc) = self.doc.as_mut() {
                    if doc.redo() {
                        self.message = Some("redo".to_string());
                    }
                }
                self.rebuild_layers();
            }
            InspectorAction::Validate => {
                let world = self.ensure_collision();
                if let Some(doc) = self.doc.as_ref() {
                    let mut report = crate::zone::backend::validate_map_source(doc.source());
                    let col_ref = world.as_deref().filter(|w| !w.is_empty());
                    report.merge(crate::zone::spatial::validate_spatial(doc.source(), col_ref));
                    self.message = Some(format!("check: {} error(s), {} warning(s)", report.errors(), report.warnings()));
                    self.validation = Some(report);
                }
            }
            InspectorAction::DropToGround => {
                if let Some(Object::Static(index)) = self.selection {
                    let world = self.ensure_collision();
                    if let (Some(world), Some(doc)) = (world, self.doc.as_mut()) {
                        if world.is_empty() {
                            self.message = Some("drop failed: no collision brushes".to_string());
                        } else if let Some(model) = doc.source().models.get(index) {
                            let start = glam::Vec3::new(model.origin[0] as f32, model.origin[1] as f32, model.origin[2] as f32);
                            let half = glam::Vec3::new(16.0, 16.0, 16.0);
                            let settled = world.drop_to_ground(start, half, 240);
                            doc.checkpoint();
                            if let Some(m) = doc.source_mut().models.get_mut(index) {
                                m.origin = [settled.x as f64, settled.y as f64, settled.z as f64];
                            }
                            self.message = Some(format!("dropped static #{index} to z={:.1}", settled.z));
                            self.rebuild_layers();
                        }
                    }
                } else {
                    self.message = Some("select a static model to drop to ground".to_string());
                }
            }
            InspectorAction::Plan => {
                if let Some(doc) = self.doc.as_ref() {
                    match doc.plan() {
                        Ok(plan) => {
                            let summary = super::mapeditor::format_plan_summary(&plan);
                            self.editor.plan_summary = Some(summary);
                            self.message = Some(format!(
                                "plan: {} models, {} collision, entities {}",
                                plan.models_changed,
                                plan.collision_changed,
                                if plan.entities_changed { "changed" } else { "unchanged" }
                            ));
                        }
                        Err(e) => {
                            let msg = format!("plan failed: {e:#}");
                            self.editor.plan_summary = Some(msg.clone());
                            self.message = Some(msg);
                        }
                    }
                }
            }
            InspectorAction::ExportMap => {
                let Some(doc) = self.doc.as_ref() else { return };
                let file = format!("{}.map", doc.name());
                let Some(path) = rfd::FileDialog::new()
                    .set_file_name(&file)
                    .add_filter("Radiant map", &["map"])
                    .save_file()
                else {
                    return;
                };
                let text = crate::zone::mapsrc::to_map(doc.source());
                self.message = Some(match std::fs::write(&path, text) {
                    Ok(()) => format!("exported {}", path.display()),
                    Err(e) => format!("export failed: {e}"),
                });
            }
            InspectorAction::Save => {
                let Some(doc) = self.doc.as_mut() else { return };
                let report = doc.validate();
                if !report.is_ok() {
                    self.message = Some(format!("save blocked: {} validation error(s) — see inspector", report.errors()));
                    self.validation = Some(report);
                    return;
                }
                self.validation = (!report.issues.is_empty()).then_some(report);
                let file = format!("{}.ff", doc.name());
                let Some(path) = rfd::FileDialog::new().set_file_name(&file).add_filter("fastfile", &["ff"]).save_file() else { return };
                let result = doc.save(&path);
                self.editor.plan_summary = None;
                self.message = Some(match result {
                    Ok(plan) => format!("saved {}: {} models, {} with collision, entities {}", path.display(), plan.models_changed, plan.collision_changed, plan.entities_changed),
                    Err(e) => format!("save failed: {e:#}"),
                });
                self.rebuild_layers();
            }
            InspectorAction::AddEntityPreset(classname) => {
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let at = self.camera.target;
                let snap = |v: f64| crate::zone::csg::OrthoPlane::snap(v, self.grid);
                let origin = [snap(at.x as f64), snap(at.y as f64), snap(at.z as f64)];
                let mut keys = vec![
                    ("classname".to_string(), classname.clone()),
                    ("origin".to_string(), fmt3v(origin)),
                ];
                if classname == "light" {
                    keys.push(("radius".to_string(), "256".to_string()));
                    keys.push(("_color".to_string(), "1 0.95 0.85".to_string()));
                } else if classname == "script_origin" || classname == "script_model" {
                    keys.push(("targetname".to_string(), "atlas_entity".to_string()));
                }
                let source = doc.source_mut();
                source.entities.push(crate::zone::mapsrc::Entity { keys });
                self.selection = Some(Object::Entity(source.entities.len() - 1));
                self.key_choice = None;
                self.rebuild_layers();
                self.message = Some(format!("placed {classname}"));
            }
            InspectorAction::AddBoxBrush { size, material } => {
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let at = self.camera.target;
                let snap = |v: f64| crate::zone::csg::OrthoPlane::snap(v, self.grid);
                let c = [snap(at.x as f64), snap(at.y as f64), snap(at.z as f64)];
                let lo = [c[0] - size[0] * 0.5, c[1] - size[1] * 0.5, c[2] - size[2] * 0.5];
                let hi = [c[0] + size[0] * 0.5, c[1] + size[1] * 0.5, c[2] + size[2] * 0.5];
                let mat = if material.trim().is_empty() { "caulk" } else { material.trim() };
                let brush = crate::zone::csg::axis_aligned_brush(lo, hi, mat);
                let source = doc.source_mut();
                source.world.push(brush);
                let idx = source.world.len() - 1;
                self.selection = Some(Object::Brush { model: 0, brush: idx });
                self.rebuild_layers();
                self.message = Some(format!("created world brush #{idx}"));
            }
            InspectorAction::HollowBrush { thickness } => {
                let Some(Object::Brush { model: 0, brush: idx }) = self.selection else { return };
                let Some(doc) = self.doc.as_mut() else { return };
                let Some(orig) = doc.source().world.get(idx).cloned() else { return };
                let walls = crate::zone::csg::hollow_brush(&orig, thickness);
                if walls.len() <= 1 {
                    self.message = Some("brush too thin to hollow at this thickness".to_string());
                    return;
                }
                doc.checkpoint();
                let source = doc.source_mut();
                source.world.remove(idx);
                let count = walls.len();
                source.world.extend(walls);
                self.selection = Some(Object::Brush { model: 0, brush: source.world.len() - 1 });
                self.rebuild_layers();
                self.message = Some(format!("hollowed brush #{idx} into {count} walls ({thickness:.0}u)"));
            }
            InspectorAction::ClipBrush { axis, positive } => {
                let Some(Object::Brush { model: 0, brush: idx }) = self.selection else { return };
                let Some(doc) = self.doc.as_mut() else { return };
                let Some(orig) = doc.source().world.get(idx).cloned() else { return };
                let Some(aabb) = crate::zone::csg::brush_aabb(&orig) else { return };
                let mid = (f64::from(aabb.lo[axis]) + f64::from(aabb.hi[axis])) * 0.5;
                let mut normal = [0.0; 3];
                normal[axis] = if positive { 1.0 } else { -1.0 };
                let dist = if positive { mid } else { -mid };
                let mat = orig.sides.first().map_or("caulk", |s| s.material.as_str());
                let Some(clipped) = crate::zone::csg::clip_brush(&orig, normal, dist, mat) else {
                    self.message = Some("clip produced an empty brush".to_string());
                    return;
                };
                doc.checkpoint();
                doc.source_mut().world[idx] = clipped;
                self.rebuild_layers();
                self.message = Some(format!("clipped brush #{idx}"));
            }
            InspectorAction::SubtractBrush => {
                let Some(Object::Brush { model: 0, brush: idx }) = self.selection else { return };
                let Some(doc) = self.doc.as_mut() else { return };
                let Some(cutter) = doc.source().world.get(idx).cloned() else { return };
                let Some(cut_aabb) = crate::zone::csg::brush_aabb(&cutter) else { return };
                let overlaps = |a: &crate::zone::colltree::Aabb, b: &crate::zone::colltree::Aabb| {
                    (0..3).all(|k| a.lo[k] < b.hi[k] && b.lo[k] < a.hi[k])
                };
                doc.checkpoint();
                let old_world = std::mem::take(&mut doc.source_mut().world);
                let mut next_world = Vec::with_capacity(old_world.len());
                let mut carved = 0usize;
                for (i, b) in old_world.into_iter().enumerate() {
                    if i == idx {
                        next_world.push(b);
                        continue;
                    }
                    if crate::zone::csg::brush_aabb(&b).is_some_and(|ba| overlaps(&ba, &cut_aabb)) {
                        let frags = crate::zone::csg::subtract_brush(&b, &cutter);
                        carved += 1;
                        next_world.extend(frags);
                    } else {
                        next_world.push(b);
                    }
                }
                doc.source_mut().world = next_world;
                self.selection = None;
                self.rebuild_layers();
                self.message = Some(format!("subtracted brush #{idx} from {carved} overlapping brush(es)"));
            }
            InspectorAction::SetBrushMaterial(mat) => {
                let Some(Object::Brush { model, brush: idx }) = self.selection else { return };
                let trimmed = mat.trim();
                if trimmed.is_empty() {
                    return;
                }
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let target = if model == 0 {
                    doc.source_mut().world.get_mut(idx)
                } else {
                    doc.source_mut().submodels.iter_mut().find(|(id, _)| *id == model).and_then(|(_, bs)| bs.get_mut(idx))
                };
                if let Some(b) = target {
                    for s in &mut b.sides {
                        s.material = trimmed.to_string();
                    }
                }
                self.rebuild_layers();
                self.message = Some(format!("set brush material to {trimmed}"));
            }
            InspectorAction::SetBrushContents(contents) => {
                let Some(Object::Brush { model, brush: idx }) = self.selection else { return };
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let target = if model == 0 {
                    doc.source_mut().world.get_mut(idx)
                } else {
                    doc.source_mut().submodels.iter_mut().find(|(id, _)| *id == model).and_then(|(_, bs)| bs.get_mut(idx))
                };
                if let Some(b) = target {
                    b.contents = contents;
                }
                self.rebuild_layers();
                self.message = Some(format!("set brush contents to 0x{contents:x}"));
            }
            InspectorAction::ScatterHere => {
                if self.editor.scatter.model_name.trim().is_empty() {
                    if let Some(Object::Static(i)) = self.selection
                        && let Some(doc) = self.doc.as_ref()
                        && let Some(m) = doc.source().models.get(i)
                    {
                        self.editor.scatter.model_name = m.name.clone();
                    }
                }
                if self.editor.scatter.model_name.trim().is_empty() {
                    self.message = Some("enter a model name (or select a static model) before scattering".to_string());
                    return;
                }
                let world = self.ensure_collision();
                let center = self.camera.target;
                let settings = self.editor.scatter.clone();
                if let (Some(world), Some(doc)) = (world, self.doc.as_mut()) {
                    let placed = crate::zone::scatter::scatter_on_surface(&world, &settings, center, glam::Vec3::Z);
                    let n = crate::zone::scatter::commit_scatter_stroke(doc, placed);
                    self.editor.scatter.seed = self.editor.scatter.seed.wrapping_add(1);
                    self.rebuild_layers();
                    self.message = Some(format!("scattered {n} instance(s) of {}", settings.model_name));
                }
            }
            InspectorAction::Duplicate => {
                let Some(Object::Static(index)) = self.selection else { return };
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let source = doc.source_mut();
                let Some(clone) = source.models.get(index).cloned() else { return };
                let mut moved = clone;
                moved.origin[0] += 64.0;
                source.models.push(moved);
                let added = source.models.len() - 1;
                self.selection = Some(Object::Static(added));
                self.rebuild_layers();
                self.message = Some(format!("static model {added} added (copy of {index})"));
            }
            InspectorAction::Delete => match self.selection {
                Some(Object::Static(index)) => {
                    let Some(doc) = self.doc.as_mut() else { return };
                    doc.checkpoint();
                    let source = doc.source_mut();
                    if index < source.models.len() {
                        source.models.remove(index);
                    }
                    self.selection = None;
                    self.rebuild_layers();
                    self.message = Some("static model deleted".to_string());
                }
                Some(Object::Entity(index)) => {
                    let Some(doc) = self.doc.as_mut() else { return };
                    doc.checkpoint();
                    let source = doc.source_mut();
                    if index < source.entities.len() {
                        source.entities.remove(index);
                    }
                    self.selection = None;
                    self.key_choice = None;
                    self.rebuild_layers();
                    self.message = Some("entity deleted".to_string());
                }
                Some(Object::Brush { model: 0, brush }) => {
                    let Some(doc) = self.doc.as_mut() else { return };
                    doc.checkpoint();
                    let source = doc.source_mut();
                    if brush < source.world.len() {
                        source.world.remove(brush);
                    }
                    self.selection = None;
                    self.rebuild_layers();
                    self.message = Some("world brush deleted".to_string());
                }
                _ => {}
            },
            InspectorAction::SetKey(entity, key, value) => {
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                if let Some(e) = doc.source_mut().entities.get_mut(entity) {
                    if let Some((_, v)) = e.keys.get_mut(key) {
                        *v = value;
                    }
                }
                self.wiring_cache = None;
                self.nav_cache = None;
            }
            InspectorAction::RemoveKey(entity, key) => {
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                if let Some(e) = doc.source_mut().entities.get_mut(entity) {
                    if key < e.keys.len() {
                        e.keys.remove(key);
                    }
                }
                self.key_choice = None;
                self.wiring_cache = None;
                self.nav_cache = None;
            }
            InspectorAction::AddKey(key, value) => {
                let Some(Object::Entity(entity)) = self.selection else { return };
                if key.trim().is_empty() {
                    self.message = Some("a key needs a name".to_string());
                    return;
                }
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                if let Some(e) = doc.source_mut().entities.get_mut(entity) {
                    e.keys.push((key, value));
                }
                self.new_key.clear();
                self.new_value.clear();
                self.wiring_cache = None;
                self.nav_cache = None;
            }
        }
    }
}

impl Default for MapView {
    fn default() -> Self {
        MapView {
            active: false,
            title: String::new(),
            viewer: None,
            chrome: Default::default(),
            colors: Default::default(),
            icons: Default::default(),
            camera: Camera::default(),
            model: None,
            names: Vec::new(),
            uploaded: false,
            shading: Shading::Textured,
            cull: Cull::Material,
            wire: false,
            visible: Vec::new(),
            lights: MapLights::default(),
            markers: Vec::new(),
            show_lights: false,
            light_mask: 0xF,
            light_pin: None,
            light_hover: None,
            marker_info: Vec::new(),
            pending_view: crate::config::env_var("VIEW").ok(),
            surface_tex: Vec::new(),
            surface_states: Vec::new(),
            surface_env: Vec::new(),
            image_hashes: Arc::new(HashMap::new()),
            ipak_store: None,
            iw6_store: None,
            iw7_store: None,
            world_surfaces: 0,
            static_end: 0,
            show_static: true,
            use_sun: true,
            use_normal: true,
            use_spec: true,
            atmosphere: None,
            tex_state: Default::default(),
            tex_ok: 0,
            tex_rx: None,
            tex_tx: None,
            rx: None,
            doc: None,
            validation: None,
            editor: super::mapeditor::EditorState::default(),
            layers: Vec::new(),
            base_surfaces: 0,
            terrain: None,
            collision_cache: None,
            wiring_cache: None,
            nav_cache: None,
            last_error: None,
            selection: None,
            hover_object: None,
            drag: None,
            mode: TransformMode::Move,
            grid: 16.0,
            key_choice: None,
            value_buf: String::new(),
            new_key: String::new(),
            new_value: String::new(),
            message: None,
            cursor_locked: false,
            cursor_grab_applied: false,
            skip_next_mouse_delta: false,
            fly_speed: 500.0,
            show_grid: false,
            scene_extras: Default::default(),
            map_fx: None,
            show_fx: true,
            map_vision: None,
            vision_preset: crate::vision::VisionPreset::MapDefault,
            quality: crate::render_scene::RenderQuality::default(),
            source_path: None,
            camera_mode: CameraMode::Orbit,
            player: crate::pmove::PlayerState::default(),
            gametype_filter: GametypeFilter::Off,
            clip_overlay: ClipOverlay::Off,
        }
    }
}

/// Where the view should frame the map: the middle 70% of the visible vertices on every axis (the dense part is the play area). Maps carry far-off geometry (terrain
/// and props outside the play area), and fitting the whole of it puts the camera so far away that panning and zooming become
/// far too coarse for the part that is actually played.
fn framing_bounds(model: &Model, visible: &[bool]) -> Option<([f32; 3], [f32; 3])> {
    let total: usize = model.surfaces.iter().zip(visible).filter(|(_, v)| **v).map(|(s, _)| s.vertices.len()).sum();
    if total == 0 {
        return None;
    }
    let stride = (total / 200_000).max(1);
    let mut axes: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut n = 0usize;
    for (s, _) in model.surfaces.iter().zip(visible).filter(|(_, v)| **v) {
        for v in &s.vertices {
            if n % stride == 0 {
                for a in 0..3 {
                    axes[a].push(v.pos[a]);
                }
            }
            n += 1;
        }
    }
    let (mut lo, mut hi) = ([0f32; 3], [0f32; 3]);
    for a in 0..3 {
        axes[a].sort_by(|x, y| x.total_cmp(y));
        let len = axes[a].len();
        let (a0, a1) = (axes[a][len * 15 / 100], axes[a][(len * 85 / 100).min(len - 1)]);
        // a margin around the dense middle, so the play area fills the view with some room to move
        let pad = (a1 - a0) * 0.25;
        lo[a] = a0 - pad;
        hi[a] = a1 + pad;
    }
    Some((lo, hi))
}

/// The lights of the map as viewer markers: omni and spot lights (the Com world's primary ones and the hero ones), and the sun as an arrow
/// of length `sun_length` from `centre`. The other directional lights (some maps list the sun several times) and unused slots are left out.
fn markers_of(l: &MapLights, centre: [f32; 3], sun_length: f32) -> (Vec<LightMarker>, Vec<String>) {
    let (mut out, mut info) = (Vec::new(), Vec::new());
    let v3 = |v: [f32; 3], d: usize| format!("({:.d$}, {:.d$}, {:.d$})", v[0], v[1], v[2]);
    if let Some(s) = l.sun() {
        out.push(LightMarker { pos: centre, color: s.color, dir: s.direction, radius: sun_length, class: LightClass::Sun, half_angle: 0.0 });
        info.push(format!("sun: direction {}, colour {}", v3(s.direction, 3), v3(s.color, 2)));
    }
    for (n, x) in l.primary.iter().chain(l.hero.iter()).enumerate() {
        let class = match (x.kind, x.hero) {
            (LightKind::Omni, false) => LightClass::Omni,
            (LightKind::Spot, false) => LightClass::Spot,
            (LightKind::Omni | LightKind::Spot, true) => LightClass::Hero,
            _ => continue,
        };
        let half_angle = x.cos_outer.clamp(-1.0, 1.0).acos();
        let mut text = format!("{} light {}{}: radius {}, colour {}, origin {}", x.kind.name(), if x.hero { "hero " } else { "" }, if x.hero { n - l.primary.len() } else { n }, x.radius, v3(x.color, 2), v3(x.origin, 1));
        if x.kind == LightKind::Spot {
            text += &format!(", cone {:.0} degrees, direction {}", half_angle.to_degrees() * 2.0, v3(x.direction, 2));
        }
        if let Some(name) = &x.name {
            text += &format!(", {name}");
        }
        out.push(LightMarker { pos: x.origin, color: x.color, dir: x.direction, radius: x.radius, class, half_angle });
        info.push(text);
    }
    (out, info)
}

/// The point of a marker the pointer picks: its position, or the sun's end of the arrow.
fn anchor(m: &LightMarker) -> [f32; 3] {
    if m.class == LightClass::Sun {
        std::array::from_fn(|a| m.pos[a] + m.dir[a] * m.radius)
    } else {
        m.pos
    }
}

fn load_map(path: &std::path::Path, root: &std::path::Path) -> Result<MapLoaded> {
    load_map_with_lod(path, root, 0)
}

fn load_map_with_lod(path: &std::path::Path, root: &std::path::Path, static_lod: usize) -> Result<MapLoaded> {
    let mut loaded = load_map_inner(path, root, static_lod)?;
    loaded.map_vision = crate::vision::VisionSettings::load_for_map(path, root);
    Ok(loaded)
}

fn load_map_inner(path: &std::path::Path, root: &std::path::Path, static_lod: usize) -> Result<MapLoaded> {
    use crate::zone::schema_walk::Game as SchemaGame;
    // Future Warfare (NX1, Xbox 360 development build): `NXff0100` / `NXffu100`.
    if std::fs::File::open(path).and_then(|mut f| { use std::io::Read; let mut m = [0u8; 8]; f.read_exact(&mut m)?; Ok(m) }).is_ok_and(|m| m.starts_with(b"NXff")) {
        let mut loaded = crate::zone::iw_world::map_data_of_nx1_file(path)?.context("the zone has no world").map(MapLoaded::from_iw)?;
        loaded.map_fx = crate::map_fx::load_for_map(path, root);
        return Ok(loaded);
    }
    // Black Ops II (`TAff0100`, `TAffu100`, `ABff0100`): load world + placed static models, material states, envMapParms, and IPAK image hashes.
    if std::fs::File::open(path)
        .and_then(|mut f| {
            use std::io::Read;
            let mut m = [0u8; 8];
            f.read_exact(&mut m)?;
            Ok(m)
        })
        .is_ok_and(|m| m.starts_with(b"TAff") || &m == b"ABff0100")
    {
        let (data, report) = crate::zone::t6_world::map_data_of_t6_file(path, true, static_lod)?;
        let d = data.with_context(|| format!("the zone has no world ({} of {} assets walked)", report.assets_walked, report.assets_total))?;
        let mut ipak_dirs = Vec::new();
        if let Some(parent) = path.parent() {
            ipak_dirs.push(parent.to_path_buf());
        }
        ipak_dirs.push(root.join("zone").join("all"));
        ipak_dirs.push(root.join("zone"));
        ipak_dirs.push(root.to_path_buf());
        let store = T6ImageStore::open(&ipak_dirs);
        let ipak_store = (store.archives() > 0).then(|| Arc::new(store));
        let map_fx = crate::map_fx::load_for_map(path, root);
        return Ok(MapLoaded {
            model: d.model,
            names: d.names,
            textures: d.textures,
            states: d.states,
            env: d.env,
            image_hashes: d.image_hashes,
            ipak_store,
            iw6_store: None,
            iw7_store: None,
            lights: d.lights,
            t6_atmosphere: d.atmosphere,
            world_surfaces: d.world_surfaces,
            scene_extras: d.scene_extras,
            map_fx,
            map_vision: None,
        });
    }
    let peek = fastfile::peek(path)?;
    // Call of Duty 4, World at War, stock Modern Warfare 2, Black Ops 1 and Modern Warfare 3 zones go through the schema walker.
    if !peek.big_endian && peek.family == fastfile::Family::Iw {
        let attach_fx = |mut loaded: MapLoaded| -> MapLoaded {
            loaded.map_fx = crate::map_fx::load_for_map(path, root);
            loaded
        };
        if peek.version == 5 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw3, path)?.context("the zone has no world").map(MapLoaded::from_iw).map(attach_fx);
        }
        if peek.version == fastfile::VERSION_T4 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::T4, path)?.context("the zone has no world").map(MapLoaded::from_iw).map(attach_fx);
        }
        if peek.version == stock::VERSION_IW4_PC {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw4, path)?.context("the zone has no world").map(MapLoaded::from_iw).map(attach_fx);
        }
        if peek.version == fastfile::VERSION_T5 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::T5, path)?.context("the zone has no world").map(MapLoaded::from_iw).map(attach_fx);
        }
        if peek.version == 1 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw5, path)?.context("the zone has no world").map(MapLoaded::from_iw).map(attach_fx);
        }
        if peek.version == crate::zone::iw6::VERSION_IW6 {
            let mut loaded = crate::zone::iw6_world::map_data_of_iw6_file(path)?
                .context("the zone has no world")
                .map(MapLoaded::from_iw)?;
            loaded.iw6_store = Some(Arc::new(crate::zone::iw6_assets::Iw6ImageProvider::new(
                "iw6 map",
                root.to_path_buf(),
                vec![path.to_path_buf()],
            )));
            loaded.map_fx = crate::map_fx::load_for_map(path, root);
            return Ok(loaded);
        }
        if peek.version == crate::zone::iw7::VERSION_IW7 {
            let mut loaded = crate::zone::iw7_world::map_data_of_iw7_file(path)?
                .context("the zone has no world")
                .map(MapLoaded::from_iw)?;
            loaded.iw7_store = Some(Arc::new(crate::zone::iw7_assets::Iw7ImageProvider::new(
                "iw7 map",
                root.to_path_buf(),
                vec![path.to_path_buf()],
            )));
            loaded.map_fx = crate::map_fx::load_for_map(path, root);
            return Ok(loaded);
        }
    }
    if peek.big_endian {
        anyhow::bail!("{} is a big-endian (console) fastfile ({}); map viewing supports the PC zones and the NX1 development build", path.display(), fastfile::version_info(peek.family, peek.version).build);
    }
    if peek.family == fastfile::Family::S1 || peek.family == fastfile::Family::Treyarch && peek.version != fastfile::VERSION_BO2 {
        anyhow::bail!("{} is a {} zone; map viewing supports CoD4, WaW, MW2, BO1, MW3, CoDOL, BO2, NX1, Ghosts and Infinite Warfare so far", path.display(), fastfile::version_info(peek.family, peek.version).build);
    }
    if (peek.version == stock::VERSION_IW4_PC || peek.version == stock::VERSION_ALPHA2) && !peek.big_endian {
        let (_, image) = stock::open(&std::fs::read(path)?)?;
        return stock::map_of_image(&image).context("the zone has no world, or its walk stopped before reaching it").map(MapLoaded::simple);
    }
    let key = zexport::find_key(root)?;
    let zone = Zone::open_shared(path, &key)?;
    let mut loaded = world::map_data_of_zone_with_lod(&zone, Some(root), static_lod)
        .context("the zone has no world")
        .map(MapLoaded::from_codol)?;
    loaded.map_fx = crate::map_fx::load_for_map(path, root);
    Ok(loaded)
}

/// Headless full-map render (world BSP + placed static models + textures + atmosphere + lights + live FX)
/// shared between CLI `--renderworld` and automated multi-renderer smoke checks.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn render_world_headless(
    root: &std::path::Path,
    zone_arg: &std::path::Path,
    size: (u32, u32),
    backend: crate::render_scene::RenderBackend,
    shading: Shading,
    yaw_rad: Option<f32>,
    pitch_rad: Option<f32>,
    zoom: f32,
    with_fx: bool,
) -> Result<(u32, u32, Vec<u8>, String)> {
    let mut zone_path = if zone_arg.is_file() {
        zone_arg.to_path_buf()
    } else {
        let target = zone_arg
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        zexport::survey_files_loose(root)
            .into_iter()
            .find(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(target))
            })
            .unwrap_or_else(|| zone_arg.to_path_buf())
    };
    if !zone_path.is_file()
        && let Some(store) = crate::ifs::IfsStore::shared(root)
        && let Some(stem) = zone_arg.file_stem().and_then(|s| s.to_str())
        && let Some(extracted) = store.ensure_zone_file(stem)
    {
        zone_path = extracted;
    }
    let loaded = load_map(&zone_path, root)?;
    let visible: Vec<bool> = loaded.names.iter().map(|n| !is_utility_material(n)).collect();
    let frame_vis: Vec<bool> = visible
        .iter()
        .enumerate()
        .map(|(i, &v)| v && (loaded.world_surfaces == 0 || i < loaded.world_surfaces))
        .collect();
    let bounds = framing_bounds(&loaded.model, &frame_vis).or_else(|| framing_bounds(&loaded.model, &visible));
    let mut camera = Camera::default();
    if let Some((lo, hi)) = bounds {
        camera.fit(lo, hi);
    }
    if let Some(y) = yaw_rad {
        camera.yaw = y;
    }
    if let Some(p) = pitch_rad {
        camera.pitch = p;
    }
    camera.dist /= zoom.max(0.01);
    let extent = bounds.map_or(1000.0, |(lo, hi)| {
        ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt()
    });
    let atmosphere = loaded.lights.sun().map(|s| {
        if let Some(a) = &loaded.t6_atmosphere {
            a.to_viewer(s.direction, s.color, extent)
        } else {
            let p = s.color[0].max(s.color[1]).max(s.color[2]);
            let sun_color = if p > 1e-4 {
                [s.color[0] / p, s.color[1] / p, s.color[2] / p]
            } else {
                [1.0, 0.96, 0.90]
            };
            Atmosphere {
                sun_dir: s.direction,
                sun_color,
                sky_color: [0.24, 0.29, 0.36],
                fog_color: [0.38, 0.41, 0.45],
                fog_start: (extent * 0.25).clamp(400.0, 2500.0),
                fog_dist: (extent * 1.8).max(6000.0),
                fog_opacity: 0.28,
            }
        }
    });

    let mut v = Viewer::headless()?;
    v.set_backend(backend);
    v.set_vision(loaded.map_vision.clone().unwrap_or_default());
    v.set_world_extras(loaded.scene_extras.clone());
    let has_states = loaded.states.iter().any(Option::is_some);
    let cull = if has_states { Cull::Material } else { Cull::None };

    // Load referenced textures from loose IWD / IPAK / IW6 / IW7 / IFS stores.
    let ifs_store = crate::ifs::IfsStore::shared(root);
    let cat = {
        let providers = if ifs_store.is_some() {
            crate::source::discover_without_ifs(root)
        } else {
            crate::source::discover(root)
        };
        (!providers.is_empty()).then(|| crate::source::scan(providers, &crate::source::Progress::default()))
    };
    let mut wanted: Vec<String> = loaded
        .textures
        .iter()
        .flat_map(|t| [&t.color, &t.normal, &t.spec])
        .flatten()
        .map(|n| n.to_ascii_lowercase())
        .collect();
    wanted.extend(
        loaded
            .scene_extras
            .surfaces
            .iter()
            .flat_map(|e| [&e.lightmap, &e.color2])
            .flatten()
            .map(|n| n.to_ascii_lowercase()),
    );
    if with_fx
        && let Some(fx) = &loaded.map_fx
    {
        wanted.extend(fx.wanted_images.iter().cloned());
    }
    wanted.sort();
    wanted.dedup();
    if let Some(ifs) = &ifs_store {
        // Read IFS-backed textures in archive order so ifs_helper opens each archive at most once.
        wanted.sort_by_key(|k| {
            let clean = k.strip_prefix(',').unwrap_or(k);
            ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
        });
    }
    let mut tex_loaded = 0usize;
    let mut missing: Vec<String> = wanted
        .iter()
        .filter(|k| !v.has_texture(k))
        .cloned()
        .collect();
    tex_loaded += wanted.len().saturating_sub(missing.len());

    // Fast parallel decode for IFS-backed maps: 1 monotonic archive reader -> N parallel CPU decode threads.
    let mut non_ifs: Vec<String> = Vec::new();
    let mut ifs_keys: Vec<(usize, String)> = Vec::new();
    for key in missing.drain(..) {
        let clean = key.strip_prefix(',').unwrap_or(&key);
        if let Some((arch, _)) = ifs_store.as_ref().and_then(|s| s.resolve_image(clean)) {
            ifs_keys.push((arch, key));
        } else {
            non_ifs.push(key);
        }
    }
    if !ifs_keys.is_empty()
        && let Some(store) = ifs_store.clone()
    {
        ifs_keys.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(4, 12);
        let (raw_tx, raw_rx) =
            std::sync::mpsc::sync_channel::<(String, usize, String, Vec<u8>)>(32);
        let (out_tx, out_rx) = std::sync::mpsc::channel::<(String, Result<TexImage>)>();
        let reader_store = Arc::clone(&store);
        let reader_keys: Vec<String> = ifs_keys.into_iter().map(|(_, k)| k).collect();
        let reader_handle = std::thread::spawn(move || {
            for key in reader_keys {
                let clean = key.strip_prefix(',').unwrap_or(&key);
                if let Ok((arch, member, stored)) = reader_store.read_stored_image(clean)
                    && raw_tx.send((key, arch, member, stored)).is_err()
                {
                    break;
                }
            }
        });
        let shared_rx = Arc::new(std::sync::Mutex::new(raw_rx));
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let rx = Arc::clone(&shared_rx);
            let tx = out_tx.clone();
            let s = Arc::clone(&store);
            handles.push(std::thread::spawn(move || {
                loop {
                    let item = { rx.lock().unwrap().recv() };
                    let Ok((key, arch, member, stored)) = item else { break };
                    let clean = key.strip_prefix(',').unwrap_or(&key);
                    let res = s.decode_stored_image(clean, arch, &member, &stored);
                    let _ = tx.send((key, res));
                }
            }));
        }
        drop(out_tx);
        for (key, res) in out_rx {
            if let Ok(img) = res {
                v.upload_texture(&key, &img);
                tex_loaded += 1;
            } else {
                non_ifs.push(key);
            }
        }
        let _ = reader_handle.join();
        for h in handles {
            let _ = h.join();
        }
    }
    for key in &non_ifs {
        let clean = key.strip_prefix(',').unwrap_or(key);
        let img = loaded
            .iw6_store
            .as_ref()
            .and_then(|s| s.tex_image(clean).ok())
            .or_else(|| loaded.iw7_store.as_ref().and_then(|s| s.tex_image(clean).ok()))
            .or_else(|| cat.as_ref().and_then(|c| modeltex::load_image(c, clean).ok()))
            .or_else(|| ifs_store.as_ref().and_then(|s| s.tex_image(clean).ok()))
            .or_else(|| {
                let &h = loaded.image_hashes.get(clean)?;
                loaded
                    .ipak_store
                    .as_ref()
                    .and_then(|s| s.tex_image(h).ok())
                    .or_else(|| {
                        cat.as_ref()
                            .and_then(|c| modeltex::load_image(c, &format!("0x{h:08x}")).ok())
                    })
            });
        if let Some(img) = img {
            v.upload_texture(key, &img);
            tex_loaded += 1;
        }
    }

    v.set_model(Some(&loaded.model), &loaded.textures, &loaded.states, &loaded.env);
    v.set_atmosphere(atmosphere);
    v.set_features(true, true);
    let mut fx_count = 0usize;
    let mut map_fx = loaded.map_fx;
    if with_fx
        && let Some(fx) = &mut map_fx
    {
        fx_count = fx.placements.len();
        let batches = fx.step_and_draw(&camera, true);
        v.set_fx(&batches);
    }
    let _ = v.render(size, &camera, shading, cull, false, &visible);
    let (rw, rh, rgba) = v.read_back().context("headless readback failed")?;
    let summary = format!(
        "driver={} surfaces={} ({} world, {} static) tris={} tex={}/{} fx={} [{:.2} ms, {} draws, {} culled]",
        v.active_driver_label(),
        loaded.model.surfaces.len(),
        loaded.world_surfaces,
        loaded.model.surfaces.len().saturating_sub(loaded.world_surfaces),
        loaded.model.triangle_count(),
        tex_loaded,
        wanted.len(),
        fx_count,
        v.last_render_ms(),
        v.last_draw_calls(),
        v.last_culled_draws(),
    );
    Ok((rw, rh, rgba, summary))
}

/// The editable source of a map (collision brushes, static models, entities) when the zone is a CoDOL QA / 3.19 one.
/// Precomputes [`mapscene::layers`] on the background worker thread so the UI thread stays stutter-free.
fn load_source(
    path: &std::path::Path,
    root: &std::path::Path,
    chrome: &crate::theme::MarkerColors,
) -> (Option<MapEdit>, Option<mapscene::Layer>, Vec<mapscene::Layer>) {
    let Ok(peek) = fastfile::peek(path) else {
        return (None, None, Vec::new());
    };
    if peek.version != fastfile::VERSION_QA && peek.version != fastfile::VERSION_319 {
        return (None, None, Vec::new());
    };
    let Ok(key) = zexport::find_key(root) else {
        return (None, None, Vec::new());
    };
    let Ok(document) = MapEdit::open(path, &key) else {
        return (None, None, Vec::new());
    };
    let terrain = crate::zone::terrain::read(document.zone())
        .ok()
        .map(|t| mapscene::terrain_layer(&t, chrome.terrain_base));
    let mut source_layers = mapscene::layers(document.source(), chrome);
    if let Some(t) = &terrain {
        source_layers.push(t.clone());
    }
    (Some(document), terrain, source_layers)
}

impl App {
    /// Reads the map of the zone at `path` in the background and shows it when it is ready.
    pub(super) fn open_map(&mut self, mut path: PathBuf, name: String) {
        let Some(root) = self.root.clone() else { return };
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.mapview.active = true;
        self.mapview.title = name.clone();
        self.mapview.source_path = Some(path.clone());
        self.mapview.last_error = None;
        self.mapview.model = None;
        self.mapview.uploaded = false;
        self.mapview.markers.clear();
        self.mapview.marker_info.clear();
        self.mapview.layers.clear();
        self.mapview.lights = MapLights::default();
        self.mapview.light_pin = None;
        self.mapview.rx = Some(rx);
        self.mapview.doc = None;
        self.mapview.validation = None;
        self.mapview.scene_extras = Default::default();
        self.mapview.map_fx = None;
        self.mapview.invalidate_collision();
        log::log(format!("reading the map of {name}"));
        let chrome = self.mapview.chrome.clone();
        let static_lod = usize::from(self.mapview.quality.model_lod);
        let job = self.jobs.start(format!("Loading map {name}"));
        job.set_progress(0, 2);
        job.set_detail("world geometry");
        let zone_stem = name
            .strip_suffix(".ff")
            .or_else(|| name.strip_suffix(".FF"))
            .unwrap_or(&name)
            .to_string();
        std::thread::spawn(move || {
            let _job = job;
            // A panic in a reader must not leave the view waiting on a channel nobody sends to: deliver it as the result.
            let message = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !path.is_file()
                    && let Some(store) = crate::ifs::IfsStore::shared(&root)
                {
                    _job.set_detail("extracting zone from IIPS");
                    if let Some(extracted) = store.ensure_zone_file(&zone_stem) {
                        path = extracted;
                    }
                }
                let r = load_map_with_lod(&path, &root, static_lod).map_err(|e| format!("{e:#}"));
                _job.set_progress(1, 2);
                let (source, terrain, prebuilt_layers) = if r.is_ok() {
                    _job.set_detail("editor source & collision");
                    load_source(&path, &root, &chrome)
                } else {
                    (None, None, Vec::new())
                };
                _job.set_progress(2, 2);
                (r, source, terrain, prebuilt_layers)
            }))
            .unwrap_or_else(|payload| {
                let why = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("no panic message");
                (Err(format!("the map reader crashed: {why}")), None, None, Vec::new())
            });
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_mapview(&mut self) {
        let message = {
            let Some(rx) = &self.mapview.rx else { return };
            rx.try_recv()
        };
        let (result, document, terrain, prebuilt_layers) = match message {
            Ok(message) => message,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.mapview.rx = None;
                let err = format!("{}: the map reader stopped unexpectedly", self.mapview.title);
                log::log(&err);
                self.mapview.last_error = Some(err.clone());
                self.toast(super::ToastKind::Error, err);
                return;
            }
        };
        self.mapview.rx = None;
        match result {
            Ok(loaded) => {
                self.mapview.last_error = None;
                let MapLoaded { mut model, mut names, textures, states, env, image_hashes, ipak_store, iw6_store, iw7_store, lights, t6_atmosphere, world_surfaces, scene_extras, map_fx, map_vision } = loaded;
                let static_end = names.len();
                let has_states = states.iter().any(|s| s.is_some());
                self.mapview.surface_tex = textures;
                self.mapview.surface_states = states;
                self.mapview.surface_env = env;
                self.mapview.scene_extras = scene_extras;
                self.mapview.map_vision = map_vision;
                self.mapview.vision_preset = crate::vision::VisionPreset::MapDefault;
                if let Some(fx) = &map_fx {
                    log::log(format!("map {}: {} live FX emitters ({} FX textures)", self.mapview.title, fx.placements.len(), fx.wanted_images.len()));
                }
                self.mapview.map_fx = map_fx;
                self.mapview.image_hashes = Arc::new(image_hashes);
                self.mapview.ipak_store = ipak_store;
                self.mapview.iw6_store = iw6_store;
                self.mapview.iw7_store = iw7_store;
                self.mapview.world_surfaces = world_surfaces;
                self.mapview.static_end = static_end;
                self.mapview.show_static = true;
                self.mapview.cull = if has_states { Cull::Material } else { Cull::None };
                self.mapview.tex_state.clear();
                self.mapview.tex_ok = 0;
                let (tx, rx) = channel();
                self.mapview.tex_tx = Some(tx);
                self.mapview.tex_rx = Some(rx);
                let triangles: usize = model.surfaces.iter().map(|s| s.indices.len() / 3).sum();
                log::log(format!("map {}: {} materials ({} world, {} static), {triangles} triangles, {} IPAK hashes", self.mapview.title, names.len(), world_surfaces, static_end.saturating_sub(world_surfaces), self.mapview.image_hashes.len()));
                // Hide skyboxes, shadow catchers and editor/clip/portal/nodraw utility materials by default.
                let visible: Vec<bool> = names.iter().map(|n| !is_utility_material(n)).collect();
                // Frame on the world BSP when present (faster and tighter on the play area than millions of distant prop verts).
                let frame_vis: Vec<bool> = visible.iter().enumerate().map(|(i, &v)| v && (world_surfaces == 0 || i < world_surfaces)).collect();
                let bounds = framing_bounds(&model, &frame_vis).or_else(|| framing_bounds(&model, &visible));
                if let Some((lo, hi)) = bounds {
                    self.mapview.camera.fit(lo, hi);
                }
                // the sun's arrow starts in the middle of the play area and is a third as long as the area is wide
                let (centre, extent) = bounds.map_or(([0.0; 3], 1000.0), |(lo, hi)| (std::array::from_fn(|a| (lo[a] + hi[a]) * 0.5), (0..3).map(|a| (hi[a] - lo[a]).powi(2)).sum::<f32>().sqrt()));
                log::log(format!("map {}: {} primary lights, {} hero lights", self.mapview.title, lights.primary.iter().filter(|l| l.kind != LightKind::Other).count(), lights.hero.len()));
                let worldspawn_sky = document.as_ref().and_then(|d| {
                    let ws = d.source().entities.iter().find(|e| e.get("classname") == Some("worldspawn"))?;
                    let raw = ws.get("skycolor").or_else(|| ws.get("_color"))?;
                    let mut it = raw.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
                    Some([
                        it.next()?.clamp(0.0, 2.0) * 0.30,
                        it.next()?.clamp(0.0, 2.0) * 0.32,
                        it.next()?.clamp(0.0, 2.0) * 0.36,
                    ])
                });
                self.mapview.atmosphere = lights.sun().map(|s| {
                    if let Some(a) = t6_atmosphere {
                        a.to_viewer(s.direction, s.color, extent)
                    } else {
                        let p = s.color[0].max(s.color[1]).max(s.color[2]);
                        let sun_color = if p > 1e-4 { [s.color[0] / p, s.color[1] / p, s.color[2] / p] } else { [1.0, 0.96, 0.90] };
                        let fog_dist = (extent * 1.8).max(6000.0);
                        Atmosphere {
                            sun_dir: s.direction,
                            sun_color,
                            sky_color: worldspawn_sky.unwrap_or([0.24, 0.29, 0.36]),
                            fog_color: [0.38, 0.41, 0.45],
                            fog_start: (extent * 0.25).clamp(400.0, 2500.0),
                            fog_dist,
                            fog_opacity: 0.28,
                        }
                    }
                });
                (self.mapview.markers, self.mapview.marker_info) = markers_of(&lights, centre, extent * 0.3);
                self.mapview.lights = lights;
                let mut visible = visible;
                // the editor layers go behind the world's surfaces (after the framing above, which only looks at the world); the point
                // entities and static models start on, the collision solids off (they lie on top of the drawn world)
                if let Some(doc) = &document {
                    self.mapview.terrain = terrain;
                    for layer in prebuilt_layers {
                        let triangles = layer.surface.indices.len() / 3;
                        if triangles == 0 {
                            continue;
                        }
                        let on = false;
                        let part_bounds = compute_part_bounds(&layer.surface, &layer.parts);
                        self.mapview.layers.push(LayerInfo { name: layer.name, surface: model.surfaces.len(), triangles, parts: layer.parts, part_bounds });
                        names.push(format!("[{}]", layer.name));
                        visible.push(on);
                        model.surfaces.push(layer.surface);
                    }
                    let src = doc.source();
                    log::log(format!("map {}: {} collision brushes, {} brush models, {} static models, {} entities", self.mapview.title, src.world.len(), src.submodels.len(), src.models.len(), src.entities.len()));
                }
                self.mapview.doc = document;
                self.mapview.validation = None;
                self.mapview.editor.reset_for_map(self.mapview.doc.is_some());
                self.mapview.base_surfaces = self.mapview.layers.first().map_or(model.surfaces.len(), |l| l.surface);
                self.mapview.selection = None;
                self.mapview.hover_object = None;
                self.mapview.drag = None;
                if let Ok(spec) = crate::config::env_var("SELECTION") {
                    self.mapview.selection = selection_from_spec(&spec, self.mapview.doc.as_ref().map(|d| d.source()));
                }
                self.mapview.visible = visible;
                self.mapview.names = names;
                self.mapview.model = Some(Arc::new(model));
                self.mapview.uploaded = false;
                if let Some(spec) = self.mapview.pending_view.take() {
                    self.mapview.apply_options(&spec);
                }
            }
            Err(e) => {
                let err_msg = format!("{}: {e}", self.mapview.title);
                log::log(format!("map {err_msg}"));
                self.mapview.last_error = Some(err_msg.clone());
                self.toast(super::ToastKind::Error, err_msg);
            }
        }
    }

    /// Decodes the images the map's materials name (worker threads) once the viewer and any texture source exist.
    fn request_map_textures(&mut self) {
        let Some(tx) = self.mapview.tex_tx.clone() else { return };
        let images = self.catalog.clone();
        let ipaks = self.mapview.ipak_store.clone();
        let iw6s = self.mapview.iw6_store.clone();
        let iw7s = self.mapview.iw7_store.clone();
        let ifs_store = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        if self.mapview.viewer.is_none()
            || (images.is_none() && ipaks.is_none() && iw6s.is_none() && iw7s.is_none() && ifs_store.is_none())
        {
            return;
        }
        let mut wanted: Vec<String> = self.mapview.surface_tex.iter().flat_map(|t| [&t.color, &t.normal, &t.spec]).flatten().map(|n| n.to_ascii_lowercase()).collect();
        wanted.extend(
            self.mapview
                .scene_extras
                .surfaces
                .iter()
                .flat_map(|e| [&e.lightmap, &e.color2])
                .flatten()
                .map(|n| n.to_ascii_lowercase()),
        );
        if let Some(fx) = &self.mapview.map_fx {
            wanted.extend(fx.wanted_images.iter().cloned());
        }
        wanted.sort();
        wanted.dedup();
        let has_tex = |k: &str| {
            self.mapview.tex_state.contains_key(k)
                || self.mapview.viewer.as_ref().is_some_and(|v| v.has_texture(k))
        };
        wanted.retain(|k| !has_tex(k));
        if wanted.is_empty() {
            return;
        }
        if let Some(ifs) = &ifs_store {
            wanted.sort_by_key(|k| {
                let clean = k.strip_prefix(',').unwrap_or(k);
                ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
            });
        }
        for k in &wanted {
            self.mapview.tex_state.insert(k.clone(), Tex::Loading);
        }
        let hashes = Arc::clone(&self.mapview.image_hashes);
        let total_tex = wanted.len();
        let tex_job = Arc::new(self.jobs.start(format!("Decoding map textures ({total_tex})")));
        let tex_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tex_job.set_progress(0, total_tex);

        // Partition IFS-resolved images from non-IFS images:
        // IFS images use 1 monotonic archive reader feeding N parallel CPU decode threads (AES-192 + zlib + single-pass wavelet).
        let mut ifs_wanted: Vec<(usize, String, String)> = Vec::new();
        let mut other_wanted: Vec<String> = Vec::new();
        for key in wanted {
            let clean = key.strip_prefix(',').unwrap_or(&key);
            if let Some((arch, member)) = ifs_store.as_ref().and_then(|s| s.resolve_image(clean)) {
                ifs_wanted.push((arch, member, key));
            } else {
                other_wanted.push(key);
            }
        }
        if !ifs_wanted.is_empty()
            && let Some(store) = ifs_store.clone()
        {
            ifs_wanted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(4, 12);
            let (raw_tx, raw_rx) =
                std::sync::mpsc::sync_channel::<(String, Result<(usize, String, Vec<u8>)>)>(32);
            let reader_store = Arc::clone(&store);
            let reader_keys: Vec<String> = ifs_wanted.into_iter().map(|(_, _, k)| k).collect();
            std::thread::spawn(move || {
                for key in reader_keys {
                    let clean = key.strip_prefix(',').unwrap_or(&key);
                    let res = reader_store.read_stored_image(clean);
                    if raw_tx.send((key, res)).is_err() {
                        break;
                    }
                }
            });
            let shared_rx = Arc::new(std::sync::Mutex::new(raw_rx));
            for _ in 0..workers {
                let (rx, tx, store, images, ipaks, hashes, ctx, job, done) = (
                    Arc::clone(&shared_rx),
                    tx.clone(),
                    Arc::clone(&store),
                    images.clone(),
                    ipaks.clone(),
                    Arc::clone(&hashes),
                    self.ctx.clone(),
                    Arc::clone(&tex_job),
                    Arc::clone(&tex_done),
                );
                std::thread::spawn(move || {
                    let _job = job;
                    loop {
                        let item = { rx.lock().unwrap().recv() };
                        let Ok((key, raw_res)) = item else { break };
                        let clean = key.strip_prefix(',').unwrap_or(&key);
                        let r = raw_res
                            .and_then(|(arch, member, stored)| {
                                store.decode_stored_image(clean, arch, &member, &stored)
                            })
                            .or_else(|e| {
                                if let Some(cat) = &images
                                    && let Ok(img) = modeltex::load_image(cat, clean)
                                {
                                    return Ok(img);
                                }
                                if let Some(&h) = hashes.get(clean) {
                                    if let Some(s) = &ipaks
                                        && let Ok(img) = s.tex_image(h)
                                    {
                                        return Ok(img);
                                    }
                                    if let Some(cat) = &images
                                        && let Ok(img) = modeltex::load_image(cat, &format!("0x{h:08x}"))
                                    {
                                        return Ok(img);
                                    }
                                }
                                Err(e)
                            })
                            .map_err(|e| format!("{e:#}"));
                        let _ = tx.send((key, r));
                        let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        _job.set_progress(n, total_tex);
                        if n % 16 == 0 || n == total_tex {
                            ctx.request_repaint();
                        }
                    }
                });
            }
        }
        if !other_wanted.is_empty() {
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(4, 8);
            let per = other_wanted.len().div_ceil(threads).max(1);
            for chunk in other_wanted.chunks(per) {
                let (chunk, tx, images, ipaks, iw6s, iw7s, ifs_store, hashes, ctx, job, done) = (
                    chunk.to_vec(),
                    tx.clone(),
                    images.clone(),
                    ipaks.clone(),
                    iw6s.clone(),
                    iw7s.clone(),
                    ifs_store.clone(),
                    Arc::clone(&hashes),
                    self.ctx.clone(),
                    Arc::clone(&tex_job),
                    Arc::clone(&tex_done),
                );
                std::thread::spawn(move || {
                    let _job = job;
                    for key in chunk {
                        let clean = key.strip_prefix(',').unwrap_or(&key);
                        let r = (|| -> Result<TexImage> {
                            if let Some(store) = &iw6s
                                && let Ok(img) = store.tex_image(clean)
                            {
                                return Ok(img);
                            }
                            if let Some(store) = &iw7s
                                && let Ok(img) = store.tex_image(clean)
                            {
                                return Ok(img);
                            }
                            if let Some(cat) = &images
                                && let Ok(img) = modeltex::load_image(cat, clean)
                            {
                                return Ok(img);
                            }
                            if let Some(store) = &ifs_store
                                && let Ok(img) = store.tex_image(clean)
                            {
                                return Ok(img);
                            }
                            if let Some(&h) = hashes.get(clean) {
                                if let Some(store) = &ipaks
                                    && let Ok(img) = store.tex_image(h)
                                {
                                    return Ok(img);
                                }
                                if let Some(cat) = &images
                                    && let Ok(img) = modeltex::load_image(cat, &format!("0x{h:08x}"))
                                {
                                    return Ok(img);
                                }
                            }
                            anyhow::bail!("image {key:?} not found")
                        })()
                        .map_err(|e| format!("{e:#}"));
                        let _ = tx.send((key, r));
                        let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        _job.set_progress(n, total_tex);
                        if n % 16 == 0 || n == total_tex {
                            ctx.request_repaint();
                        }
                    }
                });
            }
        }
    }

    pub(super) fn poll_map_textures(&mut self) {
        let Some(rx) = &self.mapview.tex_rx else { return };
        const MAX_UPLOADS_PER_FRAME: usize = 32;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(8);
        let mut uploaded = 0usize;
        let mut more = false;
        while let Ok((key, r)) = rx.try_recv() {
            if let (Ok(img), Some(v)) = (&r, self.mapview.viewer.as_mut()) {
                v.upload_texture(&key, img);
                self.mapview.tex_ok += 1;
                uploaded += 1;
            }
            self.mapview.tex_state.insert(key, Tex::Done);
            if uploaded >= MAX_UPLOADS_PER_FRAME || std::time::Instant::now() >= deadline {
                more = true;
                break;
            }
        }
        if more || self.mapview.tex_state.values().any(|t| matches!(t, Tex::Loading)) {
            self.ctx.request_repaint();
        }
    }

    pub(super) fn mapview_ui(&mut self, ui: &mut egui::Ui) {
        if self.mapview.viewer.is_none() {
            self.mapview.viewer = self.wgpu_state.as_ref().map(Viewer::new);
            self.mapview.uploaded = false;
        }
        self.poll_mapview();
        self.request_map_textures();
        self.poll_map_textures();
        self.mapview.editor.ensure_initialized(self.mapview.doc.is_some());
        if let Some(action) = super::mapeditor::outliner_ui(&mut self.mapview, ui) {
            self.mapview.apply_action(action);
        }
        if let Some(action) = super::mapeditor::inspector_ui(&mut self.mapview, ui) {
            self.mapview.apply_action(action);
        }
        if let Some(action) = super::mapeditor::ortho_panel_ui(&mut self.mapview, ui) {
            self.mapview.apply_action(action);
        }
        if !self.mapview.uploaded {
            if let Some(v) = &mut self.mapview.viewer {
                v.set_backend(self.settings.renderer);
                v.set_model(None, &[], &[], &[]);
                v.set_world_extras(self.mapview.scene_extras.clone());
                v.set_model(self.mapview.model.as_deref(), &self.mapview.surface_tex, &self.mapview.surface_states, &self.mapview.surface_env);
                v.set_lights(self.mapview.markers.clone());
                v.set_atmosphere(if self.mapview.use_sun { self.mapview.atmosphere } else { None });
                v.set_quality(self.mapview.quality);
                v.set_features(self.mapview.use_normal, self.mapview.use_spec);
                self.mapview.uploaded = true;
            }
        }
        // Prompt to explore the game install when a map is opened standalone without a loaded texture catalog.
        let mut explore_root: Option<PathBuf> = None;
        if let super::OpenScope::Fastfile { base_root, .. } = &self.scope
            && self.catalog.is_none()
            && self.scan.is_none()
            && self.mapview.model.is_some()
        {
            let warn = super::extras::col(self.theme.colors.warning);
            let bg = egui::Color32::from_rgba_unmultiplied(warn.r(), warn.g(), warn.b(), 28);
            egui::Frame::new()
                .fill(bg)
                .stroke(egui::Stroke::new(1.0, warn.gamma_multiply(0.6)))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("External textures & fastfile assets not loaded.").color(warn));
                        if let Some(base) = base_root.clone() {
                            if ui
                                .small_button("Explore game")
                                .on_hover_text(format!("Scan {} to load textures and companion assets", base.display()))
                                .clicked()
                            {
                                explore_root = Some(base);
                            }
                        } else if ui
                            .small_button("Choose game folder…")
                            .on_hover_text("Pick the game install folder to load textures and companion assets")
                            .clicked()
                            && let Some(dir) = rfd::FileDialog::new().set_title("Game folder").pick_folder()
                        {
                            explore_root = Some(dir);
                        }
                    });
                });
            ui.add_space(4.0);
        }
        if let Some(base) = explore_root {
            self.open_root(base);
        }
        let mut renderer_changed = false;
        let mut reload_for_lod = false;
        let mv = &mut self.mapview;
        ui.horizontal_wrapped(|ui| {
            ui.strong(&mv.title);
            if let Some(m) = &mv.model {
                let triangles: usize = m.surfaces.iter().zip(&mv.visible).filter(|&(_, &on)| on).map(|(s, _)| s.indices.len() / 3).sum();
                let (done, total) = (mv.tex_state.values().filter(|s| matches!(s, Tex::Done)).count(), mv.tex_state.len());
                ui.weak(format!("{} materials, {triangles} tris, {}/{done} ({total}) images", mv.names.len(), mv.tex_ok));
            }
            if let Some(doc) = &mv.doc {
                let s = doc.source();
                let brushes = s.world.len() + s.submodels.iter().map(|(_, b)| b.len()).sum::<usize>();
                let state = if doc.is_dirty() { "edited" } else { "editable" };
                ui.weak(format!("{state}: {} entities, {} static models, {brushes} brushes", s.entities.len(), s.models.len()))
                    .on_hover_text("The map's edit source: the collision brushes, static models and entities read from this zone.");
            }
            renderer_changed |= viewer::renderer_dropdown_ui(
                ui,
                "map_renderer",
                &mut self.settings.renderer,
                mv.viewer.as_mut(),
            );
            egui::ComboBox::from_id_salt("map_shading").selected_text(Shading::ALL.iter().find(|(s, _)| *s == mv.shading).map_or("", |x| x.1)).show_ui(ui, |ui| {
                for (s, name) in Shading::ALL {
                    ui.selectable_value(&mut mv.shading, s, name);
                }
            });
            let prev_model_lod = mv.quality.model_lod;
            let mut quality_changed = false;
            egui::ComboBox::from_id_salt("map_quality")
                .selected_text(mv.quality.preset.label())
                .show_ui(ui, |ui| {
                    for (qp, label) in crate::render_scene::QualityPreset::SELECTABLE {
                        if ui.selectable_label(mv.quality.preset == qp, label).clicked() {
                            mv.quality = qp.settings();
                            mv.use_normal = mv.quality.normal_maps;
                            mv.use_spec = mv.quality.specular_maps;
                            mv.show_fx = mv.quality.live_fx;
                            quality_changed = true;
                        }
                    }
                })
                .response
                .on_hover_text("Graphics quality preset (Extra matches retail in-game max settings: mip 0, 16x AF, LOD 0 models)");
            ui.menu_button("Advanced", |ui| {
                ui.set_min_width(240.0);
                ui.strong("Graphics & LOD Settings");
                ui.separator();
                egui::Grid::new("map_advanced_quality_grid")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Texture Picmip").on_hover_text("r_picmip: minimum mip level (0 = full-res in-game)");
                        egui::ComboBox::from_id_salt("adv_picmip")
                            .selected_text(match mv.quality.picmip {
                                0 => "0 (Extra / Full)",
                                1 => "1 (Normal / Half)",
                                2 => "2 (Low / Quarter)",
                                _ => "3 (Very Low)",
                            })
                            .show_ui(ui, |ui| {
                                for (v, lbl) in [(0u8, "0 (Extra / Full)"), (1, "1 (Normal / Half)"), (2, "2 (Low / Quarter)"), (3, "3 (Very Low)")] {
                                    if ui.selectable_value(&mut mv.quality.picmip, v, lbl).changed() {
                                        mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                                        quality_changed = true;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label("Texture LOD Bias").on_hover_text("r_texFilterMipBias: sampler mip bias (-1.0 sharper .. +3.0 softer)");
                        if ui.add(egui::Slider::new(&mut mv.quality.tex_lod_bias, -1.0..=3.0).step_by(0.25).fixed_decimals(2)).changed() {
                            mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                            quality_changed = true;
                        }
                        ui.end_row();

                        ui.label("Anisotropy").on_hover_text("r_texFilterAnisoMax: anisotropic filtering taps");
                        egui::ComboBox::from_id_salt("adv_aniso")
                            .selected_text(format!("{}x", mv.quality.anisotropy))
                            .show_ui(ui, |ui| {
                                for a in [1u8, 2, 4, 8, 16] {
                                    if ui.selectable_value(&mut mv.quality.anisotropy, a, format!("{a}x")).changed() {
                                        mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                                        quality_changed = true;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label("Model LOD Bias").on_hover_text("r_lodBiasRigid: static XModel LOD level (0 = full detail)");
                        egui::ComboBox::from_id_salt("adv_model_lod")
                            .selected_text(match mv.quality.model_lod {
                                0 => "0 (Full / LOD0)",
                                1 => "1 (LOD1)",
                                2 => "2 (LOD2)",
                                _ => "3 (LOD3)",
                            })
                            .show_ui(ui, |ui| {
                                for (l, lbl) in [(0u8, "0 (Full / LOD0)"), (1, "1 (LOD1)"), (2, "2 (LOD2)"), (3, "3 (LOD3)")] {
                                    if ui.selectable_value(&mut mv.quality.model_lod, l, lbl).changed() {
                                        mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                                        quality_changed = true;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label("Lightmap Strength").on_hover_text("Baked lightmap & sun shadow intensity");
                        if ui.add(egui::Slider::new(&mut mv.quality.lightmap_strength, 0.0..=1.5).step_by(0.05).fixed_decimals(2)).changed() {
                            mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                            quality_changed = true;
                        }
                        ui.end_row();
                    });
                ui.separator();
                if ui.checkbox(&mut mv.quality.normal_maps, "Normal Maps").changed() {
                    mv.use_normal = mv.quality.normal_maps;
                    mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                    quality_changed = true;
                }
                if ui.checkbox(&mut mv.quality.specular_maps, "Specular Maps").changed() {
                    mv.use_spec = mv.quality.specular_maps;
                    mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                    quality_changed = true;
                }
                if ui.checkbox(&mut mv.quality.foliage_sway, "Foliage Wind Sway").changed() {
                    mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                    quality_changed = true;
                }
                if ui.checkbox(&mut mv.quality.live_fx, "Live Particle FX").changed() {
                    mv.show_fx = mv.quality.live_fx;
                    mv.quality.preset = crate::render_scene::QualityPreset::Custom;
                    quality_changed = true;
                }
                ui.separator();
                if ui.button("Reset to In-Game (Extra)").clicked() {
                    mv.quality = crate::render_scene::QualityPreset::Extra.settings();
                    mv.use_normal = mv.quality.normal_maps;
                    mv.use_spec = mv.quality.specular_maps;
                    mv.show_fx = mv.quality.live_fx;
                    quality_changed = true;
                }
            });
            if quality_changed {
                if let Some(v) = &mut mv.viewer {
                    v.set_quality(mv.quality);
                }
                if mv.quality.model_lod != prev_model_lod {
                    reload_for_lod = true;
                }
            }
            egui::ComboBox::from_id_salt("map_vision").selected_text(mv.vision_preset.label()).show_ui(ui, |ui| {
                for (vp, label) in crate::vision::VisionPreset::ALL {
                    if ui.selectable_value(&mut mv.vision_preset, vp, label).changed() {
                        if let Some(v) = &mut mv.viewer {
                            v.set_vision(crate::vision::VisionSettings::for_preset(vp, mv.map_vision.as_ref()));
                        }
                    }
                }
            }).response.on_hover_text("Color grading and post-FX (.vision)");
            let prev_cam_mode = mv.camera_mode;
            egui::ComboBox::from_id_salt("map_cam_mode").selected_text(mv.camera_mode.label()).show_ui(ui, |ui| {
                for (cm, label) in CameraMode::ALL {
                    ui.selectable_value(&mut mv.camera_mode, cm, label);
                }
            }).response.on_hover_text("Orbit, free-fly, or 1:1 CoD player walk (WASD, Space jump, Shift sprint, C crouch, Ctrl prone)");
            if mv.camera_mode != prev_cam_mode {
                match mv.camera_mode {
                    CameraMode::Orbit => mv.release_cursor_lock(ui.ctx()),
                    CameraMode::Fly => mv.set_cursor_locked(ui.ctx(), true),
                    CameraMode::Walk => {
                        let eye = mv.camera.eye();
                        mv.player = crate::pmove::PlayerState::from_eye(eye);
                        let _ = mv.ensure_collision();
                        mv.set_cursor_locked(ui.ctx(), true);
                    }
                }
            }
            if mv.doc.is_some() {
                egui::ComboBox::from_id_salt("map_spawns").selected_text(mv.gametype_filter.label()).show_ui(ui, |ui| {
                    for (gt, label) in GametypeFilter::ALL {
                        ui.selectable_value(&mut mv.gametype_filter, gt, label);
                    }
                }).response.on_hover_text("Highlight spawn points and objectives for a game mode");
            }
            egui::ComboBox::from_id_salt("map_clip").selected_text(mv.clip_overlay.label()).show_ui(ui, |ui| {
                for (cl, label) in ClipOverlay::ALL {
                    if ui.selectable_value(&mut mv.clip_overlay, cl, label).changed() && cl != ClipOverlay::Off {
                        let _ = mv.ensure_collision();
                    }
                }
            }).response.on_hover_text("Show collision and clip geometry overlay");
            egui::ComboBox::from_id_salt("map_cull").selected_text(match mv.cull {
                Cull::Material => "Cull: Material",
                Cull::None => "Cull: Off",
                Cull::Back => "Cull: Back",
                Cull::Front => "Cull: Front",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut mv.cull, Cull::Material, "Cull: Material");
                ui.selectable_value(&mut mv.cull, Cull::None, "Cull: Off");
                ui.selectable_value(&mut mv.cull, Cull::Back, "Cull: Back");
                ui.selectable_value(&mut mv.cull, Cull::Front, "Cull: Front");
            });
            if mv.static_end > mv.world_surfaces {
                if ui.checkbox(&mut mv.show_static, "Static models").changed() {
                    for i in mv.world_surfaces..mv.static_end {
                        if let Some(slot) = mv.visible.get_mut(i) {
                            *slot = mv.show_static && !is_utility_material(&mv.names[i]);
                        }
                    }
                }
            }
            if mv.atmosphere.is_some() && ui.checkbox(&mut mv.use_sun, "Sun & Sky").changed() {
                if let Some(v) = &mut mv.viewer {
                    v.set_atmosphere(if mv.use_sun { mv.atmosphere } else { None });
                }
            }
            if let Some(fx) = &mv.map_fx {
                ui.checkbox(&mut mv.show_fx, format!("FX ({})", fx.placements.len()))
                    .on_hover_text("Simulate and render live in-map ambient particle FX (createfx + MapEnts)");
            }
            let nf = ui.checkbox(&mut mv.use_normal, "Normal").changed();
            let sf = ui.checkbox(&mut mv.use_spec, "Spec").changed();
            if nf || sf {
                if let Some(v) = &mut mv.viewer {
                    v.set_features(mv.use_normal, mv.use_spec);
                }
            }
            ui.checkbox(&mut mv.wire, "Wireframe");
            ui.checkbox(&mut mv.show_grid, "Grid").on_hover_text("Show calibrated Z=0 reference ground grid");
            ui.separator();
            for (preset, label) in viewer::CameraPreset::ALL {
                if ui.small_button(label).on_hover_text("Snap camera orientation").clicked() {
                    preset.apply(&mut mv.camera);
                }
            }
            if ui.small_button("Frame").on_hover_text("Frame selected object or map bounds (Home)").clicked() {
                if let Some((lo, hi)) = mv.selection.and_then(|sel| mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), sel, &mv.chrome))) {
                    mv.camera.fit([lo[0] as f32, lo[1] as f32, lo[2] as f32], [hi[0] as f32, hi[1] as f32, hi[2] as f32]);
                } else if let Some(m) = &mv.model {
                    if let Some((lo, hi)) = framing_bounds(m, &mv.visible) {
                        mv.camera.fit(lo, hi);
                    }
                }
            }
            let count = |c: LightClass| mv.markers.iter().filter(|m| m.class == c).count();
            let shown = mv.markers.len() - count(LightClass::Sun);
            ui.checkbox(&mut mv.show_lights, format!("Lights ({shown})")).on_hover_text("Marks each light of the map: a diamond for omni and spot lights (a spot also shows its axis), a square for hero-only lights, an arrow towards the sun. Hover a marker for its values and reach.");
            if mv.show_lights {
                for c in LightClass::ALL {
                    let mut on = mv.light_mask & c.bit() != 0;
                    let label = if c == LightClass::Sun { c.name().to_string() } else { format!("{} {}", c.name(), count(c)) };
                    if ui.checkbox(&mut on, label).changed() {
                        mv.light_mask = (mv.light_mask & !c.bit()) | if on { c.bit() } else { 0 };
                    }
                }
            }
            if mv.doc.is_none() {
                for info in &mv.layers {
                    if let Some(on) = mv.visible.get_mut(info.surface) {
                        ui.checkbox(on, format!("{} ({})", info.name, info.triangles)).on_hover_text("An editor layer: what the map is made of for an editor, drawn as flat coloured solids and markers.");
                    }
                }
            }
            if ui.button("Reset view").clicked() {
                if let Some(m) = &mv.model {
                    if let Some((lo, hi)) = framing_bounds(m, &mv.visible) {
                        mv.camera.fit(lo, hi);
                    }
                }
            }
            if mv.camera_mode == CameraMode::Walk {
                ui.weak(format!("{} · {:.0} u/s", mv.player.stance.label(), glam::Vec2::new(mv.player.vel.x, mv.player.vel.y).length()));
            } else {
                ui.weak(format!("{:.0} u/s", mv.fly_speed));
            }
            if ui.button("Close map").clicked() {
                mv.release_cursor_lock(ui.ctx());
                mv.active = false;
                mv.model = None;
                mv.doc = None;
                mv.selection = None;
                mv.hover_object = None;
                mv.drag = None;
                mv.layers.clear();
                mv.terrain = None;
                mv.map_fx = None;
                mv.scene_extras = Default::default();
                mv.viewer = None;
            }
            ui.weak(format!("{} · Click: select · Drag: orbit · F: fly · Esc: clear", self.settings.camera_style.hint()));
        });
        if renderer_changed {
            self.save_settings();
        }
        if reload_for_lod
            && let Some(path) = self.mapview.source_path.clone()
        {
            let title = self.mapview.title.clone();
            self.open_map(path, title);
        }
        let mv = &mut self.mapview;
        super::mapeditor::tool_palette_strip(mv, ui);
        let ctx = ui.ctx().clone();
        if mv.cursor_locked && (ctx.input(|i| i.key_pressed(egui::Key::Escape)) || !ctx.input(|i| i.focused)) {
            mv.release_cursor_lock(&ctx);
            mv.camera_mode = CameraMode::Orbit;
        }
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        if !mv.cursor_locked && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F)) {
            mv.camera_mode = CameraMode::Fly;
            mv.set_cursor_locked(&ctx, true);
        }
        if !mv.cursor_locked && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Home)) {
            if let Some((lo, hi)) = mv.selection.and_then(|sel| mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), sel, &mv.chrome))) {
                mv.camera.fit([lo[0] as f32, lo[1] as f32, lo[2] as f32], [hi[0] as f32, hi[1] as f32, hi[2] as f32]);
            } else if let Some(m) = &mv.model {
                if let Some((lo, hi)) = framing_bounds(m, &mv.visible) {
                    mv.camera.fit(lo, hi);
                }
            }
        }
        if !mv.cursor_locked {
            let gizmo = mv.gizmo(rect, size);
            let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
            let hover_axis = match (&gizmo, pointer) {
                (Some((_, start, axes)), Some(p)) if resp.hovered() => axis_hit(*start, axes, p),
                _ => None,
            };
            if mv.drag.is_none() && hover_axis.is_some() && resp.drag_started_by(egui::PointerButton::Primary) {
                if let (Some((object, _, axes)), Some(axis)) = (&gizmo, hover_axis) {
                    if let Some(handle) = axes[axis] {
                        if let Some(doc) = mv.doc.as_mut() {
                            doc.checkpoint();
                            let source = doc.source();
                            let (axis0, scale0) = match object {
                                Object::Static(i) => source.models.get(*i).map_or(([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], 1.0), |m| (m.axis, m.scale)),
                                _ => ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], 1.0),
                            };
                            if let Some(origin) = mapscene::object_origin(source, *object, &mv.chrome) {
                                mv.drag = Some(DragState { object: *object, axis, mode: mv.mode, origin, axis0, scale0, screen: handle.screen, world_len: handle.len });
                            }
                        }
                    }
                }
            }
            if let Some(drag) = mv.drag {
                if resp.dragged_by(egui::PointerButton::Primary) {
                    let grid = if ctx.input(|i| i.modifiers.shift) { 0.0 } else { mv.grid };
                    let pixels = gizmo_screen_amount(drag.screen, resp.drag_delta());
                    match drag.mode {
                        TransformMode::Move => {
                            let amount = gizmo_amount(drag.screen, drag.world_len, resp.drag_delta(), grid);
                            let mut origin = drag.origin;
                            origin[drag.axis] += amount;
                            mv.apply_origin(drag.object, origin);
                        }
                        TransformMode::Rotate => {
                            let mut angle = pixels / drag.world_len.max(1e-6);
                            if grid > 0.0 {
                                let step = std::f64::consts::PI / 12.0; // 15 degrees
                                angle = (angle / step).round() * step;
                            }
                            mv.apply_rotation(drag.object, drag.axis, angle, drag.axis0);
                        }
                        TransformMode::Scale => {
                            let mut factor = (pixels / drag.world_len.max(1e-6)).exp();
                            if grid > 0.0 {
                                factor = (factor / 0.05).round() * 0.05;
                            }
                            mv.apply_scale(drag.object, drag.scale0 * factor);
                        }
                    }
                }
                if resp.drag_stopped_by(egui::PointerButton::Primary) {
                    mv.drag = None;
                    mv.rebuild_layers();
                }
            } else if resp.clicked_by(egui::PointerButton::Primary) && hover_axis.is_none() {
                let ppp = ctx.pixels_per_point();
                if let Some(p) = pointer {
                    mv.selection = mv.pick([(p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp], size);
                    mv.key_choice = None;
                }
            }
            if mv.drag.is_none() && resp.hovered() && ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                let ppp = ctx.pixels_per_point();
                if let Some(p) = pointer {
                    mv.hover_object = mv.pick([(p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp], size);
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                mv.selection = None;
                mv.drag = None;
                mv.key_choice = None;
            }
            if !ctx.egui_wants_keyboard_input() && mv.doc.is_some() {
                let undo = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z) && !i.modifiers.shift);
                let redo = ctx.input(|i| i.modifiers.command && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))));
                if undo {
                    mv.apply_action(InspectorAction::Undo);
                } else if redo {
                    mv.apply_action(InspectorAction::Redo);
                }
            }
        }
        if mv.cursor_locked {
            let delta = ctx.input(|i| {
                let mut sum = egui::Vec2::ZERO;
                for ev in &i.events {
                    if let egui::Event::MouseMoved(d) = ev {
                        sum += *d;
                    }
                }
                sum
            });
            if mv.skip_next_mouse_delta {
                mv.skip_next_mouse_delta = false;
            } else if delta != egui::Vec2::ZERO {
                mv.camera.look(delta.x, delta.y, 0.0022);
            }
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                mv.fly_speed = (mv.fly_speed * (scroll * 0.003).exp()).clamp(20.0, 20_000.0);
            }
            ctx.request_repaint();
        } else if mv.drag.is_none() {
            // in the default style holding Shift slows every movement to a fifth, for fine positioning
            let fine = if self.settings.camera_style == viewer::CameraStyle::Default && ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            viewer::camera_input(ui, &resp, rect.height(), &mut mv.camera, self.settings.camera_style, fine);
        }
        if mv.camera_mode == CameraMode::Walk {
            let (fwd_in, right_in, jump, sprint, toggle_crouch, toggle_prone, dt) = ctx.input(|i| {
                let f = (i.key_down(egui::Key::W) || i.key_down(egui::Key::ArrowUp)) as i32
                    - (i.key_down(egui::Key::S) || i.key_down(egui::Key::ArrowDown)) as i32;
                let r = (i.key_down(egui::Key::D) || i.key_down(egui::Key::ArrowRight)) as i32
                    - (i.key_down(egui::Key::A) || i.key_down(egui::Key::ArrowLeft)) as i32;
                (
                    f as f32,
                    r as f32,
                    i.key_pressed(egui::Key::Space),
                    i.modifiers.shift,
                    i.key_pressed(egui::Key::C),
                    i.key_pressed(egui::Key::Z),
                    i.stable_dt.clamp(0.001, 0.05),
                )
            });
            let world = mv.ensure_collision();
            let empty_world = crate::physics::CollisionWorld::new();
            let col = world.as_deref().unwrap_or(&empty_world);
            mv.player.step(
                crate::pmove::MoveInput {
                    forward: fwd_in,
                    right: right_in,
                    jump,
                    sprint,
                    toggle_crouch,
                    toggle_prone,
                    yaw: mv.camera.yaw,
                },
                dt,
                col,
            );
            let eye = mv.player.eye_pos();
            let (fwd_dir, _, _) = mv.camera.axes();
            mv.camera.dist = 16.0;
            mv.camera.target = eye + fwd_dir * mv.camera.dist;
            ctx.request_repaint();
        } else if mv.cursor_locked || !ctx.egui_wants_keyboard_input() {
            let (fwd_in, right_in, up_in, shift, alt, dt) = ctx.input(|i| {
                let f = (i.key_down(egui::Key::W) || i.key_down(egui::Key::ArrowUp)) as i32
                    - (i.key_down(egui::Key::S) || i.key_down(egui::Key::ArrowDown)) as i32;
                let r = (i.key_down(egui::Key::D) || i.key_down(egui::Key::ArrowRight)) as i32
                    - (i.key_down(egui::Key::A) || i.key_down(egui::Key::ArrowLeft)) as i32;
                let u = (i.key_down(egui::Key::Space) || i.key_down(egui::Key::E)) as i32
                    - (i.key_down(egui::Key::C) || i.key_down(egui::Key::Q) || i.modifiers.ctrl) as i32;
                (f as f32, r as f32, u as f32, i.modifiers.shift, i.modifiers.alt, i.stable_dt.clamp(0.001, 0.1))
            });
            let len = (fwd_in * fwd_in + right_in * right_in + up_in * up_in).sqrt();
            if len > 0.0 {
                let mult = if shift { 3.0 } else if alt { 0.25 } else { 1.0 };
                let dist = mv.fly_speed * mult * dt / len;
                mv.camera.fly(fwd_in * dist, right_in * dist, up_in * dist);
                ctx.request_repaint();
            }
        }
        // the light nearest the pointer (within 14 pixels) is the one whose values and reach are shown
        mv.light_hover = None;
        if mv.show_lights && resp.hovered() {
            if let Some(p) = resp.hover_pos() {
                let ppp = ui.ctx().pixels_per_point();
                let (px, py) = ((p.x - rect.min.x) * ppp, (p.y - rect.min.y) * ppp);
                let nearest = mv
                    .markers
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| mv.light_mask & m.class.bit() != 0)
                    .filter_map(|(i, m)| mv.camera.project(anchor(m), size).map(|q| (i, (q[0] - px).powi(2) + (q[1] - py).powi(2))))
                    .filter(|(_, d)| *d < (14.0 * ppp).powi(2))
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                mv.light_hover = nearest.map(|(i, _)| i);
            }
        }
        let highlight = mv.light_hover.or(mv.light_pin).filter(|i| *i < mv.markers.len());
        let view = LightView { show: mv.show_lights, mask: mv.light_mask, highlight };
        let tex = match &mut mv.viewer {
            Some(v) if mv.model.is_some() => {
                v.set_backend(self.settings.renderer);
                v.set_vision(crate::vision::VisionSettings::for_preset(
                    mv.vision_preset,
                    mv.map_vision.as_ref(),
                ));
                if mv.show_fx
                    && let Some(fx) = &mut mv.map_fx
                {
                    let batches = fx.step_and_draw(&mv.camera, false);
                    v.set_fx(&batches);
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                } else {
                    v.set_fx(&[]);
                }
                v.set_light_view(view);
                v.set_grid(mv.show_grid, 64.0, 2048.0);
                v.render(size, &mv.camera, mv.shading, mv.cull, mv.wire, &mv.visible)
            }
            _ => None,
        };
        match tex {
            Some(id) => {
                let vp_painter = ui.painter_at(rect);
                vp_painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                if !mv.cursor_locked {
                    let project = |p: [f32; 3]| mv.camera.project(p, size).map(|q| Pos2::new(rect.min.x + q[0], rect.min.y + q[1]));
                    let markers = &self.theme.markers;
                    let tcols = &self.theme.colors;
                    let col_accent = crate::app::extras::col3(tcols.accent);
                    let col_warn = crate::app::extras::col3(tcols.warning);
                    let col_ok = crate::app::extras::col3(tcols.success);
                    let painter = &vp_painter;
                    let cull_rect = rect.expand(64.0);

                    // Rapier collision / clip debug wireframe overlay
                    if mv.editor.show_collision_debug || mv.clip_overlay != ClipOverlay::Off {
                        if let Some(world) = mv.collision_cache.as_ref() {
                            let overlay_col = match mv.clip_overlay {
                                ClipOverlay::PlayerClip => col_ok,
                                ClipOverlay::BulletClip => col_warn,
                                ClipOverlay::Mantle => col_accent,
                                ClipOverlay::Triggers => crate::app::extras::col3(tcols.error),
                                ClipOverlay::Off | ClipOverlay::All => col_accent,
                            };
                            let stroke = egui::Stroke::new(1.0, overlay_col.gamma_multiply(0.5));
                            for &(a, b) in world.debug_wireframe_lines().iter().take(4800) {
                                if let (Some(pa), Some(pb)) = (project(a.into()), project(b.into())) {
                                    if (pa.x < cull_rect.min.x && pb.x < cull_rect.min.x)
                                        || (pa.x > cull_rect.max.x && pb.x > cull_rect.max.x)
                                        || (pa.y < cull_rect.min.y && pb.y < cull_rect.min.y)
                                        || (pa.y > cull_rect.max.y && pb.y > cull_rect.max.y)
                                    {
                                        continue;
                                    }
                                    painter.line_segment([pa, pb], stroke);
                                }
                            }
                        }
                    }

                    // Gametype spawn & objective overlay markers
                    if mv.gametype_filter != GametypeFilter::Off
                        && let Some(doc) = mv.doc.as_ref()
                    {
                        for e in &doc.source().entities {
                            let cls = e.get("classname").unwrap_or("");
                            if !mv.gametype_filter.matches_classname(cls) {
                                continue;
                            }
                            if let Some(pos) = crate::zone::spatial::parse_origin(e)
                                && let Some(p2) = project(pos.into())
                            {
                                let col = if cls.contains("axis") || cls.contains("red") {
                                    crate::app::extras::col3(tcols.error)
                                } else if cls.contains("allies") || cls.contains("blue") {
                                    col_accent
                                } else {
                                    col_ok
                                };
                                painter.circle_filled(p2, 5.0, col);
                                painter.circle_stroke(p2, 7.0, egui::Stroke::new(1.2, col));
                            }
                        }
                    }

                    // Live target <-> targetname wiring lines for selected entity
                    if let (Some(Object::Entity(ent_idx)), Some(doc)) = (mv.selection, mv.doc.as_ref()) {
                        let source = doc.source();
                        let wiring = mv
                            .wiring_cache
                            .get_or_insert_with(|| crate::zone::spatial::TargetWiring::build(&source.entities));
                        if let Some(src_pos) = source.entities.get(ent_idx).and_then(crate::zone::spatial::parse_origin) {
                            if let Some(ps) = project(src_pos.into()) {
                                if let Some(outs) = wiring.outgoing.get(&ent_idx) {
                                    let stroke = egui::Stroke::new(2.0, col_warn);
                                    for &dst in outs {
                                        if let Some(dp) = source.entities.get(dst).and_then(crate::zone::spatial::parse_origin) {
                                            if let Some(pd) = project(dp.into()) {
                                                painter.line_segment([ps, pd], stroke);
                                                painter.circle_filled(pd, 4.0, col_warn);
                                            }
                                        }
                                    }
                                }
                                if let Some(incs) = wiring.incoming.get(&ent_idx) {
                                    let stroke = egui::Stroke::new(1.5, col_accent);
                                    for &src in incs {
                                        if let Some(sp) = source.entities.get(src).and_then(crate::zone::spatial::parse_origin) {
                                            if let Some(p_in) = project(sp.into()) {
                                                painter.line_segment([p_in, ps], stroke);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // AI NavGraph links & active A* shortest path overlay
                    if mv.editor.volume_filters.show_pathnodes {
                        if let Some(doc) = mv.doc.as_ref() {
                            if mv.editor.nav_summary.is_some() {
                                let g = mv.nav_cache.get_or_insert_with(|| {
                                    crate::zone::spatial::NavGraph::from_entities(&doc.source().entities, 256.0)
                                });
                                let edge_stroke = egui::Stroke::new(1.0, col_ok.gamma_multiply(0.45));
                                for (u, node) in g.nodes.iter().enumerate() {
                                    let Some(pu) = project(node.origin.into()) else { continue };
                                    for &(v, _) in &node.neighbors {
                                        if v > u {
                                            if let Some(pv) = project(g.nodes[v].origin.into()) {
                                                painter.line_segment([pu, pv], edge_stroke);
                                            }
                                        }
                                    }
                                }
                                if g.nodes.len() >= 2 {
                                    let s = mv.editor.nav_start.unwrap_or(0).min(g.nodes.len() - 1);
                                    let e = mv.editor.nav_goal.unwrap_or(g.nodes.len() - 1).min(g.nodes.len() - 1);
                                    if let Some((path, _)) = g.a_star(s, e) {
                                        let path_stroke = egui::Stroke::new(3.0, col_ok);
                                        for w in path.windows(2) {
                                            if let (Some(pa), Some(pb)) = (project(g.nodes[w[0]].origin.into()), project(g.nodes[w[1]].origin.into())) {
                                                painter.line_segment([pa, pb], path_stroke);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Kinematic TriggerPreview live mover markers
                    if !mv.editor.trigger_preview.targets.is_empty() {
                        let pv = &mv.editor.trigger_preview;
                        for tgt in &pv.targets {
                            let cur = pv.current_origin(tgt);
                            if let (Some(pb), Some(pc)) = (project(tgt.base_origin.into()), project(cur.into())) {
                                painter.line_segment([pb, pc], egui::Stroke::new(2.0, col_warn));
                                painter.circle_filled(pc, 6.0, col_warn);
                            }
                        }
                    }

                    // Spatial audio emitter markers
                    if mv.editor.audio_preview.enabled {
                        let cam_pos = mv.camera.eye();
                        for em in &mv.editor.audio_preview.emitters {
                            if let Some(p) = project(em.origin.into()) {
                                let gain = em.attenuation(cam_pos, mv.editor.audio_preview.falloff);
                                painter.circle_stroke(p, 5.0 + gain * 6.0, egui::Stroke::new(1.5, col_accent.gamma_multiply(0.25 + gain * 0.75)));
                            }
                        }
                    }

                    // Shared 3D orientation triad gizmo & subtle render stats badge.
                    viewer::draw_orientation_triad(painter, rect, &mv.camera, markers);
                    if let Some(v) = &mv.viewer {
                        let stats = format!(
                            "{} · {:.1} ms · {} draws",
                            v.active_backend().label(),
                            v.last_render_ms(),
                            v.last_draw_calls()
                        );
                        let galley = painter.layout_no_wrap(stats, egui::FontId::monospace(10.0), crate::app::extras::col(tcols.weak_text));
                        let at = Pos2::new(rect.left() + 8.0, rect.top() + 8.0);
                        let bg = crate::app::extras::col(tcols.panel_fill).gamma_multiply(0.78);
                        painter.rect_filled(Rect::from_min_size(at - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0)), 4.0, bg);
                        painter.galley(at, galley, crate::app::extras::col(tcols.weak_text));
                    }

                    if let Some(selection) = mv.selection {
                        if let Some((lo, hi)) = mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), selection, &mv.chrome)) {
                            object_outline(&vp_painter, lo, hi, &project, crate::app::extras::rgb(markers.selection), 1.5);
                        }
                    }
                    // what a click would select, outlined while the pointer is over it (hidden during a drag)
                    if mv.drag.is_none() {
                        if let Some(hover) = mv.hover_object.filter(|h| Some(*h) != mv.selection) {
                            if let Some((lo, hi)) = mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), hover, &mv.chrome)) {
                                object_outline(&vp_painter, lo, hi, &project, crate::app::extras::rgb(markers.hover), 1.0);
                            }
                        }
                    }
                    if let Some((_, start, axes)) = mv.gizmo(rect, size) {
                        let colors = [crate::app::extras::rgb(markers.gizmo_x), crate::app::extras::rgb(markers.gizmo_y), crate::app::extras::rgb(markers.gizmo_z)];
                        for (axis, handle) in axes.iter().enumerate() {
                            let Some(handle) = handle else { continue };
                            vp_painter.line_segment([start, handle.end], egui::Stroke::new(3.0, colors[axis]));
                            vp_painter.circle_filled(handle.end, 5.0, colors[axis]);
                        }
                    }
                }
                if let (true, Some(text)) = (mv.show_lights, highlight.and_then(|i| mv.marker_info.get(i))) {
                    let galley = vp_painter.layout_no_wrap(text.clone(), egui::FontId::monospace(12.0), Color32::WHITE);
                    let at = rect.left_bottom() + egui::vec2(8.0, -8.0 - galley.size().y);
                    vp_painter.rect_filled(Rect::from_min_size(at - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0)), 3.0, Color32::from_black_alpha(190));
                    vp_painter.galley(at, galley, Color32::WHITE);
                }
                if mv.cursor_locked {
                    let c = rect.center();
                    let p = &vp_painter;
                    let bg = egui::Stroke::new(3.0, Color32::from_black_alpha(160));
                    let fg = egui::Stroke::new(1.5, Color32::from_white_alpha(220));
                    for stroke in [bg, fg] {
                        p.line_segment([c - egui::vec2(7.0, 0.0), c + egui::vec2(7.0, 0.0)], stroke);
                        p.line_segment([c - egui::vec2(0.0, 7.0), c + egui::vec2(0.0, 7.0)], stroke);
                    }
                    let hud = format!("FPS Fly · {:.0} u/s · WASD move · Space/E up · Ctrl/Q down · Shift fast · Wheel speed · Esc unlock", mv.fly_speed);
                    let galley = p.layout_no_wrap(hud, egui::FontId::proportional(12.0), Color32::WHITE);
                    let at = Pos2::new(c.x - galley.size().x * 0.5, rect.top() + 8.0);
                    p.rect_filled(Rect::from_min_size(at - egui::vec2(8.0, 3.0), galley.size() + egui::vec2(16.0, 6.0)), 4.0, Color32::from_black_alpha(175));
                    p.galley(at, galley, Color32::WHITE);
                }
            }
            None => {
                let colors = &self.theme.colors;
                ui.painter().rect_filled(rect, 0.0, crate::app::extras::rgb(self.theme.markers.viewport_bg));
                let (msg, col) = if mv.viewer.is_none() {
                    ("The GPU renderer is not available", crate::app::extras::col(colors.error))
                } else if mv.rx.is_some() {
                    ("Loading map…", crate::app::extras::col(colors.weak_text))
                } else if let Some(err) = mv.last_error.as_deref() {
                    (err, crate::app::extras::col(colors.error))
                } else {
                    ("Select a map zone on the left to view it in 3D.", crate::app::extras::col(colors.weak_text))
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    msg,
                    egui::FontId::proportional(15.0),
                    col,
                );
            }
        }
    }
}

/// The 12 edges of an axis-aligned box in `EDGES` index order: corner bit 0 = x, 1 = y, 2 = z.
const EDGES: [(usize, usize); 12] = [(0, 1), (1, 3), (3, 2), (2, 0), (4, 5), (5, 7), (7, 6), (6, 4), (0, 4), (1, 5), (2, 6), (3, 7)];

/// Draws the outline of a world-space box through the viewport's projection.
fn object_outline(painter: &egui::Painter, lo: [f64; 3], hi: [f64; 3], project: &impl Fn([f32; 3]) -> Option<Pos2>, color: Color32, width: f32) {
    let corners: [[f32; 3]; 8] = std::array::from_fn(|i| {
        let pick = |k: usize| if i & (1 << k) == 0 { lo[k] } else { hi[k] } as f32;
        [pick(0), pick(1), pick(2)]
    });
    let points: Vec<Option<Pos2>> = corners.iter().map(|c| project(*c)).collect();
    for (a, b) in EDGES {
        if let (Some(x), Some(y)) = (points[a], points[b]) {
            painter.line_segment([x, y], egui::Stroke::new(width, color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::mapsrc::{Brush, Entity, MapSource, NO_ID};

    #[test]
    fn a_ray_through_a_triangle_hits_it() {
        let a = [-1.0, -1.0, 10.0];
        let b = [1.0, -1.0, 10.0];
        let c = [0.0, 1.0, 10.0];
        let t = ray_triangle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], a, b, c).expect("straight through the middle");
        assert!((t - 10.0).abs() < 1e-4, "distance {t}");
        assert!(ray_triangle([5.0, 5.0, 0.0], [0.0, 0.0, 1.0], a, b, c).is_none(), "outside the triangle");
        assert!(ray_triangle([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], a, b, c).is_none(), "pointing away");
    }

    #[test]
    fn the_nearer_gizmo_handle_wins() {
        let start = Pos2::new(10.0, 10.0);
        let axes = [
            Some(AxisHandle { end: Pos2::new(110.0, 10.0), screen: egui::vec2(100.0, 0.0), len: 100.0 }),
            Some(AxisHandle { end: Pos2::new(10.0, 110.0), screen: egui::vec2(0.0, 100.0), len: 100.0 }),
            None,
        ];
        assert_eq!(axis_hit(start, &axes, Pos2::new(105.0, 13.0)), Some(0));
        assert_eq!(axis_hit(start, &axes, Pos2::new(13.0, 105.0)), Some(1));
        assert_eq!(axis_hit(start, &axes, Pos2::new(60.0, 60.0)), None, "away from both");
    }

    #[test]
    fn rotation_turns_the_axis_rows() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let quarter = std::f64::consts::FRAC_PI_2;
        let around_z = rotate_rows(2, quarter, identity);
        // x -> y, y -> -x
        assert!((around_z[0][0]).abs() < 1e-9 && (around_z[0][1] - 1.0).abs() < 1e-9);
        assert!((around_z[1][0] + 1.0).abs() < 1e-9 && (around_z[1][1]).abs() < 1e-9);
        assert!((around_z[2][2] - 1.0).abs() < 1e-9);
        let back = rotate_rows(2, -quarter, around_z);
        for r in 0..3 {
            for c in 0..3 {
                assert!((back[r][c] - identity[r][c]).abs() < 1e-9, "row {r} col {c}: {}", back[r][c]);
            }
        }
    }

    #[test]
    fn a_gizmo_drag_projects_and_snaps() {
        let screen = egui::vec2(100.0, 0.0);
        assert!((gizmo_amount(screen, 100.0, egui::vec2(50.0, 0.0), 0.0) - 50.0).abs() < 1e-6);
        assert!((gizmo_amount(screen, 100.0, egui::vec2(50.0, 40.0), 0.0) - 50.0).abs() < 1e-6, "only the axis component counts");
        assert!((gizmo_amount(screen, 100.0, egui::vec2(250.0, 0.0), 16.0) - 256.0).abs() < 1e-6, "snapped to the grid");
        assert_eq!(gizmo_amount(egui::Vec2::ZERO, 100.0, egui::vec2(50.0, 0.0), 16.0), 0.0);
        assert!((gizmo_amount(screen, 100.0, egui::vec2(-20.0, 0.0), 16.0) + 16.0).abs() < 1e-6, "backwards");
    }

    #[test]
    fn selection_specs_address_existing_objects() {
        let side = |n: [f64; 3], d: f64| crate::zone::mapsrc::Side { normal: n, dist: d, material: "x".into() };
        let brush = Brush { sides: vec![side([-1.0, 0.0, 0.0], 0.0), side([1.0, 0.0, 0.0], 64.0), side([0.0, -1.0, 0.0], 0.0), side([0.0, 1.0, 0.0], 64.0), side([0.0, 0.0, -1.0], 0.0), side([0.0, 0.0, 1.0], 64.0)], contents: 1, id: NO_ID };
        let source = MapSource {
            entities: vec![Entity { keys: vec![("classname".into(), "script_origin".into()), ("origin".into(), "1 2 3".into())] }],
            world: vec![brush.clone()],
            submodels: vec![(1, vec![brush])],
            models: vec![crate::zone::mapsrc::StaticModel { name: "x".into(), origin: [0.0; 3], axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], angles: [0.0; 3], scale: 1.0 }],
            ..Default::default()
        };
        assert_eq!(selection_from_spec("static:0", Some(&source)), Some(Object::Static(0)));
        assert_eq!(selection_from_spec("entity:0", Some(&source)), Some(Object::Entity(0)));
        assert_eq!(selection_from_spec("brush:0:0", Some(&source)), Some(Object::Brush { model: 0, brush: 0 }));
        assert_eq!(selection_from_spec("brush:1:0", Some(&source)), Some(Object::Brush { model: 1, brush: 0 }));
        assert_eq!(selection_from_spec("static:9", Some(&source)), None);
        assert_eq!(selection_from_spec("brush:1:4", Some(&source)), None);
        assert_eq!(selection_from_spec("nonsense", Some(&source)), None);
    }

    #[test]
    fn ray_aabb_hits_and_misses_cleanly() {
        let lo = [10.0, -5.0, -5.0];
        let hi = [20.0, 5.0, 5.0];
        // Ray along +X from origin hits near face at t = 10.
        let t = ray_aabb([0.0, 0.0, 0.0], [1.0, f32::INFINITY, f32::INFINITY], lo, hi);
        assert!((t.unwrap() - 10.0).abs() < 1e-4);
        // Ray pointing away misses.
        assert!(ray_aabb([0.0, 0.0, 0.0], [-1.0, f32::INFINITY, f32::INFINITY], lo, hi).is_none());
        // Ray offset in Y misses.
        assert!(ray_aabb([0.0, 50.0, 0.0], [1.0, f32::INFINITY, f32::INFINITY], lo, hi).is_none());
    }
}
