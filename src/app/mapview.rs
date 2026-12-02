//! The map view: the world geometry of a zone (CoD4, stock Modern Warfare 2, Modern Warfare 3,
//! Call of Duty Online, Black Ops II or the NX1 build) in the 3D viewer, a surface per material.

use super::App;
use crate::export::t6::ImageStore as T6ImageStore;
use crate::log;
use crate::model::Model;
use crate::modelindex::{MaterialState, SurfaceTextures};
use crate::modeltex::{self, TexImage};
use crate::viewer::{self, Atmosphere, Camera, Cull, LightClass, LightMarker, LightView, Shading, Viewer};
use crate::zone::t6_world::T6Atmosphere;
use crate::zone::mapscene;
use crate::zone::mapsrc::MapSource;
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
/// What the reading thread sends back: the map, and the collision brushes / static models / entities when the zone has them.
pub(super) type MapMessage = (MapResult, Option<MapSource>, Option<mapscene::Layer>);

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

pub(super) struct MapView {
    pub(super) active: bool,
    title: String,
    viewer: Option<Viewer>,
    camera: Camera,
    model: Option<Arc<Model>>,
    names: Vec<String>,
    uploaded: bool,
    shading: Shading,
    cull: Cull,
    wire: bool,
    visible: Vec<bool>,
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
    /// The editor layers appended after the world's surfaces: (name, surface index, triangle count). `visible[index]` switches one.
    layers: Vec<(&'static str, usize, usize)>,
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
                    for (name, idx, _) in &self.layers {
                        if let Some(on) = self.visible.get_mut(*idx) {
                            *on = v == "all" || (v != "none" && v.split('+').any(|t| name.contains(t)));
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

    pub(super) fn release_cursor_lock(&mut self, ctx: &egui::Context) {
        self.set_cursor_locked(ctx, false);
    }
}

impl Default for MapView {
    fn default() -> Self {
        MapView {
            active: false,
            title: String::new(),
            viewer: None,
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
            layers: Vec::new(),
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
fn load_source(path: &std::path::Path, root: &std::path::Path) -> (Option<MapSource>, Option<mapscene::Layer>) {
    let Ok(peek) = fastfile::peek(path) else { return (None, None) };
    if peek.version != fastfile::VERSION_QA && peek.version != fastfile::VERSION_319 {
        return (None, None);
    }
    let Ok(key) = zexport::find_key(root) else { return (None, None) };
    let Ok(zone) = Zone::open_shared(path, &key) else { return (None, None) };
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let terrain = crate::zone::terrain::read(&zone).ok().map(|t| mapscene::terrain_layer(&t));
    (crate::zone::mapsrc::read(&zone, &name).ok(), terrain)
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
        log::log(format!("reading the map of {name}"));
        std::thread::spawn(move || {
            let r = load_map(&path, &root).map_err(|e| format!("{e:#}"));
            let (source, terrain) = if r.is_ok() { load_source(&path, &root) } else { (None, None) };
            let _ = tx.send((r, source, terrain));
            ctx.request_repaint();
        });
    }

    fn poll_mapview(&mut self) {
        let Some(rx) = &self.mapview.rx else { return };
        let Ok((result, source, terrain)) = rx.try_recv() else { return };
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
                if let Some(src) = &source {
                    for layer in mapscene::layers(src).into_iter().chain(terrain) {
                        let triangles = layer.surface.indices.len() / 3;
                        if triangles == 0 {
                            continue;
                        }
                        let on = layer.name.starts_with("entities") && layer.name != "entities: path nodes" || layer.name == "static models";
                        self.mapview.layers.push((layer.name, model.surfaces.len(), triangles));
                        names.push(format!("[{}]", layer.name));
                        visible.push(on);
                        model.surfaces.push(layer.surface);
                    }
                    log::log(format!("map {}: {} collision brushes, {} brush models, {} static models, {} entities", self.mapview.title, src.world.len(), src.submodels.len(), src.models.len(), src.entities.len()));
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
        for chunk in wanted.chunks(per) {
            let (chunk, tx, images, ipaks, iw6s, iw7s, hashes, ctx) = (chunk.to_vec(), tx.clone(), images.clone(), ipaks.clone(), iw6s.clone(), iw7s.clone(), Arc::clone(&hashes), self.ctx.clone());
            std::thread::spawn(move || {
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
                    ctx.request_repaint();
                }
            });
        }
    }

    fn poll_map_textures(&mut self) {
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
        if !self.mapview.uploaded {
            if let Some(v) = &mut self.mapview.viewer {
                v.set_model(self.mapview.model.as_deref(), &self.mapview.surface_tex, &self.mapview.surface_states, &self.mapview.surface_env);
                v.set_lights(self.mapview.markers.clone());
                v.set_atmosphere(if self.mapview.use_sun { self.mapview.atmosphere } else { None });
                v.set_features(self.mapview.use_normal, self.mapview.use_spec);
                self.mapview.uploaded = true;
            }
        }
        let mv = &mut self.mapview;
        ui.horizontal_wrapped(|ui| {
            ui.strong(&mv.title);
            if let Some(m) = &mv.model {
                let triangles: usize = m.surfaces.iter().zip(&mv.visible).filter(|&(_, &on)| on).map(|(s, _)| s.indices.len() / 3).sum();
                let (done, total) = (mv.tex_state.values().filter(|s| matches!(s, Tex::Done)).count(), mv.tex_state.len());
                ui.weak(format!("{} materials, {triangles} tris, {}/{done} ({total}) images", mv.names.len(), mv.tex_ok));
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
            for (name, idx, triangles) in &mv.layers {
                if let Some(on) = mv.visible.get_mut(*idx) {
                    ui.checkbox(on, format!("{name} ({triangles})")).on_hover_text("An editor layer: what the map is made of for an editor, drawn as flat coloured solids and markers.");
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
                mv.viewer = None;
            }
            ui.weak(format!("{} · Click or F: fly · WASD/Space/Ctrl · Esc: unlock", self.settings.camera_style.hint()));
        });
        let ctx = ui.ctx().clone();
        if mv.cursor_locked && (ctx.input(|i| i.key_pressed(egui::Key::Escape)) || !ctx.input(|i| i.focused)) {
            mv.release_cursor_lock(&ctx);
        }
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        if !mv.cursor_locked && (resp.clicked() || (!ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F)))) {
            mv.set_cursor_locked(&ctx, true);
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
        } else {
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
                ui.painter().rect_filled(rect, 0.0, Color32::from_gray(23));
                let msg = if mv.viewer.is_none() { "The GPU renderer is not available" } else if mv.rx.is_some() { "reading the map…" } else { "no map" };
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(16.0), Color32::GRAY);
            }
        }
    }
}
