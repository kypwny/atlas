//! The "Models" tab: list of streamed models on the left, the 3D view in the
//! middle, surface details on the right.

use crate::imgexport::{ImageFormat, NormalFix, TexturePackMode};
use crate::model::Model;
use crate::modelindex::{MaterialState, ModelIndex, SurfaceTextures};
use crate::modelsource::{self, ModelCatalog};
use crate::modeltex::{self, TexImage};
use crate::source::Catalog;
use crate::zone::iw_assets::ExtractedModel;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use crate::viewer::{self, Camera, Cull, Shading, Viewer};
use eframe::egui::{self, Color32, Pos2, Rect, Sense};
use eframe::egui_wgpu::RenderState;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

type Loaded = (u64, Result<Model, String>);

/// A preview model's geometry, skeleton, skin weights and materials.
pub struct PreviewLoad {
    pub model: Model,
    pub skel: crate::modelindex::Skeleton,
    pub weights: Vec<Vec<Vec<(u32, f32)>>>,
    pub tex: Vec<SurfaceTextures>,
    pub states: Vec<Option<MaterialState>>,
    pub env: Vec<Option<[f32; 4]>>,
}

/// A model the animation preview can show: its skeleton's bone names (lower case) say which animations drive it.
pub struct PreviewModel {
    pub name: String,
    /// Streamed geometry file name (empty for a zone model).
    pub file: String,
    /// Index into the scanned zone models, for a model that lives in a zone.
    pub zone: Option<usize>,
    pub bones: std::collections::HashSet<String>,
}

#[derive(Clone, PartialEq)]
enum TexState {
    Loading,
    Ready,
    Failed(String),
}

enum ZoneModelScanMsg {
    Batch(Vec<ExtractedModel>),
    Done(Result<usize, String>),
}

pub struct ModelTab {
    catalog: Option<Arc<ModelCatalog>>,
    applied: Option<(crate::settings::ListPrefs, usize, usize)>,
    visible: Vec<usize>,
    selected: Option<usize>,
    model: Option<Arc<Model>>,
    surface_visible: Vec<bool>,
    uploaded: bool,
    loading: bool,
    error: Option<String>,
    generation: u64,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    camera: Camera,
    shading: Shading,
    cull: Cull,
    wire: bool,
    viewer: Option<Viewer>,
    /// The theme colours the viewer draws with (set by the app when the theme changes).
    chrome: viewer::RenderChrome,
    /// The theme's UI colours, for labels and legends.
    colors: crate::theme::ThemeColors,
    /// The search and sort of the list (persisted as the Models tab's preferences).
    pub list: crate::settings::ListPrefs,
    /// A Ctrl+F request to focus the search box, taken by the list.
    pub focus_search: bool,
    /// The theme's icon glyphs.
    icons: crate::theme::IconMap,
    ctx: Option<egui::Context>,
    index: Option<Arc<ModelIndex>>,
    /// How the mouse moves the camera (set from the settings every frame).
    pub camera_style: viewer::CameraStyle,
    /// Preferred 3D rendering backend (synced with `Settings::renderer`).
    pub renderer: crate::render_scene::RenderBackend,
    index_status: String,
    index_jobs: usize,
    index_progress: Arc<(std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize)>,
    root: Option<std::path::PathBuf>,
    zones: crate::zone::export::ZoneSurvey,
    zones_rx: Option<Receiver<(u64, crate::zone::export::ZoneSurvey)>>,
    catalog_rx: Option<Receiver<(u64, Option<Arc<ModelCatalog>>)>>,
    export_options: crate::export::Options,
    export_message: Option<(bool, String)>,
    export_anims: String,
    export_rx: Option<std::sync::mpsc::Receiver<(bool, String)>>,
    index_tx: Sender<(u64, bool, Result<ModelIndex, String>)>,
    index_rx: Receiver<(u64, bool, Result<ModelIndex, String>)>,
    images: Option<Arc<Catalog>>,
    surface_tex: Vec<SurfaceTextures>,
    use_normal: bool,
    use_spec: bool,
    surface_states: Vec<Option<MaterialState>>,
    surface_env: Vec<Option<[f32; 4]>>,
    tex_state: HashMap<String, TexState>,
    tex_tx: Sender<(String, Result<TexImage, String>)>,
    tex_rx: Receiver<(String, Result<TexImage, String>)>,
    zone_models: Vec<ExtractedModel>,
    zone_selected: Option<usize>,
    zone_models_rx: Option<(u64, Receiver<ZoneModelScanMsg>)>,
    zone_models_progress: Arc<(AtomicUsize, AtomicUsize)>,
    jobs: Option<crate::app::jobs::JobBoard>,
}

impl Default for ModelTab {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelTab {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (index_tx, index_rx) = channel();
        let (tex_tx, tex_rx) = channel();
        Self {
            catalog: None,
            applied: None,
            visible: Vec::new(),
            selected: None,
            model: None,
            surface_visible: Vec::new(),
            uploaded: false,
            loading: false,
            error: None,
            generation: 0,
            tx,
            rx,
            camera: Camera::default(),
            shading: Shading::Textured,
            cull: Cull::Material,
            wire: false,
            viewer: None,
            chrome: viewer::RenderChrome::default(),
            colors: Default::default(),
            list: Default::default(),
            focus_search: false,
            icons: Default::default(),
            ctx: None,
            index: None,
            camera_style: Default::default(),
            renderer: Default::default(),
            index_status: String::new(),
            index_jobs: 0,
            index_progress: Arc::new(Default::default()),
            root: None,
            zones: Default::default(),
            zones_rx: None,
            catalog_rx: None,
            export_options: crate::export::Options::default(),
            export_message: None,
            export_anims: String::new(),
            export_rx: None,
            index_tx,
            index_rx,
            images: None,
            surface_tex: Vec::new(),
            use_normal: true,
            use_spec: true,
            surface_states: Vec::new(),
            surface_env: Vec::new(),
            tex_state: HashMap::new(),
            tex_tx,
            tex_rx,
            zone_models: Vec::new(),
            zone_selected: None,
            zone_models_rx: None,
            zone_models_progress: Arc::new(Default::default()),
            jobs: None,
        }
    }

    pub(crate) fn set_jobs(&mut self, jobs: crate::app::jobs::JobBoard) {
        self.jobs = Some(jobs);
    }

    pub fn set_root(&mut self, root: &Path) {
        self.root = Some(root.to_path_buf());
        self.zones = Default::default();
        self.catalog = None;
        self.generation += 1;
        let scan_gen = self.generation;
        let scan_root = root.to_path_buf();
        let (ztx, zrx) = channel();
        let (ctx_z, ctx_m) = (self.ctx.clone(), self.ctx.clone());
        let (mtx, mrx) = channel();
        self.zones_rx = Some(zrx);
        self.catalog_rx = Some(mrx);
        let survey_root = scan_root.clone();
        let cat_job = self.jobs.as_ref().map(|j| j.start("Scanning models"));
        std::thread::spawn(move || {
            let _job = cat_job;
            let cat = modelsource::scan(modelsource::discover(&scan_root));
            let out = if cat.providers.is_empty() { None } else { Some(Arc::new(cat)) };
            let _ = mtx.send((scan_gen, out));
            if let Some(ctx) = ctx_m {
                ctx.request_repaint();
            }
        });
        let z_job = self.jobs.as_ref().map(|j| j.start("Surveying model zones"));
        std::thread::spawn(move || {
            let _job = z_job;
            let survey = crate::zone::export::survey(&survey_root);
            let _ = ztx.send((scan_gen, survey));
            if let Some(ctx) = ctx_z {
                ctx.request_repaint();
            }
        });
        self.applied = None;
        self.visible.clear();
        self.selected = None;
        self.model = None;
        self.error = None;
        self.uploaded = false;
        self.loading = false;
        self.surface_tex.clear();
        self.tex_state.clear();
        self.zone_models.clear();
        self.zone_selected = None;
        self.zone_models_rx = None;
        self.index = None;
        self.index_jobs = 0;
        self.index_status.clear();
        for candidate in [
            crate::config::env_var_os("INDEX").map(std::path::PathBuf::from),
            Some(root.join("atlas-model-index.tsv")),
            Some(root.join("codol-assets-model-index.tsv")),
        ]
        .into_iter()
        .flatten()
        {
            if candidate.is_file() {
                self.load_index(candidate);
                return;
            }
        }
        // Per-root cached CoDOL model export (isolated by canonical root hash; never leaks across games).
        if crate::export::weapon::detect_game_kind(root) == Some(crate::export::weapon::GameKind::CoDol)
            && let Some(cpath) = crate::zone_cache::cache_file("zone-models", root)
            && cpath.is_file()
        {
            self.load_cached_index(cpath);
            return;
        }
        self.index_status = "No model index loaded: models are shown without textures.".into();
    }

    /// Loads the per-root `ModelExportCache` (`zone-models-<hash>.bin`) on a background thread.
    fn load_cached_index(&mut self, cache_path: std::path::PathBuf) {
        self.index_jobs += 1;
        self.index_status = "Loading cached model index…".into();
        let scan_gen = self.generation;
        let (tx, ctx) = (self.index_tx.clone(), self.ctx.clone());
        let job = self.jobs.as_ref().map(|j| j.start("Loading cached model index"));
        std::thread::spawn(move || {
            let _job = job;
            let cache = crate::zone_cache::ModelExportCache::load(&cache_path);
            let res = if cache.zones.is_empty() {
                Err("cached model index is empty".into())
            } else {
                Ok(ModelIndex::parse(&cache.to_index_text()))
            };
            let _ = tx.send((scan_gen, true, res));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Loads an explicit TSV model index (see the `modelindex` module) on a background thread.
    pub fn load_index(&mut self, path: std::path::PathBuf) {
        self.index_jobs += 1;
        self.index_status = format!("Reading {} ...", path.display());
        let scan_gen = self.generation;
        let (tx, ctx) = (self.index_tx.clone(), self.ctx.clone());
        let job = self.jobs.as_ref().map(|j| j.start("Loading model index"));
        std::thread::spawn(move || {
            let _job = job;
            let _ = tx.send((scan_gen, true, ModelIndex::load(&path).map_err(|e| format!("{e:#}"))));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Builds the CoDOL model index by replaying the game's zones in parallel, caches it per-root in
    /// `zone-models-<hash>.bin`, and loads it.
    pub fn build_index(&mut self) {
        let Some(root) = self.root.clone() else { return };
        self.index_jobs += 1;
        self.index_progress.0.store(0, std::sync::atomic::Ordering::Relaxed);
        self.index_progress.1.store(0, std::sync::atomic::Ordering::Relaxed);
        self.index_status = "Reading the game's zones ...".into();
        let scan_gen = self.generation;
        let (tx, ctx, progress) = (self.index_tx.clone(), self.ctx.clone(), Arc::clone(&self.index_progress));
        let job = self.jobs.as_ref().map(|j| {
            let h = j.start("Building model index");
            h.bind_atomics(Arc::clone(&progress));
            h
        });
        std::thread::spawn(move || {
            let _job = job;
            let tx_p = tx.clone();
            let ctx_p = ctx.clone();
            let result = crate::zone::export::build_index_with(&root, &progress, &|partial_text| {
                let _ = tx_p.send((scan_gen, false, Ok(ModelIndex::parse(&partial_text))));
                if let Some(ctx) = &ctx_p {
                    ctx.request_repaint();
                }
            })
            .map_err(|e| format!("{e:#}"))
            .map(|text| ModelIndex::parse(&text));
            let _ = tx.send((scan_gen, true, result));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// The catalogue of model files, when the game folder has any.
    pub fn catalog(&self) -> Option<Arc<ModelCatalog>> {
        self.catalog.clone()
    }

    /// The model index, when one is loaded.
    pub fn index(&self) -> Option<Arc<ModelIndex>> {
        self.index.clone()
    }

    /// Models the animation preview can pose: streamed models the model index knows a skeleton for whose geometry file
    /// (first LOD) is in the catalogue, and scanned zone models that carry bones.
    pub fn preview_models(&self) -> Vec<PreviewModel> {
        let mut out = Vec::new();
        if let (Some(index), Some(cat)) = (&self.index, &self.catalog) {
            let files: HashMap<String, &str> = cat.entries.iter().map(|e| (e.name.to_ascii_lowercase(), e.name.as_str())).collect();
            for m in &index.models {
                let (Some(sk), Some(file)) = (m.skeleton.as_ref(), m.lods.first().and_then(|l| l.file.as_ref())) else { continue };
                let Some(file) = files.get(&file.to_ascii_lowercase()) else { continue };
                out.push(PreviewModel { name: m.name.clone(), file: (*file).to_string(), zone: None, bones: sk.names.iter().map(|n| n.to_ascii_lowercase()).collect() });
            }
        }
        for (i, m) in self.zone_models.iter().enumerate() {
            if !m.bones.is_empty() {
                out.push(PreviewModel { name: m.name.clone(), file: String::new(), zone: Some(i), bones: m.bones.iter().map(|b| b.name.to_ascii_lowercase()).collect() });
            }
        }
        out
    }

    /// Changes whenever the set `preview_models` returns does.
    pub fn preview_key(&self) -> usize {
        let idx_ptr = self.index.as_ref().map_or(0, |i| Arc::as_ptr(i) as usize);
        let cat_ptr = self.catalog.as_ref().map_or(0, |c| (Arc::as_ptr(c) as usize).rotate_left(17));
        let zm_sig = self.zone_models.len().wrapping_mul(0x9E37_79B9) ^ (self.zone_models.as_ptr() as usize).rotate_left(7);
        idx_ptr ^ cat_ptr ^ zm_sig
    }

    /// True while the initial folder catalog or zone survey is still running.
    pub fn is_surveying(&self) -> bool {
        self.zones_rx.is_some() || self.catalog_rx.is_some()
    }

    /// True when this game stores models inside zones and supports zone-model scanning (including rescan).
    pub fn supports_zone_model_scan(&self) -> bool {
        self.catalog.is_none()
            && self.root.as_deref().and_then(crate::export::weapon::detect_game_kind).is_some_and(|k| k != crate::export::weapon::GameKind::CoDol)
    }

    /// True when the game's models live in its zones and have not been scanned yet.
    pub fn can_scan_zone_models(&self) -> bool {
        self.supports_zone_model_scan() && self.zone_models.is_empty() && self.zone_models_rx.is_none()
    }

    pub fn zone_scan_running(&self) -> bool {
        self.zone_models_rx.is_some()
    }

    pub fn zone_scan_progress(&self) -> (usize, usize) {
        (self.zone_models_progress.0.load(Ordering::Relaxed), self.zone_models_progress.1.load(Ordering::Relaxed))
    }

    /// Starts reading the zone models (see the Models tab's "Scan zone models").
    pub fn start_zone_scan(&mut self) {
        self.scan_zone_models();
    }

    /// True when this game supports building/rebuilding a CoDOL-style model index from zones.
    pub fn supports_model_index(&self) -> bool {
        self.root.is_some()
            && (self.catalog.is_some()
                || self.root.as_deref().and_then(crate::export::weapon::detect_game_kind) == Some(crate::export::weapon::GameKind::CoDol))
    }

    pub fn can_build_index(&self) -> bool {
        self.index.is_none() && self.index_jobs == 0 && self.supports_model_index() && self.zones.total > 0
    }

    pub fn index_building(&self) -> bool {
        self.index_jobs > 0
    }

    pub fn index_build_progress(&self) -> (usize, usize) {
        (self.index_progress.0.load(Ordering::Relaxed), self.index_progress.1.load(Ordering::Relaxed))
    }

    /// Loads a preview model's geometry, skeleton, skin weights and materials.
    pub fn load_preview(&self, cand: &PreviewModel) -> Result<PreviewLoad, String> {
        if let Some(zi) = cand.zone {
            let em = self.zone_models.get(zi).ok_or("zone model not found")?;
            let (model, tex, states) = em.to_viewer_model(0);
            let parts = em.lods.first().map(|l| l.parts.as_slice()).unwrap_or(&[]);
            let weights = parts.iter().map(|p| p.weights.clone()).collect();
            let skel = crate::modelindex::Skeleton {
                names: em.bones.iter().map(|b| b.name.clone()).collect(),
                parents: em.bones.iter().map(|b| b.parent).collect(),
                local: em.bones.iter().map(|b| (b.local.1, b.local.0)).collect(),
                global: em.bones.iter().map(|b| (b.global.1, b.global.0)).collect(),
            };
            let env = vec![None; model.surfaces.len()];
            return Ok(PreviewLoad { model, skel, weights, tex, states, env });
        }
        let (Some(index), Some(cat)) = (&self.index, &self.catalog) else { return Err("no model index loaded".into()) };
        let file = cand.file.as_str();
        let skel = index.find_file(file).and_then(|(m, _)| m.skeleton.clone()).ok_or("the model index has no skeleton for this model")?;
        let e = cat.entries.iter().find(|e| e.name.eq_ignore_ascii_case(file)).ok_or("model file not found")?;
        let bytes = cat.providers[e.provider].read(&e.key).map_err(|e| format!("{e:#}"))?;
        let model = Model::parse(&bytes).map_err(|e| format!("{e:#}"))?;
        let (tex, states, env) = self.surface_looks(file, model.surfaces.len());
        let weights = model.skin_weights();
        Ok(PreviewLoad { model, skel, weights, tex, states, env })
    }
    /// The image catalogue textures are read from, when one is set.
    pub fn images(&self) -> Option<Arc<Catalog>> {
        self.images.clone()
    }

    /// Textures, render states and environment parameters of each surface of a streamed file, per the model index.
    #[allow(clippy::type_complexity)]
    pub fn surface_looks(&self, file: &str, surfaces: usize) -> (Vec<SurfaceTextures>, Vec<Option<MaterialState>>, Vec<Option<[f32; 4]>>) {
        match &self.index {
            Some(i) => (i.surface_textures(file, surfaces), i.surface_states(file, surfaces), i.surface_env(file, surfaces)),
            None => (vec![SurfaceTextures::default(); surfaces], vec![None; surfaces], vec![None; surfaces]),
        }
    }
    pub fn set_images(&mut self, images: Option<Arc<Catalog>>) {
        self.images = images;
        self.tex_state.clear();
        self.request_textures();
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.index_jobs > 0 || self.tex_state.values().any(|s| *s == TexState::Loading)
    }

    /// Starts decoding every image the current model needs that is not on the GPU yet.
    fn request_textures(&mut self) {
        let Some(viewer) = self.viewer.as_ref() else { return };
        let images = self.images.clone();
        let ifs_store = self.root.as_deref().and_then(crate::ifs::IfsStore::shared);
        if images.is_none() && ifs_store.is_none() {
            return;
        }
        let mut wanted: Vec<String> = self
            .surface_tex
            .iter()
            .flat_map(|t| [&t.color, &t.normal, &t.spec])
            .flatten()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        wanted.sort();
        wanted.dedup();
        wanted.retain(|k| !self.tex_state.contains_key(k) && !viewer.has_texture(k));
        if wanted.is_empty() {
            return;
        }
        if let Some(ifs) = &ifs_store {
            wanted.sort_by_key(|k| {
                let clean = k.strip_prefix(',').unwrap_or(k);
                ifs.resolve_image(clean).map_or(usize::MAX, |(a, _)| a)
            });
        }
        for key in &wanted {
            self.tex_state.insert(key.clone(), TexState::Loading);
        }
        let (tx, ctx) = (self.tex_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            for key in wanted {
                let r = modeltex::load_image_or_ifs(images.as_deref(), ifs_store.as_deref(), &key)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send((key, r));
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            }
        });
    }

    pub fn has_model(&self) -> bool {
        self.model.is_some()
    }

    /// Test hook: view options as `key=value,...` (shading, cull, wire, yaw, pitch).
    pub fn apply_options(&mut self, spec: &str) {
        for kv in spec.split(',') {
            let Some((k, v)) = kv.split_once('=') else { continue };
            match k {
                "shading" => {
                    self.shading = match v {
                        "normals" => Shading::Normals,
                        "uv" => Shading::UvChecker,
                        "uvcolor" => Shading::UvColor,
                        "color" => Shading::VertexColor,
                        "surfaces" => Shading::Surfaces,
                        _ => Shading::Lit,
                    }
                }
                "cull" => {
                    self.cull = match v {
                        "none" => Cull::None,
                        "front" => Cull::Front,
                        "back" => Cull::Back,
                        _ => Cull::Material,
                    }
                }
                "wire" => self.wire = v == "1",
                "normal" => self.use_normal = v != "0",
                "spec" => self.use_spec = v != "0",
                "yaw" => self.camera.yaw = v.parse::<f32>().unwrap_or(0.0).to_radians(),
                "pitch" => self.camera.pitch = v.parse::<f32>().unwrap_or(0.0).to_radians(),
                _ => {}
            }
        }
    }

    pub fn select_by_name(&mut self, name: &str) -> bool {
        if let Some(cat) = self.catalog.clone()
            && let Some(i) = cat.entries.iter().position(|e| e.name.eq_ignore_ascii_case(name))
        {
            self.select(i);
            return true;
        }
        if let Some(i) = self
            .zone_models
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(name))
            .or_else(|| self.zone_models.iter().position(|m| m.name.to_ascii_lowercase().contains(&name.to_ascii_lowercase())))
        {
            self.select_zone_model(i);
            return true;
        }
        false
    }

    fn scan_zone_models(&mut self) {
        let Some(root) = self.root.clone() else { return };
        if self.zone_models_rx.is_some() {
            return;
        }
        let progress = Arc::clone(&self.zone_models_progress);
        progress.0.store(0, Ordering::Relaxed);
        progress.1.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let scan_gen = self.generation;
        self.zone_models_rx = Some((scan_gen, rx));
        self.zone_models.clear();
        self.zone_selected = None;
        self.applied = None;
        let job = self.jobs.as_ref().map(|j| {
            let h = j.start("Loading zone models");
            h.bind_atomics(Arc::clone(&progress));
            h
        });
        std::thread::spawn(move || {
            let _job = job;
            let tx_b = tx.clone();
            let ctx_b = ctx.clone();
            let res = crate::export::weapon::collect_zone_models_with(&root, Some(&progress), &|batch| {
                let _ = tx_b.send(ZoneModelScanMsg::Batch(batch));
                if let Some(c) = &ctx_b {
                    c.request_repaint();
                }
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(ZoneModelScanMsg::Done(res));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
    }

    fn select_zone_model(&mut self, idx: usize) {
        let Some(em) = self.zone_models.get(idx).cloned() else { return };
        self.zone_selected = Some(idx);
        self.selected = None;
        self.error = None;
        let (m, tex, states) = em.to_viewer_model(0);
        if let Some((lo, hi)) = m.bounds() {
            self.camera.fit(lo, hi);
        }
        self.surface_visible = vec![true; m.surfaces.len()];
        self.surface_tex = tex;
        self.surface_states = states;
        self.surface_env = vec![None; m.surfaces.len()];
        self.model = Some(Arc::new(m));
        self.uploaded = false;
        self.request_textures();
    }

    fn select(&mut self, entry: usize) {
        let Some(cat) = self.catalog.clone() else { return };
        self.selected = Some(entry);
        self.generation += 1;
        self.loading = true;
        self.error = None;
        let generation = self.generation;
        let e = &cat.entries[entry];
        let (provider, key) = (Arc::clone(&cat.providers[e.provider]), e.key.clone());
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = provider.read(&key).and_then(|b| Model::parse(&b)).map_err(|e| format!("{e:#}"));
            let _ = tx.send((generation, result));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Collects finished background work (index, zone scan, textures) when this tab is not the one on screen.
    pub fn poll_background(&mut self, ctx: &egui::Context) {
        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }
        self.poll();
    }

    fn poll(&mut self) {
        if (self.zone_models_rx.is_some() || self.index_jobs > 0)
            && let Some(ctx) = &self.ctx
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if let Some((scan_gen, rx)) = &self.zone_models_rx {
            let scan_gen = *scan_gen;
            let mut finished = false;
            let mut msgs = Vec::new();
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
            for msg in msgs {
                match msg {
                    ZoneModelScanMsg::Batch(batch) => {
                        if scan_gen == self.generation {
                            self.zone_models.extend(batch);
                            self.index_status = format!("Zone models: {} loaded (scanning…)", self.zone_models.len());
                            self.applied = None;
                        }
                    }
                    ZoneModelScanMsg::Done(r) => {
                        finished = true;
                        if scan_gen == self.generation {
                            match r {
                                Ok(_) => {
                                    let sel_name = self.zone_selected.and_then(|i| self.zone_models.get(i)).map(|m| m.name.clone());
                                    self.zone_models.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                                    self.index_status = format!("Zone models: {} models loaded", self.zone_models.len());
                                    self.zone_selected = sel_name.and_then(|n| self.zone_models.iter().position(|m| m.name == n));
                                    self.applied = None;
                                }
                                Err(e) => self.error = Some(e),
                            }
                        }
                    }
                }
            }
            if finished {
                self.zone_models_rx = None;
            }
        }
        if let Some(rx) = &self.zones_rx {
            match rx.try_recv() {
                Ok((survey_gen, survey)) => {
                    if survey_gen == self.generation {
                        self.zones = survey;
                    }
                    self.zones_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.zones_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.catalog_rx {
            match rx.try_recv() {
                Ok((scan_gen, cat)) => {
                    if scan_gen == self.generation {
                        self.catalog = cat;
                        self.applied = None;
                    }
                    self.catalog_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.catalog_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        loop {
            match self.index_rx.try_recv() {
                Ok((scan_gen, is_final, r)) => {
                    if scan_gen == self.generation {
                        if is_final {
                            self.index_jobs = self.index_jobs.saturating_sub(1);
                        }
                        match r {
                            Ok(idx) => {
                                self.index_status = if is_final {
                                    format!("Model index: {} models, {} materials from {} zones", idx.models.len(), idx.material_count(), idx.zones)
                                } else {
                                    format!("Preloaded {} common models ({} zones)…", idx.models.len(), idx.zones)
                                };
                                self.index = Some(Arc::new(idx));
                                self.resolve_surface_images();
                            }
                            Err(e) => self.index_status = format!("Model index failed to load: {e}"),
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.index_jobs = 0;
                    break;
                }
            }
        }
        while let Ok((name, r)) = self.tex_rx.try_recv() {
            match r {
                Ok(img) => {
                    if let Some(v) = &mut self.viewer {
                        v.upload_texture(&name, &img);
                    }
                    self.tex_state.insert(name, TexState::Ready);
                }
                Err(e) => {
                    self.tex_state.insert(name, TexState::Failed(e));
                }
            }
        }
        while let Ok((generation, result)) = self.rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.loading = false;
            match result {
                Ok(m) => {
                    if let Some((lo, hi)) = m.bounds() {
                        self.camera.fit(lo, hi);
                    }
                    self.surface_visible = vec![true; m.surfaces.len()];
                    self.model = Some(Arc::new(m));
                    self.uploaded = false;
                    self.resolve_surface_images();
                }
                Err(e) => {
                    self.model = None;
                    self.error = Some(e);
                    self.uploaded = false;
                }
            }
        }
    }

    /// Looks up the colour image of every surface of the selected file in the index.
    fn resolve_surface_images(&mut self) {
        let (Some(cat), Some(sel), Some(model)) = (self.catalog.clone(), self.selected, self.model.clone()) else { return };
        let file = &cat.entries[sel].name;
        self.surface_tex = match &self.index {
            Some(idx) => idx.surface_textures(file, model.surfaces.len()),
            None => vec![SurfaceTextures::default(); model.surfaces.len()],
        };
        self.surface_env = match &self.index {
            Some(idx) => idx.surface_env(file, model.surfaces.len()),
            None => vec![None; model.surfaces.len()],
        };
        self.surface_states = match &self.index {
            Some(idx) => idx.surface_states(file, model.surfaces.len()),
            None => vec![None; model.surfaces.len()],
        };
        self.uploaded = false;
        self.request_textures();
    }

    fn refilter(&mut self) {
        let key = (self.list.clone(), self.catalog.as_ref().map_or(0, |c| c.entries.len()), self.zone_models.len());
        if self.applied.as_ref() == Some(&key) {
            return;
        }
        let prefs = self.list.clone();
        let sort = prefs.sort;
        if let Some(cat) = self.catalog.clone() {
            let visible = crate::app::assetlist::visible(
                cat.entries.len(),
                |i| cat.entries[i].name.as_str(),
                |i| match sort {
                    crate::settings::SortKey::Size => crate::app::assetlist::SortVal::Bytes(cat.entries[i].size),
                    crate::settings::SortKey::Format => crate::app::assetlist::SortVal::Format(0),
                    crate::settings::SortKey::Rows => crate::app::assetlist::SortVal::Rows(0),
                    crate::settings::SortKey::Name => crate::app::assetlist::SortVal::Name(cat.entries[i].name.to_lowercase()),
                },
                &prefs,
            );
            self.visible = visible;
        } else {
            let visible = crate::app::assetlist::visible(
                self.zone_models.len(),
                |i| self.zone_models[i].name.as_str(),
                |i| match sort {
                    crate::settings::SortKey::Rows => {
                        let m = &self.zone_models[i];
                        crate::app::assetlist::SortVal::Rows(m.lods.first().map_or(0, |l| l.parts.iter().map(|p| p.faces.len() as u64).sum()))
                    }
                    crate::settings::SortKey::Size | crate::settings::SortKey::Format => crate::app::assetlist::SortVal::Bytes(0),
                    crate::settings::SortKey::Name => crate::app::assetlist::SortVal::Name(self.zone_models[i].name.to_lowercase()),
                },
                &prefs,
            );
            self.visible = visible;
        }
        self.applied = Some(key);
    }

    /// Export controls: formats, textures, and the button that writes the selected model with its skeleton and skin weights.
    fn export_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let o = &mut self.export_options;
            ui.checkbox(&mut o.formats.glb, "glTF").on_hover_text("Binary glTF (.glb) with skeleton, skin and embedded textures");
            ui.checkbox(&mut o.formats.obj, "OBJ").on_hover_text("OBJ + MTL, no skeleton");
            ui.checkbox(&mut o.formats.xmodel_export, "XMODEL_EXPORT").on_hover_text("Version 6 text format of the CoD modding tools");
            ui.checkbox(&mut o.formats.xanim_export, "XANIM_EXPORT").on_hover_text("Version 3 text animation format of the CoD modding tools");
            ui.checkbox(&mut o.formats.semodel, "SEModel").on_hover_text("SE-Tools binary model, in centimetres");
            ui.checkbox(&mut o.formats.cast, "Cast").on_hover_text("Cast (.cast) with the skeleton, skin weights, materials and the animations named below: imports into Blender 3.6+ and Maya through dtzxporter's Cast add-on, in centimetres");
            ui.checkbox(&mut o.formats.separate_cast_anims, "separate Cast anims").on_hover_text("Write each animation as its own xanim/<name>.cast instead of bundling into the model .cast");
            ui.checkbox(&mut o.images, "textures");
            ui.checkbox(&mut o.formats.seanim, "SEAnim").on_hover_text("Also write the animations named below as xanim/<name>.seanim, and into the glTF");
        });
        ui.horizontal_wrapped(|ui| {
            let o = &mut self.export_options;
            ui.label("img:");
            egui::ComboBox::from_id_salt("export_img_fmt")
                .selected_text(o.image_format.label())
                .show_ui(ui, |ui| {
                    for (fmt, label) in ImageFormat::ALL {
                        ui.selectable_value(&mut o.image_format, fmt, label);
                    }
                });
            ui.label("normals:");
            egui::ComboBox::from_id_salt("export_norm_fix")
                .selected_text(NormalFix::ALL.iter().find(|(n, _)| *n == o.normal_fix).map_or("", |(_, l)| *l))
                .show_ui(ui, |ui| {
                    for (nf, label) in NormalFix::ALL {
                        ui.selectable_value(&mut o.normal_fix, nf, label);
                    }
                });
            ui.label("pack:");
            egui::ComboBox::from_id_salt("export_tex_pack")
                .selected_text(TexturePackMode::ALL.iter().find(|(p, _)| *p == o.texture_pack).map_or("", |(_, l)| *l))
                .show_ui(ui, |ui| {
                    for (pm, label) in TexturePackMode::ALL {
                        ui.selectable_value(&mut o.texture_pack, pm, label);
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            let o = &mut self.export_options;
            ui.label("units:");
            egui::ComboBox::from_id_salt("export_unit")
                .selected_text(crate::export::Unit::ALL.iter().find(|(u, _)| *u == o.unit).map_or("", |(_, n)| *n))
                .show_ui(ui, |ui| {
                    for (u, name) in crate::export::Unit::ALL {
                        ui.selectable_value(&mut o.unit, u, name);
                    }
                })
                .response
                .on_hover_text("The unit positions are written in. The game works in inches; glTF, OBJ and XMODEL_EXPORT keep them, SEModel and Cast write centimetres, unless you pick one here for all");
            ui.label("× ");
            ui.add(egui::DragValue::new(&mut o.scale).speed(0.01).range(0.0001..=1000.0)).on_hover_text("An extra factor on top of the unit");
            ui.checkbox(&mut o.bake, "bake animations").on_hover_text("Key every frame of each animation (rotations interpolated) instead of the game's sparse keys, for programs that do not interpolate. Applies to SEAnim and Cast");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("animations:");
            ui.add(egui::TextEdit::singleline(&mut self.export_anims).hint_text("names, or prefix* (comma separated)").desired_width(260.0)).on_hover_text("Found by reading the game's zones; leave empty for none");
        });
        ui.horizontal_wrapped(|ui| {
            let any = self.export_options.formats.glb || self.export_options.formats.obj || self.export_options.formats.xmodel_export || self.export_options.formats.xanim_export || self.export_options.formats.semodel || self.export_options.formats.cast || self.export_options.formats.separate_cast_anims;
            let busy = self.export_rx.is_some();
            let ready = self.model.is_some() && (self.selected.is_some() || self.zone_selected.is_some()) && any && !busy;
            if ui.add_enabled(ready, egui::Button::new("Export model...").small()).on_hover_text("Writes xmodel/, xanim/ and images/ folders under the folder you pick").clicked() {
                self.export_selected();
            }
            if let Some((ok, m)) = &self.export_message {
                ui.colored_label(crate::app::extras::col(if *ok { self.colors.success } else { self.colors.error }), m);
            }
        });
    }

    fn export_selected(&mut self) {
        let em = if let (Some(cat), Some(sel), Some(model)) = (self.catalog.clone(), self.selected, self.model.clone()) {
            let file = cat.entries[sel].name.clone();
            crate::export::ExportModel::from_streamed(&model, self.index.as_deref(), &file)
        } else if let Some(zsel) = self.zone_selected {
            let Some(zm) = self.zone_models.get(zsel) else { return };
            zm.to_export_model(0)
        } else {
            return;
        };
        let Some(base) = rfd::FileDialog::new().set_title("Export model (a folder named after the model is created inside)").pick_folder() else { return };
        let dir = crate::export::named_dir(&base, &em.name);
        let (opts, images, root) = (self.export_options.clone(), self.images.clone(), self.root.clone());
        let names: Vec<String> = self.export_anims.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        self.export_message = Some((true, if names.is_empty() { "Exporting ...".into() } else { "Reading the zones for animations, then exporting ...".into() }));
        let job = self.jobs.as_ref().map(|j| j.start(format!("Exporting model: {}", em.name)));
        std::thread::spawn(move || {
            let _job = job;
            let result = (|| -> anyhow::Result<String> {
                let (mut anims, mut notes) = (Vec::new(), String::new());
                if !names.is_empty() {
                    let root = root.ok_or_else(|| anyhow::anyhow!("no game folder"))?;
                    let (found, problems) = crate::export::weapon::find_animations_any(&root, &names)?;
                    notes = format!("; {} animation(s){}", found.len(), if problems.is_empty() { String::new() } else { format!(", {} could not be decoded", problems.len()) });
                    anims = found;
                }
                let (files, missing) = crate::export::export(&em, &dir, images.as_deref(), &opts, &anims)?;
                Ok(format!(
                    "Wrote {} files to {}{}{}{}",
                    files.len(),
                    dir.display(),
                    if em.bones.is_empty() { " (no skeleton in the index: one root bone)" } else { "" },
                    if missing.is_empty() { String::new() } else { format!("; {} image(s) not found", missing.len()) },
                    notes
                ))
            })();
            let _ = tx.send(match result {
                Ok(m) => (true, m),
                Err(e) => (false, format!("{e:#}")),
            });
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
        self.export_rx = Some(rx);
    }

    /// Which fastfile version(s) the game folder's zones are, from their headers.
    fn zone_line(&self, ui: &mut egui::Ui) {
        use crate::zone::fastfile::version_info;
        let z = &self.zones;
        if z.total == 0 {
            ui.weak("Zones: none found in this folder (the model index needs the game's .ff files).");
            return;
        }
        let text = z
            .by_version
            .iter()
            .map(|((f, v), n)| format!("{n} × fastfile v{v} ({})", version_info(*f, *v).build))
            .collect::<Vec<_>>()
            .join(", ");
        let all_readable = !z.by_version.is_empty() && z.by_version.iter().all(|((f, v), _)| version_info(*f, *v).replay);
        let r = ui.label(egui::RichText::new(format!("Zones: {text}")).color(ui.visuals().hyperlink_color));
        r.on_hover_text(format!(
            "From the version field in each .ff header.{}{}",
            if z.unreadable > 0 { format!("
{} file(s) are not fastfiles.", z.unreadable) } else { String::new() },
            if all_readable { "
The model index can read these zones." } else { "
The model index reads CoDOL QA 3.3.3.3 (v423) and 3.19 (v461) zones; others are skipped." }
        ));
    }

    /// The active theme: UI colours and the renderer's chrome (a viewer created later gets them in `ui`).
    pub fn set_theme(&mut self, theme: &crate::theme::Theme) {
        self.chrome = viewer::RenderChrome::from_theme(theme);
        self.colors = theme.colors.clone();
        self.icons = theme.icons.clone();
        if let Some(v) = &mut self.viewer {
            v.set_chrome(&self.chrome);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, state: Option<&RenderState>) {
        self.ctx = Some(ui.ctx().clone());
        self.poll();
        if let Some(rx) = &self.export_rx {
            match rx.try_recv() {
                Ok(m) => {
                    self.export_message = Some(m);
                    self.export_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.export_message = Some((false, "Model export worker ended unexpectedly.".into()));
                    self.export_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        self.refilter();
        if self.viewer.is_none() {
            self.viewer = state.map(Viewer::new);
            if let Some(v) = &mut self.viewer {
                v.set_chrome(&self.chrome);
            }
            self.request_textures();
        }
        if !self.uploaded {
            if let Some(v) = &mut self.viewer {
                v.set_model(self.model.as_deref(), &self.surface_tex, &self.surface_states, &self.surface_env);
                self.uploaded = true;
            }
        }
        egui::Panel::left("model_list").resizable(true).default_size(320.0).show(ui, |ui| crate::app::fixed_panel_ui(ui, |ui| self.list(ui)));
        egui::Panel::right("model_info").resizable(true).default_size(270.0).show(ui, |ui| crate::app::fixed_panel_ui(ui, |ui| self.info(ui)));
        egui::CentralPanel::default().show(ui, |ui| self.view(ui));
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        if let Some(cat) = self.catalog.clone() {
            crate::app::assetlist::controls(
                ui,
                crate::settings::TabId::Models,
                &mut self.list,
                &[crate::settings::SortKey::Name, crate::settings::SortKey::Size],
                &mut self.focus_search,
                &self.icons,
            );
            crate::app::assetlist::count_label(ui, self.visible.len(), cat.entries.len(), "models");
            let many = cat.providers.len() > 1;
            let mut clicked = None;
            crate::app::assetlist::rows(ui, self.visible.len(), |ui, i| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let ei = self.visible[i];
                let e = &cat.entries[ei];
                let text = if many { format!("{}   {} KiB · {}", e.name, e.size.div_ceil(1024), cat.providers[e.provider].label()) } else { format!("{}   {} KiB", e.name, e.size.div_ceil(1024)) };
                if ui.selectable_label(self.selected == Some(ei), text).clicked() {
                    clicked = Some(ei);
                }
            });
            if let Some(ei) = clicked {
                self.select(ei);
            }
            return;
        }

        // Fallback: zone-embedded models for IW3/IW4/IW5/T6
        if self.zone_models.is_empty() {
            ui.add_space(8.0);
            let can_scan = self.root.as_deref().and_then(crate::export::weapon::detect_game_kind).is_some_and(|k| k != crate::export::weapon::GameKind::CoDol);
            if self.zone_models_rx.is_some() {
                let d = self.zone_models_progress.0.load(Ordering::Relaxed);
                let t = self.zone_models_progress.1.load(Ordering::Relaxed);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if t > 0 { format!("Scanning zones {d}/{t}…") } else { "Scanning zones…".into() });
                });
            } else if can_scan {
                ui.label("Models live inside the game's .ff zones.");
                if ui.button("Scan zone models").clicked() {
                    self.scan_zone_models();
                }
            } else {
                ui.label("No `models` folder found. Choose a game folder.");
            }
            return;
        }

        ui.horizontal(|ui| {
            if ui.add_enabled(self.zone_models_rx.is_none(), egui::Button::new("Rescan").small()).clicked() {
                self.scan_zone_models();
            }
            if self.zone_models_rx.is_some() {
                let d = self.zone_models_progress.0.load(Ordering::Relaxed);
                let t = self.zone_models_progress.1.load(Ordering::Relaxed);
                ui.spinner();
                ui.weak(if t > 0 { format!("Scanning zones {d}/{t}…") } else { "Scanning zones…".into() });
            }
        });
        crate::app::assetlist::controls(
            ui,
            crate::settings::TabId::Models,
            &mut self.list,
            &[crate::settings::SortKey::Name, crate::settings::SortKey::Rows],
            &mut self.focus_search,
            &self.icons,
        );
        crate::app::assetlist::count_label(ui, self.visible.len(), self.zone_models.len(), "zone models");
        let mut clicked = None;
        crate::app::assetlist::rows(ui, self.visible.len(), |ui, i| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            let mi = self.visible[i];
            let m = &self.zone_models[mi];
            let tris: usize = m.lods.first().map(|l| l.parts.iter().map(|p| p.faces.len()).sum()).unwrap_or(0);
            let text = format!("{}   {} tris · {}", m.name, tris, m.zone);
            if ui.selectable_label(self.zone_selected == Some(mi), text).clicked() {
                clicked = Some(mi);
            }
        });
        if let Some(mi) = clicked {
            self.select_zone_model(mi);
        }
    }

    fn info(&mut self, ui: &mut egui::Ui) {
        if self.loading {
            ui.weak("loading…");
        }
        if let Some(e) = &self.error {
            ui.colored_label(crate::app::extras::col(self.colors.error), e);
        }
        let Some(m) = self.model.clone() else {
            if !self.loading && self.error.is_none() {
                ui.weak("Select a model.");
            }
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(&m.name).heading()).wrap());
            if ui.button("Copy name").clicked() {
                ui.ctx().copy_text(m.name.clone());
            }
        });
        ui.label(format!("{} surfaces · {} vertices · {} triangles", m.surfaces.len(), m.vertex_count(), m.triangle_count()));
        if let Some((lo, hi)) = m.bounds() {
            ui.weak(format!("size {:.2} × {:.2} × {:.2}", hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]));
        }
        let skinned = m.surfaces.iter().filter(|s| s.blend_counts.iter().any(|&c| c > 0)).count();
        if skinned > 0 {
            ui.weak(format!("{skinned} surface(s) carry bone weights; shown in the pose stored in the file."));
        }
        ui.separator();
        self.zone_line(ui);
        ui.horizontal_wrapped(|ui| {
            if self.index_jobs > 0 {
                let (d, t) = (self.index_progress.0.load(std::sync::atomic::Ordering::Relaxed), self.index_progress.1.load(std::sync::atomic::Ordering::Relaxed));
                if t > 0 {
                    ui.weak(format!("Reading zones {d} / {t} ..."));
                } else {
                    ui.weak(&self.index_status);
                }
            } else {
                ui.weak(&self.index_status);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(self.index_jobs == 0 && self.root.is_some(), egui::Button::new("Build model index").small()).on_hover_text("Reads the game's zones to learn each model's materials and textures (about 15 seconds)").clicked() {
                self.build_index();
            }
            if ui.small_button("Load model index...").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Model index", &["tsv", "txt"]).pick_file() {
                    self.load_index(p);
                }
            }
        });
        self.export_ui(ui);
        ui.horizontal(|ui| {
            if ui.small_button("All").clicked() {
                self.surface_visible.iter_mut().for_each(|v| *v = true);
            }
            if ui.small_button("None").clicked() {
                self.surface_visible.iter_mut().for_each(|v| *v = false);
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, s) in m.surfaces.iter().enumerate() {
                ui.horizontal(|ui| {
                    let t = self.chrome.surface_palette[i % self.chrome.surface_palette.len()];
                    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(r, 2.0, Color32::from_rgb(t[0], t[1], t[2]));
                    if let Some(v) = self.surface_visible.get_mut(i) {
                        ui.checkbox(v, format!("{i}: {} verts, {} tris", s.vertices.len(), s.indices.len() / 3));
                    }
                });
                if let Some(Some(st)) = self.surface_states.get(i) {
                    ui.weak(format!("    {}", st.describe()));
                }
                if let Some(t) = self.surface_tex.get(i) {
                    for (label, name) in [("colour", &t.color), ("normal", &t.normal), ("spec", &t.spec)] {
                        let Some(name) = name else { continue };
                        let state = self.tex_state.get(&name.to_ascii_lowercase());
                        let (mark, color) = match state {
                            Some(TexState::Ready) => ("OK", crate::app::extras::col(self.colors.success)),
                            Some(TexState::Failed(_)) => ("missing", crate::app::extras::col(self.colors.error)),
                            _ => ("...", crate::app::extras::col(self.colors.muted)),
                        };
                        let r = ui.colored_label(color, format!("    {label}: {name}  [{mark}]"));
                        if let Some(TexState::Failed(e)) = state {
                            r.on_hover_text(e);
                        }
                    }
                }
            }
        });
    }

    fn view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            viewer::renderer_dropdown_ui(ui, "model_renderer", &mut self.renderer, self.viewer.as_mut());
            egui::ComboBox::from_id_salt("shading").selected_text(Shading::ALL.iter().find(|(s, _)| *s == self.shading).map_or("", |x| x.1)).show_ui(ui, |ui| {
                for (s, name) in Shading::ALL {
                    ui.selectable_value(&mut self.shading, s, name);
                }
            });
            egui::ComboBox::from_id_salt("cull").selected_text(Cull::ALL.iter().find(|(c, _)| *c == self.cull).map_or("", |x| x.1)).show_ui(ui, |ui| {
                for (c, name) in Cull::ALL {
                    ui.selectable_value(&mut self.cull, c, name);
                }
            });
            ui.checkbox(&mut self.wire, "Wireframe");
            ui.checkbox(&mut self.use_normal, "Normal maps");
            ui.checkbox(&mut self.use_spec, "Specular");
            if ui.button("Reset view").clicked() {
                if let Some((lo, hi)) = self.model.as_ref().and_then(|m| m.bounds()) {
                    self.camera.fit(lo, hi);
                }
            }
            ui.weak(self.camera_style.hint());
        });
        let (resp, size) = viewer::viewport_rect(ui);
        let rect = resp.rect;
        viewer::camera_input(ui, &resp, rect.height(), &mut self.camera, self.camera_style, 1.0);
        if let Some(v) = &mut self.viewer {
            v.set_backend(self.renderer);
            v.set_features(self.use_normal, self.use_spec);
        }
        let tex = match &mut self.viewer {
            Some(v) if self.model.is_some() => v.render(size, &self.camera, self.shading, self.cull, self.wire, &self.surface_visible),
            _ => None,
        };
        match tex {
            Some(id) => {
                ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(rect, 0.0, crate::app::extras::rgb(self.chrome.viewport_bg));
                let msg = if self.viewer.is_none() { "The GPU renderer is not available" } else if self.loading { "loading…" } else { "Select a model on the left" };
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(16.0), crate::app::extras::col(self.colors.muted));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_rejects_stale_index_and_handles_disconnected_zone_scan() {
        let mut mt = ModelTab::new();
        mt.generation = 2;
        mt.index_jobs = 1;
        // Stale completion from generation 1 must be ignored.
        let stale = ModelIndex::parse("zone\told.ff\t423\nmodel\tstale_m\t1\t1\t1\n");
        let _ = mt.index_tx.send((1, true, Ok(stale)));
        // Disconnected zone_models_rx must clear zone_scan_running().
        let (tx, rx) = channel::<ZoneModelScanMsg>();
        drop(tx);
        mt.zone_models_rx = Some((2, rx));
        mt.poll();
        assert!(mt.index.is_none(), "stale generation index must not overwrite current state");
        assert_eq!(mt.index_jobs, 1, "stale generation must not decrement current index_jobs");
        assert!(!mt.zone_scan_running(), "disconnected channel must clear zone_scan_running");

        // Fresh completion for generation 2 must be accepted.
        let fresh = ModelIndex::parse("zone\tnew.ff\t423\nmodel\tfresh_m\t1\t1\t1\n");
        let _ = mt.index_tx.send((2, true, Ok(fresh)));
        mt.poll();
        assert_eq!(mt.index.as_ref().map(|i| i.models.len()), Some(1));
        assert_eq!(mt.index_jobs, 0);
    }

    #[test]
    fn supports_model_index_is_false_for_non_codol_even_with_zones() {
        let mut mt = ModelTab::new();
        mt.root = Some(std::path::PathBuf::from("nonexistent_non_codol_root"));
        mt.zones.total = 42;
        assert!(!mt.supports_model_index());
        assert!(!mt.can_build_index());
    }
}
