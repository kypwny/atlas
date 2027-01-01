//! User settings of the browser: look (theme, accent, scale, thumbnails), layout, per-tab lists and the things that make
//! it quicker to work in (recent folders, favourites, saved searches). Stored as `atlas.ini` in the user's config
//! folder; the JSON file of older versions is migrated once. A missing or damaged file gives the defaults, and values
//! are clamped on load.

use crate::ini::Ini;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridBackground {
    Dark,
    Light,
    Checker,
}

impl GridBackground {
    pub const ALL: [(GridBackground, &'static str); 3] = [(GridBackground::Dark, "Dark"), (GridBackground::Light, "Light"), (GridBackground::Checker, "Checkerboard")];

    fn code(self) -> &'static str {
        match self {
            GridBackground::Dark => "dark",
            GridBackground::Light => "light",
            GridBackground::Checker => "checker",
        }
    }

    fn from_code(s: &str) -> Option<Self> {
        Some(match s {
            "dark" => GridBackground::Dark,
            "light" => GridBackground::Light,
            "checker" => GridBackground::Checker,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundVisual {
    #[default]
    Waveform,
    Spectrogram,
    Spectrum,
    Pro,
    Loudness,
}

impl SoundVisual {
    pub const ALL: [(SoundVisual, &'static str); 5] = [
        (SoundVisual::Waveform, "Waveform"),
        (SoundVisual::Spectrogram, "Spectrogram"),
        (SoundVisual::Spectrum, "Spectrum"),
        (SoundVisual::Pro, "Pro"),
        (SoundVisual::Loudness, "Loudness"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            SoundVisual::Waveform => "waveform",
            SoundVisual::Spectrogram => "spectrogram",
            SoundVisual::Spectrum => "spectrum",
            SoundVisual::Pro => "pro",
            SoundVisual::Loudness => "loudness",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "waveform" => Some(SoundVisual::Waveform),
            "spectrogram" => Some(SoundVisual::Spectrogram),
            "spectrum" => Some(SoundVisual::Spectrum),
            "pro" | "proq" | "pro-q" | "analyser" | "analyzer" => Some(SoundVisual::Pro),
            "loudness" | "envelope" => Some(SoundVisual::Loudness),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundVisualMode {
    /// Uses your UI accent colour (plus optional loudness pulse).
    #[default]
    Studio,
    /// Accent colour follows the live frequency centroid & loudness.
    Reactive,
}

impl SoundVisualMode {
    pub const ALL: [(SoundVisualMode, &'static str); 2] = [(SoundVisualMode::Studio, "Studio"), (SoundVisualMode::Reactive, "Reactive")];

    pub fn code(self) -> &'static str {
        match self {
            SoundVisualMode::Studio => "studio",
            SoundVisualMode::Reactive => "reactive",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "studio" => Some(SoundVisualMode::Studio),
            "reactive" => Some(SoundVisualMode::Reactive),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReactivePalette {
    /// Warm red/amber bass through emerald/cyan mids to violet highs.
    #[default]
    Spectrum,
    /// Deep indigo through crimson and orange to warm white.
    Thermal,
    /// Electric cyan to magenta and violet.
    Neon,
    /// Shifts around the chosen UI accent colour.
    Accent,
}

impl ReactivePalette {
    pub const ALL: [(ReactivePalette, &'static str); 4] = [
        (ReactivePalette::Spectrum, "Spectrum"),
        (ReactivePalette::Thermal, "Thermal"),
        (ReactivePalette::Neon, "Neon"),
        (ReactivePalette::Accent, "Accent"),
    ];

    pub fn code(self) -> &'static str {
        match self {
            ReactivePalette::Spectrum => "spectrum",
            ReactivePalette::Thermal => "thermal",
            ReactivePalette::Neon => "neon",
            ReactivePalette::Accent => "accent",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "spectrum" => Some(ReactivePalette::Spectrum),
            "thermal" => Some(ReactivePalette::Thermal),
            "neon" => Some(ReactivePalette::Neon),
            "accent" => Some(ReactivePalette::Accent),
            _ => None,
        }
    }
}

/// Themable sound player effects and visualiser look.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundFx {
    pub visual: SoundVisual,
    pub mode: SoundVisualMode,
    pub pulse: bool,
    pub pulse_strength: f32,
    pub glow_scan: bool,
    pub scan_fade_s: f32,
    pub reactive_palette: ReactivePalette,
    pub analyser_fill: f32,
    pub analyser_trail: bool,
    pub analyser_peak_hold: bool,
    pub analyser_hold_frames: u32,
    /// Perceptual tilt in dB/octave around 1 kHz for Pro & Spectrum views (Pro-Q style, 0 = flat, 3-4.5 = pink-flat).
    pub analyser_tilt: f32,
}

pub const SCAN_FADE_RANGE: (f32, f32) = (0.2, 2.5);
pub const ANALYSER_FILL_RANGE: (f32, f32) = (0.0, 0.6);
pub const HOLD_FRAMES_RANGE: (u32, u32) = (0, 90);
pub const ANALYSER_TILT_RANGE: (f32, f32) = (0.0, 6.0);

impl Default for SoundFx {
    fn default() -> Self {
        SoundFx {
            visual: SoundVisual::Waveform,
            mode: SoundVisualMode::Studio,
            pulse: true,
            pulse_strength: 0.65,
            glow_scan: true,
            scan_fade_s: 0.9,
            reactive_palette: ReactivePalette::Spectrum,
            analyser_fill: 0.30,
            analyser_trail: true,
            analyser_peak_hold: true,
            analyser_hold_frames: 30,
            analyser_tilt: 3.0,
        }
    }
}

impl SoundFx {
    pub fn from_json(v: &Value) -> Self {
        let d = SoundFx::default();
        let legacy_analyser = v["mode"].as_str().is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "analyser" | "analyzer"));
        let visual = v["visual"].as_str().and_then(SoundVisual::from_code).unwrap_or(if legacy_analyser { SoundVisual::Pro } else { d.visual });
        SoundFx {
            visual,
            mode: v["mode"].as_str().and_then(SoundVisualMode::from_code).unwrap_or(d.mode),
            pulse: v["pulse"].as_bool().unwrap_or(d.pulse),
            pulse_strength: (v["pulse_strength"].as_f64().unwrap_or(d.pulse_strength as f64) as f32).clamp(0.0, 1.0),
            glow_scan: v["glow_scan"].as_bool().unwrap_or(d.glow_scan),
            scan_fade_s: (v["scan_fade_s"].as_f64().unwrap_or(d.scan_fade_s as f64) as f32).clamp(SCAN_FADE_RANGE.0, SCAN_FADE_RANGE.1),
            reactive_palette: v["reactive_palette"].as_str().and_then(ReactivePalette::from_code).unwrap_or(d.reactive_palette),
            analyser_fill: (v["analyser_fill"].as_f64().unwrap_or(d.analyser_fill as f64) as f32).clamp(ANALYSER_FILL_RANGE.0, ANALYSER_FILL_RANGE.1),
            analyser_trail: v["analyser_trail"].as_bool().unwrap_or(d.analyser_trail),
            analyser_peak_hold: v["analyser_peak_hold"].as_bool().unwrap_or(d.analyser_peak_hold),
            analyser_hold_frames: (v["analyser_hold_frames"].as_u64().unwrap_or(d.analyser_hold_frames as u64) as u32).clamp(HOLD_FRAMES_RANGE.0, HOLD_FRAMES_RANGE.1),
            analyser_tilt: (v["analyser_tilt"].as_f64().unwrap_or(d.analyser_tilt as f64) as f32).clamp(ANALYSER_TILT_RANGE.0, ANALYSER_TILT_RANGE.1),
        }
    }
}

/// A named set of filters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedSearch {
    pub name: String,
    pub text: String,
    /// IWI format code and map type (0 = 2D, 1 = cube), as stored in the files.
    pub format: Option<u8>,
    pub map: Option<u8>,
    pub alpha: Option<bool>,
    pub dupes: bool,
    pub favourites: bool,
}

// ------------------------------------------------------------------------- tabs, lists, layout

/// The browser's tabs. One identity for the tab bar, the dispatch, the environment hooks and the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TabId {
    Images,
    Models,
    Animations,
    Weapons,
    Maps,
    Materials,
    Sounds,
    Effects,
    Data,
}

impl TabId {
    pub const ALL: [TabId; 9] = [
        TabId::Images,
        TabId::Models,
        TabId::Animations,
        TabId::Weapons,
        TabId::Maps,
        TabId::Materials,
        TabId::Sounds,
        TabId::Effects,
        TabId::Data,
    ];

    pub fn code(self) -> &'static str {
        match self {
            TabId::Images => "images",
            TabId::Models => "models",
            TabId::Animations => "animations",
            TabId::Weapons => "weapons",
            TabId::Maps => "maps",
            TabId::Materials => "materials",
            TabId::Sounds => "sounds",
            TabId::Effects => "effects",
            TabId::Data => "data",
        }
    }

    /// The code, plus the spellings older settings and the environment hooks used.
    pub fn from_code(s: &str) -> Option<TabId> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "images" => TabId::Images,
            "models" => TabId::Models,
            "animations" | "anims" | "animation" => TabId::Animations,
            "weapons" => TabId::Weapons,
            "maps" => TabId::Maps,
            "materials" => TabId::Materials,
            "sounds" => TabId::Sounds,
            "effects" => TabId::Effects,
            "data" => TabId::Data,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            TabId::Images => "Images",
            TabId::Models => "Models",
            TabId::Animations => "Animations",
            TabId::Weapons => "Weapons",
            TabId::Maps => "Maps",
            TabId::Materials => "Materials",
            TabId::Sounds => "Sounds",
            TabId::Effects => "Effects",
            TabId::Data => "Scripts & Tables",
        }
    }
}

/// Top-level task-oriented SDK workspaces (`Ctrl+1..5`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SdkWorkspace {
    #[default]
    Library,
    World,
    Weapons,
    FxAudio,
    BuildZone,
}

impl SdkWorkspace {
    pub const ALL: [Self; 5] = [
        Self::Library,
        Self::World,
        Self::Weapons,
        Self::FxAudio,
        Self::BuildZone,
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::World => "world",
            Self::Weapons => "weapons",
            Self::FxAudio => "fx_audio",
            Self::BuildZone => "build",
        }
    }

    #[must_use]
    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "library" | "assets" | "browser" => Some(Self::Library),
            "world" | "map" | "maps" | "radiant" => Some(Self::World),
            "weapons" | "weapon" => Some(Self::Weapons),
            "fx_audio" | "fx" | "audio" => Some(Self::FxAudio),
            "build" | "zone" | "linker" | "project" => Some(Self::BuildZone),
            _ => None,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Library => "Library",
            Self::World => "World",
            Self::Weapons => "Weapons",
            Self::FxAudio => "FX & Audio",
            Self::BuildZone => "Build & Zone",
        }
    }

    #[must_use]
    pub const fn shortcut_hint(self) -> &'static str {
        match self {
            Self::Library => "Ctrl+1",
            Self::World => "Ctrl+2",
            Self::Weapons => "Ctrl+3",
            Self::FxAudio => "Ctrl+4",
            Self::BuildZone => "Ctrl+5",
        }
    }

    /// Sub-mode tabs belonging to this workspace (`BuildZone` has its own dedicated 3-column workbench).
    #[must_use]
    pub const fn modes(self) -> &'static [TabId] {
        match self {
            Self::Library => &[
                TabId::Images,
                TabId::Materials,
                TabId::Models,
                TabId::Animations,
                TabId::Data,
            ],
            Self::World => &[TabId::Maps],
            Self::Weapons => &[TabId::Weapons],
            Self::FxAudio => &[TabId::Effects, TabId::Sounds],
            Self::BuildZone => &[],
        }
    }

    /// Maps an asset `TabId` to its owning top-level SDK workspace.
    #[must_use]
    pub const fn for_tab(tab: TabId) -> Self {
        match tab {
            TabId::Images
            | TabId::Materials
            | TabId::Models
            | TabId::Animations
            | TabId::Data => Self::Library,
            TabId::Maps => Self::World,
            TabId::Weapons => Self::Weapons,
            TabId::Effects | TabId::Sounds => Self::FxAudio,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Rows,
    Format,
}

impl SortKey {
    pub fn code(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Rows => "rows",
            SortKey::Format => "format",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "name" => SortKey::Name,
            "size" | "bytes" => SortKey::Size,
            "rows" | "tris" | "triangles" => SortKey::Rows,
            "format" => SortKey::Format,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Size => "Size",
            SortKey::Rows => "Rows",
            SortKey::Format => "Format",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    pub fn code(self) -> &'static str {
        match self {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "asc" | "ascending" => SortDir::Asc,
            "desc" | "descending" => SortDir::Desc,
            _ => return None,
        })
    }
}

/// The search box and sort order of one list tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListPrefs {
    pub query: String,
    pub sort: SortKey,
    pub dir: SortDir,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStrip {
    #[default]
    Top,
    Bottom,
}

impl TabStrip {
    pub fn code(self) -> &'static str {
        match self {
            TabStrip::Top => "top",
            TabStrip::Bottom => "bottom",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Some(TabStrip::Top),
            "bottom" => Some(TabStrip::Bottom),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TabStrip::Top => "Top",
            TabStrip::Bottom => "Bottom",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    Left,
    #[default]
    Right,
}

impl Side {
    pub fn code(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "left" => Some(Side::Left),
            "right" => Some(Side::Right),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Side::Left => "Left",
            Side::Right => "Right",
        }
    }
}

/// Panel placement and sizes.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutPrefs {
    pub tab_strip: TabStrip,
    pub details_open: bool,
    pub details_side: Side,
    pub details_width: f32,
    pub map_zones_open: bool,
    pub map_zones_width: f32,
}

pub const DETAILS_WIDTH_RANGE: (f32, f32) = (200.0, 1200.0);
pub const ZONES_WIDTH_RANGE: (f32, f32) = (200.0, 800.0);

impl Default for LayoutPrefs {
    fn default() -> Self {
        LayoutPrefs { tab_strip: TabStrip::Top, details_open: true, details_side: Side::Right, details_width: 460.0, map_zones_open: true, map_zones_width: 380.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Superseded by `theme`; read only by the migration reader.
    pub dark: bool,
    /// The accent when the user chose one; the theme's accent otherwise.
    pub accent: [u8; 3],
    pub accent_override: bool,
    pub theme: String,
    pub high_contrast: bool,
    /// The theme to return to when the high-contrast toggle is switched off.
    pub theme_before_hc: Option<String>,
    pub ui_scale: f32,
    /// Thumbnail edge in pixels.
    pub thumb: u32,
    pub grid_bg: GridBackground,
    /// Most recent first.
    pub recent: Vec<String>,
    /// Most recent SDK project workspace folders first.
    pub recent_projects: Vec<String>,
    /// Image names (lowercase).
    pub favourites: BTreeSet<String>,
    pub searches: Vec<SavedSearch>,
    /// The format the Export button of an image writes, and how normal maps are repaired on the way out.
    pub image_format: crate::imgexport::ImageFormat,
    pub normal_fix: crate::imgexport::NormalFix,
    /// How the mouse moves the camera of the model and map viewers.
    pub camera_style: crate::viewer::CameraStyle,
    /// Preferred 3D viewport rendering backend (`D3D9`, `D3D11`, or `wgpu`).
    pub renderer: crate::render_scene::RenderBackend,
    /// Sound player visualiser and reactive theme options.
    pub sound_fx: SoundFx,
    /// The tab shown at startup.
    pub last_tab: TabId,
    /// The tab bar's order; always a permutation of `TabId::ALL`.
    pub tab_order: Vec<TabId>,
    pub layout: LayoutPrefs,
    /// Per-tab search and sort.
    pub lists: std::collections::BTreeMap<TabId, ListPrefs>,
    /// The user's own marker colours, on top of the theme.
    pub marker_overrides: crate::theme::MarkerOverrides,
}

pub const MAX_RECENT: usize = 10;
pub const THUMB_RANGE: (u32, u32) = (64, 256);
pub const SCALE_RANGE: (f32, f32) = (0.75, 2.0);
pub const ACCENTS: [([u8; 3], &str); 6] = [([90, 170, 255], "Blue"), ([80, 200, 140], "Green"), ([240, 170, 60], "Amber"), ([230, 90, 90], "Red"), ([180, 120, 240], "Violet"), ([120, 200, 230], "Cyan")];

fn all_lists() -> std::collections::BTreeMap<TabId, ListPrefs> {
    TabId::ALL.iter().map(|&t| (t, ListPrefs::default())).collect()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            dark: true,
            accent: ACCENTS[0].0,
            accent_override: false,
            theme: "dark".into(),
            high_contrast: false,
            theme_before_hc: None,
            ui_scale: 1.0,
            thumb: 128,
            grid_bg: GridBackground::Dark,
            recent: Vec::new(),
            recent_projects: Vec::new(),
            favourites: BTreeSet::new(),
            searches: Vec::new(),
            image_format: Default::default(),
            normal_fix: Default::default(),
            camera_style: Default::default(),
            renderer: Default::default(),
            sound_fx: Default::default(),
            last_tab: TabId::Images,
            tab_order: TabId::ALL.to_vec(),
            layout: LayoutPrefs::default(),
            lists: all_lists(),
            marker_overrides: Default::default(),
        }
    }
}

/// `<config_dir>/atlas.ini`.
pub fn config_path() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("atlas.ini"))
}

/// The JSON settings of older versions, read once to fill in `atlas.ini`.
pub fn legacy_config_path() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("settings.json"))
}

// ---- INI value helpers (clamping, like the JSON reader) ------------------------------------------------------

pub fn get_f32(ini: &Ini, section: &str, key: &str, default: f32, range: (f32, f32)) -> f32 {
    ini.get(section, key).and_then(|s| s.trim().parse::<f32>().ok()).map(|v| v.clamp(range.0, range.1)).unwrap_or(default)
}

pub fn get_u32(ini: &Ini, section: &str, key: &str, default: u32, range: (u32, u32)) -> u32 {
    ini.get(section, key).and_then(|s| s.trim().parse::<u32>().ok()).map(|v| v.clamp(range.0, range.1)).unwrap_or(default)
}

pub fn get_bool(ini: &Ini, section: &str, key: &str, default: bool) -> bool {
    match ini.get(section, key).map(|s| s.trim().to_ascii_lowercase()) {
        Some(v) if matches!(v.as_str(), "true" | "yes" | "on" | "1") => true,
        Some(v) if matches!(v.as_str(), "false" | "no" | "off" | "0") => false,
        _ => default,
    }
}

fn color_component(s: &str) -> Option<u8> {
    s.trim().parse::<i64>().ok().map(|v| v.clamp(0, 255) as u8)
}

pub fn parse_rgb(text: &str) -> Option<[u8; 3]> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() != 3 {
        return None;
    }
    Some([color_component(parts[0])?, color_component(parts[1])?, color_component(parts[2])?])
}

pub fn parse_rgba(text: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = text.split(',').collect();
    match parts.len() {
        3 => parse_rgb(text).map(|c| [c[0], c[1], c[2], 255]),
        4 => Some([color_component(parts[0])?, color_component(parts[1])?, color_component(parts[2])?, color_component(parts[3])?]),
        _ => None,
    }
}

fn fmt_rgba(c: [u8; 4]) -> String {
    format!("{},{},{},{}", c[0], c[1], c[2], c[3])
}

fn fmt_rgb(c: [u8; 3]) -> String {
    format!("{},{},{}", c[0], c[1], c[2])
}

impl Settings {
    /// Reads `atlas.ini`. Missing: the JSON settings of an older version are read once and written to `atlas.ini`
    /// (the old file is left in place); failing that, the defaults.
    pub fn load(path: &Path) -> Settings {
        if let Ok(text) = std::fs::read_to_string(path) {
            return Settings::from_ini(&Ini::parse(&text));
        }
        let legacy = path.parent().map(|d| d.join("settings.json"));
        if let Some(read) = legacy.and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            let settings = Settings::from_json(&read);
            let _ = settings.save(path);
            return settings;
        }
        Settings::default()
    }

    /// Writes `atlas.ini` atomically (temporary file, then rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, self.to_ini().to_string())?;
        std::fs::rename(&tmp, path)
    }

    pub fn to_ini(&self) -> Ini {
        let mut ini = Ini::default();
        ini.set("general", "theme", self.theme.clone());
        ini.set("general", "high_contrast", self.high_contrast.to_string());
        if let Some(prev) = &self.theme_before_hc {
            ini.set("general", "theme_before_hc", prev.clone());
        }
        if self.accent_override {
            ini.set("general", "accent", fmt_rgb(self.accent));
        }
        ini.set("general", "ui_scale", self.ui_scale.to_string());
        ini.set("general", "last_tab", self.last_tab.code().to_string());
        ini.set("general", "tab_order", self.tab_order.iter().map(|t| t.code()).collect::<Vec<_>>().join(","));
        ini.set("images", "thumb", self.thumb.to_string());
        ini.set("images", "grid_background", self.grid_bg.code().to_string());
        ini.set("images", "image_format", self.image_format.code().to_string());
        ini.set("images", "normal_fix", self.normal_fix.code().to_string());
        ini.set("viewers", "camera_style", self.camera_style.code().to_string());
        ini.set("viewers", "renderer", self.renderer.code().to_string());

        ini.set("layout", "tab_strip", self.layout.tab_strip.code().to_string());
        ini.set("layout", "details_open", self.layout.details_open.to_string());
        ini.set("layout", "details_side", self.layout.details_side.code().to_string());
        ini.set("layout", "details_width", self.layout.details_width.to_string());
        ini.set("layout", "map_zones_open", self.layout.map_zones_open.to_string());
        ini.set("layout", "map_zones_width", self.layout.map_zones_width.to_string());

        for (&tab, prefs) in &self.lists {
            ini.set("lists", &format!("{}_sort", tab.code()), prefs.sort.code().to_string());
            ini.set("lists", &format!("{}_dir", tab.code()), prefs.dir.code().to_string());
            ini.set("lists", &format!("{}_query", tab.code()), prefs.query.clone());
        }

        self.sound_fx.write_ini(&mut ini, "sound");

        for r in &self.recent {
            ini.append("recent", "path", r.clone());
        }
        for r in &self.recent_projects {
            ini.append("recent_projects", "path", r.clone());
        }
        for f in &self.favourites {
            ini.append("favourites", "fav", f.clone());
        }
        for s in &self.searches {
            let section = format!("search:{}", s.name);
            ini.set(&section, "text", s.text.clone());
            if let Some(f) = s.format {
                ini.set(&section, "format", f.to_string());
            }
            if let Some(m) = s.map {
                ini.set(&section, "map", m.to_string());
            }
            if let Some(a) = s.alpha {
                ini.set(&section, "alpha", a.to_string());
            }
            ini.set(&section, "dupes", s.dupes.to_string());
            ini.set(&section, "favourites", s.favourites.to_string());
        }

        let over = &self.marker_overrides;
        for (name, c) in &over.colors {
            ini.set("markers", name, fmt_rgba(*c));
        }
        for (class, c) in &over.entity_class {
            ini.set("markers", &format!("entity_class.{class}"), fmt_rgba(*c));
        }
        if let Some(r) = over.entity_radius {
            ini.set("markers", "entity_radius", r.to_string());
        }
        if let Some(palette) = &over.surface_palette {
            for c in palette {
                ini.append("markers", "surface_palette", fmt_rgb(*c));
            }
        }
        ini
    }

    pub fn from_ini(ini: &Ini) -> Settings {
        let d = Settings::default();
        let accent = ini.get("general", "accent").and_then(parse_rgb);
        let ui_scale = get_f32(ini, "general", "ui_scale", d.ui_scale, SCALE_RANGE);
        let layout = LayoutPrefs {
            tab_strip: ini.get("layout", "tab_strip").and_then(TabStrip::from_code).unwrap_or(d.layout.tab_strip),
            details_open: get_bool(ini, "layout", "details_open", d.layout.details_open),
            details_side: ini.get("layout", "details_side").and_then(Side::from_code).unwrap_or(d.layout.details_side),
            details_width: get_f32(ini, "layout", "details_width", d.layout.details_width, DETAILS_WIDTH_RANGE),
            map_zones_open: get_bool(ini, "layout", "map_zones_open", d.layout.map_zones_open),
            map_zones_width: get_f32(ini, "layout", "map_zones_width", d.layout.map_zones_width, ZONES_WIDTH_RANGE),
        };
        let tab_order = normalize_tab_order(ini.get("general", "tab_order").unwrap_or(""));
        let mut lists = all_lists();
        for (&tab, prefs) in lists.iter_mut() {
            let code = tab.code();
            prefs.sort = ini.get("lists", &format!("{code}_sort")).and_then(SortKey::from_code).unwrap_or(prefs.sort);
            prefs.dir = ini.get("lists", &format!("{code}_dir")).and_then(SortDir::from_code).unwrap_or(prefs.dir);
            prefs.query = ini.get("lists", &format!("{code}_query")).unwrap_or("").to_string();
        }
        let mut marker_overrides = crate::theme::MarkerOverrides::default();
        for (key, value) in ini.entries("markers") {
            if key == "entity_radius" {
                if let Ok(r) = value.trim().parse::<f32>() {
                    marker_overrides.entity_radius = Some(r.clamp(1.0, 200.0));
                }
            } else if key == "surface_palette" {
                let palette = marker_overrides.surface_palette.get_or_insert_with(Vec::new);
                if let Some(c) = parse_rgb(value) {
                    palette.push(c);
                }
            } else if let Some(class) = key.strip_prefix("entity_class.") {
                if let Some(c) = parse_rgba(value) {
                    marker_overrides.entity_class.insert(class.to_string(), c);
                }
            } else if let Some(c) = parse_rgba(value) {
                marker_overrides.colors.insert(key.clone(), c);
            }
        }
        let mut searches: Vec<SavedSearch> = ini
            .sections_with_prefix("search:")
            .into_iter()
            .map(|section| SavedSearch {
                name: section.trim_start_matches("search:").to_string(),
                text: ini.get(section, "text").unwrap_or("").to_string(),
                format: ini.get(section, "format").and_then(|s| s.trim().parse::<u8>().ok()),
                map: ini.get(section, "map").and_then(|s| s.trim().parse::<u8>().ok()),
                alpha: ini.get(section, "alpha").and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => Some(true),
                    "false" | "0" | "no" => Some(false),
                    _ => None,
                }),
                dupes: get_bool(ini, section, "dupes", false),
                favourites: get_bool(ini, section, "favourites", false),
            })
            .collect();
        searches.sort_by(|a, b| a.name.cmp(&b.name));
        let mut recent: Vec<String> = ini.get_all("recent", "path").into_iter().map(str::to_string).collect();
        recent.truncate(MAX_RECENT);
        let mut recent_projects: Vec<String> = ini.get_all("recent_projects", "path").into_iter().map(str::to_string).collect();
        recent_projects.truncate(MAX_RECENT);
        let theme = ini.get("general", "theme").filter(|t| !t.trim().is_empty()).unwrap_or(&d.theme).to_string();
        Settings {
            dark: theme == "dark",
            accent: accent.unwrap_or(d.accent),
            accent_override: accent.is_some(),
            theme,
            high_contrast: get_bool(ini, "general", "high_contrast", d.high_contrast),
            theme_before_hc: ini.get("general", "theme_before_hc").map(str::to_string),
            ui_scale,
            thumb: get_u32(ini, "images", "thumb", d.thumb, THUMB_RANGE),
            grid_bg: ini.get("images", "grid_background").and_then(GridBackground::from_code).unwrap_or(d.grid_bg),
            recent,
            recent_projects,
            favourites: ini.get_all("favourites", "fav").into_iter().map(str::to_string).collect(),
            searches,
            image_format: ini.get("images", "image_format").and_then(crate::imgexport::ImageFormat::from_code).unwrap_or(d.image_format),
            normal_fix: ini.get("images", "normal_fix").and_then(crate::imgexport::NormalFix::from_code).unwrap_or(d.normal_fix),
            camera_style: ini.get("viewers", "camera_style").and_then(crate::viewer::CameraStyle::from_code).unwrap_or(d.camera_style),
            renderer: ini.get("viewers", "renderer").and_then(crate::render_scene::RenderBackend::from_code).unwrap_or(d.renderer),
            sound_fx: SoundFx::from_ini(ini, "sound"),
            last_tab: ini.get("general", "last_tab").and_then(TabId::from_code).unwrap_or(d.last_tab),
            tab_order,
            layout,
            lists,
            marker_overrides,
        }
    }

    /// The JSON settings of older versions: read once by `load`, never written.
    pub fn from_json(v: &Value) -> Settings {
        let d = Settings::default();
        let strings = |k: &str| -> Vec<String> { v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default() };
        let accent = v["accent"].as_array().and_then(|a| (a.len() == 3).then(|| [0, 1, 2].map(|i| a[i].as_u64().unwrap_or(0).min(255) as u8))).unwrap_or(d.accent);
        let mut recent = strings("recent");
        recent.truncate(MAX_RECENT);
        let dark = v["dark"].as_bool().unwrap_or(d.dark);
        Settings {
            dark,
            theme: if dark { "dark".into() } else { "light".into() },
            accent,
            accent_override: v["accent"].is_array(),
            ui_scale: (v["ui_scale"].as_f64().unwrap_or(d.ui_scale as f64) as f32).clamp(SCALE_RANGE.0, SCALE_RANGE.1),
            thumb: (v["thumb"].as_u64().unwrap_or(d.thumb as u64) as u32).clamp(THUMB_RANGE.0, THUMB_RANGE.1),
            grid_bg: v["grid_background"].as_str().and_then(GridBackground::from_code).unwrap_or(d.grid_bg),
            recent,
            image_format: v["image_format"].as_str().and_then(crate::imgexport::ImageFormat::from_code).unwrap_or(d.image_format),
            normal_fix: v["normal_fix"].as_str().and_then(crate::imgexport::NormalFix::from_code).unwrap_or(d.normal_fix),
            camera_style: v["camera_style"].as_str().and_then(crate::viewer::CameraStyle::from_code).unwrap_or(d.camera_style),
            renderer: v["renderer"].as_str().and_then(crate::render_scene::RenderBackend::from_code).unwrap_or(d.renderer),
            sound_fx: SoundFx::from_json(&v["sound_fx"]),
            favourites: strings("favourites").into_iter().collect(),
            searches: v["searches"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            Some(SavedSearch {
                                name: s["name"].as_str()?.to_string(),
                                text: s["text"].as_str().unwrap_or("").to_string(),
                                format: s["format"].as_u64().map(|x| x as u8),
                                map: s["map"].as_u64().map(|x| x as u8),
                                alpha: s["alpha"].as_bool(),
                                dupes: s["dupes"].as_bool().unwrap_or(false),
                                favourites: s["favourites"].as_bool().unwrap_or(false),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            ..d
        }
    }

    /// Moves a folder to the top of the recent list.
    pub fn add_recent(&mut self, dir: &Path) {
        let s = dir.display().to_string();
        self.recent.retain(|r| *r != s);
        self.recent.insert(0, s);
        self.recent.truncate(MAX_RECENT);
    }

    /// Moves a project workspace folder to the top of the recent projects list.
    pub fn add_recent_project(&mut self, dir: &Path) {
        let s = dir.display().to_string();
        self.recent_projects.retain(|r| *r != s);
        self.recent_projects.insert(0, s);
        self.recent_projects.truncate(MAX_RECENT);
    }

    /// Toggles an image's favourite mark; returns whether it is now a favourite.
    pub fn toggle_favourite(&mut self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        if !self.favourites.remove(&n) {
            self.favourites.insert(n);
            return true;
        }
        false
    }

    pub fn is_favourite(&self, name: &str) -> bool {
        self.favourites.contains(&name.to_ascii_lowercase())
    }

    /// Saves (or replaces) a search under its name.
    pub fn save_search(&mut self, s: SavedSearch) {
        match self.searches.iter_mut().find(|x| x.name == s.name) {
            Some(old) => *old = s,
            None => self.searches.push(s),
        }
    }

    /// The search and sort of one tab (always present after `from_ini`/`default`).
    pub fn list_prefs(&self, tab: TabId) -> &ListPrefs {
        self.lists.get(&tab).expect("every tab has list preferences")
    }

    pub fn list_prefs_mut(&mut self, tab: TabId) -> &mut ListPrefs {
        self.lists.entry(tab).or_default()
    }
}

/// Splits a comma list of tab codes: unknown entries dropped, duplicates dropped, missing tabs appended in `ALL` order.
pub fn normalize_tab_order(text: &str) -> Vec<TabId> {
    let mut out: Vec<TabId> = Vec::new();
    for part in text.split(',') {
        if let Some(tab) = TabId::from_code(part) {
            if !out.contains(&tab) {
                out.push(tab);
            }
        }
    }
    for tab in TabId::ALL {
        if !out.contains(&tab) {
            out.push(tab);
        }
    }
    out
}

impl SoundFx {
    fn write_ini(&self, ini: &mut Ini, section: &str) {
        ini.set(section, "visual", self.visual.code().to_string());
        ini.set(section, "mode", self.mode.code().to_string());
        ini.set(section, "pulse", self.pulse.to_string());
        ini.set(section, "pulse_strength", self.pulse_strength.to_string());
        ini.set(section, "glow_scan", self.glow_scan.to_string());
        ini.set(section, "scan_fade_s", self.scan_fade_s.to_string());
        ini.set(section, "reactive_palette", self.reactive_palette.code().to_string());
        ini.set(section, "analyser_fill", self.analyser_fill.to_string());
        ini.set(section, "analyser_trail", self.analyser_trail.to_string());
        ini.set(section, "analyser_peak_hold", self.analyser_peak_hold.to_string());
        ini.set(section, "analyser_hold_frames", self.analyser_hold_frames.to_string());
        ini.set(section, "analyser_tilt", self.analyser_tilt.to_string());
    }

    fn from_ini(ini: &Ini, section: &str) -> SoundFx {
        let d = SoundFx::default();
        let legacy_analyser = ini.get(section, "mode").is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "analyser" | "analyzer"));
        let visual = ini.get(section, "visual").and_then(SoundVisual::from_code).unwrap_or(if legacy_analyser { SoundVisual::Pro } else { d.visual });
        SoundFx {
            visual,
            mode: ini.get(section, "mode").and_then(SoundVisualMode::from_code).unwrap_or(d.mode),
            pulse: get_bool(ini, section, "pulse", d.pulse),
            pulse_strength: get_f32(ini, section, "pulse_strength", d.pulse_strength, (0.0, 1.0)),
            glow_scan: get_bool(ini, section, "glow_scan", d.glow_scan),
            scan_fade_s: get_f32(ini, section, "scan_fade_s", d.scan_fade_s, SCAN_FADE_RANGE),
            reactive_palette: ini.get(section, "reactive_palette").and_then(ReactivePalette::from_code).unwrap_or(d.reactive_palette),
            analyser_fill: get_f32(ini, section, "analyser_fill", d.analyser_fill, ANALYSER_FILL_RANGE),
            analyser_trail: get_bool(ini, section, "analyser_trail", d.analyser_trail),
            analyser_peak_hold: get_bool(ini, section, "analyser_peak_hold", d.analyser_peak_hold),
            analyser_hold_frames: get_u32(ini, section, "analyser_hold_frames", d.analyser_hold_frames, HOLD_FRAMES_RANGE),
            analyser_tilt: get_f32(ini, section, "analyser_tilt", d.analyser_tilt, ANALYSER_TILT_RANGE),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ini::Ini;
    use serde_json::json;

    fn sample() -> Settings {
        let mut s = Settings { dark: false, theme: "light".into(), accent: [1, 2, 3], accent_override: true, ui_scale: 1.25, thumb: 192, grid_bg: GridBackground::Checker, ..Default::default() };
        s.add_recent(Path::new("D:/a"));
        s.add_recent(Path::new("D:/b"));
        s.add_recent_project(Path::new("D:/projects/codol_mod"));
        s.toggle_favourite("Falloff_Linear");
        s.save_search(SavedSearch { name: "icons".into(), text: "icon".into(), format: Some(13), map: Some(0), alpha: Some(true), dupes: true, favourites: false });
        s.last_tab = TabId::Sounds;
        s.tab_order = normalize_tab_order("sounds,images");
        s.layout = LayoutPrefs { tab_strip: TabStrip::Bottom, details_open: false, details_side: Side::Left, details_width: 512.0, map_zones_open: false, map_zones_width: 300.0 };
        let prefs = s.list_prefs_mut(TabId::Images);
        (prefs.query, prefs.sort, prefs.dir) = ("icon".into(), SortKey::Size, SortDir::Desc);
        s.marker_overrides.colors.insert("static_model".into(), [255, 0, 255, 255]);
        s.marker_overrides.entity_class.insert("trigger_multiple".into(), [1, 2, 3, 4]);
        s.marker_overrides.entity_radius = Some(22.0);
        s.marker_overrides.surface_palette = Some(vec![[1, 2, 3], [4, 5, 6]]);
        s.high_contrast = true;
        s.theme_before_hc = Some("dark".into());
        s.renderer = crate::render_scene::RenderBackend::D3d11;
        s
    }

    #[test]
    fn settings_survive_a_save_and_load() {
        let s = sample();
        assert_eq!(Settings::from_ini(&s.to_ini()), s);
        let path = std::env::temp_dir().join(format!("atlas-settings-{}.ini", std::process::id()));
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_or_damaged_file_gives_the_defaults_and_values_are_clamped() {
        assert_eq!(Settings::load(Path::new("/nonexistent/atlas.ini")), Settings::default());
        let ini = Ini::parse("[general]\nui_scale = 9\n[images]\nthumb = 5\naccent = 1,2\n[layout]\ndetails_width = 10\n");
        let s = Settings::from_ini(&ini);
        assert_eq!((s.ui_scale, s.thumb, s.accent, s.grid_bg, s.layout.details_width), (SCALE_RANGE.1, THUMB_RANGE.0, Settings::default().accent, GridBackground::Dark, DETAILS_WIDTH_RANGE.0));
        assert!(!s.accent_override);
        let fx = SoundFx::from_json(&json!({"mode": "analyser", "pulse_strength": 5.0, "scan_fade_s": 0.0, "reactive_palette": "neon", "analyser_fill": 9.0, "analyser_hold_frames": 999, "analyser_tilt": 20.0}));
        assert_eq!(fx.visual, SoundVisual::Pro);
        assert_eq!(SoundVisual::from_code("pro"), Some(SoundVisual::Pro));
        assert_eq!(SoundVisual::from_code("pro-q"), Some(SoundVisual::Pro));
        assert_eq!(SoundVisual::from_code("proq"), Some(SoundVisual::Pro));
        assert_eq!(fx.mode, SoundVisualMode::Studio);
        assert_eq!(fx.reactive_palette, ReactivePalette::Neon);
        assert_eq!(
            (fx.pulse_strength, fx.scan_fade_s, fx.analyser_fill, fx.analyser_hold_frames, fx.analyser_tilt),
            (1.0, SCAN_FADE_RANGE.0, ANALYSER_FILL_RANGE.1, HOLD_FRAMES_RANGE.1, ANALYSER_TILT_RANGE.1)
        );
    }

    #[test]
    fn recent_folders_are_unique_newest_first_and_capped() {
        let mut s = Settings::default();
        for i in 0..15 {
            s.add_recent(Path::new(&format!("D:/dir{i}")));
        }
        s.add_recent(Path::new("D:/dir10"));
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0], "D:/dir10");
        assert_eq!(s.recent.iter().filter(|r| *r == "D:/dir10").count(), 1);
    }

    #[test]
    fn favourites_toggle_without_regard_to_case() {
        let mut s = Settings::default();
        assert!(s.toggle_favourite("A_B"));
        assert!(s.is_favourite("a_b"));
        assert!(!s.toggle_favourite("a_B"));
        assert!(!s.is_favourite("a_b"));
    }

    #[test]
    fn the_tab_order_is_normalized() {
        assert_eq!(normalize_tab_order("sounds,images,sounds,nonsense"), vec![TabId::Sounds, TabId::Images, TabId::Models, TabId::Animations, TabId::Weapons, TabId::Maps, TabId::Materials, TabId::Effects, TabId::Data]);
        assert_eq!(normalize_tab_order(""), TabId::ALL.to_vec());
        assert_eq!(TabId::from_code("anims"), Some(TabId::Animations));
    }

    #[test]
    fn sdk_workspaces_cover_every_tab_and_round_trip_codes() {
        for ws in SdkWorkspace::ALL {
            assert_eq!(SdkWorkspace::from_code(ws.code()), Some(ws));
            assert!(!ws.label().is_empty());
        }
        assert_eq!(SdkWorkspace::for_tab(TabId::Images), SdkWorkspace::Library);
        assert_eq!(SdkWorkspace::for_tab(TabId::Materials), SdkWorkspace::Library);
        assert_eq!(SdkWorkspace::for_tab(TabId::Models), SdkWorkspace::Library);
        assert_eq!(SdkWorkspace::for_tab(TabId::Animations), SdkWorkspace::Library);
        assert_eq!(SdkWorkspace::for_tab(TabId::Data), SdkWorkspace::Library);
        assert_eq!(SdkWorkspace::for_tab(TabId::Maps), SdkWorkspace::World);
        assert_eq!(SdkWorkspace::for_tab(TabId::Weapons), SdkWorkspace::Weapons);
        assert_eq!(SdkWorkspace::for_tab(TabId::Effects), SdkWorkspace::FxAudio);
        assert_eq!(SdkWorkspace::for_tab(TabId::Sounds), SdkWorkspace::FxAudio);
        assert!(SdkWorkspace::BuildZone.modes().is_empty());
    }

    #[test]
    fn the_old_json_settings_are_migrated_once_to_the_ini() {
        let base = std::env::temp_dir().join(format!("atlas-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            base.join("settings.json"),
            json!({"dark": false, "accent": [4, 5, 6], "ui_scale": 1.5, "thumb": 96, "grid_background": "checker", "favourites": ["a_b"], "recent": ["D:/x"], "searches": [{"name": "n", "text": "t"}], "sound_fx": {"visual": "spectrum"}})
                .to_string(),
        )
        .unwrap();
        let path = base.join("atlas.ini");
        let s = Settings::load(&path);
        assert_eq!((s.theme.as_str(), s.accent, s.ui_scale, s.thumb, s.accent_override), ("light", [4, 5, 6], 1.5, 96, true));
        assert_eq!(s.grid_bg, GridBackground::Checker);
        assert_eq!(s.sound_fx.visual, SoundVisual::Spectrum);
        assert!(s.is_favourite("a_b"));
        assert_eq!(s.searches.len(), 1);
        assert!(path.exists());
        assert!(base.join("settings.json").exists(), "the old file is left in place");
        assert_eq!(Settings::load(&path), s);
        // once the ini exists, the old file is ignored
        std::fs::write(base.join("settings.json"), json!({"ui_scale": 1.75}).to_string()).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = std::fs::remove_dir_all(base);
    }
}
