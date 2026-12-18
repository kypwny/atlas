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
}

impl MapLoaded {
    fn simple((model, names, textures, lights): (Model, Vec<String>, Vec<SurfaceTextures>, MapLights)) -> Self {
        let world_surfaces = names.len();
        Self { model, names, textures, states: Vec::new(), env: Vec::new(), image_hashes: HashMap::new(), ipak_store: None, iw6_store: None, iw7_store: None, lights, t6_atmosphere: None, world_surfaces }
    }

    fn from_iw(d: crate::zone::iw_world::IwMapData) -> Self {
        Self { model: d.model, names: d.names, textures: d.textures, states: Vec::new(), env: Vec::new(), image_hashes: HashMap::new(), ipak_store: None, iw6_store: None, iw7_store: None, lights: d.lights, t6_atmosphere: None, world_surfaces: d.world_surfaces }
    }
}

pub(super) type MapResult = Result<MapLoaded, String>;
/// What the reading thread sends back: the map, and the editable map source or collision layer when the zone has them.
pub(super) type MapMessage = (MapResult, Option<MapEdit>, Option<mapscene::Layer>);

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

/// One editor layer appended to the world model, with the object every run of it belongs to.
pub(super) struct LayerInfo {
    pub(super) name: &'static str,
    /// Surface index in the displayed model.
    pub(super) surface: usize,
    pub(super) triangles: usize,
    parts: Vec<mapscene::Part>,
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
    AddEntity,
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
}

impl MapView {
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
    fn pick(&self, pixel: [f32; 2], size: (u32, u32)) -> Option<Object> {
        let model = self.model.as_ref()?;
        let (origin, dir) = self.camera.ray(pixel, size);
        let (o, d) = (origin.to_array(), dir.to_array());
        let mut best: Option<(f32, Object)> = None;
        for info in &self.layers {
            if info.parts.is_empty() || !self.visible.get(info.surface).copied().unwrap_or(true) {
                continue;
            }
            let Some(surface) = model.surfaces.get(info.surface) else { continue };
            for (triangle, ix) in surface.indices.chunks_exact(3).enumerate() {
                let at = |k: u32| surface.vertices[k as usize].pos;
                let Some(t) = ray_triangle(o, d, at(ix[0]), at(ix[1]), at(ix[2])) else { continue };
                if best.as_ref().is_some_and(|(bt, _)| t >= *bt) {
                    continue;
                }
                if let Some(part) = info.parts.iter().find(|p| p.triangles.contains(&triangle)) {
                    best = Some((t, part.object));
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
        let (surface_index, range) = {
            let Some(info) = self.layers.iter().find(|l| l.name == layer_name) else { return };
            let Some(part) = info.parts.iter().find(|p| p.object == Object::Entity(index)) else { return };
            (info.surface, part.vertices.clone())
        };
        if range.len() != surface.vertices.len() {
            return;
        }
        let Some(model) = self.model.as_mut() else { return };
        let model = std::sync::Arc::make_mut(model);
        let Some(target) = model.surfaces.get_mut(surface_index) else { return };
        target.vertices[range].clone_from_slice(&surface.vertices);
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
        let (surface_index, range) = {
            let Some(info) = self.layers.iter().find(|l| l.name == "static models") else { return };
            let Some(part) = info.parts.iter().find(|p| p.object == Object::Static(index)) else { return };
            (info.surface, part.vertices.clone())
        };
        if range.len() != boxed.vertices.len() {
            return;
        }
        let Some(model) = self.model.as_mut() else { return };
        let model = std::sync::Arc::make_mut(model);
        let Some(surface) = model.surfaces.get_mut(surface_index) else { return };
        surface.vertices[range].clone_from_slice(&boxed.vertices);
        if let Some(viewer) = &mut self.viewer {
            viewer.update_surface(surface_index, surface);
        }
    }

    /// Returns the cached Rapier collision world, building it lazily if invalidated.
    pub(super) fn ensure_collision(&mut self) -> Option<Arc<crate::physics::CollisionWorld>> {
        if let Some(world) = &self.collision_cache {
            return Some(Arc::clone(world));
        }
        let doc = self.doc.as_ref()?;
        let world = Arc::new(doc.collision_world());
        self.collision_cache = Some(Arc::clone(&world));
        Some(world)
    }

    /// Invalidates the cached Rapier collision world after brush/structural edits.
    pub(super) fn invalidate_collision(&mut self) {
        self.collision_cache = None;
    }

    /// Rebuilds the editor layers appended to the world after a structural edit or an undo: the surface count changed, so the
    /// scene is uploaded again on the next frame.
    fn rebuild_layers(&mut self) {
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
            let on = layer.name.starts_with("entities") && layer.name != "entities: path nodes" || layer.name == "static models";
            self.layers.push(LayerInfo { name: layer.name, surface: model.surfaces.len(), triangles, parts: layer.parts });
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
            InspectorAction::AddEntity => {
                let Some(doc) = self.doc.as_mut() else { return };
                doc.checkpoint();
                let at = self.camera.target;
                let source = doc.source_mut();
                source.entities.push(crate::zone::mapsrc::Entity {
                    keys: vec![
                        ("classname".to_string(), "script_origin".to_string()),
                        ("targetname".to_string(), "atlas_entity".to_string()),
                        ("origin".to_string(), fmt3v([at.x as f64, at.y as f64, at.z as f64])),
                    ],
                });
                self.selection = Some(Object::Entity(source.entities.len() - 1));
                self.key_choice = None;
                self.rebuild_layers();
                self.message = Some("entity added".to_string());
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
    use crate::zone::schema_walk::Game as SchemaGame;
    // Future Warfare (NX1, Xbox 360 development build): `NXff0100` / `NXffu100`.
    if std::fs::File::open(path).and_then(|mut f| { use std::io::Read; let mut m = [0u8; 8]; f.read_exact(&mut m)?; Ok(m) }).is_ok_and(|m| m.starts_with(b"NXff")) {
        return crate::zone::iw_world::map_data_of_nx1_file(path)?.context("the zone has no world").map(MapLoaded::from_iw);
    }
    // Black Ops II (TAff0100): load world + placed static models, material states, envMapParms, and IPAK image hashes.
    if std::fs::File::open(path).and_then(|mut f| { use std::io::Read; let mut m = [0u8; 8]; f.read_exact(&mut m)?; Ok(m) }).is_ok_and(|m| m.starts_with(b"TAff")) {
        let (data, report) = crate::zone::t6_world::map_data_of_t6_file(path, true, 0)?;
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
        });
    }
    let peek = fastfile::peek(path)?;
    // Call of Duty 4, World at War, stock Modern Warfare 2, Black Ops 1 and Modern Warfare 3 zones go through the schema walker.
    if !peek.big_endian && peek.family == fastfile::Family::Iw {
        if peek.version == 5 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw3, path)?.context("the zone has no world").map(MapLoaded::from_iw);
        }
        if peek.version == fastfile::VERSION_T4 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::T4, path)?.context("the zone has no world").map(MapLoaded::from_iw);
        }
        if peek.version == stock::VERSION_IW4_PC {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw4, path)?.context("the zone has no world").map(MapLoaded::from_iw);
        }
        if peek.version == fastfile::VERSION_T5 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::T5, path)?.context("the zone has no world").map(MapLoaded::from_iw);
        }
        if peek.version == 1 {
            return crate::zone::iw_world::map_data_of_iw_file(SchemaGame::Iw5, path)?.context("the zone has no world").map(MapLoaded::from_iw);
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
    world::map_of_zone(&zone).context("the zone has no world").map(MapLoaded::simple)
}

/// The editable source of a map (collision brushes, static models, entities) when the zone is a CoDOL QA / 3.19 one.
fn load_source(path: &std::path::Path, root: &std::path::Path, terrain_base: [u8; 3]) -> (Option<MapEdit>, Option<mapscene::Layer>) {
    let Ok(peek) = fastfile::peek(path) else { return (None, None) };
    if peek.version != fastfile::VERSION_QA && peek.version != fastfile::VERSION_319 {
        return (None, None);
    }
    let Ok(key) = zexport::find_key(root) else { return (None, None) };
    let Ok(document) = MapEdit::open(path, &key) else { return (None, None) };
    let terrain = crate::zone::terrain::read(document.zone()).ok().map(|t| mapscene::terrain_layer(&t, terrain_base));
    (Some(document), terrain)
}

impl App {
    /// Reads the map of the zone at `path` in the background and shows it when it is ready.
    pub(super) fn open_map(&mut self, path: PathBuf, name: String) {
        let Some(root) = self.root.clone() else { return };
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        self.mapview.active = true;
        self.mapview.title = name.clone();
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
        log::log(format!("reading the map of {name}"));
        let terrain_base = self.mapview.chrome.terrain_base;
        let job = self.jobs.start(format!("Loading map {name}"));
        job.set_progress(0, 2);
        job.set_detail("world geometry");
        std::thread::spawn(move || {
            let _job = job;
            // A panic in a reader must not leave the view waiting on a channel nobody sends to: deliver it as the result.
            let message = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let r = load_map(&path, &root).map_err(|e| format!("{e:#}"));
                _job.set_progress(1, 2);
                let (source, terrain) = if r.is_ok() {
                    _job.set_detail("editor source & collision");
                    load_source(&path, &root, terrain_base)
                } else {
                    (None, None)
                };
                _job.set_progress(2, 2);
                (r, source, terrain)
            }))
            .unwrap_or_else(|payload| {
                let why = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("no panic message");
                (Err(format!("the map reader crashed: {why}")), None, None)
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
        let (result, document, terrain) = match message {
            Ok(message) => message,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.mapview.rx = None;
                log::log(format!("map {}: the reader thread ended without a result", self.mapview.title));
                self.mapview.title = format!("{}: the map reader stopped", self.mapview.title);
                return;
            }
        };
        self.mapview.rx = None;
        match result {
            Ok(loaded) => {
                let MapLoaded { mut model, mut names, textures, states, env, image_hashes, ipak_store, iw6_store, iw7_store, lights, t6_atmosphere, world_surfaces } = loaded;
                let static_end = names.len();
                let has_states = states.iter().any(|s| s.is_some());
                self.mapview.surface_tex = textures;
                self.mapview.surface_states = states;
                self.mapview.surface_env = env;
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
                            sky_color: [0.14, 0.26, 0.48],
                            fog_color: [0.24, 0.30, 0.38],
                            fog_start: (extent * 0.25).clamp(400.0, 2500.0),
                            fog_dist,
                            fog_opacity: 0.36,
                        }
                    }
                });
                (self.mapview.markers, self.mapview.marker_info) = markers_of(&lights, centre, extent * 0.3);
                self.mapview.lights = lights;
                let mut visible = visible;
                // the editor layers go behind the world's surfaces (after the framing above, which only looks at the world); the point
                // entities and static models start on, the collision solids off (they lie on top of the drawn world)
                if let Some(doc) = &document {
                    let mut source_layers = mapscene::layers(doc.source(), &self.mapview.chrome);
                    if let Some(t) = terrain {
                        source_layers.push(t);
                    }
                    self.mapview.terrain = source_layers.iter().find(|l| l.name == "collision: terrain").cloned();
                    for layer in source_layers {
                        let triangles = layer.surface.indices.len() / 3;
                        if triangles == 0 {
                            continue;
                        }
                        let on = layer.name.starts_with("entities") && layer.name != "entities: path nodes" || layer.name == "static models";
                        self.mapview.layers.push(LayerInfo { name: layer.name, surface: model.surfaces.len(), triangles, parts: layer.parts });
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
                log::log(format!("map {}: {e}", self.mapview.title));
                self.mapview.title = format!("{}: {e}", self.mapview.title);
            }
        }
    }

    /// Decodes the images the map's materials name (worker threads) once the viewer and either the image catalogue or BO2 IPAK store exist.
    fn request_map_textures(&mut self) {
        let Some(tx) = self.mapview.tex_tx.clone() else { return };
        let images = self.catalog.clone();
        let ipaks = self.mapview.ipak_store.clone();
        let iw6s = self.mapview.iw6_store.clone();
        let iw7s = self.mapview.iw7_store.clone();
        if self.mapview.viewer.is_none() || (images.is_none() && ipaks.is_none() && iw6s.is_none() && iw7s.is_none()) {
            return;
        }
        let mut wanted: Vec<String> = self.mapview.surface_tex.iter().flat_map(|t| [&t.color, &t.normal, &t.spec]).flatten().map(|n| n.to_ascii_lowercase()).collect();
        wanted.sort();
        wanted.dedup();
        wanted.retain(|k| !self.mapview.tex_state.contains_key(k));
        if wanted.is_empty() {
            return;
        }
        for k in &wanted {
            self.mapview.tex_state.insert(k.clone(), Tex::Loading);
        }
        let hashes = Arc::clone(&self.mapview.image_hashes);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(4, 8);
        let per = wanted.len().div_ceil(threads).max(1);
        let total_tex = wanted.len();
        let tex_job = Arc::new(self.jobs.start(format!("Decoding map textures ({total_tex})")));
        let tex_done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tex_job.set_progress(0, total_tex);
        for chunk in wanted.chunks(per) {
            let (chunk, tx, images, ipaks, iw6s, iw7s, hashes, ctx, job, done) = (
                chunk.to_vec(),
                tx.clone(),
                images.clone(),
                ipaks.clone(),
                iw6s.clone(),
                iw7s.clone(),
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
                        if let Some(store) = &iw6s {
                            if let Ok(img) = store.tex_image(clean) {
                                return Ok(img);
                            }
                        }
                        if let Some(store) = &iw7s {
                            if let Ok(img) = store.tex_image(clean) {
                                return Ok(img);
                            }
                        }
                        if let Some(cat) = &images {
                            if let Ok(img) = modeltex::load_image(cat, clean) {
                                return Ok(img);
                            }
                        }
                        if let Some(&h) = hashes.get(clean) {
                            if let Some(store) = &ipaks {
                                if let Ok(img) = store.tex_image(h) {
                                    return Ok(img);
                                }
                            }
                            if let Some(cat) = &images {
                                if let Ok(img) = modeltex::load_image(cat, &format!("0x{h:08x}")) {
                                    return Ok(img);
                                }
                            }
                        }
                        anyhow::bail!("image {key:?} not found")
                    })()
                    .map_err(|e| format!("{e:#}"));
                    let _ = tx.send((key, r));
                    let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    _job.set_progress(n, total_tex);
                    ctx.request_repaint();
                }
            });
        }
    }

    pub(super) fn poll_map_textures(&mut self) {
        let Some(rx) = &self.mapview.tex_rx else { return };
        let mut got = Vec::new();
        while let Ok(x) = rx.try_recv() {
            got.push(x);
        }
        for (key, r) in got {
            if let (Ok(img), Some(v)) = (&r, self.mapview.viewer.as_mut()) {
                v.upload_texture(&key, img);
                self.mapview.tex_ok += 1;
            }
            self.mapview.tex_state.insert(key, Tex::Done);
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
        if !self.mapview.uploaded {
            if let Some(v) = &mut self.mapview.viewer {
                v.set_model(self.mapview.model.as_deref(), &self.mapview.surface_tex, &self.mapview.surface_states, &self.mapview.surface_env);
                v.set_lights(self.mapview.markers.clone());
                v.set_atmosphere(if self.mapview.use_sun { self.mapview.atmosphere } else { None });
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
            egui::ComboBox::from_id_salt("map_shading").selected_text(Shading::ALL.iter().find(|(s, _)| *s == mv.shading).map_or("", |x| x.1)).show_ui(ui, |ui| {
                for (s, name) in Shading::ALL {
                    ui.selectable_value(&mut mv.shading, s, name);
                }
            });
            egui::ComboBox::from_id_salt("map_cull").selected_text(match mv.cull {
                Cull::Material => "material culling",
                Cull::None => "no culling",
                Cull::Back => "back faces culled",
                Cull::Front => "front faces culled",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut mv.cull, Cull::Material, "material culling");
                ui.selectable_value(&mut mv.cull, Cull::None, "no culling");
                ui.selectable_value(&mut mv.cull, Cull::Back, "back faces culled");
                ui.selectable_value(&mut mv.cull, Cull::Front, "front faces culled");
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
            let nf = ui.checkbox(&mut mv.use_normal, "Normal").changed();
            let sf = ui.checkbox(&mut mv.use_spec, "Spec").changed();
            if nf || sf {
                if let Some(v) = &mut mv.viewer {
                    v.set_features(mv.use_normal, mv.use_spec);
                }
            }
            ui.checkbox(&mut mv.wire, "Wireframe");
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
            let fly_label = if mv.cursor_locked { "Unlock cursor (Esc)" } else { "Fly (lock cursor)" };
            if ui.selectable_label(mv.cursor_locked, fly_label).on_hover_text("Toggle first-person WASD + mouse-look camera with cursor lock (or click viewport / press F)").clicked() {
                let next = !mv.cursor_locked;
                mv.set_cursor_locked(ui.ctx(), next);
            }
            ui.weak(format!("{:.0} u/s", mv.fly_speed));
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
                mv.viewer = None;
            }
            ui.weak(format!("{} · Click: select · Drag: orbit · F: fly · Esc: clear", self.settings.camera_style.hint()));
        });
        super::mapeditor::tool_palette_strip(mv, ui);
        let ctx = ui.ctx().clone();
        if mv.cursor_locked && (ctx.input(|i| i.key_pressed(egui::Key::Escape)) || !ctx.input(|i| i.focused)) {
            mv.release_cursor_lock(&ctx);
        }
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        if !mv.cursor_locked && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F)) {
            mv.set_cursor_locked(&ctx, true);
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
        if mv.cursor_locked || !ctx.egui_wants_keyboard_input() {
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
                v.set_light_view(view);
                v.render(size, &mv.camera, mv.shading, mv.cull, mv.wire, &mv.visible)
            }
            _ => None,
        };
        match tex {
            Some(id) => {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                if !mv.cursor_locked {
                    let project = |p: [f32; 3]| mv.camera.project(p, size).map(|q| Pos2::new(rect.min.x + q[0], rect.min.y + q[1]));
                    let markers = &self.theme.markers;
                    let painter = ui.painter();

                    // Rapier collision debug wireframe overlay
                    if mv.editor.show_collision_debug {
                        if let Some(world) = mv.collision_cache.as_ref() {
                            let stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(80, 220, 255, 110));
                            for &(a, b) in world.debug_wireframe_lines().iter().take(4800) {
                                if let (Some(pa), Some(pb)) = (project(a.into()), project(b.into())) {
                                    painter.line_segment([pa, pb], stroke);
                                }
                            }
                        }
                    }

                    // Live target <-> targetname wiring lines for selected entity
                    if let (Some(Object::Entity(ent_idx)), Some(doc)) = (mv.selection, mv.doc.as_ref()) {
                        let source = doc.source();
                        let wiring = crate::zone::spatial::TargetWiring::build(&source.entities);
                        if let Some(src_pos) = source.entities.get(ent_idx).and_then(crate::zone::spatial::parse_origin) {
                            if let Some(ps) = project(src_pos.into()) {
                                if let Some(outs) = wiring.outgoing.get(&ent_idx) {
                                    let stroke = egui::Stroke::new(2.0, Color32::from_rgb(255, 200, 60));
                                    for &dst in outs {
                                        if let Some(dp) = source.entities.get(dst).and_then(crate::zone::spatial::parse_origin) {
                                            if let Some(pd) = project(dp.into()) {
                                                painter.line_segment([ps, pd], stroke);
                                                painter.circle_filled(pd, 4.0, Color32::from_rgb(255, 200, 60));
                                            }
                                        }
                                    }
                                }
                                if let Some(incs) = wiring.incoming.get(&ent_idx) {
                                    let stroke = egui::Stroke::new(1.5, Color32::from_rgb(90, 210, 255));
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
                                let g = crate::zone::spatial::NavGraph::from_entities(&doc.source().entities, 256.0);
                                let edge_stroke = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(120, 240, 140, 110));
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
                                        let path_stroke = egui::Stroke::new(3.0, Color32::from_rgb(80, 255, 120));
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
                                painter.line_segment([pb, pc], egui::Stroke::new(2.0, Color32::from_rgb(255, 140, 40)));
                                painter.circle_filled(pc, 6.0, Color32::from_rgb(255, 140, 40));
                            }
                        }
                    }

                    // Spatial audio emitter markers
                    if mv.editor.audio_preview.enabled {
                        let cam_pos = mv.camera.eye();
                        for em in &mv.editor.audio_preview.emitters {
                            if let Some(p) = project(em.origin.into()) {
                                let gain = em.attenuation(cam_pos, mv.editor.audio_preview.falloff);
                                let alpha = (60.0 + gain * 195.0) as u8;
                                painter.circle_stroke(p, 5.0 + gain * 6.0, egui::Stroke::new(1.5, Color32::from_rgba_unmultiplied(120, 180, 255, alpha)));
                            }
                        }
                    }

                    if let Some(selection) = mv.selection {
                        if let Some((lo, hi)) = mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), selection, &mv.chrome)) {
                            object_outline(ui.painter(), lo, hi, &project, crate::app::extras::rgb(markers.selection), 1.5);
                        }
                    }
                    // what a click would select, outlined while the pointer is over it (hidden during a drag)
                    if mv.drag.is_none() {
                        if let Some(hover) = mv.hover_object.filter(|h| Some(*h) != mv.selection) {
                            if let Some((lo, hi)) = mv.doc.as_ref().and_then(|d| mapscene::object_bounds(d.source(), hover, &mv.chrome)) {
                                object_outline(ui.painter(), lo, hi, &project, crate::app::extras::rgb(markers.hover), 1.0);
                            }
                        }
                    }
                    if let Some((_, start, axes)) = mv.gizmo(rect, size) {
                        let painter = ui.painter();
                        let colors = [crate::app::extras::rgb(markers.gizmo_x), crate::app::extras::rgb(markers.gizmo_y), crate::app::extras::rgb(markers.gizmo_z)];
                        for (axis, handle) in axes.iter().enumerate() {
                            let Some(handle) = handle else { continue };
                            painter.line_segment([start, handle.end], egui::Stroke::new(3.0, colors[axis]));
                            painter.circle_filled(handle.end, 5.0, colors[axis]);
                        }
                    }
                }
                if let (true, Some(text)) = (mv.show_lights, highlight.and_then(|i| mv.marker_info.get(i))) {
                    let galley = ui.painter().layout_no_wrap(text.clone(), egui::FontId::monospace(12.0), Color32::WHITE);
                    let at = rect.left_bottom() + egui::vec2(8.0, -8.0 - galley.size().y);
                    ui.painter().rect_filled(Rect::from_min_size(at - egui::vec2(4.0, 2.0), galley.size() + egui::vec2(8.0, 4.0)), 3.0, Color32::from_black_alpha(190));
                    ui.painter().galley(at, galley, Color32::WHITE);
                }
                if mv.cursor_locked {
                    let c = rect.center();
                    let p = ui.painter();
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
                let msg = if mv.viewer.is_none() { "The GPU renderer is not available" } else if mv.rx.is_some() { "reading the map…" } else { "no map" };
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(16.0), crate::app::extras::col(colors.weak_text));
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
}
