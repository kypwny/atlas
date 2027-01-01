//! The image browser window (egui on wgpu, Vulkan by default).

use crate::iwi::{self, Format, Header, Level, MapType};
use crate::iwd;
use crate::iwdtool::IwdTool;
use crate::modeltab::ModelTab;
use crate::{convert, dds};
use crate::source::{self, Catalog, Progress, Provider};
use anyhow::Result;
use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2};
use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, wgpu};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use crate::query::Query;
use crate::settings::{GridBackground, Settings, TabId};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

mod animtab;
pub(crate) mod assetlist;
mod buildtab;
mod datatab;
mod drawer;
pub(crate) mod extras;
mod effecttab;
pub(crate) mod jobs;
mod mapeditor;
mod mapview;
pub use mapview::render_world_headless;
mod materialtab;
mod menubar;
mod palette;
mod projectui;
mod soundtab;
mod weapon_inspector;
mod weapontab;
mod welcome;
mod workflow;

/// Opens the folder holding `path` in the file manager (selecting the file).
pub fn reveal_path(path: &std::path::Path) {
    workflow::reveal(path)
}

/// Runs `f` inside `ui` with its outer rect locked to `ui.max_rect()`, so a resizable `egui::Panel` never shrinks on
/// early returns (loading/empty states) or grows when inner widgets overflow, while still following manual splitter drags.
pub fn fixed_panel_ui<R>(ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let rect = ui.max_rect();
    ui.expand_to_include_rect(rect);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
    child.shrink_clip_rect(rect);
    f(&mut child)
}
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

/// Edge of the thumbnails being made, in pixels (the "thumbnail size" setting).
static THUMB_PX: AtomicU32 = AtomicU32::new(128);

/// Opens the window. Vulkan is requested explicitly (it is the same API on
/// Windows and Linux/Proton); if no Vulkan driver is present we retry with
/// whatever wgpu considers its primary backends.
pub fn run(root: Option<PathBuf>) -> Result<()> {
    let first = launch(root.clone(), true);
    match first {
        Ok(()) => Ok(()),
        Err(e) if std::env::var_os("WGPU_BACKEND").is_none() => {
            eprintln!("Vulkan start-up failed ({e}); retrying with the default backends");
            launch(root, false)
        }
        Err(e) => Err(e),
    }
}

fn launch(root: Option<PathBuf>, vulkan_only: bool) -> Result<()> {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if vulkan_only && std::env::var_os("WGPU_BACKEND").is_none() {
        setup.instance_descriptor.backends = wgpu::Backends::VULKAN;
    }
    let prev_dev_desc = setup.device_descriptor;
    setup.device_descriptor = Arc::new(move |adapter| {
        let mut desc = prev_dev_desc(adapter);
        if adapter.features().contains(wgpu::Features::POLYGON_MODE_LINE) {
            desc.required_features |= wgpu::Features::POLYGON_MODE_LINE;
        }
        desc
    });
    let mut size = [1360.0, 840.0];
    if let Ok(spec) = crate::config::env_var("SIZE") {
        if let Some((w, h)) = spec.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>()) {
                size = [w, h];
            }
        }
    }
    let mut viewport = egui::ViewportBuilder::default().with_inner_size(size).with_title("Atlas - Call of Duty Asset Workbench");
    // the logo (assets/logo) as the window and taskbar icon
    if let Ok(img) = image::load_from_memory(include_bytes!("../assets/logo/icon-256.png")) {
        let rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        viewport = viewport.with_icon(egui::IconData { rgba: rgba.into_raw(), width, height });
    }
    if crate::config::env_var_os("SHOT").is_some() {
        // Test capture: never steal focus or show up on the user's screen.
        viewport = viewport.with_active(false).with_position([-20000.0, -20000.0]).with_taskbar(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() },
        ..Default::default()
    };
    eframe::run_native(
        "Atlas",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, root)) as Box<dyn eframe::App>)),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

// ---------------------------------------------------------------- thumbnails

struct Job {
    entry: usize,
    provider: Arc<dyn Provider>,
    key: String,
    header: Header,
}

#[derive(Default)]
struct QueueState {
    stack: Vec<Job>,
    inflight: HashSet<usize>,
    stop: bool,
}

/// Latest-first work queue; the UI replaces its contents every frame with what
/// is currently visible, so scrolling never leaves stale work behind.
struct JobQueue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

impl JobQueue {
    fn replace(&self, jobs: Vec<Job>) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.stack = jobs.into_iter().filter(|j| !s.inflight.contains(&j.entry)).collect();
        self.cv.notify_all();
    }

    fn pop(&self) -> Option<Job> {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if s.stop {
                return None;
            }
            if let Some(j) = s.stack.pop() {
                s.inflight.insert(j.entry);
                return Some(j);
            }
            s = self.cv.wait(s).unwrap();
        }
    }

    fn finish(&self, entry: usize) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).inflight.remove(&entry);
    }

    fn stop(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).stop = true;
        self.cv.notify_all();
    }

    /// No queued work and nothing being made right now.
    fn idle(&self) -> bool {
        let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.stack.is_empty() && s.inflight.is_empty()
    }
}

struct ThumbResult {
    entry: usize,
    image: Option<ColorImage>,
}

/// Opaque preview of the first face; alpha-only images show their alpha as grey.
fn make_thumb(job: &Job) -> Result<ColorImage> {
    let data = job.provider.read(&job.key)?;
    let h = &job.header;
    let thumb = THUMB_PX.load(Ordering::Relaxed);
    let level = iwi::decode_level(&data, h, iwi::level_for_size(h, thumb))?;
    let mut px = level.faces[0].clone();
    let alpha_only = matches!(h.format(), Some(Format::Alpha | Format::WaveletAlpha));
    for p in px.chunks_exact_mut(4) {
        if alpha_only {
            let a = p[3];
            p[0] = a;
            p[1] = a;
            p[2] = a;
        }
        p[3] = 255;
    }
    let (w, hh) = (level.width, level.height);
    if w.max(hh) > thumb {
        let scale = thumb as f32 / w.max(hh) as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((hh as f32 * scale).round() as u32).max(1);
        let src = image::RgbaImage::from_raw(w, hh, px).ok_or_else(|| anyhow::anyhow!("bad buffer"))?;
        let small = image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle);
        Ok(ColorImage::from_rgba_unmultiplied([nw as usize, nh as usize], small.as_raw()))
    } else {
        Ok(ColorImage::from_rgba_unmultiplied([w as usize, hh as usize], &px))
    }
}

fn spawn_workers(ctx: egui::Context, queue: Arc<JobQueue>, tx: Sender<ThumbResult>) {
    let n = std::thread::available_parallelism().map(|n| n.get().saturating_sub(1)).unwrap_or(2).clamp(2, 8);
    for _ in 0..n {
        let (ctx, queue, tx) = (ctx.clone(), Arc::clone(&queue), tx.clone());
        std::thread::spawn(move || {
            while let Some(job) = queue.pop() {
                let image = make_thumb(&job).ok();
                queue.finish(job.entry);
                if tx.send(ThumbResult { entry: job.entry, image }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }
}

/// Maximum number of decoded image thumbnails kept resident as GPU textures at once.
const MAX_THUMBS: usize = 512;

enum Thumb {
    Ready(TextureHandle),
    Failed,
}

// ------------------------------------------------------------------- filters

#[derive(Clone, PartialEq, Default)]
struct Filters {
    text: String,
    format: Option<Format>,
    map: Option<MapType>,
    provider: Option<usize>,
    alpha: Option<bool>,
    dupes: bool,
    favourites: bool,
}

fn map_name(m: MapType) -> &'static str {
    match m {
        MapType::Tex2D => "2D",
        MapType::Cube => "Cubemap",
        MapType::Volume => "Volume",
        MapType::Tex1D => "1D",
    }
}

// ------------------------------------------------------------------- preview

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Rgb,
    Rgba,
    R,
    G,
    B,
    A,
}

fn apply_mode(rgba: &[u8], mode: Mode) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for p in out.chunks_exact_mut(4) {
        match mode {
            Mode::Rgb => p[3] = 255,
            Mode::Rgba => {}
            Mode::R | Mode::G | Mode::B | Mode::A => {
                let v = p[match mode {
                    Mode::R => 0,
                    Mode::G => 1,
                    Mode::B => 2,
                    _ => 3,
                }];
                p[0] = v;
                p[1] = v;
                p[2] = v;
                p[3] = 255;
            }
        }
    }
    out
}

struct Loaded {
    generation: u64,
    data: Option<Arc<Vec<u8>>>,
    level: Result<Level, String>,
}

struct Preview {
    generation: u64,
    entry: Option<usize>,
    variant: usize,
    data: Option<Arc<Vec<u8>>>,
    level_index: usize,
    face: usize,
    level: Option<Level>,
    error: Option<String>,
    loading: bool,
    mode: Mode,
    texture: Option<TextureHandle>,
    texture_key: (u64, usize, u8),
    zoom: Option<f32>,
    pan: Vec2,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
}

impl Preview {
    fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            generation: 0,
            entry: None,
            variant: 0,
            data: None,
            level_index: 0,
            face: 0,
            level: None,
            error: None,
            loading: false,
            mode: Mode::Rgba,
            texture: None,
            texture_key: (u64::MAX, 0, 0),
            zoom: None,
            pan: Vec2::ZERO,
            tx,
            rx,
        }
    }
}

/// The face index clamped into a level's faces; an empty list keeps zero (the texture is then left alone).
fn clamp_face(face: usize, faces: usize) -> usize {
    face.min(faces.saturating_sub(1))
}

fn mode_id(m: Mode) -> u8 {
    m as u8
}

// ----------------------------------------------------------------------- app

struct ScanState {
    progress: Arc<Progress>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    rx: Receiver<Catalog>,
}

/// Development aid: `ATLAS_SHOT=out.png` (optionally `ATLAS_SELECT=name`)
/// renders the window, saves one frame and exits. Set `ATLAS_SHOT_FRAMES=N`
/// (with optional `ATLAS_SHOT_INTERVAL_MS=MS` and `ATLAS_SHOT_DELAY_MS=MS`) to
/// capture `frame_0000.png`..`frame_{N-1}.png` into the `ATLAS_SHOT` directory.
struct Capture {
    path: PathBuf,
    select: Option<String>,
    started: std::time::Instant,
    ready_since: Option<std::time::Instant>,
    requested: bool,
    models_started: bool,
    frames: usize,
    interval_ms: u64,
    delay_ms: u64,
    timeout_secs: u64,
    captured: usize,
    last_shot: Option<std::time::Instant>,
    orbit_step: Option<f32>,
    in_flight: Arc<std::sync::atomic::AtomicBool>,
}

/// The icon of a tab in the tab bar.
fn tab_icon(tab: TabId) -> crate::theme::Icon {
    match tab {
        TabId::Images => crate::theme::Icon::TabImages,
        TabId::Models => crate::theme::Icon::TabModels,
        TabId::Animations => crate::theme::Icon::TabAnims,
        TabId::Weapons => crate::theme::Icon::TabWeapons,
        TabId::Maps => crate::theme::Icon::TabMaps,
        TabId::Materials => crate::theme::Icon::TabMaterials,
        TabId::Sounds => crate::theme::Icon::TabSounds,
        TabId::Effects => crate::theme::Icon::TabEffects,
        TabId::Data => crate::theme::Icon::TabData,
    }
}

/// Active workspace scope: full game install survey vs single fastfile/IFS session.
#[derive(Clone, Debug, PartialEq, Eq)]
enum OpenScope {
    Game,
    Fastfile { zone: PathBuf, base_root: Option<PathBuf> },
}

/// Walks up at most 5 parents from a `.ff` path to find its owning game install root.
fn infer_game_root(zone: &Path) -> Option<PathBuf> {
    let mut cur = zone.parent()?;
    for _ in 0..5 {
        let looks_like_game = cur.join("c1_keys.bin").is_file()
            || cur.join("main").is_dir()
            || cur.join("IIPS").is_dir()
            || cur.join("zone").is_dir();
        if looks_like_game {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Ok,
    Warn,
    Error,
}

/// A short message shown above the status bar; Ok and Warn expire, errors stay until dismissed.
struct Toast {
    msg: String,
    kind: ToastKind,
    born: std::time::Instant,
}

struct App {
    tab: TabId,
    workspace: crate::settings::SdkWorkspace,
    library_mode: TabId,
    fx_mode: TabId,
    drawer: drawer::DrawerState,
    build_zone: buildtab::BuildZoneState,
    models: ModelTab,
    wgpu_state: Option<eframe::egui_wgpu::RenderState>,
    capture: Option<Capture>,
    root: Option<PathBuf>,
    scan: Option<ScanState>,
    catalog: Option<Arc<Catalog>>,
    status: String,
    filters: Filters,
    applied: Option<(Filters, crate::settings::SortKey, crate::settings::SortDir)>,
    visible: Vec<usize>,
    formats_seen: Vec<Format>,
    selected: Option<usize>,
    thumbs: HashMap<usize, (u64, Thumb)>,
    thumb_tick: u64,
    queue: Arc<JobQueue>,
    thumb_rx: Receiver<ThumbResult>,
    preview: Preview,
    ctx: egui::Context,
    convert: ConvertTool,
    iwd: IwdTool,
    /// IWI versions found in the catalogue: (version, files).
    versions: Vec<(u8, usize)>,
    settings: Settings,
    /// The active theme (built-in or user file) with the INI overrides merged.
    theme: crate::theme::Theme,
    /// Cached `(code, label)` list of built-in + user themes (avoiding per-frame disk I/O in `menu_bar`).
    discovered_themes: Vec<(String, String)>,
    /// The theme's colours for the 3D renderers, rebuilt with the theme.
    render_chrome: crate::viewer::RenderChrome,
    /// What loading the active theme reported; sent to the Log window and shown as a toast.
    theme_warnings: Vec<String>,
    toasts: Vec<Toast>,
    /// The name typed in "Save current look as theme…".
    save_theme_name: String,
    /// A classname being added to the per-class marker overrides.
    marker_class_name: String,
    /// A panel was resized this frame: save when the pointer is released.
    layout_edited: bool,
    /// Thumbnail jobs the grid still needs (for the capture's "everything is drawn" test).
    thumb_pending: usize,
    settings_open: bool,
    help_open: bool,
    /// Images selected with Ctrl/Shift-click (the plain selection is `selected`).
    multi: BTreeSet<usize>,
    /// Where a Shift-click range starts.
    anchor: Option<usize>,
    /// Columns of the grid as last drawn (for the arrow keys).
    last_cols: usize,
    /// Grid scroll state of the last frame: offset and viewport height.
    grid_view: (f32, f32),
    /// A row the keyboard moved to, to scroll into view.
    scroll_to: Option<usize>,
    games_open: bool,
    project_open: bool,
    log_open: bool,
    games: workflow::GamesState,
    project: projectui::ProjectState,
    palette: palette::PaletteState,
    maps: workflow::MapsState,
    data: datatab::DataState,
    sounds: soundtab::SoundState,
    materials: materialtab::MaterialState,
    mapview: mapview::MapView,
    effects: effecttab::EffectState,
    anims: animtab::AnimState,
    weapons: weapontab::WeaponState,
    /// `ATLAS_MAP=<zone file name>`: open that zone's map when the Maps tab has its list (for screenshots).
    pending_map: Option<String>,
    /// The folder the last batch export wrote to.
    batch_dir: Option<PathBuf>,
    focus_search: bool,
    /// `ATLAS_UI=demo`: select a few images once the catalogue is there (for screenshots).
    ui_demo: bool,
    save_search_name: String,
    batch_message: Option<String>,
    batch_rx: Option<Receiver<(String, Vec<(String, bool)>)>>,
    /// What the last exports did to each image, by name: written (true) or failed (false).
    image_marks: HashMap<String, bool>,
    /// Whether Atlas opened a full game folder or a single fastfile/IFS zone.
    scope: OpenScope,
    /// App-wide background job tracker feeding the footer status bar.
    jobs: jobs::JobBoard,
    /// Cheat-gated loopback Live Link client (`r1xo` / `IW4x` / `iw3xo` / `T6`).
    livelink: crate::livelink::LiveLinkClient,
}

fn config_file() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("root.txt"))
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, root: Option<PathBuf>) -> Self {
        let (thumb_tx, thumb_rx) = channel();
        let queue = Arc::new(JobQueue { state: Mutex::new(QueueState::default()), cv: Condvar::new() });
        spawn_workers(cc.egui_ctx.clone(), Arc::clone(&queue), thumb_tx.clone());
        let capture = crate::config::env_var_os("SHOT").map(|p| Capture {
            path: PathBuf::from(p),
            select: crate::config::env_var("SELECT").ok(),
            started: std::time::Instant::now(),
            ready_since: None,
            requested: false,
            models_started: false,
            frames: crate::config::env_var("SHOT_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1),
            interval_ms: crate::config::env_var("SHOT_INTERVAL_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(83),
            delay_ms: crate::config::env_var("SHOT_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(800),
            timeout_secs: crate::config::env_var("SHOT_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60),
            captured: 0,
            last_shot: None,
            orbit_step: crate::config::env_var("SHOT_ORBIT_STEP").ok().and_then(|v| v.parse().ok()),
            in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let jobs = jobs::JobBoard::new(cc.egui_ctx.clone());
        let mut models = ModelTab::new();
        models.set_jobs(jobs.clone());
        let mut app = Self {
            tab: TabId::Images,
            workspace: crate::settings::SdkWorkspace::Library,
            library_mode: TabId::Images,
            fx_mode: TabId::Effects,
            drawer: drawer::DrawerState::default(),
            build_zone: buildtab::BuildZoneState::default(),
            models,
            wgpu_state: cc.wgpu_render_state.clone(),
            capture,
            root: None,
            scan: None,
            catalog: None,
            status: "Choose the game folder (the one containing main, hires or an images folder).".into(),
            filters: Filters::default(),
            applied: None,
            visible: Vec::new(),
            formats_seen: Vec::new(),
            selected: None,
            thumbs: HashMap::new(),
            thumb_tick: 0,
            queue,
            thumb_rx,
            preview: Preview::new(),
            ctx: cc.egui_ctx.clone(),
            convert: ConvertTool::default(),
            iwd: IwdTool::default(),
            versions: Vec::new(),
            settings: Settings::default(),
            theme: Default::default(),
            discovered_themes: Self::discover_theme_choices(),
            render_chrome: Default::default(),
            theme_warnings: Vec::new(),
            toasts: Vec::new(),
            save_theme_name: String::new(),
            marker_class_name: String::new(),
            layout_edited: false,
            thumb_pending: 0,
            settings_open: false,
            help_open: false,
            multi: BTreeSet::new(),
            anchor: None,
            last_cols: 1,
            grid_view: (0.0, 600.0),
            scroll_to: None,
            games_open: false,
            project_open: false,
            log_open: false,
            games: Default::default(),
            project: Default::default(),
            palette: Default::default(),
            maps: Default::default(),
            data: Default::default(),
            sounds: Default::default(),
            materials: Default::default(),
            mapview: Default::default(),
            effects: Default::default(),
            anims: Default::default(),
            weapons: Default::default(),
            pending_map: crate::config::env_var("MAP").ok(),
            batch_dir: None,
            focus_search: false,
            ui_demo: false,
            save_search_name: String::new(),
            batch_message: None,
            batch_rx: None,
            image_marks: HashMap::new(),
            scope: OpenScope::Game,
            jobs,
            livelink: crate::livelink::LiveLinkClient::default(),
        };
        // settings: a test capture uses the defaults (and `ATLAS_UI` can ask for a look), the user's own run reads the file
        if app.capture.is_none() {
            // Keep metadata caches and extracted CoDOL .ff scratch within budget asynchronously.
            std::thread::spawn(|| {
                let _ = crate::zone_cache::enforce_all_budgets();
            });
            if let Some(p) = crate::settings::config_path() {
                app.settings = Settings::load(&p);
            }
            app.games.load_cache();
        }
        if let Ok(r) = crate::config::env_var("RENDERER")
            && let Some(backend) = crate::render_scene::RenderBackend::from_code(&r)
        {
            app.settings.renderer = backend;
        }
        // the last tab, then the TAB hook (for screenshots), then ATLAS_UI below
        app.set_active_tab(app.settings.last_tab);
        // a capture uses the defaults, but ATLAS_THEME can still name a built-in or a file in the themes folder
        if app.capture.is_some() {
            if let Ok(name) = crate::config::env_var("THEME") {
                app.settings.theme = name;
            }
            if let Ok(scale) = crate::config::env_var("SCALE") {
                if let Ok(scale) = scale.parse::<f32>() {
                    app.settings.ui_scale = scale.clamp(crate::settings::SCALE_RANGE.0, crate::settings::SCALE_RANGE.1);
                }
            }
        }
        if let Ok(t) = crate::config::env_var("TAB") {
            if let Some(tab) = TabId::from_code(&t) {
                app.set_active_tab(tab);
            } else if let Some(ws) = crate::settings::SdkWorkspace::from_code(&t) {
                app.switch_workspace(ws);
            }
        }
        if let Ok(ui) = crate::config::env_var("UI") {
            for part in ui.split(',') {
                match part {
                    "light" => app.settings.theme = "light".into(),
                    "settings" => app.settings_open = true,
                    "help" => app.help_open = true,
                    "big" => app.settings.thumb = 192,
                    "checker" => app.settings.grid_bg = GridBackground::Checker,
                    "green" => {
                        app.settings.accent = crate::settings::ACCENTS[1].0;
                        app.settings.accent_override = true;
                    }
                    "demo" => app.ui_demo = true,
                    "games" => app.games_open = true,
                    "project" | "build" => app.workspace = crate::settings::SdkWorkspace::BuildZone,
                    "log" | "drawer" => app.drawer.open_tab(drawer::DrawerTab::OutputLog),
                    "problems" => app.drawer.open_tab(drawer::DrawerTab::Problems),
                    "diff" => app.drawer.open_tab(drawer::DrawerTab::ZoneDiff),
                    _ => {
                        if let Some(tab) = TabId::from_code(part) {
                            app.set_active_tab(tab);
                        } else if let Some(ws) = crate::settings::SdkWorkspace::from_code(part) {
                            app.switch_workspace(ws);
                        }
                    }
                }
            }
        }
        THUMB_PX.store(app.settings.thumb, Ordering::Relaxed);
        // the icon font is a fallback of both families, so a glyph renders inline in any label
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("atlas-icons".to_owned(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/atlas-icons.ttf"))));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("atlas-icons".to_owned());
        }
        cc.egui_ctx.set_fonts(fonts);
        app.refresh_theme();
        // Development aid: open the Pack IWD window with a folder already added (for screenshots).
        if let Some(dir) = crate::config::env_var_os("PACK").map(PathBuf::from) {
            if let Ok(e) = iwd::add_dir(&dir, &iwd::AddOptions::default()) {
                app.iwd.add(e);
            }
        }
        // Start in a blank workspace by default; open a project or game folder only when explicitly requested.
        if let Some(r) = root {
            if (r.is_file() && r.file_name().is_some_and(|n| n.eq_ignore_ascii_case(crate::project::PROJECT_FILE)))
                || (r.is_dir() && r.join(crate::project::PROJECT_FILE).is_file())
            {
                app.open_project(&r);
                app.workspace = crate::settings::SdkWorkspace::BuildZone;
            } else if r.is_file() && r.extension().is_some_and(|e| e.eq_ignore_ascii_case("ff")) {
                app.open_fastfile(r);
            } else if r.is_dir() {
                app.open_root(r);
            }
        }
        app
    }

    fn open_root(&mut self, root: PathBuf) {
        if let Some(prev) = self.scan.take() {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        crate::zone::clear_zone_cache();
        self.scope = OpenScope::Game;
        crate::log::log(format!("opening {}", root.display()));
        self.settings.add_recent(&root);
        self.save_settings();
        if let Some(f) = config_file() {
            if let Some(dir) = f.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(f, root.to_string_lossy().as_bytes());
        }
        self.models.set_root(&root);
        self.models.set_images(None);
        self.anims.reset();
        self.weapons.reset();
        self.materials.reset();
        self.thumbs.clear();
        self.selected = None;
        self.catalog = None;
        self.applied = None;
        self.visible.clear();
        self.preview = Preview::new();
        self.queue.replace(Vec::new());
        let progress = Arc::new(Progress::default());
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = channel();
        let p = Arc::clone(&progress);
        let c = Arc::clone(&cancel);
        let ctx = self.ctx.clone();
        let scan_root = root.clone();
        let job = self.jobs.start(format!("Scanning {}", root.display()));
        std::thread::spawn(move || {
            let _job = job;
            let providers = source::discover(&scan_root);
            let cat = source::scan_cancellable_cached(&scan_root, providers, &p, &c);
            if !c.load(Ordering::Relaxed) {
                let _ = crate::zone_cache::enforce_budget(crate::zone_cache::DEFAULT_MAX_CACHE_BYTES);
                let _ = tx.send(cat);
            }
            ctx.request_repaint();
        });
        self.status = format!("Scanning {} …", root.display());
        self.root = Some(root);
        self.scan = Some(ScanState { progress, cancel, rx });
    }

    /// Opens a single `.ff` fastfile immediately without scanning the full game install.
    /// External dependencies (textures, companion zones, keys) are resolved lazily against
    /// the inferred base install root (if found) or offline from the zone alone.
    fn open_fastfile(&mut self, zone: PathBuf) {
        let name = zone
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| zone.display().to_string());
        let base_root = infer_game_root(&zone);
        let root = base_root
            .clone()
            .or_else(|| zone.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| zone.clone());
        crate::log::log(format!(
            "opening fastfile {} (fastfile mode; base root: {})",
            zone.display(),
            base_root
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "none / offline".into())
        ));
        if let Some(prev) = self.scan.take() {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        crate::zone::clear_zone_cache();
        self.scope = OpenScope::Fastfile {
            zone: zone.clone(),
            base_root,
        };
        self.catalog = None;
        self.thumbs.clear();
        self.selected = None;
        self.applied = None;
        self.visible.clear();
        self.preview = Preview::new();
        self.queue.replace(Vec::new());
        self.root = Some(root.clone());
        self.models.set_root(&root);
        self.models.set_images(None);
        self.set_active_tab(TabId::Maps);
        self.status = format!("Zone: {name} (fastfile mode — full-game scan skipped)");
        self.open_map(zone, name);
    }

    pub(super) fn set_active_tab(&mut self, tab: TabId) {
        self.tab = tab;
        self.workspace = crate::settings::SdkWorkspace::for_tab(tab);
        match self.workspace {
            crate::settings::SdkWorkspace::Library => self.library_mode = tab,
            crate::settings::SdkWorkspace::FxAudio => self.fx_mode = tab,
            crate::settings::SdkWorkspace::World
            | crate::settings::SdkWorkspace::Weapons
            | crate::settings::SdkWorkspace::BuildZone => {}
        }
    }

    pub(super) fn switch_workspace(&mut self, ws: crate::settings::SdkWorkspace) {
        self.workspace = ws;
        let next_tab = match ws {
            crate::settings::SdkWorkspace::Library => Some(self.library_mode),
            crate::settings::SdkWorkspace::World => Some(TabId::Maps),
            crate::settings::SdkWorkspace::Weapons => Some(TabId::Weapons),
            crate::settings::SdkWorkspace::FxAudio => Some(self.fx_mode),
            crate::settings::SdkWorkspace::BuildZone => None,
        };
        if let Some(t) = next_tab {
            self.tab = t;
            self.settings.last_tab = t;
            self.save_settings();
        }
    }

    fn loading_game_ui(&mut self, ui: &mut egui::Ui) {
        let colors = self.theme.colors.clone();
        let (done, total) = match &self.scan {
            Some(s) => (
                s.progress.done.load(Ordering::Relaxed),
                s.progress.total.load(Ordering::Relaxed),
            ),
            None => return,
        };
        let folder_name = self
            .root
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Game".to_string());
        let mut cancel = false;

        ui.vertical_centered(|ui| {
            let top_pad = (ui.available_height() * 0.36).clamp(32.0, 220.0);
            ui.add_space(top_pad);
            let card_w = ui.available_width().min(360.0);
            egui::Frame::new()
                .fill(extras::col(colors.panel_fill))
                .stroke(egui::Stroke::new(1.0, extras::col(colors.text).gamma_multiply(0.14)))
                .corner_radius(8)
                .inner_margin(20)
                .show(ui, |ui| {
                    ui.set_width((card_w - 40.0).max(220.0));
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.strong(format!("Loading {folder_name}"));
                    });
                    ui.add_space(12.0);
                    let frac = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
                    let bar = egui::ProgressBar::new(frac)
                        .desired_width(ui.available_width())
                        .animate(total == 0);
                    ui.add(if total > 0 { bar.show_percentage() } else { bar });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if total > 0 {
                            ui.weak(format!("{done} / {total}"));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Cancel").clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
        });

        if cancel {
            if let Some(prev) = self.scan.take() {
                prev.cancel.store(true, Ordering::Relaxed);
            }
            crate::zone::clear_zone_cache();
            self.catalog = None;
            self.root = None;
            self.status.clear();
        }
    }

    fn poll_scan(&mut self) {
        let Some(scan) = &self.scan else { return };
        match scan.rx.try_recv() {
            Ok(cat) => {
                let mut seen: Vec<Format> = cat.entries.iter().flat_map(|e| &e.variants).filter_map(|v| v.header.as_ref()?.format()).collect();
                seen.sort();
                seen.dedup();
                self.formats_seen = seen;
                let variants: usize = cat.entries.iter().map(|e| e.variants.len()).sum();
                if cat.providers.is_empty() {
                    self.status = self
                        .root
                        .as_ref()
                        .map(|r| format!("No image folders or IWD archives found under {}", r.display()))
                        .unwrap_or_else(|| "No image folders or IWD archives found".into());
                    self.toast(ToastKind::Warn, self.status.clone());
                } else {
                    self.status = format!("{} images ({} files) from {} sources", cat.entries.len(), variants, cat.providers.len());
                }
                crate::log::log(&self.status);
                self.versions = cat.versions();
                let cat = Arc::new(cat);
                self.models.set_images(Some(Arc::clone(&cat)));
                self.catalog = Some(cat);
                self.scan = None;
                // Only auto-load background weapon/model metadata right away when warm on-disk caches already
                // exist or the user is actively viewing those tabs, avoiding an uncached multi-GB disk stampede.
                if self.scope == OpenScope::Game {
                    let has_model_cache = self
                        .root
                        .as_deref()
                        .and_then(|r| crate::zone_cache::cache_file("zone-models", r))
                        .is_some_and(|p| p.is_file());
                    let has_weapon_cache = self
                        .root
                        .as_deref()
                        .and_then(|r| crate::zone_cache::cache_file("zone-weapons", r))
                        .is_some_and(|p| p.is_file());
                    if (has_model_cache
                        || matches!(self.tab, TabId::Models | TabId::Animations | TabId::Materials))
                        && self.models.can_scan_zone_models()
                    {
                        self.models.start_zone_scan();
                    }
                    if has_weapon_cache || self.tab == TabId::Weapons {
                        self.start_weapon_scan();
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(_) => {
                self.scan = None;
                self.toast(ToastKind::Error, "the scan stopped before it finished");
            }
        }
    }

    fn poll_thumbs(&mut self) {
        for _ in 0..24 {
            let Ok(r) = self.thumb_rx.try_recv() else { break };
            let t = match r.image {
                Some(img) => Thumb::Ready(self.ctx.load_texture(
                    format!("thumb{}", r.entry),
                    img,
                    TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Linear, ..Default::default() },
                )),
                None => Thumb::Failed,
            };
            self.thumb_tick = self.thumb_tick.wrapping_add(1);
            self.thumbs.insert(r.entry, (self.thumb_tick, t));
        }
        // Enforce bounded VRAM footprint for thumbnails (evict oldest entries when over MAX_THUMBS).
        if self.thumbs.len() > MAX_THUMBS {
            let excess = self.thumbs.len() - MAX_THUMBS;
            let mut ages: Vec<(u64, usize)> = self.thumbs.iter().map(|(&k, &(tick, _))| (tick, k)).collect();
            ages.select_nth_unstable_by_key(excess, |&(t, _)| t);
            for &(_, k) in &ages[..excess] {
                self.thumbs.remove(&k);
            }
        }
    }

    fn refilter(&mut self) {
        let Some(cat) = self.catalog.clone() else { return };
        let prefs = self.settings.list_prefs(TabId::Images).clone();
        if self.applied.as_ref().is_some_and(|(f, s, d)| f == &self.filters && *s == prefs.sort && *d == prefs.dir) {
            return;
        }
        let f = &self.filters;
        let q = Query::parse(&f.text, &["width", "height", "mips", "size", "depth"]);
        self.visible = cat
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let size = e.variants.iter().map(|v| v.size).max().unwrap_or(0) as f64;
                let prop = |p: &str| -> Option<f64> {
                    let h = e.header()?;
                    match p {
                        "width" => Some(h.width as f64),
                        "height" => Some(h.height as f64),
                        "depth" => Some(h.depth as f64),
                        "mips" => Some(h.mip_count() as f64),
                        "size" => Some(size),
                        _ => None,
                    }
                };
                if !q.matches(&e.name, prop) {
                    return false;
                }
                if f.dupes && e.variants.len() < 2 {
                    return false;
                }
                if f.favourites && !self.settings.is_favourite(&e.name) {
                    return false;
                }
                if let Some(p) = f.provider {
                    if !e.variants.iter().any(|v| v.provider == p) {
                        return false;
                    }
                }
                let h = e.header();
                if let Some(fm) = f.format {
                    if h.and_then(|h| h.format()) != Some(fm) {
                        return false;
                    }
                }
                if let Some(m) = f.map {
                    if h.map(|h| h.map_type()) != Some(m) {
                        return false;
                    }
                }
                if let Some(a) = f.alpha {
                    if h.and_then(|h| h.format()).is_none_or(|fm| fm.has_alpha() != a) {
                        return false;
                    }
                }
                true
            })
            .map(|(i, _)| i)
            .collect();
        let sort = prefs.sort;
        crate::app::assetlist::sort_indices(
            &mut self.visible,
            |i| match sort {
                crate::settings::SortKey::Size => crate::app::assetlist::SortVal::Bytes(cat.entries[i].variants.iter().map(|v| v.size).max().unwrap_or(0)),
                crate::settings::SortKey::Format => crate::app::assetlist::SortVal::Format(cat.entries[i].header().and_then(|h| h.format()).map_or(255, |f| f.code())),
                _ => crate::app::assetlist::SortVal::Name(cat.entries[i].name.to_lowercase()),
            },
            &prefs,
        );
        self.applied = Some((f.clone(), prefs.sort, prefs.dir));
    }

    // ---- selection / preview ------------------------------------------------

    fn select(&mut self, entry: usize) {
        self.selected = Some(entry);
        self.preview.entry = Some(entry);
        self.preview.variant = 0;
        self.preview.data = None;
        self.preview.level_index = 0;
        self.preview.face = 0;
        self.preview.zoom = None;
        self.preview.pan = Vec2::ZERO;
        self.request_level();
    }

    /// (Re)decodes the preview's current level on a worker thread.
    fn request_level(&mut self) {
        let Some(cat) = self.catalog.clone() else { return };
        let Some(ei) = self.preview.entry else { return };
        let Some(v) = cat.entries[ei].variants.get(self.preview.variant) else { return };
        let Some(header) = v.header.clone() else {
            self.preview.error = v.error.clone().or(Some("unreadable header".into()));
            self.preview.level = None;
            self.preview.loading = false;
            return;
        };
        self.preview.generation += 1;
        self.preview.loading = true;
        self.preview.error = None;
        let generation = self.preview.generation;
        let (provider, key) = (Arc::clone(&cat.providers[v.provider]), v.key.clone());
        let cached = self.preview.data.clone();
        let level_index = self.preview.level_index.min(header.mip_count() - 1);
        let (tx, ctx) = (self.preview.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let data = match cached {
                Some(d) => Ok(d),
                None => provider.read(&key).map(Arc::new).map_err(|e| format!("{e:#}")),
            };
            let msg = match data {
                Ok(d) => {
                    let level = iwi::decode_level(&d, &header, level_index).map_err(|e| format!("{e:#}"));
                    Loaded { generation, data: Some(d), level }
                }
                Err(e) => Loaded { generation, data: None, level: Err(e) },
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn poll_preview(&mut self) {
        while let Ok(m) = self.preview.rx.try_recv() {
            if m.generation != self.preview.generation {
                continue;
            }
            self.preview.loading = false;
            if let Some(d) = m.data {
                self.preview.data = Some(d);
            }
            match m.level {
                Ok(l) => {
                    self.preview.face = clamp_face(self.preview.face, l.faces.len());
                    self.preview.level = Some(l);
                    self.preview.error = None;
                }
                Err(e) => {
                    self.preview.level = None;
                    self.preview.error = Some(e);
                }
            }
            self.preview.texture_key = (u64::MAX, 0, 0);
        }
    }

    /// Polls every background zone/asset loader regardless of which tab is active,
    /// so background loads never stall when switching tabs and always keep the footer fresh.
    fn poll_background(&mut self, ctx: &egui::Context) {
        self.models.poll_background(ctx);
        self.poll_anims(ctx);
        self.poll_weapons(ctx);
        self.poll_zone_materials(ctx);
        self.poll_sounds(ctx);
        self.poll_effects();
        self.poll_data(ctx);
        self.poll_maps();
        self.poll_mapview();
        self.poll_map_textures();
        self.poll_build_zone();
    }

    fn sync_texture(&mut self) {
        let p = &mut self.preview;
        let key = (p.generation, p.face, mode_id(p.mode));
        if key == p.texture_key {
            return;
        }
        p.texture_key = key;
        let Some(l) = &p.level else {
            p.texture = None;
            return;
        };
        let Some(face) = l.faces.get(p.face) else {
            p.texture = None;
            return;
        };
        let px = apply_mode(face, p.mode);
        let img = ColorImage::from_rgba_unmultiplied([l.width as usize, l.height as usize], &px);
        let opts = TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Linear, ..Default::default() };
        match &mut p.texture {
            Some(t) => t.set(img, opts),
            None => p.texture = Some(self.ctx.load_texture("preview", img, opts)),
        }
    }

    // ---- UI ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        use crate::settings::SdkWorkspace;
        const WS_ICONS: [(SdkWorkspace, crate::theme::Icon); 5] = [
            (SdkWorkspace::Library, crate::theme::Icon::FolderOpen),
            (SdkWorkspace::World, crate::theme::Icon::TabMaps),
            (SdkWorkspace::Weapons, crate::theme::Icon::TabWeapons),
            (SdkWorkspace::FxAudio, crate::theme::Icon::TabEffects),
            (SdkWorkspace::BuildZone, crate::theme::Icon::Pack),
        ];
        ui.horizontal_wrapped(|ui| {
            let mut switched: Option<SdkWorkspace> = None;
            for (ws, ws_icon) in WS_ICONS {
                let is_active = self.workspace == ws;
                let text = extras::icon_label_text(ws_icon, ws.label(), &self.theme.icons);
                if ui
                    .selectable_label(is_active, text)
                    .on_hover_text(format!("{} ({})", ws.label(), ws.shortcut_hint()))
                    .clicked()
                    && !is_active
                {
                    switched = Some(ws);
                }
            }
            if let Some(ws) = switched {
                self.switch_workspace(ws);
            }

            let modes = self.workspace.modes();
            if modes.len() > 1 {
                ui.separator();
                for &mode in modes {
                    let text = extras::icon_label_text(tab_icon(mode), mode.label(), &self.theme.icons);
                    if ui.selectable_label(self.tab == mode, text).clicked() && self.tab != mode {
                        self.set_active_tab(mode);
                        self.settings.last_tab = mode;
                        self.save_settings();
                    }
                }
            }

            let show_details = self.root.is_some() && self.workspace == SdkWorkspace::Library && self.tab == TabId::Images;
            let show_zones = self.workspace == SdkWorkspace::World && self.mapview.active;
            if show_details || show_zones {
                ui.separator();
            }
            if show_details
                && ui
                    .selectable_label(self.settings.layout.details_open, "Details")
                    .on_hover_text("Toggle image inspector panel")
                    .clicked()
            {
                self.settings.layout.details_open = !self.settings.layout.details_open;
                self.save_settings();
            }
            if show_zones
                && ui
                    .selectable_label(self.settings.layout.map_zones_open, "Zones")
                    .on_hover_text("Toggle map zones sidebar")
                    .clicked()
            {
                self.settings.layout.map_zones_open = !self.settings.layout.map_zones_open;
                self.save_settings();
            }
        });
        if self.workspace != SdkWorkspace::Library || self.tab != TabId::Images {
            return;
        }
        let Some(cat) = self.catalog.clone() else { return };
        {
            let mut prefs = self.settings.list_prefs(TabId::Images).clone();
            prefs.query = std::mem::take(&mut self.filters.text);
            let before = prefs.query.clone();
            crate::app::assetlist::controls(
                ui,
                TabId::Images,
                &mut prefs,
                &[crate::settings::SortKey::Name, crate::settings::SortKey::Size, crate::settings::SortKey::Format],
                &mut self.focus_search,
                &self.theme.icons,
            );
            self.filters.text = prefs.query.clone();
            if prefs.query != before {
                self.applied = None;
            }
            if prefs != *self.settings.list_prefs(TabId::Images) {
                self.settings.lists.insert(TabId::Images, prefs);
                self.save_settings();
            }
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("fmt")
                .selected_text(self.filters.format.map_or("Any format", |f| f.name()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.format, None, "Any format");
                    for f in self.formats_seen.clone() {
                        ui.selectable_value(&mut self.filters.format, Some(f), f.name());
                    }
                });
            egui::ComboBox::from_id_salt("map")
                .selected_text(self.filters.map.map_or("Any type", map_name))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.map, None, "Any type");
                    for m in [MapType::Tex2D, MapType::Cube] {
                        ui.selectable_value(&mut self.filters.map, Some(m), map_name(m));
                    }
                });
            egui::ComboBox::from_id_salt("alpha")
                .selected_text(match self.filters.alpha {
                    None => "Alpha: any",
                    Some(true) => "Has alpha",
                    Some(false) => "No alpha",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.alpha, None, "Alpha: any");
                    ui.selectable_value(&mut self.filters.alpha, Some(true), "Has alpha");
                    ui.selectable_value(&mut self.filters.alpha, Some(false), "No alpha");
                });
            egui::ComboBox::from_id_salt("src")
                .selected_text(self.filters.provider.map_or("All sources".to_string(), |p| cat.providers[p].label().to_string()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filters.provider, None, "All sources");
                    for (i, p) in cat.providers.iter().enumerate() {
                        ui.selectable_value(&mut self.filters.provider, Some(i), p.label());
                    }
                });
            ui.checkbox(&mut self.filters.dupes, "Duplicates only");
            ui.checkbox(&mut self.filters.favourites, "Favourites only");
            self.saved_searches_ui(ui);
            if ui.button("Add shown to IWD").on_hover_text("Adds every image in the list (the largest version of each) to the Pack IWD window").clicked() {
                let entries: Vec<iwd::Entry> = self.visible.iter().filter_map(|&i| self.pack_entry(&cat, i, None)).collect();
                self.iwd.add(entries);
            }
        });
    }

    /// The bar at the bottom: what the current tab last reported, scan progress, counts, and where things are.
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let bar_h = ui.spacing().interact_size.y;
        ui.set_height(bar_h);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        ui.horizontal(|ui| {
            ui.set_height(bar_h);
            // right side first: buttons, the engine, the folder
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (errs, warns) = self.problem_counts();
                let drawer_label = if errs + warns > 0 {
                    format!("Problems ({})", errs + warns)
                } else {
                    "Drawer".to_string()
                };
                if ui
                    .small_button(extras::icon_label_text(crate::theme::Icon::Log, &drawer_label, &self.theme.icons))
                    .on_hover_text("Toggle Problems / Port Queue / Zone Diff / Output Log drawer (Ctrl+`)")
                    .clicked()
                {
                    if errs + warns > 0 && !self.drawer.open {
                        self.drawer.open_tab(drawer::DrawerTab::Problems);
                    } else {
                        self.drawer.toggle();
                    }
                }
                if ui.small_button(extras::icon_label_text(crate::theme::Icon::Games, "Games", &self.theme.icons)).on_hover_text("The folders you have opened and whether each is ready").clicked() {
                    self.games_open = true;
                }
                if let Some(name) = self.project.label() {
                    let proj_status = format!("Project: {name}");
                    if ui
                        .small_button(extras::icon_label_text(crate::theme::Icon::Pack, &proj_status, &self.theme.icons))
                        .on_hover_text("Switch to Build & Zone SDK workspace (Ctrl+5)")
                        .clicked()
                    {
                        self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                    }
                }
                if let Some(r) = &self.root {
                    match &self.scope {
                        OpenScope::Fastfile { zone, base_root } => {
                            let zname = zone
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| zone.display().to_string());
                            if let Some(base) = base_root.clone() {
                                if ui
                                    .small_button("Explore full game")
                                    .on_hover_text(format!(
                                        "Scan the full game install at {}",
                                        base.display()
                                    ))
                                    .clicked()
                                {
                                    self.open_root(base);
                                }
                            }
                            ui.label(
                                egui::RichText::new(format!("Zone: {zname}"))
                                    .strong()
                                    .color(ui.visuals().hyperlink_color),
                            )
                            .on_hover_text(
                                "Fastfile mode: opened without scanning the entire game install.",
                            );
                        }
                        OpenScope::Game => {
                            ui.weak(r.display().to_string());
                        }
                    }
                }
            // which game the assets are for, from the IWI version bytes
            if let Some((v, n)) = self.versions.first().copied() {
                let e = iwi::engine(v);
                let mixed = self.versions.len() > 1;
                let text = if mixed {
                    self.versions.iter().map(|(v, n)| format!("{} ×{n}", iwi::engine(*v).label(*v))).collect::<Vec<_>>().join(", ")
                } else {
                    e.label(v)
                };
                let r = ui.label(egui::RichText::new(format!("Assets: {text}")).strong().color(ui.visuals().hyperlink_color));
                r.on_hover_text(format!(
                    "Engine: {}
From the IWI version byte in {} file(s).{}",
                    e.engine,
                    n,
                    if e.checked { "" } else { "
This version's layout is not yet checked against real files here." }
                ));
            }
                // the rest, from the left
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let active_jobs = self.jobs.snapshot();
                    if let Some(primary) = active_jobs.first() {
                        ui.spinner();
                        let text = if primary.detail.is_empty() {
                            primary.label.clone()
                        } else {
                            format!("{}: {}", primary.label, primary.detail)
                        };
                        let r = ui.label(egui::RichText::new(text).strong());
                        if primary.total > 0 {
                            let frac = (primary.done as f32 / primary.total as f32).clamp(0.0, 1.0);
                            ui.add(
                                egui::ProgressBar::new(frac)
                                    .desired_width(140.0)
                                    .desired_height(bar_h - 2.0)
                                    .text(format!("{} / {}", primary.done, primary.total)),
                            );
                        } else if let Some(s) = &self.scan {
                            let (d, t) = (s.progress.done.load(Ordering::Relaxed), s.progress.total.load(Ordering::Relaxed));
                            if t > 0 {
                                ui.add(
                                    egui::ProgressBar::new(d as f32 / t as f32)
                                        .desired_width(140.0)
                                        .desired_height(bar_h - 2.0)
                                        .text(format!("{d} / {t}")),
                                );
                            }
                        }
                        if active_jobs.len() > 1 {
                            let extra = active_jobs.len() - 1;
                            let tip = active_jobs
                                .iter()
                                .map(|j| {
                                    let prog = if j.total > 0 {
                                        format!(" ({}/{})", j.done, j.total)
                                    } else {
                                        String::new()
                                    };
                                    if j.detail.is_empty() {
                                        format!("• {}{}", j.label, prog)
                                    } else {
                                        format!("• {}: {}{}", j.label, j.detail, prog)
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.weak(format!("+{extra}")).on_hover_text(tip);
                        } else if !primary.detail.is_empty() {
                            r.on_hover_text(&primary.detail);
                        }
                    } else {
                        let message: Option<String> = match self.tab {
                            TabId::Images => self.batch_message.clone().or_else(|| Some(self.status.clone())),
                            TabId::Animations => self.anims.message.clone(),
                            TabId::Weapons => self.weapons.message.clone(),
                            TabId::Maps => self.maps.message.clone(),
                            TabId::Materials => self.materials.message.clone(),
                            TabId::Sounds => self.sounds.message.clone(),
                            TabId::Effects => self.effects.message.clone(),
                            TabId::Data => self.data.message.clone(),
                            TabId::Models => None,
                        };
                        if let Some(m) = message.filter(|m| !m.is_empty()) {
                            ui.label(m);
                        }
                    }
                    if self.tab == TabId::Images {
                        if let Some(cat) = &self.catalog {
                            ui.weak(format!("· {} of {} shown", self.visible.len(), cat.entries.len()));
                        }
                    }
                });
            });
        });
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        let Some(cat) = self.catalog.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(&self.status);
            });
            return;
        };
        self.batch_bar(ui, &cat);
        let thumb = self.settings.thumb as f32;
        let (cell_w, cell_h) = (thumb + 12.0, thumb + 34.0);
        let cols = ((ui.available_width() / cell_w).floor() as usize).max(1);
        self.last_cols = cols;
        let rows = self.visible.len().div_ceil(cols);
        let mut want: Vec<Job> = Vec::new();
        let mut clicked: Option<(usize, egui::Modifiers)> = None;
        let mut star_clicked = None;
        let accent = ui.visuals().hyperlink_color;
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(row) = self.scroll_to.take() {
            // keep the keyboard's row in view without jumping
            let (offset, height) = self.grid_view;
            let (top, bottom) = (row as f32 * cell_h, (row + 1) as f32 * cell_h);
            if top < offset {
                area = area.vertical_scroll_offset(top);
            } else if bottom > offset + height {
                area = area.vertical_scroll_offset(bottom - height);
            }
        }
        let out = area.show_rows(ui, cell_h, rows, |ui, range| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for row in range {
                ui.horizontal(|ui| {
                    for col in 0..cols {
                        let Some(&ei) = self.visible.get(row * cols + col) else { break };
                        let entry = &cat.entries[ei];
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(cell_w, cell_h), Sense::click());
                        let painter = ui.painter_at(rect);
                        let multi = self.multi.contains(&ei);
                        if multi || self.selected == Some(ei) {
                            painter.rect_filled(rect.shrink(2.0), 4.0, ui.visuals().selection.bg_fill);
                            if multi {
                                painter.rect_stroke(rect.shrink(2.0), 4.0, egui::Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                            }
                        } else if resp.hovered() {
                            painter.rect_filled(rect.shrink(2.0), 4.0, ui.visuals().widgets.hovered.bg_fill);
                        }
                        let img_rect = Rect::from_min_size(rect.min + Vec2::new(6.0, 6.0), Vec2::splat(thumb));
                        let colors = &self.theme.colors;
                        match self.settings.grid_bg {
                            GridBackground::Dark => {
                                painter.rect_filled(img_rect, 2.0, extras::col(colors.grid_well_dark));
                            }
                            GridBackground::Light => {
                                painter.rect_filled(img_rect, 2.0, extras::col(colors.grid_well_light));
                            }
                            GridBackground::Checker => {
                                painter.rect_filled(img_rect, 2.0, extras::col(colors.checker_a));
                                let step = 10.0;
                                let n = (thumb / step).ceil() as i32;
                                for y in 0..n {
                                    for x in 0..n {
                                        if (x + y) % 2 == 0 {
                                            let cell = Rect::from_min_size(img_rect.min + Vec2::new(x as f32 * step, y as f32 * step), Vec2::splat(step)).intersect(img_rect);
                                            painter.rect_filled(cell, 0.0, extras::col(colors.checker_b));
                                        }
                                    }
                                }
                            }
                        }
                        self.thumb_tick = self.thumb_tick.wrapping_add(1);
                        let tick = self.thumb_tick;
                        match self.thumbs.get_mut(&ei) {
                            Some((last, Thumb::Ready(t))) => {
                                *last = tick;
                                let s = t.size_vec2();
                                // never drawn larger than it was made: small images stay small and sharp
                                let fit = Rect::from_center_size(img_rect.center(), s.min(Vec2::splat(thumb)));
                                painter.image(t.id(), fit, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                            }
                            Some((last, Thumb::Failed)) => {
                                *last = tick;
                                painter.text(img_rect.center(), egui::Align2::CENTER_CENTER, "?", egui::FontId::proportional(28.0), extras::col(colors.placeholder));
                            }
                            None => {
                                if let Some((v, header)) = entry.variants.iter().find_map(|v| v.header.clone().map(|h| (v, h))) {
                                    want.push(Job { entry: ei, provider: Arc::clone(&cat.providers[v.provider]), key: v.key.clone(), header });
                                } else {
                                    painter.text(img_rect.center(), egui::Align2::CENTER_CENTER, "✕", egui::FontId::proportional(28.0), extras::col(colors.placeholder));
                                }
                            }
                        }
                        if let Some(&ok) = self.image_marks.get(&entry.name) {
                            let at = Pos2::new(img_rect.min.x + 9.0, img_rect.max.y - 9.0);
                            painter.circle_filled(at, 5.0, extras::col(colors.badge_disc));
                            painter.circle_filled(at, 3.5, extras::col(if ok { colors.badge_ok } else { colors.badge_fail }));
                            if resp.hovered() && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.distance(at) < 8.0) {
                                egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), resp.id.with("mark"), egui::PopupAnchor::Pointer).show(|ui| {
                                    ui.label(if ok { "Exported" } else { "Export failed" });
                                });
                            }
                        }
                        let label = if entry.variants.len() > 1 { format!("{} ×{}", entry.name, entry.variants.len()) } else { entry.name.clone() };
                        let galley = painter.layout(label, egui::FontId::proportional(11.5), ui.visuals().text_color(), cell_w - 8.0);
                        painter.galley(Pos2::new(rect.min.x + 5.0, img_rect.max.y + 4.0), galley, ui.visuals().text_color());
                        // favourite star, top right of the picture (always shown for favourites, on hover otherwise)
                        let fav = self.settings.is_favourite(&entry.name);
                        let star = Rect::from_min_size(Pos2::new(img_rect.max.x - 22.0, img_rect.min.y + 2.0), Vec2::splat(20.0));
                        if fav || resp.hovered() {
                            let colour = if fav { extras::col(colors.favourite) } else { extras::col(colors.muted) };
                            painter.circle_filled(star.center(), 10.0, extras::col(colors.badge_disc));
                            let icon = if fav { crate::theme::Icon::Star } else { crate::theme::Icon::StarOutline };
                            painter.text(star.center(), egui::Align2::CENTER_CENTER, icon.ch(&self.theme.icons), egui::FontId::proportional(13.0), colour);
                        }
                        let star_resp = ui.interact(star, resp.id.with("star"), Sense::click());
                        if star_resp.clicked() {
                            star_clicked = Some(ei);
                        } else if resp.clicked() {
                            clicked = Some((ei, ui.input(|i| i.modifiers)));
                        }
                    }
                });
            }
        });
        self.grid_view = (out.state.clamped_offset().y, out.inner_rect.height());
        // Last pushed = first popped: queue the top-left items last so they load first.
        want.reverse();
        self.thumb_pending = want.len();
        self.queue.replace(want);
        if let Some((ei, m)) = clicked {
            self.click_entry(ei, m);
        }
        if let Some(ei) = star_clicked {
            let name = cat.entries[ei].name.clone();
            self.settings.toggle_favourite(&name);
            self.after_favourites_changed();
        }
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let Some(cat) = self.catalog.clone() else { return };
        let Some(ei) = self.selected else {
            ui.weak("Select an image.");
            return;
        };
        let entry = &cat.entries[ei];
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(&entry.name).heading()).wrap());
            if ui.button("Copy name").clicked() {
                ui.ctx().copy_text(entry.name.clone());
            }
            let fav = self.settings.is_favourite(&entry.name);
            let star = extras::icon_label_text(if fav { crate::theme::Icon::Star } else { crate::theme::Icon::StarOutline }, if fav { "Unfavourite" } else { "Favourite" }, &self.theme.icons);
            if ui.button(star).on_hover_text("F").clicked() {
                self.settings.toggle_favourite(&entry.name);
                self.after_favourites_changed();
            }
            if ui.button("Add to IWD").on_hover_text("Adds the shown version to the Pack IWD window").clicked() {
                let entries: Vec<iwd::Entry> = self.pack_entry(&cat, ei, Some(self.preview.variant)).into_iter().collect();
                self.iwd.add(entries);
            }
        });

        if entry.variants.len() > 1 {
            ui.label(format!("{} versions", entry.variants.len()));
            let mut pick = self.preview.variant;
            for (i, v) in entry.variants.iter().enumerate() {
                let dims = v.header.as_ref().map_or("?".to_string(), |h| format!("{}×{}", h.width, h.height));
                let text = format!("{}  ·  {}  ·  {} KiB", cat.providers[v.provider].label(), dims, v.size / 1024);
                ui.radio_value(&mut pick, i, text);
            }
            if pick != self.preview.variant {
                self.preview.variant = pick;
                self.preview.data = None;
                self.preview.level_index = 0;
                self.preview.zoom = None;
                self.request_level();
            }
        } else if let Some(v) = entry.variants.first() {
            ui.weak(format!("{}  ·  {} KiB", cat.providers[v.provider].label(), v.size / 1024));
        }

        let variant = entry.variants.get(self.preview.variant);
        if let Some(h) = variant.and_then(|v| v.header.as_ref()) {
            egui::Grid::new("info").num_columns(2).show(ui, |ui| {
                ui.weak("Format");
                ui.label(h.format().map_or(format!("unknown ({})", h.format), |f| f.name().to_string()));
                ui.end_row();
                ui.weak("Size");
                ui.label(format!("{} × {}{}", h.width, h.height, if h.depth > 1 { format!(" × {}", h.depth) } else { String::new() }));
                ui.end_row();
                ui.weak("Type");
                ui.label(map_name(h.map_type()));
                ui.end_row();
                ui.weak("Mip levels");
                ui.label(h.mip_count().to_string());
                ui.end_row();
                ui.weak("Flags");
                ui.label(h.flag_names().join(", "));
                ui.end_row();
                ui.weak("Game");
                let e = iwi::engine(h.version);
                ui.label(e.label(h.version)).on_hover_text(e.engine);
                ui.end_row();
            });
        }

        ui.separator();
        let header = variant.and_then(|v| v.header.clone());
        if let Some(h) = &header {
            ui.horizontal_wrapped(|ui| {
                let before = self.preview.mode;
                for (m, name) in [(Mode::Rgb, "RGB"), (Mode::Rgba, "RGBA"), (Mode::R, "R"), (Mode::G, "G"), (Mode::B, "B"), (Mode::A, "A")] {
                    ui.selectable_value(&mut self.preview.mode, m, name);
                }
                let _ = before;
            });
            ui.horizontal_wrapped(|ui| {
                let n = h.mip_count();
                if n > 1 {
                    let mut l = self.preview.level_index;
                    let (w, hh) = h.mip_dims(l);
                    ui.label(format!("Mip {l} ({w}×{hh})"));
                    if ui.add(egui::Slider::new(&mut l, 0..=n - 1).show_value(false)).changed() {
                        self.preview.level_index = l;
                        self.request_level();
                    }
                }
                if h.face_count() > 1 {
                    ui.label("Face");
                    let mut f = self.preview.face;
                    for i in 0..h.face_count() {
                        ui.selectable_value(&mut f, i, i.to_string());
                    }
                    if f != self.preview.face {
                        self.preview.face = f;
                    }
                }
                if ui.button("Fit").clicked() {
                    self.preview.zoom = None;
                    self.preview.pan = Vec2::ZERO;
                }
                if ui.button("1:1").clicked() {
                    self.preview.zoom = Some(1.0);
                    self.preview.pan = Vec2::ZERO;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.preview.level.is_some(), egui::Button::new(format!("Export {}…", self.settings.image_format.label()))).clicked() {
                    self.export_png(&entry.name, false);
                }
                if h.face_count() > 1 && ui.add_enabled(self.preview.level.is_some(), egui::Button::new("Export 6 faces…")).clicked() {
                    self.export_png(&entry.name, true);
                }
                if ui.add_enabled(self.preview.data.is_some(), egui::Button::new("Export DDS…")).clicked() {
                    if let Some(d) = self.preview.data.clone() {
                        let result = convert::iwi_to_dds(&d).and_then(|dds| {
                            if let Some(path) = rfd::FileDialog::new().set_file_name(format!("{}.dds", entry.name)).add_filter("DDS", &["dds"]).save_file() {
                                std::fs::write(path, dds)?;
                            }
                            Ok(())
                        });
                        if let Err(e) = result {
                            self.status = format!("DDS export failed: {e:#}");
                            self.toast(ToastKind::Error, self.status.clone());
                        }
                    }
                }
                if ui.add_enabled(self.preview.data.is_some(), egui::Button::new("Save IWI copy…")).clicked() {
                    if let (Some(d), Some(path)) =
                        (self.preview.data.clone(), rfd::FileDialog::new().set_file_name(format!("{}.iwi", entry.name)).add_filter("IWI", &["iwi"]).save_file())
                    {
                        if let Err(e) = std::fs::write(&path, d.as_slice()) {
                            self.status = format!("Saving failed: {e}");
                            self.toast(ToastKind::Error, self.status.clone());
                        }
                    }
                }
            });
        }
        self.canvas(ui);
    }

    /// An IWD entry for catalogue image `ei`: the given version, or the one with the most pixels.
    fn pack_entry(&self, cat: &Catalog, ei: usize, variant: Option<usize>) -> Option<iwd::Entry> {
        let entry = &cat.entries[ei];
        let v = match variant {
            Some(i) => entry.variants.get(i)?,
            None => entry.variants.iter().filter(|v| v.header.is_some()).max_by_key(|v| v.header.as_ref().map_or(0, |h| h.width as u64 * h.height as u64))?,
        };
        Some(iwd::from_provider(Arc::clone(&cat.providers[v.provider]), v.key.clone(), &entry.name, v.size))
    }

    fn export_png(&mut self, name: &str, all_faces: bool) {
        let Some(l) = &self.preview.level else { return };
        let (format, fix) = (self.settings.image_format, self.settings.normal_fix);
        let normal = self.catalog.as_ref().and_then(|c| self.selected.map(|i| c.entries[i].header())).flatten().map_or(false, |h| crate::imgexport::looks_like_normal_map(name, h.is_normal_map()))
            || crate::imgexport::looks_like_normal_map(name, false);
        let ext = format.extension();
        let result: Result<()> = (|| {
            if all_faces {
                let Some(dir) = rfd::FileDialog::new().set_title("Folder for the six faces").pick_folder() else { return Ok(()) };
                for i in 0..l.faces.len() {
                    crate::imgexport::write_face(&dir.join(format!("{name}_face{i}.{ext}")), l, i, format, normal, fix)?;
                }
            } else if let Some(path) = rfd::FileDialog::new().set_file_name(format!("{name}.{ext}")).add_filter(format.label(), &[ext]).save_file() {
                crate::imgexport::write_face(&path, l, self.preview.face, format, normal, fix)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.status = format!("Export failed: {e}");
            self.toast(ToastKind::Error, self.status.clone());
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size();
        let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, extras::col(self.theme.colors.canvas_bg));
        if self.preview.loading && self.preview.level.is_none() {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "loading…", egui::FontId::proportional(16.0), extras::col(self.theme.colors.weak_text));
            return;
        }
        if let Some(e) = &self.preview.error {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, e, egui::FontId::proportional(14.0), extras::col(self.theme.colors.error));
            return;
        }
        let (Some(tex), Some(level)) = (&self.preview.texture, &self.preview.level) else { return };
        let native = Vec2::new(level.width as f32, level.height as f32);
        let fit = (rect.width() / native.x).min(rect.height() / native.y).min(8.0);
        let mut zoom = self.preview.zoom.unwrap_or(fit);

        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let old = zoom;
                zoom = (zoom * (scroll * 0.0025).exp()).clamp(0.05, 64.0);
                if let Some(p) = resp.hover_pos() {
                    // Keep the point under the cursor fixed.
                    let c = rect.center() + self.preview.pan;
                    let rel = (p - c) / old;
                    self.preview.pan += rel * (old - zoom);
                }
                self.preview.zoom = Some(zoom);
            }
        }
        if resp.dragged() {
            self.preview.pan += resp.drag_delta();
        }
        let size = native * zoom;
        let img = Rect::from_center_size(rect.center() + self.preview.pan, size);
        let vis = img.intersect(rect);
        if vis.is_positive() {
            let tile = 12.0;
            let (a, b) = (extras::col(self.theme.colors.checker_a), extras::col(self.theme.colors.checker_b));
            painter.rect_filled(vis, 0.0, a);
            let x0 = ((vis.min.x - img.min.x) / tile).floor() as i32;
            let y0 = ((vis.min.y - img.min.y) / tile).floor() as i32;
            let x1 = ((vis.max.x - img.min.x) / tile).ceil() as i32;
            let y1 = ((vis.max.y - img.min.y) / tile).ceil() as i32;
            for ty in y0..y1 {
                for tx in x0..x1 {
                    if (tx + ty) & 1 == 1 {
                        let r = Rect::from_min_size(img.min + Vec2::new(tx as f32, ty as f32) * tile, Vec2::splat(tile)).intersect(vis);
                        if r.is_positive() {
                            painter.rect_filled(r, 0.0, b);
                        }
                    }
                }
            }
            painter.image(tex.id(), img, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        painter.text(
            rect.left_bottom() + Vec2::new(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{}×{}  {:.0}%", level.width, level.height, zoom * 100.0),
            egui::FontId::monospace(12.0),
            extras::col(self.theme.colors.canvas_text),
        );
    }
}

impl App {
    fn drive_capture(&mut self, ctx: &egui::Context) {
        let Some(c) = &mut self.capture else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        if c.started.elapsed().as_secs() > c.timeout_secs {
            eprintln!("capture timed out");
            std::process::exit(2);
        }
        let models_tab = self.tab == TabId::Models;
        if models_tab && !c.models_started {
            c.models_started = true;
            if let Ok(o) = crate::config::env_var("VIEW") {
                self.models.apply_options(&o);
            }
            if crate::config::env_var_os("BUILD_INDEX").is_some() {
                self.models.build_index();
            }
            if let Some(n) = c.select.clone() {
                self.models.select_by_name(&n);
            }
            return;
        }
        if !models_tab && self.tab == TabId::Weapons && self.root.is_some() {
            if let Some(want) = c.select.clone()
                && self.weapons.selected.is_none()
                && let Some(cat) = self.weapons.catalog.as_ref()
                && let Some(idx) = cat
                    .weapons
                    .iter()
                    .position(|w| w.name.eq_ignore_ascii_case(&want))
                    .or_else(|| cat.weapons.iter().position(|w| w.name.to_ascii_lowercase().contains(&want.to_ascii_lowercase())))
            {
                self.weapons.select_weapon(idx);
                if crate::config::env_var("WEAPON_ADS").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) {
                    self.weapons.sim.ads_target = 1.0;
                    self.weapons.sim.ads_blend = 1.0;
                }
                if let Ok(tab) = crate::config::env_var("WEAPON_TAB") {
                    self.weapons.inspector_tab = match tab.to_ascii_lowercase().as_str() {
                        "camo" => weapontab::WeaponInspectorTab::CamoStudio,
                        "attrs" | "attributes" => weapontab::WeaponInspectorTab::Attributes,
                        "parts" | "bones" => weapontab::WeaponInspectorTab::PartsBones,
                        "recoil" | "sim" => weapontab::WeaponInspectorTab::RecoilSim,
                        "export" | "port" => weapontab::WeaponInspectorTab::PortExport,
                        _ => weapontab::WeaponInspectorTab::RigAnims,
                    };
                }
                return;
            }
        }
        if self.tab == TabId::Images && matches!(self.scope, OpenScope::Game) && self.root.is_some() {
            let Some(cat) = self.catalog.clone() else { return };
            if let (Some(name), None) = (c.select.clone(), self.selected) {
                if let Some(i) = cat.entries.iter().position(|e| e.name == name) {
                    self.select(i);
                }
                return;
            }
        }
        let Some(c) = self.capture.as_mut() else { return };
        let busy = if models_tab {
            self.models.is_busy() || self.scan.is_some() || !self.models.has_model()
        } else if self.tab == TabId::Animations {
            self.anims.is_busy()
        } else if self.tab == TabId::Weapons {
            let waiting_sel = c.select.is_some()
                && (self.weapons.selected.is_none()
                    || (self.weapons.rig.is_none() && self.weapons.rig_error.is_none()));
            self.weapons.is_busy() || waiting_sel
        } else if self.tab == TabId::Maps {
            self.scan.is_some() || self.mapview.is_busy()
        } else if self.tab == TabId::Data {
            self.data.rx.is_some()
        } else if self.tab == TabId::Sounds {
            self.sounds.is_busy()
        } else if self.tab == TabId::Effects {
            self.effects.is_busy() || self.scan.is_some()
        } else if self.tab == TabId::Materials {
            self.materials.is_busy()
        } else {
            self.preview.loading
                || self.queue.state.lock().unwrap_or_else(|p| p.into_inner()).inflight.len() > 0
                || (self.thumb_pending > 0 && !self.visible.is_empty())
        };
        if busy {
            c.ready_since = None;
            return;
        }
        let since = *c.ready_since.get_or_insert_with(std::time::Instant::now);
        if since.elapsed().as_millis() <= c.delay_ms as u128 {
            return;
        }
        if c.frames <= 1 {
            if !c.requested {
                c.requested = true;
                let (path, ctx2) = (c.path.clone(), ctx.clone());
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let res = image::save_buffer(&path, img.as_raw(), w as u32, h as u32, image::ColorType::Rgba8);
                    eprintln!("capture: {}x{} -> {} ({:?})", w, h, path.display(), res.is_ok());
                    ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
            return;
        }
        if c.captured >= c.frames {
            return;
        }
        if c.in_flight.load(Ordering::Acquire) {
            ctx.request_repaint();
            return;
        }
        let due = c.last_shot.is_none_or(|t| t.elapsed().as_millis() >= c.interval_ms as u128);
        if !due {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        let idx = c.captured;
        let orbit_step = c.orbit_step;
        c.captured += 1;
        c.last_shot = Some(std::time::Instant::now());
        c.in_flight.store(true, Ordering::Release);
        let dir = c.path.clone();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("frame_{idx:04}.png"));
        let done = c.captured >= c.frames;
        let flag = Arc::clone(&c.in_flight);
        let ctx2 = ctx.clone();
        if let Some(deg) = orbit_step {
            if idx > 0 {
                self.mapview.orbit_yaw_by(deg);
            }
        }
        ctx.request_screenshot(move |img| {
            let [w, h] = img.size;
            let res = image::save_buffer(&path, img.as_raw(), w as u32, h as u32, image::ColorType::Rgba8);
            eprintln!("capture[{idx}]: {}x{} -> {} ({:?})", w, h, path.display(), res.is_ok());
            flag.store(false, Ordering::Release);
            if done {
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx2.request_repaint();
            }
        });
    }
}

/// The "DDS to IWI" tool window.
struct ConvertTool {
    open: bool,
    dds: Option<PathBuf>,
    info: String,
    usage: usize,
    flags: String,
    genmips: bool,
    message: Option<(bool, String)>,
    /// The message has been shown as a toast.
    reported: bool,
}

impl Default for ConvertTool {
    fn default() -> Self {
        Self { open: false, dds: None, info: String::new(), usage: 0, flags: String::new(), genmips: false, message: None, reported: false }
    }
}

const USAGES: [(&str, &str); 5] = [
    ("color", "Colour / diffuse (0x341)"),
    ("normal", "Normal map (0x40001)"),
    ("ui", "UI, no mipmaps, clamped (0x173)"),
    ("clamp", "Clamped, with mipmaps (0x171)"),
    ("raw", "No flags (0x0)"),
];

impl ConvertTool {
    fn show(&mut self, ctx: &egui::Context, colors: &crate::theme::ThemeColors) -> Option<(bool, String)> {
        let mut open = self.open;
        extras::floater(ctx, "DDS to IWI", &mut open).default_width(420.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Choose DDS…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("DDS", &["dds"]).pick_file() {
                        self.info = match std::fs::read(&p).map_err(anyhow::Error::from).and_then(|b| dds::parse(&b)) {
                            Ok(d) => d.describe(),
                            Err(e) => format!("{e:#}"),
                        };
                        self.dds = Some(p);
                        self.message = None;
                    }
                }
                match &self.dds {
                    Some(p) => ui.label(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                    None => ui.weak("no file chosen"),
                };
            });
            if !self.info.is_empty() {
                ui.weak(&self.info);
            }
            egui::ComboBox::from_label("Flags preset").selected_text(USAGES[self.usage].1).show_ui(ui, |ui| {
                for (i, (_, label)) in USAGES.iter().enumerate() {
                    ui.selectable_value(&mut self.usage, i, *label);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Custom flags (hex)");
                ui.add(egui::TextEdit::singleline(&mut self.flags).hint_text("overrides the preset").desired_width(120.0));
            });
            ui.checkbox(&mut self.genmips, "Generate mipmaps when the DDS has only one level");
            ui.weak("Level 0 is kept as is; lower levels are filtered and re-encoded. Without this, a single-level DDS gets no mipmaps.");
            if ui.add_enabled(self.dds.is_some(), egui::Button::new("Convert and save…")).clicked() {
                self.message = match self.convert() {
                    Ok(m) => m.map(|m| (true, m)),
                    Err(e) => Some((false, format!("{e:#}"))),
                };
                self.reported = false;
            }
            if let Some((ok, m)) = &self.message {
                ui.colored_label(if *ok { extras::col(colors.success) } else { extras::col(colors.error) }, m);
            }
        });
        self.open = open;
        let fresh = if self.message.is_some() && !self.reported { self.message.clone() } else { None };
        self.reported = self.message.is_some();
        fresh
    }

    fn convert(&self) -> Result<Option<String>> {
        let Some(path) = &self.dds else { return Ok(None) };
        let opts = convert::Options {
            usage: USAGES[self.usage].0.to_string(),
            flags: if self.flags.trim().is_empty() { None } else { Some(convert::parse_flags(&self.flags)?) },
            genmips: self.genmips,
        };
        let (bytes, summary) = convert::dds_to_iwi(&std::fs::read(path)?, &opts)?;
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
        let mut dialog = rfd::FileDialog::new().set_file_name(format!("{stem}.iwi")).add_filter("IWI", &["iwi"]);
        if let Some(dir) = path.parent() {
            dialog = dialog.set_directory(dir);
        }
        match dialog.save_file() {
            Some(out) => {
                std::fs::write(&out, bytes)?;
                Ok(Some(format!("{summary}\nSaved {}", out.display())))
            }
            None => Ok(None),
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.queue.stop();
    }
}

impl eframe::App for App {
    /// Runs every pass, also the ones without `ui`: eframe falls back to a logic-only pass when a window's redraw is overdue (on
    /// Windows a resize can swallow `RedrawRequested`). An animation that asks for its next frame only from `ui` would stop for
    /// good there, so the playing effect keeps asking from here too.
    ///
    /// It also undoes a stuck occlusion: after a resize on Windows, winit can report the window occluded and never report it
    /// visible again; eframe then runs no `ui` pass at all, not even for input, and the window freezes. Unless it is minimised the
    /// window is painted anyway (a window really covered by another one is then painted too, at least ten times a second).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (occluded, minimized) = ctx.input(|i| (i.viewport().occluded == Some(true), i.viewport().minimized == Some(true)));
        if occluded && !minimized {
            // the command holds for the next pass: keep passes coming, at most ten a second while nothing else asks for one
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.tab == TabId::Effects && self.effects.animating() {
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Dropping a project folder, atlas-project.ini, or .atlasproj opens/imports it; any other folder opens it as a game.
        let dropped = ui.input(|i| i.raw.dropped_files.iter().find_map(|f| Some(f.path().to_path_buf())));
        if let Some(p) = dropped {
            if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(crate::project::PROJECT_ARCHIVE_EXT)) {
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Choose destination folder for imported project")
                    .pick_folder()
                {
                    match crate::project::Workspace::import_archive(&p, &dest, false) {
                        Ok(ws) => {
                            self.open_project(&ws.root);
                            self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                        }
                        Err(e) => self.toast(ToastKind::Error, format!("Import failed: {e:#}")),
                    }
                }
            } else if p.is_file() && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(crate::project::PROJECT_FILE)) {
                self.open_project(&p);
                self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
            } else if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ff")) {
                self.open_fastfile(p);
            } else {
                let dir = if p.is_dir() { p } else { p.parent().map(|d| d.to_path_buf()).unwrap_or(p) };
                if dir.join(crate::project::PROJECT_FILE).is_file() {
                    self.open_project(&dir);
                    self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
                } else {
                    self.open_root(dir);
                }
            }
        }
        self.poll_scan();
        self.poll_thumbs();
        self.poll_preview();
        self.poll_background(ui.ctx());
        if self.status == "Regenerating thumbnails…" && self.queue.idle() {
            self.status = "Thumbnails ready".to_string();
        }
        self.refilter();
        if self.ui_demo && self.visible.len() > 6 {
            self.ui_demo = false;
            let first = self.visible[1];
            self.multi = self.visible[1..5].iter().copied().collect();
            self.anchor = Some(first);
            self.select(first);
            if let Some(cat) = self.catalog.clone() {
                let name = cat.entries[self.visible[2]].name.clone();
                self.settings.toggle_favourite(&name);
            }
        }
        self.sync_texture();

        self.drive_capture(ui.ctx());
        self.poll_batch();
        self.handle_shortcuts(ui.ctx());
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Backtick)) {
            self.drawer.toggle();
        }
        for (key, ws) in [
            (egui::Key::Num1, crate::settings::SdkWorkspace::Library),
            (egui::Key::Num2, crate::settings::SdkWorkspace::World),
            (egui::Key::Num3, crate::settings::SdkWorkspace::Weapons),
            (egui::Key::Num4, crate::settings::SdkWorkspace::FxAudio),
            (egui::Key::Num5, crate::settings::SdkWorkspace::BuildZone),
        ] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                self.switch_workspace(ws);
            }
        }
        if self.project_open {
            self.project_open = false;
            self.switch_workspace(crate::settings::SdkWorkspace::BuildZone);
        }
        if self.log_open {
            self.log_open = false;
            self.drawer.open_tab(drawer::DrawerTab::OutputLog);
        }
        self.palette_window(ui.ctx());
        if let Some((ok, m)) = self.convert.show(ui.ctx(), &self.theme.colors) {
            self.toast(if ok { ToastKind::Ok } else { ToastKind::Error }, m);
        }
        self.iwd.show(ui.ctx());
        self.settings_window(ui.ctx());
        self.help_window(ui.ctx());
        self.games_window(ui.ctx());

        let layout = self.settings.layout.clone();
        egui::Panel::top("menu_bar").show(ui, |ui| self.menu_bar(ui));
        if layout.tab_strip == crate::settings::TabStrip::Top {
            egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        }
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if layout.tab_strip == crate::settings::TabStrip::Bottom {
            egui::Panel::bottom("tabs").show(ui, |ui| self.top_bar(ui));
        }
        if self.drawer.open {
            let shown = egui::Panel::bottom("bottom_drawer")
                .resizable(true)
                .default_size(self.drawer.height)
                .min_size(120.0)
                .max_size(460.0)
                .show(ui, |ui| fixed_panel_ui(ui, |ui| self.bottom_drawer_ui(ui)));
            self.drawer.height = shown.response.rect.height().clamp(120.0, 460.0);
        }
        if self.workspace != crate::settings::SdkWorkspace::World || !self.mapview.active {
            self.mapview.release_cursor_lock(ui.ctx());
        }
        if self.workspace != crate::settings::SdkWorkspace::Weapons {
            self.weapons.release_cursor_lock(ui.ctx());
        }
        let dragging = ui.input(|i| i.pointer.any_released());
        if self.workspace == crate::settings::SdkWorkspace::BuildZone {
            self.build_zone_ui(ui);
        } else if self.root.is_none() && self.project.workspace.is_none() {
            egui::CentralPanel::default().show(ui, |ui| self.welcome_ui(ui));
        } else {
        match self.tab {
            TabId::Images => {
                if self.scope == OpenScope::Game && self.catalog.is_none() && self.scan.is_some() {
                    egui::CentralPanel::default().show(ui, |ui| self.loading_game_ui(ui));
                } else {
                    if layout.details_open {
                        let panel = if layout.details_side == crate::settings::Side::Left { egui::Panel::left("details") } else { egui::Panel::right("details") };
                        let shown = panel.resizable(true).default_size(layout.details_width).show(ui, |ui| fixed_panel_ui(ui, |ui| self.details(ui)));
                        let width = shown.response.rect.width();
                        if (width - self.settings.layout.details_width).abs() > 0.5 {
                            self.settings.layout.details_width = width.clamp(crate::settings::DETAILS_WIDTH_RANGE.0, crate::settings::DETAILS_WIDTH_RANGE.1);
                            self.layout_edited = true;
                        }
                    }
                    egui::CentralPanel::default().show(ui, |ui| self.grid(ui));
                }
            }
            TabId::Models => {
                self.models.camera_style = self.settings.camera_style;
                self.models.renderer = self.settings.renderer;
                self.models.list = self.settings.list_prefs(TabId::Models).clone();
                self.models.focus_search = std::mem::take(&mut self.focus_search);
                let state = self.wgpu_state.clone();
                self.models.ui(ui, state.as_ref());
                let mut save = false;
                if self.models.renderer != self.settings.renderer {
                    self.settings.renderer = self.models.renderer;
                    save = true;
                }
                if self.models.list != *self.settings.list_prefs(TabId::Models) {
                    let list = self.models.list.clone();
                    self.settings.lists.insert(TabId::Models, list);
                    save = true;
                }
                if save {
                    self.save_settings();
                }
            }
            TabId::Animations => {
                egui::CentralPanel::default().show(ui, |ui| self.anims_ui(ui));
            }
            TabId::Weapons => {
                egui::CentralPanel::default().show(ui, |ui| self.weapons_ui(ui));
            }
            TabId::Maps => {
                if self.mapview.active {
                    if layout.map_zones_open {
                        let shown = egui::Panel::left("map_zones").resizable(true).default_size(layout.map_zones_width).show(ui, |ui| fixed_panel_ui(ui, |ui| self.maps_ui(ui)));
                        let width = shown.response.rect.width();
                        if (width - self.settings.layout.map_zones_width).abs() > 0.5 {
                            self.settings.layout.map_zones_width = width.clamp(crate::settings::ZONES_WIDTH_RANGE.0, crate::settings::ZONES_WIDTH_RANGE.1);
                            self.layout_edited = true;
                        }
                    }
                    egui::CentralPanel::default().show(ui, |ui| self.mapview_ui(ui));
                } else {
                    egui::CentralPanel::default().show(ui, |ui| self.maps_ui(ui));
                }
            }
            TabId::Materials => {
                egui::CentralPanel::default().show(ui, |ui| self.materials_ui(ui));
            }
            TabId::Sounds => {
                egui::CentralPanel::default().show(ui, |ui| self.sounds_ui(ui));
            }
            TabId::Effects => self.effects_ui(ui),
            TabId::Data => {
                egui::CentralPanel::default().show(ui, |ui| self.data_ui(ui));
            }
        }
        }
        if dragging && self.layout_edited {
            self.layout_edited = false;
            self.save_settings();
        }
        self.toasts_ui(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_face_index_is_clamped_and_an_empty_level_keeps_zero() {
        assert_eq!(clamp_face(2, 0), 0);
        assert_eq!(clamp_face(5, 3), 2);
        assert_eq!(clamp_face(1, 3), 1);
    }
}
