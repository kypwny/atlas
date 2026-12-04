//! The look of the browser: an appearance (dark or light), the semantic UI colour roles, the viewport/marker colours
//! and the icon glyph mapping. Pure data: the theme is loaded from JSON, merged with the user's overrides and only
//! applied to egui in `app/extras.rs`. Missing keys keep today's defaults for the appearance, so a short theme file is a
//! full theme; malformed values are reported as warnings and never stop the program.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type Rgba = [u8; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Dark,
    Light,
}

impl Appearance {
    pub fn code(self) -> &'static str {
        match self {
            Appearance::Dark => "dark",
            Appearance::Light => "light",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Appearance::Dark),
            "light" => Some(Appearance::Light),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
        }
    }
}

// ---------------------------------------------------------------------------------------------- UI colour roles

macro_rules! colors {
    ($($field:ident => $dark:expr, $light:expr;)*) => {
        /// The semantic UI colours. Every role has a default for each appearance, so a theme need only name what it changes.
        #[derive(Clone, Debug, PartialEq)]
        pub struct ThemeColors {
            $(pub $field: Rgba,)*
        }

        impl ThemeColors {
            fn defaults(appearance: Appearance) -> Self {
                match appearance {
                    Appearance::Dark => ThemeColors { $($field: $dark,)* },
                    Appearance::Light => ThemeColors { $($field: $light,)* },
                }
            }

            fn set(&mut self, key: &str, value: Rgba) -> bool {
                match key {
                    $(stringify!($field) => { self.$field = value; true })*
                    _ => false,
                }
            }

            /// Every role and its colour, in declaration order (for saving and for the settings window).
            pub fn iter(&self) -> Vec<(&'static str, Rgba)> {
                vec![$((stringify!($field), self.$field),)*]
            }
        }
    };
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    [r, g, b, a]
}

colors! {
    accent => rgba(90, 170, 255, 255), rgba(90, 170, 255, 255);
    text => rgba(222, 222, 222, 255), rgba(28, 28, 28, 255);
    weak_text => rgba(160, 160, 160, 255), rgba(100, 100, 100, 255);
    faint_text => rgba(120, 120, 120, 255), rgba(150, 150, 150, 255);
    window_fill => rgba(27, 27, 27, 255), rgba(248, 248, 248, 255);
    panel_fill => rgba(24, 24, 24, 255), rgba(240, 240, 240, 255);
    extreme_bg => rgba(10, 10, 10, 255), rgba(255, 255, 255, 255);
    selection => rgba(90, 170, 255, 115), rgba(90, 170, 255, 90);
    hyperlink => rgba(90, 170, 255, 255), rgba(90, 170, 255, 255);
    hover_stroke => rgba(72, 136, 204, 255), rgba(72, 136, 204, 255);
    success => rgba(90, 200, 120, 255), rgba(40, 140, 70, 255);
    warning => rgba(240, 180, 60, 255), rgba(170, 110, 0, 255);
    error => rgba(235, 90, 90, 255), rgba(190, 40, 40, 255);
    muted => rgba(140, 140, 140, 255), rgba(120, 120, 120, 255);
    canvas_bg => rgba(20, 20, 20, 255), rgba(232, 232, 232, 255);
    canvas_text => rgba(180, 180, 180, 255), rgba(60, 60, 60, 255);
    placeholder => rgba(120, 120, 120, 255), rgba(165, 165, 165, 255);
    checker_a => rgba(52, 52, 52, 255), rgba(200, 200, 200, 255);
    checker_b => rgba(76, 76, 76, 255), rgba(235, 235, 235, 255);
    grid_well_dark => rgba(28, 28, 28, 255), rgba(230, 230, 230, 255);
    grid_well_light => rgba(205, 205, 205, 255), rgba(180, 180, 180, 255);
    badge_disc => rgba(0, 0, 0, 150), rgba(255, 255, 255, 200);
    badge_ok => rgba(90, 200, 120, 255), rgba(90, 200, 120, 255);
    badge_fail => rgba(230, 90, 90, 255), rgba(230, 90, 90, 255);
    favourite => rgba(255, 205, 60, 255), rgba(255, 205, 60, 255);
    toast_ok => rgba(44, 90, 60, 245), rgba(215, 240, 220, 250);
    toast_warn => rgba(90, 70, 25, 245), rgba(250, 235, 200, 250);
    toast_error => rgba(95, 40, 40, 245), rgba(250, 215, 215, 250);
    sound_axis_text => rgba(190, 190, 190, 255), rgba(70, 70, 70, 255);
    sound_trace_dim => rgba(100, 100, 100, 255), rgba(150, 150, 150, 255);
    sound_pill_bg => rgba(30, 30, 34, 255), rgba(225, 225, 230, 255);
}

impl Default for ThemeColors {
    fn default() -> Self {
        ThemeColors::defaults(Appearance::Dark)
    }
}

impl ThemeColors {
    /// The whole colour set, also used by "save the current look as a theme".
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (name, c) in self.iter() {
            map.insert(name.to_string(), json!([c[0], c[1], c[2], c[3]]));
        }
        Value::Object(map)
    }
}

// ---------------------------------------------------------------------------------------------- marker colours

macro_rules! marker_rgba {
    ($($field:ident => $default:expr;)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct RgbaRoles {
            $(pub $field: Rgba,)*
        }

        impl RgbaRoles {
            pub fn defaults() -> Self {
                RgbaRoles { $($field: $default,)* }
            }

        }
    };
}

macro_rules! marker_rgb {
    ($($field:ident => $default:expr;)*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct RgbRoles {
            $(pub $field: [u8; 3],)*
        }

        impl RgbRoles {
            pub fn defaults() -> Self {
                RgbRoles { $($field: $default,)* }
            }

        }
    };
}

#[allow(non_snake_case)]
mod marker_roles {
    //! The role groups; kept out of the way so `MarkerColors` reads as one flat struct.
    use super::Rgba;
    marker_rgba! {
        brush_world => [110, 150, 190, 255];
        brush_mover => [235, 150, 60, 255];
        static_model => [90, 190, 110, 255];
        entity_spawn => [60, 220, 230, 255];
        entity_path => [120, 140, 200, 255];
        entity_script => [240, 220, 70, 255];
        entity_light => [255, 255, 255, 255];
        entity_other => [230, 90, 200, 255];
        light_outline => [255, 255, 255, 255];
        light_highlight => [255, 210, 60, 255];
    }
    marker_rgb! {
        viewport_bg => [23, 23, 26];
        terrain_base => [150, 120, 70];
        selection => [255, 190, 60];
        hover => [180, 220, 255];
        gizmo_x => [230, 90, 90];
        gizmo_y => [90, 210, 120];
        gizmo_z => [90, 150, 255];
    }
}

/// The viewport and marker colours: shapes drawn in the 3D views and the map editor's overlays.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkerColors {
    pub viewport_bg: [u8; 3],
    pub terrain_base: [u8; 3],
    pub selection: [u8; 3],
    pub hover: [u8; 3],
    pub gizmo_x: [u8; 3],
    pub gizmo_y: [u8; 3],
    pub gizmo_z: [u8; 3],
    pub brush_world: Rgba,
    pub brush_mover: Rgba,
    pub static_model: Rgba,
    pub entity_spawn: Rgba,
    pub entity_path: Rgba,
    pub entity_script: Rgba,
    pub entity_light: Rgba,
    pub entity_other: Rgba,
    pub light_outline: Rgba,
    pub light_highlight: Rgba,
    /// Exact classname overrides, on top of the group fallback.
    pub entity_class: BTreeMap<String, Rgba>,
    /// Radius of an entity marker in world units.
    pub entity_radius: f32,
    /// Colours of the 3D viewer's helper materials; at least eight.
    pub surface_palette: Vec<[u8; 3]>,
}

pub const PALETTE: [[u8; 3]; 8] =
    [[235, 110, 100], [110, 180, 235], [140, 215, 130], [235, 200, 100], [190, 140, 230], [100, 215, 200], [235, 150, 190], [170, 170, 170]];

impl Default for MarkerColors {
    fn default() -> Self {
        let (rgb, rgba) = (marker_roles::RgbRoles::defaults(), marker_roles::RgbaRoles::defaults());
        MarkerColors {
            viewport_bg: rgb.viewport_bg,
            terrain_base: rgb.terrain_base,
            selection: rgb.selection,
            hover: rgb.hover,
            gizmo_x: rgb.gizmo_x,
            gizmo_y: rgb.gizmo_y,
            gizmo_z: rgb.gizmo_z,
            brush_world: rgba.brush_world,
            brush_mover: rgba.brush_mover,
            static_model: rgba.static_model,
            entity_spawn: rgba.entity_spawn,
            entity_path: rgba.entity_path,
            entity_script: rgba.entity_script,
            entity_light: rgba.entity_light,
            entity_other: rgba.entity_other,
            light_outline: rgba.light_outline,
            light_highlight: rgba.light_highlight,
            entity_class: BTreeMap::new(),
            entity_radius: 14.0,
            surface_palette: PALETTE.to_vec(),
        }
    }
}

impl MarkerColors {
    fn rgba_roles(&self) -> Vec<(&'static str, Rgba)> {
        vec![
            ("brush_world", self.brush_world),
            ("brush_mover", self.brush_mover),
            ("static_model", self.static_model),
            ("entity_spawn", self.entity_spawn),
            ("entity_path", self.entity_path),
            ("entity_script", self.entity_script),
            ("entity_light", self.entity_light),
            ("entity_other", self.entity_other),
            ("light_outline", self.light_outline),
            ("light_highlight", self.light_highlight),
        ]
    }

    fn rgb_roles(&self) -> Vec<(&'static str, [u8; 3])> {
        vec![
            ("viewport_bg", self.viewport_bg),
            ("terrain_base", self.terrain_base),
            ("selection", self.selection),
            ("hover", self.hover),
            ("gizmo_x", self.gizmo_x),
            ("gizmo_y", self.gizmo_y),
            ("gizmo_z", self.gizmo_z),
        ]
    }

    /// Sets one role by its JSON/INI name; false when the name is unknown.
    pub fn set(&mut self, key: &str, value: Rgba) -> bool {
        match key {
            "brush_world" => self.brush_world = value,
            "brush_mover" => self.brush_mover = value,
            "static_model" => self.static_model = value,
            "entity_spawn" => self.entity_spawn = value,
            "entity_path" => self.entity_path = value,
            "entity_script" => self.entity_script = value,
            "entity_light" => self.entity_light = value,
            "entity_other" => self.entity_other = value,
            "light_outline" => self.light_outline = value,
            "light_highlight" => self.light_highlight = value,
            "viewport_bg" => self.viewport_bg = [value[0], value[1], value[2]],
            "terrain_base" => self.terrain_base = [value[0], value[1], value[2]],
            "selection" => self.selection = [value[0], value[1], value[2]],
            "hover" => self.hover = [value[0], value[1], value[2]],
            "gizmo_x" => self.gizmo_x = [value[0], value[1], value[2]],
            "gizmo_y" => self.gizmo_y = [value[0], value[1], value[2]],
            "gizmo_z" => self.gizmo_z = [value[0], value[1], value[2]],
            _ => return false,
        }
        true
    }

    /// One role by name, 4 components (3-component roles get alpha 255).
    pub fn role(&self, name: &str) -> Option<Rgba> {
        for (n, c) in self.rgba_roles() {
            if n == name {
                return Some(c);
            }
        }
        for (n, c) in self.rgb_roles() {
            if n == name {
                return Some([c[0], c[1], c[2], 255]);
            }
        }
        None
    }

    /// The marker colour of an entity: an exact class override, else the group's colour.
    pub fn entity_color(&self, classname: &str) -> Rgba {
        if let Some(c) = self.entity_class.get(classname) {
            return *c;
        }
        let group = crate::zone::mapscene::entity_group_for(classname);
        match group {
            "entities: spawns" => self.entity_spawn,
            "entities: path nodes" => self.entity_path,
            "entities: script" => self.entity_script,
            "entities: lights" => self.entity_light,
            _ => self.entity_other,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (name, c) in self.rgb_roles() {
            map.insert(name.to_string(), json!([c[0], c[1], c[2]]));
        }
        for (name, c) in self.rgba_roles() {
            map.insert(name.to_string(), json!([c[0], c[1], c[2], c[3]]));
        }
        let classes: serde_json::Map<String, Value> = self.entity_class.iter().map(|(k, c)| (k.clone(), json!([c[0], c[1], c[2], c[3]]))).collect();
        map.insert("entity_class".to_string(), Value::Object(classes));
        map.insert("entity_radius".to_string(), json!(self.entity_radius));
        map.insert("surface_palette".to_string(), json!(self.surface_palette.iter().map(|c| json!([c[0], c[1], c[2]])).collect::<Vec<_>>()));
        Value::Object(map)
    }
}

// ----------------------------------------------------------------------------------------------------- icons

/// Every icon the interface uses. The glyphs come from the embedded icon font; a theme may remap any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Icon {
    FolderOpen,
    Refresh,
    Convert,
    Pack,
    Settings,
    Help,
    Log,
    Games,
    Star,
    StarOutline,
    Search,
    Save,
    Undo,
    Redo,
    Add,
    Delete,
    Move,
    Rotate,
    Scale,
    Close,
    Warning,
    Error,
    Info,
    TabImages,
    TabModels,
    TabAnims,
    TabWeapons,
    TabMaps,
    TabMaterials,
    TabSounds,
    TabEffects,
    TabData,
}

/// (icon, default glyph, JSON name) for every icon, in display order.
pub const ICONS: [(Icon, char, &str); 32] = [
    (Icon::FolderOpen, '\u{e000}', "folder_open"),
    (Icon::Refresh, '\u{e001}', "refresh"),
    (Icon::Convert, '\u{e002}', "convert"),
    (Icon::Pack, '\u{e003}', "pack"),
    (Icon::Settings, '\u{e004}', "settings"),
    (Icon::Help, '\u{e005}', "help"),
    (Icon::Log, '\u{e006}', "log"),
    (Icon::Games, '\u{e007}', "games"),
    (Icon::Star, '\u{e008}', "star"),
    (Icon::StarOutline, '\u{e009}', "star_outline"),
    (Icon::Search, '\u{e00a}', "search"),
    (Icon::Save, '\u{e00b}', "save"),
    (Icon::Undo, '\u{e00c}', "undo"),
    (Icon::Redo, '\u{e00d}', "redo"),
    (Icon::Add, '\u{e00e}', "add"),
    (Icon::Delete, '\u{e00f}', "delete"),
    (Icon::Move, '\u{e010}', "move"),
    (Icon::Rotate, '\u{e011}', "rotate"),
    (Icon::Scale, '\u{e012}', "scale"),
    (Icon::Close, '\u{e013}', "close"),
    (Icon::Warning, '\u{e014}', "warning"),
    (Icon::Error, '\u{e015}', "error"),
    (Icon::Info, '\u{e016}', "info"),
    (Icon::TabImages, '\u{e017}', "tab_images"),
    (Icon::TabModels, '\u{e018}', "tab_models"),
    (Icon::TabAnims, '\u{e019}', "tab_anims"),
    (Icon::TabWeapons, '\u{e01a}', "tab_weapons"),
    (Icon::TabMaps, '\u{e01b}', "tab_maps"),
    (Icon::TabMaterials, '\u{e01c}', "tab_materials"),
    (Icon::TabSounds, '\u{e01d}', "tab_sounds"),
    (Icon::TabEffects, '\u{e01e}', "tab_effects"),
    (Icon::TabData, '\u{e01f}', "tab_data"),
];

impl Icon {
    pub fn name(self) -> &'static str {
        ICONS.iter().find(|(i, _, _)| *i == self).map(|(_, _, n)| *n).unwrap_or("?")
    }

    pub fn from_name(name: &str) -> Option<Icon> {
        ICONS.iter().find(|(_, _, n)| *n == name).map(|(i, _, _)| *i)
    }

    pub fn default_char(self) -> char {
        ICONS.iter().find(|(i, _, _)| *i == self).map(|(_, c, _)| *c).unwrap_or('?')
    }

    /// The glyph to draw: the theme's override, else the font's default.
    pub fn ch(self, icons: &IconMap) -> char {
        icons.overrides.get(&self).copied().unwrap_or_else(|| self.default_char())
    }
}

/// Name-to-glyph overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IconMap {
    pub overrides: BTreeMap<Icon, char>,
}

impl IconMap {
    pub fn to_json(&self) -> Value {
        let map: serde_json::Map<String, Value> = self.overrides.iter().map(|(i, c)| (i.name().to_string(), json!(format!("0x{:x}", *c as u32)))).collect();
        Value::Object(map)
    }
}

fn parse_glyph(text: &str) -> Option<char> {
    let t = text.trim();
    let hex = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).or_else(|| t.strip_prefix("U+"));
    if let Some(hex) = hex {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    let mut chars = t.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

// ----------------------------------------------------------------------------------------------------- theme

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: String,
    pub appearance: Appearance,
    /// Thicker strokes, stronger selection fill and edge-to-edge contrast; the built-in high-contrast themes set it.
    pub high_contrast: bool,
    pub colors: ThemeColors,
    pub markers: MarkerColors,
    pub icons: IconMap,
}

pub const BUILTIN_THEMES: [(&str, &str); 4] = [
    ("dark", "Dark"),
    ("light", "Light"),
    ("high-contrast-dark", "High contrast (dark)"),
    ("high-contrast-light", "High contrast (light)"),
];

impl Default for Theme {
    fn default() -> Self {
        Theme::builtin("dark").unwrap_or(Theme {
            name: "Dark".into(),
            appearance: Appearance::Dark,
            high_contrast: false,
            colors: ThemeColors::defaults(Appearance::Dark),
            markers: MarkerColors::default(),
            icons: IconMap::default(),
        })
    }
}

fn component(v: &Value) -> Option<u8> {
    let n = v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))?;
    Some(n.clamp(0, 255) as u8)
}

fn value_rgba(v: &Value) -> Option<Rgba> {
    let a = v.as_array()?;
    if a.len() != 3 && a.len() != 4 {
        return None;
    }
    let mut out = [0u8; 4];
    for (i, item) in a.iter().enumerate() {
        out[i] = component(item)?;
    }
    out[3] = if a.len() == 4 { out[3] } else { 255 };
    Some(out)
}

fn value_rgb(v: &Value) -> Option<[u8; 3]> {
    value_rgba(v).map(|c| [c[0], c[1], c[2]])
}

impl Theme {
    pub fn builtin(name: &str) -> Option<Theme> {
        let text = match name {
            "dark" => include_str!("../assets/themes/dark.json"),
            "light" => include_str!("../assets/themes/light.json"),
            "high-contrast-dark" => include_str!("../assets/themes/high-contrast-dark.json"),
            "high-contrast-light" => include_str!("../assets/themes/high-contrast-light.json"),
            _ => return None,
        };
        let mut warnings = Vec::new();
        let theme = Theme::from_json(&serde_json::from_str::<Value>(text).ok()?, &mut warnings);
        debug_assert!(warnings.is_empty(), "builtin theme {name} has warnings: {warnings:?}");
        Some(theme)
    }

    /// Reads a theme from JSON text. The theme always loads; anything unreadable is a warning for the Log window.
    pub fn load(text: &str) -> (Theme, Vec<String>) {
        let mut warnings = Vec::new();
        match serde_json::from_str::<Value>(text) {
            Ok(v) => (Theme::from_json(&v, &mut warnings), warnings),
            Err(e) => {
                warnings.push(format!("theme is not valid JSON: {e}"));
                (Theme::default(), warnings)
            }
        }
    }

    pub fn from_json(v: &Value, warnings: &mut Vec<String>) -> Theme {
        let appearance = match v["appearance"].as_str() {
            Some(s) => Appearance::from_code(s).unwrap_or_else(|| {
                warnings.push(format!("unknown appearance {s:?}; dark is used"));
                Appearance::Dark
            }),
            None => Appearance::Dark,
        };
        let mut theme = Theme {
            name: v["name"].as_str().map(str::to_string).unwrap_or_else(|| "Custom".into()),
            appearance,
            high_contrast: v["high_contrast"].as_bool().unwrap_or(false),
            colors: ThemeColors::defaults(appearance),
            markers: MarkerColors::default(),
            icons: IconMap::default(),
        };
        let mut seen = (false, false, false, false);
        if let Some(obj) = v["colors"].as_object() {
            for (key, value) in obj {
                match key.as_str() {
                    "accent" => seen.0 = true,
                    "hyperlink" => seen.1 = true,
                    "hover_stroke" => seen.2 = true,
                    "selection" => seen.3 = true,
                    _ => {}
                }
                match value_rgba(value) {
                    Some(c) => {
                        if !theme.colors.set(key, c) {
                            warnings.push(format!("colors: unknown role {key:?}"));
                        }
                    }
                    None => warnings.push(format!("colors.{key}: expected [r, g, b] or [r, g, b, a]")),
                }
            }
        } else if !v["colors"].is_null() {
            warnings.push("colors: expected an object".into());
        }
        if seen.0 && !seen.1 {
            theme.colors.hyperlink = theme.colors.accent;
        }
        if seen.0 && !seen.2 {
            let a = theme.colors.accent;
            theme.colors.hover_stroke = [(a[0] as u16 * 4 / 5) as u8, (a[1] as u16 * 4 / 5) as u8, (a[2] as u16 * 4 / 5) as u8, a[3]];
        }
        if seen.0 && !seen.3 {
            let a = theme.colors.accent;
            theme.colors.selection = [a[0], a[1], a[2], 115];
        }
        if let Some(obj) = v["markers"].as_object() {
            for (key, value) in obj {
                match key.as_str() {
                    "entity_class" => {
                        let Some(classes) = value.as_object() else {
                            warnings.push("markers.entity_class: expected an object".into());
                            continue;
                        };
                        for (class, c) in classes {
                            match value_rgba(c) {
                                Some(c) => {
                                    theme.markers.entity_class.insert(class.clone(), c);
                                }
                                None => warnings.push(format!("markers.entity_class.{class}: expected [r, g, b] or [r, g, b, a]")),
                            }
                        }
                    }
                    "entity_radius" => match value.as_f64() {
                        Some(r) => theme.markers.entity_radius = (r as f32).clamp(1.0, 200.0),
                        None => warnings.push("markers.entity_radius: expected a number".into()),
                    },
                    "surface_palette" => match value.as_array().filter(|a| !a.is_empty()) {
                        Some(list) => {
                            let mut palette = Vec::new();
                            for item in list {
                                match value_rgb(item) {
                                    Some(c) => palette.push(c),
                                    None => warnings.push("markers.surface_palette: expected lists of [r, g, b]".into()),
                                }
                            }
                            if !palette.is_empty() {
                                theme.markers.surface_palette = palette;
                            }
                        }
                        None => warnings.push("markers.surface_palette: expected a non-empty list".into()),
                    },
                    name => match value_rgba(value) {
                        Some(c) => {
                            if !theme.markers.set(name, c) {
                                warnings.push(format!("markers: unknown role {name:?}"));
                            }
                        }
                        None => warnings.push(format!("markers.{name}: expected [r, g, b] or [r, g, b, a]")),
                    },
                }
            }
        } else if !v["markers"].is_null() {
            warnings.push("markers: expected an object".into());
        }
        if let Some(obj) = v["icons"].as_object() {
            for (name, value) in obj {
                let Some(icon) = Icon::from_name(name) else {
                    warnings.push(format!("icons: unknown icon {name:?}"));
                    continue;
                };
                let glyph = value.as_str().and_then(parse_glyph).or_else(|| value.as_u64().and_then(|n| char::from_u32(n as u32)));
                match glyph {
                    Some(c) => {
                        theme.icons.overrides.insert(icon, c);
                    }
                    None => warnings.push(format!("icons.{name}: expected a glyph such as \"0xe8fd\"")),
                }
            }
        } else if !v["icons"].is_null() {
            warnings.push("icons: expected an object".into());
        }
        theme
    }

    /// The theme as JSON: the format `Theme::load` reads and "save the current look as a theme" writes.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "appearance": self.appearance.code(),
            "high_contrast": self.high_contrast,
            "colors": self.colors.to_json(),
            "markers": self.markers.to_json(),
            "icons": self.icons.to_json(),
        })
    }

    /// User themes in `dir` (`<config_dir>/themes/*.json`), sorted by file stem. Missing folders are not an error.
    pub fn discover(dir: &Path) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
            .filter_map(|e| e.path().file_stem().map(|s| (s.to_string_lossy().into_owned(), e.path())))
            .collect();
        out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        out
    }
}

// ----------------------------------------------------------------------------- settings merge (INI over theme)

/// The marker overrides the user set in `atlas.ini`: same roles, each optional.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarkerOverrides {
    pub colors: BTreeMap<String, Rgba>,
    pub entity_class: BTreeMap<String, Rgba>,
    pub entity_radius: Option<f32>,
    pub surface_palette: Option<Vec<[u8; 3]>>,
}

impl MarkerOverrides {
    pub fn is_empty(&self) -> bool {
        self.colors.is_empty() && self.entity_class.is_empty() && self.entity_radius.is_none() && self.surface_palette.is_none()
    }

    pub fn clear(&mut self) {
        *self = MarkerOverrides::default();
    }

    /// Applies the overrides on top of `markers`.
    pub fn apply(&self, markers: &mut MarkerColors) {
        for (name, c) in &self.colors {
            markers.set(name, *c);
        }
        for (class, c) in &self.entity_class {
            markers.entity_class.insert(class.clone(), *c);
        }
        if let Some(r) = self.entity_radius {
            markers.entity_radius = r.clamp(1.0, 200.0);
        }
        if let Some(p) = &self.surface_palette {
            if !p.is_empty() {
                markers.surface_palette = p.clone();
            }
        }
    }
}

/// `<config_dir>/themes`: where user theme files live.
pub fn themes_dir() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("themes"))
}

/// The theme the settings name: a built-in, or `<themes>/<name>.json` (matched case-insensitively to a file stem).
/// A missing theme falls back to Dark with a warning.
pub fn load_active(settings: &crate::settings::Settings) -> (Theme, Vec<String>) {
    let name = settings.theme.trim();
    if let Some(theme) = Theme::builtin(name) {
        return (theme, Vec::new());
    }
    if let Some(dir) = themes_dir() {
        let direct = dir.join(format!("{name}.json"));
        if let Ok(text) = std::fs::read_to_string(&direct) {
            return Theme::load(&text);
        }
        if let Some((_, path)) = Theme::discover(&dir).into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            if let Ok(text) = std::fs::read_to_string(path) {
                return Theme::load(&text);
            }
        }
    }
    (Theme::builtin("dark").unwrap_or_default(), vec![format!("theme \"{name}\" not found; Dark is used")])
}

/// The theme with the user's INI overrides applied: the accent when set, then the marker roles.
pub fn effective_theme(base: &Theme, accent: Option<[u8; 3]>, overrides: &MarkerOverrides) -> Theme {
    let mut theme = base.clone();
    if let Some(a) = accent {
        // the accent also drives links and hover strokes, like the one-colour themes of older versions
        theme.colors.accent = [a[0], a[1], a[2], theme.colors.accent[3]];
        theme.colors.hyperlink = [a[0], a[1], a[2], theme.colors.hyperlink[3]];
        theme.colors.hover_stroke = [(a[0] as u16 * 4 / 5) as u8, (a[1] as u16 * 4 / 5) as u8, (a[2] as u16 * 4 / 5) as u8, theme.colors.hover_stroke[3]];
        theme.colors.selection = [a[0], a[1], a[2], theme.colors.selection[3]];
    }
    overrides.apply(&mut theme.markers);
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_round_trips_through_json() {
        let theme = Theme::default();
        let (again, warnings) = Theme::load(&theme.to_json().to_string());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(again, theme);
    }

    #[test]
    fn missing_keys_keep_the_appearance_defaults_and_overrides_apply() {
        let (theme, warnings) = Theme::load(r#"{"appearance":"light","colors":{"accent":[1,2,3],"canvas_bg":[9,8,7,6]},"markers":{"static_model":[255,0,255],"entity_radius":20,"entity_class":{"trigger_multiple":[10,20,30,255]},"surface_palette":[[1,2,3],[4,5,6]]},"icons":{"settings":"0xe000"}}"#);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(theme.appearance, Appearance::Light);
        assert_eq!(theme.colors.accent, [1, 2, 3, 255]);
        assert_eq!(theme.colors.hyperlink, [1, 2, 3, 255], "an accent alone also drives links");
        assert_eq!(theme.colors.canvas_bg, [9, 8, 7, 6]);
        assert_eq!(theme.colors.error, ThemeColors::defaults(Appearance::Light).error);
        assert_eq!(theme.markers.static_model, [255, 0, 255, 255]);
        assert_eq!(theme.markers.entity_radius, 20.0);
        assert_eq!(theme.markers.entity_class["trigger_multiple"], [10, 20, 30, 255]);
        assert_eq!(theme.markers.surface_palette.len(), 2);
        assert_eq!(theme.icons.overrides[&Icon::Settings], '\u{e000}');
    }

    #[test]
    fn unknown_and_malformed_entries_warn_but_still_load() {
        let (theme, warnings) = Theme::load(r#"{"colors":{"nonsense":[1,2,3],"accent":[300,-1,"x"]},"markers":{"hover":[1,2]},"icons":{"nope":"0xe000"}}"#);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(theme.colors.accent, ThemeColors::defaults(Appearance::Dark).accent);
        assert_eq!(theme.name, "Custom");
        let (fallback, warnings) = Theme::load("{ not json");
        assert_eq!(fallback, Theme::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn the_icons_are_distinct_glyphs_in_the_private_use_area() {
        let mut chars: Vec<char> = ICONS.iter().map(|(_, c, _)| *c).collect();
        chars.sort();
        chars.dedup();
        assert_eq!(chars.len(), ICONS.len());
        for (icon, c, name) in ICONS {
            let n = c as u32;
            assert!((0xe000..=0xf8ff).contains(&n), "{name} {n:#x} is outside the private use area");
            assert_eq!(Icon::from_name(name), Some(icon));
            assert_eq!(icon.name(), name);
        }
        let mut overrides = IconMap::default();
        assert_eq!(Icon::Settings.ch(&overrides), Icon::Settings.default_char());
        overrides.overrides.insert(Icon::Settings, 'A');
        assert_eq!(Icon::Settings.ch(&overrides), 'A');
    }

    #[test]
    fn the_builtin_themes_load_and_the_high_contrast_ones_set_the_flag() {
        for (name, label) in BUILTIN_THEMES {
            let theme = Theme::builtin(name).unwrap_or_else(|| panic!("{name} missing"));
            assert!(label.starts_with(&theme.name) || theme.name == label, "{name}: {}", theme.name);
            assert_eq!(theme.high_contrast, name.starts_with("high-contrast"), "{name}");
        }
        assert_eq!(Theme::builtin("high-contrast-dark").unwrap().appearance, Appearance::Dark);
        assert_eq!(Theme::builtin("high-contrast-light").unwrap().appearance, Appearance::Light);
        assert!(Theme::builtin("nope").is_none());
    }

    #[test]
    fn the_ini_overrides_win_over_the_theme() {
        let base = Theme::builtin("dark").unwrap();
        let mut over = MarkerOverrides::default();
        over.colors.insert("static_model".into(), [255, 0, 255, 255]);
        over.entity_class.insert("trigger_multiple".into(), [1, 2, 3, 255]);
        over.entity_radius = Some(30.0);
        let theme = effective_theme(&base, Some([255, 0, 0]), &over);
        assert_eq!(theme.colors.accent, [255, 0, 0, 255]);
        assert_eq!(theme.markers.static_model, [255, 0, 255, 255]);
        assert_eq!(theme.markers.entity_color("trigger_multiple"), [1, 2, 3, 255]);
        assert_eq!(theme.markers.entity_radius, 30.0);
        assert_eq!(theme.markers.entity_color("trigger_once"), base.markers.entity_other);
        assert_eq!(theme.markers.entity_color("info_player_start"), base.markers.entity_spawn);
    }
}
